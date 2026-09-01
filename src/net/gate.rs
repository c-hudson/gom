//! The half that holds the sockets.
//!
//! GOM is being taken apart into two pieces so that one of them can be
//! replaced while people stay connected: a **gate** owning the connections,
//! TLS and the cookies, and a **world** owning the database and everything
//! that happens in it. `@restart` throws away the second and keeps the first.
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

use crate::ipc::protocol::ToGate;
use crate::net::Wire;

#[cfg(test)]
use crate::db::object::Dbref;

/// Everything the gate knows about one connection.
struct Connection {
    /// Where its output goes.
    out: mpsc::UnboundedSender<Wire>,
    /// How to ask it to close.
    ///
    /// Dropping the output channel ends the writing half but leaves the reading
    /// half waiting on a socket that may never say anything again — so a booted
    /// player would sit in `who` until they happened to type. This is the
    /// signal that actually ends a connection.
    closer: Option<oneshot::Sender<()>>,
}

/// The connections, and the way to reach them.
#[derive(Default)]
pub struct Gate {
    connections: Mutex<HashMap<u64, Connection>>,
    /// Who is holding a login cookie.
    ///
    /// Here rather than in the world because a cookie is what gets a browser
    /// back on its socket, and the point of the split is that a browser does
    /// not have to log in again because the world was replaced. Sessions were
    /// only ever kept in memory, so a restart used to end every one of them.
    logins: Mutex<crate::net::http::WebSessions>,
    /// The next session id.
    ///
    /// Handed out here rather than by the world, because a connection has to
    /// keep one name for its whole life and only this half sees that life from
    /// end to end — the world is replaced in the middle of it.
    next: std::sync::atomic::AtomicU64,
}

impl Gate {
    /// Build a gate and the channel the world talks to it on.
    pub fn new() -> (Arc<Gate>, mpsc::UnboundedSender<ToGate>, mpsc::UnboundedReceiver<ToGate>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(Gate::default()), tx, rx)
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
    ) {
        if let Ok(mut connections) = self.connections.lock() {
            connections.insert(session, Connection { out, closer });
        }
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
            // `Identified` is read in 17.6, when there is a world to replace
            // and a reason to remember who was on what. `Answer` in 17.6 too,
            // with the calls; `GoingDown` in 17.7.
            _ => {}
        }
    }
}

/// Carry frames from the world to the connections until the world stops.
pub async fn run(gate: Arc<Gate>, mut frames: mpsc::UnboundedReceiver<ToGate>) {
    while let Some(frame) = frames.recv().await {
        gate.deliver(frame);
    }
    tracing::debug!("the world stopped talking to the gate");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gate_with_one() -> (Arc<Gate>, mpsc::UnboundedReceiver<Wire>, oneshot::Receiver<()>) {
        let (gate, _tx, _rx) = Gate::new();
        let (out, heard) = mpsc::unbounded_channel();
        let (closer, closed) = oneshot::channel();
        gate.attach(1, out, Some(closer));
        (gate, heard, closed)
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

    #[tokio::test]
    async fn frames_are_carried_in_the_order_they_were_sent() {
        // Views are compared before being sent and the world assumes what it
        // sent last is what arrived last; a channel that reordered would show
        // up as a desktop stuck on the room before this one.
        let (gate, tx, rx) = Gate::new();
        let (out, mut heard) = mpsc::unbounded_channel();
        gate.attach(1, out, None);
        let pump = tokio::spawn(run(Arc::clone(&gate), rx));

        for n in 0..20 {
            tx.send(ToGate::Send {
                session: 1,
                wire: Wire::Text(n.to_string()),
            })
            .unwrap();
        }
        drop(tx);
        pump.await.unwrap();

        for n in 0..20 {
            assert_eq!(heard.recv().await.unwrap(), Wire::Text(n.to_string()));
        }
    }
}
