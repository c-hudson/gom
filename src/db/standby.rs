//! Following a world from its change files.
//!
//! A standby holds a copy of another server's world and keeps it current by
//! reading that server's change files as they appear. It never invents
//! anything: every object it holds arrived as a recorded change, applied in
//! the order it was recorded.
//!
//! What makes this safe rather than hopeful is the envelope built in step 4.2.
//! A follower checks the chain every time it reads, so a file that never
//! arrived, arrived twice, or arrived damaged is **reported and refused**
//! rather than skipped over. A standby that quietly diverged would be worse
//! than no standby at all: it would look ready.

use std::path::{Path, PathBuf};

use anyhow::Result;
use time::OffsetDateTime;

use super::change::Lsn;
use super::journal::{self, JournalError};
use super::restore;
use super::world::World;

/// What one round of following did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Caught {
    /// Change files newly read.
    pub files: usize,
    /// Changes newly applied.
    pub changes: usize,
    /// Where the copy now stands.
    pub lsn: Lsn,
    /// When the newest change it applied was made.
    pub as_of: Option<OffsetDateTime>,
}

impl std::fmt::Display for Caught {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.changes == 0 {
            return write!(f, "nothing new (at change {})", self.lsn);
        }
        write!(
            f,
            "applied {} change(s) from {} file(s), now at change {}",
            self.changes, self.files, self.lsn
        )
    }
}

/// A copy of a world, kept current from another server's change files.
pub struct Follower {
    /// Where the primary's change files appear.
    source: PathBuf,
    world: World,
    /// The next sequence number expected.
    next_lsn: Lsn,
    /// How many files had been read last time, so only new ones are re-read.
    seen_files: usize,
}

impl Follower {
    /// Begin following, starting from whatever is already on hand.
    ///
    /// The same loader a server uses at startup, so a standby begins from a
    /// snapshot when there is one and from the log alone when there is not.
    pub fn start(source: impl Into<PathBuf>, data_dir: &Path) -> Result<(Follower, restore::Loaded)> {
        let (world, report) = restore::load(data_dir)?;
        let next_lsn = world.next_lsn();
        Ok((
            Follower {
                source: source.into(),
                world,
                next_lsn,
                seen_files: 0,
            },
            report,
        ))
    }

    /// Begin following an empty world, with nothing on hand at all.
    ///
    /// Used by the tests, and by a standby set up with no starting snapshot.
    #[allow(dead_code)]
    pub fn fresh(source: impl Into<PathBuf>) -> Follower {
        Follower {
            source: source.into(),
            world: World::new(),
            next_lsn: 0,
            seen_files: 0,
        }
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    /// Where the copy stands.
    #[allow(dead_code)]
    pub fn lsn(&self) -> Lsn {
        self.next_lsn
    }

    /// Read whatever has appeared since last time and apply it.
    ///
    /// The whole chain is checked, not only the new part: a file that was
    /// replaced after being read would otherwise pass unnoticed, and that is
    /// exactly what the digests are there to catch.
    pub fn catch_up(&mut self) -> Result<Caught, JournalError> {
        let files = journal::read_chain(&self.source, 0)?;
        let mut caught = Caught {
            lsn: self.next_lsn,
            ..Caught::default()
        };

        let mut newly_read = 0usize;
        for file in &files {
            newly_read += 1;
            // Nothing in it that this copy has not already applied.
            if file.footer.end_lsn < self.next_lsn {
                continue;
            }
            let mut applied_here = 0usize;
            self.world.replaying(|w| {
                for record in &file.records {
                    if record.lsn < self.next_lsn {
                        continue;
                    }
                    w.apply(&record.op);
                    applied_here += 1;
                    caught.as_of = Some(record.ts);
                }
            });
            if applied_here > 0 {
                caught.files += 1;
                caught.changes += applied_here;
                self.next_lsn = file.footer.end_lsn + 1;
            }
        }

        self.seen_files = newly_read;
        self.world.resume_lsn(self.next_lsn);
        caught.lsn = self.next_lsn;
        Ok(caught)
    }

    /// How many change files the source holds.
    #[allow(dead_code)]
    pub fn files_seen(&self) -> usize {
        self.seen_files
    }

    /// Write what has been followed so far, so the standby can be restarted
    /// without reading the whole chain again.
    pub fn save(&self, data_dir: &Path) -> Result<PathBuf> {
        super::snapshot::write(&self.world, &data_dir.join("snapshot"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};
    use crate::db::journal::Journal;
    use crate::db::object::{Dbref, ObjType};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gom-standby-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(path.join("snapshot")).unwrap();
            std::fs::create_dir_all(path.join("journal")).unwrap();
            TempDir(path)
        }

        fn journal(&self) -> PathBuf {
            self.0.join("journal")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A primary server that can be built up a batch at a time.
    struct Primary {
        world: World,
        journal: Journal,
    }

    impl Primary {
        fn new(dir: &TempDir) -> Primary {
            let mut world = World::new();
            bootstrap(&mut world, Some("opensesame")).unwrap();
            world.set_actor(Dbref::GOD);
            let mut journal = Journal::open(dir.journal(), false).unwrap();
            journal.write(&world.take_pending()).unwrap();
            Primary { world, journal }
        }

        /// Write out whatever has happened since the last flush.
        fn flush(&mut self) {
            let pending = self.world.take_pending();
            if !pending.is_empty() {
                self.journal.write(&pending).unwrap();
            }
        }
    }

    fn same_world(a: &World, b: &World) {
        let ids: std::collections::BTreeSet<Dbref> =
            a.iter().chain(b.iter()).map(|o| o.id).collect();
        for id in ids {
            assert_eq!(
                a.get(id).map(|o| serde_json::to_string(o).unwrap()),
                b.get(id).map(|o| serde_json::to_string(o).unwrap()),
                "objects at {id} differ"
            );
        }
        assert_eq!(a.len(), b.len());
    }

    #[test]
    fn a_standby_catches_up_from_nothing() {
        let dir = TempDir::new("fresh");
        let mut primary = Primary::new(&dir);

        let mut standby = Follower::fresh(dir.journal());
        let caught = standby.catch_up().unwrap();
        assert!(caught.changes > 0);
        same_world(standby.world(), &primary.world);
        let _ = &mut primary;
    }

    #[test]
    fn a_standby_follows_changes_as_they_are_written() {
        let dir = TempDir::new("follow");
        let mut primary = Primary::new(&dir);
        let mut standby = Follower::fresh(dir.journal());
        standby.catch_up().unwrap();

        let hall = grid::dig(
            &mut primary.world,
            Dbref::LIMBO,
            Direction::North,
            "Hall",
            Dbref::GOD,
        )
        .unwrap();
        primary.flush();

        let caught = standby.catch_up().unwrap();
        assert!(caught.changes > 0, "{caught}");
        assert_eq!(caught.files, 1);
        assert_eq!(standby.world().get(hall).unwrap().name, "Hall");
        same_world(standby.world(), &primary.world);
    }

    #[test]
    fn nothing_new_means_nothing_done() {
        let dir = TempDir::new("quiet");
        Primary::new(&dir);
        let mut standby = Follower::fresh(dir.journal());
        standby.catch_up().unwrap();

        let caught = standby.catch_up().unwrap();
        assert_eq!(caught.changes, 0);
        assert_eq!(caught.files, 0);
        assert!(caught.to_string().contains("nothing new"), "{caught}");
    }

    #[test]
    fn a_change_is_never_applied_twice() {
        // Catching up repeatedly must be safe: a standby polls, and a world
        // built twice from the same change would be a world that diverged.
        let dir = TempDir::new("once");
        let mut primary = Primary::new(&dir);
        let mut standby = Follower::fresh(dir.journal());

        let lamp = primary
            .world
            .create(ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        primary.world.move_to(lamp, Dbref::LIMBO).unwrap();
        primary.flush();

        for _ in 0..5 {
            standby.catch_up().unwrap();
        }
        same_world(standby.world(), &primary.world);
        // Whatever the primary has, rather than a number written down here:
        // seeding a new object into room 2 is not a replication failure.
        assert_eq!(
            standby.world().get(Dbref::LIMBO).unwrap().contents,
            primary.world.get(Dbref::LIMBO).unwrap().contents
        );
        assert!(standby.world().get(Dbref::LIMBO).unwrap().contents.contains(&lamp));
    }

    #[test]
    fn a_long_run_of_changes_arrives_in_order() {
        let dir = TempDir::new("order");
        let mut primary = Primary::new(&dir);
        let mut standby = Follower::fresh(dir.journal());

        // Ten batches, caught up between each, as a standby would.
        let mut room = Dbref::LIMBO;
        for n in 0..10 {
            room = grid::dig(
                &mut primary.world,
                room,
                Direction::North,
                format!("Room {n}"),
                Dbref::GOD,
            )
            .unwrap();
            primary.flush();
            standby.catch_up().unwrap();
        }
        same_world(standby.world(), &primary.world);
        assert_eq!(standby.lsn(), primary.world.next_lsn());
    }

    #[test]
    fn catching_up_all_at_once_gives_the_same_world_as_step_by_step() {
        let dir = TempDir::new("batch");
        let mut primary = Primary::new(&dir);
        let mut room = Dbref::LIMBO;
        for n in 0..10 {
            room = grid::dig(
                &mut primary.world,
                room,
                Direction::North,
                format!("Room {n}"),
                Dbref::GOD,
            )
            .unwrap();
            primary.flush();
        }

        let mut standby = Follower::fresh(dir.journal());
        standby.catch_up().unwrap();
        same_world(standby.world(), &primary.world);
    }

    // ---- Refusing what cannot be trusted ----

    #[test]
    fn a_missing_file_stops_the_standby_rather_than_being_skipped() {
        // A standby that quietly diverged would be worse than none: it would
        // look ready.
        let dir = TempDir::new("missing");
        let mut primary = Primary::new(&dir);
        for n in 0..3 {
            primary
                .world
                .create(ObjType::Thing, format!("Thing {n}"), Dbref::GOD)
                .unwrap();
            primary.flush();
        }

        let files = journal::files_in(&dir.journal());
        assert!(files.len() >= 3);
        std::fs::remove_file(&files[1]).unwrap();

        let mut standby = Follower::fresh(dir.journal());
        let err = standby.catch_up().unwrap_err();
        assert!(
            matches!(err, JournalError::MissingFile { .. }),
            "{err}"
        );
        assert!(err.to_string().contains("is missing"), "{err}");
    }

    #[test]
    fn a_damaged_change_stops_the_standby() {
        let dir = TempDir::new("damaged");
        let mut primary = Primary::new(&dir);
        primary
            .world
            .create(ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        primary.flush();

        let files = journal::files_in(&dir.journal());
        let path = files.last().unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        std::fs::write(path, text.replace("\"Lamp\"", "\"Lamq\"")).unwrap();

        let mut standby = Follower::fresh(dir.journal());
        let err = standby.catch_up().unwrap_err();
        assert!(matches!(err, JournalError::BadChecksum { .. }), "{err}");
    }

    #[test]
    fn a_file_swapped_after_being_read_is_noticed_on_the_next_round() {
        // The whole chain is checked each time, not only the new part.
        let dir = TempDir::new("swapped");
        let mut primary = Primary::new(&dir);
        let mut standby = Follower::fresh(dir.journal());
        standby.catch_up().unwrap();

        primary
            .world
            .create(ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        primary.flush();

        // The first file is altered in a way that leaves it internally valid.
        let files = journal::files_in(&dir.journal());
        let text = std::fs::read_to_string(&files[0]).unwrap();
        std::fs::write(&files[0], format!("{text}\n")).unwrap();

        let err = standby.catch_up().unwrap_err();
        assert!(matches!(err, JournalError::BrokenLink { .. }), "{err}");
    }

    #[test]
    fn a_file_still_being_written_stops_the_standby_until_it_is_finished() {
        // The primary writes to a temporary name and renames, so this should
        // not arise — but a copy made by other means might catch one part way.
        let dir = TempDir::new("torn");
        let mut primary = Primary::new(&dir);
        primary
            .world
            .create(ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        primary.flush();

        let files = journal::files_in(&dir.journal());
        let path = files.last().unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        std::fs::write(path, lines[..lines.len() - 1].join("\n") + "\n").unwrap();

        let mut standby = Follower::fresh(dir.journal());
        let err = standby.catch_up().unwrap_err();
        assert!(matches!(err, JournalError::NoFooter { .. }), "{err}");
    }

    #[test]
    fn a_standby_can_be_saved_and_started_again_where_it_left_off() {
        let dir = TempDir::new("resume");
        let copy = TempDir::new("resume-copy");
        let mut primary = Primary::new(&dir);

        let mut standby = Follower::fresh(dir.journal());
        standby.catch_up().unwrap();
        standby.save(&copy.0).unwrap();
        let reached = standby.lsn();

        // More happens while the standby is away.
        let hall = grid::dig(
            &mut primary.world,
            Dbref::LIMBO,
            Direction::North,
            "Hall",
            Dbref::GOD,
        )
        .unwrap();
        primary.flush();

        // Started again from what it saved, rather than from the beginning.
        let (mut resumed, report) = Follower::start(dir.journal(), &copy.0).unwrap();
        assert!(report.snapshot.is_some(), "{report}");
        assert_eq!(resumed.lsn(), reached);

        resumed.catch_up().unwrap();
        assert_eq!(resumed.world().get(hall).unwrap().name, "Hall");
        same_world(resumed.world(), &primary.world);
    }

    #[test]
    fn a_standby_reports_how_current_it_is() {
        let dir = TempDir::new("asof");
        let mut primary = Primary::new(&dir);
        primary
            .world
            .create(ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        primary.flush();

        let mut standby = Follower::fresh(dir.journal());
        let caught = standby.catch_up().unwrap();
        assert!(caught.as_of.is_some(), "it should say how current it is");
        assert!(caught.to_string().contains("applied"), "{caught}");
    }

    #[test]
    fn an_empty_source_is_not_an_error() {
        // A standby started before the primary has written anything simply has
        // nothing to do yet.
        let dir = TempDir::new("empty");
        let mut standby = Follower::fresh(dir.journal());
        let caught = standby.catch_up().unwrap();
        assert_eq!(caught.changes, 0);
        assert!(standby.world().is_empty());
    }
}
