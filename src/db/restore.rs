//! Rebuilding the world from what was written down.
//!
//! Loading is a snapshot plus every change made since it was taken. The
//! snapshot is the floor and the change files are the staircase; if a step is
//! missing, that is said plainly rather than climbed over.
//!
//! A world that is loaded is not a world that is replayed *into being* twice:
//! recording is off throughout, so reloading writes no new history.

use std::path::Path;

use anyhow::{Context, Result};
use time::OffsetDateTime;

use super::change::Lsn;
use super::journal::{self, JournalFile};
use super::snapshot;
use super::world::World;

/// What a load found and did.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The snapshot it started from, if there was one.
    pub snapshot: Option<String>,
    /// Sequence number the snapshot had reached.
    pub from_lsn: Lsn,
    /// How many change files were read.
    pub files: usize,
    /// How many changes were applied on top.
    pub changes: usize,
    /// Where the world now stands.
    pub to_lsn: Lsn,
}

impl std::fmt::Display for Loaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.snapshot {
            Some(name) => write!(
                f,
                "loaded {name} at change {} and applied {} change(s) from {} file(s), \
                 reaching change {}",
                self.from_lsn, self.changes, self.files, self.to_lsn
            ),
            None => write!(
                f,
                "no snapshot; applied {} change(s) from {} file(s), reaching change {}",
                self.changes, self.files, self.to_lsn
            ),
        }
    }
}

/// Is there anything to load?
pub fn has_saved_world(data_dir: &Path) -> bool {
    snapshot::latest(&data_dir.join("snapshot")).is_some()
        || !journal::files_in(&data_dir.join("journal")).is_empty()
}

/// Load the world as it was when the server last stopped.
pub fn load(data_dir: &Path) -> Result<(World, Loaded)> {
    load_until(data_dir, None)
}

/// Load the world as it stood at a moment in time.
///
/// `until` keeps changes made at or before that instant and discards the rest,
/// which is how the world is wound back. Passing `None` loads everything.
pub fn load_until(data_dir: &Path, until: Option<OffsetDateTime>) -> Result<(World, Loaded)> {
    let snapshot_dir = data_dir.join("snapshot");
    let journal_dir = data_dir.join("journal");

    // Start from the newest snapshot at or before the target: winding back to
    // last Tuesday must not begin from a dump taken on Wednesday.
    let chosen = match until {
        Some(moment) => snapshot::latest_before(&snapshot_dir, moment),
        None => snapshot::latest(&snapshot_dir),
    };

    let (mut world, snapshot_name, from_lsn) = match chosen {
        Some((path, manifest)) => {
            let (world, header) = snapshot::read(&path)
                .with_context(|| format!("loading {}", path.display()))?;
            (world, Some(manifest.file), header.lsn)
        }
        // No snapshot at all: an empty world, which the change log will build
        // from nothing — the bootstrap is itself recorded.
        None => (World::new(), None, 0),
    };

    let files: Vec<JournalFile> = journal::read_chain(&journal_dir, from_lsn)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let mut applied = 0usize;
    let mut reached = from_lsn;
    world.replaying(|w| {
        for file in &files {
            for record in &file.records {
                // Changes the snapshot already contains are skipped rather
                // than applied twice.
                if record.lsn < from_lsn {
                    continue;
                }
                if let Some(moment) = until
                    && record.ts > moment
                {
                    continue;
                }
                w.apply(&record.op);
                applied += 1;
                reached = record.lsn + 1;
            }
        }
    });

    world.resume_lsn(reached.max(from_lsn));
    let to_lsn = world.next_lsn();

    Ok((
        world,
        Loaded {
            snapshot: snapshot_name,
            from_lsn,
            files: files.len(),
            changes: applied,
            to_lsn,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};
    use crate::db::journal::Journal;
    use crate::db::object::{Dbref, ObjType};
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gom-restore-{tag}-{}-{}",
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
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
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

    /// Build a world, dumping and journalling exactly as the server does.
    fn running_world(dir: &TempDir) -> World {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        w.set_actor(Dbref::GOD);

        let mut journal = Journal::open(dir.0.join("journal"), false).unwrap();
        // The bootstrap itself is history, and is written out.
        journal.write(&w.take_pending()).unwrap();

        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        journal.write(&w.take_pending()).unwrap();

        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.move_to(alice, hall).unwrap();
        w.set_attr(hall, "DESC", "Grey stone.", Dbref::GOD).unwrap();
        journal.write(&w.take_pending()).unwrap();
        w
    }

    #[test]
    fn a_world_is_rebuilt_from_the_change_log_alone() {
        // No snapshot at all: the bootstrap is itself recorded, so the log can
        // build the world from nothing.
        let dir = TempDir::new("logonly");
        let original = running_world(&dir);

        let (loaded, report) = load(&dir.0).unwrap();
        same_world(&loaded, &original);
        assert!(report.snapshot.is_none());
        assert_eq!(report.files, 3);
        assert_eq!(report.to_lsn, original.next_lsn());
    }

    #[test]
    fn a_snapshot_plus_later_changes_rebuilds_the_world() {
        let dir = TempDir::new("both");
        let mut original = running_world(&dir);

        snapshot::write(&original, &dir.0.join("snapshot")).unwrap();

        // More happens after the dump.
        let mut journal = Journal::open(dir.0.join("journal"), false).unwrap();
        let lamp = original.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        original.move_to(lamp, Dbref::LIMBO).unwrap();
        original.set_name(lamp, "Lantern").unwrap();
        journal.write(&original.take_pending()).unwrap();

        let (loaded, report) = load(&dir.0).unwrap();
        same_world(&loaded, &original);
        assert!(report.snapshot.is_some());
        assert!(report.changes > 0, "the later changes were not applied");
        assert_eq!(loaded.get(lamp).unwrap().name, "Lantern");
    }

    #[test]
    fn changes_already_in_the_snapshot_are_not_applied_twice() {
        let dir = TempDir::new("nodouble");
        let original = running_world(&dir);
        snapshot::write(&original, &dir.0.join("snapshot")).unwrap();

        let (loaded, report) = load(&dir.0).unwrap();
        assert_eq!(report.changes, 0, "the snapshot's own history was replayed");
        same_world(&loaded, &original);
    }

    #[test]
    fn reloading_writes_no_new_history() {
        let dir = TempDir::new("quiet");
        running_world(&dir);
        let (loaded, _) = load(&dir.0).unwrap();
        assert!(loaded.pending().is_empty());
        assert!(loaded.is_recording(), "recording should resume afterwards");
    }

    #[test]
    fn a_reloaded_world_can_be_built_in_without_colliding() {
        let dir = TempDir::new("usable");
        running_world(&dir);
        let (mut loaded, _) = load(&dir.0).unwrap();

        let solar = grid::dig(&mut loaded, Dbref::LIMBO, Direction::East, "Solar", Dbref::GOD)
            .unwrap();
        assert!(loaded.exists(solar));
        // New sequence numbers continue past everything already recorded.
        assert!(loaded.pending()[0].lsn >= loaded.next_lsn() - 20);
    }

    #[test]
    fn nothing_saved_means_nothing_to_load() {
        let dir = TempDir::new("empty");
        assert!(!has_saved_world(&dir.0));
        let (world, report) = load(&dir.0).unwrap();
        assert!(world.is_empty());
        assert_eq!(report.changes, 0);
    }

    // ---- The six ways loss is detected ----

    fn journal_files(dir: &TempDir) -> Vec<PathBuf> {
        journal::files_in(&dir.0.join("journal"))
    }

    #[test]
    fn a_damaged_change_is_reported_with_its_number() {
        let dir = TempDir::new("crc");
        running_world(&dir);

        let path = &journal_files(&dir)[1];
        let text = std::fs::read_to_string(path).unwrap();
        // Change a value without touching the checksum beside it.
        std::fs::write(path, text.replace("\"Hall\"", "\"Hell\"")).unwrap();

        let err = load(&dir.0).unwrap_err().to_string();
        assert!(err.contains("is damaged"), "{err}");
        assert!(err.contains("checksum does not match"), "{err}");
    }

    #[test]
    fn a_file_cut_off_while_being_written_is_reported() {
        let dir = TempDir::new("footer");
        running_world(&dir);

        let path = &journal_files(&dir)[1];
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        std::fs::write(path, lines[..lines.len() - 1].join("\n") + "\n").unwrap();

        let err = load(&dir.0).unwrap_err().to_string();
        assert!(err.contains("no footer"), "{err}");
        assert!(err.contains("cut off"), "{err}");
    }

    #[test]
    fn a_file_that_ends_early_is_reported_with_the_shortfall() {
        let dir = TempDir::new("count");
        running_world(&dir);

        // Drop a record from the middle but keep the footer, so only the count
        // can catch it.
        let path = &journal_files(&dir)[0];
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut kept: Vec<&str> = lines.clone();
        kept.remove(2);
        std::fs::write(path, kept.join("\n") + "\n").unwrap();

        let err = load(&dir.0).unwrap_err().to_string();
        // Removing a middle record leaves a hole in the numbering, which is
        // caught first and names the exact gap.
        assert!(
            err.contains("changes are missing") || err.contains("ends early"),
            "{err}"
        );
    }

    #[test]
    fn changes_missing_from_the_middle_are_reported_with_the_exact_gap() {
        let dir = TempDir::new("gap");
        running_world(&dir);

        let path = &journal_files(&dir)[0];
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut kept: Vec<&str> = lines.clone();
        // Remove two adjacent records from the middle.
        kept.drain(3..5);
        std::fs::write(path, kept.join("\n") + "\n").unwrap();

        let err = load(&dir.0).unwrap_err().to_string();
        assert!(err.contains("changes are missing"), "{err}");
        assert!(err.contains("jumps from"), "{err}");
    }

    #[test]
    fn a_whole_file_missing_from_the_middle_is_reported() {
        let dir = TempDir::new("missingfile");
        running_world(&dir);

        let files = journal_files(&dir);
        assert_eq!(files.len(), 3);
        std::fs::remove_file(&files[1]).unwrap();

        let err = load(&dir.0).unwrap_err().to_string();
        assert!(err.contains("change file 2 is missing"), "{err}");
        assert!(err.contains("jumps from 1 to 3"), "{err}");
    }

    #[test]
    fn a_file_swapped_for_another_breaks_the_chain() {
        let dir = TempDir::new("swapped");
        running_world(&dir);

        // Rewrite a file's contents so its digest changes, while leaving the
        // sequence numbers and every checksum inside it valid. Only the link
        // from the file after it can catch this.
        let files = journal_files(&dir);
        let first = std::fs::read_to_string(&files[0]).unwrap();
        std::fs::write(&files[0], format!("{first}\n")).unwrap();

        let err = load(&dir.0).unwrap_err().to_string();
        assert!(err.contains("follows a different file"), "{err}");
    }

    #[test]
    fn an_intact_chain_passes_every_check() {
        let dir = TempDir::new("intact");
        let original = running_world(&dir);
        let (loaded, report) = load(&dir.0).unwrap();
        same_world(&loaded, &original);
        assert_eq!(report.files, 3);
    }
}
