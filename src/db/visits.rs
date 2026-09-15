//! Where a character has been.
//!
//! One attribute, `_VISITED`, holding room dbrefs separated by spaces in the
//! order they were first walked into. It is the map's fog of war and nothing
//! else reads it: [`crate::net::map`] draws a square for a room on this list
//! and draws nothing at all for a room that is not, however close it is and
//! however plainly its door can be seen from where somebody stands.
//!
//! Here rather than beside the command that walks people about, for the same
//! reason [`super::grid`] keeps `_GX`/`_GY`/`_PLANE`: the format is a fact
//! about the database, and the two things that need to know it now live at
//! opposite ends of the server. Walking marks a room visited; the upkeep sweep
//! in [`super::upkeep`] takes a destroyed one back out again. Neither can see
//! the other, and a format written down twice is a format that eventually
//! disagrees with itself.

use super::object::{Dbref, ObjType};
use super::world::World;

/// Which attribute holds it.
///
/// Named once so that the three functions below and the sweep that prunes it
/// cannot drift apart from the registry entry in [`super::attr`].
pub const ATTR: &str = "_VISITED";

/// Rooms a player has entered.
///
/// Anything that will not parse is dropped rather than refused. This is a
/// server-maintained attribute so nothing should ever put a word in it, but a
/// map that refuses to draw because one token is wrong would be a worse answer
/// than a map missing one square.
pub fn of(world: &World, player: Dbref) -> Vec<Dbref> {
    world
        .attr_value(player, ATTR)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect()
}

/// Whether a player has been somewhere.
#[allow(dead_code)]
pub fn has(world: &World, player: Dbref, room: Dbref) -> bool {
    of(world, player).contains(&room)
}

/// Record that a player has been somewhere.
///
/// Server-maintained, so this goes through the internal attribute path: a
/// player cannot grant themselves a map of rooms they have never seen.
pub fn mark(world: &mut World, player: Dbref, room: Dbref) {
    if !world.is_type(player, ObjType::Player) || !world.is_type(room, ObjType::Room) {
        return;
    }
    let mut seen = of(world, player);
    if seen.contains(&room) {
        return;
    }
    seen.push(room);
    write(world, player, &seen);
}

/// Take a room off a player's map. Whether anything was there to take off.
///
/// The answer matters: this is called once per player by a sweep over the whole
/// store, and writing an attribute back unchanged would put a change in the
/// journal for every character on the server every time any room anywhere was
/// destroyed.
///
/// Not gated on the room still existing, and deliberately — it is called
/// *because* the room was destroyed, and by then there is nothing left to ask.
pub fn forget(world: &mut World, player: Dbref, room: Dbref) -> bool {
    if !world.is_type(player, ObjType::Player) {
        return false;
    }
    let seen = of(world, player);
    if !seen.contains(&room) {
        return false;
    }
    let kept: Vec<Dbref> = seen.into_iter().filter(|r| *r != room).collect();
    write(world, player, &kept);
    true
}

fn write(world: &mut World, player: Dbref, rooms: &[Dbref]) {
    let joined = rooms
        .iter()
        .map(|d| d.as_i64().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let _ = world.set_attr_internal(player, ATTR, joined);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};

    fn scene() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        (w, alice, hall)
    }

    #[test]
    fn a_room_is_marked_once_however_often_it_is_walked_into() {
        let (mut w, alice, hall) = scene();
        mark(&mut w, alice, hall);
        mark(&mut w, alice, hall);
        assert_eq!(of(&w, alice), vec![hall]);
    }

    #[test]
    fn only_rooms_and_only_players_are_recorded() {
        // The guard is here rather than at the call sites, because the callers
        // are spread across walking, teleporting and reconnecting.
        let (mut w, alice, hall) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        mark(&mut w, alice, rock);
        mark(&mut w, rock, hall);
        assert!(of(&w, alice).is_empty());
        assert!(of(&w, rock).is_empty());
    }

    #[test]
    fn forgetting_says_whether_there_was_anything_to_forget() {
        // A sweep asks this of every player on the server, so "no" has to be
        // cheap and has to leave the attribute — and the journal — alone.
        let (mut w, alice, hall) = scene();
        assert!(!forget(&mut w, alice, hall), "forgot a room never visited");
        mark(&mut w, alice, hall);
        assert!(forget(&mut w, alice, hall));
        assert!(of(&w, alice).is_empty());
        assert!(!forget(&mut w, alice, hall), "forgot the same room twice");
    }

    #[test]
    fn forgetting_one_room_leaves_the_others_in_the_order_they_were_walked() {
        let (mut w, alice, hall) = scene();
        let gallery = grid::dig(&mut w, hall, Direction::North, "Gallery", Dbref::GOD).unwrap();
        mark(&mut w, alice, Dbref::LIMBO);
        mark(&mut w, alice, hall);
        mark(&mut w, alice, gallery);
        forget(&mut w, alice, hall);
        assert_eq!(of(&w, alice), vec![Dbref::LIMBO, gallery]);
    }

    #[test]
    fn a_player_cannot_write_their_own_map() {
        // The whole point of the `_` namespace. Somebody who could set this
        // could give themselves a map of rooms they have never seen.
        let (mut w, alice, _) = scene();
        assert!(w.set_attr(alice, ATTR, "0 1 2 3", Dbref::GOD).is_err());
    }
}
