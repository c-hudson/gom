//! The room grid.
//!
//! Rooms sit at integer coordinates on a plane and connect to their four
//! neighbours. Two things follow from that, and this module is where both are
//! enforced:
//!
//! - **Coordinates are for layout, exits are for travel.** The map draws from
//!   coordinates; movement walks exits. Digging keeps the two consistent, and
//!   nothing else writes `_GX`/`_GY`/`_PLANE`.
//! - **Every grid exit answers to its cardinal direction.** An exit may be
//!   called anything its owner likes, but `north` and `n` are silently added
//!   back whenever it is named, so the grid stays navigable by direction.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use super::object::{Dbref, ObjType};
use super::world::{World, WorldError};

/// One of the four grid directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    North,
    South,
    East,
    West,
}

impl Direction {
    /// In map-drawing order: the two vertical, then the two horizontal.
    pub const ALL: [Direction; 4] = [
        Direction::North,
        Direction::South,
        Direction::East,
        Direction::West,
    ];

    /// The full name, which is also an exit's default name.
    pub fn name(self) -> &'static str {
        match self {
            Direction::North => "north",
            Direction::South => "south",
            Direction::East => "east",
            Direction::West => "west",
        }
    }

    /// The direction as an exit is *named*, with a capital.
    ///
    /// Separate from [`Self::name`] on purpose, and the two must not be merged.
    /// `name` is the word on the wire — the map sends it, and the page builds
    /// a class out of it — so it is lowercase and has to stay lowercase.
    /// This is a name somebody reads at the bottom of a room description,
    /// where "North" sits beside "Oak Door" and "north" does not.
    pub fn proper(self) -> &'static str {
        match self {
            Direction::North => "North",
            Direction::South => "South",
            Direction::East => "East",
            Direction::West => "West",
        }
    }

    /// The single-letter alias every grid exit also answers to.
    pub fn abbrev(self) -> &'static str {
        match self {
            Direction::North => "n",
            Direction::South => "s",
            Direction::East => "e",
            Direction::West => "w",
        }
    }

    pub fn opposite(self) -> Direction {
        match self {
            Direction::North => Direction::South,
            Direction::South => Direction::North,
            Direction::East => Direction::West,
            Direction::West => Direction::East,
        }
    }

    /// Column and row step. North increases `y`, east increases `x`.
    pub fn delta(self) -> (i64, i64) {
        match self {
            Direction::North => (0, 1),
            Direction::South => (0, -1),
            Direction::East => (1, 0),
            Direction::West => (-1, 0),
        }
    }

    /// Parse a direction from either of the names an exit answers to.
    pub fn parse(s: &str) -> Option<Direction> {
        let s = s.trim();
        Direction::ALL
            .into_iter()
            .find(|d| s.eq_ignore_ascii_case(d.name()) || s.eq_ignore_ascii_case(d.abbrev()))
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A room's position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Coords {
    pub x: i64,
    pub y: i64,
    /// Rooms only ever connect within a single plane, so a plane is an
    /// independent grid sharing one coordinate space.
    pub plane: i64,
}

impl Coords {
    pub const ORIGIN: Coords = Coords {
        x: 0,
        y: 0,
        plane: 0,
    };

    /// The plane reserved for rooms that are not places.
    ///
    /// The master room holds global shortcut objects rather than occupying a
    /// square, and nobody ever walks into it. Parking it here keeps it from
    /// squatting on the grid origin, where it would block digging and make
    /// `room_at` ambiguous.
    pub const OFFGRID_PLANE: i64 = i64::MIN;

    /// Off-grid rooms exist, but they are not anywhere.
    pub const OFFGRID: Coords = Coords {
        x: 0,
        y: 0,
        plane: Coords::OFFGRID_PLANE,
    };

    pub fn is_on_grid(self) -> bool {
        self.plane != Coords::OFFGRID_PLANE
    }

    pub fn step(self, dir: Direction) -> Coords {
        let (dx, dy) = dir.delta();
        Coords {
            x: self.x + dx,
            y: self.y + dy,
            plane: self.plane,
        }
    }
}

impl fmt::Display for Coords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}) on plane {}", self.x, self.y, self.plane)
    }
}

/// Why a grid operation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridError {
    NotARoom(Dbref),
    /// Another room already stands there.
    Occupied { at: Coords, existing: Dbref },
    /// That room already has an exit that way.
    AlreadyLinked { room: Dbref, dir: Direction },
    /// The exit answers to no cardinal direction, so there is nothing to enforce.
    NoDirection(Dbref),
    /// The room is not a place on the grid, so nothing can be dug from it.
    OffGrid(Dbref),
    World(WorldError),
}

impl fmt::Display for GridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GridError::NotARoom(d) => write!(f, "{d} is not a room."),
            GridError::Occupied { at, existing } => {
                write!(f, "There is already a room at {at}: {existing}.")
            }
            GridError::AlreadyLinked { room, dir } => {
                write!(f, "{room} already has an exit leading {dir}.")
            }
            GridError::NoDirection(d) => {
                write!(f, "{d} does not lead in any cardinal direction.")
            }
            GridError::OffGrid(d) => write!(f, "{d} is not a place on the grid."),
            GridError::World(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for GridError {}

impl From<WorldError> for GridError {
    fn from(e: WorldError) -> Self {
        GridError::World(e)
    }
}

type Result<T> = std::result::Result<T, GridError>;

// ---- Coordinates -----------------------------------------------------------

fn read_coord(world: &World, room: Dbref, name: &str) -> i64 {
    world
        .attr_value(room, name)
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Where a room sits, or `None` if it is not a room.
pub fn coords(world: &World, room: Dbref) -> Option<Coords> {
    if !world.is_type(room, ObjType::Room) {
        return None;
    }
    Some(Coords {
        x: read_coord(world, room, "_GX"),
        y: read_coord(world, room, "_GY"),
        plane: read_coord(world, room, "_PLANE"),
    })
}

/// Place a room. Coordinates are server-maintained, so this writes through the
/// internal attribute path and is not reachable from any command.
pub fn set_coords(world: &mut World, room: Dbref, c: Coords) -> Result<()> {
    if !world.is_type(room, ObjType::Room) {
        return Err(GridError::NotARoom(room));
    }
    world.set_attr_internal(room, "_GX", c.x.to_string())?;
    world.set_attr_internal(room, "_GY", c.y.to_string())?;
    world.set_attr_internal(room, "_PLANE", c.plane.to_string())?;
    Ok(())
}

/// The room at a position, if any.
///
/// A scan rather than an index. It runs once per dig — travel and map drawing
/// both walk exits instead — so the cost stays off the hot paths.
///
/// Off-grid rooms are never returned: they are not anywhere.
pub fn room_at(world: &World, c: Coords) -> Option<Dbref> {
    if !c.is_on_grid() {
        return None;
    }
    world
        .iter()
        .filter(|o| o.otype == ObjType::Room)
        .find(|o| coords(world, o.id) == Some(c))
        .map(|o| o.id)
}

// ---- Exits -----------------------------------------------------------------

/// The direction an exit leads, taken from the names it answers to.
pub fn direction_of(world: &World, exit: Dbref) -> Option<Direction> {
    let obj = world.get(exit)?;
    if obj.otype != ObjType::Exit {
        return None;
    }
    obj.all_names().find_map(Direction::parse)
}

/// The exit leading out of `room` in `dir`, if there is one.
pub fn exit_in_direction(world: &World, room: Dbref, dir: Direction) -> Option<Dbref> {
    let obj = world.get(room)?;
    obj.exits
        .iter()
        .copied()
        .find(|e| direction_of(world, *e) == Some(dir))
}

/// The room each direction leads to from here. Consumed by the map in step 3.7.
#[allow(dead_code)]
pub fn neighbours(world: &World, room: Dbref) -> Vec<(Direction, Dbref)> {
    Direction::ALL
        .into_iter()
        .filter_map(|dir| {
            let exit = exit_in_direction(world, room, dir)?;
            let dest = world.get(exit)?.destination;
            world.exists(dest).then_some((dir, dest))
        })
        .collect()
}

/// The exits to take to walk from one room to another, if there is a way.
///
/// Breadth-first, so what comes back is one of the shortest ways rather than
/// the first one stumbled on — somebody who asked to be taken somewhere did
/// not ask for the scenic route.
///
/// **Only through rooms in `known`.** The map draws the rooms somebody has
/// walked into and nothing else, so being taken through a room they have never
/// seen would be the map answering a question with knowledge it does not admit
/// to having. The destination must be known too; the start need not be, since
/// standing somewhere is knowing about it.
///
/// **Never through a hidden door.** A `DARK` exit gets no button on the map
/// (see `net::map`) and it gets no route through it either. A door somebody
/// has not found is not a door they can be walked through.
///
/// `passable` says which doors the walker may go through — a locked one is
/// no way through for them, and a walk planned through it would stop there.
///
/// `None` means there is no way. An empty `Vec` means they are already there.
pub fn route(
    world: &World,
    from: Dbref,
    to: Dbref,
    known: &[Dbref],
    passable: &dyn Fn(Dbref) -> bool,
) -> Option<Vec<Dbref>> {
    if from == to {
        return Some(Vec::new());
    }
    if !world.is_type(to, ObjType::Room) || !known.contains(&to) {
        return None;
    }

    // The exit taken to reach each room, and where it was taken from, so the
    // way back can be walked once the destination is found.
    let mut came_by: HashMap<Dbref, (Dbref, Dbref)> = HashMap::new();
    let mut queue: VecDeque<Dbref> = VecDeque::new();
    queue.push_back(from);

    while let Some(here) = queue.pop_front() {
        for dir in Direction::ALL {
            let Some(exit) = exit_in_direction(world, here, dir) else {
                continue;
            };
            let Some(door) = world.get(exit) else { continue };
            if door.has_flag("DARK") || !passable(exit) {
                continue;
            }
            let next = door.destination;
            if next == from || came_by.contains_key(&next) {
                continue;
            }
            if !world.is_type(next, ObjType::Room) {
                continue;
            }
            // The far side has to be somewhere they have been — except that
            // the destination itself was checked above, and is by definition.
            if !known.contains(&next) {
                continue;
            }
            came_by.insert(next, (here, exit));
            if next == to {
                let mut way = Vec::new();
                let mut at = to;
                while at != from {
                    let (before, exit) = came_by[&at];
                    way.push(exit);
                    at = before;
                }
                way.reverse();
                return Some(way);
            }
            queue.push_back(next);
        }
    }
    None
}

/// Give every exit in the world a capital letter to start with.
///
/// Run at every boot, like the other passes that catch a world up with what
/// the server has since decided — seeding profiles, filling in attributes
/// added to the registry. A world dug before exits were named this way has
/// hundreds of doors called `north`, and they are read in a list at the foot
/// of every room description where the lower case is the odd one out.
///
/// Only the first letter, and only when it is not already a capital. `oak
/// door` becomes `Oak door` and not `Oak Door`: what somebody typed after the
/// first letter is theirs, and a pass that tidied their capitals for them
/// would be a pass that argued with them every time the server started.
///
/// Nothing else changes. Typing is matched without regard to case
/// ([`Object::matches_name`]), so `north` still opens the north door, and the
/// cardinal aliases are untouched.
pub fn capitalise_exits(world: &mut World) -> usize {
    let wanted: Vec<(Dbref, String)> = world
        .iter()
        .filter(|o| o.otype == ObjType::Exit)
        .filter_map(|o| {
            let mut letters = o.name.chars();
            let first = letters.next()?;
            if !first.is_lowercase() {
                return None;
            }
            let capital: String = first.to_uppercase().chain(letters).collect();
            Some((o.id, capital))
        })
        .collect();

    let changed = wanted.len();
    for (exit, name) in wanted {
        let _ = world.set_name(exit, name);
    }
    changed
}

/// Add the cardinal aliases an exit must answer to, if they are missing.
///
/// This is the whole grid-navigability rule, and it is deliberately a pure
/// function so that every caller — creation and renaming alike — gets the same
/// answer. Naming an exit `Oak Door;door` leading north yields
/// `Oak Door;door;north;n`. Nothing is ever removed, and the caller's own
/// ordering is preserved.
pub fn normalize_exit_aliases(name: &str, aliases: &[String], dir: Direction) -> Vec<String> {
    let mut out = aliases.to_vec();
    for required in [dir.name(), dir.abbrev()] {
        let already = name.eq_ignore_ascii_case(required)
            || out.iter().any(|a| a.eq_ignore_ascii_case(required));
        if !already {
            out.push(required.to_string());
        }
    }
    out
}

/// Rename an exit, silently restoring the cardinal aliases its direction requires.
///
/// The direction is taken from what the exit currently answers to, so renaming
/// can never strand a grid exit that no longer responds to `north`.
pub fn rename_exit(
    world: &mut World,
    exit: Dbref,
    name: &str,
    aliases: Vec<String>,
) -> Result<()> {
    let dir = direction_of(world, exit).ok_or(GridError::NoDirection(exit))?;
    let aliases = normalize_exit_aliases(name, &aliases, dir);
    world.set_name(exit, name)?;
    world.set_aliases(exit, aliases)?;
    Ok(())
}

/// Create a one-way exit from `from` to `to`, leading `dir`.
pub fn open_exit(
    world: &mut World,
    from: Dbref,
    to: Dbref,
    dir: Direction,
    owner: Dbref,
) -> Result<Dbref> {
    if !world.is_type(from, ObjType::Room) {
        return Err(GridError::NotARoom(from));
    }
    if exit_in_direction(world, from, dir).is_some() {
        return Err(GridError::AlreadyLinked { room: from, dir });
    }

    let exit = world.create(ObjType::Exit, dir.proper(), owner)?;
    world.set_aliases(exit, vec![dir.abbrev().to_string()])?;
    world.move_to(exit, from)?;
    world.set_destination(exit, to)?;
    Ok(exit)
}

/// Link two existing rooms in both directions.
pub fn link(
    world: &mut World,
    from: Dbref,
    to: Dbref,
    dir: Direction,
    owner: Dbref,
) -> Result<(Dbref, Dbref)> {
    if !world.is_type(to, ObjType::Room) {
        return Err(GridError::NotARoom(to));
    }
    // Check both ends before creating either, so a refusal leaves no half link.
    if exit_in_direction(world, from, dir).is_some() {
        return Err(GridError::AlreadyLinked { room: from, dir });
    }
    if exit_in_direction(world, to, dir.opposite()).is_some() {
        return Err(GridError::AlreadyLinked {
            room: to,
            dir: dir.opposite(),
        });
    }

    let out = open_exit(world, from, to, dir, owner)?;
    let back = open_exit(world, to, from, dir.opposite(), owner)?;
    Ok((out, back))
}

/// Dig a new room one step from an existing one, linked both ways.
///
/// Refuses when a room already stands at the target coordinates or when `from`
/// already has an exit that way, and creates nothing in either case.
pub fn dig(
    world: &mut World,
    from: Dbref,
    dir: Direction,
    name: impl Into<String>,
    owner: Dbref,
) -> Result<Dbref> {
    let origin = coords(world, from).ok_or(GridError::NotARoom(from))?;
    if !origin.is_on_grid() {
        return Err(GridError::OffGrid(from));
    }
    let target = origin.step(dir);

    if let Some(existing) = room_at(world, target) {
        return Err(GridError::Occupied {
            at: target,
            existing,
        });
    }
    if exit_in_direction(world, from, dir).is_some() {
        return Err(GridError::AlreadyLinked { room: from, dir });
    }

    let room = world.create(ObjType::Room, name, owner)?;
    set_coords(world, room, target)?;
    super::background::assign_default(world, room);

    // Both exits, or neither: unwind the new room if linking fails.
    if let Err(e) = link(world, from, room, dir, owner) {
        let _ = world.destroy(room);
        return Err(e);
    }
    Ok(room)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dug_exit_is_named_with_a_capital() {
        let (w, _hall, _) = corridor();
        let door = exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        assert_eq!(w.get(door).unwrap().name, "North");
    }

    #[test]
    fn a_capital_does_not_stop_anybody_typing_it_in_lower_case() {
        // The whole reason this is safe to change. Names are matched without
        // regard to case, and the single letter is still an alias.
        let (w, _hall, _) = corridor();
        let door = w.get(exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap()).unwrap();
        for typed in ["north", "North", "NORTH", "n", "N"] {
            assert!(door.matches_name(typed), "{typed:?} no longer opens the door");
        }
    }

    #[test]
    fn a_world_dug_before_this_gets_its_capitals_at_the_next_start() {
        let (mut w, hall, _) = corridor();
        // Put them back the way an older server would have left them.
        for room in [Dbref::LIMBO, hall] {
            for dir in Direction::ALL {
                if let Some(door) = exit_in_direction(&w, room, dir) {
                    w.set_name(door, dir.name()).unwrap();
                }
            }
        }
        assert!(capitalise_exits(&mut w) >= 2, "nothing was found to fix");
        let door = exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        assert_eq!(w.get(door).unwrap().name, "North");

        // Run at every boot, so running it twice must find nothing to do.
        assert_eq!(capitalise_exits(&mut w), 0, "it changes something every start");
    }

    #[test]
    fn only_the_first_letter_is_anybody_elses_business() {
        // `oak door` becomes `Oak door`, not `Oak Door`. What somebody typed
        // after the first letter is theirs, and a pass that tidied their
        // capitals would argue with them every time the server started.
        let (mut w, hall, _) = corridor();
        let door = exit_in_direction(&w, hall, Direction::South).unwrap();
        w.set_name(door, "oak door").unwrap();
        capitalise_exits(&mut w);
        assert_eq!(w.get(door).unwrap().name, "Oak door");
    }

    #[test]
    fn the_word_on_the_wire_is_still_lower_case() {
        // The map sends `north` and the page builds `map-way-north` out of it.
        // A capital there would be a road that stopped being drawn.
        for dir in Direction::ALL {
            assert_eq!(dir.name(), dir.name().to_lowercase());
            assert_ne!(dir.proper(), dir.name(), "{dir:?} lost its capital");
            assert!(dir.proper().eq_ignore_ascii_case(dir.name()));
        }
    }


    /// Limbo, a hall north of it, a gallery north of that.
    fn corridor() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let hall = dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let gallery = dig(&mut w, hall, Direction::North, "Gallery", Dbref::GOD).unwrap();
        (w, hall, gallery)
    }

    #[test]
    fn a_way_across_two_rooms_is_two_doors() {
        let (w, hall, gallery) = corridor();
        let known = vec![Dbref::LIMBO, hall, gallery];
        let way = route(&w, Dbref::LIMBO, gallery, &known, &|_| true).expect("no way to the gallery");
        assert_eq!(way.len(), 2, "the way is not two doors: {way:?}");
        // And each one is a door out of the room before it.
        assert_eq!(w.get(way[0]).unwrap().destination, hall);
        assert_eq!(w.get(way[1]).unwrap().destination, gallery);
    }

    #[test]
    fn being_there_already_is_no_distance_at_all() {
        let (w, hall, _) = corridor();
        assert_eq!(route(&w, hall, hall, &[hall], &|_| true), Some(Vec::new()));
    }

    #[test]
    fn there_is_no_way_through_a_room_nobody_has_been_to() {
        // The map draws where somebody has walked and nothing else. Being
        // taken through a room they have never seen would be the map answering
        // with knowledge it does not admit to having.
        let (w, _hall, gallery) = corridor();
        let known = vec![Dbref::LIMBO, gallery];
        assert_eq!(
            route(&w, Dbref::LIMBO, gallery, &known, &|_| true),
            None,
            "it routed through the hall, which has never been visited"
        );
    }

    #[test]
    fn there_is_no_way_to_a_room_nobody_has_been_to() {
        let (w, hall, gallery) = corridor();
        assert_eq!(route(&w, Dbref::LIMBO, gallery, &[Dbref::LIMBO, hall], &|_| true), None);
    }

    #[test]
    fn a_hidden_door_is_not_a_way_through() {
        // It gets no button on the map either. A door somebody has not found
        // is not a door they can be walked through.
        let (mut w, hall, gallery) = corridor();
        let known = vec![Dbref::LIMBO, hall, gallery];
        assert!(route(&w, Dbref::LIMBO, gallery, &known, &|_| true).is_some());

        let door = exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        let mut flags = w.get(door).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(door, flags).unwrap();
        assert_eq!(
            route(&w, Dbref::LIMBO, gallery, &known, &|_| true),
            None,
            "it walked through a door nobody can see"
        );
    }

    #[test]
    fn the_way_found_is_the_short_one() {
        // Two ways round a square: the answer should be the two-door one, not
        // whichever was stumbled on first.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let north = dig(&mut w, Dbref::LIMBO, Direction::North, "North", Dbref::GOD).unwrap();
        let east = dig(&mut w, Dbref::LIMBO, Direction::East, "East", Dbref::GOD).unwrap();
        let far = dig(&mut w, north, Direction::East, "Far", Dbref::GOD).unwrap();
        link(&mut w, east, far, Direction::North, Dbref::GOD).unwrap();
        let known = vec![Dbref::LIMBO, north, east, far];

        let way = route(&w, Dbref::LIMBO, far, &known, &|_| true).expect("no way round");
        assert_eq!(way.len(), 2, "it went the long way: {way:?}");
    }

    #[test]
    fn two_rooms_side_by_side_with_no_door_have_no_way_between_them() {
        // The map is drawn from coordinates, so two squares can be next to one
        // another on it with nothing joining them. That is the commonest
        // reason a double-click cannot take somebody anywhere.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let lonely = w.create(ObjType::Room, "Lonely", Dbref::GOD).unwrap();
        set_coords(&mut w, lonely, Coords { x: 1, y: 0, plane: 0 }).unwrap();
        assert_eq!(route(&w, Dbref::LIMBO, lonely, &[Dbref::LIMBO, lonely], &|_| true), None);
    }

    use crate::db::bootstrap::bootstrap;

    fn world() -> World {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        w
    }

    #[test]
    fn directions_are_symmetric() {
        for d in Direction::ALL {
            assert_eq!(d.opposite().opposite(), d);
            let (dx, dy) = d.delta();
            let (ox, oy) = d.opposite().delta();
            assert_eq!((dx + ox, dy + oy), (0, 0), "{d} and its opposite disagree");
        }
    }

    #[test]
    fn directions_parse_from_both_names() {
        for d in Direction::ALL {
            assert_eq!(Direction::parse(d.name()), Some(d));
            assert_eq!(Direction::parse(d.abbrev()), Some(d));
            assert_eq!(Direction::parse(&d.name().to_uppercase()), Some(d));
            assert_eq!(Direction::parse(&format!(" {} ", d.abbrev())), Some(d));
        }
        assert_eq!(Direction::parse("up"), None);
        assert_eq!(Direction::parse(""), None);
    }

    #[test]
    fn stepping_moves_one_square_and_stays_on_the_plane() {
        let c = Coords { x: 3, y: 4, plane: 2 };
        assert_eq!(c.step(Direction::North), Coords { x: 3, y: 5, plane: 2 });
        assert_eq!(c.step(Direction::South), Coords { x: 3, y: 3, plane: 2 });
        assert_eq!(c.step(Direction::East), Coords { x: 4, y: 4, plane: 2 });
        assert_eq!(c.step(Direction::West), Coords { x: 2, y: 4, plane: 2 });
        for d in Direction::ALL {
            assert_eq!(c.step(d).step(d.opposite()), c);
        }
    }

    #[test]
    fn a_fresh_room_sits_at_the_origin() {
        let w = world();
        assert_eq!(coords(&w, Dbref::LIMBO), Some(Coords::ORIGIN));
        // Only rooms have coordinates.
        assert_eq!(coords(&w, Dbref::GOD), None);
    }

    #[test]
    fn digging_links_both_ways_in_every_direction() {
        for dir in Direction::ALL {
            let mut w = world();
            let room = dig(&mut w, Dbref::LIMBO, dir, "Somewhere", Dbref::GOD).unwrap();

            // Forward.
            let out = exit_in_direction(&w, Dbref::LIMBO, dir)
                .unwrap_or_else(|| panic!("no exit {dir} from Limbo"));
            assert_eq!(w.get(out).unwrap().destination, room);

            // And back again.
            let back = exit_in_direction(&w, room, dir.opposite())
                .unwrap_or_else(|| panic!("no exit {} back", dir.opposite()));
            assert_eq!(w.get(back).unwrap().destination, Dbref::LIMBO);

            assert_eq!(coords(&w, room), Some(Coords::ORIGIN.step(dir)));
        }
    }

    #[test]
    fn dug_exits_answer_to_both_cardinal_names() {
        let mut w = world();
        dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let exit = exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        let e = w.get(exit).unwrap();
        assert!(e.matches_name("north"));
        assert!(e.matches_name("n"));
        assert!(e.matches_name("NORTH"));
    }

    #[test]
    fn digging_onto_an_occupied_square_is_refused_and_creates_nothing() {
        let mut w = world();
        // A loop: north, east, south, then west would land back on Limbo.
        let a = dig(&mut w, Dbref::LIMBO, Direction::North, "A", Dbref::GOD).unwrap();
        let b = dig(&mut w, a, Direction::East, "B", Dbref::GOD).unwrap();
        let c = dig(&mut w, b, Direction::South, "C", Dbref::GOD).unwrap();

        let before = w.len();
        let err = dig(&mut w, c, Direction::West, "Nope", Dbref::GOD).unwrap_err();
        assert!(
            matches!(err, GridError::Occupied { existing, .. } if existing == Dbref::LIMBO),
            "{err}"
        );
        assert_eq!(w.len(), before, "a refused dig left something behind");
        assert!(exit_in_direction(&w, c, Direction::West).is_none());
    }

    #[test]
    fn digging_twice_the_same_way_is_refused() {
        let mut w = world();
        dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        // The square north is taken, so this reports the occupancy first.
        let err = dig(&mut w, Dbref::LIMBO, Direction::North, "Again", Dbref::GOD).unwrap_err();
        assert!(matches!(err, GridError::Occupied { .. }), "{err}");
    }

    #[test]
    fn an_existing_exit_blocks_a_second_one_the_same_way() {
        let mut w = world();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        set_coords(&mut w, hall, Coords { x: 9, y: 9, plane: 0 }).unwrap();
        open_exit(&mut w, Dbref::LIMBO, hall, Direction::North, Dbref::GOD).unwrap();

        let err = open_exit(&mut w, Dbref::LIMBO, hall, Direction::North, Dbref::GOD).unwrap_err();
        assert!(matches!(err, GridError::AlreadyLinked { .. }), "{err}");
    }

    #[test]
    fn linking_refuses_before_creating_a_half_link() {
        let mut w = world();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        set_coords(&mut w, hall, Coords { x: 0, y: 1, plane: 0 }).unwrap();
        // Hall already has a south exit somewhere else.
        let other = w.create(ObjType::Room, "Other", Dbref::GOD).unwrap();
        open_exit(&mut w, hall, other, Direction::South, Dbref::GOD).unwrap();

        let before = w.len();
        let err = link(&mut w, Dbref::LIMBO, hall, Direction::North, Dbref::GOD).unwrap_err();
        assert!(matches!(err, GridError::AlreadyLinked { .. }), "{err}");
        // The forward exit must not have been created on its own.
        assert_eq!(w.len(), before);
        assert!(exit_in_direction(&w, Dbref::LIMBO, Direction::North).is_none());
    }

    #[test]
    fn planes_are_independent_grids() {
        let mut w = world();
        let upstairs = w.create(ObjType::Room, "Upstairs", Dbref::GOD).unwrap();
        // Same x and y as Limbo, different plane: not a collision.
        set_coords(&mut w, upstairs, Coords { x: 0, y: 0, plane: 1 }).unwrap();
        assert_eq!(room_at(&w, Coords::ORIGIN), Some(Dbref::LIMBO));
        assert_eq!(
            room_at(&w, Coords { x: 0, y: 0, plane: 1 }),
            Some(upstairs)
        );

        // Digging from each stays on its own plane.
        let a = dig(&mut w, Dbref::LIMBO, Direction::North, "A", Dbref::GOD).unwrap();
        let b = dig(&mut w, upstairs, Direction::North, "B", Dbref::GOD).unwrap();
        assert_eq!(coords(&w, a).unwrap().plane, 0);
        assert_eq!(coords(&w, b).unwrap().plane, 1);
        assert_ne!(a, b);
    }

    // ---- The cardinal alias invariant ----

    #[test]
    fn naming_an_exit_silently_adds_its_cardinal_aliases() {
        let aliases = vec!["door".to_string(), "oak".to_string()];
        let out = normalize_exit_aliases("Oak Door", &aliases, Direction::North);
        assert_eq!(out, vec!["door", "oak", "north", "n"]);
    }

    #[test]
    fn cardinal_aliases_are_never_duplicated() {
        let aliases = vec!["N".to_string(), "door".to_string()];
        let out = normalize_exit_aliases("North", &aliases, Direction::North);
        // "north" is already the name and "n" is already an alias, case aside.
        assert_eq!(out, vec!["N", "door"]);
    }

    #[test]
    fn normalizing_never_removes_what_the_owner_chose() {
        let aliases = vec!["gate".to_string(), "portcullis".to_string()];
        let out = normalize_exit_aliases("Gate", &aliases, Direction::West);
        assert!(out.starts_with(&["gate".to_string(), "portcullis".to_string()]));
        assert!(out.contains(&"west".to_string()));
        assert!(out.contains(&"w".to_string()));
    }

    #[test]
    fn renaming_a_grid_exit_keeps_it_navigable_by_direction() {
        let mut w = world();
        dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let exit = exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();

        // Rename it to something with no cardinal in sight.
        rename_exit(&mut w, exit, "Oak Door", vec!["door".to_string()]).unwrap();

        let e = w.get(exit).unwrap();
        assert_eq!(e.name, "Oak Door");
        assert!(e.matches_name("door"));
        // The grid constraint reasserted itself.
        assert!(e.matches_name("north"), "lost its cardinal name");
        assert!(e.matches_name("n"), "lost its abbreviation");
        assert_eq!(
            exit_in_direction(&w, Dbref::LIMBO, Direction::North),
            Some(exit)
        );
    }

    #[test]
    fn renaming_repeatedly_does_not_accumulate_aliases() {
        let mut w = world();
        dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let exit = exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();

        for name in ["Oak Door", "Iron Gate", "Archway"] {
            let current = w.get(exit).unwrap().aliases.clone();
            rename_exit(&mut w, exit, name, current).unwrap();
        }
        let aliases = &w.get(exit).unwrap().aliases;
        assert_eq!(aliases.iter().filter(|a| *a == "north").count(), 1);
        assert_eq!(aliases.iter().filter(|a| *a == "n").count(), 1);
    }

    #[test]
    fn an_exit_leading_nowhere_cardinal_cannot_be_normalized() {
        let mut w = world();
        let exit = w.create(ObjType::Exit, "Trapdoor", Dbref::GOD).unwrap();
        w.move_to(exit, Dbref::LIMBO).unwrap();
        assert_eq!(direction_of(&w, exit), None);
        assert!(matches!(
            rename_exit(&mut w, exit, "Hatch", vec![]),
            Err(GridError::NoDirection(_))
        ));
    }

    #[test]
    fn a_renamed_exit_is_still_found_by_direction_lookup() {
        let mut w = world();
        let hall = dig(&mut w, Dbref::LIMBO, Direction::East, "Hall", Dbref::GOD).unwrap();
        let exit = exit_in_direction(&w, Dbref::LIMBO, Direction::East).unwrap();
        rename_exit(&mut w, exit, "Corridor", vec![]).unwrap();
        assert_eq!(neighbours(&w, Dbref::LIMBO), vec![(Direction::East, hall)]);
    }

    #[test]
    fn neighbours_reports_only_directions_that_lead_somewhere() {
        let mut w = world();
        let n = dig(&mut w, Dbref::LIMBO, Direction::North, "N", Dbref::GOD).unwrap();
        let e = dig(&mut w, Dbref::LIMBO, Direction::East, "E", Dbref::GOD).unwrap();

        let mut found = neighbours(&w, Dbref::LIMBO);
        found.sort_by_key(|(d, _)| format!("{d}"));
        assert_eq!(found, vec![(Direction::East, e), (Direction::North, n)]);
    }

    #[test]
    fn an_exit_to_a_destroyed_room_is_not_a_neighbour() {
        let mut w = world();
        let hall = dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        assert_eq!(neighbours(&w, Dbref::LIMBO).len(), 1);
        w.destroy(hall).unwrap();
        // Destroying a room takes its doors with it, in both directions.
        assert!(neighbours(&w, Dbref::LIMBO).is_empty());
        assert!(exit_in_direction(&w, Dbref::LIMBO, Direction::North).is_none());
    }

    #[test]
    fn a_destroyed_room_frees_its_square_to_be_dug_again() {
        let mut w = world();
        let hall = dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        w.destroy(hall).unwrap();
        let rebuilt = dig(&mut w, Dbref::LIMBO, Direction::North, "New Hall", Dbref::GOD).unwrap();
        assert_eq!(coords(&w, rebuilt), Some(Coords { x: 0, y: 1, plane: 0 }));
    }

    #[test]
    fn coordinates_are_not_settable_by_a_player() {
        let mut w = world();
        // The grid owns these; only set_coords writes them.
        assert!(w.set_attr(Dbref::LIMBO, "_GX", "5", Dbref::GOD).is_err());
        assert_eq!(coords(&w, Dbref::LIMBO), Some(Coords::ORIGIN));
    }

    #[test]
    fn the_master_room_is_not_a_place_on_the_grid() {
        let w = world();
        // It is a room, but it is not anywhere: it holds the global shortcut
        // objects rather than occupying a square.
        assert!(w.is_type(Dbref::MASTER, ObjType::Room));
        assert!(!coords(&w, Dbref::MASTER).unwrap().is_on_grid());
        // So the origin belongs to Limbo, not to it.
        assert_eq!(room_at(&w, Coords::ORIGIN), Some(Dbref::LIMBO));
        assert_eq!(room_at(&w, Coords::OFFGRID), None);
    }

    #[test]
    fn nothing_can_be_dug_from_an_off_grid_room() {
        let mut w = world();
        assert!(matches!(
            dig(&mut w, Dbref::MASTER, Direction::North, "X", Dbref::GOD),
            Err(GridError::OffGrid(_))
        ));
    }

    #[test]
    fn the_origin_is_diggable_around() {
        // Regression: the master room used to sit at (0,0,0) and block this.
        let mut w = world();
        for dir in Direction::ALL {
            dig(&mut w, Dbref::LIMBO, dir, format!("{dir} room"), Dbref::GOD)
                .unwrap_or_else(|e| panic!("could not dig {dir} from the origin: {e}"));
        }
        assert_eq!(neighbours(&w, Dbref::LIMBO).len(), 4);
    }

    #[test]
    fn placing_a_non_room_is_refused() {
        let mut w = world();
        assert!(matches!(
            set_coords(&mut w, Dbref::GOD, Coords::ORIGIN),
            Err(GridError::NotARoom(_))
        ));
        assert!(matches!(
            dig(&mut w, Dbref::GOD, Direction::North, "X", Dbref::GOD),
            Err(GridError::NotARoom(_))
        ));
    }

    #[test]
    fn a_dug_grid_stays_walkable_in_a_loop() {
        // Dig a 2x2 block and confirm every crossing is traversable both ways.
        let mut w = world();
        let ne = dig(&mut w, Dbref::LIMBO, Direction::North, "NW", Dbref::GOD).unwrap();
        let e = dig(&mut w, Dbref::LIMBO, Direction::East, "SE", Dbref::GOD).unwrap();
        let corner = dig(&mut w, ne, Direction::East, "NE", Dbref::GOD).unwrap();
        // Close the square: NE is directly north of SE.
        link(&mut w, e, corner, Direction::North, Dbref::GOD).unwrap();

        let walk = |w: &World, from, dir| {
            let exit = exit_in_direction(w, from, dir)?;
            Some(w.get(exit)?.destination)
        };
        assert_eq!(walk(&w, Dbref::LIMBO, Direction::North), Some(ne));
        assert_eq!(walk(&w, ne, Direction::East), Some(corner));
        assert_eq!(walk(&w, corner, Direction::South), Some(e));
        assert_eq!(walk(&w, e, Direction::West), Some(Dbref::LIMBO));
    }
}
