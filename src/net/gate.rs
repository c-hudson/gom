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
}

impl Gate {
    /// Build a gate and the channel the world talks to it on.
    pub fn new() -> (Arc<Gate>, mpsc::UnboundedSender<ToGate>, mpsc::UnboundedReceiver<ToGate>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(Gate::default()), tx, rx)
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

    /// Move a connection from one session id to another.
    ///
    /// A telnet connection is given an id before anyone has connected on it and
    /// a second when somebody does, and both the banner and the way to close it
    /// have to survive that. Moving the entry keeps the closer, which
    /// re-attaching would drop — and a connection with no closer is one `@boot`
    /// cannot end until the player happens to type something.
    pub fn rename(&self, from: u64, to: u64) {
        if let Ok(mut connections) = self.connections.lock()
            && let Some(connection) = connections.remove(&from)
        {
            connections.insert(to, connection);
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
            // Nothing else has a far end yet. `Identified` and `Answer` are
            // read in 17.4, when the cookies move here; `GoingDown` in 17.5,
            // when there is a process to bring back.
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
    fn a_renamed_connection_keeps_the_way_to_close_it() {
        // A telnet connection is renamed the moment somebody logs in on it.
        // Re-attaching instead of moving would drop the closer, and a
        // connection with no closer is one `@boot` cannot end until the player
        // happens to type something.
        let (gate, mut heard, mut closed) = gate_with_one();
        gate.rename(1, 7);

        gate.deliver(ToGate::Send {
            session: 7,
            wire: Wire::Text("Limbo".into()),
        });
        assert_eq!(heard.try_recv().unwrap(), Wire::Text("Limbo".into()));

        gate.deliver(ToGate::Close { session: 7 });
        assert!(closed.try_recv().is_ok(), "the closer was lost in the rename");
    }

    #[test]
    fn a_renamed_connection_is_no_longer_at_its_old_id() {
        let (gate, mut heard, _closed) = gate_with_one();
        gate.rename(1, 7);
        gate.deliver(ToGate::Send {
            session: 1,
            wire: Wire::Text("stale".into()),
        });
        assert!(heard.try_recv().is_err(), "the old id still reaches it");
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
