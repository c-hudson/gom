//! Keeping a world running, and starting another when one goes.
//!
//! The gate outlives the world on purpose. That is the whole arrangement: a
//! thread cannot be replaced with new machine code and a process can, so the
//! sockets live in a process that is never replaced and the world lives in one
//! that is. This is the part that does the replacing.
//!
//! Three things happen when a world ends, and they are not the same thing:
//!
//! * It said **`GoingDown`** — `@restart`. Start another at once; this is
//!   what the whole design is for.
//! * Its socket **simply stopped** — it crashed. Start another, but back off,
//!   because a world that dies on boot would otherwise be started for ever.
//! * The **gate is shutting down**. Ask it to stop and wait, so it writes its
//!   journal and takes its snapshot rather than being killed mid-sentence.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::net::{UnixListener, UnixStream};
use tokio::process::{Child, Command};

use crate::config::Config;
use crate::ipc::link::{GateEars, WorldLink, run_gate_side};
use crate::net::gate::Gate;

/// How long to wait before starting another world after a crash.
///
/// Doubling, and capped. A world that dies on boot — a bad deploy, a corrupt
/// snapshot — must not be started in a tight loop: that turns one broken
/// binary into a machine at full tilt writing a gigabyte of identical log.
const FIRST_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);
const LONGEST_BACKOFF: std::time::Duration = std::time::Duration::from_secs(30);

/// How many times in a row a world may die before the gate gives up.
///
/// It keeps serving after that — the login page still answers, and says the
/// world is away — because a gate that exited too would drop every connection
/// it exists to hold.
const GIVE_UP_AFTER: u32 = 8;

/// The world the gate currently has, so shutdown can ask it to stop.
static CHILD: std::sync::Mutex<Option<Child>> = std::sync::Mutex::new(None);
/// Set when the gate is going away, so the supervisor stops replacing worlds.
static STOPPING: AtomicU32 = AtomicU32::new(0);

/// Where the two halves meet.
pub fn socket_path(config: &Config) -> PathBuf {
    config.db.dir.join("world.sock")
}

/// Start worlds for as long as the gate is running.
pub async fn run(
    link: Arc<WorldLink>,
    gate: Arc<Gate>,
    config: Arc<Config>,
    config_path: PathBuf,
) {
    let path = socket_path(&config);
    // A socket file left behind by a previous run would refuse to bind. It
    // names a path, not a resource, so removing it is safe — nothing is
    // listening on it or the bind below would fail for a better reason.
    let _ = std::fs::remove_file(&path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(e) => {
            tracing::error!(error = %e, path = %path.display(), "cannot bind the world socket");
            return;
        }
    };

    let mut backoff = FIRST_BACKOFF;
    let mut failures = 0u32;
    let mut first = true;

    loop {
        if STOPPING.load(Ordering::Acquire) == 1 {
            return;
        }
        if !first {
            // A restart re-reads everything else that comes off disk — the
            // configuration, the world — because the world is a new process
            // reading it afresh. The certificate is not, because it lives in
            // this half and this half is not replaced, so it would be the one
            // exception unless it is re-read here on purpose.
            //
            // A failure changes nothing: whatever certificate is serving keeps
            // serving, and the restart carries on. A renewal that has gone
            // wrong is not a reason to refuse to bring the world back.
            match gate.reload_certificates() {
                Some(Ok(())) => tracing::info!("re-read the certificate for the new world"),
                Some(Err(e)) => tracing::error!(
                    error = %e,
                    "could not re-read the certificate; the one already loaded is still serving"
                ),
                None => {}
            }
        }
        first = false;
        match spawn_world(&config_path, &path) {
            Ok(child) => {
                if let Ok(mut held) = CHILD.lock() {
                    *held = Some(child);
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not start a world");
                failures += 1;
                if failures >= GIVE_UP_AFTER {
                    tracing::error!("giving up on starting a world; still serving, and saying so");
                    return;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(LONGEST_BACKOFF);
                continue;
            }
        }

        let deliberate = serve_one_world(&listener, &link, &gate).await;
        reap().await;

        if STOPPING.load(Ordering::Acquire) == 1 {
            return;
        }
        if deliberate {
            // A restart. Not a failure, so the count starts again: an operator
            // may restart as often as they like without the gate deciding the
            // world is broken.
            failures = 0;
            backoff = FIRST_BACKOFF;
            tracing::info!("the world went down on purpose; starting another");
            continue;
        }

        failures += 1;
        tracing::error!(failures, "the world stopped unexpectedly");
        if failures >= GIVE_UP_AFTER {
            tracing::error!(
                "the world has failed {failures} times running; not starting another. \
                 The gate keeps serving, and says the world is away."
            );
            return;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(LONGEST_BACKOFF);
    }
}

/// Wait for one world to connect, talk to it, and report how it ended.
///
/// `true` means it said goodbye on purpose.
async fn serve_one_world(listener: &UnixListener, link: &Arc<WorldLink>, gate: &Arc<Gate>) -> bool {
    let stream = match wait_for_world(listener).await {
        Some(stream) => stream,
        None => return false,
    };

    let (outbound_tx, outbound_rx) = tokio::sync::mpsc::unbounded_channel();
    link.attach(outbound_tx);

    // Everybody who was already here is introduced to the new world before
    // anything else is said, so that the first thing anyone types afterwards
    // arrives on a connection it knows about.
    let ears: Arc<dyn GateEars> = Arc::clone(gate) as Arc<dyn GateEars>;
    let reintroducing = {
        let link = Arc::clone(link);
        let waiting = gate.to_reintroduce();
        tokio::spawn(async move {
            if link
                .wait_until_present(std::time::Duration::from_secs(30))
                .await
                && !waiting.is_empty()
            {
                tracing::info!(count = waiting.len(), "handing the connections over");
                for (session, event) in waiting {
                    link.session(session, event);
                }
            }
        })
    };

    let outcome = run_gate_side(Arc::clone(link), ears, stream, outbound_rx).await;
    reintroducing.abort();
    outcome.unwrap_or(false)
}

async fn wait_for_world(listener: &UnixListener) -> Option<UnixStream> {
    match tokio::time::timeout(std::time::Duration::from_secs(30), listener.accept()).await {
        Ok(Ok((stream, _))) => Some(stream),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "the world socket would not accept");
            None
        }
        Err(_) => {
            tracing::error!("the world did not connect back within thirty seconds");
            None
        }
    }
}

fn spawn_world(config_path: &Path, socket: &Path) -> std::io::Result<Child> {
    // Whatever binary is on disk *now*, which is the point: `@restart` is how
    // a new one gets loaded, and it gets loaded by being run. The path is the
    // one taken at startup rather than `current_exe` — after a rebuild that
    // comes back with " (deleted)" on the end, and this gate would then never
    // manage to start a world again.
    let binary = crate::exe::path();
    tracing::info!(binary = %binary.display(), "starting a world");
    Command::new(binary)
        .arg("world")
        .arg("--config")
        .arg(config_path)
        .arg("--gate")
        .arg(socket)
        // Not killed when its handle is dropped: a world being replaced is
        // writing its journal, and cutting it off there is the one thing this
        // whole arrangement exists to avoid.
        .kill_on_drop(false)
        .spawn()
}

/// Wait for the world that has just ended to finish exiting.
async fn reap() {
    let child = match CHILD.lock() {
        Ok(mut held) => held.take(),
        Err(_) => None,
    };
    let Some(mut child) = child else { return };
    match tokio::time::timeout(std::time::Duration::from_secs(20), child.wait()).await {
        Ok(Ok(status)) => tracing::info!(%status, "the world exited"),
        Ok(Err(e)) => tracing::warn!(error = %e, "could not wait for the world"),
        Err(_) => {
            // It has had twenty seconds to write a journal and a snapshot.
            tracing::error!("the world would not exit; ending it");
            let _ = child.kill().await;
        }
    }
}

/// Ask the world to stop, and wait for it.
///
/// Called when the gate itself is shutting down. Asked rather than killed, so
/// the world writes its journal and takes its snapshot.
pub async fn stop_world() {
    STOPPING.store(1, Ordering::Release);
    let id = match CHILD.lock() {
        Ok(held) => held.as_ref().and_then(|c| c.id()),
        Err(_) => None,
    };
    if let Some(id) = id {
        tracing::info!(pid = id, "asking the world to stop");
        #[cfg(unix)]
        unsafe {
            libc_kill(id as i32);
        }
    }
    reap().await;
}

/// SIGTERM, which the world already listens for.
///
/// Spelled out rather than pulled in with a crate: this is the only signal GOM
/// ever sends, and a dependency for one number is a dependency to keep.
#[cfg(unix)]
unsafe fn libc_kill(pid: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    unsafe {
        kill(pid, SIGTERM);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_halves_meet_inside_the_data_directory() {
        // Beside the world it belongs to, so two servers on one machine with
        // different data directories do not fight over one socket.
        let mut config = Config::default();
        config.db.dir = PathBuf::from("/srv/gom/data");
        assert_eq!(
            socket_path(&config),
            PathBuf::from("/srv/gom/data/world.sock")
        );
    }

    #[test]
    fn the_backoff_grows_and_stops_growing() {
        let mut backoff = FIRST_BACKOFF;
        for _ in 0..20 {
            backoff = (backoff * 2).min(LONGEST_BACKOFF);
        }
        assert_eq!(backoff, LONGEST_BACKOFF, "the wait grew without limit");
        assert!(
            FIRST_BACKOFF < std::time::Duration::from_secs(1),
            "a deliberate restart should not be made to wait"
        );
    }
}
