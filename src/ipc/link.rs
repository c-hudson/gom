//! The wire, driven from both ends.
//!
//! [`protocol`](super::protocol) says what may be sent and
//! [`frame`](super::frame) says how it is written down. This is the part that
//! actually keeps two halves talking: a task at each end, a way for the gate to
//! ask the world a question and be answered, and — the part that matters — a
//! definite answer when there is no world at all, because there are moments
//! when there is not and a browser waiting for ever is worse than a browser
//! told to come back.
//!
//! Both ends are written against `AsyncRead + AsyncWrite`, so the tests below
//! run the whole protocol over `tokio::io::duplex` in one process and the
//! server runs it over a Unix socket between two. Nothing here knows which.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};

use super::frame;
use super::protocol::{Call, Hello, Reply, SessionEvent, ToGate, ToWorld};

/// How long the gate waits for the world to answer a question.
///
/// Generous, because verifying a password is argon2 and deliberately slow. Not
/// unbounded, because a world that has wedged would otherwise pile up every
/// browser that asked it anything.
pub const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The gate's end of the wire.
///
/// Holds no socket: it puts frames on a channel and a task does the writing, so
/// nothing that wants to talk to the world ever waits on a socket while holding
/// a lock.
pub struct WorldLink {
    /// Where frames go, when there is a world to send them to.
    ///
    /// Replaced rather than rebuilt when a world is: everything holding a link
    /// — every connection, every HTTP handler — keeps the same one across a
    /// restart, and simply finds it working again.
    outbound: Mutex<Option<mpsc::UnboundedSender<ToWorld>>>,
    /// Questions asked and not yet answered, by call id.
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next_call: AtomicU64,
    /// Whether a world is attached and has finished its handshake.
    present: AtomicBool,
}

impl WorldLink {
    /// A link with no world on the other end yet.
    pub fn detached() -> Arc<WorldLink> {
        Arc::new(WorldLink {
            outbound: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            next_call: AtomicU64::new(1),
            present: AtomicBool::new(false),
        })
    }

    /// A link with a channel already on it, for tests and for one process.
    pub fn new() -> (Arc<WorldLink>, mpsc::UnboundedReceiver<ToWorld>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let link = WorldLink::detached();
        link.attach(tx);
        (link, rx)
    }

    /// Point the link at a world that has just started.
    pub fn attach(&self, outbound: mpsc::UnboundedSender<ToWorld>) {
        if let Ok(mut held) = self.outbound.lock() {
            *held = Some(outbound);
        }
    }

    fn send(&self, message: ToWorld) -> bool {
        match self.outbound.lock() {
            Ok(held) => held.as_ref().is_some_and(|tx| tx.send(message).is_ok()),
            Err(_) => false,
        }
    }

    /// Whether there is a world to talk to.
    pub fn present(&self) -> bool {
        self.present.load(Ordering::Acquire)
    }

    pub fn set_present(&self, present: bool) {
        self.present.store(present, Ordering::Release);
        if !present {
            // Everybody waiting is told, rather than left waiting for a world
            // that is not coming back. A page that gets an answer can say what
            // happened; a page that gets nothing can only spin.
            self.fail_everything_pending();
        }
    }

    /// Wait for a world to finish saying hello.
    ///
    /// Called once, before the first connection is accepted. Without it the
    /// very first request races the handshake and is told the world is away —
    /// which is true for about a millisecond and utterly baffling to whoever
    /// gets it. Giving up after the timeout rather than waiting for ever, so a
    /// world that will never arrive does not leave the gate silent: it will
    /// serve, and say the world is away, which is at least an answer.
    pub async fn wait_until_present(&self, patience: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + patience;
        while !self.present() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        true
    }

    /// Tell the world something about a connection. Nothing comes back.
    pub fn session(&self, session: u64, event: SessionEvent) {
        // Dropped when there is no world. A line typed during a restart is
        // lost, which is the honest outcome: the world that would have run it
        // is gone and the one replacing it never heard it. The player sees
        // nothing happen and types it again.
        self.send(ToWorld::Session { session, event });
    }

    /// Tell the world an address sent an attack probe. Nothing comes back.
    ///
    /// Dropped when there is no world, like [`WorldLink::session`] — the gate
    /// has already banned the address itself, and the next probe after the
    /// world returns makes the record.
    pub fn struck(&self, host: String, url: String, matched: Option<String>) {
        self.send(ToWorld::Struck { host, url, matched });
    }

    /// Ask the world to replace itself with the binary on disk — SIGHUP's
    /// half of `@reload`. `false` when there is no world to ask: during a
    /// restart, when the one being started is already the binary on disk.
    pub fn reload(&self) -> bool {
        self.send(ToWorld::Reload)
    }

    /// Ask the world a question and wait for the answer.
    ///
    /// Answers [`Reply::Away`] rather than waiting when there is no world —
    /// during a restart, or before the first one has finished starting. That
    /// is the whole reason this returns a `Reply` instead of an `Option`:
    /// every caller has to say something to somebody, and "come back in a
    /// moment" is a better thing to say than nothing at all.
    pub async fn ask(&self, call: Call) -> Reply {
        if !self.present() {
            return Reply::Away;
        }
        let id = self.next_call.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.pending.lock() {
            Ok(mut pending) => {
                pending.insert(id, tx);
            }
            Err(_) => return Reply::Away,
        }
        if !self.send(ToWorld::Ask { id, call }) {
            self.forget(id);
            return Reply::Away;
        }
        match tokio::time::timeout(ANSWER_TIMEOUT, rx).await {
            Ok(Ok(reply)) => reply,
            // The world answered nothing, or went away mid-question.
            Ok(Err(_)) => Reply::Away,
            Err(_) => {
                self.forget(id);
                tracing::warn!(id, "the world did not answer in time");
                Reply::Away
            }
        }
    }

    /// Hand an answer to whoever asked for it.
    fn answer(&self, id: u64, reply: Reply) {
        if let Ok(mut pending) = self.pending.lock()
            && let Some(waiting) = pending.remove(&id)
        {
            let _ = waiting.send(reply);
        }
    }

    fn forget(&self, id: u64) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&id);
        }
    }

    fn fail_everything_pending(&self) {
        let waiting: Vec<oneshot::Sender<Reply>> = match self.pending.lock() {
            Ok(mut pending) => pending.drain().map(|(_, tx)| tx).collect(),
            Err(_) => return,
        };
        for tx in waiting {
            let _ = tx.send(Reply::Away);
        }
    }
}

/// What the gate does with a frame that is not an answer.
///
/// A trait rather than a concrete type so the tests below can watch the wire
/// without building a gate, and so `gate::Gate` does not have to know this
/// module exists.
pub trait GateEars: Send + Sync + 'static {
    fn heard(&self, frame: ToGate);
}

/// Run the gate's end until the world goes away.
///
/// Returns `Ok(true)` when the world said goodbye on purpose and `Ok(false)`
/// when the socket simply ended — the difference between a restart handing
/// over and a world that has crashed, which the caller does different things
/// about.
pub async fn run_gate_side<S>(
    link: Arc<WorldLink>,
    ears: Arc<dyn GateEars>,
    stream: S,
    mut outbound: mpsc::UnboundedReceiver<ToWorld>,
) -> std::io::Result<bool>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);

    // The handshake, before anything else is written: a peer speaking another
    // version is refused plainly rather than muddled through.
    frame::write(&mut writer, &ToWorld::Hello(Hello::gate()).encode()?).await?;

    let writing = tokio::spawn(async move {
        while let Some(message) = outbound.recv().await {
            let Ok(parts) = message.encode() else { continue };
            // One message too large to cross is dropped on its own, rather
            // than taken for a broken connection and everything after it
            // dropped with it.
            if !frame::fits(&parts) {
                tracing::warn!(bytes = parts.head.len() + parts.body.len(), "a message to the world was too large to send, and was dropped");
                continue;
            }
            if frame::write(&mut writer, &parts).await.is_err() {
                break;
            }
        }
    });

    let mut greeted = false;
    let mut deliberate = false;
    let outcome = loop {
        let parts = match frame::read(&mut reader).await {
            Ok(Some(parts)) => parts,
            // Between messages: the far end finished cleanly.
            Ok(None) => break Ok(deliberate),
            Err(e) => break Err(e),
        };
        let Ok(message) = ToGate::decode(parts) else {
            tracing::warn!("the world sent something this build cannot read");
            continue;
        };
        match message {
            ToGate::Hello(hello) => match hello.check() {
                Ok(()) => {
                    greeted = true;
                    link.set_present(true);
                    tracing::info!(build = %hello.build, "the world is here");
                    // Handed on rather than kept: the gate is what remembers
                    // across a restart, and what has something to compare to.
                    ears.heard(ToGate::Hello(hello));
                }
                Err(why) => {
                    tracing::error!(why, "refusing to talk to this world");
                    break Ok(false);
                }
            },
            ToGate::Answer { id, reply } => link.answer(id, reply),
            ToGate::GoingDown { reason, who } => {
                tracing::info!(reason, "the world is going down on purpose");
                deliberate = true;
                // Whoever asked, and what this world was, handed to the gate
                // to give to the next one — which will never have heard of
                // either.
                ears.heard(ToGate::GoingDown { reason, who });
            }
            other => {
                if !greeted {
                    tracing::warn!("the world spoke before saying hello");
                }
                ears.heard(other);
            }
        }
    };

    link.set_present(false);
    writing.abort();
    outcome
}

/// One side of the world's end: what to do with a frame that has arrived.
///
/// The world half is a trait too, so that the dispatcher can be tested without
/// a `Hub` and so that `ipc` does not have to know what a `Hub` is.
pub trait WorldEars: Send + Sync + 'static {
    fn heard(&self, session: u64, event: SessionEvent);
    /// An address sent an attack probe; `matched` names the pattern that
    /// earned it an instant ban, `None` is a shape reported for the tally.
    fn struck(&self, host: String, url: String, matched: Option<String>);
    /// The operator sent SIGHUP: go down to be replaced, as `@reload` would.
    fn reload(&self) {}
    /// Answer a question. Runs on the world's task, so it may take the lock.
    fn asked(&self, call: Call) -> Reply;
}

/// Run the world's end until the gate goes away.
pub async fn run_world_side<S>(
    ears: Arc<dyn WorldEars>,
    stream: S,
    outbound: mpsc::UnboundedSender<ToGate>,
    mut to_write: mpsc::UnboundedReceiver<ToGate>,
) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    frame::write(&mut writer, &ToGate::Hello(Hello::world()).encode()?).await?;

    let writing = tokio::spawn(async move {
        while let Some(message) = to_write.recv().await {
            let Ok(parts) = message.encode() else { continue };
            // As on the other end: too large is one message lost, not the
            // connection.
            if !frame::fits(&parts) {
                tracing::warn!(bytes = parts.head.len() + parts.body.len(), "a message to the gate was too large to send, and was dropped");
                continue;
            }
            if frame::write(&mut writer, &parts).await.is_err() {
                break;
            }
        }
        // Whatever the world said last is written before this end goes quiet,
        // which is what makes a goodbye actually arrive.
    });

    let outcome = loop {
        let parts = match frame::read(&mut reader).await {
            Ok(Some(parts)) => parts,
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        };
        let Ok(message) = ToWorld::decode(parts) else {
            tracing::warn!("the gate sent something this build cannot read");
            continue;
        };
        match message {
            ToWorld::Hello(hello) => {
                if let Err(why) = hello.check() {
                    tracing::error!(why, "refusing to talk to this gate");
                    break Ok(());
                }
                // Kept rather than only logged: this is the only time the
                // world is told what the half in front of it is running, and
                // `@reload` needs it to say which half is behind.
                crate::exe::remember_gate(&hello.build);
                tracing::info!(build = %hello.build, "the gate is here");
            }
            ToWorld::Session { session, event } => ears.heard(session, event),
            ToWorld::Struck { host, url, matched } => ears.struck(host, url, matched),
            ToWorld::Reload => ears.reload(),
            ToWorld::Ask { id, call } => {
                // Off the reading task. Two of these calls are deliberately
                // slow — argon2, and decoding a photograph — and doing them
                // here would stop the world hearing anything anyone typed
                // while a password was being checked.
                let ears = Arc::clone(&ears);
                let outbound = outbound.clone();
                tokio::task::spawn_blocking(move || {
                    let reply = ears.asked(call);
                    // Back on the same channel as everything else, so an answer
                    // cannot overtake output that was produced before it.
                    let _ = outbound.send(ToGate::Answer { id, reply });
                });
            }
        }
    };

    writing.abort();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::object::Dbref;
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Deaf {
        count: AtomicUsize,
    }

    impl GateEars for Deaf {
        fn heard(&self, _frame: ToGate) {
            self.count.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[tokio::test]
    async fn a_question_asked_with_no_world_is_answered_at_once() {
        // The property everything else depends on: a browser is never left
        // waiting for a world that is not there. "Come back in a moment" is a
        // better thing to say than nothing.
        let (link, _outbound) = WorldLink::new();
        assert!(!link.present());
        let reply = link.ask(Call::Splash).await;
        assert_eq!(reply, Reply::Away);
    }

    #[tokio::test]
    async fn a_question_reaches_the_world_and_the_answer_comes_back() {
        let (link, mut outbound) = WorldLink::new();
        link.set_present(true);

        let asking = {
            let link = Arc::clone(&link);
            tokio::spawn(async move {
                link.ask(Call::GuestLogin {
                    host: "10.0.0.1".into(),
                })
                .await
            })
        };

        let ToWorld::Ask { id, call } = outbound.recv().await.expect("nothing was sent") else {
            panic!("that is not a question");
        };
        assert!(matches!(call, Call::GuestLogin { .. }));
        link.answer(
            id,
            Reply::LoggedIn {
                who: Dbref::new(9),
                name: "Helium_Guest".into(),
            },
        );

        assert_eq!(
            asking.await.unwrap(),
            Reply::LoggedIn {
                who: Dbref::new(9),
                name: "Helium_Guest".into()
            }
        );
    }

    #[tokio::test]
    async fn a_world_that_goes_away_mid_question_does_not_leave_anyone_waiting() {
        // What a restart does to whoever was mid-request. They get an answer
        // saying so, and the page can retry; without this they would hang
        // until the timeout, which is half a minute of nothing.
        let (link, mut outbound) = WorldLink::new();
        link.set_present(true);
        let asking = {
            let link = Arc::clone(&link);
            tokio::spawn(async move { link.ask(Call::Splash).await })
        };
        let _ = outbound.recv().await.expect("nothing was sent");

        link.set_present(false);
        assert_eq!(asking.await.unwrap(), Reply::Away);
    }

    #[tokio::test]
    async fn two_questions_at_once_get_their_own_answers() {
        // Call ids exist for exactly this: two browsers asking different
        // things must not be handed each other's answers.
        let (link, mut outbound) = WorldLink::new();
        link.set_present(true);

        let first = {
            let link = Arc::clone(&link);
            tokio::spawn(async move { link.ask(Call::Splash).await })
        };
        let ToWorld::Ask { id: one, .. } = outbound.recv().await.unwrap() else {
            panic!()
        };
        let second = {
            let link = Arc::clone(&link);
            tokio::spawn(async move {
                link.ask(Call::GuestLogin {
                    host: "h".into(),
                })
                .await
            })
        };
        let ToWorld::Ask { id: two, .. } = outbound.recv().await.unwrap() else {
            panic!()
        };
        assert_ne!(one, two, "two questions were given one name");

        // Answered out of order, which is allowed and has to work.
        link.answer(two, Reply::NotFound);
        link.answer(
            one,
            Reply::Bytes {
                content_type: "image/jpeg".into(),
                etag: "e".into(),
                from: 0,
                total: 3,
                bytes: vec![1, 2, 3],
            },
        );
        assert!(matches!(first.await.unwrap(), Reply::Bytes { .. }));
        assert_eq!(second.await.unwrap(), Reply::NotFound);
    }

    #[tokio::test]
    async fn the_gate_refuses_a_world_that_speaks_another_version() {
        // Two halves out of step is a real failure mode, not a hypothetical:
        // they are replaced separately, which is the whole point.
        let (mine, theirs) = tokio::io::duplex(4096);
        let (link, outbound) = WorldLink::new();
        let ears: Arc<dyn GateEars> = Arc::new(Deaf::default());

        let gate = tokio::spawn(run_gate_side(Arc::clone(&link), ears, mine, outbound));

        let (mut reader, mut writer) = tokio::io::split(theirs);
        // Read the gate's hello, then answer with a version from the future.
        let _ = frame::read(&mut reader).await.unwrap().unwrap();
        let wrong = ToGate::Hello(Hello {
            version: super::super::protocol::VERSION + 1,
            who: "world".into(),
            build: String::new(),
        });
        frame::write(&mut writer, &wrong.encode().unwrap())
            .await
            .unwrap();

        assert!(
            !gate.await.unwrap().unwrap(),
            "a refused handshake looked like a deliberate goodbye"
        );
        assert!(!link.present(), "it started talking to a world it cannot read");
    }

    #[tokio::test]
    async fn a_deliberate_goodbye_is_told_apart_from_a_crash() {
        // The gate does different things about each: one is a restart to wait
        // out, the other is a world that fell over.
        let (mine, theirs) = tokio::io::duplex(4096);
        let (link, outbound) = WorldLink::new();
        let ears: Arc<dyn GateEars> = Arc::new(Deaf::default());
        let gate = tokio::spawn(run_gate_side(Arc::clone(&link), ears, mine, outbound));

        let (mut reader, mut writer) = tokio::io::split(theirs);
        let _ = frame::read(&mut reader).await.unwrap().unwrap();
        for message in [
            ToGate::Hello(Hello::world()),
            ToGate::GoingDown {
                reason: "@reload".into(),
                who: None,
            },
        ] {
            frame::write(&mut writer, &message.encode().unwrap())
                .await
                .unwrap();
        }
        drop(writer);
        drop(reader);

        assert!(gate.await.unwrap().unwrap(), "a restart looked like a crash");
    }

    #[tokio::test]
    async fn a_world_that_simply_stops_looks_like_a_crash() {
        let (mine, theirs) = tokio::io::duplex(4096);
        let (link, outbound) = WorldLink::new();
        let ears: Arc<dyn GateEars> = Arc::new(Deaf::default());
        let gate = tokio::spawn(run_gate_side(Arc::clone(&link), ears, mine, outbound));

        let (mut reader, mut writer) = tokio::io::split(theirs);
        let _ = frame::read(&mut reader).await.unwrap().unwrap();
        frame::write(&mut writer, &ToGate::Hello(Hello::world()).encode().unwrap())
            .await
            .unwrap();
        drop(writer);
        drop(reader);

        assert!(!gate.await.unwrap().unwrap(), "a crash looked like a restart");
    }

    #[tokio::test]
    async fn a_message_too_large_to_cross_is_dropped_on_its_own() {
        // It used to be written, refused, and taken for a broken connection:
        // everything after it, from everybody, stopped crossing until the
        // server was restarted.
        let (mine, theirs) = tokio::io::duplex(64 * 1024);
        let (link, outbound) = WorldLink::new();
        let ears: Arc<dyn GateEars> = Arc::new(Deaf::default());
        let _gate = tokio::spawn(run_gate_side(Arc::clone(&link), ears, mine, outbound));
        link.session(
            1,
            SessionEvent::Message {
                body: "x".repeat(frame::MAX_HEAD as usize + 10),
            },
        );
        link.session(
            1,
            SessionEvent::Message {
                body: "look".into(),
            },
        );

        let (mut reader, _writer) = tokio::io::split(theirs);
        let _hello = frame::read(&mut reader).await.unwrap().unwrap();
        let next = frame::read(&mut reader).await.unwrap().unwrap();
        let Ok(ToWorld::Session {
            event: SessionEvent::Message { body },
            ..
        }) = ToWorld::decode(next)
        else {
            panic!("the next message did not arrive");
        };
        assert_eq!(body, "look");
    }

    #[tokio::test]
    async fn output_for_a_connection_is_handed_to_the_gate() {
        let (mine, theirs) = tokio::io::duplex(4096);
        let (link, outbound) = WorldLink::new();
        let deaf = Arc::new(Deaf::default());
        let ears: Arc<dyn GateEars> = deaf.clone();
        let gate = tokio::spawn(run_gate_side(Arc::clone(&link), ears, mine, outbound));

        let (mut reader, mut writer) = tokio::io::split(theirs);
        let _ = frame::read(&mut reader).await.unwrap().unwrap();
        for message in [
            ToGate::Hello(Hello::world()),
            ToGate::Send {
                session: 1,
                wire: crate::net::Wire::Text("Limbo".into()),
            },
            ToGate::Close { session: 1 },
        ] {
            frame::write(&mut writer, &message.encode().unwrap())
                .await
                .unwrap();
        }
        drop(writer);
        drop(reader);
        let _ = gate.await.unwrap();

        // Three: the two above, and the world's `Hello` — which is handed on
        // as well, because the gate is the half that remembers across a
        // restart and so the half with something to compare a build against.
        assert_eq!(
            deaf.count.load(Ordering::Relaxed),
            3,
            "the gate was not given every frame"
        );
    }
}
