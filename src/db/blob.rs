//! Where picture bytes live.
//!
//! Objects in this world are small: a name, an owner, a handful of attributes.
//! A photograph is not, and the change log records the whole before and after
//! image of every attribute write — so a picture pasted into an attribute would
//! be copied into the journal twice on every edit, again into each snapshot,
//! and again down the standby feed. Storing a hash instead costs 64 bytes.
//!
//! So bytes live here, keyed by their own SHA-256, and objects hold the key.
//! Two consequences follow from content-addressing, and both are useful:
//!
//! - The same picture uploaded twice is stored once.
//! - A blob can never change. Nothing needs to be locked, versioned, or
//!   invalidated, and a hash that was valid at some past moment is still valid
//!   now — which is what lets the world be wound backwards without the
//!   pictures going stale.
//!
//! Deletion is therefore not something the store does casually. It happens only
//! when a moderator rejects a picture, because a moderator saying "remove this"
//! has to mean the bytes are gone rather than merely unreferenced.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The name of a blob: the SHA-256 of its contents, in lowercase hex.
///
/// This ends up in a file path, so it is a type rather than a `String` and the
/// only ways to make one are hashing real bytes or parsing a candidate that is
/// checked character by character. A hash that came off the wire cannot contain
/// a `/` or a `..` because it cannot contain anything but `0-9a-f`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobHash(String);

/// Hex characters in a SHA-256.
const HASH_LEN: usize = 64;

impl BlobHash {
    /// The name these bytes will be stored under.
    pub fn of(bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        BlobHash(
            hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        )
    }

    /// A hash from somewhere less trustworthy — a saved world, a change file,
    /// a URL. Anything that is not exactly sixty-four lowercase hex digits is
    /// refused rather than repaired.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != HASH_LEN {
            return None;
        }
        if !text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return None;
        }
        Some(BlobHash(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first two characters, used as a directory so one folder does not end
    /// up holding every picture in the world.
    #[allow(dead_code)]
    fn shard(&self) -> &str {
        &self.0[..2]
    }
}

impl std::fmt::Display for BlobHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<BlobHash> for String {
    fn from(hash: BlobHash) -> String {
        hash.0
    }
}

impl TryFrom<String> for BlobHash {
    type Error = String;

    fn try_from(text: String) -> std::result::Result<Self, Self::Error> {
        BlobHash::parse(&text).ok_or_else(|| format!("{text:?} is not a blob name"))
    }
}

/// The store itself: a directory of immutable, content-named files.
///
// Nothing reaches for this yet — the journal starts carrying blobs in the next
// step, and the upload endpoint in the one after. Kept whole rather than grown
// a method at a time, because a store that can put but not purge is not a
// design anyone would have chosen.
#[derive(Debug, Clone)]
pub struct Blobs {
    root: PathBuf,
}

#[allow(dead_code)]
impl Blobs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Blobs { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a blob lives. Safe to build from any `BlobHash`, since a hash
    /// cannot contain a path separator.
    pub fn path_of(&self, hash: &BlobHash) -> PathBuf {
        self.root.join(hash.shard()).join(hash.as_str())
    }

    pub fn has(&self, hash: &BlobHash) -> bool {
        self.path_of(hash).is_file()
    }

    /// Store bytes and return their name.
    ///
    /// Storing something already held is not an error and does no work — which
    /// is what makes replaying a change log idempotent, and what makes the same
    /// picture uploaded by two people cost one copy.
    pub fn put(&self, bytes: &[u8]) -> Result<BlobHash> {
        let hash = BlobHash::of(bytes);
        self.put_as(&hash, bytes)?;
        Ok(hash)
    }

    /// Store bytes under a name that was decided elsewhere.
    ///
    /// Used when replaying a change file, where the name travelled with the
    /// bytes. The name is still checked against the contents: a record whose
    /// hash and body disagree has been damaged, and writing it would put a file
    /// in the store that lies about what it is.
    pub fn put_as(&self, hash: &BlobHash, bytes: &[u8]) -> Result<()> {
        let actual = BlobHash::of(bytes);
        anyhow::ensure!(
            actual == *hash,
            "this blob does not match its name: it says {hash} but hashes to {actual}"
        );
        if self.has(hash) {
            return Ok(());
        }
        let path = self.path_of(hash);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("making {}", parent.display()))?;
        }
        write_atomically(&path, bytes)
    }

    pub fn get(&self, hash: &BlobHash) -> Result<Option<Vec<u8>>> {
        let path = self.path_of(hash);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// How big a blob is, without reading it.
    pub fn size(&self, hash: &BlobHash) -> Result<Option<u64>> {
        match std::fs::metadata(self.path_of(hash)) {
            Ok(meta) => Ok(Some(meta.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("sizing {}", hash.as_str())),
        }
    }

    /// Read part of a blob without reading the rest of it.
    ///
    /// A blob never changes — that is what content-addressing means — so a seek
    /// into one needs no lock, no revalidation and no coordination with
    /// anything else that might be reading it. Which is the whole reason this
    /// is worth having: somebody dragging the handle along a four-minute song
    /// asks for a dozen ranges, and `get` would read the entire song a dozen
    /// times to hand back a few kilobytes each time.
    ///
    /// A range that runs past the end comes back short rather than failing:
    /// the caller has already clamped it against `size`, and a file that
    /// shrank underneath us is not a case worth inventing an error for.
    pub fn get_span(&self, hash: &BlobHash, from: u64, len: usize) -> Result<Option<Vec<u8>>> {
        use std::io::{Read, Seek, SeekFrom};
        let path = self.path_of(hash);
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
        };
        file.seek(SeekFrom::Start(from))
            .with_context(|| format!("seeking {}", path.display()))?;
        let mut bytes = Vec::new();
        file.take(len as u64)
            .read_to_end(&mut bytes)
            .with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(bytes))
    }

    /// Remove a blob for good.
    ///
    /// This is what a moderator's Delete does, and it is deliberately not
    /// undone by winding the world backwards. A rejection that left the bytes
    /// on disk, still fetchable by anyone who knew the hash, would not be a
    /// rejection. Returns whether there was anything to remove.
    pub fn purge(&self, hash: &BlobHash) -> Result<bool> {
        let path = self.path_of(hash);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
        }
    }

    /// Check that a stored blob still hashes to its own name.
    ///
    /// Not done on every read — that would mean hashing a picture each time
    /// anyone looked at it — but available for checking a store over.
    pub fn verify(&self, hash: &BlobHash) -> Result<bool> {
        Ok(match self.get(hash)? {
            Some(bytes) => BlobHash::of(&bytes) == *hash,
            None => false,
        })
    }

    /// Every blob the store holds.
    pub fn list(&self) -> Result<Vec<BlobHash>> {
        let mut found = Vec::new();
        let shards = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(found),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.root.display())),
        };
        for shard in shards.flatten() {
            let Ok(files) = std::fs::read_dir(shard.path()) else {
                continue;
            };
            for file in files.flatten() {
                if let Some(name) = file.file_name().to_str()
                    && let Some(hash) = BlobHash::parse(name)
                {
                    found.push(hash);
                }
            }
        }
        found.sort();
        Ok(found)
    }

    /// Copy some blobs into another store, for `restore --out`.
    ///
    /// A reconstructed world that pointed back at the live store's files would
    /// look complete until somebody moved it.
    pub fn copy_into(&self, other: &Blobs, wanted: &[BlobHash]) -> Result<usize> {
        let mut copied = 0;
        for hash in wanted {
            if other.has(hash) {
                continue;
            }
            if let Some(bytes) = self.get(hash)? {
                other.put_as(hash, &bytes)?;
                copied += 1;
            }
        }
        Ok(copied)
    }
}

/// Write through a temporary name, so an interrupted write never leaves a file
/// whose name promises contents it does not have.
///
/// The same approach as `snapshot::write_atomically`, in bytes rather than
/// text, and it matters more here: a half-written blob would be a file named
/// after a hash it does not have, and `has()` would report it present.
#[allow(dead_code)]
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension("part");
    let mut file = std::fs::File::create(&temporary)
        .with_context(|| format!("creating {}", temporary.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("writing {}", temporary.display()))?;
    drop(file);
    std::fs::rename(&temporary, path)
        .with_context(|| format!("renaming {} into place", temporary.display()))?;
    Ok(())
}

/// A scratch directory that cleans up after itself, for tests that need a real
/// store on a real disk. Shared with the world and standby tests.
#[cfg(test)]
pub mod scratch {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "gom-blob-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("making a scratch directory");
            Dir(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        /// A blob store inside this directory.
        pub fn blobs(&self) -> super::Blobs {
            super::Blobs::new(self.0.join("blobs"))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scratch as tempish;

    fn store() -> (tempish::Dir, Blobs) {
        let dir = tempish::Dir::new();
        let blobs = dir.blobs();
        (dir, blobs)
    }

    #[test]
    fn bytes_come_back_the_way_they_went_in() {
        let (_dir, blobs) = store();
        let hash = blobs.put(b"a picture, more or less").unwrap();
        assert_eq!(
            blobs.get(&hash).unwrap().as_deref(),
            Some(&b"a picture, more or less"[..])
        );
    }

    #[test]
    fn the_same_picture_twice_is_stored_once() {
        let (_dir, blobs) = store();
        let first = blobs.put(b"identical").unwrap();
        let second = blobs.put(b"identical").unwrap();
        assert_eq!(first, second);
        assert_eq!(blobs.list().unwrap().len(), 1);
    }

    #[test]
    fn different_pictures_get_different_names() {
        let (_dir, blobs) = store();
        let one = blobs.put(b"a").unwrap();
        let two = blobs.put(b"b").unwrap();
        assert_ne!(one, two);
        assert_eq!(blobs.list().unwrap().len(), 2);
    }

    #[test]
    fn a_missing_blob_is_absent_rather_than_an_error() {
        let (_dir, blobs) = store();
        let hash = BlobHash::of(b"never stored");
        assert!(!blobs.has(&hash));
        assert_eq!(blobs.get(&hash).unwrap(), None);
    }

    #[test]
    fn purging_removes_the_bytes_and_says_whether_it_did() {
        let (_dir, blobs) = store();
        let hash = blobs.put(b"regrettable").unwrap();
        assert!(blobs.purge(&hash).unwrap(), "the first purge did the work");
        assert!(!blobs.has(&hash));
        assert!(
            !blobs.purge(&hash).unwrap(),
            "purging again found nothing left to do"
        );
    }

    #[test]
    fn storing_under_a_name_that_is_not_its_own_is_refused() {
        // A change file whose hash and body disagree has been damaged. Writing
        // it would put a file in the store that lies about what it holds.
        let (_dir, blobs) = store();
        let wrong = BlobHash::of(b"one thing");
        let error = blobs.put_as(&wrong, b"quite another").unwrap_err();
        assert!(
            error.to_string().contains("does not match its name"),
            "{error}"
        );
        assert!(!blobs.has(&wrong));
    }

    #[test]
    fn storing_something_already_held_is_quietly_fine() {
        // Replaying a change log must be safe to do twice.
        let (_dir, blobs) = store();
        let hash = blobs.put(b"replayed").unwrap();
        blobs.put_as(&hash, b"replayed").unwrap();
        blobs.put_as(&hash, b"replayed").unwrap();
        assert_eq!(blobs.list().unwrap(), vec![hash]);
    }

    #[test]
    fn a_hash_cannot_be_made_to_hold_a_path() {
        // The hash goes into a file path, so this is the check that keeps a
        // name arriving from outside from reaching out of the store.
        for bad in [
            "../../etc/passwd",
            "..",
            "/etc/passwd",
            "abc",
            "",
            &"g".repeat(64),
            &"A".repeat(64),
            &"a".repeat(63),
            &"a".repeat(65),
        ] {
            assert!(BlobHash::parse(bad).is_none(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn a_real_hash_parses_back_to_itself() {
        let hash = BlobHash::of(b"something");
        let again = BlobHash::parse(hash.as_str()).expect("its own name is a valid name");
        assert_eq!(hash, again);
    }

    #[test]
    fn a_blob_is_kept_in_a_shard_named_after_its_first_two_characters() {
        let (_dir, blobs) = store();
        let hash = blobs.put(b"sharded").unwrap();
        let path = blobs.path_of(&hash);
        assert_eq!(
            path.parent().unwrap().file_name().unwrap(),
            &hash.as_str()[..2]
        );
        assert!(path.is_file());
    }

    #[test]
    fn a_damaged_file_fails_verification() {
        let (_dir, blobs) = store();
        let hash = blobs.put(b"intact").unwrap();
        assert!(blobs.verify(&hash).unwrap());
        std::fs::write(blobs.path_of(&hash), b"tampered").unwrap();
        assert!(
            !blobs.verify(&hash).unwrap(),
            "a blob that no longer hashes to its name should fail"
        );
    }

    #[test]
    fn a_missing_file_fails_verification_rather_than_erroring() {
        let (_dir, blobs) = store();
        assert!(!blobs.verify(&BlobHash::of(b"absent")).unwrap());
    }

    #[test]
    fn listing_an_empty_or_absent_store_is_not_an_error() {
        let dir = tempish::Dir::new();
        let blobs = Blobs::new(dir.path().join("never-made"));
        assert!(blobs.list().unwrap().is_empty());
    }

    #[test]
    fn listing_ignores_files_that_are_not_blobs() {
        // A stray `.part` from an interrupted write, say.
        let (_dir, blobs) = store();
        let hash = blobs.put(b"real").unwrap();
        let shard = blobs.path_of(&hash).parent().unwrap().to_path_buf();
        std::fs::write(shard.join("notes.txt"), b"hello").unwrap();
        std::fs::write(shard.join("deadbeef.part"), b"half").unwrap();
        assert_eq!(blobs.list().unwrap(), vec![hash]);
    }

    #[test]
    fn copying_into_another_store_moves_only_what_was_asked_for() {
        let (_dir, from) = store();
        let dir = tempish::Dir::new();
        let to = Blobs::new(dir.path().join("copy"));

        let wanted = from.put(b"wanted").unwrap();
        let left = from.put(b"left behind").unwrap();

        assert_eq!(from.copy_into(&to, std::slice::from_ref(&wanted)).unwrap(), 1);
        assert!(to.has(&wanted));
        assert!(!to.has(&left), "only what was asked for should travel");

        // Copying again finds it already there and does nothing.
        assert_eq!(from.copy_into(&to, std::slice::from_ref(&wanted)).unwrap(), 0);
    }

    #[test]
    fn copying_a_blob_that_is_not_there_skips_it() {
        let (_dir, from) = store();
        let dir = tempish::Dir::new();
        let to = Blobs::new(dir.path().join("copy"));
        assert_eq!(from.copy_into(&to, &[BlobHash::of(b"gone")]).unwrap(), 0);
    }

    #[test]
    fn a_hash_survives_a_trip_through_json() {
        let hash = BlobHash::of(b"round trip");
        let encoded = serde_json::to_string(&hash).unwrap();
        assert_eq!(encoded, format!("\"{hash}\""));
        let back: BlobHash = serde_json::from_str(&encoded).unwrap();
        assert_eq!(hash, back);
    }

    #[test]
    fn json_refuses_a_hash_that_is_not_one() {
        // The saved world and the change log both carry these, so the check has
        // to be at the edge where they are read back.
        let refused = serde_json::from_str::<BlobHash>("\"../../etc/passwd\"");
        assert!(refused.is_err());
    }
}
