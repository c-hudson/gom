//! Looking at things.
//!
//! `look` with no argument describes the room; with one, it describes whatever
//! that names. Arriving somewhere shows you the room, which is why movement
//! calls [`show_room`] rather than reimplementing the description.

use super::{Command, Ctx, CmdResult, fail};
use crate::db::object::{Closeness, Dbref, ObjType};
use crate::db::world::World;

pub static COMMANDS: &[Command] = &[Command {
    name: "look",
    aliases: &["l"],
    help: "look [thing] — describe the room, or something in it.",
    handler: cmd_look,
}];

fn cmd_look(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    if args.trim().is_empty() {
        let room = ctx.location();
        show_room(ctx, room);
        return Ok(());
    }
    look_at(ctx, args.trim())
}

/// What a name refers to, from where the actor is standing.
///
/// Searched nearest-first: yourself, the room itself, what you are carrying,
/// what is lying about, then the ways out. Carrying beats lying about so that
/// `look lamp` describes your own lamp rather than someone else's.
///
/// Every candidate is tried for the whole name first, then for the start of
/// one of its words, then for anything inside one — so `shadow` is a `Shadow`
/// before it is a `shadowbox`, and a `shadowbox` before it is a `theshadow`.
/// Otherwise a thing actually named `lamp` could lose to a `Brass Lamp` that
/// merely happened to be nearer.
///
/// The first of [`candidates`], which is where the searching actually happens.
/// When two things tie exactly — same place, matched the same way — this picks
/// one of them, and which one is an accident of the order they were made in.
/// That is fine for looking and not fine for anything that cannot be undone;
/// see [`candidates`] for how to tell a real tie from a decided one.
pub fn resolve(world: &World, actor: Dbref, name: &str) -> Option<Dbref> {
    candidates(world, actor, name).first().copied()
}

/// Everything `name` could mean, from where the actor is standing.
///
/// Empty when nothing answers to it, and longer than one only when the tie is
/// a genuine one: two things in the same place, matched the same way, with
/// nothing in the rules to separate them. The orderings [`resolve`] applies —
/// nearest first, and the whole name before the start of a word before
/// anything inside one — are decisions rather than coin tosses, so a lamp you
/// are carrying and a lamp on the floor come back as one answer, not as an
/// ambiguity.
///
/// Which makes this the thing to ask before doing something irreversible. A
/// command that destroys should not pick between two identical names on the
/// strength of which was created first.
pub fn candidates(world: &World, actor: Dbref, name: &str) -> Vec<Dbref> {
    let name = name.trim();
    if name.is_empty() {
        return Vec::new();
    }
    let Some(here) = world.get(actor).map(|o| o.location) else {
        return Vec::new();
    };

    if name.eq_ignore_ascii_case("me") || name.eq_ignore_ascii_case("self") {
        return vec![actor];
    }
    if name.eq_ignore_ascii_case("here") {
        return if world.exists(here) { vec![here] } else { Vec::new() };
    }
    // Only an explicit `#7` is a dbref; a bare `7` stays a name, or a thing
    // called "7" could never be referred to. Always exactly one thing, which
    // is what makes it the way out of an ambiguity.
    if name.starts_with('#')
        && let Ok(dbref) = name.parse::<Dbref>()
        && world.exists(dbref)
    {
        return vec![dbref];
    }

    // How near the name came first, and within that, how near the thing is.
    // The first group with anything in it is the answer — everything in that
    // group, because within a group there is nothing left to choose by.
    //
    // Nearness of name outranks nearness of place, which is the older of the
    // two decisions here: a thing actually called `lamp` on the floor beats a
    // `Brass Lamp` in your hands, or a name typed in full would lose to one
    // that merely happened to be closer to hand.
    for near in Closeness::ALL {
        let hit = |id: &&Dbref| world.get(**id).and_then(|o| o.how_close(name)) == Some(near);
        let Some(carrier) = world.get(actor) else {
            return Vec::new();
        };
        let carried: Vec<Dbref> = carrier.contents.iter().filter(hit).copied().collect();
        if !carried.is_empty() {
            return carried;
        }
        let Some(room) = world.get(here) else {
            return Vec::new();
        };
        let present: Vec<Dbref> = room.contents.iter().filter(hit).copied().collect();
        if !present.is_empty() {
            return present;
        }
        let ways: Vec<Dbref> = room.exits.iter().filter(hit).copied().collect();
        if !ways.is_empty() {
            return ways;
        }
    }
    Vec::new()
}

/// The things in a list a typed name comes nearest to.
///
/// For the lookups that search one place rather than the room and everything
/// in it: what somebody is carrying, or everything they own. The degrees of
/// [`Closeness`] in order, and the first that names anything at all is the
/// answer — one thing back is a name that was understood, and several is a
/// tie the person has to settle by saying more.
pub fn nearest(world: &World, among: &[Dbref], name: &str) -> Vec<Dbref> {
    for near in Closeness::ALL {
        let group: Vec<Dbref> = among
            .iter()
            .copied()
            .filter(|id| world.get(*id).and_then(|o| o.how_close(name)) == Some(near))
            .collect();
        if !group.is_empty() {
            return group;
        }
    }
    Vec::new()
}

/// A name, with its number when the looker is somebody who could act on it.
///
/// The number is what every building command takes when a name is ambiguous,
/// or long, or shared with something else in the room — so the people who need
/// it are exactly the people who can change the thing. To anybody else it is a
/// detail of the database rather than of the room, and a room described in
/// dbrefs reads like a listing instead of a place.
fn with_number(world: &World, looker: Dbref, id: Dbref, name: &str) -> String {
    if crate::cmd::controls(world, looker, id) {
        format!("{name}(#{})", id.as_i64())
    } else {
        name.to_string()
    }
}

/// Describe one thing to the actor.
pub fn look_at(ctx: &mut Ctx<'_>, name: &str) -> CmdResult {
    let target = resolve(ctx.world, ctx.actor, name)
        .ok_or_else(|| fail(format!("You see no \"{name}\" here.")))?;

    if ctx.world.is_type(target, ObjType::Room) {
        show_room(ctx, target);
        return Ok(());
    }

    let actor = ctx.actor;
    let obj = ctx.world.expect(target)?;
    let heading = with_number(ctx.world, actor, target, &obj.name);
    let desc = obj
        .attr_value("DESC")
        .unwrap_or("You see nothing special.")
        .to_string();
    let carried: Vec<String> = obj
        .contents
        .iter()
        .filter_map(|c| ctx.world.get(*c))
        .filter(|c| !c.has_flag("DARK"))
        .map(|c| with_number(ctx.world, actor, c.id, &c.name))
        .collect();

    ctx.reply(heading);
    ctx.reply(desc);
    if !carried.is_empty() {
        ctx.reply("Carrying:");
        for line in carried {
            ctx.reply(line);
        }
    }
    Ok(())
}

/// Describe a room to the actor: its name, its description, who and what is
/// there, and the ways out.
///
/// A DARK room shows its name and description but keeps its contents to itself.
pub fn show_room(ctx: &mut Ctx<'_>, room: Dbref) {
    let Some(obj) = ctx.world.get(room) else {
        ctx.reply("You are nowhere.");
        return;
    };

    let name = obj.name.clone();
    let desc = obj
        .attr_value("DESC")
        .unwrap_or("You see nothing special.")
        .to_string();
    let dark = obj.has_flag("DARK");
    let actor = ctx.actor;

    let contents: Vec<String> = if dark {
        Vec::new()
    } else {
        obj.contents
            .iter()
            .filter(|c| **c != actor)
            .filter_map(|c| ctx.world.get(*c))
            .filter(|c| !c.has_flag("DARK"))
            // A character nobody is connected to is not in the room. Their
            // body is still there and `examine` on the room shows it — an
            // owner has to be able to see what is actually in a place — but
            // looking around should not list people who are not present.
            .filter(|c| {
                c.otype != ObjType::Player || ctx.presence.is_connected(c.id)
            })
            .map(|c| with_number(ctx.world, actor, c.id, &c.name))
            .collect()
    };

    let exits: Vec<String> = obj
        .exits
        .iter()
        .filter_map(|e| ctx.world.get(*e))
        .filter(|e| !e.has_flag("DARK"))
        .map(|e| with_number(ctx.world, actor, e.id, &e.name))
        .collect();

    let name = with_number(ctx.world, actor, room, &name);
    ctx.reply(name);
    if !desc.is_empty() {
        ctx.reply(desc);
    }
    if !contents.is_empty() {
        ctx.reply("Contents:");
        for line in contents {
            ctx.reply(line);
        }
    }
    if !exits.is_empty() {
        ctx.reply(format!("Obvious exits: {}", exits.join("  ")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Presence;
    use crate::cmd::{Outcome, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};

    fn scene() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Great Hall", Dbref::GOD)
            .unwrap();
        w.set_attr_internal(hall, "DESC", "A long hall of grey stone.")
            .unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, alice, &["builder".into()]).unwrap();
        w.set_home(alice, Dbref::LIMBO).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        (w, alice, hall)
    }

    #[test]
    fn an_ordering_that_decides_is_not_an_ambiguity() {
        // The two rules `resolve` applies are decisions, and `candidates` has
        // to keep them decisions or the whole thing collapses into "there is
        // more than one of these" for names that have always worked.
        let (mut w, alice, _) = scene();
        let here = w.get(alice).unwrap().location;

        // Nearest first: the one in her hands, not both.
        let held = w.create(ObjType::Thing, "lamp", alice).unwrap();
        let dropped = w.create(ObjType::Thing, "lamp", alice).unwrap();
        w.move_to(held, alice).unwrap();
        w.move_to(dropped, here).unwrap();
        assert_eq!(candidates(&w, alice, "lamp"), vec![held]);

        // Exact before partial: a thing actually called "torch" beats one that
        // merely begins with it, and is one answer rather than two.
        let exact = w.create(ObjType::Thing, "torch", alice).unwrap();
        let longer = w.create(ObjType::Thing, "torchlight", alice).unwrap();
        w.move_to(exact, here).unwrap();
        w.move_to(longer, here).unwrap();
        assert_eq!(candidates(&w, alice, "torch"), vec![exact]);

        // And a real tie is a real tie: same place, matched the same way.
        let one = w.create(ObjType::Thing, "a sound", alice).unwrap();
        let two = w.create(ObjType::Thing, "a sound", alice).unwrap();
        w.move_to(one, here).unwrap();
        w.move_to(two, here).unwrap();
        assert_eq!(candidates(&w, alice, "a sound"), vec![one, two]);

        // A number is never a tie, which is what makes it the way out of one.
        assert_eq!(
            candidates(&w, alice, &format!("#{}", two.as_i64())),
            vec![two]
        );

        // And nothing at all is nothing, not an ambiguity.
        assert!(candidates(&w, alice, "nothing like that").is_empty());
    }

    #[test]
    fn a_name_run_together_is_still_reached_by_a_word_in_it() {
        // Reported: `drop shadow` would not drop a thing called `theshadow`.
        // Matching had two degrees, the whole name and the start of a word,
        // and a name run together has exactly one word which starts with
        // something else. So the name was unreachable by any part of itself,
        // which for a thing somebody had named is a thing they cannot refer
        // to.
        let (mut w, alice, _) = scene();
        let here = w.get(alice).unwrap().location;
        let shadow = w.create(ObjType::Thing, "theshadow", alice).unwrap();
        w.move_to(shadow, here).unwrap();
        assert_eq!(candidates(&w, alice, "shadow"), vec![shadow]);
        // Held as well as lying about, because dropping searches only what is
        // in your hands and had a matcher of its own.
        w.move_to(shadow, alice).unwrap();
        assert_eq!(candidates(&w, alice, "shadow"), vec![shadow]);
        assert_eq!(nearest(&w, &[shadow], "shadow"), vec![shadow]);

        // Case is no more a barrier here than anywhere else.
        assert_eq!(candidates(&w, alice, "SHADOW"), vec![shadow]);
        // And it is the inside of the name, not a name that merely shares a
        // letter with it.
        assert!(candidates(&w, alice, "lantern").is_empty());
    }

    #[test]
    fn the_nearest_degree_that_names_one_thing_is_the_answer() {
        // The order matters as much as the third degree does: adding "any
        // name with this inside it" to the end is only safe because the two
        // stricter degrees are asked first and answered separately.
        let (mut w, alice, _) = scene();
        let here = w.get(alice).unwrap().location;
        let inside = w.create(ObjType::Thing, "theshadow", alice).unwrap();
        let start = w.create(ObjType::Thing, "shadowbox", alice).unwrap();
        w.move_to(inside, here).unwrap();
        w.move_to(start, here).unwrap();
        // The one that begins with it, and only that one.
        assert_eq!(candidates(&w, alice, "shadow"), vec![start]);

        // And the whole name beats both.
        let exact = w.create(ObjType::Thing, "shadow", alice).unwrap();
        w.move_to(exact, here).unwrap();
        assert_eq!(candidates(&w, alice, "shadow"), vec![exact]);

        // A tie at one degree is not something a looser degree may break:
        // two things called `sigil` stay two answers even though something
        // else in the room has the word inside its name.
        let one = w.create(ObjType::Thing, "sigil", alice).unwrap();
        let two = w.create(ObjType::Thing, "sigil", alice).unwrap();
        let loose = w.create(ObjType::Thing, "thesigilhere", alice).unwrap();
        for id in [one, two, loose] {
            w.move_to(id, here).unwrap();
        }
        assert_eq!(candidates(&w, alice, "sigil"), vec![one, two]);
    }

    #[test]
    fn one_letter_typed_at_an_accented_name_does_not_bring_the_command_down() {
        // The prefix test this replaces was `word[..want.len()]` guarded only
        // by the byte length, so a name whose first character is two bytes
        // wide and a one-letter guess sliced through the middle of it and
        // panicked.
        let (mut w, alice, _) = scene();
        let here = w.get(alice).unwrap().location;
        let thing = w.create(ObjType::Thing, "\u{c9}p\u{e9}e", alice).unwrap();
        w.move_to(thing, here).unwrap();
        let object = w.get(thing).unwrap();
        // One letter that is not in the name at all, which is the shape that
        // panicked: the byte length said the guess would fit and the slice
        // landed inside the first character.
        assert_eq!(object.how_close("a"), None);
        // And folding case reaches it, which comparing ASCII never did.
        assert_eq!(object.how_close("\u{e9}p\u{e9}e"), Some(Closeness::Exact));
        assert_eq!(object.how_close("p\u{e9}e"), Some(Closeness::Inside));
        assert_eq!(candidates(&w, alice, "\u{e9}p\u{e9}e"), vec![thing]);
    }

    fn run(world: &mut World, actor: Dbref, line: &str) -> Vec<String> {
        // Everybody in the world is connected unless a test says otherwise: a
        // room lists who is *present*, so a presence nobody is in would make
        // every room look empty and every one of these tests say nothing.
        let mut presence = Presence::new();
        let everyone: Vec<Dbref> = world
            .iter()
            .filter(|o| o.otype == ObjType::Player)
            .map(|o| o.id)
            .collect();
        for who in everyone {
            presence.connect(who, "test");
        }
        run_with(world, &presence, actor, line)
    }

    fn run_with(
        world: &mut World,
        presence: &Presence,
        actor: Dbref,
        line: &str,
    ) -> Vec<String> {
        let mut ctx = Ctx::new(world, presence, actor);
        dispatch(&mut ctx, crate::cmd::commands(), line);
        ctx.out
            .lines_for(actor)
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn looking_describes_the_room() {
        let (mut w, alice, _) = scene();
        let seen = run(&mut w, alice, "look");
        assert_eq!(seen[0], "Limbo");
        assert!(seen[1].contains("quiet grey room"), "{seen:?}");
    }

    #[test]
    fn the_short_alias_works() {
        let (mut w, alice, _) = scene();
        assert_eq!(run(&mut w, alice, "l"), run(&mut w, alice, "look"));
    }

    #[test]
    fn the_room_lists_who_is_there_but_not_you() {
        let (mut w, alice, _) = scene();
        let seen = run(&mut w, alice, "look");
        assert!(seen.contains(&"Contents:".to_string()), "{seen:?}");
        assert!(seen.contains(&"God".to_string()), "{seen:?}");
        assert!(!seen.contains(&"Alice".to_string()), "you see yourself");
    }

    #[test]
    fn a_character_nobody_is_connected_to_is_not_in_the_room() {
        // Their body is still there — it has to be, or there would be nothing
        // to come back to — but a room full of sleepers is a room that looks
        // busy and is empty.
        let (mut w, alice, _) = scene();
        let mut presence = Presence::new();
        presence.connect(alice, "test");

        let seen = run_with(&mut w, &presence, alice, "look");
        assert!(
            !seen.contains(&"God".to_string()),
            "somebody nobody is connected to was listed: {seen:?}"
        );
    }

    #[test]
    fn examining_a_room_shows_everything_that_is_actually_in_it() {
        // The exception, and the reason for it: whoever owns a place has to be
        // able to see what is in it, whether or not anybody is at the keyboard.
        let (mut w, alice, _) = scene();
        let mut presence = Presence::new();
        presence.connect(alice, "test");

        let seen = run_with(&mut w, &presence, alice, "examine here").join("\n");
        assert!(
            seen.contains("Holding:"),
            "a room examined should say what it holds: {seen}"
        );
        assert!(
            seen.contains("God"),
            "examine hid a body that is really there: {seen}"
        );
    }

    #[test]
    fn the_room_lists_the_ways_out() {
        let (mut w, alice, _) = scene();
        let seen = run(&mut w, alice, "look");
        assert!(
            // Capitalised, which is how an exit is named now — it is read in
            // a list at the foot of every room description, beside names like
            // "Oak Door", where a lower case one was the odd one out.
            seen.iter().any(|l| l.starts_with("Obvious exits:") && l.contains("North")),
            "{seen:?}"
        );
    }

    #[test]
    fn a_room_with_no_exits_says_nothing_about_them() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        let seen = run(&mut w, alice, "look");
        assert!(!seen.iter().any(|l| l.starts_with("Obvious exits")), "{seen:?}");
    }

    #[test]
    fn a_dark_room_keeps_its_contents_to_itself() {
        let (mut w, alice, _) = scene();
        let mut flags = w.get(Dbref::LIMBO).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(Dbref::LIMBO, flags).unwrap();

        let seen = run(&mut w, alice, "look");
        assert_eq!(seen[0], "Limbo");
        assert!(!seen.contains(&"Contents:".to_string()), "{seen:?}");
        assert!(!seen.contains(&"God".to_string()), "{seen:?}");
        // But the way out is still visible, or you could never leave.
        assert!(seen.iter().any(|l| l.starts_with("Obvious exits")), "{seen:?}");
    }

    #[test]
    fn a_dark_object_is_not_listed() {
        let (mut w, alice, _) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        assert!(run(&mut w, alice, "look").contains(&"Rock".to_string()));

        let mut flags = w.get(rock).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(rock, flags).unwrap();
        assert!(!run(&mut w, alice, "look").contains(&"Rock".to_string()));
    }

    #[test]
    fn looking_at_a_thing_describes_it() {
        let (mut w, alice, _) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", Dbref::GOD).unwrap();
        w.set_attr(lamp, "DESC", "It is dented.", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let seen = run(&mut w, alice, "look lamp");
        assert_eq!(seen, vec!["Brass Lamp", "It is dented."]);
    }

    #[test]
    fn a_look_names_the_numbers_of_what_you_can_act_on() {
        // The number is what every building command takes when a name is
        // ambiguous — which is the whole reason to want it in front of you.
        // So it is shown for the things you could act on, and only those:
        // somebody else's lamp is part of the room, not part of your toolkit.
        let (mut w, alice, _) = scene();
        let here = w.get(alice).unwrap().location;

        let mine = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        let theirs = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(mine, here).unwrap();
        w.move_to(theirs, here).unwrap();

        let seen = run(&mut w, alice, "look").join("\n");
        assert!(
            seen.contains(&format!("Lamp(#{})", mine.as_i64())),
            "her own is not numbered:\n{seen}"
        );
        assert!(
            seen.contains("Idol") && !seen.contains(&format!("Idol(#{}", theirs.as_i64())),
            "somebody else's was numbered:\n{seen}"
        );

        // The ways out too, and the room itself — both are things a builder
        // reaches for by number.
        let hall = crate::db::grid::dig(&mut w, here, Direction::East, "Hall", alice).unwrap();
        let east = w
            .get(here)
            .unwrap()
            .exits
            .iter()
            .copied()
            .find(|e| w.get(*e).is_some_and(|o| o.matches_name("east")))
            .expect("no exit east");
        let seen = run(&mut w, alice, "look").join("\n");
        assert!(
            seen.contains(&format!("(#{})", east.as_i64())),
            "the way out is not numbered:\n{seen}"
        );

        // And God, who controls everything, sees them everywhere.
        w.move_to(Dbref::GOD, hall).unwrap();
        let seen = run(&mut w, Dbref::GOD, "look").join("\n");
        assert!(
            seen.contains(&format!("Hall(#{})", hall.as_i64())),
            "the room is not numbered for somebody who owns it:\n{seen}"
        );
    }

    #[test]
    fn looking_at_yourself_works() {
        let (mut w, alice, _) = scene();
        w.set_attr(alice, "DESC", "Travel-stained.", Dbref::GOD).unwrap();
        // Her own number, because everybody controls themselves.
        assert_eq!(
            run(&mut w, alice, "look me"),
            vec![format!("Alice(#{})", alice.as_i64()), "Travel-stained.".into()]
        );
    }

    #[test]
    fn looking_at_here_describes_the_room() {
        let (mut w, alice, _) = scene();
        assert_eq!(run(&mut w, alice, "look here"), run(&mut w, alice, "look"));
    }

    #[test]
    fn looking_by_dbref_works() {
        let (mut w, alice, hall) = scene();
        let seen = run(&mut w, alice, &format!("look #{}", hall.as_i64()));
        assert_eq!(seen[0], "Great Hall");
    }

    #[test]
    fn a_bare_number_is_not_a_dbref() {
        // Otherwise a thing called "7" could never be looked at.
        let (mut w, alice, _) = scene();
        let seven = w.create(ObjType::Thing, "7", Dbref::GOD).unwrap();
        w.set_attr(seven, "DESC", "A painted numeral.", Dbref::GOD).unwrap();
        w.move_to(seven, Dbref::LIMBO).unwrap();
        assert_eq!(run(&mut w, alice, "look 7"), vec!["7", "A painted numeral."]);
    }

    #[test]
    fn what_you_carry_is_found_before_what_lies_about() {
        let (mut w, alice, _) = scene();
        let theirs = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.set_attr(theirs, "DESC", "Not yours.", Dbref::GOD).unwrap();
        w.move_to(theirs, Dbref::LIMBO).unwrap();

        let mine = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.set_attr(mine, "DESC", "Yours.", Dbref::GOD).unwrap();
        w.move_to(mine, alice).unwrap();

        assert_eq!(
            run(&mut w, alice, "look lamp"),
            vec![format!("Lamp(#{})", mine.as_i64()), "Yours.".into()]
        );
    }

    #[test]
    fn a_container_lists_what_it_holds() {
        let (mut w, alice, _) = scene();
        let box_ = w.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        let coin = w.create(ObjType::Thing, "Coin", Dbref::GOD).unwrap();
        w.move_to(box_, Dbref::LIMBO).unwrap();
        w.move_to(coin, box_).unwrap();

        let seen = run(&mut w, alice, "look box");
        assert!(seen.contains(&"Carrying:".to_string()), "{seen:?}");
        assert!(seen.contains(&"Coin".to_string()), "{seen:?}");
    }

    #[test]
    fn looking_at_nothing_in_particular_says_so() {
        let (mut w, alice, _) = scene();
        assert_eq!(
            run(&mut w, alice, "look dragon"),
            vec![r#"You see no "dragon" here."#]
        );
    }

    #[test]
    fn an_exit_can_be_looked_at_by_name() {
        let (mut w, alice, _) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        w.set_attr(exit, "DESC", "An arch of pale stone.", Dbref::GOD).unwrap();
        let seen = run(&mut w, alice, "look north");
        assert_eq!(seen, vec!["North", "An arch of pale stone."]);
    }

    // ---- The step's own requirement: walking the grid describes each room ----

    #[test]
    fn walking_a_dug_grid_describes_each_room_on_arrival() {
        let (mut w, alice, _) = scene();

        let seen = run(&mut w, alice, "north");
        assert_eq!(seen[0], "Great Hall", "{seen:?}");
        assert_eq!(seen[1], "A long hall of grey stone.", "{seen:?}");
        assert!(
            seen.iter().any(|l| l.starts_with("Obvious exits:") && l.contains("South")),
            "{seen:?}"
        );

        let seen = run(&mut w, alice, "south");
        assert_eq!(seen[0], "Limbo", "{seen:?}");
    }

    #[test]
    fn walking_a_longer_grid_keeps_the_descriptions_straight() {
        let (mut w, alice, hall) = scene();
        let east = grid::dig(&mut w, hall, Direction::East, "Solar", Dbref::GOD).unwrap();
        w.set_attr_internal(east, "DESC", "Sunlight through narrow glass.")
            .unwrap();

        assert_eq!(run(&mut w, alice, "north")[0], "Great Hall");
        assert_eq!(run(&mut w, alice, "east")[0], "Solar");
        assert_eq!(run(&mut w, alice, "west")[0], "Great Hall");
        assert_eq!(run(&mut w, alice, "south")[0], "Limbo");
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn a_partial_name_finds_a_thing() {
        let (mut w, alice, _) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", Dbref::GOD).unwrap();
        w.set_attr(lamp, "DESC", "It is dented.", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        // Any word of the name may be matched by its prefix.
        for query in ["lamp", "LAMP", "bras", "Brass Lamp"] {
            assert_eq!(
                run(&mut w, alice, &format!("look {query}"))[0],
                "Brass Lamp",
                "on {query}"
            );
        }
    }

    #[test]
    fn an_exact_name_beats_a_nearer_partial_one() {
        let (mut w, alice, _) = scene();
        // The partial candidate is carried, so it is searched first.
        let carried = w.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        w.set_attr(carried, "DESC", "The near one.", Dbref::GOD).unwrap();
        w.move_to(carried, alice).unwrap();

        let exact = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.set_attr(exact, "DESC", "The exact one.", Dbref::GOD).unwrap();
        w.move_to(exact, Dbref::LIMBO).unwrap();

        // Exactness wins over nearness, or a thing named "Lamp" would be
        // unreachable while holding anything else with Lamp in its name.
        assert_eq!(run(&mut w, alice, "look lamp")[1], "The exact one.");
    }

    #[test]
    fn the_middle_of_a_name_is_the_last_thing_tried_and_not_the_first() {
        // This used to say that the middle of a word reached nothing at all,
        // and it was changed deliberately: a thing called `theshadow` had no
        // part of its own name that would reach it. So the middle counts now
        // — but last, and this is the test that it is still last.
        let (mut w, alice, _) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        assert_eq!(candidates(&w, alice, "amp"), vec![lamp]);

        // A word beginning with it wins outright, however much later it was
        // made and however many names have it buried inside them.
        let amphora = w.create(ObjType::Thing, "Amphora", Dbref::GOD).unwrap();
        w.move_to(amphora, Dbref::LIMBO).unwrap();
        assert_eq!(candidates(&w, alice, "amp"), vec![amphora]);
        assert_eq!(
            run(&mut w, alice, "look amp"),
            vec!["Amphora", "You see nothing special."]
        );
    }

    #[test]
    fn arriving_shows_the_room_to_the_mover_and_not_to_the_room() {
        let (mut w, alice, hall) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, hall).unwrap();

        let presence = Presence::new();
        let mut ctx = Ctx::new(&mut w, &presence, alice);
        let outcome = dispatch(&mut ctx, crate::cmd::commands(), "north");
        assert!(matches!(outcome, Outcome::Moved { .. }));

        let alice_saw = ctx.out.lines_for(alice);
        let bob_saw = ctx.out.lines_for(bob);
        assert_eq!(alice_saw[0], "Great Hall");
        // Bob is told she arrived, not handed a room description.
        assert_eq!(bob_saw, vec!["Alice arrives."]);
    }
}
