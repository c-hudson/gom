//! The in-memory world and the only path through which it changes.
//!
//! Every mutation funnels through the methods on [`World`]. That is deliberate:
//! phase 4 hangs the change journal off these methods, so a mutation that
//! bypassed them would be a mutation that never reached disk and never reached
//! a standby. There is no public `get_mut` for exactly that reason.
//!
//! Invariants maintained here, and asserted by the tests:
//!
//! - `contents` and `exits` always agree with every object's `location`.
//! - Exits live in their room's `exits` list; everything else in `contents`.
//! - Nothing can be moved inside itself, at any depth.
//! - An object's type never changes.
//! - Destroying a container never destroys or strands what was inside it.

use std::collections::HashMap;
use std::fmt;

use time::OffsetDateTime;

use super::attr::{self, AttrError};
use super::blob::{BlobHash, Blobs};
use super::change::{ChangeRecord, Lsn, Op};
use super::object::{Attr, AttrFlags, Dbref, FlagSet, ObjType, Object, canon_attr_name};
use super::upkeep;

/// Why a change to the world was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldError {
    NoSuchObject(Dbref),
    /// Exits cannot hold things.
    NotAContainer(Dbref),
    /// Would place an object inside itself, directly or at depth.
    ContainmentLoop { object: Dbref, target: Dbref },
    /// The bootstrap objects underpin the world and cannot be removed.
    Indestructible(Dbref),
    /// Player names are unique so that `connect` is unambiguous.
    NameTaken(String),
    /// Only exits lead anywhere.
    NotAnExit(Dbref),
    Attr(AttrError),
    /// Picture bytes could not be kept: no store is attached, or the disk
    /// refused. Carries the reason, because "it did not work" is no use to
    /// whoever is holding the picture.
    #[allow(dead_code)]
    Pictures(String),
}

impl fmt::Display for WorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorldError::NoSuchObject(d) => write!(f, "There is no object {d}."),
            WorldError::NotAContainer(d) => write!(f, "{d} cannot contain anything."),
            WorldError::ContainmentLoop { object, target } => {
                write!(f, "{object} cannot be put inside {target}.")
            }
            WorldError::Indestructible(d) => write!(f, "{d} cannot be destroyed."),
            WorldError::NameTaken(n) => write!(f, "The name \"{n}\" is already taken."),
            WorldError::NotAnExit(d) => write!(f, "{d} is not an exit."),
            WorldError::Attr(e) => write!(f, "{e}"),
            WorldError::Pictures(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for WorldError {}

impl From<AttrError> for WorldError {
    fn from(e: AttrError) -> Self {
        WorldError::Attr(e)
    }
}

type Result<T> = std::result::Result<T, WorldError>;

/// The object store.
#[derive(Debug)]
pub struct World {
    /// Indexed by dbref. A `None` slot is a destroyed object awaiting reuse.
    objects: Vec<Option<Object>>,
    /// Slots freed by destruction, reused before the vector grows.
    free: Vec<usize>,
    /// Lowercased player name to dbref, so `connect` is a lookup rather than a scan.
    players: HashMap<String, Dbref>,
    /// Owner to the things they own, so "everything of mine" is a lookup
    /// rather than a walk of the whole store.
    ///
    /// **Derived, and never written down.** Rebuilt from the objects
    /// themselves every time a world is loaded, which is the whole reason it
    /// is shaped this way rather than as a chain threaded through the objects.
    /// A chain lives *in* the database: it is snapshotted, so it can come back
    /// wrong, so it needs a pass to find and repair it. This cannot come back
    /// wrong, because it does not come back at all. Within a run it is kept by
    /// the same four methods that keep `players`, and `World` has no public
    /// `get_mut` precisely so that nothing can change an owner behind them.
    ///
    /// Sorted vectors rather than sets: an owner's dbrefs then sit contiguous,
    /// which is the difference between one cache line per eight of them and a
    /// random jump into a million-element store per one. Insertion is a binary
    /// search and a memmove of four-byte integers, which for any owner a
    /// person could accumulate is not measurable.
    owned: HashMap<Dbref, Vec<Dbref>>,

    /// Changes made since the last flush, oldest first.
    pending: Vec<ChangeRecord>,
    /// The next sequence number to hand out.
    next_lsn: Lsn,
    /// Who is held responsible for changes made right now.
    actor: Dbref,
    /// Whether changes are being recorded.
    ///
    /// Turned off while replaying the journal or loading a snapshot: those are
    /// how the world is rebuilt *from* the log, and recording them would write
    /// the same history down a second time.
    recording: bool,

    /// Where picture bytes are kept.
    ///
    /// Not part of the saved world — it is a directory on disk, and which
    /// directory depends on how the server was started. A world built purely in
    /// memory, as most tests are, has none; blob changes are still recorded
    /// there, so the log is right, but there is nowhere to put the bytes.
    blobs: Option<Blobs>,
}

/// Written out rather than derived, because `Dbref` deliberately has no
/// `Default` — `#0` is the master room, and a defaulted actor would blame it
/// for everything that happens before anyone connects.
impl Default for World {
    fn default() -> Self {
        World {
            objects: Vec::new(),
            free: Vec::new(),
            players: HashMap::new(),
            owned: HashMap::new(),
            pending: Vec::new(),
            // Sequence numbers start at 1, leaving 0 to mean "before anything".
            next_lsn: 1,
            actor: Dbref::NOTHING,
            recording: true,
            blobs: None,
        }
    }
}

impl World {
    pub fn new() -> Self {
        World::default()
    }

    // ---- Picture bytes -----------------------------------------------------

    /// Point this world at a store for picture bytes.
    ///
    /// Done once at startup, and again by the standby and the restore tool, so
    /// that replaying a change log materialises the pictures as well as the
    /// objects that refer to them. A standby holding a world full of hashes it
    /// could not resolve would look ready and serve nothing.
    pub fn attach_blobs(&mut self, blobs: Blobs) {
        self.blobs = Some(blobs);
    }

    // Read by the upload endpoint and the picture route in phase 10.
    #[allow(dead_code)]
    pub fn blobs(&self) -> Option<&Blobs> {
        self.blobs.as_ref()
    }

    /// Store picture bytes and record their arrival.
    ///
    /// The bytes go into the log once, here. Everything afterwards refers to
    /// them by hash.
    #[allow(dead_code)]
    pub fn put_blob(&mut self, bytes: Vec<u8>) -> Result<BlobHash> {
        let Some(store) = self.blobs.as_ref() else {
            return Err(WorldError::Pictures(
                "This world has nowhere to keep pictures.".into(),
            ));
        };
        let hash = store
            .put(&bytes)
            .map_err(|e| WorldError::Pictures(e.to_string()))?;
        self.record(Op::PutBlob {
            hash: hash.clone(),
            bytes,
        });
        Ok(hash)
    }

    /// Destroy picture bytes, and record that too.
    ///
    /// Unlike everything else in this file, this cannot be undone by winding
    /// the world backwards — which is the point. A moderator removing a
    /// picture has to mean it.
    /// Every picture this world refers to.
    ///
    /// Found by looking at attribute values rather than at a list of known
    /// picture attributes: anything shaped like a hash is treated as one. That
    /// is deliberately loose. Copying a blob nothing wanted costs a file that
    /// is skipped for not existing; *missing* one leaves a reconstructed world
    /// pointing at a picture that is not there, which is the failure worth
    /// avoiding. It also means this keeps working when more picture attributes
    /// are added, without anyone having to remember to come back here.
    #[allow(dead_code)]
    pub fn referenced_blobs(&self) -> Vec<BlobHash> {
        let mut found: Vec<BlobHash> = self
            .iter()
            .flat_map(|object| object.attrs.values())
            .filter_map(|attr| BlobHash::parse(attr.value.trim()))
            .collect();
        found.sort();
        found.dedup();
        found
    }

    #[allow(dead_code)]
    pub fn purge_blob(&mut self, hash: &BlobHash) -> Result<bool> {
        let Some(store) = self.blobs.as_ref() else {
            return Err(WorldError::Pictures(
                "This world has nowhere to keep pictures.".into(),
            ));
        };
        let removed = store
            .purge(hash)
            .map_err(|e| WorldError::Pictures(e.to_string()))?;
        self.record(Op::PurgeBlob { hash: hash.clone() });
        Ok(removed)
    }

    // ---- The change log ----------------------------------------------------
    //
    // Consumed by the journal writer in 4.2, the loader in 4.4 and the restore
    // tool in 4.5. The session layer starts using `set_actor` in 4.2.

    /// Who to blame for what happens next.
    ///
    /// Set by the session layer before running a command, so the journal says
    /// who did each thing rather than only what was done.
    ///
    /// **Sticky**, and deliberately so: one command makes many changes and
    /// they all belong to the same person. The cost is that a path which
    /// writes without saying who it is for is not recorded as anonymous — it
    /// is recorded against whoever went last, which is a lie rather than a
    /// gap. Every entry point that writes on somebody's behalf must call this;
    /// one that writes on nobody's behalf must call it with
    /// [`Dbref::NOTHING`].
    #[allow(dead_code)]
    pub fn set_actor(&mut self, actor: Dbref) {
        self.actor = actor;
    }

    #[allow(dead_code)]
    pub fn actor(&self) -> Dbref {
        self.actor
    }

    /// Changes waiting to be written, oldest first.
    #[allow(dead_code)]
    pub fn pending(&self) -> &[ChangeRecord] {
        &self.pending
    }

    /// Take the pending changes, leaving the log empty.
    #[allow(dead_code)]
    pub fn take_pending(&mut self) -> Vec<ChangeRecord> {
        std::mem::take(&mut self.pending)
    }

    /// The sequence number the next change will be given.
    #[allow(dead_code)]
    pub fn next_lsn(&self) -> Lsn {
        self.next_lsn
    }

    /// Resume numbering from a known point, after loading a snapshot.
    #[allow(dead_code)]
    pub fn resume_lsn(&mut self, next: Lsn) {
        self.next_lsn = next.max(self.next_lsn);
    }

    /// Run something without writing it to the change log.
    ///
    /// Used when rebuilding the world *from* the log, where recording would
    /// write the same history down twice.
    #[allow(dead_code)]
    pub fn replaying<T>(&mut self, body: impl FnOnce(&mut World) -> T) -> T {
        let was = self.recording;
        self.recording = false;
        let result = body(self);
        self.recording = was;
        result
    }

    #[allow(dead_code)]
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Apply a recorded change to the world, without recording it again.
    ///
    /// This is the one path used by forward replay *and* backward rewind — a
    /// rewind applies each change's [`Op::inverse`] — so the two can never
    /// disagree about what a change meant.
    #[allow(dead_code)]
    pub fn apply(&mut self, op: &Op) {
        self.replaying(|w| match op {
            Op::Create { object, .. } => w.restore((**object).clone()),
            Op::Destroy { id, .. } => {
                // Straight removal: the sub-changes that emptied the object
                // were recorded separately and are replayed in their own right.
                w.detach(*id);
                if let Some(index) = id.index()
                    && let Some(slot) = w.objects.get_mut(index)
                    && let Some(gone) = slot.take()
                {
                    w.free.push(index);
                    if gone.otype == ObjType::Player {
                        w.players.remove(&gone.name.to_lowercase());
                    }
                    w.disown(gone.owner, gone.id);
                }
            }
            Op::Move { id, after, .. } => {
                let _ = w.move_to(*id, *after);
            }
            Op::SetAttr { id, name, after, .. } => {
                if !w.exists(*id) {
                    return;
                }
                match after {
                    Some(attr) => {
                        w.object_mut(*id).attrs.insert(canon_attr_name(name), attr.clone());
                    }
                    None => {
                        w.object_mut(*id).attrs.remove(&canon_attr_name(name));
                    }
                }
            }
            Op::SetName { id, after, .. } => {
                let _ = w.set_name(*id, after.clone());
            }
            Op::SetAliases { id, after, .. } => {
                let _ = w.set_aliases(*id, after.clone());
            }
            Op::SetOwner { id, after, .. } => {
                let _ = w.set_owner(*id, *after);
            }
            Op::SetHome { id, after, .. } => {
                let _ = w.set_home(*id, *after);
            }
            Op::SetDestination { id, after, .. } => {
                let _ = w.set_destination(*id, *after);
            }
            Op::SetFlags { id, after, .. } => {
                let _ = w.set_flags(*id, *after);
            }
            Op::PutBlob { hash, bytes } => {
                // Replaying into a world with no store would silently drop the
                // picture and leave every object that refers to it pointing at
                // nothing, so it is said out loud rather than ignored.
                match w.blobs.as_ref() {
                    Some(store) => {
                        if let Err(e) = store.put_as(hash, bytes) {
                            tracing::error!(%hash, error = %e, "could not store a picture from the change log");
                        }
                    }
                    None => tracing::warn!(
                        %hash,
                        "a change log holds a picture but this world has nowhere to keep it"
                    ),
                }
            }
            Op::PurgeBlob { hash } => {
                if let Some(store) = w.blobs.as_ref()
                    && let Err(e) = store.purge(hash)
                {
                    tracing::error!(%hash, error = %e, "could not destroy a picture the change log says to");
                }
            }
        });
    }

    /// Undo a recorded change, if it is the sort of change that can be undone.
    ///
    /// Picture bytes are not: see [`Op::inverse`].
    #[allow(dead_code)]
    pub fn revert(&mut self, op: &Op) {
        if let Some(undo) = op.inverse() {
            self.apply(&undo);
        }
    }

    /// Add a change to the log.
    fn record(&mut self, op: Op) {
        // A change that changed nothing is not history worth keeping, and
        // filtering here saves every caller from checking.
        if !self.recording || op.is_noop() {
            return;
        }
        self.pending.push(ChangeRecord {
            lsn: self.next_lsn,
            ts: OffsetDateTime::now_utc(),
            actor: self.actor,
            op,
        });
        self.next_lsn += 1;
    }

    // ---- Reading -----------------------------------------------------------

    pub fn get(&self, id: Dbref) -> Option<&Object> {
        self.objects.get(id.index()?)?.as_ref()
    }

    /// Like [`World::get`], but reports a missing object as an error rather than
    /// `None`, which is what nearly every caller wants.
    pub fn expect(&self, id: Dbref) -> Result<&Object> {
        self.get(id).ok_or(WorldError::NoSuchObject(id))
    }

    pub fn exists(&self, id: Dbref) -> bool {
        self.get(id).is_some()
    }

    pub fn is_type(&self, id: Dbref, otype: ObjType) -> bool {
        self.get(id).is_some_and(|o| o.otype == otype)
    }

    /// Total live objects. Destroyed slots do not count.
    pub fn len(&self) -> usize {
        self.objects.iter().filter(|o| o.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every live object, in dbref order.
    pub fn iter(&self) -> impl Iterator<Item = &Object> {
        self.objects.iter().filter_map(Option::as_ref)
    }

    /// Highest dbref ever allocated, live or not. Snapshots use this to size
    /// the store on reload. Consumed by step 4.3.
    #[allow(dead_code)]
    pub fn high_water(&self) -> usize {
        self.objects.len()
    }

    pub fn player_by_name(&self, name: &str) -> Option<Dbref> {
        self.players.get(&name.trim().to_lowercase()).copied()
    }

    /// Every character, in no particular order.
    ///
    /// The index is keyed by name because that is what `connect` asks it, and
    /// this is the other question anybody has of it: who are all of them. Both
    /// are answered without touching an object that is not a player.
    pub fn player_dbrefs(&self) -> Vec<Dbref> {
        self.players.values().copied().collect()
    }

    /// Everything `owner` owns, in dbref order.
    ///
    /// The order is not decoration: it is what makes two answers to the same
    /// question the same answer, and what lets a search that had to stop
    /// half-way say where it got to.
    pub fn owned_by(&self, owner: Dbref) -> &[Dbref] {
        self.owned.get(&owner).map_or(&[], Vec::as_slice)
    }

    /// Note that `owner` owns `id`. Idempotent: the same pair twice is once.
    fn own(&mut self, owner: Dbref, id: Dbref) {
        if owner == Dbref::NOTHING {
            return;
        }
        let list = self.owned.entry(owner).or_default();
        if let Err(at) = list.binary_search(&id) {
            list.insert(at, id);
        }
    }

    /// Note that `owner` no longer owns `id`.
    fn disown(&mut self, owner: Dbref, id: Dbref) {
        let Some(list) = self.owned.get_mut(&owner) else {
            return;
        };
        if let Ok(at) = list.binary_search(&id) {
            list.remove(at);
        }
        // An owner who owns nothing is not an entry. Otherwise the map grows
        // by one for every character ever created and never shrinks.
        if list.is_empty() {
            self.owned.remove(&owner);
        }
    }

    /// Rebuild everything derived from the objects themselves.
    ///
    /// Called wherever a world arrives whole rather than a change at a time: a
    /// snapshot read off disk, or a standby's copy. Everything else keeps
    /// these as it goes.
    ///
    /// One call rather than two, so that a derived thing added later is
    /// rebuilt everywhere a world can arrive without anybody having to
    /// remember a second call site.
    pub fn reindex(&mut self) {
        self.reindex_owners();
        self.reindex_free();
    }

    /// Find the gaps again.
    ///
    /// `free` is a stack of slots nothing occupies, and it was only ever
    /// *pushed to* — by a destruction, and by replaying one. A snapshot is
    /// every object that exists and says nothing about the ones that do not,
    /// so a world read off disk came back with an empty `free` and holes all
    /// through it: every dbref destroyed before the last dump was unrecyclable
    /// for the rest of that world's life, and the store only ever grew.
    ///
    /// Built downwards so that [`Self::allocate`], which pops, hands out the
    /// lowest free number first. Nothing depends on that — the order was
    /// whatever destruction happened to leave before this — but a world that
    /// fills its gaps from the bottom is a world whose dbrefs stay small,
    /// which is one less surprise for anybody reading them.
    pub fn reindex_free(&mut self) {
        self.free.clear();
        for slot in (0..self.objects.len()).rev() {
            if self.objects[slot].is_none() {
                self.free.push(slot);
            }
        }
    }

    /// Build the owner index from the objects, throwing away whatever was
    /// there.
    pub fn reindex_owners(&mut self) {
        self.owned.clear();
        let pairs: Vec<(Dbref, Dbref)> = self
            .objects
            .iter()
            .filter_map(Option::as_ref)
            .map(|o| (o.owner, o.id))
            .collect();
        for (owner, id) in pairs {
            if owner == Dbref::NOTHING {
                continue;
            }
            // Straight to the end: the objects are walked in dbref order, so
            // every list is built sorted without a search or a shuffle.
            self.owned.entry(owner).or_default().push(id);
        }
    }

    /// Does `container` hold `item`, at any depth? Used to refuse containment
    /// loops before they are created.
    pub fn contains_transitively(&self, container: Dbref, item: Dbref) -> bool {
        let mut cursor = item;
        // The world is finite, but a corrupt store could still cycle; bound the
        // walk by the object count so this can never hang.
        for _ in 0..=self.objects.len() {
            let Some(obj) = self.get(cursor) else {
                return false;
            };
            if obj.location == container {
                return true;
            }
            if !obj.location.is_valid() {
                return false;
            }
            cursor = obj.location;
        }
        false
    }

    /// Where an object goes when its location disappears: its home if that is a
    /// room that still exists, otherwise Limbo.
    pub fn home_or_limbo(&self, id: Dbref) -> Dbref {
        let home = self.get(id).map_or(Dbref::NOTHING, |o| o.home);
        if self.is_type(home, ObjType::Room) {
            home
        } else if self.is_type(Dbref::LIMBO, ObjType::Room) {
            Dbref::LIMBO
        } else {
            // Only reachable before the bootstrap has run.
            Dbref::NOTHING
        }
    }

    // ---- Creating and destroying -------------------------------------------

    /// Create an object, applying the attribute registry's defaults for its
    /// type. It starts nowhere; move it somewhere afterwards.
    pub fn create(
        &mut self,
        otype: ObjType,
        name: impl Into<String>,
        owner: Dbref,
    ) -> Result<Dbref> {
        let name = name.into();
        if otype == ObjType::Player {
            self.check_player_name_free(&name)?;
        }

        let id = self.allocate(otype);
        let mut obj = Object::new(id, otype, name.clone(), owner);
        obj.attrs = attr::defaults_for(otype, owner);

        if otype == ObjType::Player {
            self.players.insert(name.to_lowercase(), id);
        }
        self.own(owner, id);

        let slot = id.index().expect("allocated dbrefs are non-negative");
        self.objects[slot] = Some(obj.clone());
        self.record(Op::Create {
            id,
            object: Box::new(obj),
        });
        Ok(id)
    }

    /// Create an object owned by itself. Used for God, who predates any owner.
    pub fn create_self_owned(&mut self, otype: ObjType, name: impl Into<String>) -> Result<Dbref> {
        let id = self.create(otype, name, Dbref::NOTHING)?;
        self.set_owner(id, id)?;
        Ok(id)
    }

    /// Destroy an object.
    ///
    /// Contents are never destroyed with it. They move to the destroyed
    /// object's location when that is somewhere they can be, and otherwise home
    /// — falling back to Limbo. Destroying a room therefore sends everyone in
    /// it home, and destroying a box spills it into the room.
    ///
    /// Exits leading *into* a destroyed room go with it; a one-way door to
    /// nowhere is worse than no door.
    pub fn destroy(&mut self, id: Dbref) -> Result<()> {
        let obj = self.expect(id)?;

        if matches!(id, Dbref::MASTER | Dbref::GOD | Dbref::LIMBO) {
            return Err(WorldError::Indestructible(id));
        }
        // Trash, for the reason it exists. It owns what destroyed players
        // owned, and an owner that could itself be destroyed would leave
        // exactly the dangling owners it was made to prevent — one level up
        // and all at once, since everything ever thrown away points at it.
        //
        // By its marker rather than its number: a world's Trash is whatever
        // dbref happened to be free, and by its name would mean renaming it
        // made it destructible.
        if upkeep::trash(self) == Some(id) {
            return Err(WorldError::Indestructible(id));
        }

        let otype = obj.otype;
        let location = obj.location;
        let contents = obj.contents.clone();
        let own_exits = obj.exits.clone();
        let name = obj.name.clone();

        // Anything that called this home has to be sent somewhere else, and
        // this used to be settled here by walking the entire store looking for
        // `home == id`. That is unbounded work holding the one world lock — at
        // a million objects it is a fraction of a second in which nobody can
        // type — so it is written down as a chore and swept later instead.
        //
        // What could not wait is the reason the scan came first: someone whose
        // home is the room being destroyed would otherwise be evacuated *to*
        // it, since it still exists at this moment. That is bounded by what is
        // standing in the room rather than by the size of the world, and it is
        // handled one evacuee at a time by `refuge_from` below.
        //
        // Evacuate before the walls come down, so nothing is ever momentarily
        // homeless.
        let refuge_is_usable = self
            .get(location)
            .is_some_and(|l| l.otype.is_container() && l.id != id);
        for item in contents {
            let dest = if refuge_is_usable {
                location
            } else {
                self.refuge_from(item, id)
            };
            // Belt and braces: whatever is being destroyed is never a refuge.
            let dest = if dest == id { Dbref::NOTHING } else { dest };
            if dest.is_valid() {
                self.move_to(item, dest)?;
            } else {
                self.detach(item);
            }
        }

        for exit in own_exits {
            self.remove_object(exit);
        }
        if otype == ObjType::Room {
            for inbound in self.exits_into(id) {
                self.remove_object(inbound);
            }
        }

        self.detach(id);
        if otype == ObjType::Player {
            self.players.remove(&name.to_lowercase());
        }
        self.remove_object(id);

        // What is left to tidy, written down rather than done. Here rather than
        // at the call sites so that every way a room can die is covered — the
        // `@destroy` command, and the rollback when a dig fails halfway — and
        // so the chores are recorded in the same breath as the destruction.
        //
        // Not on the replay path: a journal replays `Op::Destroy` through
        // `apply`, and the attribute write these make is a recorded change in
        // its own right, so a replayed world arrives with the same queue rather
        // than with two copies of it.
        if otype == ObjType::Room {
            upkeep::after_destroying_room(self, id);
        }
        if otype == ObjType::Player {
            upkeep::after_destroying_player(self, id);
        }
        Ok(())
    }

    /// Where something standing in a room being destroyed should go.
    ///
    /// [`Self::home_or_limbo`] with one room ruled out. The room is still in
    /// the store while its contents are being evacuated — it has to be, or
    /// there would be nothing to take them out of — so asking the ordinary way
    /// would send anybody who lives here straight back into the room that is
    /// disappearing. Limbo is always an answer because Limbo cannot be
    /// destroyed.
    fn refuge_from(&self, item: Dbref, doomed: Dbref) -> Dbref {
        let home = self.get(item).map_or(Dbref::NOTHING, |o| o.home);
        if home == doomed {
            return Dbref::LIMBO;
        }
        self.home_or_limbo(item)
    }

    /// Put an object back exactly as it was.
    ///
    /// The one way an object may be given a dbref it does not choose: used by
    /// the snapshot loader and by undoing a destruction, both of which are
    /// restoring something that already existed.
    #[allow(dead_code)]
    pub fn restore(&mut self, object: Object) {
        let id = object.id;
        let Some(slot) = id.index() else { return };
        if self.objects.len() <= slot {
            self.objects.resize(slot + 1, None);
        }
        self.free.retain(|f| *f != slot);
        if object.otype == ObjType::Player {
            self.players.insert(object.name.to_lowercase(), id);
        }
        // An object arriving whole brings its owner with it. Doing this here
        // as well as in `reindex_owners` is what lets a journal be replayed on
        // top of a snapshot without a second pass over everything.
        self.own(object.owner, id);
        self.next_lsn = self.next_lsn.max(1);
        self.objects[slot] = Some(object);
    }

    /// Every exit anywhere whose destination is `room`.
    pub fn exits_into(&self, room: Dbref) -> Vec<Dbref> {
        self.iter()
            .filter(|o| o.otype == ObjType::Exit && o.destination == room)
            .map(|o| o.id)
            .collect()
    }

    // ---- Moving ------------------------------------------------------------

    /// Move an object into a container.
    ///
    /// Exits land in the destination's `exits` list, everything else in
    /// `contents`. Moving to [`Dbref::NOTHING`] takes the object out of the
    /// world's containment tree without destroying it.
    pub fn move_to(&mut self, id: Dbref, destination: Dbref) -> Result<()> {
        self.expect(id)?;

        if destination.is_valid() {
            let dest = self.expect(destination)?;
            if !dest.otype.is_container() {
                return Err(WorldError::NotAContainer(destination));
            }
            if destination == id || self.contains_transitively(id, destination) {
                return Err(WorldError::ContainmentLoop {
                    object: id,
                    target: destination,
                });
            }
        }

        let before = self.object(id).location;
        self.detach(id);

        if destination.is_valid() {
            let is_exit = self.object(id).otype == ObjType::Exit;
            let dest = self.object_mut(destination);
            let list = if is_exit {
                &mut dest.exits
            } else {
                &mut dest.contents
            };
            // Kept in dbref order rather than order of arrival. Two worlds
            // that hold the same things must serialize identically, or a
            // snapshot would not match the world it was taken from and a
            // rewind would not match the moment it wound back to.
            let at = list.partition_point(|existing| *existing < id);
            list.insert(at, id);
            self.object_mut(id).location = destination;
        }
        self.record(Op::Move {
            id,
            before,
            after: destination,
        });
        Ok(())
    }

    // ---- Naming, ownership, flags ------------------------------------------

    pub fn set_name(&mut self, id: Dbref, name: impl Into<String>) -> Result<()> {
        let name = name.into();
        let old = self.expect(id)?.name.clone();
        let is_player = self.object(id).otype == ObjType::Player;

        if is_player && !old.eq_ignore_ascii_case(&name) {
            self.check_player_name_free(&name)?;
            self.players.remove(&old.to_lowercase());
            self.players.insert(name.to_lowercase(), id);
        }

        self.object_mut(id).name = name.clone();
        self.record(Op::SetName {
            id,
            before: old,
            after: name,
        });
        Ok(())
    }

    pub fn set_aliases(&mut self, id: Dbref, aliases: Vec<String>) -> Result<()> {
        let before = self.expect(id)?.aliases.clone();
        self.object_mut(id).aliases = aliases.clone();
        self.record(Op::SetAliases {
            id,
            before,
            after: aliases,
        });
        Ok(())
    }

    pub fn set_owner(&mut self, id: Dbref, owner: Dbref) -> Result<()> {
        let before = self.expect(id)?.owner;
        self.object_mut(id).owner = owner;
        self.disown(before, id);
        self.own(owner, id);
        self.record(Op::SetOwner {
            id,
            before,
            after: owner,
        });
        Ok(())
    }

    /// Set an object's home. Rooms and exits do not have one, but this does not
    /// police that — the command layer does, where a useful message can be given.
    pub fn set_home(&mut self, id: Dbref, home: Dbref) -> Result<()> {
        let before = self.expect(id)?.home;
        self.object_mut(id).home = home;
        self.record(Op::SetHome {
            id,
            before,
            after: home,
        });
        Ok(())
    }

    pub fn set_destination(&mut self, id: Dbref, destination: Dbref) -> Result<()> {
        if !self.is_type(id, ObjType::Exit) {
            return Err(if self.exists(id) {
                WorldError::NotAnExit(id)
            } else {
                WorldError::NoSuchObject(id)
            });
        }
        let before = self.object(id).destination;
        self.object_mut(id).destination = destination;
        self.record(Op::SetDestination {
            id,
            before,
            after: destination,
        });
        Ok(())
    }

    pub fn set_flags(&mut self, id: Dbref, flags: FlagSet) -> Result<()> {
        let before = self.expect(id)?.flags;
        self.object_mut(id).flags = flags;
        self.record(Op::SetFlags {
            id,
            before,
            after: flags,
        });
        Ok(())
    }

    // ---- Attributes --------------------------------------------------------

    /// Set an attribute on behalf of a player.
    ///
    /// Refuses the server-maintained namespace outright, then validates against
    /// the registry. Whether this *actor* may write here is a separate question,
    /// answered by `perm::can` in phase 5.
    pub fn set_attr(
        &mut self,
        id: Dbref,
        name: &str,
        value: impl Into<String>,
        setter: Dbref,
    ) -> Result<()> {
        let otype = self.expect(id)?.otype;
        let value = value.into();
        attr::validate(name, otype, &value)?;
        self.write_attr(id, name, value, setter, AttrFlags::EMPTY);
        Ok(())
    }

    /// Set an attribute as the server itself.
    ///
    /// The only way to write the reserved `_` namespace: login history, host
    /// records, grid coordinates, profile assignment. Not reachable from any
    /// command or script.
    pub fn set_attr_internal(
        &mut self,
        id: Dbref,
        name: &str,
        value: impl Into<String>,
    ) -> Result<()> {
        self.expect(id)?;
        let flags = if attr::is_internal(name) {
            AttrFlags::INTERNAL
        } else {
            AttrFlags::EMPTY
        };
        self.write_attr(id, name, value.into(), Dbref::GOD, flags);
        Ok(())
    }

    /// Clear an attribute.
    ///
    /// A registered attribute returns to its default rather than vanishing —
    /// every object keeps its full editable surface. An invented one is removed.
    pub fn clear_attr(&mut self, id: Dbref, name: &str) -> Result<()> {
        let otype = self.expect(id)?.otype;
        let canon = canon_attr_name(name);

        if attr::is_internal(&canon) {
            return Err(AttrError::Internal(canon).into());
        }
        if attr::is_lock_attr(&canon) {
            return Err(AttrError::Lock(canon).into());
        }

        match attr::spec(&canon).filter(|s| s.applies(otype)) {
            // A registered attribute goes back to its default rather than
            // vanishing, so every object keeps its full editable surface.
            Some(s) => {
                let owner = self.object(id).owner;
                self.write_attr(id, &canon, s.default.to_string(), owner, s.flags());
            }
            None => {
                let before = self.object_mut(id).attrs.remove(&canon);
                self.record(Op::SetAttr {
                    id,
                    name: canon,
                    before,
                    after: None,
                });
            }
        }
        Ok(())
    }

    /// Set or clear a lock.
    ///
    /// The one way to write the lock attributes, which `set_attr` and
    /// `clear_attr` refuse: the key has already been read and its names turned
    /// into dbrefs by whoever calls this (`@lock`, or seeding), so what arrives
    /// here is the stored form. Not reachable from scripts.
    pub fn set_lock(
        &mut self,
        id: Dbref,
        name: &str,
        value: Option<String>,
        setter: Dbref,
    ) -> Result<()> {
        self.expect(id)?;
        let canon = canon_attr_name(name);
        if !attr::is_lock_attr(&canon) {
            return Err(AttrError::BadValue {
                name: canon,
                reason: "is not a lock".into(),
            }
            .into());
        }
        match value {
            Some(value) => self.write_attr(id, &canon, value, setter, AttrFlags::EMPTY),
            None => {
                let before = self.object_mut(id).attrs.remove(&canon);
                if before.is_some() {
                    self.record(Op::SetAttr {
                        id,
                        name: canon,
                        before,
                        after: None,
                    });
                }
            }
        }
        Ok(())
    }

    /// Remove an attribute outright, rather than clearing it to its default.
    ///
    /// Only tests want this, and only for one thing: simulating a world made
    /// before an attribute existed. `clear_attr` cannot do it, because a
    /// registered attribute goes back to its default there rather than
    /// vanishing — which is right everywhere else and exactly wrong here.
    #[cfg(test)]
    pub fn forget_attr(&mut self, id: Dbref, name: &str) {
        self.object_mut(id).attrs.remove(&canon_attr_name(name));
    }

    pub fn attr_value(&self, id: Dbref, name: &str) -> Option<&str> {
        self.get(id)?.attr_value(name)
    }

    // ---- Internals ---------------------------------------------------------

    fn write_attr(
        &mut self,
        id: Dbref,
        name: &str,
        value: String,
        owner: Dbref,
        flags: AttrFlags,
    ) {
        let canon = canon_attr_name(name);
        let after = Attr {
            value,
            owner,
            flags,
        };
        let before = self.object_mut(id).attrs.insert(canon.clone(), after.clone());
        self.record(Op::SetAttr {
            id,
            name: canon,
            before,
            after: Some(after),
        });
    }

    fn check_player_name_free(&self, name: &str) -> Result<()> {
        match self.player_by_name(name) {
            Some(_) => Err(WorldError::NameTaken(name.trim().to_string())),
            None => Ok(()),
        }
    }

    /// Reserve a dbref, reusing a destroyed one when available.
    /// Take a dbref for a new object of this type.
    ///
    /// The type is asked for because a freed dbref is not equally safe to hand
    /// back out for everything. A destroyed room's number is still written down
    /// in players' maps and in objects' homes until the sweep in
    /// [`upkeep`](super::upkeep) has been through, and handing it to a new
    /// *room* in the meantime would make those references quietly true again
    /// about the wrong place. Handing it to a thing is harmless, and waiting
    /// for that would be holding numbers back for no reason — so each chore
    /// says which types it is unsafe for, and this skips the slots that say so.
    ///
    /// The masks are read from the queue rather than kept in a field beside
    /// `free`. There are a handful of chores at a time and creating an object
    /// is not a tight loop, and an index kept in two places is an index that
    /// can come back disagreeing with itself — which is the argument the
    /// `owned` index makes for going the other way, and it is a different
    /// argument because that one answers a question asked constantly.
    fn allocate(&mut self, otype: ObjType) -> Dbref {
        let mut held = Vec::new();
        let id = loop {
            let Some(slot) = self.free.pop() else {
                // Off the end. This has to ask the same question the gaps are
                // asked, and it did not — which was only ever reachable after
                // a reload, and is exactly when it happens. A snapshot holds
                // the objects that exist and says nothing about the ones that
                // do not, so a world comes back sized to its highest *living*
                // dbref: a room destroyed just before the dump is not a hole
                // in the store, it is past the end of it, and the next object
                // created was handed that number with the chores about it
                // still owed.
                self.objects.push(None);
                let fresh = self.objects.len() - 1;
                if upkeep::may_reuse(self, Dbref(fresh as i64), otype) {
                    break Dbref(fresh as i64);
                }
                held.push(fresh);
                continue;
            };
            if upkeep::may_reuse(self, Dbref(slot as i64), otype) {
                break Dbref(slot as i64);
            }
            held.push(slot);
        };
        // Back on the pile, so a number withheld from a room is still there for
        // the next thing that asks.
        self.free.extend(held);
        id
    }

    /// Unlink an object from whatever currently holds it, leaving it nowhere.
    ///
    /// Silent: the callers that move things record the move themselves, and
    /// the one that destroys them records the object whole.
    fn detach(&mut self, id: Dbref) {
        let Some(obj) = self.get(id) else { return };
        let location = obj.location;
        if let Some(index) = location.index()
            && let Some(Some(parent)) = self.objects.get_mut(index)
        {
            parent.contents.retain(|c| *c != id);
            parent.exits.retain(|c| *c != id);
        }
        self.object_mut(id).location = Dbref::NOTHING;
    }

    fn remove_object(&mut self, id: Dbref) {
        self.detach(id);
        if let Some(index) = id.index()
            && let Some(slot) = self.objects.get_mut(index)
            && let Some(object) = slot.take()
        {
            self.free.push(index);
            // Every destruction goes through here, which is why this is the
            // one place the index has to be told about one.
            let owner = object.owner;
            self.disown(owner, id);
            self.record(Op::Destroy {
                id,
                object: Box::new(object),
            });
        }
    }

    /// Panics if absent. Only for use after an `expect` in the same call.
    fn object(&self, id: Dbref) -> &Object {
        self.get(id).expect("object checked to exist")
    }

    fn object_mut(&mut self, id: Dbref) -> &mut Object {
        self.objects[id.index().expect("valid dbref")]
            .as_mut()
            .expect("object checked to exist")
    }
}

#[cfg(test)]
mod tests {

    /// What the index claims, and what walking every object says. These must
    /// be the same answer or the index is worse than not having one.
    fn index_agrees(w: &World) {
        let mut scanned: HashMap<Dbref, Vec<Dbref>> = HashMap::new();
        for o in w.iter() {
            if o.owner != Dbref::NOTHING {
                scanned.entry(o.owner).or_default().push(o.id);
            }
        }
        for list in scanned.values_mut() {
            list.sort();
        }
        let mut owners: Vec<Dbref> = scanned.keys().copied().collect();
        owners.sort();
        for owner in &owners {
            assert_eq!(
                w.owned_by(*owner),
                scanned[owner].as_slice(),
                "the index disagrees with the store about what {owner} owns"
            );
        }
        // And nothing the store does not know about.
        let mut claimed: Vec<Dbref> = w.owned.keys().copied().collect();
        claimed.sort();
        assert_eq!(claimed, owners, "the index holds owners the store does not");
    }

    #[test]
    fn the_owner_index_follows_every_way_a_thing_can_change_hands() {
        // One sequence through all four ways: made, given away, made by
        // somebody else, and destroyed. The index is checked after each,
        // because an index that is only right at the end is an index that is
        // wrong while anybody is looking at it.
        let mut w = World::new();
        let god = w.create_self_owned(ObjType::Player, "God").unwrap();
        let ada = w.create(ObjType::Player, "Ada", god).unwrap();
        index_agrees(&w);

        let lamp = w.create(ObjType::Thing, "brass lamp", god).unwrap();
        let key = w.create(ObjType::Thing, "brass key", god).unwrap();
        index_agrees(&w);
        assert_eq!(w.owned_by(god), &[god, ada, lamp, key]);

        w.set_owner(lamp, ada).unwrap();
        index_agrees(&w);
        assert_eq!(w.owned_by(ada), &[lamp]);
        assert_eq!(w.owned_by(god), &[god, ada, key]);

        w.destroy(key).unwrap();
        index_agrees(&w);
        assert_eq!(w.owned_by(god), &[god, ada]);

        // An owner left owning nothing is not an entry, or the map would grow
        // by one for every character ever created and never shrink.
        w.set_owner(lamp, god).unwrap();
        index_agrees(&w);
        assert!(!w.owned.contains_key(&ada), "an empty owner is still held");
    }

    #[test]
    fn the_owner_index_is_in_dbref_order() {
        // Not decoration. It is what makes two answers to the same question
        // the same answer, and what lets a search that had to stop half way
        // say where it got to.
        let mut w = World::new();
        let god = w.create_self_owned(ObjType::Player, "God").unwrap();
        let a = w.create(ObjType::Thing, "a", god).unwrap();
        let b = w.create(ObjType::Thing, "b", god).unwrap();
        let c = w.create(ObjType::Thing, "c", god).unwrap();
        // Given away and taken back, so the entry is rebuilt out of order.
        let ada = w.create(ObjType::Player, "Ada", god).unwrap();
        w.set_owner(b, ada).unwrap();
        w.set_owner(b, god).unwrap();
        let owned = w.owned_by(god);
        assert!(owned.windows(2).all(|two| two[0] < two[1]), "{owned:?}");
        assert_eq!(owned, &[god, a, b, c, ada]);
    }

    #[test]
    fn rebuilding_the_index_finds_what_keeping_it_found() {
        // The claim the whole design rests on: because it is derived, a world
        // that has been changed a hundred ways and a world rebuilt from
        // scratch cannot disagree. There is nothing to repair because there is
        // nothing that persists to be wrong.
        let mut w = World::new();
        let god = w.create_self_owned(ObjType::Player, "God").unwrap();
        let ada = w.create(ObjType::Player, "Ada", god).unwrap();
        let mut made = Vec::new();
        for i in 0..40 {
            let owner = if i % 3 == 0 { ada } else { god };
            made.push(w.create(ObjType::Thing, format!("thing {i}"), owner).unwrap());
        }
        for (i, id) in made.iter().enumerate() {
            if i % 5 == 0 {
                w.set_owner(*id, if i % 2 == 0 { ada } else { god }).unwrap();
            }
            if i % 7 == 0 {
                // Refused for the handful of low dbrefs the bootstrap holds,
                // and that is fine: what is being checked is that the index
                // agrees with the store, whatever the store allowed.
                let _ = w.destroy(*id);
            }
        }
        let kept: Vec<(Dbref, Vec<Dbref>)> = {
            let mut all: Vec<(Dbref, Vec<Dbref>)> =
                w.owned.iter().map(|(k, v)| (*k, v.clone())).collect();
            all.sort();
            all
        };
        w.reindex_owners();
        let rebuilt: Vec<(Dbref, Vec<Dbref>)> = {
            let mut all: Vec<(Dbref, Vec<Dbref>)> =
                w.owned.iter().map(|(k, v)| (*k, v.clone())).collect();
            all.sort();
            all
        };
        assert_eq!(kept, rebuilt, "keeping it and rebuilding it disagree");
        index_agrees(&w);
    }

    #[test]
    fn a_world_read_back_off_disk_knows_who_owns_what() {
        // A snapshot carries objects, not indexes. If loading did not rebuild
        // this, every server would come back up with an empty one and quietly
        // answer "you own nothing" for ever.
        let mut w = World::new();
        let god = w.create_self_owned(ObjType::Player, "God").unwrap();
        let lamp = w.create(ObjType::Thing, "brass lamp", god).unwrap();

        let dir = std::env::temp_dir().join(format!("gom-owned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = crate::db::snapshot::write(&w, &dir).unwrap();
        let (back, _) = crate::db::snapshot::read(&path).unwrap();
        assert_eq!(back.owned_by(god), &[god, lamp]);
        index_agrees(&back);
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    /// A world with the three bootstrap objects in place, built through the
    /// same public API everything else uses.
    fn bootstrapped() -> World {
        let mut w = World::new();
        assert_eq!(w.create(ObjType::Room, "Master Room", Dbref::NOTHING).unwrap(), Dbref::MASTER);
        assert_eq!(w.create_self_owned(ObjType::Player, "God").unwrap(), Dbref::GOD);
        assert_eq!(w.create(ObjType::Room, "Limbo", Dbref::GOD).unwrap(), Dbref::LIMBO);
        w.set_owner(Dbref::MASTER, Dbref::GOD).unwrap();
        w.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        w.set_home(Dbref::GOD, Dbref::LIMBO).unwrap();
        w
    }

    #[test]
    fn dbrefs_are_allocated_in_order() {
        let w = bootstrapped();
        assert_eq!(w.len(), 3);
        assert_eq!(w.get(Dbref::GOD).unwrap().name, "God");
        assert_eq!(w.get(Dbref::LIMBO).unwrap().otype, ObjType::Room);
    }

    #[test]
    fn creation_applies_registry_defaults() {
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assert_eq!(w.attr_value(rock, "DESC"), Some("You see nothing special."));
        assert_eq!(w.attr_value(rock, "ICON_SIZE"), Some("64"));
        // And only the ones for its type.
        assert_eq!(w.attr_value(rock, "BACKGROUND"), None);
    }

    #[test]
    fn god_owns_itself() {
        let w = bootstrapped();
        assert_eq!(w.get(Dbref::GOD).unwrap().owner, Dbref::GOD);
    }

    #[test]
    fn moving_maintains_contents_on_both_sides() {
        let mut w = bootstrapped();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();

        w.move_to(rock, Dbref::LIMBO).unwrap();
        assert_eq!(w.get(rock).unwrap().location, Dbref::LIMBO);
        assert!(w.get(Dbref::LIMBO).unwrap().contents.contains(&rock));

        w.move_to(rock, hall).unwrap();
        assert_eq!(w.get(rock).unwrap().location, hall);
        // The old container must not still be holding it.
        assert!(!w.get(Dbref::LIMBO).unwrap().contents.contains(&rock));
        assert!(w.get(hall).unwrap().contents.contains(&rock));
    }

    #[test]
    fn exits_go_in_the_exit_list_not_contents() {
        let mut w = bootstrapped();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let exit = w.create(ObjType::Exit, "north", Dbref::GOD).unwrap();
        w.move_to(exit, Dbref::LIMBO).unwrap();
        w.set_destination(exit, hall).unwrap();

        let limbo = w.get(Dbref::LIMBO).unwrap();
        assert_eq!(limbo.exits, vec![exit]);
        // God is standing in Limbo; the exit must not have joined him there.
        assert!(!limbo.contents.contains(&exit));
        assert_eq!(limbo.contents, vec![Dbref::GOD]);
    }

    #[test]
    fn moving_out_of_nowhere_and_back_is_clean() {
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        w.move_to(rock, Dbref::NOTHING).unwrap();
        assert_eq!(w.get(rock).unwrap().location, Dbref::NOTHING);
        assert!(!w.get(Dbref::LIMBO).unwrap().contents.contains(&rock));
        w.move_to(rock, Dbref::LIMBO).unwrap();
        assert!(w.get(Dbref::LIMBO).unwrap().contents.contains(&rock));
        // Re-entering must not leave a duplicate behind.
        assert_eq!(
            w.get(Dbref::LIMBO).unwrap().contents.iter().filter(|c| **c == rock).count(),
            1
        );
    }

    #[test]
    fn an_object_cannot_be_put_inside_itself() {
        let mut w = bootstrapped();
        let box_ = w.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        assert!(matches!(
            w.move_to(box_, box_),
            Err(WorldError::ContainmentLoop { .. })
        ));
    }

    #[test]
    fn containment_loops_are_refused_at_depth() {
        let mut w = bootstrapped();
        let outer = w.create(ObjType::Thing, "Outer", Dbref::GOD).unwrap();
        let middle = w.create(ObjType::Thing, "Middle", Dbref::GOD).unwrap();
        let inner = w.create(ObjType::Thing, "Inner", Dbref::GOD).unwrap();
        w.move_to(outer, Dbref::LIMBO).unwrap();
        w.move_to(middle, outer).unwrap();
        w.move_to(inner, middle).unwrap();

        assert!(w.contains_transitively(outer, inner));
        assert!(matches!(
            w.move_to(outer, inner),
            Err(WorldError::ContainmentLoop { .. })
        ));
        // The refused move must have changed nothing.
        assert_eq!(w.get(outer).unwrap().location, Dbref::LIMBO);
        assert_eq!(w.get(middle).unwrap().location, outer);
    }

    #[test]
    fn exits_cannot_contain_anything() {
        let mut w = bootstrapped();
        let exit = w.create(ObjType::Exit, "north", Dbref::GOD).unwrap();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assert!(matches!(
            w.move_to(rock, exit),
            Err(WorldError::NotAContainer(_))
        ));
    }

    #[test]
    fn destroying_a_room_sends_occupants_home() {
        let mut w = bootstrapped();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let home = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        w.set_home(alice, home).unwrap();
        w.move_to(alice, hall).unwrap();

        w.destroy(hall).unwrap();
        assert_eq!(w.get(alice).unwrap().location, home);
        assert!(w.get(home).unwrap().contents.contains(&alice));
    }

    #[test]
    fn destroying_a_room_falls_back_to_limbo_without_a_home() {
        let mut w = bootstrapped();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, hall).unwrap();

        w.destroy(hall).unwrap();
        assert_eq!(w.get(rock).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn a_home_that_no_longer_exists_falls_back_to_limbo() {
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, cottage).unwrap();
        w.move_to(alice, hall).unwrap();

        w.destroy(cottage).unwrap();
        // The stale reference is left standing for the upkeep sweep to tidy —
        // clearing it here meant walking the whole store while holding the
        // world. What matters at this moment is that it cannot strand anybody,
        // and it cannot, because nothing trusts `home` without asking whether
        // it is still a room.
        assert_eq!(w.get(alice).unwrap().home, cottage);
        assert_eq!(w.home_or_limbo(alice), Dbref::LIMBO);
        w.destroy(hall).unwrap();
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn destroying_a_container_spills_it_into_the_room() {
        let mut w = bootstrapped();
        let box_ = w.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        let coin = w.create(ObjType::Thing, "Coin", Dbref::GOD).unwrap();
        w.move_to(box_, Dbref::LIMBO).unwrap();
        w.move_to(coin, box_).unwrap();

        w.destroy(box_).unwrap();
        assert!(!w.exists(box_));
        // The coin survives, in the room where the box was.
        assert_eq!(w.get(coin).unwrap().location, Dbref::LIMBO);
        assert!(w.get(Dbref::LIMBO).unwrap().contents.contains(&coin));
    }

    #[test]
    fn destroying_a_room_takes_its_doors_with_it() {
        let mut w = bootstrapped();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();

        let out = w.create(ObjType::Exit, "north", Dbref::GOD).unwrap();
        w.move_to(out, Dbref::LIMBO).unwrap();
        w.set_destination(out, hall).unwrap();

        let back = w.create(ObjType::Exit, "south", Dbref::GOD).unwrap();
        w.move_to(back, hall).unwrap();
        w.set_destination(back, Dbref::LIMBO).unwrap();

        w.destroy(hall).unwrap();
        // Both the exit out of the room and the one leading into it are gone;
        // a door to nowhere is worse than no door.
        assert!(!w.exists(back), "exit out of the room survived");
        assert!(!w.exists(out), "exit into the room survived");
        assert!(w.get(Dbref::LIMBO).unwrap().exits.is_empty());
    }

    #[test]
    fn bootstrap_objects_cannot_be_destroyed() {
        let mut w = bootstrapped();
        for id in [Dbref::MASTER, Dbref::GOD, Dbref::LIMBO] {
            assert!(
                matches!(w.destroy(id), Err(WorldError::Indestructible(_))),
                "{id} was destructible"
            );
            assert!(w.exists(id));
        }
    }

    #[test]
    fn somebody_who_lived_in_the_room_being_destroyed_is_not_sent_into_it() {
        // The room still exists while its contents are being carried out of it
        // — it has to, or there would be nothing to carry them out of — so
        // asking for somebody's home the ordinary way would answer with the
        // room that is disappearing. This used to be prevented by clearing
        // every home in the world first, which is a walk of the whole store;
        // now it is prevented one evacuee at a time, which is a walk of the
        // room.
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, cottage).unwrap();
        w.move_to(alice, cottage).unwrap();

        w.destroy(cottage).unwrap();
        assert_eq!(
            w.get(alice).unwrap().location,
            Dbref::LIMBO,
            "she was left standing in a room that no longer exists, or nowhere"
        );
    }

    #[test]
    fn a_destroyed_room_leaves_its_tidying_written_down() {
        // Written down rather than done: finding every reference to a dbref is
        // a walk of the whole store, and doing it here would be a walk holding
        // the one world lock.
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, cottage).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();

        w.destroy(cottage).unwrap();
        assert_eq!(
            w.get(alice).unwrap().home,
            cottage,
            "the store was walked after all"
        );

        let owed = upkeep::chores(&w);
        assert!(
            owed.iter().any(|c| c.about == cottage && c.kind == upkeep::Kind::Rehome),
            "nobody was left to send her home again: {owed:?}"
        );
        assert!(
            owed.iter().any(|c| c.about == cottage && c.kind == upkeep::Kind::ForgetVisits),
            "nobody was left to take it off anybody's map: {owed:?}"
        );
    }

    #[test]
    fn destroying_a_thing_leaves_nothing_to_tidy() {
        // Chores hold a dbref back, so raising one nobody needs is a number
        // withdrawn from circulation for no reason. Only a room's number is
        // written down anywhere else.
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.destroy(rock).unwrap();
        assert!(upkeep::chores(&w).is_empty());
    }

    #[test]
    fn a_dbref_still_being_tidied_is_not_handed_out_as_a_room() {
        // The whole reason for withholding. Somebody's map holds the number of
        // a room they walked into; until the sweep has taken it out again, a
        // *new* room with that number would silently appear on their map as
        // somewhere they had been.
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        w.destroy(cottage).unwrap();

        let rebuilt = w.create(ObjType::Room, "New Cottage", Dbref::GOD).unwrap();
        assert_ne!(rebuilt, cottage, "the number was handed straight back");
    }

    #[test]
    fn but_it_may_still_be_handed_out_as_a_thing() {
        // The other half, and the reason a chore names the types it is unsafe
        // for rather than the machinery assuming all of them. Nothing about a
        // dead room's number is dangerous to a rock, and holding it back until
        // the sweep finished would be a number withdrawn for nothing.
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        w.destroy(cottage).unwrap();

        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assert_eq!(rock, cottage, "a number safe to reuse was held back anyway");
    }

    #[test]
    fn a_dbref_comes_free_once_the_last_chore_about_it_is_done() {
        // Held by the union of what is owed about it, so one chore finishing
        // is not enough and the last one is.
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        w.destroy(cottage).unwrap();

        let owed = upkeep::chores(&w);
        assert_eq!(owed.len(), 2, "{owed:?}");
        upkeep::done(&mut w, &owed[0]);
        let held = w.create(ObjType::Room, "Too Soon", Dbref::GOD).unwrap();
        assert_ne!(held, cottage, "one chore left was not enough to hold it");

        upkeep::done(&mut w, &owed[1]);
        let rebuilt = w.create(ObjType::Room, "New Cottage", Dbref::GOD).unwrap();
        assert_eq!(rebuilt, cottage, "the number never came back");
    }

    #[test]
    fn a_number_held_back_from_a_room_is_still_there_for_the_next_room() {
        // Skipped, not dropped. A withheld slot goes back on the pile, or
        // every destroyed room would cost the world a dbref for good.
        let mut w = bootstrapped();
        let cottage = w.create(ObjType::Room, "Cottage", Dbref::GOD).unwrap();
        w.destroy(cottage).unwrap();
        w.create(ObjType::Room, "Elsewhere", Dbref::GOD).unwrap();

        for chore in upkeep::chores(&w) {
            upkeep::done(&mut w, &chore);
        }
        let rebuilt = w.create(ObjType::Room, "New Cottage", Dbref::GOD).unwrap();
        assert_eq!(rebuilt, cottage, "the held number was thrown away rather than skipped");
    }

    #[test]
    fn destroyed_dbrefs_are_recycled() {
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.destroy(rock).unwrap();
        assert!(!w.exists(rock));

        let stick = w.create(ObjType::Thing, "Stick", Dbref::GOD).unwrap();
        assert_eq!(stick, rock, "the freed slot should be reused");
        assert_eq!(w.get(stick).unwrap().name, "Stick");
        // The recycled object carries none of its predecessor's state.
        assert_eq!(w.attr_value(stick, "DESC"), Some("You see nothing special."));
    }

    #[test]
    fn player_names_are_unique_and_looked_up_case_insensitively() {
        let mut w = bootstrapped();
        w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        assert!(matches!(
            w.create(ObjType::Player, "alice", Dbref::GOD),
            Err(WorldError::NameTaken(_))
        ));
        // Things may share a name with a player; only players are unique.
        assert!(w.create(ObjType::Thing, "Alice", Dbref::GOD).is_ok());
        assert!(w.player_by_name("ALICE").is_some());
        assert!(w.player_by_name(" alice ").is_some());
    }

    #[test]
    fn renaming_a_player_moves_the_name_index() {
        let mut w = bootstrapped();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_name(alice, "Alicia").unwrap();
        assert_eq!(w.player_by_name("alicia"), Some(alice));
        assert_eq!(w.player_by_name("alice"), None);
        // The freed name can now be taken.
        assert!(w.create(ObjType::Player, "Alice", Dbref::GOD).is_ok());
    }

    #[test]
    fn renaming_onto_a_taken_name_is_refused_and_changes_nothing() {
        let mut w = bootstrapped();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        assert!(matches!(
            w.set_name(alice, "bob"),
            Err(WorldError::NameTaken(_))
        ));
        assert_eq!(w.get(alice).unwrap().name, "Alice");
        assert_eq!(w.player_by_name("alice"), Some(alice));
    }

    #[test]
    fn changing_only_the_capitalization_of_a_name_is_allowed() {
        let mut w = bootstrapped();
        let alice = w.create(ObjType::Player, "alice", Dbref::GOD).unwrap();
        w.set_name(alice, "Alice").unwrap();
        assert_eq!(w.get(alice).unwrap().name, "Alice");
        assert_eq!(w.player_by_name("ALICE"), Some(alice));
    }

    #[test]
    fn destroying_a_player_frees_the_name() {
        let mut w = bootstrapped();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.destroy(alice).unwrap();
        assert_eq!(w.player_by_name("alice"), None);
        assert!(w.create(ObjType::Player, "Alice", Dbref::GOD).is_ok());
    }

    #[test]
    fn setting_a_server_maintained_attribute_is_refused() {
        let mut w = bootstrapped();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        // Refused even when God is the one asking.
        let err = w.set_attr(alice, "_PASSWORD", "hunter2", Dbref::GOD).unwrap_err();
        assert!(matches!(err, WorldError::Attr(AttrError::Internal(_))));
        assert_eq!(w.attr_value(alice, "_PASSWORD"), Some(""));

        assert!(w.clear_attr(alice, "_profiles").is_err());
    }

    #[test]
    fn the_server_can_write_its_own_namespace() {
        let mut w = bootstrapped();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_attr_internal(alice, "_LAST_HOST", "10.0.0.1").unwrap();
        assert_eq!(w.attr_value(alice, "_LAST_HOST"), Some("10.0.0.1"));
        assert!(w.get(alice).unwrap().attr("_LAST_HOST").unwrap().flags.is_internal());
    }

    #[test]
    fn attribute_values_are_validated_against_the_registry() {
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assert!(w.set_attr(rock, "ICON_SIZE", "128", Dbref::GOD).is_ok());
        assert!(w.set_attr(rock, "ICON_SIZE", "enormous", Dbref::GOD).is_err());
        assert_eq!(w.attr_value(rock, "ICON_SIZE"), Some("128"));
        // Invented attributes are free-form, for scripts.
        assert!(w.set_attr(rock, "WEIGHT", "heavy", Dbref::GOD).is_ok());
    }

    #[test]
    fn clearing_restores_a_default_but_removes_an_invented_attribute() {
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.set_attr(rock, "DESC", "mossy", Dbref::GOD).unwrap();
        w.set_attr(rock, "WEIGHT", "heavy", Dbref::GOD).unwrap();

        w.clear_attr(rock, "DESC").unwrap();
        w.clear_attr(rock, "WEIGHT").unwrap();

        // A registered attribute keeps existing, at its default.
        assert_eq!(w.attr_value(rock, "DESC"), Some("You see nothing special."));
        // An invented one simply goes away.
        assert_eq!(w.attr_value(rock, "WEIGHT"), None);
    }

    #[test]
    fn only_exits_can_be_given_a_destination() {
        let mut w = bootstrapped();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assert!(matches!(
            w.set_destination(rock, Dbref::LIMBO),
            Err(WorldError::NotAnExit(_))
        ));
        assert!(matches!(
            w.set_destination(Dbref(999), Dbref::LIMBO),
            Err(WorldError::NoSuchObject(_))
        ));
    }

    #[test]
    fn operations_on_missing_objects_report_it() {
        let mut w = bootstrapped();
        let ghost = Dbref(999);
        assert!(matches!(w.expect(ghost), Err(WorldError::NoSuchObject(_))));
        assert!(w.move_to(ghost, Dbref::LIMBO).is_err());
        assert!(w.destroy(ghost).is_err());
        assert!(w.set_name(ghost, "x").is_err());
        assert!(w.set_attr(ghost, "DESC", "x", Dbref::GOD).is_err());
        assert!(matches!(
            w.move_to(Dbref::GOD, ghost),
            Err(WorldError::NoSuchObject(_))
        ));
    }

    #[test]
    fn contents_and_location_never_disagree() {
        // Exercise the mutators in combination, then verify the whole store.
        let mut w = bootstrapped();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let box_ = w.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        let coin = w.create(ObjType::Thing, "Coin", Dbref::GOD).unwrap();
        let exit = w.create(ObjType::Exit, "north", Dbref::GOD).unwrap();

        w.move_to(box_, hall).unwrap();
        w.move_to(coin, box_).unwrap();
        w.move_to(exit, hall).unwrap();
        w.set_destination(exit, Dbref::LIMBO).unwrap();
        w.move_to(coin, Dbref::LIMBO).unwrap();
        w.move_to(box_, Dbref::LIMBO).unwrap();
        w.destroy(exit).unwrap();

        assert_consistent(&w);
    }

    /// Every containment link agrees in both directions, and no list holds a
    /// dbref that no longer exists.
    fn assert_consistent(w: &World) {
        for obj in w.iter() {
            if obj.location.is_valid() {
                let parent = w
                    .get(obj.location)
                    .unwrap_or_else(|| panic!("{} is inside missing {}", obj.id, obj.location));
                let list = if obj.otype == ObjType::Exit {
                    &parent.exits
                } else {
                    &parent.contents
                };
                assert!(
                    list.contains(&obj.id),
                    "{} says it is in {} but is not listed there",
                    obj.id,
                    obj.location
                );
            }
            for child in obj.contents.iter().chain(obj.exits.iter()) {
                let c = w
                    .get(*child)
                    .unwrap_or_else(|| panic!("{} lists missing child {child}", obj.id));
                assert_eq!(c.location, obj.id, "{child} is listed in the wrong place");
            }
            assert_eq!(
                obj.contents.len() + obj.exits.len(),
                obj.contents
                    .iter()
                    .chain(obj.exits.iter())
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                "{} lists something twice",
                obj.id
            );
        }
    }

    // ---- The change log ----

    /// A world with the three founding objects, and its log cleared so a test
    /// sees only the changes it makes itself.
    fn logged() -> World {
        let mut w = bootstrapped();
        w.take_pending();
        w.set_actor(Dbref::GOD);
        w
    }

    /// Everything about the world that persistence must reproduce.
    fn fingerprint(w: &World) -> String {
        let mut objects: Vec<String> = w
            .iter()
            .map(|o| serde_json::to_string(o).expect("an object should serialize"))
            .collect();
        objects.sort();
        objects.join("\n")
    }

    /// Compare two worlds, reporting the first object that differs.
    ///
    /// Comparing whole fingerprints prints two screens of JSON on failure and
    /// leaves you to find the difference by eye.
    fn assert_same_world(left: &World, right: &World) {
        let ids: std::collections::BTreeSet<Dbref> =
            left.iter().chain(right.iter()).map(|o| o.id).collect();
        for id in ids {
            let a = left.get(id).map(|o| serde_json::to_string(o).unwrap());
            let b = right.get(id).map(|o| serde_json::to_string(o).unwrap());
            assert_eq!(a, b, "objects at {id} differ");
        }
        assert_eq!(left.len(), right.len());
    }

    #[test]
    fn every_kind_of_change_is_recorded() {
        let mut w = logged();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        w.set_name(rock, "Stone").unwrap();
        w.set_aliases(rock, vec!["pebble".into()]).unwrap();
        w.set_attr(rock, "DESC", "mossy", Dbref::GOD).unwrap();
        w.set_home(rock, Dbref::LIMBO).unwrap();
        w.set_owner(rock, Dbref::GOD).unwrap();
        let mut flags = w.get(rock).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(rock, flags).unwrap();

        let kinds: Vec<String> = w.pending().iter().map(|r| r.op.describe()).collect();
        assert!(kinds.iter().any(|k| k.starts_with("create")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.starts_with("move")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.starts_with("name")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.starts_with("aliases")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.starts_with("set ")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.starts_with("home")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.starts_with("flags")), "{kinds:?}");
    }

    #[test]
    fn sequence_numbers_increase_without_gaps() {
        let mut w = logged();
        let start = w.next_lsn();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        w.set_attr(rock, "DESC", "mossy", Dbref::GOD).unwrap();

        let lsns: Vec<u64> = w.pending().iter().map(|r| r.lsn).collect();
        assert_eq!(lsns, (start..start + lsns.len() as u64).collect::<Vec<_>>());
        assert_eq!(w.next_lsn(), start + lsns.len() as u64);
    }

    #[test]
    fn changes_are_attributed_to_whoever_made_them() {
        let mut w = logged();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_actor(alice);
        w.create(ObjType::Thing, "Rock", alice).unwrap();
        assert_eq!(w.pending().last().unwrap().actor, alice);
    }

    #[test]
    fn a_change_that_changes_nothing_is_not_recorded() {
        let mut w = logged();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.take_pending();

        w.set_name(rock, "Rock").unwrap();
        w.set_owner(rock, Dbref::GOD).unwrap();
        w.set_attr(rock, "DESC", "You see nothing special.", Dbref::GOD).unwrap();
        assert!(w.pending().is_empty(), "{:?}", w.pending());
    }

    #[test]
    fn taking_the_log_empties_it_without_losing_the_numbering() {
        let mut w = logged();
        w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        let next = w.next_lsn();
        assert_eq!(w.take_pending().len(), 1);
        assert!(w.pending().is_empty());
        // Numbering continues, so the log a standby receives has no repeats.
        assert_eq!(w.next_lsn(), next);
        w.create(ObjType::Thing, "Stick", Dbref::GOD).unwrap();
        assert_eq!(w.pending()[0].lsn, next);
    }

    #[test]
    fn replaying_does_not_record_history_twice() {
        let mut w = logged();
        w.replaying(|w| {
            w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        });
        assert!(w.pending().is_empty());
        // And recording resumes afterwards.
        w.create(ObjType::Thing, "Stick", Dbref::GOD).unwrap();
        assert_eq!(w.pending().len(), 1);
    }

    // ---- Rewinding ----

    #[test]
    fn undoing_a_change_restores_exactly_what_was_there() {
        let mut w = logged();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        w.take_pending();

        let before = fingerprint(&w);
        w.set_attr(rock, "DESC", "mossy", Dbref::GOD).unwrap();
        w.set_name(rock, "Boulder").unwrap();
        let changes = w.take_pending();
        assert_ne!(fingerprint(&w), before);

        for record in changes.iter().rev() {
            w.revert(&record.op);
        }
        assert_eq!(fingerprint(&w), before, "the rewind did not land where it started");
    }

    #[test]
    fn undoing_a_creation_removes_the_object() {
        let mut w = logged();
        let before = fingerprint(&w);
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();

        let changes = w.take_pending();
        for record in changes.iter().rev() {
            w.revert(&record.op);
        }
        assert!(!w.exists(rock));
        assert_eq!(fingerprint(&w), before);
    }

    #[test]
    fn undoing_a_destruction_puts_everything_back() {
        // The hard case: destroying a room turns people out, removes doors and
        // clears homes. Each of those was its own record, so unwinding them in
        // reverse order should restore the lot.
        let mut w = logged();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, hall).unwrap();
        w.move_to(alice, hall).unwrap();
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, hall).unwrap();
        w.take_pending();

        let before = fingerprint(&w);
        w.destroy(hall).unwrap();
        let changes = w.take_pending();
        assert!(!w.exists(hall));
        assert_ne!(w.get(alice).unwrap().location, hall);

        for record in changes.iter().rev() {
            w.revert(&record.op);
        }

        assert!(w.exists(hall), "the room did not come back");
        assert_eq!(w.get(alice).unwrap().location, hall, "Alice was not put back");
        assert_eq!(w.get(alice).unwrap().home, hall, "her home was not restored");
        assert_eq!(w.get(lamp).unwrap().location, hall);
        assert_eq!(fingerprint(&w), before);
    }

    #[test]
    fn replaying_a_log_forward_rebuilds_the_same_world() {
        // From nothing at all, including the bootstrap: exactly what a standby
        // does when it is fed the log from the beginning.
        let mut original = bootstrapped();
        original.set_actor(Dbref::GOD);
        let hall = original.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let alice = original.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        original.move_to(alice, hall).unwrap();
        original.set_attr(hall, "DESC", "Stone.", Dbref::GOD).unwrap();
        let lamp = original.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        original.move_to(lamp, alice).unwrap();
        original.set_name(lamp, "Lantern").unwrap();
        original.destroy(lamp).unwrap();
        let changes = original.take_pending();

        let mut standby = World::new();
        for record in &changes {
            standby.apply(&record.op);
        }

        assert_same_world(&standby, &original);
        assert!(standby.pending().is_empty(), "replay recorded its own history");
        // Even the founding objects, whose creation times a fresh bootstrap
        // would have stamped differently.
        assert_eq!(
            standby.get(Dbref::GOD).unwrap().created,
            original.get(Dbref::GOD).unwrap().created
        );
    }

    #[test]
    fn a_standby_that_replays_everything_matches_object_for_object() {
        let mut original = bootstrapped();
        original.set_actor(Dbref::GOD);
        // A busier world: nesting, renaming, destruction and recycling.
        let hall = original.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let box_ = original.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        let coin = original.create(ObjType::Thing, "Coin", Dbref::GOD).unwrap();
        original.move_to(box_, hall).unwrap();
        original.move_to(coin, box_).unwrap();
        original.destroy(box_).unwrap();
        let stick = original.create(ObjType::Thing, "Stick", Dbref::GOD).unwrap();
        original.move_to(stick, hall).unwrap();
        original.set_aliases(stick, vec!["twig".into()]).unwrap();
        let mut flags = original.get(hall).unwrap().flags;
        flags.set("DARK").unwrap();
        original.set_flags(hall, flags).unwrap();

        let changes = original.take_pending();
        let mut standby = World::new();
        for record in &changes {
            standby.apply(&record.op);
        }
        assert_same_world(&standby, &original);
    }

    #[test]
    fn a_world_can_be_wound_back_and_forth_repeatedly() {
        let mut w = logged();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        w.take_pending();
        let before = fingerprint(&w);

        w.set_attr(hall, "DESC", "Stone.", Dbref::GOD).unwrap();
        w.set_name(hall, "Great Hall").unwrap();
        let changes = w.take_pending();
        let after = fingerprint(&w);

        for _ in 0..3 {
            for record in changes.iter().rev() {
                w.revert(&record.op);
            }
            assert_eq!(fingerprint(&w), before);
            for record in &changes {
                w.apply(&record.op);
            }
            assert_eq!(fingerprint(&w), after);
        }
    }

    #[test]
    fn a_restored_object_keeps_its_creation_time() {
        // Recreating from a name and type would stamp it with the time of the
        // replay, so a rebuilt world would not match the original.
        let mut w = logged();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        let created = w.get(rock).unwrap().created;
        let changes = w.take_pending();

        let mut rebuilt = logged();
        for record in &changes {
            rebuilt.apply(&record.op);
        }
        assert_eq!(rebuilt.get(rock).unwrap().created, created);
    }

    #[test]
    fn contents_are_held_in_a_canonical_order() {
        // Two worlds holding the same things must serialize identically, or a
        // snapshot would not match the world it was taken from.
        let mut w = logged();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let a = w.create(ObjType::Thing, "A", Dbref::GOD).unwrap();
        let b = w.create(ObjType::Thing, "B", Dbref::GOD).unwrap();
        let c = w.create(ObjType::Thing, "C", Dbref::GOD).unwrap();

        // Put them in deliberately backwards.
        w.move_to(c, hall).unwrap();
        w.move_to(b, hall).unwrap();
        w.move_to(a, hall).unwrap();
        assert_eq!(w.get(hall).unwrap().contents, vec![a, b, c]);
    }

    // ---- Picture bytes -----------------------------------------------------

    use crate::db::blob::scratch;

    /// A world with somewhere to keep pictures.
    fn world_with_pictures() -> (scratch::Dir, World) {
        let dir = scratch::Dir::new();
        let mut world = World::new();
        world.attach_blobs(dir.blobs());
        (dir, world)
    }

    #[test]
    fn a_picture_is_stored_and_its_arrival_recorded() {
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"a photograph".to_vec()).unwrap();

        assert_eq!(
            world.blobs().unwrap().get(&hash).unwrap().as_deref(),
            Some(&b"a photograph"[..])
        );
        let recorded = world.take_pending();
        assert_eq!(recorded.len(), 1);
        assert!(matches!(&recorded[0].op, Op::PutBlob { hash: h, .. } if *h == hash));
    }

    #[test]
    fn a_world_with_nowhere_to_keep_pictures_says_so() {
        let mut world = World::new();
        let refused = world.put_blob(b"nowhere to go".to_vec()).unwrap_err();
        assert!(refused.to_string().contains("nowhere to keep"), "{refused}");
    }

    #[test]
    fn the_bytes_travel_once_however_often_the_picture_is_used() {
        // This is the whole reason pictures are kept by hash. Hanging one on
        // five objects costs five sixty-four character attribute writes, not
        // five copies of the photograph.
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(vec![9u8; 5_000]).unwrap();
        let lamp = world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        for _ in 0..5 {
            world
                .set_attr(lamp, "PICTURE", hash.as_str(), Dbref::GOD)
                .unwrap();
            world.clear_attr(lamp, "PICTURE").unwrap();
        }

        let carried: usize = world
            .take_pending()
            .iter()
            .filter_map(|r| match &r.op {
                Op::PutBlob { bytes, .. } => Some(bytes.len()),
                _ => None,
            })
            .sum();
        assert_eq!(carried, 5_000, "the picture should be in the log exactly once");
    }

    #[test]
    fn replaying_a_change_log_brings_the_pictures_with_it() {
        // The standby case: a second world, its own store, fed only the log.
        let (_dir, mut primary) = world_with_pictures();
        let hash = primary.put_blob(b"a photograph".to_vec()).unwrap();
        let changes = primary.take_pending();

        let (_other_dir, mut standby) = world_with_pictures();
        assert!(!standby.blobs().unwrap().has(&hash));
        for record in &changes {
            standby.apply(&record.op);
        }
        assert_eq!(
            standby.blobs().unwrap().get(&hash).unwrap().as_deref(),
            Some(&b"a photograph"[..]),
            "a standby should end up holding the picture, not just its name"
        );
    }

    #[test]
    fn a_picture_arriving_twice_is_stored_once_and_is_safe_to_replay() {
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"same picture".to_vec()).unwrap();
        let changes = world.take_pending();
        for _ in 0..3 {
            for record in &changes {
                world.apply(&record.op);
            }
        }
        assert_eq!(world.blobs().unwrap().list().unwrap(), vec![hash]);
    }

    #[test]
    fn purging_a_picture_destroys_the_bytes() {
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"regrettable".to_vec()).unwrap();
        world.take_pending();

        assert!(world.purge_blob(&hash).unwrap());
        assert!(!world.blobs().unwrap().has(&hash));

        let recorded = world.take_pending();
        assert_eq!(recorded.len(), 1);
        assert!(matches!(&recorded[0].op, Op::PurgeBlob { hash: h } if *h == hash));
    }

    #[test]
    fn winding_back_past_a_picture_arriving_does_not_delete_it() {
        // A later moment may still be using those bytes.
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"still wanted".to_vec()).unwrap();
        let changes = world.take_pending();

        for record in changes.iter().rev() {
            world.revert(&record.op);
        }
        assert!(
            world.blobs().unwrap().has(&hash),
            "winding back should not have destroyed the picture"
        );
    }

    #[test]
    fn winding_back_past_a_deletion_does_not_bring_the_picture_back() {
        // The one that matters. A moderator removing a picture has to mean it,
        // and an operator winding the world back an hour must not quietly undo
        // the removal — which is exactly what a symmetrical inverse would do.
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"rejected".to_vec()).unwrap();
        world.purge_blob(&hash).unwrap();
        let changes = world.take_pending();
        assert_eq!(changes.len(), 2);

        for record in changes.iter().rev() {
            world.revert(&record.op);
        }
        assert!(
            !world.blobs().unwrap().has(&hash),
            "a deleted picture came back when the world was wound back"
        );
    }

    #[test]
    fn a_world_can_say_which_pictures_it_refers_to() {
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"hung on something".to_vec()).unwrap();
        let orphan = world.put_blob(b"referred to by nothing".to_vec()).unwrap();

        let lamp = world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        world
            .set_attr(lamp, "PICTURE", hash.as_str(), Dbref::GOD)
            .unwrap();

        let referred = world.referenced_blobs();
        assert!(referred.contains(&hash));
        assert!(
            !referred.contains(&orphan),
            "a picture nothing points at is not referred to"
        );
    }

    #[test]
    fn ordinary_attribute_values_are_not_mistaken_for_pictures() {
        let (_dir, mut world) = world_with_pictures();
        let lamp = world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        world
            .set_attr(lamp, "DESC", "A brass lamp, quite tall.", Dbref::GOD)
            .unwrap();
        assert!(world.referenced_blobs().is_empty());
    }

    #[test]
    fn the_same_picture_on_two_objects_is_listed_once() {
        let (_dir, mut world) = world_with_pictures();
        let hash = world.put_blob(b"shared".to_vec()).unwrap();
        for name in ["Lamp", "Lantern"] {
            let id = world.create(ObjType::Thing, name, Dbref::GOD).unwrap();
            world
                .set_attr(id, "PICTURE", hash.as_str(), Dbref::GOD)
                .unwrap();
        }
        assert_eq!(world.referenced_blobs(), vec![hash]);
    }
}
