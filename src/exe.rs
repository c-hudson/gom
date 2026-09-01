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
    fn there_is_always_some_answer() {
        // `@restart` and the supervisor both need a path to try. Failing to
        // produce one at all would turn "that binary would not run" — which
        // says what to fix — into a panic, which does not.
        assert!(!path().as_os_str().is_empty());
    }
}
