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

use super::attr::{self, AttrError};
use super::object::{Attr, AttrFlags, Dbref, FlagSet, ObjType, Object, canon_attr_name};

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
#[derive(Debug, Default)]
pub struct World {
    /// Indexed by dbref. A `None` slot is a destroyed object awaiting reuse.
    objects: Vec<Option<Object>>,
    /// Slots freed by destruction, reused before the vector grows.
    free: Vec<usize>,
    /// Lowercased player name to dbref, so `connect` is a lookup rather than a scan.
    players: HashMap<String, Dbref>,
}

impl World {
    pub fn new() -> Self {
        World::default()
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

        let id = self.allocate();
        let mut obj = Object::new(id, otype, name.clone(), owner);
        obj.attrs = attr::defaults_for(otype, owner);

        if otype == ObjType::Player {
            self.players.insert(name.to_lowercase(), id);
        }

        let slot = id.index().expect("allocated dbrefs are non-negative");
        self.objects[slot] = Some(obj);
        Ok(id)
    }

    /// Create an object owned by itself. Used for God, who predates any owner.
    pub fn create_self_owned(&mut self, otype: ObjType, name: impl Into<String>) -> Result<Dbref> {
        let id = self.create(otype, name, Dbref::NOTHING)?;
        self.object_mut(id).owner = id;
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

        let otype = obj.otype;
        let location = obj.location;
        let contents = obj.contents.clone();
        let own_exits = obj.exits.clone();
        let name = obj.name.clone();

        // Evacuate first, so nothing is ever momentarily homeless.
        let refuge_is_usable = self
            .get(location)
            .is_some_and(|l| l.otype.is_container() && l.id != id);
        for item in contents {
            let dest = if refuge_is_usable {
                location
            } else {
                self.home_or_limbo(item)
            };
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

        // Anything that called this home now falls back to Limbo.
        if otype == ObjType::Room {
            let orphans: Vec<Dbref> = self
                .iter()
                .filter(|o| o.home == id)
                .map(|o| o.id)
                .collect();
            for orphan in orphans {
                self.object_mut(orphan).home = Dbref::NOTHING;
            }
        }

        self.detach(id);
        if otype == ObjType::Player {
            self.players.remove(&name.to_lowercase());
        }
        self.remove_object(id);
        Ok(())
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

        self.detach(id);

        if destination.is_valid() {
            let is_exit = self.object(id).otype == ObjType::Exit;
            let dest = self.object_mut(destination);
            if is_exit {
                dest.exits.push(id);
            } else {
                dest.contents.push(id);
            }
            self.object_mut(id).location = destination;
        }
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

        self.object_mut(id).name = name;
        Ok(())
    }

    pub fn set_aliases(&mut self, id: Dbref, aliases: Vec<String>) -> Result<()> {
        self.expect(id)?;
        self.object_mut(id).aliases = aliases;
        Ok(())
    }

    pub fn set_owner(&mut self, id: Dbref, owner: Dbref) -> Result<()> {
        self.expect(id)?;
        self.object_mut(id).owner = owner;
        Ok(())
    }

    /// Set an object's home. Rooms and exits do not have one, but this does not
    /// police that — the command layer does, where a useful message can be given.
    pub fn set_home(&mut self, id: Dbref, home: Dbref) -> Result<()> {
        self.expect(id)?;
        self.object_mut(id).home = home;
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
        self.object_mut(id).destination = destination;
        Ok(())
    }

    pub fn set_flags(&mut self, id: Dbref, flags: FlagSet) -> Result<()> {
        self.expect(id)?;
        self.object_mut(id).flags = flags;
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

        match attr::spec(&canon).filter(|s| s.applies(otype)) {
            Some(s) => {
                let owner = self.object(id).owner;
                self.object_mut(id).attrs.insert(
                    canon,
                    Attr {
                        value: s.default.to_string(),
                        owner,
                        flags: s.flags(),
                    },
                );
            }
            None => {
                self.object_mut(id).attrs.remove(&canon);
            }
        }
        Ok(())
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
        self.object_mut(id).attrs.insert(
            canon_attr_name(name),
            Attr {
                value,
                owner,
                flags,
            },
        );
    }

    fn check_player_name_free(&self, name: &str) -> Result<()> {
        match self.player_by_name(name) {
            Some(_) => Err(WorldError::NameTaken(name.trim().to_string())),
            None => Ok(()),
        }
    }

    /// Reserve a dbref, reusing a destroyed one when available.
    fn allocate(&mut self) -> Dbref {
        match self.free.pop() {
            Some(slot) => Dbref(slot as i64),
            None => {
                self.objects.push(None);
                Dbref((self.objects.len() - 1) as i64)
            }
        }
    }

    /// Unlink an object from whatever currently holds it, leaving it nowhere.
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
            && slot.take().is_some()
        {
            self.free.push(index);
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
        // The stale home reference is cleared rather than left dangling.
        assert_eq!(w.get(alice).unwrap().home, Dbref::NOTHING);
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
}
