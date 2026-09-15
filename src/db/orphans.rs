//! Bytes nothing points at any more.
//!
//! A blob is named by the hash of its own contents and objects hold the name.
//! That is what keeps photographs out of the journal, out of every snapshot and
//! off the standby feed — and it is also why nothing here has ever deleted one.
//! The store was told to forget a picture in exactly one case: a moderator
//! rejecting it, where somebody has said out loud that the bytes should go.
//!
//! Everything else leaked. `@destroy` on a thing wearing a photograph took the
//! object and left the file; so did dropping a second picture on something,
//! which overwrites the attribute and abandons what it pointed at. A world that
//! had been used for a year was a directory of pictures of nothing.
//!
//! ## Why a sweep rather than a chore
//!
//! Every other tidying in [`super::upkeep`] is raised by the event that owes
//! it: a room is destroyed, so a chore is written down. That shape does not fit
//! here, for two reasons.
//!
//! The first is that the chore would have to carry the hashes, not the dbref.
//! By the time it ran the object would be gone and there would be nothing left
//! to read them off — so the queue, which is one line of three words per chore,
//! would have to grow somewhere to keep sixty-four-character names.
//!
//! The second is the better one: a chore only covers the paths somebody
//! remembered to raise it from, and this has already been leaked from three of
//! them. A sweep asks the question from the other end — *which files does
//! nothing name* — and is therefore right about paths that have not been
//! written yet.
//!
//! ## Why it is careful
//!
//! Deleting a file because nothing appears to name it is the one operation here
//! that cannot be undone, so two things guard it.
//!
//! **One list of the attributes that hold a hash**, in the registry beside the
//! specs they name ([`attr::HOLDS_BLOB`]). A list that forgot one would be a
//! sweep that deleted live pictures.
//!
//! **An age.** An upload writes its bytes and then writes the attributes that
//! point at them, and a sweep landing between the two would delete a picture
//! somebody was in the middle of sending. Nothing that arrived recently is
//! touched, which closes that without any locking: a blob old enough to be
//! considered is a blob whose upload finished long ago.
//!
//! What this does **not** protect is winding the world backwards past a sweep.
//! A rewind that restores an object whose picture has been swept finds the hash
//! still written down and the bytes gone. That is true of the moderator's
//! delete as well and has been since it was written; it is the price of ever
//! deleting anything in a content-addressed store, and the alternative is
//! keeping every byte ever uploaded for ever.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use super::attr;
use super::world::World;

/// How recently a blob may have arrived and still be left alone.
///
/// A day, which is far longer than an upload takes and short enough that a
/// leaked file is not kept for a week. The window only has to cover the gap
/// between writing bytes and writing the attribute that names them, which is
/// microseconds — the rest is margin for a server that was stopped in between.
pub const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Every blob name written down anywhere in the world.
///
/// One walk, gathering from the one list of attributes that hold a hash. A
/// `HashSet` because the question asked of it is "is this one of them" once per
/// file in the store.
pub fn referenced(world: &World) -> HashSet<String> {
    let mut held = HashSet::new();
    for object in world.iter() {
        for name in attr::HOLDS_BLOB {
            let value = object.attr_value(name).unwrap_or_default();
            if !value.is_empty() {
                held.insert(value.to_string());
            }
        }
    }
    held
}

/// What a sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    /// Files nothing named, and which were old enough to say so about.
    pub removed: usize,
    /// Bytes they came to.
    pub bytes: u64,
    /// Named by nothing, but too recent to be sure. Looked at again tomorrow.
    pub young: usize,
}

/// Delete the blobs nothing points at.
///
/// `now` is passed in rather than read, so a test can age a file by a day
/// without waiting one.
pub fn sweep(world: &World, now: SystemTime) -> anyhow::Result<Swept> {
    let Some(blobs) = world.blobs() else {
        return Ok(Swept::default());
    };
    let held = referenced(world);
    let mut swept = Swept::default();

    for hash in blobs.list()? {
        if held.contains(hash.as_str()) {
            continue;
        }
        let path = blobs.path_of(&hash);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        // Young enough that an upload might still be finishing. Left where it
        // is; a day from now it is either named by something or it is not.
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .map(|when| now.duration_since(when).unwrap_or_default() < GRACE)
            .unwrap_or(true);
        if fresh {
            swept.young += 1;
            continue;
        }
        if blobs.purge(&hash)? {
            swept.removed += 1;
            swept.bytes += size;
        }
    }
    Ok(swept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::blob::Blobs;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::{Dbref, ObjType};

    /// A world with a blob store under a directory of its own.
    fn scene(tag: &str) -> (World, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "gom-orphans-{}-{}-{tag}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        w.attach_blobs(Blobs::new(&dir));
        (w, dir)
    }

    /// Long enough ago that the grace period has passed.
    fn later() -> SystemTime {
        SystemTime::now() + GRACE + Duration::from_secs(60)
    }

    #[test]
    fn a_picture_nothing_wears_any_more_is_deleted() {
        // `@destroy` on a thing wearing a photograph took the object and left
        // the file. A world used for a year was a directory of pictures of
        // nothing.
        let (mut w, dir) = scene("destroyed");
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let hash = w.put_blob(b"a photograph".to_vec()).unwrap();
        w.set_attr_internal(lamp, "_PIC_FULL", hash.as_str()).unwrap();

        assert_eq!(sweep(&w, later()).unwrap().removed, 0, "a worn picture went");
        w.destroy(lamp).unwrap();

        let swept = sweep(&w, later()).unwrap();
        assert_eq!(swept.removed, 1, "the bytes outlived the object");
        assert!(swept.bytes > 0);
        assert!(!w.blobs().unwrap().has(&hash));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_two_things_share_survives_one_of_them_going() {
        // The same bytes are stored once, so a file is not one object's to
        // take away. This is the case content-addressing has to be careful
        // about, and asking from the other end gets it right for free.
        let (mut w, dir) = scene("shared");
        let hash = w.put_blob(b"a photograph".to_vec()).unwrap();
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        for id in [lamp, rock] {
            w.move_to(id, Dbref::LIMBO).unwrap();
            w.set_attr_internal(id, "_PIC_FULL", hash.as_str()).unwrap();
        }

        w.destroy(lamp).unwrap();
        assert_eq!(sweep(&w, later()).unwrap().removed, 0, "the rock lost its picture");
        w.destroy(rock).unwrap();
        assert_eq!(sweep(&w, later()).unwrap().removed, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_that_has_just_arrived_is_left_alone() {
        // An upload writes the bytes and then writes the attributes that point
        // at them. A sweep landing between the two would delete a picture
        // somebody was in the middle of sending, and the age is what closes
        // that without anything having to be locked.
        let (mut w, dir) = scene("young");
        let hash = w.put_blob(b"still arriving".to_vec()).unwrap();

        let swept = sweep(&w, SystemTime::now()).unwrap();
        assert_eq!(swept.removed, 0, "a picture mid-upload was deleted");
        assert_eq!(swept.young, 1);
        assert!(w.blobs().unwrap().has(&hash));

        // And tomorrow, when nothing has claimed it, it goes.
        assert_eq!(sweep(&w, later()).unwrap().removed, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sound_counts_as_much_as_a_picture() {
        // The list of attributes that hold a hash is the whole safety of this,
        // and it is the sort of list that gets a new entry and is forgotten.
        let (mut w, dir) = scene("sound");
        let song = w.create(ObjType::Thing, "Jukebox", Dbref::GOD).unwrap();
        w.move_to(song, Dbref::LIMBO).unwrap();
        let hash = w.put_blob(b"a song".to_vec()).unwrap();
        w.set_attr_internal(song, "_SND_FULL", hash.as_str()).unwrap();

        assert_eq!(sweep(&w, later()).unwrap().removed, 0, "a played sound went");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_attribute_that_looks_like_a_hash_is_on_the_list() {
        // The list cannot be checked by the compiler — nothing about a spec
        // says "this is a blob" — so it is checked by the shape of the name.
        // An attribute added as `_SOMETHING_FULL` and not listed would be an
        // attribute whose bytes this sweep deletes while they are in use.
        for spec in attr::ATTR_SPECS {
            if spec.name.ends_with("_FULL") || spec.name.ends_with("_THUMB") || spec.name.ends_with("_BLUR") {
                assert!(
                    attr::holds_blob(spec.name),
                    "{} names a blob and is not in HOLDS_BLOB, so a sweep would \
                     delete what it points at",
                    spec.name
                );
            }
        }
    }

    #[test]
    fn a_world_with_nowhere_to_keep_bytes_sweeps_nothing() {
        // Every test world that has never uploaded anything, and the standby
        // before it is given a store.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        assert_eq!(sweep(&w, later()).unwrap(), Swept::default());
    }
}
