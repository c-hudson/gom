//! The world, answering the gate.
//!
//! Everything that arrives over the wire lands here and is turned into a call
//! on the [`Hub`]. The two directions are deliberately different shapes:
//!
//! * A **session event** is told, not asked. A line typed, a browser frame, a
//!   connection that has gone. Whatever the world says back it says through
//!   its own channel, tagged with the session — which is how output reaches
//!   somebody who never asked a question, like a room they were standing in
//!   changing around them.
//! * A **call** is asked and answered. The handful of things HTTP cannot do
//!   without the world: check a password, make a character, serve a picture.
//!
//! Nothing else crosses. That is what keeps a restart from taking the login
//! page down with it.

use std::sync::Arc;

use crate::config::Config;
use crate::db::object::Dbref;
use crate::ipc::link::WorldEars;
use crate::ipc::protocol::{Call, Client, Reply, SessionEvent, ToGate};
use crate::net::Shared;

/// The world's end of the wire.
pub struct Service {
    pub hub: Shared,
    pub config: Arc<Config>,
}

impl Service {
    pub fn new(hub: Shared, config: Arc<Config>) -> Arc<Service> {
        Arc::new(Service { hub, config })
    }
}

impl WorldEars for Service {
    fn heard(&self, session: u64, event: SessionEvent) {
        let Ok(mut hub) = self.hub.lock() else { return };
        match event {
            SessionEvent::Opened { client, host, who } => {
                // A new connection has been shown nothing, whatever its number
                // was last time the gate was started.
                hub.lose_shares(session);
                match (client, who) {
                // A browser has already proved who it is with a cookie the
                // gate checked; a terminal has not, and is put through the
                // login prompt.
                (Client::Browser, Some(who)) => {
                    hub.browser_opened(session, who, &host, &self.config)
                }
                (Client::Browser, None) => {
                    tracing::warn!(session, "a browser arrived without a character");
                }
                (Client::Telnet, _) => hub.opened(session, &host, &self.config.server.name),
                }
            }
            SessionEvent::Rejoined { client, host, who } => {
                hub.rejoined(session, who, &host, client, &self.config)
            }
            SessionEvent::Input { line } => {
                if !hub.input(session, &line) {
                    // The world has decided this connection is over — `quit`
                    // at the prompt, or too many wrong passwords. It cannot
                    // close a socket itself, so it asks.
                    hub.close_session(session);
                }
            }
            SessionEvent::Message { body } => hub.message(session, &body),
            SessionEvent::Closed => hub.closed(session),
            SessionEvent::Refreshed => hub.refreshed(session, &self.config),
        }
    }

    fn struck(&self, host: String, url: String, matched: Option<String>) {
        let Ok(mut hub) = self.hub.lock() else { return };
        hub.struck(&host, &url, matched.as_deref());
    }

    fn reload(&self) {
        let Ok(mut hub) = self.hub.lock() else { return };
        hub.reload_asked("SIGHUP to the gate");
    }

    fn asked(&self, call: Call) -> Reply {
        match call {
            Call::Authenticate {
                name,
                password,
                host,
            } => {
                let Ok(mut hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                match hub.authenticate(&name, &password, &host) {
                    Ok(who) => named(&hub, who),
                    Err(e) => {
                        hub.record_failed_login(&name, &host);
                        // The message does not say which half was wrong, so
                        // this cannot be used to find out which characters
                        // exist.
                        Reply::Refused {
                            message: e.to_string(),
                        }
                    }
                }
            }
            Call::CreateCharacter {
                name,
                password,
                host,
            } => {
                let Ok(mut hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                match hub.create_character(&name, &password, &host) {
                    Ok(who) => named(&hub, who),
                    Err(e) => Reply::Refused {
                        message: e.to_string(),
                    },
                }
            }
            Call::GuestLogin { host } => {
                let Ok(mut hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                match hub.guest_login(&host) {
                    Ok(who) => named(&hub, who),
                    Err(e) => Reply::Refused {
                        message: e.to_string(),
                    },
                }
            }
            // A path the gate had no route for and no file to answer with.
            // Held under the lock for its whole length, which is what keeps
            // this cheap enough to be safe: a world route reads what is
            // already in memory. Anything that wants to touch the disk should
            // follow `Call::Picture` below and let the lock go first.
            Call::Route {
                method,
                path,
                query,
                viewer,
                body,
            } => {
                // A shared picture's address is a file, so it is fetched the
                // way a picture is: decided under the lock, read after it.
                if method == "GET" && path.starts_with("/shared/") {
                    let errand = {
                        let Ok(hub) = self.hub.lock() else {
                            return Reply::Away;
                        };
                        crate::net::shared::answer_link(&hub.world, &path)
                    };
                    return match crate::net::pictures::run_errand(errand, None) {
                        Reply::Bytes { content_type, bytes, .. } => Reply::Served {
                            status: 200,
                            content_type,
                            body: bytes,
                        },
                        other => other,
                    };
                }
                let Ok(hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                crate::net::routes::answer(&hub, &method, &path, &query, viewer, &body)
            }
            // No lock: the page is part of the program, not of the world.
            Call::Asset { path, tag_only } => match crate::web_assets::get(&path) {
                Some(asset) => Reply::Bytes {
                    content_type: asset.content_type.to_string(),
                    etag: format!("\"{}\"", asset.tag),
                    from: 0,
                    total: asset.bytes.len() as u64,
                    bytes: if tag_only { Vec::new() } else { asset.bytes.to_vec() },
                },
                None => Reply::NotFound,
            },
            Call::Splash => {
                let Ok(hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                crate::net::pictures::answer_splash(&hub, &self.config)
            }
            // Two halves on purpose, and the brace is doing the work: the
            // permission question is answered holding the world lock, and the
            // disk read happens after it has been let go. Everything on this
            // server — every typed line, the scheduler, the journal — goes
            // through that one lock, and a whole file read while holding it is
            // one person's picture becoming everybody's pause.
            Call::Picture {
                viewer,
                target,
                thumb,
                review,
            } => {
                let errand = {
                    let Ok(hub) = self.hub.lock() else {
                        return Reply::Away;
                    };
                    crate::net::pictures::answer_picture(&hub, viewer, target, thumb, review)
                };
                crate::net::pictures::run_errand(errand, None)
            }
            // The same shape, and here it is not a nicety: a song is several
            // megabytes and a browser dragging the handle along one asks for a
            // dozen pieces of it.
            Call::Sound {
                viewer,
                target,
                span,
                review,
            } => {
                let errand = {
                    let Ok(hub) = self.hub.lock() else {
                        return Reply::Away;
                    };
                    crate::net::sounds::answer_sound(&hub, viewer, target, review)
                };
                crate::net::pictures::run_media_errand(errand, span)
            }
            Call::Describe { viewer, target } => {
                let Ok(hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                crate::net::maintenance::describe(&hub, viewer, target)
            }
            Call::Program {
                who,
                target,
                source,
            } => {
                let Ok(mut hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                crate::net::maintenance::program(&mut hub, who, target, &source)
            }
            Call::ReadAttr {
                viewer,
                target,
                name,
            } => {
                let Ok(hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                crate::net::maintenance::read_attribute(&hub, viewer, target, &name)
            }
            Call::SetAttr {
                who,
                target,
                name,
                value,
            } => {
                let Ok(mut hub) = self.hub.lock() else {
                    return Reply::Away;
                };
                crate::net::maintenance::set_attribute(&mut hub, who, target, &name, &value)
            }
            Call::Upload {
                who,
                target,
                which,
                name,
                bytes,
            } => crate::net::pictures::answer_upload(
                &self.hub,
                &self.config,
                who,
                target,
                &which,
                &name,
                bytes,
            ),
            Call::Transfer {
                who,
                to,
                name,
                bytes,
            } => crate::net::transfer::answer_transfer(&self.hub, who, to, &name, bytes),
            Call::MailAttach { who, name, bytes } => {
                crate::net::mailroom::answer_attach(&self.hub, who, &name, bytes)
            }
            Call::MailFile { viewer, letter, n, span } => {
                crate::net::mailroom::answer_file(&self.hub, viewer, &letter, n, span)
            }
            Call::TransferGet {
                viewer,
                transfer,
                key,
                view,
                span,
            } => crate::net::transfer::answer_get(
                &self.hub,
                viewer,
                &transfer,
                key.as_deref(),
                view,
                span,
            ),
        }
    }
}

/// A character that has just been let in, with the name to log.
fn named(hub: &crate::net::Hub, who: Dbref) -> Reply {
    Reply::LoggedIn {
        who,
        name: hub.world.get(who).map(|o| o.name.clone()).unwrap_or_default(),
    }
}

/// Connect to the gate and serve it until it goes away.
///
/// The world's whole outside. It has no listener and no certificate — the only
/// thing it talks to is the gate, over the socket the gate named when it
/// started this process.
pub async fn serve_gate(
    hub: Shared,
    config: Arc<Config>,
    socket: &std::path::Path,
) -> anyhow::Result<()> {
    use crate::ipc::link::{WorldEars, run_world_side};

    // Tried more than once: the gate binds the socket before starting this
    // process, but on a loaded machine the two can still race, and a world
    // that gave up on the first refused connection would be a restart that
    // failed for no reason.
    let mut stream = None;
    for attempt in 0..50u32 {
        match tokio::net::UnixStream::connect(socket).await {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(e) if attempt == 49 => {
                return Err(anyhow::anyhow!(
                    "could not reach the gate at {}: {e}",
                    socket.display()
                ));
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
    let stream = stream.expect("the loop above either connects or returns");
    tracing::info!(socket = %socket.display(), "connected to the gate");

    let (to_gate, frames) = tokio::sync::mpsc::unbounded_channel();
    {
        let mut hub = hub.lock().expect("hub lock");
        hub.attach_gate(to_gate.clone());
        // Queued behind the hello, which is written first.
        hub.tell_gate_settings();
        // And the ban table, which the gate cannot read for itself.
        hub.tell_gate_bans();
    }

    // Two ways this world ends, and the restart is the one that has to *win*.
    //
    // Waiting only on `run_world_side` was a deadlock: `@reload` sent
    // `GoingDown` and then sat there, because the world's socket loop waits for
    // the gate to close and the gate — having been told a restart is coming —
    // waits for the world to close. Both halves politely waiting for the other
    // is a restart that announces itself and never happens.
    let watcher = {
        let hub = Arc::clone(&hub);
        let to_gate = to_gate.clone();
        watch_for_restart(hub, to_gate)
    };

    tokio::select! {
        result = run_world_side(
            Service::new(hub, config) as Arc<dyn WorldEars>,
            stream,
            to_gate,
            frames,
        ) => result.map_err(|e| anyhow::anyhow!("talking to the gate: {e}")),
        // Returning is what ends this world: the caller writes the journal and
        // the snapshot, the process exits, and the gate — which has already
        // been told this was deliberate — starts another.
        () = watcher => Ok(()),
    }
}

/// Wait for somebody to ask for this world to be replaced, and then let it go.
///
/// The check is cheap and the flag is only ever set by a command, so polling
/// rather than another channel: one fewer thing threaded through the `Hub` for
/// something that happens once in the life of a process.
async fn watch_for_restart(hub: Shared, to_gate: tokio::sync::mpsc::UnboundedSender<ToGate>) {
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let Some(asked_by) = hub.lock().ok().and_then(|hub| hub.restart_wanted()) else {
            continue;
        };

        // Said before anything closes, so the gate knows this is a handover
        // and not a crash. It backs off after a crash and does not after a
        // restart, and getting that wrong would make every restart slower than
        // it needs to be.
        //
        // Whoever asked goes with it, because the answer can only come from
        // the world that replaces this one — and that world will never have
        // heard of them.
        let _ = to_gate.send(ToGate::GoingDown {
            reason: "@reload".to_string(),
            who: Some(asked_by),
        });
        // A moment for the frame to reach the socket. The alternative is to
        // thread an acknowledgement all the way back, for a wait of a
        // millisecond either way.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        return;
    }
}

/// Run both halves in one process, joined by an in-memory pipe.
///
/// Not how the server runs — it runs two processes, which is the point — but
/// how most of the tests do. A test that wanted to prove a room is pushed to a
/// browser should not have to spawn a binary to do it, and this arrangement is
/// the same code either way: the frames are serialized, the handshake happens,
/// and neither half touches the other's state.
///
/// The frames are serialized, the handshake happens, and neither half touches
/// the other's state — the only thing this shares with the split version is
/// the address space. That is what makes it a fair rehearsal: the next step
/// replaces `duplex` with a Unix socket and a child process, and nothing else
/// about the arrangement changes.
///
/// Returns the gate's end of the wire, and the gate itself.
#[cfg_attr(not(test), allow(dead_code))]
pub fn couple(
    hub: Shared,
    config: Arc<Config>,
) -> (
    Arc<crate::ipc::link::WorldLink>,
    Arc<crate::net::gate::Gate>,
) {
    use crate::ipc::link::{GateEars, WorldEars, WorldLink, run_gate_side, run_world_side};

    let (gate, to_gate, frames) = crate::net::gate::Gate::new();
    hub.lock().expect("hub lock").attach_gate(to_gate.clone());
    let (link, outbound) = WorldLink::new();
    gate.speaks_through(Arc::clone(&link));

    // Generously sized. A room pushed to twenty people is twenty frames at
    // once, and a pipe that filled would stall the world mid-command.
    let (gate_end, world_end) = tokio::io::duplex(256 * 1024);

    tokio::spawn(run_gate_side(
        Arc::clone(&link),
        Arc::clone(&gate) as Arc<dyn GateEars>,
        gate_end,
        outbound,
    ));
    tokio::spawn(run_world_side(
        Service::new(hub, config) as Arc<dyn WorldEars>,
        world_end,
        to_gate,
        frames,
    ));

    (link, gate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::world::World;
    use crate::net::Hub;
    use std::sync::Mutex;

    fn world_and_config() -> (Shared, Arc<Config>) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        (Arc::new(Mutex::new(Hub::new(w))), Arc::new(Config::default()))
    }

    #[tokio::test]
    async fn the_two_halves_shake_hands_and_a_question_gets_an_answer() {
        let (hub, config) = world_and_config();
        let (link, _gate) = couple(hub, config);
        assert!(
            link.wait_until_present(std::time::Duration::from_secs(5)).await,
            "the halves never greeted each other"
        );
        let reply = link
            .ask(Call::Authenticate {
                name: "God".into(),
                password: "opensesame".into(),
                host: "10.0.0.1".into(),
            })
            .await;
        assert!(
            matches!(reply, Reply::LoggedIn { .. }),
            "the world would not answer: {reply:?}"
        );
    }
}
