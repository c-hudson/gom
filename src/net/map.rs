//! The map panel.
//!
//! The map is drawn from grid coordinates rather than by walking exits, so
//! rooms appear in the places they actually occupy. What it may draw is
//! limited by where the player has *been*: a room they have never entered is
//! not on their map, however close it is and however plainly its door is
//! visible from where they stand.
//!
//! That fog is the player's `_VISITED` set, kept by [`crate::db::visits`] and
//! written only by the server.

use serde::Serialize;
use serde_json::Value;

use crate::db::grid::{self, Coords, Direction};
use crate::db::object::{Dbref, ObjType};
use crate::db::visits;
use crate::db::world::World;
use crate::session::Presence;

/// One way out of a room, and whether it leads anywhere you have been.
///
/// The difference matters on a map: a path that stops because there is
/// nothing beyond it and a path that stops because *you* have not been beyond
/// it look the same drawn the same way, and only one of them is worth walking
/// down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Way {
    pub dir: &'static str,
    /// Whether the room on the other side is one this player has been to.
    pub known: bool,
}

/// One square of the map.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cell {
    /// Offset from the player, in grid squares. East and north are positive.
    pub dx: i64,
    pub dy: i64,
    pub dbref: i64,
    pub name: String,
    /// True for the square the player is standing on.
    pub here: bool,
    /// Directions this room has ways out in, so the page can draw the links.
    pub exits: Vec<Way>,
    /// Whether there is a room this player has been to directly above or below
    /// this one.
    ///
    /// Planes are independent grids — rooms only ever connect within one — so
    /// a floor above is not reachable by walking north. Saying it is there is
    /// the whole of what the map can usefully do about it: there is a
    /// staircase somewhere, and this is which square it is over.
    pub up: bool,
    pub down: bool,
    /// How many people are standing here, for the square underfoot.
    ///
    /// Only for that one square, and deliberately. The server knows who is in
    /// every room on the map; saying so would turn a map of where you have
    /// *been* into a live report of where everybody *is*, which is a different
    /// thing and not one anybody asked for. Where you are standing you can see
    /// for yourself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<usize>,
}

/// The map around a player.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MapView {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub radius: i32,
    /// Squares the player has been to, within the radius.
    pub cells: Vec<Cell>,
    /// Directions that can actually be walked from here. The page draws a
    /// button for each, and for no others.
    pub buttons: Vec<&'static str>,
    /// Whether there is anywhere left to zoom in the two directions.
    ///
    /// Sent rather than worked out from the radius, so that how far a map goes
    /// is written down once. The page used to hold both ends of the range and
    /// compare them itself, which is the sort of copy that is right until the
    /// day one of them is changed.
    pub can_closer: bool,
    pub can_further: bool,
}

/// The closest and furthest a map may be zoomed.
///
/// The panel is a fixed width, so the radius is the *only* thing that decides
/// how big a room is drawn: fewer squares across the same space is a bigger
/// room. Three squares is as close as it goes and eleven as far — beyond that
/// a room is a few pixels and there is nothing to see in it, which is not a
/// map, it is a texture.
pub const CLOSEST: i32 = 1;
pub const FURTHEST: i32 = 5;

/// How far this character's map reaches.
///
/// Theirs if they have said, and the server's setting if they have not — so
/// zooming is a thing one person does to their own map rather than a thing
/// anybody does to everybody's.
pub fn radius_for(world: &World, who: Dbref, configured: i32) -> i32 {
    world
        .attr_value(who, "_MAP_RADIUS")
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(configured)
        .clamp(CLOSEST, FURTHEST)
}

/// How many people are standing in a room and on a socket.
///
/// Counted over the room's *contents*, which is what makes it a count of
/// people rather than of connections: somebody logged in twice is one
/// character standing in one room, and appears once here however many windows
/// they have open. Counting sessions instead would have said two.
///
/// Only those actually connected. A character whose player has gone home is
/// still standing there as far as the database is concerned, and a map that
/// counted them would report a crowd in an empty room.
///
/// Immediate contents, because somebody inside a box in here is in the box.
fn people_in(world: &World, presence: &Presence, room: Dbref) -> usize {
    world
        .get(room)
        .map(|r| {
            r.contents
                .iter()
                .filter(|id| world.is_type(**id, ObjType::Player))
                .filter(|id| presence.is_connected(**id))
                .count()
        })
        .unwrap_or(0)
}

/// Which ways out a room has, in a fixed order.
fn exits_of(world: &World, room: Dbref) -> Vec<&'static str> {
    Direction::ALL
        .into_iter()
        .filter(|dir| {
            grid::exit_in_direction(world, room, *dir)
                .and_then(|e| world.get(e))
                .is_some_and(|e| !e.has_flag("DARK"))
        })
        .map(Direction::name)
        .collect()
}

/// Which ways out a room has, and which of them lead anywhere you have been.
fn ways_of(
    world: &World,
    room: Dbref,
    visited: &[Dbref],
    here: Dbref,
) -> Vec<Way> {
    Direction::ALL
        .into_iter()
        .filter_map(|dir| {
            let exit = grid::exit_in_direction(world, room, dir)?;
            if world.get(exit)?.has_flag("DARK") {
                return None;
            }
            // Where it goes, if it goes anywhere at all. An exit with no
            // destination is a way out that is still a way out — it is drawn,
            // and it is drawn as leading nowhere you know.
            let beyond = world.get(exit).map(|e| e.destination);
            let known = beyond.is_some_and(|to| to == here || visited.contains(&to));
            Some(Way {
                dir: dir.name(),
                known,
            })
        })
        .collect()
}

/// Build the map a player should see.
/// The room something is in, however deep inside other things it is.
///
/// Bounded by the object count: a corrupt store could otherwise cycle here for
/// ever, and this runs on every command.
fn enclosing_room(world: &World, mut at: Dbref) -> Option<Dbref> {
    for _ in 0..world.len().max(1) {
        let object = world.get(at)?;
        if object.otype == ObjType::Room {
            return Some(at);
        }
        at = object.location;
    }
    None
}

pub fn map_view(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    radius: i32,
) -> Option<MapView> {
    let here = world.get(viewer)?.location;
    // Somebody inside a thing is still somewhere on the map: where the thing
    // is. Walking up rather than giving up, because giving up leaves the map
    // frozen on the last room they stood in — `push_views` skips a `None`.
    let here = enclosing_room(world, here)?;
    let centre = grid::coords(world, here)?;

    // An off-grid room is not anywhere, so there is no map to draw around it.
    if !centre.is_on_grid() {
        return Some(MapView {
            kind: "map",
            radius,
            cells: Vec::new(),
            buttons: exits_of(world, here),
            can_closer: radius > CLOSEST,
            can_further: radius < FURTHEST,
        });
    }

    let visited = visits::of(world, viewer);

    // Every room this player has been to on the floor above and the floor
    // below, by where it sits. Gathered once rather than looked up per square:
    // this runs on every command, and a scan of the whole store for each of
    // forty-nine squares is a scan too many.
    //
    // Only rooms they have been to. A staircase to somewhere nobody has been
    // is not something a map of where you have been should be pointing at.
    let mut stacked: std::collections::HashSet<(i64, i64, i64)> =
        std::collections::HashSet::new();
    for room in world.iter().filter(|o| o.otype == ObjType::Room) {
        if !visited.contains(&room.id) {
            continue;
        }
        let Some(at) = grid::coords(world, room.id) else {
            continue;
        };
        if !at.is_on_grid() || (at.plane - centre.plane).abs() != 1 {
            continue;
        }
        stacked.insert((at.x, at.y, at.plane));
    }

    let mut cells: Vec<Cell> = world
        .iter()
        .filter(|o| o.otype == ObjType::Room)
        .filter_map(|room| {
            let at = grid::coords(world, room.id)?;
            if at.plane != centre.plane {
                return None;
            }
            let dx = at.x - centre.x;
            let dy = at.y - centre.y;
            if dx.abs() > radius as i64 || dy.abs() > radius as i64 {
                return None;
            }
            // The square underfoot is always drawn — you can hardly be
            // somewhere you have not been — and everywhere else must have
            // been walked into first.
            let known = room.id == here || visited.contains(&room.id);
            if !known {
                return None;
            }
            let underfoot = room.id == here;
            Some(Cell {
                dx,
                dy,
                dbref: room.id.as_i64(),
                name: room.name.clone(),
                here: underfoot,
                exits: ways_of(world, room.id, &visited, here),
                up: stacked.contains(&(at.x, at.y, at.plane + 1)),
                down: stacked.contains(&(at.x, at.y, at.plane - 1)),
                people: underfoot.then(|| people_in(world, presence, room.id)),
            })
        })
        .collect();

    // Ordered so the page can draw them without sorting, and so two identical
    // maps hash identically and are not resent.
    cells.sort_by_key(|c| (c.dy, c.dx));

    Some(MapView {
        kind: "map",
        radius,
        cells,
        buttons: exits_of(world, here),
        can_closer: radius > CLOSEST,
        can_further: radius < FURTHEST,
    })
}

pub fn map_event(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    radius: i32,
) -> Option<Value> {
    serde_json::to_value(map_view(world, presence, viewer, radius)?).ok()
}

/// Where the map centre sits in the world, for tests and diagnostics.
#[allow(dead_code)]
pub fn centre_of(world: &World, viewer: Dbref) -> Option<Coords> {
    let here = world.get(viewer)?.location;
    grid::coords(world, here)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Ctx, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::session::Presence;

    /// Limbo with a corridor of rooms north and one east, and Alice in Limbo.
    fn scene() -> (World, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let a = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        grid::dig(&mut w, a, Direction::North, "Gallery", Dbref::GOD).unwrap();
        grid::dig(&mut w, Dbref::LIMBO, Direction::East, "Solar", Dbref::GOD).unwrap();

        crate::perm::profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, alice, &["builder".into()]).unwrap();
        w.set_home(alice, Dbref::LIMBO).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        visits::mark(&mut w, alice, Dbref::LIMBO);
        (w, alice)
    }

    fn walk(world: &mut World, who: Dbref, line: &str) {
        let presence = Presence::new();
        let mut ctx = Ctx::new(world, &presence, who);
        dispatch(&mut ctx, crate::cmd::commands(), line);
    }

    fn names(view: &MapView) -> Vec<&str> {
        view.cells.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn the_map_starts_showing_only_where_you_are() {
        let (w, alice) = scene();
        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        assert_eq!(names(&v), vec!["Limbo"]);
        assert!(v.cells[0].here);
        assert_eq!((v.cells[0].dx, v.cells[0].dy), (0, 0));
    }

    #[test]
    fn a_room_you_have_never_entered_is_not_on_the_map() {
        // Its door is in plain sight from Limbo, and it still does not appear.
        let (w, alice) = scene();
        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        assert!(!names(&v).contains(&"Hall"), "{:?}", names(&v));
        assert!(!names(&v).contains(&"Solar"), "{:?}", names(&v));
    }

    #[test]
    fn walking_into_a_room_puts_it_on_the_map_for_good() {
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");
        walk(&mut w, alice, "south");

        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let mut found = names(&v);
        found.sort();
        assert_eq!(found, vec!["Hall", "Limbo"]);
        // Back in Limbo, so that is the square underfoot.
        assert!(v.cells.iter().find(|c| c.name == "Limbo").unwrap().here);
        // And the Hall sits one square north of it.
        let hall = v.cells.iter().find(|c| c.name == "Hall").unwrap();
        assert_eq!((hall.dx, hall.dy), (0, 1));
    }

    #[test]
    fn offsets_place_rooms_where_they_actually_are() {
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");
        walk(&mut w, alice, "north");
        walk(&mut w, alice, "south");
        walk(&mut w, alice, "south");
        walk(&mut w, alice, "east");
        walk(&mut w, alice, "west");

        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let at = |name: &str| {
            let c = v.cells.iter().find(|c| c.name == name).unwrap();
            (c.dx, c.dy)
        };
        assert_eq!(at("Limbo"), (0, 0));
        assert_eq!(at("Hall"), (0, 1));
        assert_eq!(at("Gallery"), (0, 2));
        assert_eq!(at("Solar"), (1, 0));
    }

    #[test]
    fn the_map_recentres_as_you_move() {
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");

        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        // Standing in the Hall now, so Limbo is the square to the south.
        let limbo = v.cells.iter().find(|c| c.name == "Limbo").unwrap();
        assert_eq!((limbo.dx, limbo.dy), (0, -1));
        assert!(v.cells.iter().find(|c| c.name == "Hall").unwrap().here);
    }

    #[test]
    fn rooms_beyond_the_radius_are_left_off() {
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");
        walk(&mut w, alice, "north");
        walk(&mut w, alice, "south");
        walk(&mut w, alice, "south");

        // Everything is known, but a radius of 1 only reaches one square out.
        assert_eq!(map_view(&w, &Presence::new(), alice, 3).unwrap().cells.len(), 3);
        let near = map_view(&w, &Presence::new(), alice, 1).unwrap();
        assert!(!names(&near).contains(&"Gallery"), "{:?}", names(&near));
        assert_eq!(near.cells.len(), 2);
    }

    #[test]
    fn buttons_appear_only_for_ways_that_exist() {
        let (w, alice) = scene();
        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        // Limbo was dug north and east, and nothing else.
        assert_eq!(v.buttons, vec!["north", "east"]);
    }

    #[test]
    fn buttons_follow_you_from_room_to_room() {
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");
        // The Hall leads back south and onward north.
        assert_eq!(map_view(&w, &Presence::new(), alice, 3).unwrap().buttons, vec!["north", "south"]);
    }

    #[test]
    fn a_hidden_door_gets_no_button() {
        let (mut w, alice) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        let mut flags = w.get(exit).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(exit, flags).unwrap();

        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        assert_eq!(v.buttons, vec!["east"]);
    }

    #[test]
    fn each_cell_carries_the_links_the_page_draws() {
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");
        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let hall = v.cells.iter().find(|c| c.name == "Hall").unwrap();
        let dirs: Vec<&str> = hall.exits.iter().map(|w| w.dir).collect();
        assert_eq!(dirs, vec!["north", "south"]);

        // And whether each one leads anywhere this player has been. She walked
        // north *into* the Hall, so the way she came is the one going back
        // south to Limbo; the Gallery beyond the north door she has never
        // seen, and a path to it should not look like a path to anywhere.
        let north = hall.exits.iter().find(|w| w.dir == "north").unwrap();
        let south = hall.exits.iter().find(|w| w.dir == "south").unwrap();
        assert!(south.known, "the way she came is not marked as known");
        assert!(!north.known, "a room she has never entered is marked as known");
    }

    #[test]
    fn a_map_reaches_as_far_as_its_owner_says() {
        // Zooming is a thing one person does to their own map. The server's
        // setting is what somebody gets until they say otherwise.
        let (mut w, alice) = scene();
        assert_eq!(radius_for(&w, alice, 3), 3, "the setting is not the default");

        w.set_attr_internal(alice, "_MAP_RADIUS", "1").unwrap();
        assert_eq!(radius_for(&w, alice, 3), 1);

        // Clamped rather than believed. The attribute is internal, so only
        // this server writes it — but a number that got in some other way must
        // not draw a map eight hundred squares across.
        w.set_attr_internal(alice, "_MAP_RADIUS", "500").unwrap();
        assert_eq!(radius_for(&w, alice, 3), FURTHEST);
        w.set_attr_internal(alice, "_MAP_RADIUS", "-9").unwrap();
        assert_eq!(radius_for(&w, alice, 3), CLOSEST);
        w.set_attr_internal(alice, "_MAP_RADIUS", "not a number").unwrap();
        assert_eq!(radius_for(&w, alice, 3), 3, "nonsense should fall back");
    }

    #[test]
    fn the_map_says_whether_there_is_any_zoom_left() {
        // Rather than sending the radius and leaving the page to hold both
        // ends of the range and work it out — which was two numbers written
        // down in a second place, right up until one of them changed.
        let (mut w, alice) = scene();
        let p = Presence::new();

        let middle = map_view(&w, &p, alice, 3).unwrap();
        assert!(middle.can_closer && middle.can_further);

        let closest = map_view(&w, &p, alice, CLOSEST).unwrap();
        assert!(!closest.can_closer, "it says you can zoom past the end");
        assert!(closest.can_further);

        let furthest = map_view(&w, &p, alice, FURTHEST).unwrap();
        assert!(furthest.can_closer);
        assert!(!furthest.can_further, "it says you can zoom past the end");

        // And a viewer who is nowhere gets the same answer, because the
        // buttons are drawn for them too.
        w.move_to(alice, Dbref::NOTHING).unwrap();
        assert!(map_view(&w, &p, alice, CLOSEST).is_none());
    }

    #[test]
    fn zooming_changes_how_much_is_drawn_and_nothing_else() {
        // The panel is a fixed width, so fewer squares across it is a bigger
        // room — which is the whole of what zooming can mean here.
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");

        let far = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let near = map_view(&w, &Presence::new(), alice, 1).unwrap();
        assert_eq!(far.radius, 3);
        assert_eq!(near.radius, 1);
        assert!(
            near.cells.len() <= far.cells.len(),
            "zooming in showed more ground rather than less"
        );
        // And the square underfoot is on both, whichever way it is zoomed.
        assert!(near.cells.iter().any(|c| c.here));
        assert!(far.cells.iter().any(|c| c.here));
    }

    #[test]
    fn the_count_is_of_people_here_and_awake_not_of_connections() {
        // Reported as a five where three were connected. It counted everybody
        // standing in the room whether or not anybody was at the keyboard, so
        // characters left behind by people who had gone home were counted as a
        // crowd.
        //
        // And it counts the room's *contents*, which is what keeps somebody
        // logged in twice from being two: they are one character standing in
        // one room however many windows they have open. Counting sessions
        // would have said two.
        let (mut w, alice) = scene();
        let here = w.get(alice).unwrap().location;

        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, here).unwrap();
        let asleep = w.create(ObjType::Player, "Carol", Dbref::GOD).unwrap();
        w.move_to(asleep, here).unwrap();

        let mut presence = Presence::new();
        presence.connect(alice, "10.0.0.1");
        // Twice. One person, two windows.
        presence.connect(bob, "10.0.0.2");
        presence.connect(bob, "10.0.0.3");
        // Carol is standing there and nobody is at the keyboard.

        let v = map_view(&w, &presence, alice, 3).unwrap();
        let underfoot = v.cells.iter().find(|c| c.here).unwrap();
        assert_eq!(
            underfoot.people,
            Some(2),
            "a second window counted as a second person, or somebody asleep was counted"
        );
    }

    #[test]
    fn a_floor_above_is_said_to_be_there_rather_than_drawn() {
        // Planes are independent grids — rooms only ever connect within one —
        // so a floor above is not reachable by walking north. Saying it is
        // there is the whole of what a flat map can usefully do about it.
        let (mut w, alice) = scene();
        let here = w.get(alice).unwrap().location;
        let under = grid::coords(&w, here).unwrap();

        let attic = w.create(ObjType::Room, "Attic", Dbref::GOD).unwrap();
        grid::set_coords(
            &mut w,
            attic,
            Coords {
                x: under.x,
                y: under.y,
                plane: under.plane + 1,
            },
        )
        .unwrap();

        // Not yet: a staircase to somewhere nobody has been is not something a
        // map of where you *have* been should be pointing at.
        let before = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let square = before.cells.iter().find(|c| c.here).unwrap();
        assert!(!square.up, "a room nobody has been to is already on the map");

        visits::mark(&mut w, alice, attic);
        let after = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let square = after.cells.iter().find(|c| c.here).unwrap();
        assert!(square.up, "the floor above is not marked");
        assert!(!square.down, "there is nothing below, and it says there is");
    }

    #[test]
    fn another_plane_is_a_different_map() {
        let (mut w, alice) = scene();
        let upstairs = w.create(ObjType::Room, "Upstairs", Dbref::GOD).unwrap();
        grid::set_coords(&mut w, upstairs, Coords { x: 0, y: 0, plane: 1 }).unwrap();
        visits::mark(&mut w, alice, upstairs);

        // Visited, at the same x and y, and still not on this plane's map.
        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        assert!(!names(&v).contains(&"Upstairs"), "{:?}", names(&v));
    }

    #[test]
    fn cells_come_back_in_a_stable_order() {
        // Two identical maps must serialize identically, or the change
        // detection would resend them forever.
        let (mut w, alice) = scene();
        walk(&mut w, alice, "north");
        walk(&mut w, alice, "south");
        walk(&mut w, alice, "east");
        walk(&mut w, alice, "west");
        let a = map_view(&w, &Presence::new(), alice, 3).unwrap();
        let b = map_view(&w, &Presence::new(), alice, 3).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }

    #[test]
    fn an_off_grid_room_has_no_map_but_still_has_buttons() {
        let (mut w, alice) = scene();
        w.move_to(alice, Dbref::MASTER).unwrap();
        let v = map_view(&w, &Presence::new(), alice, 3).unwrap();
        assert!(v.cells.is_empty());
        assert!(v.buttons.is_empty());
    }

    #[test]
    fn a_viewer_who_is_nowhere_has_no_map() {
        let (mut w, alice) = scene();
        w.move_to(alice, Dbref::NOTHING).unwrap();
        assert!(map_view(&w, &Presence::new(), alice, 3).is_none());
    }

    #[test]
    fn the_map_serializes_with_the_type_the_page_switches_on() {
        let (w, alice) = scene();
        let event = map_event(&w, &Presence::new(), alice, 3).unwrap();
        assert_eq!(event["type"], "map");
        assert_eq!(event["radius"], 3);
        assert!(event["cells"].is_array());
        assert!(event["buttons"].is_array());
    }

    #[test]
    fn somebody_inside_a_thing_gets_the_map_of_where_the_thing_is() {
        // Otherwise the map freezes on the last room they stood in, because
        // `push_views` skips a `None`.
        let (mut w, alice) = scene();
        let cart = w.create(ObjType::Thing, "Cart", Dbref::GOD).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();
        w.move_to(alice, cart).unwrap();

        let view = map_view(&w, &Presence::new(), alice, 3).expect("a cart in a room is on the map");
        let here = view
            .cells
            .iter()
            .find(|c| c.here)
            .expect("the room the cart is in should be marked as where you are");
        assert_eq!(here.dbref, Dbref::LIMBO.as_i64());
    }

    #[test]
    fn a_thing_inside_a_thing_still_finds_its_room() {
        let (mut w, alice) = scene();
        let cart = w.create(ObjType::Thing, "Cart", Dbref::GOD).unwrap();
        let crate_ = w.create(ObjType::Thing, "Crate", Dbref::GOD).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();
        w.move_to(crate_, cart).unwrap();
        w.move_to(alice, crate_).unwrap();

        assert!(map_view(&w, &Presence::new(), alice, 3).is_some());
    }
}
