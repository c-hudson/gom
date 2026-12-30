//! Which binary this is, and which binary to run next.
//!
//! `std::env::current_exe` is not the question anybody here is asking. On Linux
//! it reads `/proc/self/exe`, which points at the *inode* the process was
//! started from — and the moment somebody rebuilds, that inode is unlinked and
//! the path comes back with **` (deleted)`** stuck on the end. It is not a path
//! any more; nothing can be run from it.
//!
//! Which is precisely the situation `@reload` exists for. You build, and then
//! you restart to pick up what you built. Asking `current_exe` at that moment
//! is asking it at the one moment it cannot answer:
//!
//! ```text
//! Not restarting: /home/you/gom/target/debug/gom (deleted) would not run
//! (No such file or directory (os error 2)).
//! ```
//!
//! So the path is taken once, at startup, while the file is still the file —
//! and *that* path is the one to run, because it is where a new build lands.
//! The suffix is stripped as well, for the case where a process was started
//! from a path that had already been replaced.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What Linux appends to `/proc/self/exe` once the file has been unlinked.
const DELETED: &str = " (deleted)";

static BINARY: OnceLock<PathBuf> = OnceLock::new();

/// Take the binary's path while it is still meaningful.
///
/// Called at the top of every mode, before anything can have replaced the
/// file underneath us.
pub fn remember() {
    if let Ok(path) = std::env::current_exe() {
        let _ = BINARY.set(clean(&path));
    }
}

/// The binary to run for a new process.
///
/// The path remembered at startup, which is where a rebuild puts the new
/// binary — not wherever this process's inode has ended up since.
pub fn path() -> PathBuf {
    if let Some(remembered) = BINARY.get() {
        return remembered.clone();
    }
    // Nothing remembered: a test, or a mode that never called `remember`.
    // Better than nothing, and still cleaned.
    std::env::current_exe()
        .map(|p| clean(&p))
        .unwrap_or_else(|_| PathBuf::from("gom"))
}

/// What this process is actually running, and what it would run next.
///
/// Two different files, and telling them apart is the whole point of reporting
/// them: after a rebuild the running process holds an inode that has been
/// unlinked, while the *path* now names the new binary. `/proc/self/exe` still
/// opens the deleted inode, which is how a process can fingerprint itself
/// after it has been replaced on disk.
///
/// Short — eight hex digits. This is for a person reading a line in a terminal
/// and asking "is that a different number from the one before", not for
/// verifying a download.
pub fn running_build() -> String {
    // Worked out once. It cannot change — the file this process is running is
    // fixed for the life of the process, even after the path is unlinked — and
    // a debug binary is tens of megabytes, which is not something to digest
    // again every time two halves say hello.
    static RUNNING: OnceLock<String> = OnceLock::new();
    RUNNING
        .get_or_init(|| {
            #[cfg(unix)]
            let running = std::path::PathBuf::from("/proc/self/exe");
            #[cfg(not(unix))]
            let running = path();
            fingerprint(&running)
        })
        .clone()
}

/// The binary a restart would load: the file at the remembered path, now.
///
/// Deliberately *not* cached. The whole question it answers is whether that
/// file has changed since last time somebody looked.
pub fn on_disk_build() -> String {
    fingerprint(&path())
}

/// `<version> built <when>`, or a plain marker when the file cannot be read —
/// which is not worth failing a restart over.
///
/// The file's modification time, not a digest of its contents. Two reasons,
/// and the second is the important one.
///
/// A debug binary here is a hundred and seventy megabytes, and digesting it
/// cost a second and a half of every start. Sampling the ends instead was
/// cheap and *wrong*: a real one-word change to this server left the length
/// and both ends identical, so a sampled digest would have reported "the same
/// build" for a binary that had genuinely changed — which is the one answer
/// this must never give.
///
/// And a time is simply better at the job. Somebody who has just run `cargo
/// build` and typed `@reload` is asking "is this the thing I made a minute
/// ago?", and a timestamp answers that directly, where two hex strings only
/// let them check that something is different from something else.
fn fingerprint(path: &Path) -> String {
    let version = env!("CARGO_PKG_VERSION");
    match built_at(path) {
        Some(built) => format!("{version} built {built}"),
        None => format!("{version}, build time unknown"),
    }
}

/// When a file was last written, if it can be read at all.
fn built_at(path: &Path) -> Option<String> {
    let when = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let stamp = time::OffsetDateTime::from(when);
    Some(
        stamp
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| "at an unknown time".to_string()),
    )
}

/// Whether the binary on disk is no longer the one this process is running.
///
/// Which is worth saying out loud, because for one half of this server it is
/// the only warning there will be. `@reload` replaces the world, so a world
/// running an old build fixes itself the moment somebody asks. The gate is not
/// replaced by anything short of taking the server down, and everything still
/// compiled into it — the TLS setup, how a connection's protocol is guessed,
/// cookies, the login page, the routes above the fallback — goes on being the
/// old version with nothing to show for it.
///
/// A file that cannot be read at all answers `false`. Somebody told to restart
/// because a `stat` failed would be restarting for nothing, and a warning that
/// is sometimes about nothing is a warning people learn to ignore.
pub fn running_is_stale() -> bool {
    built_at(&path()).is_some() && on_disk_build() != running_build()
}

/// What the gate said it was running, once it has said hello.
///
/// A `OnceLock` because from the world's side it genuinely happens once: a
/// world process meets exactly one gate, at the start, and then either runs
/// until it is replaced or dies. The gate's side of the same question is a
/// `Mutex` on [`crate::net::gate::Gate`], because from there the answer
/// changes every time a world is replaced.
///
/// Kept at all so that `@reload` can tell somebody which half is behind.
/// Before this, the gate's build crossed in the handshake and was dropped on
/// arrival, which meant the world could say what it was loading and nothing
/// could say what was already there beside it.
static GATE: OnceLock<String> = OnceLock::new();

/// Note what the gate said when it introduced itself.
pub fn remember_gate(build: &str) {
    let _ = GATE.set(build.to_string());
}

/// The build the gate is running, if it has said.
pub fn gate_build() -> Option<String> {
    GATE.get().cloned()
}

/// Strip the marker Linux adds to the path of a file that has been unlinked.
///
/// Done on the string rather than by checking whether the file exists: a path
/// that genuinely ends in " (deleted)" is possible but absurd, while a binary
/// replaced under a running server is Tuesday.
fn clean(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_suffix(DELETED) {
        Some(real) => PathBuf::from(real),
        None => path.to_path_buf(),
    }
}

/// Run the binary that would replace this world, and see whether it starts.
pub fn check_replacement() -> Result<(), String> {
    // The path taken at startup, not `current_exe`. Rebuilding is the whole
    // reason anybody types `@reload`, and a rebuild unlinks the running
    // binary — after which `current_exe` names a file that no longer exists
    // and this check refuses every restart, which is the one moment it must
    // not.
    let binary = path();
    let output = std::process::Command::new(&binary)
        .arg("--check")
        .arg("--config")
        .arg(crate::config::path())
        .output()
        .map_err(|e| format!("{} would not run ({e}).", binary.display()))?;
    if output.status.success() {
        return Ok(());
    }
    // The reason, not merely the fact. An operator who has just deployed
    // something broken wants to know what is wrong with it.
    let said = String::from_utf8_lossy(&output.stderr);
    // All of it to the log. A parse error is five lines with a caret under the
    // offending column, which is exactly what somebody fixing it wants and is
    // not what a line of MUD output can carry.
    tracing::error!(binary = %binary.display(), "{}", said.trim());
    Err(format!("{} says: {}.", binary.display(), why_it_failed(&said)))
}

/// The one line of a failed `--check` worth putting in front of a person.
///
/// The *first* line that says anything, not the last. A configuration error
/// leads with the file and the position and then draws a caret under the
/// column, so the last line is the fragment without the context — and, because
/// the output ends with a blank line, `lines().last()` was the blank one.
/// Somebody whose deploy was broken was told `says: .` and nothing else.
pub fn why_it_failed(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it would not start");
    // The binary is already named by the caller, and it names itself again at
    // the front of everything it prints.
    line.strip_prefix("gom: ").unwrap_or(line).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebuilt_binary_is_still_named_by_its_path() {
        // The reported failure, exactly: `@reload` refused because the path it
        // was handed had " (deleted)" on the end, which is what /proc/self/exe
        // says after a `cargo build` has replaced the file.
        assert_eq!(
            clean(Path::new("/home/you/gom/target/debug/gom (deleted)")),
            PathBuf::from("/home/you/gom/target/debug/gom")
        );
    }

    #[test]
    fn an_ordinary_path_is_left_alone() {
        assert_eq!(
            clean(Path::new("/usr/local/bin/gom")),
            PathBuf::from("/usr/local/bin/gom")
        );
    }

    #[test]
    fn only_the_end_of_the_path_is_looked_at() {
        // A directory that happens to contain the words is not a deleted file.
        let odd = Path::new("/srv/gom (deleted)/bin/gom");
        assert_eq!(clean(odd), odd.to_path_buf());
    }

    #[test]
    fn a_build_is_a_version_and_when_it_was_made() {
        let build = running_build();
        assert!(build.starts_with(env!("CARGO_PKG_VERSION")), "{build}");
        assert!(build.contains("built"), "{build}");
    }

    #[test]
    fn the_same_file_reports_the_same_build() {
        // The whole use of it: two readings either match, and nothing new was
        // loaded, or they do not, and something was.
        assert_eq!(running_build(), running_build());
    }

    #[test]
    fn a_rebuilt_file_reports_a_different_build() {
        // The answer this must never get wrong. A digest of the file's ends
        // did get it wrong — a real change to this server left the length and
        // both ends identical — which is why it is a time and not a digest.
        let dir = std::env::temp_dir().join(format!("gom-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("gom");
        std::fs::write(&binary, b"one").unwrap();
        let before = fingerprint(&binary);

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&binary, b"two").unwrap();
        assert_ne!(before, fingerprint(&binary), "a rebuild went unnoticed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_binary_that_cannot_be_read_is_not_called_stale() {
        // The guard in `running_is_stale`. A `stat` that fails answers
        // "unknown", and "unknown" compared against a real fingerprint is
        // never equal — so without this, a binary that had merely gone missing
        // would tell every open page that the server needed restarting. A
        // warning that is sometimes about nothing is one people learn to
        // ignore, and this one has to be believed the day it is right.
        assert!(built_at(Path::new("/nowhere/at/all/gom")).is_none());
        // And the running binary, which is certainly readable, is not.
        assert!(built_at(&path()).is_some());
    }

    #[test]
    fn nothing_is_stale_when_nothing_has_been_rebuilt() {
        // The test binary has not been replaced while it is running, so this
        // has to answer no. It is the false-alarm case, and the one that would
        // be noticed by everybody rather than by nobody.
        assert!(!running_is_stale());
    }

    #[test]
    fn an_unreadable_binary_does_not_fail_the_answer() {
        // Reported rather than thrown: a restart is not worth refusing over a
        // number that is only there to be looked at.
        let missing = fingerprint(Path::new("/nowhere/at/all/gom"));
        assert!(missing.contains("unknown"), "{missing}");
    }

    #[test]
    fn there_is_always_some_answer() {
        // `@reload` and the supervisor both need a path to try. Failing to
        // produce one at all would turn "that binary would not run" — which
        // says what to fix — into a panic, which does not.
        assert!(!path().as_os_str().is_empty());
    }
}
