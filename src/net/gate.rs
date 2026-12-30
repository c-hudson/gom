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

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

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
    /// Whether the world attached now has been told this connection exists.
    ///
    /// A world is told about a connection once: when it opens, if a world is
    /// there to hear it, or when the next world says hello, if not. Kept per
    /// connection because a connection that opens or closes while one world is
    /// being swapped for another used to be told twice, or told it had closed
    /// before it was told it had opened — which left a session in the new
    /// world that no socket would ever close.
    told: bool,
    /// Whether the world has asked for it to be closed. A connection the world
    /// is turning out is not one to wait for.
    closing: bool,
    /// For a page: what lets it come back. See [`Resume`].
    resume: Option<Resume>,
}

/// How many frames a page can be sent again once it is back, and how many
/// bytes of them. A few minutes of a busy room, comfortably.
const RING_FRAMES: usize = 1000;
const RING_BYTES: usize = 2 * 1024 * 1024;

/// How many lines of its text window a reloaded page is given back.
const RELOADED_LINES: usize = 150;

/// What lets a page get its connection back.
///
/// A socket that dies is not, on its own, somebody leaving. A phone is locked,
/// a laptop sleeps, a router forgets a quiet connection — and the page comes
/// straight back on a new socket. So the connection a page was on outlives the
/// socket that carried it: **parked** for a while rather than ended, with
/// everything the world says to it kept, and handed whole to the next socket
/// that brings its token. The world never hears that anything happened. Nobody
/// is told anybody left; nothing that was said is lost.
///
/// If no page comes back for it in time, the connection ends exactly as it
/// would have, only later — the world is told, and says so to the room.
struct Resume {
    /// What the page brings back to be given this connection again.
    token: String,
    /// The frames sent to it lately, numbered, so that a page can be sent
    /// what it missed — including what went into a socket that was already
    /// dead, which a page cannot know it never got.
    ring: VecDeque<Kept>,
    ring_bytes: usize,
    /// The number the next frame sent will carry. The first is 1.
    next: u64,
    /// Which socket it is on: one more each time a socket takes it over, so
    /// that a socket that has been replaced can tell, and leave quietly.
    generation: u64,
    /// When anything was last heard from the page.
    last_heard: tokio::time::Instant,
    /// Parked: until when it will be waited for, and since when.
    parked: Option<(tokio::time::Instant, tokio::time::Instant)>,
}

/// One frame kept for a page that may come back for it.
struct Kept {
    seq: u64,
    wire: Wire,
    bytes: usize,
    /// A line for its text window — what a reloaded page is given back.
    line: bool,
}

impl Resume {
    fn new() -> Resume {
        Resume {
            token: crate::net::http::new_token(),
            ring: VecDeque::new(),
            ring_bytes: 0,
            next: 1,
            generation: 1,
            last_heard: tokio::time::Instant::now(),
            parked: None,
        }
    }

    /// Keep a frame, numbered, letting the oldest go past the limits.
    fn keep(&mut self, wire: &Wire) {
        // Something marked live — a stroke still being drawn on a board — is
        // numbered, so the page's count of what it was sent stays right, but
        // not kept: what it shows is already out of date by the time a page
        // could ask for it again, and the finished thing follows on its own.
        // Kept, a hand drawing at thirty frames a second would push a page's
        // whole scrollback out of the ring in half a minute.
        if let Wire::Event(event) = wire
            && event["live"] == true
        {
            self.next += 1;
            return;
        }
        // A line, for a reloaded page, is text — and what was done to a line
        // afterwards, so that an edit or a reaction is not lost with the
        // reload while the words it belongs to are given back.
        let (bytes, line) = match wire {
            Wire::Text(text) => (text.len(), true),
            Wire::Event(event) => (
                rough_size(event),
                matches!(event["type"].as_str(), Some("text" | "said_edited" | "reacted")),
            ),
        };
        self.ring.push_back(Kept {
            seq: self.next,
            wire: wire.clone(),
            bytes,
            line,
        });
        self.next += 1;
        self.ring_bytes += bytes;
        while self.ring.len() > RING_FRAMES || (self.ring_bytes > RING_BYTES && self.ring.len() > 1) {
            if let Some(gone) = self.ring.pop_front() {
                self.ring_bytes -= gone.bytes;
            }
        }
    }

    /// Everything sent after `seen`, or `None` if some of it is no longer
    /// kept — in which case the page has to be redrawn instead.
    fn since(&self, seen: u64) -> Option<Vec<Wire>> {
        let first = self.ring.front().map_or(self.next, |k| k.seq);
        if seen.saturating_add(1) < first && seen.saturating_add(1) < self.next {
            return None;
        }
        Some(
            self.ring
                .iter()
                .filter(|k| k.seq > seen)
                .map(|k| k.wire.clone())
                .collect(),
        )
    }

    /// The last lines of its text window, for a page that has been reloaded
    /// and has none.
    fn recent_lines(&self) -> Vec<Wire> {
        let mut lines: Vec<Wire> = self
            .ring
            .iter()
            .rev()
            .filter(|k| k.line)
            .take(RELOADED_LINES)
            .map(|k| k.wire.clone())
            .collect();
        lines.reverse();
        lines
    }
}

/// About how many bytes a frame comes to as text, without writing it out.
fn rough_size(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::String(s) => s.len() + 2,
        serde_json::Value::Array(items) => 2 + items.iter().map(rough_size).sum::<usize>(),
        serde_json::Value::Object(fields) => {
            2 + fields.iter().map(|(k, v)| k.len() + 4 + rough_size(v)).sum::<usize>()
        }
        _ => 8,
    }
}

/// How long a parked connection is waited for.
#[derive(Debug, Clone, Copy)]
pub struct Graces {
    /// After a socket was lost: a phone locked, a network changed, a router
    /// gave up on a quiet connection. Counted from when the page was last
    /// heard from, not from when the loss was noticed.
    pub dropped: std::time::Duration,
    /// After a page closed its socket itself — a tab closed, a page reloaded
    /// or navigated away. Long enough for a reload to come back; a closed tab
    /// does not, and its owner has gone.
    pub closed: std::time::Duration,
}

/// Why a socket ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaving {
    /// The page closed it itself.
    Closed,
    /// It was lost: an error, silence, or the far end simply gone.
    Dropped,
    /// It was asked to close: by the world, or by a newer socket taking over.
    Asked,
}

/// What became of a connection whose socket ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// A newer socket had already taken it over; nothing to do.
    Replaced,
    /// It is over, and the world has been told.
    Closed,
    /// Kept for its page to come back to, until then.
    Parked { until: tokio::time::Instant },
}

/// A connection given back to a page that came back for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resumed {
    pub session: u64,
    pub generation: u64,
    /// How many frames it was sent again.
    pub replayed: usize,
    /// Whether the world has to draw the page again: it was reloaded, or it
    /// missed more than was kept.
    pub refresh: bool,
    /// How long it had been gone, if it had been.
    pub away: Option<std::time::Duration>,
}

/// What a socket hands the gate to be given a connection back.
pub struct Coming {
    pub out: mpsc::UnboundedSender<Wire>,
    pub closer: oneshot::Sender<()>,
    pub video: tokio::sync::watch::Sender<Option<Arc<[u8]>>>,
}

/// The connections, and the way to reach them.
#[derive(Default)]
pub struct Gate {
    connections: Mutex<HashMap<u64, Connection>>,
    /// Addresses banned for probing, and until when.
    ///
    /// Two kinds of entry share it: the durable table the world pushes
    /// ([`ToGate::Bans`] replaces this map whole), and provisional entries
    /// this gate makes the instant a probe lands, so the second probe is
    /// refused even while the world is being replaced. Checked at accept,
    /// before TLS or anything else is spent on the caller.
    bans: Mutex<HashMap<String, time::OffsetDateTime>>,
    /// The settings in force: `gom.toml`'s until a world says otherwise, and
    /// then whatever the world holds. Read when a connection opens, so a
    /// change reaches every connection opened after it.
    settings: std::sync::RwLock<Option<Arc<crate::config::Config>>>,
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
    /// The way to whichever world is attached, for telling it when
    /// connections come and go.
    link: OnceLock<Arc<crate::ipc::link::WorldLink>>,
    /// Who is holding a login cookie.
    ///
    /// Here rather than in the world because a cookie is what gets a browser
    /// back on its socket, and the point of the split is that a browser does
    /// not have to log in again because the world was replaced. Sessions were
    /// only ever kept in memory, so a restart used to end every one of them.
    logins: Mutex<crate::net::http::WebSessions>,
    /// Every game of Doom being played, by room.
    doom: crate::net::doom::Hall,
    /// Every room with a radio station on.
    radio: crate::net::radio::Tuner,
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
        let gate = Gate::made();
        let link = crate::ipc::link::WorldLink::detached();
        gate.speaks_through(Arc::clone(&link));
        (gate, link)
    }

    /// Give the gate the link to the world, so that it can be the one to tell
    /// each world which connections exist. Set once.
    pub fn speaks_through(&self, link: Arc<crate::ipc::link::WorldLink>) {
        let _ = self.link.set(link);
    }

    fn made() -> Arc<Gate> {
        Arc::new_cyclic(|me| Gate {
            me: me.clone(),
            ..Gate::default()
        })
    }

    /// Whether a new connection from this address is refused outright.
    ///
    /// The whitelist is asked first, so a whitelisted address gets in even
    /// if an old ban for it is still in the table.
    pub fn refuses(&self, host: &str) -> bool {
        let host = crate::net::guard::canonical_host(host);
        let config = self.config();
        if !config.security.bans
            || crate::net::guard::whitelisted(&host, &config.security.never_ban)
        {
            return false;
        }
        self.banned_at(&host, time::OffsetDateTime::now_utc())
    }

    fn banned_at(&self, host: &str, now: time::OffsetDateTime) -> bool {
        self.bans
            .lock()
            .ok()
            .is_some_and(|bans| bans.get(host).is_some_and(|until| *until > now))
    }

    /// Ban an address here and now, without waiting to hear back from the
    /// world. The world's next push carries the durable version; if the
    /// world was away and never heard, the next probe makes a new one.
    pub fn strike(&self, host: &str) {
        let hours = self.config().security.ban_hours.max(1);
        let until = time::OffsetDateTime::now_utc() + time::Duration::hours(i64::from(hours));
        if let Ok(mut bans) = self.bans.lock() {
            bans.insert(crate::net::guard::canonical_host(host), until);
        }
    }

    /// The world's table, replacing this one — never merged, or a pardon
    /// could not stick.
    fn adopt_bans(&self, pushed: Vec<crate::ipc::protocol::Ban>) {
        use time::format_description::well_known::Rfc3339;
        let table: HashMap<String, time::OffsetDateTime> = pushed
            .into_iter()
            .filter_map(|ban| {
                let until = time::OffsetDateTime::parse(&ban.until, &Rfc3339).ok()?;
                Some((crate::net::guard::canonical_host(&ban.host), until))
            })
            .collect();
        if let Ok(mut bans) = self.bans.lock() {
            *bans = table;
        }
    }

    /// Let expired bans go. On the hourly sweep: a stale entry costs one
    /// map slot and nothing else, since `banned_at` checks the time.
    pub fn sweep_bans(&self) {
        let now = time::OffsetDateTime::now_utc();
        if let Ok(mut bans) = self.bans.lock() {
            bans.retain(|_, until| *until > now);
        }
    }

    /// The settings in force. The defaults, for a gate nobody has configured.
    pub fn config(&self) -> Arc<crate::config::Config> {
        self.settings
            .read()
            .ok()
            .and_then(|held| held.clone())
            .unwrap_or_default()
    }

    /// Start with these, before any world has spoken: the file's.
    pub fn starts_with(&self, config: Arc<crate::config::Config>) {
        if let Ok(mut held) = self.settings.write() {
            *held = Some(config);
        }
    }

    /// These, if nothing has said otherwise yet. For whatever starts serving
    /// a gate that was built without any — a test, mostly.
    pub fn starts_with_if_unset(&self, config: Arc<crate::config::Config>) {
        if let Ok(mut held) = self.settings.write()
            && held.is_none()
        {
            *held = Some(config);
        }
    }

    /// The world's settings, which the gate now runs with.
    ///
    /// Most of what the gate reads is read when a connection opens, so storing
    /// these is most of the work. The rest is told here: Doom, whose settings
    /// are kept by the hall, and the certificate, which is only read again when
    /// something asks.
    pub fn adopt(&self, config: crate::config::Config) {
        let before = self.config();
        if *before == config {
            return;
        }
        let config = Arc::new(config);
        if before.doom != config.doom {
            self.plays_doom(crate::net::doom::Settings::from_config(&config));
        }
        if before.tls != config.tls {
            let held = self.certificates.lock().ok().and_then(|c| c.clone());
            if let Some(certificates) = held {
                match certificates.adopt(Arc::clone(&config)) {
                    Ok(()) => tracing::info!("TLS settings changed and applied"),
                    Err(e) => tracing::warn!(error = %e, "TLS settings changed, and TLS is off: {e}"),
                }
            }
        }
        self.starts_with(config);
    }

    /// The rooms on the air, for the `/radio` route.
    pub fn radio(&self) -> &crate::net::radio::Tuner {
        &self.radio
    }

    /// Say where Doom and its data are. Until this is called no game starts.
    pub fn plays_doom(&self, settings: crate::net::doom::Settings) {
        self.doom.configure(settings);
    }

    /// Where pictures for one page go. Given with the connection now; for
    /// tests that build one by hand.
    #[cfg(test)]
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
            Ok(mut connections) => self.say_to(&mut connections, who, &said),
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
    fn say_to(&self, connections: &mut HashMap<u64, Connection>, who: Dbref, text: &str) -> usize {
        let mut told = 0;
        for connection in connections.values_mut().filter(|c| c.who == Some(who)) {
            Gate::send_to(connection, Wire::Text(text.to_string()));
            told += 1;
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

    /// Register a connection without telling any world, for tests of the
    /// parts that do not involve one. Real connections come through
    /// [`Gate::open_terminal`] and [`Gate::open_page`].
    #[cfg(test)]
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

    /// The same, remembering which cookie got a browser here.
    #[cfg(test)]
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
                    told: false,
                    closing: false,
                    resume: None,
                },
            );
        }
    }

    /// A terminal has connected: remember it, and tell the world.
    pub fn open_terminal(
        &self,
        session: u64,
        out: mpsc::UnboundedSender<Wire>,
        closer: oneshot::Sender<()>,
        host: &str,
    ) {
        self.open(session, out, Some(closer), None, Client::Telnet, host, None, None);
    }

    /// A page has connected afresh: remember it, give it the token that will
    /// get it back here if its socket is lost, and tell the world.
    pub fn open_page(&self, session: u64, coming: Coming, host: &str, who: Dbref, cookie: String) {
        self.open(
            session,
            coming.out,
            Some(coming.closer),
            Some(coming.video),
            Client::Browser,
            host,
            Some(who),
            Some(cookie),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        &self,
        session: u64,
        out: mpsc::UnboundedSender<Wire>,
        closer: Option<oneshot::Sender<()>>,
        video: Option<tokio::sync::watch::Sender<Option<Arc<[u8]>>>>,
        client: Client,
        host: &str,
        who: Option<Dbref>,
        cookie: Option<String>,
    ) {
        let Ok(mut connections) = self.connections.lock() else { return };
        let resume = (client == Client::Browser).then(Resume::new);
        if let Some(resume) = &resume {
            // First, before anything the world says: the page has to have its
            // token before it has anything worth coming back for.
            let _ = out.send(Wire::Event(serde_json::json!({
                "type": "session",
                "resume": resume.token,
            })));
        }
        let mut connection = Connection {
            out,
            closer,
            client,
            host: host.to_string(),
            who,
            token: cookie,
            video,
            told: false,
            closing: false,
            resume,
        };
        // Told now if there is a world to tell, and otherwise by the next
        // world's hello — under the same lock either way, so it is one or the
        // other and never both.
        if let Some(link) = self.link.get()
            && link.present()
        {
            link.session(
                session,
                SessionEvent::Opened {
                    client,
                    host: connection.host.clone(),
                    who,
                },
            );
            connection.told = true;
        }
        connections.insert(session, connection);
    }

    /// Forget a connection, and tell the world if it knew of it.
    fn end(&self, connections: &mut HashMap<u64, Connection>, session: u64) {
        if let Some(connection) = connections.remove(&session)
            && connection.told
            && let Some(link) = self.link.get()
        {
            link.session(session, SessionEvent::Closed);
        }
    }

    /// A connection's socket has ended: end the connection, or keep it for its
    /// page to come back to.
    ///
    /// `generation` is which socket this was. One that a newer socket has
    /// already taken over from has nothing left to do here.
    pub fn ended(&self, session: u64, generation: u64, leaving: Leaving, graces: Graces) -> Ended {
        let Ok(mut connections) = self.connections.lock() else {
            return Ended::Closed;
        };
        let Some(connection) = connections.get_mut(&session) else {
            return Ended::Closed;
        };
        let current = connection.resume.as_ref().is_none_or(|r| r.generation == generation);
        if !current {
            return Ended::Replaced;
        }
        // Turned out by the world, or never a page: over now.
        if connection.closing || leaving == Leaving::Asked || connection.resume.is_none() {
            self.end(&mut connections, session);
            return Ended::Closed;
        }
        let now = tokio::time::Instant::now();
        let Some(resume) = connection.resume.as_mut() else {
            return Ended::Closed;
        };
        let until = match leaving {
            Leaving::Closed => now + graces.closed,
            _ => (resume.last_heard + graces.dropped).max(now + graces.closed),
        };
        resume.parked = Some((until, now));
        // Nothing to send to and nothing to ask: the socket that had these is
        // gone. What the world says meanwhile goes into the ring.
        connection.closer = None;
        connection.video = None;
        Ended::Parked { until }
    }

    /// The time a parked connection was kept for has run out. Ends it, if it
    /// is still parked — `false` if a page came back for it meanwhile.
    pub fn expire(&self, session: u64, generation: u64) -> bool {
        let Ok(mut connections) = self.connections.lock() else {
            return false;
        };
        let due = connections.get(&session).and_then(|c| c.resume.as_ref()).is_some_and(|r| {
            r.generation == generation
                && r.parked.is_some_and(|(until, _)| tokio::time::Instant::now() >= until)
        });
        if due {
            self.end(&mut connections, session);
        }
        due
    }

    /// Note that a page was heard from, for counting how long it has been away.
    pub fn heard_from(&self, session: u64) {
        if let Ok(mut connections) = self.connections.lock()
            && let Some(resume) = connections.get_mut(&session).and_then(|c| c.resume.as_mut())
        {
            resume.last_heard = tokio::time::Instant::now();
        }
    }

    /// Give a page its connection back.
    ///
    /// `seen` is how many frames it has had. Everything after that is sent
    /// again, ahead of anything new; a page that was reloaded (`fresh`) has had
    /// nothing, and is given the last lines of its text window instead, with
    /// the world asked to draw the rest. A socket still on the connection —
    /// one the page gave up on before this end noticed it was gone — is let go.
    ///
    /// The socket's channels come back unused if there is no such connection:
    /// a token that is unknown, has expired, or is somebody else's.
    pub fn resume(
        &self,
        token: &str,
        who: Dbref,
        seen: u64,
        fresh: bool,
        coming: Coming,
    ) -> Result<Resumed, Coming> {
        let Ok(mut connections) = self.connections.lock() else {
            return Err(coming);
        };
        let found = connections.iter_mut().find(|(_, c)| {
            c.who == Some(who) && !c.closing && c.resume.as_ref().is_some_and(|r| r.token == token)
        });
        let Some((&session, connection)) = found else {
            return Err(coming);
        };
        let Some(resume) = connection.resume.as_mut() else {
            return Err(coming);
        };
        let now = tokio::time::Instant::now();
        resume.generation += 1;
        resume.last_heard = now;
        let away = resume.parked.take().map(|(_, since)| now - since);
        let latest = resume.next - 1;
        let (frames, refresh, gap) = if fresh {
            (resume.recent_lines(), true, false)
        } else {
            match resume.since(seen) {
                Some(frames) => (frames, false, false),
                None => (Vec::new(), true, true),
            }
        };
        // The socket it was on, if it is still on one, is let go. Its own
        // cleanup will find it has been replaced.
        if let Some(old) = connection.closer.take() {
            let _ = old.send(());
        }
        // What it missed, before anything new: all of it under the lock, so
        // nothing the world says now can get ahead of what it said before.
        let _ = coming.out.send(Wire::Event(serde_json::json!({
            "type": "resumed",
            "seen": latest - frames.len() as u64,
            "gap": gap,
            "fresh": fresh,
        })));
        for frame in &frames {
            let _ = coming.out.send(frame.clone());
        }
        connection.out = coming.out;
        connection.closer = Some(coming.closer);
        connection.video = Some(coming.video);
        Ok(Resumed {
            session,
            generation: resume.generation,
            replayed: frames.len(),
            refresh,
            away,
        })
    }

    /// The world has gone: the next one has been told about none of these.
    pub fn world_gone(&self) {
        if let Ok(mut connections) = self.connections.lock() {
            for connection in connections.values_mut() {
                connection.told = false;
            }
        }
    }

    /// Tell a world that has just said hello about every connection it has not
    /// been told of.
    ///
    /// A connection somebody is logged in on comes back as `Rejoined` — no
    /// banner, no prompt, no announcement, because that player never went
    /// away. One still at the login prompt comes back as `Opened`: nobody was
    /// on it, so starting it again costs nothing but a second banner.
    fn reintroduce(&self, connections: &mut HashMap<u64, Connection>) {
        let Some(link) = self.link.get() else { return };
        let mut count = 0;
        for (&session, connection) in connections.iter_mut().filter(|(_, c)| !c.told) {
            let event = match connection.who {
                Some(who) => SessionEvent::Rejoined {
                    client: connection.client,
                    host: connection.host.clone(),
                    who,
                },
                None => SessionEvent::Opened {
                    client: connection.client,
                    host: connection.host.clone(),
                    who: None,
                },
            };
            link.session(session, event);
            connection.told = true;
            count += 1;
        }
        if count > 0 {
            tracing::info!(count, "handing the connections over");
        }
    }

    /// Forget a connection without telling anybody. For tests of the parts
    /// that do not involve a world.
    #[cfg(test)]
    pub fn detach(&self, session: u64) {
        if let Ok(mut connections) = self.connections.lock() {
            connections.remove(&session);
        }
    }

    /// Send a frame to one connection: numbered and kept, for a page, and
    /// sent on if a socket is on it.
    fn send_to(connection: &mut Connection, wire: Wire) {
        if let Some(resume) = connection.resume.as_mut() {
            resume.keep(&wire);
            if resume.parked.is_some() {
                return;
            }
        }
        let _ = connection.out.send(wire);
    }

    /// Act on one frame from the world.
    pub fn deliver(&self, frame: ToGate) {
        let Ok(mut connections) = self.connections.lock() else {
            return;
        };
        match frame {
            ToGate::Send { session, wire } => {
                if let Some(connection) = connections.get_mut(&session) {
                    // A send that fails means the far end has gone. Not worth
                    // reporting: the connection's own cleanup notices, and this
                    // path runs for every line of every command.
                    Gate::send_to(connection, wire);
                }
            }
            ToGate::Close { session } => {
                let parked = connections
                    .get(&session)
                    .and_then(|c| c.resume.as_ref())
                    .is_some_and(|r| r.parked.is_some());
                if parked {
                    // Nobody on it to close: it ends here, and the world that
                    // asked is told it has.
                    self.end(&mut connections, session);
                } else if let Some(connection) = connections.get_mut(&session) {
                    connection.closing = true;
                    if let Some(closer) = connection.closer.take() {
                        // The far end may already be gone, which is not an error.
                        let _ = closer.send(());
                    }
                }
                // The output channel is deliberately left in place. Whatever
                // was said on the way out is still queued on it, and dropping
                // it here would throw away the very message telling somebody
                // why they are being turned out.
            }
            ToGate::Hello(hello) => {
                // Everybody already here is introduced to the new world before
                // anything else is said, under the lock that new connections
                // are told about under — so each is told once.
                self.reintroduce(&mut connections);
                // The lock is let go first: reporting takes it again, and this
                // arm is inside it.
                let build = hello.build.clone();
                drop(connections);
                // A new world knows nothing of any game being played, and
                // would never say when one should end.
                self.doom.stop_all();
                // And the radio: the new world will say again what plays.
                self.radio.stop_all();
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
            ToGate::Settings { config } => {
                drop(connections);
                self.adopt(*config);
            }
            ToGate::Bans { bans } => {
                drop(connections);
                self.adopt_bans(bans);
            }
            ToGate::Radio { rooms } => {
                drop(connections);
                self.radio.retune(rooms, &self.config());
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
                self.say_to(&mut connections, who, &said);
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
        if let Ok(mut connections) = self.connections.lock() {
            self.say_to(&mut connections, who, text);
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

    #[test]
    fn a_pushed_ban_table_replaces_the_gates_own() {
        use time::format_description::well_known::Rfc3339;
        let (gate, _tx, _rx) = Gate::new();
        let mut config = crate::config::Config::default();
        config.security.never_ban = vec!["10.9.*".into()];
        gate.starts_with(Arc::new(config));

        // A provisional ban, made the instant a probe landed.
        gate.strike("203.0.113.9");
        assert!(gate.refuses("203.0.113.9"));
        assert!(!gate.refuses("203.0.113.10"));
        // The whitelist wins even over a ban already in the table.
        gate.strike("10.9.3.44");
        assert!(!gate.refuses("10.9.3.44"));

        // The world's push replaces the table whole: the provisional entry
        // goes, which is what lets a pardon stick, and the pushed one stands.
        let until = (time::OffsetDateTime::now_utc() + time::Duration::hours(1))
            .format(&Rfc3339)
            .unwrap();
        gate.deliver(ToGate::Bans {
            bans: vec![crate::ipc::protocol::Ban { host: "198.51.100.7".into(), until }],
        });
        assert!(!gate.refuses("203.0.113.9"), "a pardon did not stick");
        assert!(gate.refuses("198.51.100.7"));
        // IPv4 wrapped in IPv6 is the same caller.
        assert!(gate.refuses("::ffff:198.51.100.7"));

        // An expired entry refuses nobody, and the sweep lets it go.
        let past = (time::OffsetDateTime::now_utc() - time::Duration::hours(1))
            .format(&Rfc3339)
            .unwrap();
        gate.deliver(ToGate::Bans {
            bans: vec![crate::ipc::protocol::Ban { host: "198.51.100.7".into(), until: past }],
        });
        assert!(!gate.refuses("198.51.100.7"));
        gate.sweep_bans();
        assert_eq!(gate.bans.lock().unwrap().len(), 0);

        // The whole thing switched off refuses nobody.
        gate.strike("203.0.113.9");
        let mut off = crate::config::Config::default();
        off.security.bans = false;
        gate.starts_with(Arc::new(off));
        assert!(!gate.refuses("203.0.113.9"));
    }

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

    // ---- Pages that come back ----

    use crate::ipc::protocol::{Hello, ToWorld};

    const GRACES: Graces = Graces {
        dropped: std::time::Duration::from_secs(120),
        closed: std::time::Duration::from_secs(15),
    };

    /// A gate speaking to a world, and what that world is told.
    fn gate_with_world(
        present: bool,
    ) -> (
        Arc<Gate>,
        Arc<crate::ipc::link::WorldLink>,
        mpsc::UnboundedReceiver<ToWorld>,
    ) {
        let (gate, _tx, _rx) = Gate::new();
        let (link, told) = crate::ipc::link::WorldLink::new();
        link.set_present(present);
        gate.speaks_through(Arc::clone(&link));
        (gate, link, told)
    }

    fn events(told: &mut mpsc::UnboundedReceiver<ToWorld>) -> Vec<(u64, SessionEvent)> {
        let mut out = Vec::new();
        while let Ok(frame) = told.try_recv() {
            if let ToWorld::Session { session, event } = frame {
                out.push((session, event));
            }
        }
        out
    }

    fn coming() -> (Coming, mpsc::UnboundedReceiver<Wire>, oneshot::Receiver<()>) {
        let (out, heard) = mpsc::unbounded_channel();
        let (closer, closed) = oneshot::channel();
        let (video, _pictures) = tokio::sync::watch::channel(None);
        (Coming { out, closer, video }, heard, closed)
    }

    const ADA: Dbref = Dbref(4);

    /// A page on a connection of its own, and the token it was given.
    fn a_page(
        gate: &Gate,
        session: u64,
    ) -> (mpsc::UnboundedReceiver<Wire>, oneshot::Receiver<()>, String) {
        let (coming, mut heard, closed) = coming();
        gate.open_page(session, coming, "10.0.0.1", ADA, "cookie".into());
        let Ok(Wire::Event(first)) = heard.try_recv() else {
            panic!("the page was not given a token first");
        };
        assert_eq!(first["type"], "session");
        let token = first["resume"].as_str().unwrap().to_string();
        (heard, closed, token)
    }

    fn line(text: &str) -> ToGate {
        ToGate::Send {
            session: 1,
            wire: Wire::Text(text.into()),
        }
    }

    fn drained(heard: &mut mpsc::UnboundedReceiver<Wire>) -> Vec<Wire> {
        let mut out = Vec::new();
        while let Ok(wire) = heard.try_recv() {
            out.push(wire);
        }
        out
    }

    #[test]
    fn a_page_that_comes_back_has_its_own_connection_and_what_it_missed() {
        let (gate, _link, mut told) = gate_with_world(true);
        let (mut heard, _closed, token) = a_page(&gate, 1);
        gate.deliver(line("one"));
        gate.deliver(line("two"));
        assert_eq!(drained(&mut heard).len(), 2);

        // The socket is lost. The world hears nothing of it.
        assert!(matches!(gate.ended(1, 1, Leaving::Dropped, GRACES), Ended::Parked { .. }));
        gate.deliver(line("three"));
        gate.deliver(line("four"));
        let said: Vec<SessionEvent> = events(&mut told).into_iter().map(|(_, e)| e).collect();
        assert!(matches!(said.as_slice(), [SessionEvent::Opened { .. }]), "{said:?}");

        // Back, having had two.
        let (coming, mut again, _closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 2, false, coming) else {
            panic!("the page could not have its connection back");
        };
        assert_eq!((back.session, back.replayed, back.refresh), (1, 2, false));
        let frames = drained(&mut again);
        let Wire::Event(resumed) = &frames[0] else { panic!("{frames:?}") };
        assert_eq!((resumed["type"].as_str(), resumed["seen"].as_u64()), (Some("resumed"), Some(2)));
        assert_eq!(frames[1..], [Wire::Text("three".into()), Wire::Text("four".into())]);

        // And what comes next comes here.
        gate.deliver(line("five"));
        assert_eq!(drained(&mut again), [Wire::Text("five".into())]);
        assert!(events(&mut told).is_empty(), "the world was told something happened");
    }

    #[test]
    fn what_is_marked_live_is_counted_but_never_given_back() {
        let (gate, _link, _told) = gate_with_world(true);
        let (mut heard, _closed, token) = a_page(&gate, 1);
        let live = |n: u64| Wire::Event(json!({ "type": "board", "dbref": 9, "live": true, "stroke": { "p": [n, n] } }));
        gate.deliver(line("one"));
        gate.deliver(ToGate::Send { session: 1, wire: live(1) });
        gate.deliver(ToGate::Send { session: 1, wire: live(2) });
        gate.deliver(line("two"));
        assert_eq!(drained(&mut heard).len(), 4, "live frames still reach a page that is there");

        // Away for two more live frames and a line; back having counted four.
        assert!(matches!(gate.ended(1, 1, Leaving::Dropped, GRACES), Ended::Parked { .. }));
        gate.deliver(ToGate::Send { session: 1, wire: live(3) });
        gate.deliver(line("three"));
        gate.deliver(ToGate::Send { session: 1, wire: live(4) });
        let (returning, mut again, _closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 4, false, returning) else { panic!() };
        assert_eq!((back.replayed, back.refresh), (1, false), "the live frames were kept, or the count slipped");
        let frames = drained(&mut again);
        let Wire::Event(resumed) = &frames[0] else { panic!("{frames:?}") };
        // Counted from where the page will be once it has the one line: the
        // two live frames it never saw are numbered as if evicted.
        assert_eq!(resumed["seen"], 6);
        assert_eq!(frames[1..], [Wire::Text("three".into())]);
        // And the next frame lands in step.
        gate.deliver(line("four"));
        assert_eq!(drained(&mut again), [Wire::Text("four".into())]);

        // A reload gets its lines and nothing live.
        let _ = gate.ended(1, 1, Leaving::Closed, GRACES);
        let (coming, mut fresh, _closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 0, true, coming) else { panic!() };
        assert!(back.refresh);
        let frames = drained(&mut fresh);
        assert!(frames.iter().all(|f| !matches!(f, Wire::Event(e) if e["live"] == true)), "{frames:?}");
        assert_eq!(back.replayed, 4, "one, two, three, four");
    }

    #[test]
    fn a_page_that_gave_up_on_a_socket_this_end_thought_open_takes_it_over() {
        // Its own heartbeat went unanswered, so it opened another socket while
        // this end still had the first.
        let (gate, _link, mut told) = gate_with_world(true);
        let (_heard, mut closed, token) = a_page(&gate, 1);
        gate.deliver(line("into a socket that was already dead"));
        let (coming, mut again, _new_closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 0, false, coming) else { panic!() };
        assert_eq!(back.generation, 2);
        assert!(closed.try_recv().is_ok(), "the old socket was not let go");
        let frames = drained(&mut again);
        assert_eq!(frames[1], Wire::Text("into a socket that was already dead".into()));

        // The old socket's own ending finds it has been replaced.
        assert_eq!(gate.ended(1, 1, Leaving::Asked, GRACES), Ended::Replaced);
        let said = events(&mut told);
        assert_eq!(said.len(), 1, "{said:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_not_back_in_time_is_gone_and_the_world_is_told_once() {
        let (gate, _link, mut told) = gate_with_world(true);
        let (_heard, _closed, token) = a_page(&gate, 1);
        let _ = events(&mut told);
        let Ended::Parked { until } = gate.ended(1, 1, Leaving::Dropped, GRACES) else { panic!() };
        assert_eq!(until - tokio::time::Instant::now(), GRACES.dropped);

        tokio::time::advance(GRACES.dropped - std::time::Duration::from_secs(1)).await;
        assert!(!gate.expire(1, 1), "given up on early");
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        assert!(gate.expire(1, 1));
        assert!(matches!(events(&mut told).as_slice(), [(1, SessionEvent::Closed)]));
        assert!(!gate.expire(1, 1), "ended twice");
        assert!(events(&mut told).is_empty());

        // And it cannot be had back now.
        let (coming, _again, _closed) = coming();
        assert!(gate.resume(&token, ADA, 0, false, coming).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_tab_is_waited_for_less_than_a_lost_connection() {
        let (gate, _link, _told) = gate_with_world(true);
        let _page = a_page(&gate, 1);
        let Ended::Parked { until } = gate.ended(1, 1, Leaving::Closed, GRACES) else { panic!() };
        assert_eq!(until - tokio::time::Instant::now(), GRACES.closed);
    }

    #[tokio::test(start_paused = true)]
    async fn how_long_a_lost_page_is_waited_for_counts_from_when_it_was_last_heard() {
        // A socket found dead after a long silence has used up most of its
        // time already: the room should not wait the whole grace again.
        let (gate, _link, _told) = gate_with_world(true);
        let _page = a_page(&gate, 1);
        tokio::time::advance(std::time::Duration::from_secs(45)).await;
        let Ended::Parked { until } = gate.ended(1, 1, Leaving::Dropped, GRACES) else { panic!() };
        assert_eq!(until - tokio::time::Instant::now(), GRACES.dropped - std::time::Duration::from_secs(45));
    }

    #[test]
    fn somebody_the_world_turns_out_is_not_waited_for() {
        let (gate, _link, mut told) = gate_with_world(true);
        let (_heard, mut closed, _token) = a_page(&gate, 1);
        let _ = events(&mut told);
        gate.deliver(ToGate::Close { session: 1 });
        assert!(closed.try_recv().is_ok());
        assert_eq!(gate.ended(1, 1, Leaving::Asked, GRACES), Ended::Closed);
        assert!(matches!(events(&mut told).as_slice(), [(1, SessionEvent::Closed)]));

        // And one already parked ends at once, when the world asks.
        let (_heard, _closed, _token) = a_page(&gate, 2);
        let _ = gate.ended(2, 1, Leaving::Dropped, GRACES);
        let _ = events(&mut told);
        gate.deliver(ToGate::Close { session: 2 });
        assert!(matches!(events(&mut told).as_slice(), [(2, SessionEvent::Closed)]));
    }

    #[test]
    fn nobody_else_can_have_a_page_back() {
        let (gate, _link, _told) = gate_with_world(true);
        let (_heard, _closed, token) = a_page(&gate, 1);
        let _ = gate.ended(1, 1, Leaving::Dropped, GRACES);
        let (coming_a, _a, _ca) = coming();
        assert!(gate.resume(&token, Dbref(5), 0, false, coming_a).is_err(), "somebody else's");
        let (coming_b, _b, _cb) = coming();
        assert!(gate.resume("not the token", ADA, 0, false, coming_b).is_err());
    }

    #[test]
    fn a_page_that_missed_more_than_was_kept_is_drawn_again() {
        let (gate, _link, _told) = gate_with_world(true);
        let (_heard, _closed, token) = a_page(&gate, 1);
        let _ = gate.ended(1, 1, Leaving::Dropped, GRACES);
        for n in 0..(RING_FRAMES + 10) {
            gate.deliver(line(&format!("line {n}")));
        }
        let (coming, mut again, _closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 0, false, coming) else { panic!() };
        assert!(back.refresh, "a page that missed lines was not drawn again");
        assert_eq!(back.replayed, 0);
        let frames = drained(&mut again);
        let Wire::Event(resumed) = &frames[0] else { panic!() };
        assert_eq!(resumed["gap"], true);
    }

    #[test]
    fn the_worlds_settings_replace_the_files_and_reach_doom() {
        let (gate, _link, _told) = gate_with_world(true);
        let mut file = crate::config::Config::default();
        file.server.protocol_detect_ms = 250;
        gate.starts_with(Arc::new(file.clone()));
        assert_eq!(gate.config().server.protocol_detect_ms, 250);

        // What God set in the game, as the world tells it.
        let mut held = file.clone();
        held.server.protocol_detect_ms = 900;
        held.web.session_ttl_secs = 3600;
        held.doom.skill = 5;
        gate.deliver(ToGate::Settings { config: Box::new(held) });
        let now = gate.config();
        assert_eq!(now.server.protocol_detect_ms, 900);
        assert_eq!(now.web.session_ttl_secs, 3600);
        assert_eq!(gate.doom.settings().map(|s| s.skill), Some(5));

        // And a test that starts serving with its own does not undo them.
        gate.starts_with_if_unset(Arc::new(file));
        assert_eq!(gate.config().server.protocol_detect_ms, 900);
    }

    #[test]
    fn a_reloaded_page_is_given_its_text_back_and_drawn_again() {
        let (gate, _link, _told) = gate_with_world(true);
        let (_heard, _closed, token) = a_page(&gate, 1);
        gate.deliver(line("Bob says, \"hello\""));
        gate.deliver(ToGate::Send {
            session: 1,
            wire: Wire::Event(json!({ "type": "room", "name": "Limbo" })),
        });
        gate.deliver(ToGate::Send {
            session: 1,
            wire: Wire::Event(json!({ "type": "text", "text": "Ada says, \"hi\"", "said": 7 })),
        });
        let _ = gate.ended(1, 1, Leaving::Closed, GRACES);
        let (coming, mut again, _closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 0, true, coming) else { panic!() };
        assert!(back.refresh);
        assert_eq!(back.replayed, 2, "the room was sent again rather than drawn afresh");
        let frames = drained(&mut again);
        let Wire::Event(resumed) = &frames[0] else { panic!() };
        // Counted from where the page will be once it has these two.
        assert_eq!(resumed["seen"], 1);
        assert_eq!(frames[1], Wire::Text("Bob says, \"hello\"".into()));
    }

    #[test]
    fn a_reloaded_page_is_given_back_what_was_done_to_its_lines_in_order() {
        let (gate, _link, _told) = gate_with_world(true);
        let (_heard, _closed, token) = a_page(&gate, 1);
        let said = json!({ "type": "text", "text": "Ada says, \"helo\"", "said": 7 });
        let edited = json!({ "type": "said_edited", "said": 7, "text": "Ada says, \"hello\"" });
        let reacted = json!({ "type": "reacted", "said": 7, "reactions": [{ "emoji": "👍", "count": 1 }] });
        for event in [&said, &json!({ "type": "room", "name": "Limbo" }), &edited, &reacted] {
            gate.deliver(ToGate::Send { session: 1, wire: Wire::Event(event.clone()) });
        }
        let _ = gate.ended(1, 1, Leaving::Closed, GRACES);
        let (coming, mut again, _closed) = coming();
        let Ok(back) = gate.resume(&token, ADA, 0, true, coming) else { panic!() };
        assert_eq!(back.replayed, 3, "the edit and the reaction were not given back with the line");
        let frames = drained(&mut again);
        assert_eq!(frames[1], Wire::Event(said));
        assert_eq!(frames[2], Wire::Event(edited));
        assert_eq!(frames[3], Wire::Event(reacted));
    }

    #[test]
    fn each_connection_is_told_to_a_world_once() {
        let (gate, link, mut told) = gate_with_world(false);
        // No world: nobody told yet.
        let (terminal, _t, _tc) = {
            let (out, heard) = mpsc::unbounded_channel();
            let (closer, closed) = oneshot::channel();
            gate.open_terminal(1, out, closer, "10.0.0.1");
            (1u64, heard, closed)
        };
        let _page = a_page(&gate, 2);
        assert!(events(&mut told).is_empty(), "told a world that was not there");

        // It says hello: both, once.
        link.set_present(true);
        gate.deliver(ToGate::Hello(Hello::world()));
        let said = events(&mut told);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said.iter().any(|(s, e)| *s == terminal && matches!(e, SessionEvent::Opened { .. })));
        assert!(said.iter().any(|(s, e)| *s == 2 && matches!(e, SessionEvent::Rejoined { .. })));

        // One arriving now is told as it arrives, and not again.
        let _later = a_page(&gate, 3);
        gate.deliver(ToGate::Hello(Hello::world()));
        let said = events(&mut told);
        assert!(matches!(said.as_slice(), [(3, SessionEvent::Opened { .. })]), "{said:?}");

        // The world is replaced. One that goes before the next is here was
        // never known to it, and it is not told that it went.
        gate.world_gone();
        link.set_present(false);
        assert_eq!(gate.ended(1, 0, Leaving::Asked, GRACES), Ended::Closed);
        link.set_present(true);
        gate.deliver(ToGate::Hello(Hello::world()));
        let mut said: Vec<u64> = events(&mut told).into_iter().map(|(s, _)| s).collect();
        said.sort();
        assert_eq!(said, [2, 3]);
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
