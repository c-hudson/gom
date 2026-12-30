//! What people did, kept where the change log is not.
//!
//! GOM already writes down everything that happens to an *object*: the journal
//! records every attribute set, every creation, every move, with the value
//! before and the value after. What it has never written down is anything that
//! happens to a *person* — nothing said, nothing paged, no arrival, no
//! departure. Those left no trace at all, anywhere, and an audit of somebody's
//! conduct that cannot quote a single word they said is not an audit.
//!
//! ## Why not the journal
//!
//! The journal is how the world is rebuilt. Every record in it is a change
//! that will be replayed on startup and shipped to the standby, and a record
//! carries the value before as well as the value after so it can be undone.
//! None of that is true of a sentence somebody typed: replaying it would do
//! nothing, undoing it means nothing, and the standby has no use for it.
//!
//! It is also a matter of volume. The world's own reason for keeping presence
//! out of the database is that "persisting idle time would bury the change log
//! in noise" — and a room of people talking is very much louder than an idle
//! timer. Speech would become the overwhelming majority of every journal file,
//! which is to say the overwhelming majority of what a restore has to read.
//!
//! An attribute would be worse than either. An attribute holding a transcript
//! is rewritten whole on every line, and every rewrite is a journal record
//! carrying both the old transcript and the new one — quadratic in the number
//! of things said, in the file the server must read to start.
//!
//! So: a log of its own, beside the journal and not in it. Append-only, one
//! file per day, and pruned, which is the other thing the journal is not.
//!
//! ## What is in it
//!
//! One JSON object per line. Read back by scanning days newest-first and
//! stopping when enough have been found, so the cost of a query is set by how
//! much is *shown* rather than by how much has been kept.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::{Date, OffsetDateTime};

use crate::db::object::Dbref;

/// How many days of history are kept.
///
/// Seven. Long enough to answer "what happened over the weekend", short enough
/// that a server holding a transcript of everything anybody ever said is not a
/// thing that quietly comes into existence because nobody chose otherwise.
pub const KEEP_DAYS: i64 = 7;

/// A timestamp as a reader wants it: `09/13 14:03`.
///
/// The log keeps RFC 3339 in UTC because it sorts as text, and what sorts is
/// not what reads. The page used to cut this out of the full stamp by
/// character offset — which worked, and which is a second place that knows the
/// shape of a timestamp this file writes.
///
/// Anything that is not one of ours comes back whole rather than sliced into
/// something that looks like a date and is not.
pub fn short_when(at: &str) -> String {
    let bytes = at.as_bytes();
    let looks_right = bytes.len() >= 16
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':';
    if !looks_right {
        return at.to_string();
    }
    format!("{}/{} {}", &at[5..7], &at[8..10], &at[11..16])
}

/// The kind of thing that happened.
///
/// A closed set, because it is what the filter checkboxes are made of. Kinds
/// are grouped rather than listed one by one in the interface — see
/// [`Kind::group`] — so adding one here does not mean adding a checkbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Said aloud, where the room could hear it: `say`, `pose`, `emote`.
    Speech,
    /// Said to one person: `page`, `whisper`.
    Page,
    /// Arrived.
    Connect,
    /// Left.
    Disconnect,
    /// Turned somebody out.
    Boot,
    /// Said to everybody on the server.
    Wall,
    /// Changed one of the server's settings.
    Settings,
    /// Banned an address for probing, or learned a probe pattern.
    Ban,
}

/// Which checkbox a kind belongs to.
///
/// Three groups, because three is what somebody will actually read: what was
/// said, what happened to objects, and what an administrator did. Object
/// activity does not appear here at all — it comes from the change log, which
/// is a different source with a different shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    /// Anything said to anybody.
    Speech,
    /// Coming and going.
    Connections,
    /// Things only an administrator can do.
    Admin,
    /// Made, changed, destroyed. Read from the journal, never written here.
    Objects,
}

impl Kind {
    pub fn group(self) -> Group {
        match self {
            Kind::Speech | Kind::Page => Group::Speech,
            Kind::Connect | Kind::Disconnect => Group::Connections,
            Kind::Boot | Kind::Wall | Kind::Settings | Kind::Ban => Group::Admin,
        }
    }
}

/// One thing that happened.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// When, RFC 3339, UTC. A string rather than a timestamp so a line of this
    /// file is readable without a tool.
    pub at: String,
    pub kind: Kind,
    /// Who did it, as a plain number. Names change; dbrefs do not.
    pub who: i64,
    /// Their name at the time, so a line still reads after a rename.
    pub name: String,
    /// Where it happened, when that is a place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<i64>,
    /// Who it was done to or said to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// What was said, or where they connected from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

impl Entry {
    /// The line an audit shows.
    ///
    /// Built here rather than in the page, so a terminal and a browser reading
    /// the same history are reading the same words.
    pub fn describe(&self) -> String {
        match self.kind {
            Kind::Speech => format!("{}: {}", self.name, self.text),
            Kind::Page => match &self.target {
                Some(to) => format!("{} paged {to}: {}", self.name, self.text),
                None => format!("{} paged: {}", self.name, self.text),
            },
            Kind::Connect => match self.text.as_str() {
                "" => format!("{} connected", self.name),
                host => format!("{} connected from {host}", self.name),
            },
            Kind::Disconnect => format!("{} disconnected", self.name),
            Kind::Boot => match &self.target {
                Some(to) => format!("{} booted {to}", self.name),
                None => format!("{} booted somebody", self.name),
            },
            Kind::Wall => format!("{} announced: {}", self.name, self.text),
            Kind::Settings => format!("{} changed a setting: {}", self.name, self.text),
            // The address lives in `target` and nowhere else, so a reading
            // that may not see addresses can drop it cleanly.
            Kind::Ban => match &self.target {
                Some(host) => format!("{} banned {host}: {}", self.name, self.text),
                None => format!("{}: {}", self.name, self.text),
            },
        }
    }
}

/// The log itself: a directory of day files.
///
/// Holds an open handle to today's file so the ordinary case — appending a
/// line somebody just said — does not open a file. The handle is dropped and
/// reopened when the day turns over, which is the only thing `day` is for.
pub struct History {
    dir: PathBuf,
    /// Today's file, and which day it is.
    open: Option<(Date, File)>,
    /// Whether each write reaches the disk before returning.
    sync: bool,
}

impl History {
    /// Open a history directory, making it if it is not there.
    pub fn open(dir: impl Into<PathBuf>, sync: bool) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(History {
            dir,
            open: None,
            sync,
        })
    }

    /// The file a given day's entries go in.
    fn path_for(&self, day: Date) -> PathBuf {
        self.dir.join(format!(
            "{:04}-{:02}-{:02}.jsonl",
            day.year(),
            u8::from(day.month()),
            day.day()
        ))
    }

    /// Append one entry.
    ///
    /// Failures are reported to the caller but are not worth stopping a
    /// command for: somebody saying something to a room should not fail
    /// because a disk is full, and the alternative — refusing to let anybody
    /// speak until the audit log can be written — is a denial of service with
    /// extra steps.
    pub fn append(&mut self, entry: &Entry) -> Result<()> {
        let day = OffsetDateTime::parse(&entry.at, &Rfc3339)
            .map(|t| t.date())
            .unwrap_or_else(|_| OffsetDateTime::now_utc().date());

        let reopen = !matches!(&self.open, Some((open_day, _)) if *open_day == day);
        if reopen {
            let path = self.path_for(day);
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .with_context(|| format!("opening {}", path.display()))?;
            self.open = Some((day, file));
        }
        let Some((_, file)) = self.open.as_mut() else {
            return Ok(());
        };

        let mut line = serde_json::to_string(entry).context("encoding a history entry")?;
        line.push('\n');
        file.write_all(line.as_bytes()).context("writing history")?;
        if self.sync {
            file.sync_data().context("syncing history")?;
        }
        Ok(())
    }

    /// Throw away day files older than `keep_days` (the server's
    /// `history.keep_days`, [`KEEP_DAYS`] unless changed).
    ///
    /// Returns how many were removed. Named by the day they hold rather than
    /// by when they were written, so a file's age is a fact about its name and
    /// the clock, never about the filesystem's idea of when it was touched.
    pub fn prune(&mut self, today: Date, keep_days: u32) -> usize {
        let keep = i64::from(keep_days.max(1));
        let Some(oldest) = today.checked_sub(time::Duration::days(keep - 1)) else {
            return 0;
        };
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return 0;
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(day) = day_of(name) else { continue };
            if day < oldest {
                // The handle is dropped first if it happens to be this file,
                // which it will not be — but a pruner that can delete the file
                // it is writing to is a thing to rule out rather than reason
                // about.
                if matches!(&self.open, Some((open_day, _)) if *open_day == day) {
                    self.open = None;
                }
                if fs::remove_file(entry.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }

    /// The days on file, oldest first.
    fn days(&self) -> Vec<Date> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut days: BTreeSet<Date> = BTreeSet::new();
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && let Some(day) = day_of(name)
            {
                days.insert(day);
            }
        }
        days.into_iter().collect()
    }

    /// Read back what somebody did, newest first.
    ///
    /// Days are read newest-first and the scan stops as soon as `limit`
    /// entries have been found, so what a query costs is set by how much it
    /// shows rather than by how much has been kept. Within a day the file is
    /// read in order and reversed, because a day is one file and appending is
    /// the only thing that ever writes to it.
    pub fn read(&self, query: &Query) -> Vec<Entry> {
        let mut found: Vec<Entry> = Vec::new();
        for day in self.days().into_iter().rev() {
            let path = self.path_for(day);
            let Ok(file) = File::open(&path) else { continue };
            let mut day_entries: Vec<Entry> = Vec::new();
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                // A line that does not parse is skipped rather than fatal. The
                // file is appended to by a running server; a torn last line
                // after a crash should cost that line and nothing else.
                let Ok(entry) = serde_json::from_str::<Entry>(&line) else {
                    continue;
                };
                if query.matches(&entry) {
                    day_entries.push(entry);
                }
            }
            day_entries.reverse();
            found.append(&mut day_entries);
            if found.len() >= query.limit {
                found.truncate(query.limit);
                break;
            }
        }
        found
    }
}

/// Pull a date out of a `YYYY-MM-DD.jsonl` name.
///
/// Anything else in the directory is not ours and is left alone — which is
/// what keeps `prune` from deleting a file somebody put there.
fn day_of(name: &str) -> Option<Date> {
    let stem = name.strip_suffix(".jsonl")?;
    let mut parts = stem.split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
}

/// What to look for.
#[derive(Debug, Clone)]
pub struct Query {
    /// Whose history. Entries by anybody else are skipped.
    pub who: Dbref,
    /// Which groups to include. Empty finds nothing, which is what unticking
    /// every box should do.
    pub groups: Vec<Group>,
    /// Words to look for, matched without regard for case against the line an
    /// audit would show.
    pub search: String,
    /// How many entries to return at most.
    pub limit: usize,
}

impl Query {
    fn matches(&self, entry: &Entry) -> bool {
        if entry.who != self.who.as_i64() {
            return false;
        }
        if !self.groups.contains(&entry.kind.group()) {
            return false;
        }
        if self.search.is_empty() {
            return true;
        }
        entry
            .describe()
            .to_lowercase()
            .contains(&self.search.to_lowercase())
    }
}

// ---- Object activity, read from the change log -----------------------------
//
// The other half of an audit, and the half that needs no new recording at all:
// everything that has ever happened to an object is already in the journal,
// with who did it and when. What was missing was a way to ask it a question
// narrower than "replay the world".

/// One thing somebody did to an object.
#[derive(Debug, Clone, Serialize)]
pub struct Deed {
    /// When, RFC 3339, UTC.
    pub at: String,
    /// The line an audit shows.
    pub text: String,
}

/// What somebody did to objects, newest first.
///
/// Files are read newest-first, one at a time, and the scan stops once enough
/// have been found. Deliberately **not** [`crate::db::journal::read_chain`]:
/// that verifies and loads the whole chain into memory, which is the right
/// thing when rebuilding a world and quite wrong when somebody has clicked a
/// tab. A chain here reaches back to the first change ever made.
///
/// `name_of` turns a dbref into something readable. It is passed in rather
/// than looked up here because the names live in the world and this module
/// does not have one.
pub fn object_deeds(
    dir: &Path,
    actor: Dbref,
    search: &str,
    limit: usize,
    name_of: impl Fn(Dbref) -> Option<String>,
) -> Vec<Deed> {
    let mut found: Vec<Deed> = Vec::new();
    let needle = search.to_lowercase();
    for path in crate::db::journal::files_in(dir).into_iter().rev() {
        let Ok(file) = crate::db::journal::read_file(&path) else {
            // A file that will not parse is skipped rather than fatal: an
            // audit is a thing to read, and refusing to show any of it because
            // one old file is damaged helps nobody.
            continue;
        };
        for record in file.records.iter().rev() {
            if record.actor != actor {
                continue;
            }
            let Some(text) = describe_change(record, &name_of) else {
                continue;
            };
            if !needle.is_empty() && !text.to_lowercase().contains(&needle) {
                continue;
            }
            found.push(Deed {
                at: record.ts.format(&Rfc3339).unwrap_or_default(),
                text,
            });
            if found.len() >= limit {
                return found;
            }
        }
    }
    found
}

/// What has happened *to* a place, newest first.
///
/// The other way round from [`object_deeds`], which asks what one person did.
/// A room is not an actor — it does nothing — so its history is the things
/// that happened to it: what came and went, and the moment it was made. Read
/// from the change log, which has recorded all of it since the first day and
/// needed no new writing for any of it.
///
/// Deliberately narrow. What was *said* in a room is not here: speech is
/// somebody's, and a room that kept a transcript of everybody who had ever
/// stood in it would be a different thing from a room.
pub fn deeds_about(
    dir: &Path,
    place: Dbref,
    search: &str,
    limit: usize,
    name_of: impl Fn(Dbref) -> Option<String>,
) -> Vec<Deed> {
    let mut found: Vec<Deed> = Vec::new();
    let needle = search.to_lowercase();
    for path in crate::db::journal::files_in(dir).into_iter().rev() {
        let Ok(file) = crate::db::journal::read_file(&path) else {
            continue;
        };
        for record in file.records.iter().rev() {
            let Some(text) = describe_visit(record, place, &name_of) else {
                continue;
            };
            if !needle.is_empty() && !text.to_lowercase().contains(&needle) {
                continue;
            }
            found.push(Deed {
                at: record.ts.format(&Rfc3339).unwrap_or_default(),
                text,
            });
            if found.len() >= limit {
                return found;
            }
        }
    }
    found
}

/// One change, if it is one this place would remember.
///
/// Coming and going, and the moment it was made. A move is one record naming
/// both ends, so it is asked about twice — once as the place somebody arrived
/// at and once as the place they left — and a move that goes nowhere is not a
/// change at all and never reaches the log to be asked about.
pub fn describe_visit(
    record: &crate::db::change::ChangeRecord,
    place: Dbref,
    name_of: &impl Fn(Dbref) -> Option<String>,
) -> Option<String> {
    use crate::db::change::Op;

    let named = |id: Dbref| match name_of(id) {
        Some(name) => format!("{name} ({id})"),
        None => id.to_string(),
    };
    match &record.op {
        Op::Create { id, .. } if *id == place => Some("this place was made".to_string()),
        Op::Move { id, after, .. } if *after == place => Some(format!("{} arrived", named(*id))),
        Op::Move { id, before, .. } if *before == place => Some(format!("{} left", named(*id))),
        _ => None,
    }
}

/// Render one change as a line somebody can read, or `None` to leave it out.
///
/// Left out: anything whose attribute name begins with an underscore. Those
/// are the world's own bookkeeping — when somebody last connected, which
/// picture is approved, where a window was left — and every one of them is
/// written as a side effect of something already on the record. An audit that
/// listed them would be four fifths noise, and the noise would be the boring
/// four fifths.
pub fn describe_change(
    record: &crate::db::change::ChangeRecord,
    name_of: &impl Fn(Dbref) -> Option<String>,
) -> Option<String> {
    use crate::db::change::Op;

    let named = |id: Dbref| match name_of(id) {
        Some(name) => format!("{name} ({id})"),
        None => id.to_string(),
    };

    Some(match &record.op {
        Op::Create { id, object } => format!("made {} {}", object.otype, named(*id)),
        Op::Destroy { id, object } => format!("destroyed {} ({})", object.name, id),
        Op::Move { id, after, .. } => format!("moved {} to {}", named(*id), named(*after)),
        Op::SetAttr { id, name, after, .. } => {
            if name.starts_with('_') {
                return None;
            }
            match after {
                Some(_) => format!("set {name} on {}", named(*id)),
                None => format!("cleared {name} on {}", named(*id)),
            }
        }
        Op::SetName { id, before, after } => format!("renamed {before} ({id}) to {after}"),
        Op::SetAliases { id, .. } => format!("changed the aliases of {}", named(*id)),
        Op::SetOwner { id, after, .. } => format!("gave {} to {}", named(*id), named(*after)),
        Op::SetHome { id, after, .. } => format!("set the home of {} to {}", named(*id), named(*after)),
        Op::SetDestination { id, after, .. } => format!("linked {} to {}", named(*id), named(*after)),
        Op::SetFlags { id, after, .. } => format!("set the flags of {} to {after}", named(*id)),
        // The bytes themselves, which arrive with the object change that
        // refers to them. Saying so twice is not worth a line.
        Op::PutBlob { .. } | Op::PurgeBlob { .. } => return None,
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_timestamp_reads_as_a_day_and_a_time() {
        // The log keeps RFC 3339 because it sorts as text. What sorts is not
        // what reads, and the page used to cut this out by character offset.
        assert_eq!(short_when("2026-09-13T14:03:22Z"), "09/13 14:03");
        assert_eq!(
            short_when("2026-01-02T00:00:00.123456789Z"),
            "01/02 00:00"
        );
        // Anything that is not one of ours comes back whole rather than
        // sliced into something that looks like a date and is not.
        assert_eq!(short_when(""), "");
        assert_eq!(short_when("yesterday"), "yesterday");
        assert_eq!(short_when("2026-09-13"), "2026-09-13");
    }
    use super::*;
    use time::Month;

    fn at(day: Date, hour: u8) -> String {
        day.with_hms(hour, 0, 0)
            .unwrap()
            .assume_utc()
            .format(&Rfc3339)
            .unwrap()
    }

    fn said(day: Date, hour: u8, who: i64, text: &str) -> Entry {
        Entry {
            at: at(day, hour),
            kind: Kind::Speech,
            who,
            name: format!("#{who}"),
            room: Some(2),
            target: None,
            text: text.to_string(),
        }
    }

    fn a_day(y: i32, m: u8, d: u8) -> Date {
        Date::from_calendar_date(y, Month::try_from(m).unwrap(), d).unwrap()
    }

    fn query(who: i64) -> Query {
        Query {
            who: Dbref::new(who),
            groups: vec![Group::Speech, Group::Connections, Group::Admin],
            search: String::new(),
            limit: 100,
        }
    }

    #[test]
    fn a_line_written_comes_back() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        let day = a_day(2026, 9, 9);
        log.append(&said(day, 10, 5, "hello")).unwrap();
        let back = log.read(&query(5));
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].text, "hello");
    }

    #[test]
    fn each_day_gets_its_own_file() {
        // Which is what makes pruning a matter of deleting whole files rather
        // than rewriting one.
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        log.append(&said(a_day(2026, 9, 8), 10, 5, "monday")).unwrap();
        log.append(&said(a_day(2026, 9, 9), 10, 5, "tuesday")).unwrap();
        let mut names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["2026-09-08.jsonl", "2026-09-09.jsonl"]);
    }

    #[test]
    fn the_newest_is_first() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        log.append(&said(a_day(2026, 9, 8), 10, 5, "older")).unwrap();
        log.append(&said(a_day(2026, 9, 9), 10, 5, "newer")).unwrap();
        log.append(&said(a_day(2026, 9, 9), 11, 5, "newest")).unwrap();
        let back = log.read(&query(5));
        let texts: Vec<&str> = back.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, vec!["newest", "newer", "older"]);
    }

    #[test]
    fn a_seventh_day_is_kept_and_an_eighth_is_not() {
        // The whole of the retention promise, and the reason the files are
        // named by the day they hold: age is a fact about the name and the
        // clock, never about when the filesystem thinks a file was touched.
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        let today = a_day(2026, 9, 9);
        for back in 0..10 {
            let day = today.checked_sub(time::Duration::days(back)).unwrap();
            log.append(&said(day, 10, 5, "spoke")).unwrap();
        }
        assert_eq!(log.days().len(), 10);
        let removed = log.prune(today, KEEP_DAYS as u32);
        assert_eq!(removed, 3, "ten days kept back to seven");
        let days = log.days();
        assert_eq!(days.len(), KEEP_DAYS as usize);
        assert!(days.contains(&today.checked_sub(time::Duration::days(6)).unwrap()));
        assert!(!days.contains(&today.checked_sub(time::Duration::days(7)).unwrap()));
    }

    #[test]
    fn pruning_leaves_alone_what_is_not_ours() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        fs::write(dir.join("notes.txt"), b"mine").unwrap();
        fs::write(dir.join("2026-09-01.txt"), b"also mine").unwrap();
        log.append(&said(a_day(2026, 8, 1), 10, 5, "ancient")).unwrap();
        assert_eq!(log.prune(a_day(2026, 9, 9), KEEP_DAYS as u32), 1);
        assert!(dir.join("notes.txt").exists());
        assert!(dir.join("2026-09-01.txt").exists());
    }

    #[test]
    fn one_persons_history_is_not_anothers() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        let day = a_day(2026, 9, 9);
        log.append(&said(day, 10, 5, "mine")).unwrap();
        log.append(&said(day, 11, 6, "theirs")).unwrap();
        let back = log.read(&query(5));
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].text, "mine");
    }

    #[test]
    fn unticking_every_box_finds_nothing() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        log.append(&said(a_day(2026, 9, 9), 10, 5, "hello")).unwrap();
        let mut q = query(5);
        q.groups.clear();
        assert!(log.read(&q).is_empty());
    }

    #[test]
    fn a_group_filters_by_kind_and_not_by_name() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        let day = a_day(2026, 9, 9);
        log.append(&said(day, 10, 5, "hello")).unwrap();
        log.append(&Entry {
            at: at(day, 11),
            kind: Kind::Connect,
            who: 5,
            name: "Ada".into(),
            room: None,
            target: None,
            text: "10.0.0.1".into(),
        })
        .unwrap();
        let mut q = query(5);
        q.groups = vec![Group::Connections];
        let back = log.read(&q);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].kind, Kind::Connect);
    }

    #[test]
    fn searching_matches_the_line_that_is_shown() {
        // Not the raw text: "connected from 10.0.0.1" is what somebody reads,
        // so it is what they should be able to search for.
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        log.append(&Entry {
            at: at(a_day(2026, 9, 9), 11),
            kind: Kind::Connect,
            who: 5,
            name: "Ada".into(),
            room: None,
            target: None,
            text: "10.0.0.1".into(),
        })
        .unwrap();
        let mut q = query(5);
        q.search = "CONNECTED FROM 10.0".into();
        assert_eq!(log.read(&q).len(), 1);
        q.search = "disconnected".into();
        assert!(log.read(&q).is_empty());
    }

    #[test]
    fn a_limit_stops_the_scan() {
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        for back in 0..5 {
            let day = a_day(2026, 9, 9).checked_sub(time::Duration::days(back)).unwrap();
            log.append(&said(day, 10, 5, "spoke")).unwrap();
        }
        let mut q = query(5);
        q.limit = 2;
        assert_eq!(log.read(&q).len(), 2);
    }

    #[test]
    fn a_torn_line_costs_that_line_and_nothing_else() {
        // The file is appended to by a running server. A crash mid-write
        // should not make the whole day unreadable.
        let dir = tempdir();
        let mut log = History::open(&dir, false).unwrap();
        let day = a_day(2026, 9, 9);
        log.append(&said(day, 10, 5, "first")).unwrap();
        log.append(&said(day, 11, 5, "second")).unwrap();
        let path = dir.join("2026-09-09.jsonl");
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{\"at\":\"2026-09-09T12:00:0");
        fs::write(&path, text).unwrap();
        assert_eq!(log.read(&query(5)).len(), 2);
    }

    /// A directory nothing else is using, named for this test run.
    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gom-history-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
