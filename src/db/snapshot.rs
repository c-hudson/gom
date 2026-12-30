//! Full dumps of the world.
//!
//! A snapshot is where reloading starts; the change files carry it forward
//! from there. It is written once a day, and again on a clean shutdown.
//!
//! The file is JSON, one object per line under a header line, so it can be
//! read without holding the whole world in memory twice and so a person can
//! look at it with ordinary tools. Beside it sits a `.manifest` recording the
//! digest and the counts, which is what makes a truncated or altered dump
//! detectable rather than silently short.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::change::Lsn;
use super::journal::digest_of;
use super::object::Object;
use super::world::World;

// `read`, `latest` and their helpers are consumed by the loader in step 4.4
// and the restore tool in 4.5; `write` is already in use on the daily timer.
pub const EXTENSION: &str = "gomdb";
const FORMAT: &str = "gom-snapshot";
const VERSION: u32 = 1;

/// The first line of a dump.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Header {
    /// Names the format, so a file from somewhere else is refused rather than
    /// half-read.
    pub format: String,
    pub version: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub taken_at: OffsetDateTime,
    /// The sequence number the world had reached. Replay resumes from here.
    pub lsn: Lsn,
    pub objects: usize,
}

/// What sits beside a dump, describing it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub file: String,
    #[serde(with = "time::serde::rfc3339")]
    pub taken_at: OffsetDateTime,
    pub lsn: Lsn,
    pub objects: usize,
    pub sha256: String,
    pub bytes: u64,
}

/// Why a dump could not be read.
#[allow(dead_code)]
#[derive(Debug)]
pub enum SnapshotError {
    /// Not a GOM dump at all.
    WrongFormat(String),
    /// A newer version than this server understands.
    Version(u32),
    /// Fewer objects than the header promised: the file ends early.
    Truncated { expected: usize, found: usize },
    /// The digest does not match the manifest.
    Altered { expected: String, found: String },
    Malformed(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::WrongFormat(found) => {
                write!(f, "not a GOM snapshot (found format \"{found}\")")
            }
            SnapshotError::Version(v) => {
                write!(f, "snapshot version {v} is newer than this server understands")
            }
            SnapshotError::Truncated { expected, found } => write!(
                f,
                "snapshot ends early: the header promises {expected} objects, the file holds {found}"
            ),
            SnapshotError::Altered { expected, found } => write!(
                f,
                "snapshot does not match its manifest: expected {expected}, found {found}"
            ),
            SnapshotError::Malformed(why) => write!(f, "snapshot is malformed: {why}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// The name a dump is given.
///
/// Sortable, and it says what is inside without opening it.
pub fn file_name(taken_at: OffsetDateTime, lsn: Lsn) -> String {
    let date = taken_at
        .format(&Rfc3339)
        .unwrap_or_default()
        .replace(['-', ':'], "")
        .replace('.', "")
        .chars()
        .take(15)
        .collect::<String>();
    format!("snapshot-{date}-lsn{lsn}.{EXTENSION}")
}

fn manifest_path(dump: &Path) -> PathBuf {
    dump.with_extension(format!("{EXTENSION}.manifest"))
}

/// Every dump in a directory, oldest name first.
#[allow(dead_code)]
pub fn dumps_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
        .collect();
    found.sort();
    found
}

/// Delete all but the newest `keep` dumps, with their manifests. `keep` of 0
/// keeps every one. Returns how many went.
///
/// Safe for winding back: a moment older than every dump kept is reached from
/// the earliest one left, by undoing changes, since every change carries what
/// it replaced. What goes is speed, not reach.
pub fn prune(dir: &Path, keep: usize) -> usize {
    if keep == 0 {
        return 0;
    }
    let dumps = dumps_in(dir);
    let excess = dumps.len().saturating_sub(keep);
    let mut removed = 0;
    for dump in &dumps[..excess] {
        if std::fs::remove_file(dump).is_ok() {
            removed += 1;
            let _ = std::fs::remove_file(manifest_path(dump));
        }
    }
    removed
}

/// The most recent dump, by the sequence number in its manifest.
///
/// By LSN rather than by name, because the name carries a wall-clock date and
/// a clock that stepped backwards would otherwise choose the wrong file.
#[allow(dead_code)]
pub fn latest(dir: &Path) -> Option<(PathBuf, Manifest)> {
    dumps_in(dir)
        .into_iter()
        .filter_map(|path| read_manifest(&path).ok().map(|m| (path, m)))
        .max_by_key(|(_, manifest)| manifest.lsn)
}

/// The most recent dump taken at or before a moment.
///
/// Winding the world back to last Tuesday must not start from a dump taken on
/// Wednesday: everything in it would already be in the future.
#[allow(dead_code)]
pub fn latest_before(dir: &Path, moment: OffsetDateTime) -> Option<(PathBuf, Manifest)> {
    dumps_in(dir)
        .into_iter()
        .filter_map(|path| read_manifest(&path).ok().map(|m| (path, m)))
        .filter(|(_, manifest)| manifest.taken_at <= moment)
        .max_by_key(|(_, manifest)| manifest.lsn)
}

/// The earliest dump taken after a moment.
///
/// The way back when there is no dump from before the moment wanted: start
/// from the nearest one after it and unwind.
#[allow(dead_code)]
pub fn earliest_after(dir: &Path, moment: OffsetDateTime) -> Option<(PathBuf, Manifest)> {
    dumps_in(dir)
        .into_iter()
        .filter_map(|path| read_manifest(&path).ok().map(|m| (path, m)))
        .filter(|(_, manifest)| manifest.taken_at > moment)
        .min_by_key(|(_, manifest)| manifest.lsn)
}

#[allow(dead_code)]
pub fn read_manifest(dump: &Path) -> Result<Manifest> {
    let path = manifest_path(dump);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Write the whole world out.
pub fn write(world: &World, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;

    let taken_at = OffsetDateTime::now_utc();
    let lsn = world.next_lsn();
    let objects: Vec<&Object> = world.iter().collect();

    let header = Header {
        format: FORMAT.to_string(),
        version: VERSION,
        taken_at,
        lsn,
        objects: objects.len(),
    };

    let mut contents = serde_json::to_string(&header)?;
    contents.push('\n');
    // In dbref order, which `World::iter` already guarantees, so two dumps of
    // the same world are byte for byte identical.
    for object in objects {
        contents.push_str(&serde_json::to_string(object)?);
        contents.push('\n');
    }

    let path = dir.join(file_name(taken_at, lsn));
    write_atomically(&path, &contents)?;

    let manifest = Manifest {
        file: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        taken_at,
        lsn,
        objects: header.objects,
        sha256: digest_of(&contents),
        bytes: contents.len() as u64,
    };
    // The manifest is written second, so a dump without one is a dump that was
    // interrupted, and `latest` will pass over it.
    write_atomically(
        &manifest_path(&path),
        &format!("{}\n", serde_json::to_string_pretty(&manifest)?),
    )?;

    Ok(path)
}

fn write_atomically(path: &Path, contents: &str) -> Result<()> {
    let temporary = path.with_extension("part");
    let mut file = std::fs::File::create(&temporary)
        .with_context(|| format!("creating {}", temporary.display()))?;
    file.write_all(contents.as_bytes())
        .with_context(|| format!("writing {}", temporary.display()))?;
    drop(file);
    std::fs::rename(&temporary, path)
        .with_context(|| format!("renaming {} into place", temporary.display()))?;
    Ok(())
}

/// Read a dump back into a world.
///
/// The world comes back with recording off during the rebuild, so reloading
/// does not write the same history down a second time, and with its sequence
/// numbering resumed where the dump left off.
#[allow(dead_code)]
pub fn read(path: &Path) -> Result<(World, Header)> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let manifest = read_manifest(path).ok();

    // Checked before parsing: a file that has been altered should be reported
    // as altered, not as whatever nonsense it happens to parse into.
    if let Some(manifest) = &manifest {
        let found = digest_of(&text);
        if found != manifest.sha256 {
            return Err(SnapshotError::Altered {
                expected: manifest.sha256.clone(),
                found,
            }
            .into());
        }
    }

    let mut lines = text.lines();
    let header: Header = serde_json::from_str(lines.next().unwrap_or_default())
        .map_err(|e| SnapshotError::Malformed(format!("unreadable header: {e}")))?;
    if header.format != FORMAT {
        return Err(SnapshotError::WrongFormat(header.format).into());
    }
    if header.version > VERSION {
        return Err(SnapshotError::Version(header.version).into());
    }

    let mut world = World::new();
    let mut found = 0usize;
    world.replaying(|w| -> Result<()> {
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let object: Object = serde_json::from_str(line)
                .map_err(|e| SnapshotError::Malformed(format!("unreadable object: {e}")))?;
            w.restore(object);
            found += 1;
        }
        Ok(())
    })?;

    if found != header.objects {
        return Err(SnapshotError::Truncated {
            expected: header.objects,
            found,
        }
        .into());
    }

    world.resume_lsn(header.lsn);
    Ok((world, header))
}

#[cfg(test)]
mod tests {
    #[test]
    fn pruning_keeps_the_newest_and_their_manifests() {
        let dir = std::env::temp_dir().join(format!("gom-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for day in 1..=5 {
            let dump = dir.join(format!("snapshot-2026010{day}T000000-lsn{day}.{}", super::EXTENSION));
            std::fs::write(&dump, b"x").unwrap();
            std::fs::write(super::manifest_path(&dump), b"{}").unwrap();
        }
        assert_eq!(super::prune(&dir, 0), 0, "0 keeps them all");
        assert_eq!(super::prune(&dir, 2), 3);
        let left = super::dumps_in(&dir);
        assert_eq!(left.len(), 2);
        assert!(left[0].to_string_lossy().contains("20260104"), "{left:?}");
        let files = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(files, 4, "a manifest was left behind or taken with the wrong dump");
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};
    use crate::db::object::{Dbref, ObjType};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "gom-snapshot-{tag}-{}-{}",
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

    /// A world with something in it worth reproducing.
    fn furnished() -> World {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        w.set_actor(Dbref::GOD);
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.move_to(alice, hall).unwrap();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        w.move_to(lamp, alice).unwrap();
        w.set_attr(lamp, "DESC", "It is dented.", Dbref::GOD).unwrap();
        w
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
    fn a_dump_reloads_to_an_identical_world() {
        let dir = TempDir::new("roundtrip");
        let original = furnished();
        let path = write(&original, &dir.0).unwrap();

        let (reloaded, header) = read(&path).unwrap();
        same_world(&reloaded, &original);
        assert_eq!(header.objects, original.len());
        assert_eq!(header.lsn, original.next_lsn());
    }

    #[test]
    fn a_reloaded_world_carries_on_numbering_where_it_left_off() {
        // Restarting at 1 would give two different changes the same sequence
        // number, and a standby would have no way to tell them apart.
        let dir = TempDir::new("lsn");
        let original = furnished();
        let next = original.next_lsn();
        let path = write(&original, &dir.0).unwrap();

        let (reloaded, _) = read(&path).unwrap();
        assert_eq!(reloaded.next_lsn(), next);
    }

    #[test]
    fn reloading_does_not_record_its_own_history() {
        let dir = TempDir::new("quiet");
        let path = write(&furnished(), &dir.0).unwrap();
        let (reloaded, _) = read(&path).unwrap();
        assert!(reloaded.pending().is_empty());
        assert!(reloaded.is_recording(), "recording should resume afterwards");
    }

    #[test]
    fn a_reloaded_world_still_works() {
        let dir = TempDir::new("usable");
        let path = write(&furnished(), &dir.0).unwrap();
        let (mut reloaded, _) = read(&path).unwrap();

        // Player names, the grid and containment all survived.
        let alice = reloaded.player_by_name("Alice").expect("Alice is missing");
        assert_eq!(reloaded.get(alice).unwrap().contents.len(), 1);
        assert!(grid::exit_in_direction(&reloaded, Dbref::LIMBO, Direction::North).is_some());

        // And it can still be built in, without colliding with what is there.
        let new_room = grid::dig(&mut reloaded, Dbref::LIMBO, Direction::East, "Solar", Dbref::GOD)
            .unwrap();
        assert!(reloaded.exists(new_room));
    }

    #[test]
    fn what_the_world_owes_itself_survives_a_dump_and_a_reload() {
        // The upkeep queue is the one piece of state here that belongs to the
        // world rather than to any object in it, and a dump is a header line
        // and one object per line with nowhere to put such a thing. It rides
        // along because it is kept as an attribute on the master room — and
        // this is the test that says so, because the day somebody moves it
        // somewhere tidier is the day a server that restarts mid-sweep forgets
        // what it was doing and holds those dbrefs for ever.
        let mut w = furnished();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        w.destroy(cottage).unwrap();
        let owed = crate::db::upkeep::chores(&w);
        assert!(!owed.is_empty(), "nothing was owed to begin with");

        let dir = TempDir::new("chores");
        let path = write(&w, &dir.0).unwrap();
        let (reloaded, _) = read(&path).unwrap();

        assert_eq!(crate::db::upkeep::chores(&reloaded), owed);
    }

    #[test]
    fn two_dumps_of_one_world_are_byte_for_byte_identical() {
        let dir = TempDir::new("stable");
        let world = furnished();
        let first = std::fs::read_to_string(write(&world, &dir.0).unwrap()).unwrap();
        // Sleep past the resolution of the filename's timestamp.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let second = std::fs::read_to_string(write(&world, &dir.0).unwrap()).unwrap();

        // Only the header's timestamp may differ.
        let body = |text: &str| text.lines().skip(1).collect::<Vec<_>>().join("\n");
        assert_eq!(body(&first), body(&second));
    }

    #[test]
    fn the_manifest_records_what_was_written() {
        let dir = TempDir::new("manifest");
        let world = furnished();
        let path = write(&world, &dir.0).unwrap();

        let manifest = read_manifest(&path).unwrap();
        assert_eq!(manifest.objects, world.len());
        assert_eq!(manifest.lsn, world.next_lsn());
        assert_eq!(manifest.sha256.len(), 64);
        assert_eq!(
            manifest.sha256,
            digest_of(&std::fs::read_to_string(&path).unwrap())
        );
        assert_eq!(manifest.file, path.file_name().unwrap().to_string_lossy());
    }

    #[test]
    fn an_altered_dump_is_refused() {
        let dir = TempDir::new("altered");
        let path = write(&furnished(), &dir.0).unwrap();

        let mut text = std::fs::read_to_string(&path).unwrap();
        text = text.replace("Brass Lamp", "Golden Lamp");
        std::fs::write(&path, text).unwrap();

        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("does not match its manifest"), "{err}");
    }

    #[test]
    fn a_truncated_dump_is_refused() {
        let dir = TempDir::new("truncated");
        let path = write(&furnished(), &dir.0).unwrap();

        // Lose the last object, and the manifest with it, so the count check
        // is what has to catch this rather than the digest.
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        std::fs::write(&path, lines[..lines.len() - 1].join("\n") + "\n").unwrap();
        std::fs::remove_file(path.with_extension("gomdb.manifest")).unwrap();

        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("ends early"), "{err}");
    }

    #[test]
    fn a_file_from_somewhere_else_is_refused() {
        let dir = TempDir::new("foreign");
        let path = dir.0.join("snapshot-x-lsn1.gomdb");
        std::fs::write(&path, "{\"format\":\"something-else\",\"version\":1,\"taken_at\":\"2026-01-01T00:00:00Z\",\"lsn\":1,\"objects\":0}\n").unwrap();
        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("not a GOM snapshot"), "{err}");
    }

    #[test]
    fn a_newer_format_is_refused_rather_than_half_read() {
        let dir = TempDir::new("newer");
        let path = dir.0.join("snapshot-x-lsn1.gomdb");
        std::fs::write(&path, "{\"format\":\"gom-snapshot\",\"version\":99,\"taken_at\":\"2026-01-01T00:00:00Z\",\"lsn\":1,\"objects\":0}\n").unwrap();
        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("newer than this server"), "{err}");
    }

    #[test]
    fn the_newest_dump_is_chosen_by_sequence_number() {
        let dir = TempDir::new("latest");
        let mut world = furnished();
        write(&world, &dir.0).unwrap();

        world.create(ObjType::Thing, "Later", Dbref::GOD).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let newer = write(&world, &dir.0).unwrap();

        let (found, manifest) = latest(&dir.0).expect("no dump found");
        assert_eq!(found, newer);
        assert_eq!(manifest.lsn, world.next_lsn());
        assert_eq!(dumps_in(&dir.0).len(), 2);
    }

    #[test]
    fn an_interrupted_dump_is_passed_over() {
        // The manifest is written second, so a dump without one never finished.
        let dir = TempDir::new("interrupted");
        let good = write(&furnished(), &dir.0).unwrap();
        std::fs::write(dir.0.join("snapshot-zzz-lsn999.gomdb"), "half a file").unwrap();

        let (found, _) = latest(&dir.0).expect("no dump found");
        assert_eq!(found, good, "an unfinished dump was chosen");
    }

    #[test]
    fn an_empty_directory_has_no_latest() {
        let dir = TempDir::new("empty");
        assert!(latest(&dir.0).is_none());
        assert!(dumps_in(&dir.0).is_empty());
    }

    #[test]
    fn a_dump_name_says_what_is_in_it() {
        let name = file_name(OffsetDateTime::UNIX_EPOCH, 42);
        assert!(name.starts_with("snapshot-1970"), "{name}");
        assert!(name.ends_with("-lsn42.gomdb"), "{name}");
    }
}
