//! Writing changes to disk.
//!
//! Every ten minutes, if anything has happened, the changes since the last
//! flush are written to a new file. Files form a chain: each names the one
//! before it and carries its digest, so a standby reading them can tell that
//! it has the whole story rather than merely a story.
//!
//! One file looks like this, one JSON object per line:
//!
//! ```text
//! {"file_seq":7,"prev_seq":6,"prev_sha256":"…","start_lsn":120,"ts":"…"}
//! {"crc32":…,"record":{"lsn":120,…}}
//! {"crc32":…,"record":{"lsn":121,…}}
//! {"end_lsn":121,"count":2,"sha256":"…"}
//! ```
//!
//! Six things can go wrong with a chain of these, and the format is built so
//! that every one of them is detectable rather than silent:
//!
//! 1. a whole file missing — the sequence numbers skip;
//! 2. a file swapped for another — `prev_sha256` will not match;
//! 3. records missing inside a file — the LSNs skip;
//! 4. records lost off the end — `count` disagrees;
//! 5. a record corrupted — its CRC fails;
//! 6. a file truncated mid-write — the footer is absent.
//!
//! The reader that applies these checks arrives in step 4.4; the format is
//! settled here so it has something to read.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::change::{ChangeRecord, Lsn};

/// Extension for a change file.
pub const EXTENSION: &str = "gomj";

/// The first line of a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Header {
    /// Files are numbered from 1, without gaps.
    pub file_seq: u64,
    /// The file before this one, or 0 for the first.
    pub prev_seq: u64,
    /// Digest of the previous file, empty for the first. This is what turns a
    /// pile of files into a chain that cannot be quietly re-ordered.
    pub prev_sha256: String,
    /// Sequence number of the first record inside.
    pub start_lsn: Lsn,
    #[serde(with = "time::serde::rfc3339")]
    pub ts: OffsetDateTime,
}

/// One record, with its own checksum.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub crc32: u32,
    pub record: ChangeRecord,
}

impl Line {
    pub fn new(record: ChangeRecord) -> Self {
        let crc32 = checksum(&record);
        Line { crc32, record }
    }

    /// Whether this record is intact.
    /// Read by the loader in step 4.4.
    #[allow(dead_code)]
    pub fn verify(&self) -> bool {
        checksum(&self.record) == self.crc32
    }
}

/// A record's checksum, taken over its canonical serialization.
///
/// Serialization is deterministic — struct fields in declaration order,
/// attributes in a sorted map — so a record read back and re-serialized
/// produces the same bytes and therefore the same checksum.
pub fn checksum(record: &ChangeRecord) -> u32 {
    let encoded = serde_json::to_string(record).unwrap_or_default();
    crc32fast::hash(encoded.as_bytes())
}

/// The last line of a file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Footer {
    /// Sequence number of the last record inside.
    pub end_lsn: Lsn,
    /// How many records there should be. A file that ends early fails this.
    pub count: usize,
    /// Digest of everything above this line.
    pub sha256: String,
}

/// A file's name, which encodes what is in it.
pub fn file_name(seq: u64, start: Lsn, end: Lsn) -> String {
    format!("{seq:08}-lsn{start}-{end}.{EXTENSION}")
}

/// Every change file in a directory, in sequence order.
pub fn files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
        .collect();
    // By name, which sorts by sequence because the number is zero-padded.
    found.sort();
    found
}

/// Why a change file, or a chain of them, cannot be trusted.
///
/// One variant per way the format is designed to catch loss. Each says exactly
/// what is missing, because "the journal is corrupt" is no help to whoever has
/// to work out which backup to reach for.
#[derive(Debug, Clone, PartialEq)]
pub enum JournalError {
    /// A whole file is missing: the sequence skips.
    MissingFile { expected: u64, found: u64 },
    /// A file was replaced: its predecessor's digest does not match.
    BrokenLink {
        seq: u64,
        expected: String,
        found: String,
    },
    /// Records are missing inside or between files: the LSNs skip.
    LsnGap { after: Lsn, found: Lsn },
    /// The file holds fewer records than its footer claims.
    CountMismatch {
        seq: u64,
        expected: usize,
        found: usize,
    },
    /// One record does not match its own checksum.
    BadChecksum { seq: u64, lsn: Lsn },
    /// The file has no footer, so it was cut off while being written.
    NoFooter { seq: Option<u64>, path: String },
    Malformed { path: String, why: String },
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JournalError::MissingFile { expected, found } => write!(
                f,
                "change file {expected} is missing: the sequence jumps from {} to {found}",
                expected.saturating_sub(1)
            ),
            JournalError::BrokenLink { seq, expected, found } => write!(
                f,
                "change file {seq} follows a different file than it was written after \
                 (expected the one with digest {}…, found {}…)",
                &expected.chars().take(12).collect::<String>(),
                &found.chars().take(12).collect::<String>()
            ),
            JournalError::LsnGap { after, found } => write!(
                f,
                "changes are missing: the log jumps from {after} to {found}, \
                 losing {} change(s)",
                found.saturating_sub(*after).saturating_sub(1)
            ),
            JournalError::CountMismatch { seq, expected, found } => write!(
                f,
                "change file {seq} ends early: its footer claims {expected} changes, \
                 the file holds {found}"
            ),
            JournalError::BadChecksum { seq, lsn } => {
                write!(f, "change {lsn} in file {seq} is damaged: its checksum does not match")
            }
            JournalError::NoFooter { seq, path } => match seq {
                Some(seq) => write!(f, "change file {seq} has no footer: it was cut off while being written ({path})"),
                None => write!(f, "{path} has no footer: it was cut off while being written"),
            },
            JournalError::Malformed { path, why } => write!(f, "{path}: {why}"),
        }
    }
}

impl std::error::Error for JournalError {}

/// One change file, read and checked.
#[derive(Debug, Clone)]
pub struct JournalFile {
    /// Named in the restore tool's report in step 4.5.
    #[allow(dead_code)]
    pub path: PathBuf,
    pub header: Header,
    pub records: Vec<ChangeRecord>,
    pub footer: Footer,
    /// Digest of the whole file, which the next file links to.
    pub digest: String,
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Read one change file, applying every check that concerns it alone.
///
/// Catches four of the six failures: a missing footer, a short file, a damaged
/// record, and records missing from the middle. The remaining two — a missing
/// file and a broken link — are properties of the chain, and are checked by
/// [`read_chain`].
pub fn read_file(path: &Path) -> std::result::Result<JournalFile, JournalError> {
    let text = std::fs::read_to_string(path).map_err(|e| JournalError::Malformed {
        path: name_of(path),
        why: format!("cannot be read: {e}"),
    })?;
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();

    if lines.len() < 2 {
        return Err(JournalError::NoFooter {
            seq: None,
            path: name_of(path),
        });
    }

    let header: Header = serde_json::from_str(lines[0]).map_err(|e| JournalError::Malformed {
        path: name_of(path),
        why: format!("unreadable header: {e}"),
    })?;

    // A footer is the last line and nothing else is, so a file cut off part way
    // through fails here rather than being read as short but valid.
    let footer: Footer =
        serde_json::from_str(lines[lines.len() - 1]).map_err(|_| JournalError::NoFooter {
            seq: Some(header.file_seq),
            path: name_of(path),
        })?;

    let mut records = Vec::with_capacity(footer.count);
    let mut previous: Option<Lsn> = None;
    for line in &lines[1..lines.len() - 1] {
        let parsed: Line = serde_json::from_str(line).map_err(|e| JournalError::Malformed {
            path: name_of(path),
            why: format!("unreadable change: {e}"),
        })?;
        if !parsed.verify() {
            return Err(JournalError::BadChecksum {
                seq: header.file_seq,
                lsn: parsed.record.lsn,
            });
        }
        if let Some(last) = previous
            && parsed.record.lsn != last + 1
        {
            return Err(JournalError::LsnGap {
                after: last,
                found: parsed.record.lsn,
            });
        }
        previous = Some(parsed.record.lsn);
        records.push(parsed.record);
    }

    if records.len() != footer.count {
        return Err(JournalError::CountMismatch {
            seq: header.file_seq,
            expected: footer.count,
            found: records.len(),
        });
    }

    Ok(JournalFile {
        path: path.to_path_buf(),
        header,
        records,
        footer,
        digest: digest_of(&text),
    })
}

/// Read a whole directory of change files, checking the chain as well.
///
/// `after` skips files whose changes a snapshot already contains.
pub fn read_chain(
    dir: &Path,
    after: Lsn,
) -> std::result::Result<Vec<JournalFile>, JournalError> {
    let mut files = Vec::new();
    let mut expected_seq: Option<u64> = None;
    let mut previous_digest: Option<String> = None;
    let mut last_lsn: Option<Lsn> = None;

    for path in files_in(dir) {
        let file = read_file(&path)?;

        // A whole file missing.
        if let Some(expected) = expected_seq
            && file.header.file_seq != expected
        {
            return Err(JournalError::MissingFile {
                expected,
                found: file.header.file_seq,
            });
        }

        // A file swapped for a different one.
        if let Some(previous) = &previous_digest
            && &file.header.prev_sha256 != previous
        {
            return Err(JournalError::BrokenLink {
                seq: file.header.file_seq,
                expected: previous.clone(),
                found: file.header.prev_sha256.clone(),
            });
        }

        // Records missing across a file boundary.
        if let Some(last) = last_lsn
            && let Some(first) = file.records.first()
            && first.lsn != last + 1
        {
            return Err(JournalError::LsnGap {
                after: last,
                found: first.lsn,
            });
        }

        expected_seq = Some(file.header.file_seq + 1);
        previous_digest = Some(file.digest.clone());
        last_lsn = file.records.last().map(|r| r.lsn).or(last_lsn);

        // Kept only if it carries anything the snapshot does not already have.
        if file.footer.end_lsn >= after {
            files.push(file);
        }
    }

    Ok(files)
}

/// Writes the chain of change files.
pub struct Journal {
    dir: PathBuf,
    next_seq: u64,
    /// Digest of the file written before this one.
    prev_sha256: String,
    prev_seq: u64,
    /// Whether to force each file to disk before returning.
    sync: bool,
}

impl Journal {
    /// Open a journal directory, continuing whatever chain is already there.
    pub fn open(dir: impl Into<PathBuf>, sync: bool) -> Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating {}", dir.display()))?;

        // Continue from the last file rather than starting a new chain, or a
        // restart would break the very link a standby uses to check.
        let (prev_seq, prev_sha256) = match files_in(&dir).last() {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .with_context(|| format!("reading {}", path.display()))?;
                let header: Header = serde_json::from_str(text.lines().next().unwrap_or_default())
                    .with_context(|| format!("parsing the header of {}", path.display()))?;
                (header.file_seq, digest_of(&text))
            }
            None => (0, String::new()),
        };

        Ok(Journal {
            dir,
            next_seq: prev_seq + 1,
            prev_sha256,
            prev_seq,
            sync,
        })
    }

    /// Consumed by the loader in step 4.4.
    #[allow(dead_code)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The sequence number the next file will be given.
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// Write a batch of changes.
    ///
    /// Returns the file written, or `None` when there was nothing to write —
    /// a quiet ten minutes should leave no trace, so that a gap in the
    /// sequence always means something is missing.
    pub fn write(&mut self, records: &[ChangeRecord]) -> Result<Option<PathBuf>> {
        if records.is_empty() {
            return Ok(None);
        }

        let start_lsn = records[0].lsn;
        let end_lsn = records[records.len() - 1].lsn;
        let seq = self.next_seq;

        let header = Header {
            file_seq: seq,
            prev_seq: self.prev_seq,
            prev_sha256: self.prev_sha256.clone(),
            start_lsn,
            ts: OffsetDateTime::now_utc(),
        };

        let mut body = String::new();
        body.push_str(&serde_json::to_string(&header)?);
        body.push('\n');
        for record in records {
            body.push_str(&serde_json::to_string(&Line::new(record.clone()))?);
            body.push('\n');
        }

        let footer = Footer {
            end_lsn,
            count: records.len(),
            // Over the header and records only: a digest cannot cover itself.
            sha256: digest_of(&body),
        };
        let mut contents = body;
        contents.push_str(&serde_json::to_string(&footer)?);
        contents.push('\n');

        let path = self.dir.join(file_name(seq, start_lsn, end_lsn));
        self.write_file(&path, &contents)?;

        // The next file's link is to this whole file, footer included.
        self.prev_sha256 = digest_of(&contents);
        self.prev_seq = seq;
        self.next_seq += 1;
        Ok(Some(path))
    }

    /// Write a file, atomically as far as the filesystem allows.
    ///
    /// Written to a temporary name and renamed, so a reader never sees a file
    /// that is still being written — the half-written file would fail its
    /// footer check, but never seeing one at all is better than detecting it.
    fn write_file(&self, path: &Path, contents: &str) -> Result<()> {
        let temporary = path.with_extension(format!("{EXTENSION}.part"));
        let mut file = std::fs::File::create(&temporary)
            .with_context(|| format!("creating {}", temporary.display()))?;
        file.write_all(contents.as_bytes())
            .with_context(|| format!("writing {}", temporary.display()))?;
        if self.sync {
            file.sync_all()
                .with_context(|| format!("syncing {}", temporary.display()))?;
        }
        drop(file);
        std::fs::rename(&temporary, path)
            .with_context(|| format!("renaming {} into place", temporary.display()))?;
        Ok(())
    }
}

/// A hex sha256 digest.
pub fn digest_of(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::change::Op;
    use crate::db::object::{Dbref, ObjType, Object};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gom-journal-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn record(lsn: Lsn) -> ChangeRecord {
        ChangeRecord {
            lsn,
            ts: OffsetDateTime::UNIX_EPOCH,
            actor: Dbref::GOD,
            op: Op::Create {
                id: Dbref(lsn as i64),
                object: Box::new(Object::new(
                    Dbref(lsn as i64),
                    ObjType::Thing,
                    format!("Thing {lsn}"),
                    Dbref::GOD,
                )),
            },
        }
    }

    fn read(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_file_has_a_header_its_records_and_a_footer() {
        let dir = TempDir::new("shape");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        let path = journal
            .write(&[record(1), record(2), record(3)])
            .unwrap()
            .unwrap();

        let lines = read(&path);
        assert_eq!(lines.len(), 5, "header + 3 records + footer");

        let header: Header = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(header.file_seq, 1);
        assert_eq!(header.prev_seq, 0);
        assert!(header.prev_sha256.is_empty(), "the first file links to nothing");
        assert_eq!(header.start_lsn, 1);

        let footer: Footer = serde_json::from_str(lines.last().unwrap()).unwrap();
        assert_eq!(footer.end_lsn, 3);
        assert_eq!(footer.count, 3);
        assert_eq!(footer.sha256.len(), 64);
    }

    #[test]
    fn the_file_name_says_what_is_inside() {
        let dir = TempDir::new("name");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        let path = journal.write(&[record(10), record(11)]).unwrap().unwrap();
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "00000001-lsn10-11.gomj"
        );
    }

    #[test]
    fn a_quiet_period_leaves_no_file_at_all() {
        // A gap in the sequence must always mean something is missing, so an
        // empty flush must not write an empty file.
        let dir = TempDir::new("quiet");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        assert!(journal.write(&[]).unwrap().is_none());
        assert!(files_in(&dir.0).is_empty());
        assert_eq!(journal.next_seq(), 1, "an empty flush consumed a number");
    }

    #[test]
    fn each_record_carries_a_checksum_that_verifies() {
        let dir = TempDir::new("crc");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        let path = journal.write(&[record(1), record(2)]).unwrap().unwrap();

        for line in &read(&path)[1..3] {
            let parsed: Line = serde_json::from_str(line).unwrap();
            assert!(parsed.verify(), "checksum did not survive the round trip");
        }
    }

    #[test]
    fn a_tampered_record_fails_its_checksum() {
        let mut line = Line::new(record(1));
        assert!(line.verify());
        line.record.actor = Dbref(99);
        assert!(!line.verify(), "a changed record kept its old checksum");
    }

    #[test]
    fn files_chain_to_the_one_before() {
        let dir = TempDir::new("chain");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        let first = journal.write(&[record(1)]).unwrap().unwrap();
        let second = journal.write(&[record(2)]).unwrap().unwrap();

        let first_text = std::fs::read_to_string(&first).unwrap();
        let second_header: Header = serde_json::from_str(&read(&second)[0]).unwrap();

        assert_eq!(second_header.file_seq, 2);
        assert_eq!(second_header.prev_seq, 1);
        // The link covers the whole previous file, footer included, so a file
        // swapped for another cannot pass unnoticed.
        assert_eq!(second_header.prev_sha256, digest_of(&first_text));
    }

    #[test]
    fn the_footers_digest_covers_everything_above_it() {
        let dir = TempDir::new("digest");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        let path = journal.write(&[record(1), record(2)]).unwrap().unwrap();

        let lines = read(&path);
        let body: String = lines[..lines.len() - 1]
            .iter()
            .map(|l| format!("{l}\n"))
            .collect();
        let footer: Footer = serde_json::from_str(lines.last().unwrap()).unwrap();
        assert_eq!(footer.sha256, digest_of(&body));
    }

    #[test]
    fn a_restart_continues_the_chain_rather_than_starting_a_new_one() {
        let dir = TempDir::new("restart");
        let first_text = {
            let mut journal = Journal::open(&dir.0, false).unwrap();
            let path = journal.write(&[record(1)]).unwrap().unwrap();
            std::fs::read_to_string(path).unwrap()
        };

        // A fresh Journal over the same directory, as after a restart.
        let mut journal = Journal::open(&dir.0, false).unwrap();
        assert_eq!(journal.next_seq(), 2, "numbering restarted");
        let second = journal.write(&[record(2)]).unwrap().unwrap();

        let header: Header = serde_json::from_str(&read(&second)[0]).unwrap();
        assert_eq!(header.prev_seq, 1);
        assert_eq!(
            header.prev_sha256,
            digest_of(&first_text),
            "the link across the restart is broken"
        );
    }

    #[test]
    fn files_are_listed_in_sequence_order_not_alphabetical_accident() {
        let dir = TempDir::new("order");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        // Enough files that a naive sort would put 10 before 9.
        for lsn in 1..=11 {
            journal.write(&[record(lsn)]).unwrap();
        }
        let listed: Vec<u64> = files_in(&dir.0)
            .iter()
            .map(|p| {
                let text = std::fs::read_to_string(p).unwrap();
                let header: Header =
                    serde_json::from_str(text.lines().next().unwrap()).unwrap();
                header.file_seq
            })
            .collect();
        assert_eq!(listed, (1..=11).collect::<Vec<_>>());
    }

    #[test]
    fn a_partly_written_file_is_never_visible_under_its_real_name() {
        // Written to a .part name and renamed into place, so a reader never
        // opens a file that is still being written.
        let dir = TempDir::new("atomic");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        journal.write(&[record(1)]).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().to_string_lossy().contains(".part"))
            .collect();
        assert!(leftovers.is_empty(), "a temporary file was left behind");
    }

    #[test]
    fn records_keep_their_order_and_their_numbering() {
        let dir = TempDir::new("order2");
        let mut journal = Journal::open(&dir.0, false).unwrap();
        let batch: Vec<ChangeRecord> = (5..=9).map(record).collect();
        let path = journal.write(&batch).unwrap().unwrap();

        let lsns: Vec<Lsn> = read(&path)[1..6]
            .iter()
            .map(|l| serde_json::from_str::<Line>(l).unwrap().record.lsn)
            .collect();
        assert_eq!(lsns, vec![5, 6, 7, 8, 9]);
    }

    #[test]
    fn a_digest_is_stable_and_distinguishes_content() {
        assert_eq!(digest_of("hello"), digest_of("hello"));
        assert_ne!(digest_of("hello"), digest_of("hellp"));
        assert_eq!(digest_of("").len(), 64);
    }
}
