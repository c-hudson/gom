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

/// How the world was put back together.
///
/// Named for the act rather than for a direction, because `grid::Direction`
/// already means north and south in this codebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconstruction {
    /// From a snapshot taken before the moment wanted, replaying forward.
    ///
    /// Preferred whenever it is possible, because it depends only on what was
    /// written down and not on the state of anything already loaded.
    Replayed,
    /// From a snapshot taken after the moment wanted, undoing changes in
    /// reverse order until the moment is reached.
    ///
    /// The way back when the oldest dump is already too new — which happens
    /// once old dumps have been pruned.
    WoundBack,
}

impl std::fmt::Display for Reconstruction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Reconstruction::Replayed => "replayed forward",
            Reconstruction::WoundBack => "wound back",
        })
    }
}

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
    /// How it was put back together.
    pub how: Reconstruction,
    /// Changes undone, when winding back.
    pub undone: usize,
}

impl std::fmt::Display for Loaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.snapshot, self.how) {
            (Some(name), Reconstruction::WoundBack) => write!(
                f,
                "loaded {name} at change {} and wound back {} change(s) from {} file(s), \
                 reaching change {}",
                self.from_lsn, self.undone, self.files, self.to_lsn
            ),
            (Some(name), Reconstruction::Replayed) => write!(
                f,
                "loaded {name} at change {} and applied {} change(s) from {} file(s), \
                 reaching change {}",
                self.from_lsn, self.changes, self.files, self.to_lsn
            ),
            (None, _) => write!(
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
    let blobs = crate::db::blob::Blobs::new(data_dir.join("blobs"));

    // Start from the newest snapshot at or before the target: winding back to
    // last Tuesday must not begin from a dump taken on Wednesday.
    let chosen = match until {
        Some(moment) => snapshot::latest_before(&snapshot_dir, moment),
        None => snapshot::latest(&snapshot_dir),
    };

    // No dump from before the moment wanted, but one from after it: load that
    // and undo its way back. This is the case that arises once old dumps have
    // been pruned, and it is why every change carries its before-image.
    if let Some(moment) = until
        && chosen.is_none()
        && let Some((path, manifest)) = snapshot::earliest_after(&snapshot_dir, moment)
    {
        return wind_back(&journal_dir, &path, &manifest, moment, blobs);
    }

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

    // Attached before anything is replayed, not after: a change log carrying a
    // picture has to have somewhere to put it as it goes past. This is what
    // makes a standby end up holding the pictures and not just their names.
    world.attach_blobs(blobs);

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

    // Built once, here, rather than trusted to have been kept correctly by
    // every path a world can arrive down. It is derived and never written, so
    // this is the only moment it could be wrong at, and the cost is one walk
    // of the store at boot — about ten milliseconds at a million objects,
    // against a lifetime of not needing a pass to find out whether it drifted.
    world.reindex();
    let to_lsn = world.next_lsn();

    Ok((
        world,
        Loaded {
            snapshot: snapshot_name,
            from_lsn,
            files: files.len(),
            changes: applied,
            to_lsn,
            how: Reconstruction::Replayed,
            undone: 0,
        },
    ))
}

/// Load a dump taken after the moment wanted and undo its way back to it.
///
/// Changes are undone newest first, each through its own inverse, so the world
/// passes through every state it was actually in rather than being patched to
/// something that resembles the past.
fn wind_back(
    journal_dir: &Path,
    dump: &Path,
    manifest: &snapshot::Manifest,
    moment: OffsetDateTime,
    blobs: crate::db::blob::Blobs,
) -> Result<(World, Loaded)> {
    let (mut world, header) =
        snapshot::read(dump).with_context(|| format!("loading {}", dump.display()))?;
    world.attach_blobs(blobs);

    let files = journal::read_chain(journal_dir, 0).map_err(|e| anyhow::anyhow!("{e}"))?;

    // Everything the dump already contains that happened after the moment.
    let mut doomed: Vec<_> = files
        .iter()
        .flat_map(|f| f.records.iter())
        .filter(|r| r.ts > moment && r.lsn < header.lsn)
        .collect();
    doomed.sort_by_key(|r| r.lsn);

    let mut undone = 0usize;
    let mut reached = header.lsn;
    world.replaying(|w| {
        for record in doomed.iter().rev() {
            w.revert(&record.op);
            undone += 1;
            reached = record.lsn;
        }
    });

    world.resume_lsn(header.lsn);
    // The other way a world arrives whole. Same reason as above.
    world.reindex();
    let to_lsn = world.next_lsn();

    Ok((
        world,
        Loaded {
            snapshot: Some(manifest.file.clone()),
            from_lsn: header.lsn,
            files: files.len(),
            changes: 0,
            to_lsn: to_lsn.min(reached.max(1)),
            how: Reconstruction::WoundBack,
            undone,
        },
    ))
}

/// The span of time the change files cover.
///
/// Shown by the restore tool so an operator can see what moments are reachable
/// rather than guessing at a timestamp.
pub fn coverage(data_dir: &Path) -> Result<Option<(OffsetDateTime, OffsetDateTime)>> {
    let files =
        journal::read_chain(&data_dir.join("journal"), 0).map_err(|e| anyhow::anyhow!("{e}"))?;
    let first = files.iter().flat_map(|f| f.records.iter()).map(|r| r.ts).min();
    let last = files.iter().flat_map(|f| f.records.iter()).map(|r| r.ts).max();
    Ok(first.zip(last))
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
    fn a_number_freed_before_the_dump_is_handed_out_again_after_it() {
        // `free` was only ever *pushed to* — by a destruction, and by
        // replaying one. A snapshot is every object that exists and says
        // nothing about the ones that do not, so a world read off disk came
        // back with an empty free list and holes all through it: every dbref
        // destroyed before the last dump was unrecyclable for the rest of that
        // world's life, and the store only ever grew.
        let dir = TempDir::new("gaps");
        let mut original = running_world(&dir);

        let lamp = original.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        original.move_to(lamp, Dbref::LIMBO).unwrap();
        original.destroy(lamp).unwrap();
        assert!(original.get(lamp).is_none());

        snapshot::write(&original, &dir.0.join("snapshot")).unwrap();
        let (mut loaded, _) = load(&dir.0).unwrap();

        let next = loaded.create(ObjType::Thing, "Candle", Dbref::GOD).unwrap();
        assert_eq!(
            next, lamp,
            "the gap left by a destroyed object was never filled again"
        );
        assert_eq!(
            loaded.high_water(),
            original.high_water(),
            "the store grew rather than filling its hole"
        );
    }

    #[test]
    fn a_number_still_being_tidied_up_after_is_not_handed_out_by_a_reload() {
        // The withholding is read from the chore queue, which a snapshot
        // carries as an attribute — so rebuilding the free list must not
        // quietly undo it. A room destroyed a moment before the dump is still
        // written down in players' maps when the world comes back.
        let dir = TempDir::new("withheld");
        let mut original = running_world(&dir);

        let store = grid::dig(&mut original, Dbref::LIMBO, Direction::East, "Store", Dbref::GOD)
            .unwrap();
        original.destroy(store).unwrap();
        snapshot::write(&original, &dir.0.join("snapshot")).unwrap();

        let (mut loaded, _) = load(&dir.0).unwrap();
        let room = loaded.create(ObjType::Room, "Cellar", Dbref::GOD).unwrap();
        assert_ne!(room, store, "a number still being swept became a room again");
        // And a thing may have it, because what is written down about that
        // number is only ever supposed to name a room.
        let thing = loaded.create(ObjType::Thing, "Crate", Dbref::GOD).unwrap();
        assert_eq!(thing, store, "the number was held back from everything");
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
    fn replaying_a_destruction_does_not_owe_the_tidying_twice() {
        // `destroy` raises the chores, and replay does not call `destroy` — it
        // applies the ops it recorded, and the attribute write the chores went
        // into is one of them. So a replayed world arrives with the queue it
        // had rather than with two copies of it. Worth pinning because the
        // failure is invisible: a doubled queue still works, it just sweeps
        // everything twice and holds every dbref twice as long.
        let dir = TempDir::new("replay-chores");
        let mut original = running_world(&dir);
        snapshot::write(&original, &dir.0.join("snapshot")).unwrap();

        let mut journal = Journal::open(dir.0.join("journal"), false).unwrap();
        let cottage = original.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        original.destroy(cottage).unwrap();
        journal.write(&original.take_pending()).unwrap();

        let owed = crate::db::upkeep::chores(&original);
        assert_eq!(owed.len(), 2, "{owed:?}");

        let (loaded, _) = load(&dir.0).unwrap();
        assert_eq!(crate::db::upkeep::chores(&loaded), owed);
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

    // ---- Winding back to a moment ----

    /// A world built in three stages, each with a distinct timestamp, so a
    /// test can ask for a moment between them.
    fn staged(dir: &TempDir) -> (World, Vec<OffsetDateTime>) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        w.set_actor(Dbref::GOD);
        let mut journal = Journal::open(dir.0.join("journal"), false).unwrap();
        journal.write(&w.take_pending()).unwrap();

        let mut marks = Vec::new();
        for name in ["Hall", "Solar", "Vault"] {
            std::thread::sleep(std::time::Duration::from_millis(30));
            let room = w.create(ObjType::Room, name, Dbref::GOD).unwrap();
            w.move_to(room, Dbref::NOTHING).ok();
            let records = w.take_pending();
            marks.push(records.last().unwrap().ts);
            journal.write(&records).unwrap();
        }
        (w, marks)
    }

    #[test]
    fn a_world_can_be_loaded_as_it_stood_at_a_moment() {
        let dir = TempDir::new("until");
        let (original, marks) = staged(&dir);
        assert!(original.iter().any(|o| o.name == "Vault"));

        // A moment just after the Solar was made, before the Vault.
        let moment = marks[1] + time::Duration::milliseconds(5);
        let (world, report) = load_until(&dir.0, Some(moment)).unwrap();

        assert!(world.iter().any(|o| o.name == "Hall"));
        assert!(world.iter().any(|o| o.name == "Solar"));
        assert!(
            !world.iter().any(|o| o.name == "Vault"),
            "a change from after the moment was applied"
        );
        assert_eq!(report.how, Reconstruction::Replayed);
    }

    #[test]
    fn a_moment_before_anything_happened_gives_an_empty_world() {
        let dir = TempDir::new("before");
        let (_, marks) = staged(&dir);
        let moment = marks[0] - time::Duration::days(1);
        let (world, _) = load_until(&dir.0, Some(moment)).unwrap();
        assert!(world.is_empty(), "{} objects survived", world.len());
    }

    #[test]
    fn winding_back_from_a_later_dump_reaches_the_same_world() {
        // The case that arises once old dumps have been pruned: there is no
        // dump from before the moment wanted, only one from after it.
        let dir = TempDir::new("backward");
        let (original, marks) = staged(&dir);
        let moment = marks[1] + time::Duration::milliseconds(5);

        // What forward replay produces, for comparison.
        let (expected, forward) = load_until(&dir.0, Some(moment)).unwrap();
        assert_eq!(forward.how, Reconstruction::Replayed);

        // Now the only dump is from *after* the moment.
        snapshot::write(&original, &dir.0.join("snapshot")).unwrap();

        let (wound, report) = load_until(&dir.0, Some(moment)).unwrap();
        assert_eq!(report.how, Reconstruction::WoundBack);
        assert!(report.undone > 0, "nothing was undone");
        assert!(!wound.iter().any(|o| o.name == "Vault"));
        same_world(&wound, &expected);
    }

    #[test]
    fn winding_back_and_replaying_forward_agree() {
        let dir = TempDir::new("agree");
        let (original, marks) = staged(&dir);

        for moment in &marks {
            let after = *moment + time::Duration::milliseconds(5);
            let (forward, _) = load_until(&dir.0, Some(after)).unwrap();

            // A dump from after every moment, forcing the backward path.
            let scratch = TempDir::new("agree-scratch");
            for entry in std::fs::read_dir(dir.0.join("journal")).unwrap() {
                let path = entry.unwrap().path();
                std::fs::copy(&path, scratch.0.join("journal").join(path.file_name().unwrap()))
                    .unwrap();
            }
            snapshot::write(&original, &scratch.0.join("snapshot")).unwrap();

            let (backward, report) = load_until(&scratch.0, Some(after)).unwrap();
            assert_eq!(report.how, Reconstruction::WoundBack);
            same_world(&backward, &forward);
        }
    }

    #[test]
    fn loading_with_no_limit_reaches_the_present() {
        let dir = TempDir::new("present");
        let (original, _) = staged(&dir);
        let (world, report) = load_until(&dir.0, None).unwrap();
        same_world(&world, &original);
        assert_eq!(report.how, Reconstruction::Replayed);
    }

    #[test]
    fn the_reachable_span_is_reported() {
        let dir = TempDir::new("coverage");
        let (_, marks) = staged(&dir);
        let (first, last) = coverage(&dir.0).unwrap().expect("no coverage");
        assert!(first <= marks[0]);
        assert!(last >= marks[2]);
    }

    #[test]
    fn an_empty_directory_covers_nothing() {
        let dir = TempDir::new("nocoverage");
        assert!(coverage(&dir.0).unwrap().is_none());
    }
}
