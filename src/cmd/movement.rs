//! Walking through exits.
//!
//! Movement is where the map's fog of war is written: entering a room records
//! it in the player's `_VISITED` set, and that set is the only thing the map
//! will ever draw. A room you have not walked into does not appear.

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{Command, Ctx, CmdError, CmdResult, fail};
use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;

/// Commands owned by this module. Movement verbs arrive in step 2.2; exits are
/// walked by naming them, which the dispatcher handles directly.
pub static COMMANDS: &[Command] = &[];

/// Rooms a player has entered, as the map's fog of war reads them.
pub fn visited(world: &World, player: Dbref) -> Vec<Dbref> {
    world
        .attr_value(player, "_VISITED")
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect()
}

pub fn has_visited(world: &World, player: Dbref, room: Dbref) -> bool {
    visited(world, player).contains(&room)
}

/// Record that a player has been somewhere.
///
/// Server-maintained, so this goes through the internal attribute path: a
/// player cannot grant themselves a map of rooms they have never seen.
pub fn mark_visited(world: &mut World, player: Dbref, room: Dbref) {
    if !world.is_type(player, ObjType::Player) || !world.is_type(room, ObjType::Room) {
        return;
    }
    let mut seen = visited(world, player);
    if seen.contains(&room) {
        return;
    }
    seen.push(room);
    let joined = seen
        .iter()
        .map(|d| d.as_i64().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let _ = world.set_attr_internal(player, "_VISITED", joined);
}

fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

/// Walk the actor through an exit, returning the room they end up in.
///
/// The two rooms are told in the right order — the room being left hears the
/// departure before the room being entered hears the arrival — so a player
/// watching both never sees someone arrive before they left.
pub fn go(ctx: &mut Ctx<'_>, exit: Dbref) -> Result<Dbref, CmdError> {
    let exit_obj = ctx.world.expect(exit)?;
    if exit_obj.otype != ObjType::Exit {
        return Err(fail("That is not somewhere you can go."));
    }

    let destination = exit_obj.destination;
    let exit_name = exit_obj.name.clone();
    if !ctx.world.is_type(destination, ObjType::Room) {
        return Err(fail(format!("{exit_name} does not lead anywhere.")));
    }

    let origin = ctx.location();
    if destination == origin {
        return Err(fail("You are already there."));
    }

    let actor_name = ctx.actor_name();
    ctx.announce(format!("{actor_name} leaves."));

    ctx.world.move_to(ctx.actor, destination)?;
    mark_visited(ctx.world, ctx.actor, destination);
    let stamp = now();
    let _ = ctx.world.set_attr_internal(ctx.actor, "_ARRIVED", &stamp);

    // Announced from the new room, so the arrival lands where the actor now is.
    let actor = ctx.actor;
    ctx.out.to_room(
        ctx.world,
        destination,
        &[actor],
        format!("{actor_name} arrives."),
    );

    Ok(destination)
}

/// Send an object home, or to Limbo if it has none.
pub fn send_home(ctx: &mut Ctx<'_>, who: Dbref) -> CmdResult {
    let home = ctx.world.home_or_limbo(who);
    if !home.is_valid() {
        return Err(fail("There is nowhere to go."));
    }
    let name = ctx
        .world
        .get(who)
        .map_or_else(|| "Someone".to_string(), |o| o.name.clone());
    let origin = ctx.world.get(who).map_or(Dbref::NOTHING, |o| o.location);
    if origin == home {
        return Ok(());
    }

    ctx.out
        .to_room(ctx.world, origin, &[who], format!("{name} goes home."));
    ctx.world.move_to(who, home)?;
    mark_visited(ctx.world, who, home);
    ctx.out
        .to_room(ctx.world, home, &[who], format!("{name} arrives."));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::Output;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};

    fn scene() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, Dbref::LIMBO).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        (w, alice, hall)
    }

    fn walk(world: &mut World, actor: Dbref, dir: Direction) -> (Dbref, Output) {
        let from = world.get(actor).unwrap().location;
        let exit = grid::exit_in_direction(world, from, dir).expect("an exit that way");
        let mut ctx = Ctx::new(world, actor);
        let to = go(&mut ctx, exit).expect("should be able to walk");
        (to, ctx.out)
    }

    #[test]
    fn walking_through_an_exit_moves_you() {
        let (mut w, alice, hall) = scene();
        let (to, _) = walk(&mut w, alice, Direction::North);
        assert_eq!(to, hall);
        assert_eq!(w.get(alice).unwrap().location, hall);
        assert!(w.get(hall).unwrap().contents.contains(&alice));
        assert!(!w.get(Dbref::LIMBO).unwrap().contents.contains(&alice));
    }

    #[test]
    fn both_rooms_are_told_and_the_mover_is_not() {
        let (mut w, alice, hall) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, hall).unwrap();

        let (_, out) = walk(&mut w, alice, Direction::North);
        // God stayed behind in Limbo and watched her go.
        assert_eq!(out.lines_for(Dbref::GOD), vec!["Alice leaves."]);
        // Bob was already in the Hall and saw her come in.
        assert_eq!(out.lines_for(bob), vec!["Alice arrives."]);
        // The mover is told nothing here; step 2.2 shows her the new room.
        assert!(out.lines_for(alice).is_empty());
    }

    #[test]
    fn the_departure_is_announced_before_the_arrival() {
        // Someone watching both rooms must never see an arrival first.
        let (mut w, alice, hall) = scene();
        let watcher = w.create(ObjType::Player, "Watcher", Dbref::GOD).unwrap();
        w.move_to(watcher, hall).unwrap();

        let (_, out) = walk(&mut w, alice, Direction::North);
        let order: Vec<&str> = out.deliveries().iter().map(|d| d.text.as_str()).collect();
        let leaves = order.iter().position(|t| t.contains("leaves")).unwrap();
        let arrives = order.iter().position(|t| t.contains("arrives")).unwrap();
        assert!(leaves < arrives, "{order:?}");
    }

    #[test]
    fn walking_records_the_room_for_the_map() {
        let (mut w, alice, hall) = scene();
        assert!(!has_visited(&w, alice, hall));
        walk(&mut w, alice, Direction::North);
        assert!(has_visited(&w, alice, hall));
    }

    #[test]
    fn revisiting_does_not_record_a_room_twice() {
        let (mut w, alice, hall) = scene();
        walk(&mut w, alice, Direction::North);
        walk(&mut w, alice, Direction::South);
        walk(&mut w, alice, Direction::North);
        assert_eq!(visited(&w, alice), vec![hall, Dbref::LIMBO]);
    }

    #[test]
    fn the_visited_set_is_not_writable_by_a_player() {
        let (mut w, alice, hall) = scene();
        // Otherwise a player could hand themselves a map of the whole world.
        assert!(w.set_attr(alice, "_VISITED", "0 1 2 3", Dbref::GOD).is_err());
        assert!(!has_visited(&w, alice, hall));
    }

    #[test]
    fn arriving_stamps_the_time_for_the_crowd_icon() {
        let (mut w, alice, _) = scene();
        walk(&mut w, alice, Direction::North);
        let stamp = w.attr_value(alice, "_ARRIVED").unwrap();
        assert!(!stamp.is_empty());
        assert!(OffsetDateTime::parse(stamp, &Rfc3339).is_ok(), "{stamp}");
    }

    #[test]
    fn an_exit_leading_nowhere_is_refused() {
        let (mut w, alice, _) = scene();
        let broken = w.create(ObjType::Exit, "nowhere", Dbref::GOD).unwrap();
        w.move_to(broken, Dbref::LIMBO).unwrap();

        let mut ctx = Ctx::new(&mut w, alice);
        let err = go(&mut ctx, broken).unwrap_err();
        assert!(err.to_string().contains("does not lead anywhere"), "{err}");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn walking_into_something_that_is_not_an_exit_is_refused() {
        let (mut w, alice, _) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        let mut ctx = Ctx::new(&mut w, alice);
        assert!(go(&mut ctx, rock).is_err());
        let mut ctx = Ctx::new(&mut w, alice);
        assert!(go(&mut ctx, Dbref(999)).is_err());
    }

    #[test]
    fn an_exit_looping_back_to_where_you_stand_is_refused() {
        let (mut w, alice, _) = scene();
        let loop_exit = w.create(ObjType::Exit, "round", Dbref::GOD).unwrap();
        w.move_to(loop_exit, Dbref::LIMBO).unwrap();
        w.set_destination(loop_exit, Dbref::LIMBO).unwrap();

        let mut ctx = Ctx::new(&mut w, alice);
        let err = go(&mut ctx, loop_exit).unwrap_err();
        assert!(err.to_string().contains("already there"), "{err}");
    }

    #[test]
    fn going_home_returns_you_and_tells_both_rooms() {
        let (mut w, alice, hall) = scene();
        walk(&mut w, alice, Direction::North);
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, hall).unwrap();

        let mut ctx = Ctx::new(&mut w, alice);
        send_home(&mut ctx, alice).unwrap();
        let out = ctx.out;

        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
        assert_eq!(out.lines_for(bob), vec!["Alice goes home."]);
        assert_eq!(out.lines_for(Dbref::GOD), vec!["Alice arrives."]);
    }

    #[test]
    fn going_home_from_home_is_a_quiet_no_op() {
        let (mut w, alice, _) = scene();
        let mut ctx = Ctx::new(&mut w, alice);
        send_home(&mut ctx, alice).unwrap();
        assert!(ctx.out.is_empty());
    }

    #[test]
    fn a_homeless_object_goes_to_limbo() {
        let (mut w, alice, hall) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, hall).unwrap();
        assert_eq!(w.get(rock).unwrap().home, Dbref::NOTHING);

        let mut ctx = Ctx::new(&mut w, alice);
        send_home(&mut ctx, rock).unwrap();
        assert_eq!(w.get(rock).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn only_players_accumulate_a_visited_set() {
        let (mut w, _, hall) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        mark_visited(&mut w, rock, hall);
        assert!(visited(&w, rock).is_empty());
    }
}
