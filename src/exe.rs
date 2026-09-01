//! Which binary this is, and which binary to run next.
//!
//! `std::env::current_exe` is not the question anybody here is asking. On Linux
//! it reads `/proc/self/exe`, which points at the *inode* the process was
//! started from — and the moment somebody rebuilds, that inode is unlinked and
//! the path comes back with **` (deleted)`** stuck on the end. It is not a path
//! any more; nothing can be run from it.
//!
//! Which is precisely the situation `@restart` exists for. You build, and then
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
/// build` and typed `@restart` is asking "is this the thing I made a minute
/// ago?", and a timestamp answers that directly, where two hex strings only
/// let them check that something is different from something else.
fn fingerprint(path: &Path) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let built = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .map(|when| {
            let stamp = time::OffsetDateTime::from(when);
            stamp
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_else(|_| "at an unknown time".to_string())
        });
    match built {
        Some(built) => format!("{version} built {built}"),
        None => format!("{version}, build time unknown"),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebuilt_binary_is_still_named_by_its_path() {
        // The reported failure, exactly: `@restart` refused because the path it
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
    fn an_unreadable_binary_does_not_fail_the_answer() {
        // Reported rather than thrown: a restart is not worth refusing over a
        // number that is only there to be looked at.
        let missing = fingerprint(Path::new("/nowhere/at/all/gom"));
        assert!(missing.contains("unknown"), "{missing}");
    }

    #[test]
    fn there_is_always_some_answer() {
        // `@restart` and the supervisor both need a path to try. Failing to
        // produce one at all would turn "that binary would not run" — which
        // says what to fix — into a panic, which does not.
        assert!(!path().as_os_str().is_empty());
    }
}
