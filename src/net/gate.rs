//! The half that holds the sockets.
//!
//! GOM is being taken apart into two pieces so that one of them can be
//! replaced while people stay connected: a **gate** owning the connections,
//! TLS and the cookies, and a **world** owning the database and everything
//! that happens in it. `@reload` throws away the second and keeps the first.
//!
//! This is the gate, and at this step it is still a task in the same process
//! as the world. That is deliberate. Moving the boundary and moving the
//! process are two changes, and doing them in one commit would mean debugging
//! both at once; here the world already talks through [`ToGate`] frames and
//! nothing it does depends on the far end being nearby. The next step replaces
//! the channel with a Unix socket and this file barely changes.
//!
//! What lives here is exactly what used to be two maps on the `Hub`: where a
//! connection's output goes, and how to ask it to close.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot};

use crate::db::object::Dbref;
use crate::ipc::protocol::{Client, SessionEvent, ToGate};
use crate::net::Wire;

/// Everything the gate knows about one connection.
struct Connection {
    /// Where its output goes.
    out: mpsc::UnboundedSender<Wire>,
    /// Whether it is a terminal or a browser, and where it came from.
    ///
    /// Kept because a replacement world has to be told: it never saw the
    /// connection arrive, and a browser it mistook for a terminal would be
    /// sent a login banner it has nowhere to put.
    client: Client,
    host: String,
    /// Who is on it, once somebody is.
    ///
    /// The gate does not run the login prompt and has no business knowing this
    /// — except that after a restart it is the only thing that *can* say who
    /// was on which socket. The new world has never seen any of them.
    who: Option<Dbref>,
    /// The cookie a browser opened this socket with, for browsers.
    ///
    /// So that somebody quitting in one window logs out that window and not
    /// every window they have. Only the gate can know this — the world never
    /// sees a cookie — and only for a browser: a terminal has no such thing,
    /// which is why it is an `Option` rather than an empty string.
    token: Option<String>,
    /// How to ask it to close.
    ///
    /// Dropping the output channel ends the writing half but leaves the reading
    /// half waiting on a socket that may never say anything again — so a booted
    /// player would sit in `who` until they happened to type. This is the
    /// signal that actually ends a connection.
    closer: Option<oneshot::Sender<()>>,
    /// Where pictures go, for a page showing a game of Doom.
    ///
    /// The newest picture only, never a queue: a page that cannot keep up is
    /// sent fewer pictures rather than older ones, and nothing piles up in
    /// memory behind it. Only a browser has one.
    video: Option<tokio::sync::watch::Sender<Option<Arc<[u8]>>>>,
}

/// The connections, and the way to reach them.
#[derive(Default)]
pub struct Gate {
    connections: Mutex<HashMap<u64, Connection>>,
    /// The certificate being served, when there is one to reload.
    ///
    /// Held here so that `@reload` — a command, run in the world — can reach
    /// the half that actually has the certificate.
    certificates: Mutex<Option<Arc<crate::net::tls::Certificates>>>,
    /// Whoever asked for the last restart, and the build the world they asked
    /// it of was running.
    ///
    /// The only thing that survives a world being replaced on their behalf.
    /// The new world has never heard of them, and cannot say whether anything
    /// changed — it has nothing to compare against. The gate saw both.
    restarting: Mutex<Option<(Dbref, String)>>,
    /// The build the world currently attached is running.
    world_build: Mutex<String>,
    /// Who is holding a login cookie.
    ///
    /// Here rather than in the world because a cookie is what gets a browser
    /// back on its socket, and the point of the split is that a browser does
    /// not have to log in again because the world was replaced. Sessions were
    /// only ever kept in memory, so a restart used to end every one of them.
    logins: Mutex<crate::net::http::WebSessions>,
    /// Every game of Doom being played, by room.
    doom: crate::net::doom::Hall,
    /// This gate, for handing to a game so it can put pictures on screens.
    /// Set once, when the gate is made.
    me: std::sync::Weak<Gate>,
    /// The next session id.
    ///
    /// Handed out here rather than by the world, because a connection has to
    /// keep one name for its whole life and only this half sees that life from
    /// end to end — the world is replaced in the middle of it.
    next: std::sync::atomic::AtomicU64,
}

impl Gate {
    /// Build a gate and the channel the world talks to it on. Used by
    /// [`crate::net::service::couple`], which is how the tests run both halves.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new() -> (Arc<Gate>, mpsc::UnboundedSender<ToGate>, mpsc::UnboundedReceiver<ToGate>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Gate::made(), tx, rx)
    }

    /// A gate with nothing on the other end yet, and the link a supervisor
    /// will point at each world in turn.
    pub fn start() -> (Arc<Gate>, Arc<crate::ipc::link::WorldLink>) {
        (Gate::made(), crate::ipc::link::WorldLink::detached())
    }

    fn made() -> Arc<Gate> {
        Arc::new_cyclic(|me| Gate {
            me: me.clone(),
            ..Gate::default()
        })
    }

    /// Say where Doom and its data are. Until this is called no game starts.
    pub fn plays_doom(&self, settings: crate::net::doom::Settings) {
        self.doom.configure(settings);
    }

    /// Where pictures for one page go.
    pub fn gives_pictures(
        &self,
        session: u64,
        video: tokio::sync::watch::Sender<Option<Arc<[u8]>>>,
    ) {
        if let Ok(mut connections) = self.connections.lock()
            && let Some(connection) = connections.get_mut(&session)
        {
            connection.video = Some(video);
        }
    }

    /// One of Doom's sound effects, as a WAV file.
    pub fn doom_sample(&self, name: &str) -> Option<Arc<[u8]>> {
        self.doom.sample(name)
    }

    /// A key or mouse movement a page sent for a game of Doom.
    ///
    /// Straight to the game, never through the world: it is who is on the
    /// connection that decides which player it moves, and the gate knows that.
    pub fn doom_input(&self, session: u64, input: &[u8]) {
        let who = self
            .connections
            .lock()
            .ok()
            .and_then(|c| c.get(&session).and_then(|c| c.who));
        if let Some(who) = who {
            self.doom.input(who, input);
        }
    }

    /// Note the build a world greeted with, and report a finished restart to
    /// whoever asked for one.
    ///
    /// The comparison is the point. "The world is back" is worth little on its
    /// own; "the world is back and it is a different binary" is the thing
    /// somebody typing `@reload` after a build actually wants to know — and
    /// "it is the same binary" is worth even more, because it means they
    /// forgot to build and would otherwise be looking for their change in a
    /// server that never had it.
    pub fn world_greeted(&self, build: &str) {
        if let Ok(mut held) = self.world_build.lock() {
            *held = build.to_string();
        }
        let asked = match self.restarting.lock() {
            Ok(mut held) => held.take(),
            Err(_) => None,
        };
        let Some((who, before)) = asked else { return };

        let said = if before.is_empty() || before == build {
            format!(
                "The world is back, running {build} — the same build as before, \
                 so nothing new was loaded."
            )
        } else {
            format!("The world is back, running {build} (was {before}).")
        };
        let told = match self.connections.lock() {
            Ok(connections) => self.say_to(&connections, who, &said),
            Err(_) => 0,
        };
        tracing::info!(%who, build, was = %before, told, "restart finished");
    }

    /// The build the attached world is running, for the next comparison.
    pub fn world_build(&self) -> String {
        self.world_build.lock().map(|b| b.clone()).unwrap_or_default()
    }

    /// Give the gate the certificate it is serving.
    pub fn holds_certificates(&self, certificates: Arc<crate::net::tls::Certificates>) {
        if let Ok(mut held) = self.certificates.lock() {
            *held = Some(certificates);
        }
    }

    /// Re-read the certificate from disk.
    ///
    /// `None` when there is none to re-read. One method rather than two
    /// callers reaching into the same lock: `@reload` asks for this, and so
    /// does starting a replacement world, because a restart re-reads
    /// everything else that comes off disk and the certificate should not be
    /// the one exception.
    pub fn reload_certificates(&self) -> Option<anyhow::Result<()>> {
        let held = self.certificates.lock().ok().and_then(|c| c.clone())?;
        Some(held.reload())
    }

    /// Say one line to every connection a character holds.
    fn say_to(&self, connections: &HashMap<u64, Connection>, who: Dbref, text: &str) -> usize {
        let mut told = 0;
        for connection in connections.values().filter(|c| c.who == Some(who)) {
            if connection.out.send(Wire::Text(text.to_string())).is_ok() {
                told += 1;
            }
        }
        told
    }

    /// The cookie store, for the routes that mint and check them.
    pub fn logins(&self) -> std::sync::MutexGuard<'_, crate::net::http::WebSessions> {
        self.logins.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A name for a connection that is about to exist.
    pub fn next_session(&self) -> u64 {
        self.next
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1)
    }

    /// Register a connection the moment it exists — before anybody has logged
    /// in on it, because a telnet client is sent a banner first and has to be
    /// reachable to receive one.
    pub fn attach(
        &self,
        session: u64,
        out: mpsc::UnboundedSender<Wire>,
        closer: Option<oneshot::Sender<()>>,
        client: Client,
        host: &str,
        who: Option<Dbref>,
    ) {
        self.attach_with_token(session, out, closer, client, host, who, None);
    }

    /// Attach a browser, remembering which cookie got it here.
    ///
    /// Split from `attach` rather than adding an argument to it, because every
    /// other caller is a terminal and would have nothing to pass.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_with_token(
        &self,
        session: u64,
        out: mpsc::UnboundedSender<Wire>,
        closer: Option<oneshot::Sender<()>>,
        client: Client,
        host: &str,
        who: Option<Dbref>,
        token: Option<String>,
    ) {
        if let Ok(mut connections) = self.connections.lock() {
            connections.insert(
                session,
                Connection {
                    out,
                    closer,
                    client,
                    host: host.to_string(),
                    who,
                    token,
                    video: None,
                },
            );
        }
    }

    /// Everything a replacement world needs in order to pick up where the last
    /// one left off.
    ///
    /// A connection somebody is logged in on comes back as `Rejoined` — no
    /// banner, no prompt, no announcement, because that player never went
    /// away. One still at the login prompt comes back as `Opened`: nobody was
    /// on it, so starting it again costs nothing but a second banner.
    pub fn to_reintroduce(&self) -> Vec<(u64, SessionEvent)> {
        let Ok(connections) = self.connections.lock() else {
            return Vec::new();
        };
        connections
            .iter()
            .map(|(&session, c)| {
                let event = match c.who {
                    Some(who) => SessionEvent::Rejoined {
                        client: c.client,
                        host: c.host.clone(),
                        who,
                    },
                    None => SessionEvent::Opened {
                        client: c.client,
                        host: c.host.clone(),
                        who: None,
                    },
                };
                (session, event)
            })
            .collect()
    }

    pub fn detach(&self, session: u64) {
        if let Ok(mut connections) = self.connections.lock() {
            connections.remove(&session);
        }
    }

    /// Act on one frame from the world.
    pub fn deliver(&self, frame: ToGate) {
        let Ok(mut connections) = self.connections.lock() else {
            return;
        };
        match frame {
            ToGate::Send { session, wire } => {
                if let Some(connection) = connections.get(&session) {
                    // A send that fails means the far end has gone. Not worth
                    // reporting: the connection's own cleanup notices, and this
                    // path runs for every line of every command.
                    let _ = connection.out.send(wire);
                }
            }
            ToGate::Close { session } => {
                if let Some(connection) = connections.get_mut(&session)
                    && let Some(closer) = connection.closer.take()
                {
                    // The far end may already be gone, which is not an error.
                    let _ = closer.send(());
                }
                // The output channel is deliberately left in place. Whatever
                // was said on the way out is still queued on it, and dropping
                // it here would throw away the very message telling somebody
                // why they are being turned out.
            }
            ToGate::Hello(hello) => {
                // The lock is let go first: reporting takes it again, and this
                // arm is inside it.
                let build = hello.build.clone();
                drop(connections);
                // A new world knows nothing of any game being played, and
                // would never say when one should end.
                self.doom.stop_all();
                self.world_greeted(&build);
            }
            ToGate::GoingDown { who, .. } => {
                // Remembered across the gap: the world that answers will never
                // have heard of them, and has nothing to compare against.
                if let (Some(who), Ok(mut held)) = (who, self.restarting.lock()) {
                    *held = Some((who, self.world_build()));
                }
            }
            ToGate::Identified { session, who } => {
                // The world has said who is on a connection. Remembered for
                // one purpose only: telling the next world, which will never
                // have seen this person log in.
                if let Some(connection) = connections.get_mut(&session) {
                    connection.who = Some(who);
                }
            }
            ToGate::ReloadCertificates { who } => {
                let said = match self.reload_certificates() {
                    Some(Ok(())) => {
                        "Re-read the certificate. It is being served now.".to_string()
                    }
                    // The reason, not merely the failure: whoever asked has
                    // just renewed something and wants to know what is wrong
                    // with it. Nothing changed — whatever was serving is still
                    // serving.
                    Some(Err(e)) => format!(
                        "Could not re-read the certificate: {e}. \
                         The one already loaded is still serving."
                    ),
                    None => "There is no certificate to re-read.".to_string(),
                };
                self.say_to(&connections, who, &said);
            }
            ToGate::ForgetLogin { session } => {
                // One cookie, belonging to one window. The socket is closed by
                // the `Close` that comes with this; without the cookie going
                // too, the page would ask for another socket at once and be
                // handed straight back to the desktop it had just left.
                let token = connections.get(&session).and_then(|c| c.token.clone());
                if let Some(token) = token {
                    self.logins().remove(&token);
                    tracing::info!(session, "one web session ended");
                }
            }
            ToGate::ForgetLogins { who } => {
                // The world has turned somebody out. Closing their sockets is
                // not enough: a page whose socket closes asks for another one
                // at once, and a cookie still valid would hand it straight
                // back. Both halves of leaving, in the half that holds each.
                let forgotten = self.logins().forget_all_for(who);
                if forgotten > 0 {
                    tracing::info!(player = %who, sessions = forgotten, "web sessions ended");
                }
            }
            ToGate::Doom(table) => {
                drop(connections);
                if let Some(me) = self.me.upgrade() {
                    self.doom.table(table, me);
                }
            }
            // `Answer` is the link's business and never reaches here.
            _ => {}
        }
    }
}

/// Where a game of Doom puts its pictures and says its piece.
impl crate::net::doom::Screens for Gate {
    fn show(&self, who: Dbref, frame: Arc<[u8]>) {
        let Ok(connections) = self.connections.lock() else { return };
        for connection in connections.values().filter(|c| c.who == Some(who)) {
            if let Some(video) = &connection.video {
                video.send_replace(Some(Arc::clone(&frame)));
            }
        }
    }

    fn say(&self, who: Dbref, text: &str) {
        if let Ok(connections) = self.connections.lock() {
            self.say_to(&connections, who, text);
        }
    }

    fn sounds(&self, who: Dbref, event: serde_json::Value) {
        let Ok(connections) = self.connections.lock() else { return };
        for connection in connections.values().filter(|c| c.who == Some(who) && c.video.is_some()) {
            let _ = connection.out.send(Wire::Event(event.clone()));
        }
    }
}

/// The gate hears the world through the link, which hands every frame here.
impl crate::ipc::link::GateEars for Gate {
    fn heard(&self, frame: ToGate) {
        self.deliver(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gate_with_one() -> (Arc<Gate>, mpsc::UnboundedReceiver<Wire>, oneshot::Receiver<()>) {
        let (gate, _tx, _rx) = Gate::new();
        let (out, heard) = mpsc::unbounded_channel();
        let (closer, closed) = oneshot::channel();
        gate.attach(1, out, Some(closer), Client::Telnet, "10.0.0.1", None);
        (gate, heard, closed)
    }

    #[test]
    fn a_page_behind_on_pictures_is_given_the_newest_and_nothing_older() {
        use crate::net::doom::Screens;
        let (gate, _tx, _rx) = Gate::new();
        let ada = Dbref::new(10);
        let (out, _heard) = mpsc::unbounded_channel();
        gate.attach(4, out, None, Client::Browser, "10.0.0.1", Some(ada));
        let (video, mut pictures) = tokio::sync::watch::channel(None);
        gate.gives_pictures(4, video);

        for n in 1..=3u8 {
            gate.show(ada, Arc::from(vec![n]));
        }
        // Three were shown before the page looked; it sees one, the last.
        assert!(pictures.has_changed().unwrap());
        assert_eq!(pictures.borrow_and_update().as_deref(), Some(&[3u8][..]));
        assert!(!pictures.has_changed().unwrap());

        // Nobody else's pictures.
        gate.show(Dbref::new(11), Arc::from(vec![9u8]));
        assert!(!pictures.has_changed().unwrap());
    }

    #[test]
    fn a_line_reaches_the_connection_it_names() {
        let (gate, mut heard, _closed) = gate_with_one();
        gate.deliver(ToGate::Send {
            session: 1,
            wire: Wire::Text("You see nothing special.".into()),
        });
        assert_eq!(
            heard.try_recv().unwrap(),
            Wire::Text("You see nothing special.".into())
        );
    }

    #[test]
    fn a_frame_for_a_connection_that_has_gone_is_dropped_quietly() {
        // Every command produces output for whoever should see it, and one of
        // them disconnecting between the command and the delivery is ordinary.
        let (gate, _heard, _closed) = gate_with_one();
        gate.deliver(ToGate::Send {
            session: 99,
            wire: Wire::Text("into the void".into()),
        });
    }

    #[test]
    fn closing_asks_the_connection_to_end_itself() {
        let (gate, _heard, mut closed) = gate_with_one();
        assert!(closed.try_recv().is_err(), "closed before it was asked");
        gate.deliver(ToGate::Close { session: 1 });
        assert!(closed.try_recv().is_ok(), "the connection was not asked to close");
    }

    #[test]
    fn what_was_said_on_the_way_out_still_gets_there() {
        // The reason the output channel outlives the close: a booted player
        // must hear *why* before their connection ends, and the message is
        // already queued when the close is asked for.
        let (gate, mut heard, _closed) = gate_with_one();
        gate.deliver(ToGate::Send {
            session: 1,
            wire: Wire::Text("You have been disconnected.".into()),
        });
        gate.deliver(ToGate::Close { session: 1 });
        assert_eq!(
            heard.try_recv().unwrap(),
            Wire::Text("You have been disconnected.".into())
        );
    }

    #[test]
    fn a_connection_is_only_asked_to_close_once() {
        // The closer is a oneshot, so asking twice would panic if it were not
        // taken. `@boot` on somebody already leaving is an ordinary race.
        let (gate, _heard, _closed) = gate_with_one();
        gate.deliver(ToGate::Close { session: 1 });
        gate.deliver(ToGate::Close { session: 1 });
    }

    #[test]
    fn a_cookie_outlives_the_world_being_replaced() {
        // The reason the store is here at all. A cookie is what gets a browser
        // back on a socket, so keeping it in the world would mean everybody
        // logging in again every time the world was replaced — which is the
        // one thing this split exists to prevent.
        let (gate, _tx, _rx) = Gate::new();
        let token = gate.logins().create(Dbref::new(4), "10.0.0.1");
        let ttl = time::Duration::seconds(3600);
        assert_eq!(gate.logins().lookup(&token, ttl), Some(Dbref::new(4)));
    }

    #[test]
    fn the_world_can_end_every_cookie_a_character_holds() {
        // Closing the sockets is not logging out: a page whose socket closes
        // asks for another one at once, and a cookie still good would hand it
        // straight back. So the world says both things, and each half does its
        // own.
        let (gate, _tx, _rx) = Gate::new();
        let ttl = time::Duration::seconds(3600);
        let ada = Dbref::new(4);
        let one = gate.logins().create(ada, "10.0.0.1");
        let two = gate.logins().create(ada, "10.0.0.2");
        let someone_else = gate.logins().create(Dbref::new(5), "10.0.0.3");

        gate.deliver(ToGate::ForgetLogins { who: ada });

        assert_eq!(gate.logins().lookup(&one, ttl), None);
        assert_eq!(gate.logins().lookup(&two, ttl), None, "only one of hers went");
        assert_eq!(
            gate.logins().lookup(&someone_else, ttl),
            Some(Dbref::new(5)),
            "somebody else was logged out too"
        );
    }

    #[test]
    fn a_detached_connection_hears_nothing_more() {
        let (gate, mut heard, _closed) = gate_with_one();
        gate.detach(1);
        gate.deliver(ToGate::Send {
            session: 1,
            wire: Wire::Event(json!({ "type": "room" })),
        });
        assert!(heard.try_recv().is_err(), "a detached connection was still sent to");
    }

}
