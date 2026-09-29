//! Walking through exits.
//!
//! Movement is where the map's fog of war is written: entering a room records
//! it in the player's `_VISITED` set, and that set is the only thing the map
//! will ever draw. A room you have not walked into does not appear.

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{Command, Ctx, CmdError, CmdResult, check_lock, fail, look};
use crate::perm::lock::LockType;
use crate::db::grid::{self, Direction};
use crate::db::object::{Dbref, ObjType};
use crate::db::visits;

/// The cardinal directions are registered as commands even though naming an
/// exit already walks you through it. Without them, `north` in a room with no
/// north exit would come back as "I do not understand", when the truth is that
/// the direction is understood perfectly well and there is simply no way out.
pub static COMMANDS: &[Command] = &[
    Command {
        name: "north",
        aliases: &["n"],
        help: "north — go north.",
        handler: |ctx, _| go_direction(ctx, Direction::North),
    },
    Command {
        name: "south",
        aliases: &["s"],
        help: "south — go south.",
        handler: |ctx, _| go_direction(ctx, Direction::South),
    },
    Command {
        name: "east",
        aliases: &["e"],
        help: "east — go east.",
        handler: |ctx, _| go_direction(ctx, Direction::East),
    },
    Command {
        name: "west",
        aliases: &["w"],
        help: "west — go west.",
        handler: |ctx, _| go_direction(ctx, Direction::West),
    },
    Command {
        name: "goto",
        aliases: &[],
        help: "goto <room> — walk the whole way there, if you know a way.",
        handler: cmd_goto,
    },
    Command {
        name: "go",
        aliases: &["move"],
        help: "go <direction or exit> — leave by a particular way. \
               `go home` works too.",
        handler: cmd_go,
    },
    Command {
        name: "enter",
        aliases: &["in"],
        help: "enter <thing> — climb inside something.",
        handler: cmd_enter,
    },
    Command {
        name: "leave",
        aliases: &["out"],
        help: "leave — climb back out of whatever you are inside.",
        handler: cmd_leave,
    },
    Command {
        name: "home",
        aliases: &[],
        help: "home — return to your home. `go home` does the same.",
        handler: cmd_home,
    },
    Command {
        name: "quit",
        aliases: &[],
        help: "quit — leave the world.",
        handler: cmd_quit,
    },
];

/// Leave the world, on the connection this was typed on.
///
/// A command rather than something the telnet loop spots, so that a browser
/// can do it too — there is one command table, and a word that worked in a
/// terminal and not in a browser would be exactly the drift this server is
/// built to avoid.
///
/// One connection, not the person. This used to set `boot`, which is what
/// `@boot <name>` sets — so saying goodbye at a terminal closed every browser
/// window the same character had open and threw away every cookie they held.
/// A person with a terminal and a tab has two ways in, and finishing with one
/// of them is not finishing with the world.
fn cmd_quit(ctx: &mut Ctx<'_>, _args: &str) -> CmdResult {
    ctx.reply("Goodbye.");
    ctx.leaving = true;
    Ok(())
}

/// Leave in a cardinal direction.
fn go_direction(ctx: &mut Ctx<'_>, dir: Direction) -> CmdResult {
    let here = ctx.location();
    let exit = grid::exit_in_direction(ctx.world, here, dir)
        .ok_or_else(|| fail("You cannot go that way."))?;
    go(ctx, exit)?;
    Ok(())
}

fn cmd_go(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let args = args.trim();
    if args.is_empty() {
        return Err(CmdError::NeedsArgument("go <direction or exit>"));
    }
    if let Some(dir) = Direction::parse(args) {
        return go_direction(ctx, dir);
    }
    // `go home` means the same as `home`. It reads like every other `go`, and
    // somebody who has just learned `go north` should not have to find out
    // that home is the one place you cannot go to — checked before the exits,
    // so a room with a door called "home" cannot quietly take it over.
    if args.eq_ignore_ascii_case("home") {
        return cmd_home(ctx, "");
    }
    let here = ctx.location();
    let exit = super::find_exit(ctx.world, here, args)
        .ok_or_else(|| fail(format!("There is no way out called \"{args}\".")))?;
    go(ctx, exit)?;
    Ok(())
}

/// Walk all the way to a room, by the shortest way you know.
///
/// What the map's double-click sends. Every step is a real step: each room
/// passed through sees somebody come and go, each is recorded as visited, and
/// anybody standing in one of them watches them pass. What it is not is a
/// teleport — somewhere there is no way to is somewhere this will not take you.
///
/// The way is worked out **before anybody moves**. A walk that got halfway and
/// stopped would leave somebody in a room they never chose, holding the blame
/// for a door they could not have known was shut.
fn cmd_goto(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let args = args.trim();
    if args.is_empty() {
        return Err(CmdError::NeedsArgument("goto <room>"));
    }
    let here = ctx.location();
    let known = crate::db::visits::of(ctx.world, ctx.actor);

    // By dbref, which is what a square on the map carries; or by name, which
    // finds what is in the room with you — so a typed `goto` usually names a
    // room by its number, and the map always does.
    let target = match args.trim_start_matches('#').parse::<i64>() {
        Ok(number) => Dbref(number),
        Err(_) => super::look::resolve(ctx.world, ctx.actor, args)
            .ok_or_else(|| fail(format!("You know of no \"{args}\".")))?,
    };

    if !ctx.world.is_type(target, ObjType::Room) {
        return Err(fail("That is not a place you can walk to."));
    }
    if target == here {
        return Err(fail("You are already there."));
    }
    // Somewhere they have never been is somewhere they do not know the way to
    // — and the map does not draw it either, so this is unreachable from a
    // double-click and reachable by typing.
    if !known.contains(&target) {
        return Err(fail("You do not know the way there."));
    }

    let (world, actor) = (&*ctx.world, ctx.actor);
    let open = |exit: Dbref| crate::perm::lock::passes(world, actor, exit, LockType::Default);
    let Some(way) = grid::route(ctx.world, here, target, &known, &open) else {
        // A notice rather than a refusal, because it is the map's double-click
        // this answers and the answer is already obvious: they did not move.
        // A window that had to be dismissed would be asking them to confirm
        // something they can see for themselves.
        //
        // One sentence for every reason, on purpose: a door that is not there,
        // a door that is hidden, a way that only runs through somewhere they
        // have not been. Standing in a room, none of those look any different
        // from one another.
        ctx.notice = Some("Something blocks the way.".to_string());
        return Ok(());
    };

    for exit in way {
        // Announced in each room as it is passed through, so somebody standing
        // in one sees a person cross it rather than nothing at all.
        step(ctx, exit)?;
    }
    // One look, at the end, rather than one for every room walked through.
    look::show_room(ctx, target);
    Ok(())
}

fn cmd_home(ctx: &mut Ctx<'_>, _: &str) -> CmdResult {
    let actor = ctx.actor;
    send_home(ctx, actor)?;
    let here = ctx.location();
    look::show_room(ctx, here);
    Ok(())
}

/// The moment, as the world writes moments down.
pub fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

/// Climb inside something.
///
/// Anything you control, or anything marked `ENTER_OK` — which is how TinyMUSH
/// decides it. Without a rule of some kind a room full of things is a room full
/// of hiding places; with this one you can always get inside your own things
/// and nobody gets inside yours uninvited.
fn cmd_enter(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("enter <thing>"));
    }
    let id = look::resolve(ctx.world, ctx.actor, what)
        .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?;

    let object = ctx.world.expect(id)?;
    let name = object.name.clone();
    if object.otype != ObjType::Thing {
        // Said in the words of the world rather than of the database.
        return Err(fail(format!("{name} is not something you can get inside.")));
    }
    if id == ctx.location() {
        return Err(fail(format!("You are already inside {name}.")));
    }
    if !object.has_flag("ENTER_OK") && !crate::cmd::controls(ctx.world, ctx.actor, id) {
        return Err(fail(format!("{name} is not yours to climb into.")));
    }
    check_lock(ctx, id, LockType::Enter, "You can't enter that.")?;

    let actor_name = ctx.actor_name();
    ctx.announce(format!("{actor_name} climbs into {name}."));

    // The world refuses a loop — climbing into a box you are carrying, or into
    // something already inside you — but it says so in dbrefs, which is no use
    // to anybody standing in a room.
    let actor = ctx.actor;
    if ctx.world.move_to(actor, id).is_err() {
        return Err(fail(format!("You cannot get inside {name} from where you are.")));
    }
    let _ = ctx.world.set_attr_internal(actor, "_ARRIVED", now());
    ctx.out
        .to_room(ctx.world, id, &[actor], format!("{actor_name} climbs in."));
    look::show_room(ctx, id);
    ctx.moved = Some((Dbref::NOTHING, id));
    Ok(())
}

/// Climb back out of whatever you are inside.
fn cmd_leave(ctx: &mut Ctx<'_>, _args: &str) -> CmdResult {
    let inside = ctx.location();
    let container = ctx.world.expect(inside)?;
    if container.otype == ObjType::Room {
        return Err(fail("You are not inside anything."));
    }
    let name = container.name.clone();
    let out = container.location;
    if !ctx.world.exists(out) {
        return Err(fail(format!("{name} is nowhere, so there is nowhere to step out to.")));
    }
    check_lock(ctx, inside, LockType::Leave, "You can't leave.")?;

    let actor_name = ctx.actor_name();
    ctx.announce(format!("{actor_name} climbs out."));

    let actor = ctx.actor;
    ctx.world.move_to(actor, out)?;
    visits::mark(ctx.world, actor, out);
    let _ = ctx.world.set_attr_internal(actor, "_ARRIVED", now());
    ctx.out
        .to_room(ctx.world, out, &[actor], format!("{actor_name} climbs out of {name}."));
    look::show_room(ctx, out);
    ctx.moved = Some((Dbref::NOTHING, out));
    Ok(())
}

/// Walk the actor through an exit, returning the room they end up in.
///
/// The two rooms are told in the right order — the room being left hears the
/// departure before the room being entered hears the arrival — so a player
/// watching both never sees someone arrive before they left.
pub fn go(ctx: &mut Ctx<'_>, exit: Dbref) -> Result<Dbref, CmdError> {
    let destination = step(ctx, exit)?;
    // Arriving somewhere shows you where you are.
    look::show_room(ctx, destination);
    Ok(destination)
}

/// One step through one door, without looking around at the end of it.
///
/// Split out of [`go`] for the walk that crosses several rooms: every room
/// passed through should hear somebody come and go, and the person walking
/// should be shown one room rather than five. Everything else — the order the
/// two rooms are told in, the visit being recorded, the arrival being stamped
/// — is the same either way, which is the reason it is one function and not
/// two that have to be kept agreeing.
pub fn step(ctx: &mut Ctx<'_>, exit: Dbref) -> Result<Dbref, CmdError> {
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
    check_lock(ctx, exit, LockType::Default, "You can't go that way.")?;

    let actor_name = ctx.actor_name();
    ctx.announce(format!("{actor_name} leaves."));

    ctx.world.move_to(ctx.actor, destination)?;
    visits::mark(ctx.world, ctx.actor, destination);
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

    ctx.moved = Some((exit, destination));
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
    visits::mark(ctx.world, who, home);
    ctx.out
        .to_room(ctx.world, home, &[who], format!("{name} arrives."));
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn go_home_is_home() {
        // Somebody who has just learned `go north` should not have to find out
        // that home is the one place you cannot `go` to.
        let (mut w, alice, hall) = scene();
        w.move_to(alice, hall).unwrap();

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), "go home");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn a_way_out_called_home_does_not_take_over() {
        // Checked before the exits, so a room cannot rename the way home.
        let (mut w, alice, hall) = scene();
        w.move_to(alice, hall).unwrap();
        let elsewhere = w.create(ObjType::Room, "Elsewhere", Dbref::GOD).unwrap();
        let door = w.create(ObjType::Exit, "home", Dbref::GOD).unwrap();
        w.move_to(door, hall).unwrap();
        w.set_destination(door, elsewhere).unwrap();

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), "go home");
        assert_eq!(
            w.get(alice).unwrap().location,
            Dbref::LIMBO,
            "a door called home took the word"
        );
    }
    use super::*;

    #[test]
    fn a_double_click_on_the_map_walks_the_whole_way() {
        // Every room is passed through for real: each is recorded as visited,
        // which is what the map draws from, and anybody standing in one sees
        // somebody cross it.
        let (mut w, alice, hall) = scene();
        let gallery = grid::dig(&mut w, hall, Direction::North, "Gallery", Dbref::GOD).unwrap();
        visits::mark(&mut w, alice, hall);
        visits::mark(&mut w, alice, gallery);

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), &format!("goto #{}", gallery.as_i64()));
        assert!(ctx.notice.is_none(), "it said something blocked the way");
        assert_eq!(w.get(alice).unwrap().location, gallery);
    }

    #[test]
    fn a_walk_ends_by_showing_you_where_you_have_arrived() {
        // Reported as: double-clicking the map moved the map and said nothing,
        // while the arrow button an inch above it described the room. Arriving
        // somewhere shows you where you are, however you got there — and the
        // walk had it right all along; the page was hushing it.
        let (mut w, alice, hall) = scene();
        let gallery = grid::dig(&mut w, hall, Direction::North, "Gallery", Dbref::GOD).unwrap();
        visits::mark(&mut w, alice, hall);
        visits::mark(&mut w, alice, gallery);

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), &format!("goto #{}", gallery.as_i64()));
        let said = ctx
            .out
            .lines_for(alice)
            .join("\n");
        assert!(
            said.contains("Gallery"),
            "nobody was shown where they had arrived: {said:?}"
        );
    }

    #[test]
    fn a_walk_with_no_way_says_so_and_does_not_move_anybody() {
        // The sentence the map's double-click is built around, and the half
        // that matters more: nobody is left standing somewhere they did not
        // choose because a walk got part of the way.
        let (mut w, alice, _) = scene();
        let island = w.create(ObjType::Room, "Island", Dbref::GOD).unwrap();
        grid::set_coords(&mut w, island, grid::Coords { x: 4, y: 4, plane: 0 }).unwrap();
        visits::mark(&mut w, alice, island);
        let before = w.get(alice).unwrap().location;

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), &format!("goto #{}", island.as_i64()));
        assert_eq!(
            ctx.notice.as_deref(),
            Some("Something blocks the way."),
            "nothing was said about the way being blocked"
        );
        assert_eq!(w.get(alice).unwrap().location, before, "they were moved anyway");
    }

    #[test]
    fn nobody_is_walked_somewhere_they_have_never_been() {
        // The map does not draw it, so this is unreachable from a double-click
        // and reachable by typing.
        let (mut w, alice, hall) = scene();
        let before = w.get(alice).unwrap().location;
        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), &format!("goto #{}", hall.as_i64()));
        assert_eq!(w.get(alice).unwrap().location, before);
    }

    #[test]
    fn walking_a_long_way_shows_one_room_and_not_every_room() {
        // Five rooms walked is one description to read, not five. The rooms in
        // between still hear somebody pass; it is the walker who is spared.
        let (mut w, alice, hall) = scene();
        let gallery = grid::dig(&mut w, hall, Direction::North, "Gallery", Dbref::GOD).unwrap();
        visits::mark(&mut w, alice, hall);
        visits::mark(&mut w, alice, gallery);

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), &format!("goto #{}", gallery.as_i64()));
        let mine: Vec<&str> = ctx
            .out
            .deliveries()
            .iter()
            .filter(|d| d.to == alice)
            .map(|d| d.text.as_str())
            .collect();
        let rooms = mine.iter().filter(|line| line.contains("Gallery") || line.contains("Hall")).count();
        assert!(
            rooms <= 2,
            "the walker was shown every room they walked through: {mine:?}"
        );
    }

    use crate::session::Presence;
    use crate::cmd::Output;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};
    use crate::db::world::World;

    fn scene() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, alice, &["builder".into()]).unwrap();
        w.set_home(alice, Dbref::LIMBO).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        (w, alice, hall)
    }

    fn walk(world: &mut World, actor: Dbref, dir: Direction) -> (Dbref, Output) {
        let from = world.get(actor).unwrap().location;
        let exit = grid::exit_in_direction(world, from, dir).expect("an exit that way");
        let presence = Presence::new();
        let mut ctx = Ctx::new(world, &presence, actor);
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
        // The mover is shown where she now is, not told that she left.
        let alice_saw = out.lines_for(alice);
        assert_eq!(alice_saw[0], "Hall");
        assert!(!alice_saw.iter().any(|l| l.contains("leaves")));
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
        assert!(!visits::has(&w, alice, hall));
        walk(&mut w, alice, Direction::North);
        assert!(visits::has(&w, alice, hall));
    }

    #[test]
    fn revisiting_does_not_record_a_room_twice() {
        let (mut w, alice, hall) = scene();
        walk(&mut w, alice, Direction::North);
        walk(&mut w, alice, Direction::South);
        walk(&mut w, alice, Direction::North);
        assert_eq!(visits::of(&w, alice), vec![hall, Dbref::LIMBO]);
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

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        let err = go(&mut ctx, broken).unwrap_err();
        assert!(err.to_string().contains("does not lead anywhere"), "{err}");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn walking_into_something_that_is_not_an_exit_is_refused() {
        let (mut w, alice, _) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        assert!(go(&mut ctx, rock).is_err());
        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        assert!(go(&mut ctx, Dbref(999)).is_err());
    }

    #[test]
    fn an_exit_looping_back_to_where_you_stand_is_refused() {
        let (mut w, alice, _) = scene();
        let loop_exit = w.create(ObjType::Exit, "round", Dbref::GOD).unwrap();
        w.move_to(loop_exit, Dbref::LIMBO).unwrap();
        w.set_destination(loop_exit, Dbref::LIMBO).unwrap();

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        let err = go(&mut ctx, loop_exit).unwrap_err();
        assert!(err.to_string().contains("already there"), "{err}");
    }

    #[test]
    fn going_home_returns_you_and_tells_both_rooms() {
        let (mut w, alice, hall) = scene();
        walk(&mut w, alice, Direction::North);
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, hall).unwrap();

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        send_home(&mut ctx, alice).unwrap();
        let out = ctx.out;

        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
        assert_eq!(out.lines_for(bob), vec!["Alice goes home."]);
        assert_eq!(out.lines_for(Dbref::GOD), vec!["Alice arrives."]);
    }

    #[test]
    fn going_home_from_home_is_a_quiet_no_op() {
        let (mut w, alice, _) = scene();
        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        send_home(&mut ctx, alice).unwrap();
        assert!(ctx.out.is_empty());
    }

    #[test]
    fn a_homeless_object_goes_to_limbo() {
        let (mut w, alice, hall) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, hall).unwrap();
        assert_eq!(w.get(rock).unwrap().home, Dbref::NOTHING);

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        send_home(&mut ctx, rock).unwrap();
        assert_eq!(w.get(rock).unwrap().location, Dbref::LIMBO);
    }

    // ---- The movement verbs ----

    fn dispatch_line(world: &mut World, actor: Dbref, line: &str) -> (crate::cmd::Outcome, Output) {
        let presence = Presence::new();
        let mut ctx = Ctx::new(world, &presence, actor);
        let outcome = crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), line);
        (outcome, ctx.out)
    }

    #[test]
    fn a_cardinal_verb_reports_movement_not_just_that_a_command_ran() {
        let (mut w, alice, hall) = scene();
        // Callers care that the player moved, not which of the three ways of
        // saying so they used.
        for line in ["north", "n", "go north", "go n"] {
            let (outcome, _) = dispatch_line(&mut w, alice, line);
            assert!(
                matches!(outcome, crate::cmd::Outcome::Moved { to, .. } if to == hall),
                "{line} gave {outcome:?}"
            );
            dispatch_line(&mut w, alice, "south");
        }
    }

    #[test]
    fn a_direction_with_no_exit_says_so_rather_than_being_unknown() {
        let (mut w, alice, _) = scene();
        // Limbo has only a north exit. "east" is understood perfectly well;
        // there is simply no way out that way.
        let (outcome, out) = dispatch_line(&mut w, alice, "east");
        assert_eq!(outcome, crate::cmd::Outcome::Ran("east"));
        assert_eq!(out.lines_for(alice), vec!["You cannot go that way."]);
    }

    #[test]
    fn go_accepts_an_exit_by_name() {
        let (mut w, alice, hall) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        grid::rename_exit(&mut w, exit, "Oak Door", vec![]).unwrap();

        let (outcome, _) = dispatch_line(&mut w, alice, "go Oak Door");
        assert!(matches!(outcome, crate::cmd::Outcome::Moved { to, .. } if to == hall));
    }

    #[test]
    fn go_without_an_argument_asks_for_one() {
        let (mut w, alice, _) = scene();
        let (_, out) = dispatch_line(&mut w, alice, "go");
        assert_eq!(out.lines_for(alice), vec!["Usage: go <direction or exit>"]);
    }

    #[test]
    fn go_towards_nothing_says_so() {
        let (mut w, alice, _) = scene();
        let (_, out) = dispatch_line(&mut w, alice, "go dragon");
        assert_eq!(
            out.lines_for(alice),
            vec![r#"There is no way out called "dragon"."#]
        );
    }

    #[test]
    fn home_returns_you_and_shows_you_the_room() {
        let (mut w, alice, _) = scene();
        dispatch_line(&mut w, alice, "north");
        let (_, out) = dispatch_line(&mut w, alice, "home");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
        assert_eq!(out.lines_for(alice)[0], "Limbo");
    }

    #[test]
    fn every_command_answers_to_a_distinct_word() {
        // Otherwise which one runs would depend on the order of the table.
        let table = crate::cmd::commands();
        let mut seen = std::collections::HashSet::new();
        for cmd in table {
            for verb in std::iter::once(cmd.name).chain(cmd.aliases.iter().copied()) {
                assert!(
                    seen.insert(verb.to_ascii_lowercase()),
                    "{verb} is claimed twice"
                );
            }
        }
        assert!(!table.is_empty());
    }

    // ---- Getting inside things ---------------------------------------------

    /// Run a line as somebody, and give back what they were told.
    fn said(world: &mut World, actor: Dbref, line: &str) -> String {
        let presence = Presence::new();
        let mut ctx = Ctx::new(world, &presence, actor);
        crate::cmd::dispatch(&mut ctx, crate::cmd::commands(), line);
        ctx.out
            .lines_for(actor)
            .into_iter()
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn you_may_climb_into_your_own_things() {
        let (mut w, alice, _) = scene();
        let cart = w.create(ObjType::Thing, "Cart", alice).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();

        let said = said(&mut w, alice, "enter Cart");
        assert!(said.contains("Cart"), "{said}");
        assert_eq!(w.get(alice).unwrap().location, cart);
    }

    #[test]
    fn somebody_elses_thing_is_not_yours_to_climb_into() {
        let (mut w, alice, _) = scene();
        let cart = w.create(ObjType::Thing, "Cart", Dbref::GOD).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();

        let said = said(&mut w, alice, "enter Cart");
        assert!(said.contains("not yours"), "{said}");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn enter_ok_lets_anyone_in() {
        let (mut w, alice, _) = scene();
        let cart = w.create(ObjType::Thing, "Cart", Dbref::GOD).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();
        let mut flags = w.get(cart).unwrap().flags;
        flags.set("ENTER_OK").unwrap();
        w.set_flags(cart, flags).unwrap();

        said(&mut w, alice, "enter Cart");
        assert_eq!(w.get(alice).unwrap().location, cart);
    }

    #[test]
    fn you_climb_out_to_where_the_thing_is() {
        let (mut w, alice, _) = scene();
        let cart = w.create(ObjType::Thing, "Cart", alice).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();
        said(&mut w, alice, "enter Cart");

        let said = said(&mut w, alice, "leave");
        assert!(said.contains("Limbo"), "{said}");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn leaving_a_room_you_are_merely_standing_in_says_so() {
        let (mut w, alice, _) = scene();
        assert!(said(&mut w, alice, "leave").contains("not inside anything"));
    }

    #[test]
    fn a_box_you_are_carrying_is_not_somewhere_to_hide() {
        // The world refuses the loop; what matters is that it is refused in
        // words rather than in dbrefs.
        let (mut w, alice, _) = scene();
        let box_ = w.create(ObjType::Thing, "Box", alice).unwrap();
        w.move_to(box_, alice).unwrap();

        let said = said(&mut w, alice, "enter Box");
        assert!(said.contains("cannot get inside"), "{said}");
        assert!(!said.contains('#'), "the refusal talks in dbrefs: {said}");
    }

    #[test]
    fn a_room_is_not_something_you_climb_into() {
        let (mut w, alice, _) = scene();
        // `here` is the one word that resolves to the room you are standing in.
        let said = said(&mut w, alice, "enter here");
        assert!(said.contains("not something you can get inside"), "{said}");
    }
}
