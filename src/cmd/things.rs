//! Picking things up, putting them down, and passing them on.
//!
//! The verbs a world needs before it is a world at all. Everything here goes
//! through the same permission question as anything else, and through the
//! world's own `move_to`, so containment stays sound however a thing travels.

use super::{Command, Ctx, CmdError, CmdResult, check_lock, controls, fail, look};
use crate::perm::lock::LockType;
use crate::db::object::{Dbref, ObjType};

pub static COMMANDS: &[Command] = &[
    Command {
        name: "take",
        aliases: &["get", "pick"],
        help: "take <thing> — pick something up.",
        handler: cmd_take,
    },
    Command {
        name: "drop",
        aliases: &["put"],
        help: "drop <thing> — put something down where you are.",
        handler: cmd_drop,
    },
    Command {
        name: "give",
        aliases: &[],
        help: "give <thing> to <someone> — hand something over.",
        handler: cmd_give,
    },
    Command {
        name: "examine",
        aliases: &["ex"],
        help: "examine <thing> — everything about it, including its attributes.",
        handler: cmd_examine,
    },
];

/// Something the actor is carrying, by name.
///
/// The same degrees of nearness `look` uses and in the same order, so `lamp`
/// finds a `Brass Lamp` here exactly as it does everywhere else — and
/// `shadow` finds a `theshadow`, which is what it did not do: dropping
/// something needed the start of one of its words, and a name run together
/// has only the one word.
fn carried(ctx: &Ctx<'_>, name: &str) -> Option<Dbref> {
    let held = ctx.world.get(ctx.actor)?.contents.clone();
    look::nearest(ctx.world, &held, name).first().copied()
}

fn cmd_take(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("take <thing>"));
    }
    let here = ctx.location();
    let id = look::resolve(ctx.world, ctx.actor, what)
        .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?;

    let object = ctx.world.expect(id)?;
    let name = object.name.clone();
    match object.otype {
        ObjType::Thing => {}
        // Said in the words of the world rather than of the database: "you
        // cannot take a player" reads better than a type error.
        ObjType::Player => return Err(fail(format!("{name} would object."))),
        ObjType::Room | ObjType::Exit => {
            return Err(fail(format!("{name} is not something you can carry.")));
        }
    }

    if object.location == ctx.actor {
        return Err(fail(format!("You are already carrying {name}.")));
    }
    if object.location != here {
        return Err(fail(format!("You see no \"{what}\" here.")));
    }
    // Anything lying in a room may be picked up, whoever owns it — a world
    // where you could not pick up a stranger's dropped lamp would be a strange
    // one — unless it is locked. Keeping it is a different question, which
    // STICKY answers.
    check_lock(ctx, id, LockType::Default, "You can't pick that up.")?;
    let actor = ctx.actor;
    ctx.world.move_to(id, actor)?;

    let who = ctx.actor_name();
    ctx.reply(format!("You take {name}."));
    ctx.announce(format!("{who} takes {name}."));
    Ok(())
}

fn cmd_drop(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("drop <thing>"));
    }
    let holding = carried(ctx, what)
        .ok_or_else(|| fail(format!("You are not carrying a \"{what}\".")))?;

    let name = ctx.world.expect(holding)?.name.clone();
    let here = ctx.location();
    let who = ctx.actor_name();
    check_lock(ctx, holding, LockType::Drop, "You can't drop that.")?;

    // Something STICKY goes home rather than staying where it was dropped,
    // which is how a world keeps its furniture where it belongs.
    if ctx.world.get(holding).is_some_and(|o| o.has_flag("STICKY")) {
        let home = ctx.world.home_or_limbo(holding);
        ctx.world.move_to(holding, home)?;
        ctx.reply(format!("You drop {name}, and it goes home."));
        ctx.announce(format!("{who} drops {name}, and it vanishes."));
        return Ok(());
    }

    ctx.world.move_to(holding, here)?;
    ctx.reply(format!("You drop {name}."));
    ctx.announce(format!("{who} drops {name}."));
    Ok(())
}

fn cmd_give(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    // `give <thing> to <someone>`, which is how it reads aloud.
    let (what, whom) = match args.split_once(" to ") {
        Some((what, whom)) => (what.trim(), whom.trim()),
        None => match args.split_once('=') {
            Some((what, whom)) => (what.trim(), whom.trim()),
            None => return Err(CmdError::NeedsArgument("give <thing> to <someone>")),
        },
    };

    let holding = carried(ctx, what)
        .ok_or_else(|| fail(format!("You are not carrying a \"{what}\".")))?;

    let here = ctx.location();
    let recipient = look::resolve(ctx.world, ctx.actor, whom)
        .filter(|id| ctx.world.is_type(*id, ObjType::Player))
        .filter(|id| ctx.world.get(*id).is_some_and(|o| o.location == here))
        .ok_or_else(|| fail(format!("There is no \"{whom}\" here.")))?;

    if recipient == ctx.actor {
        return Err(fail("You already have it."));
    }

    let name = ctx.world.expect(holding)?.name.clone();
    let their_name = ctx.world.expect(recipient)?.name.clone();
    let who = ctx.actor_name();
    check_lock(ctx, holding, LockType::Give, "You can't give that away.")?;
    check_lock(ctx, recipient, LockType::Receive, &format!("{their_name} does not want {name}."))?;

    ctx.world.move_to(holding, recipient)?;
    ctx.reply(format!("You give {name} to {their_name}."));
    ctx.out.to(recipient, format!("{who} gives you {name}."));
    let actor = ctx.actor;
    ctx.out.to_room(
        ctx.world,
        here,
        &[actor, recipient],
        format!("{who} gives {name} to {their_name}."),
    );
    Ok(())
}

fn cmd_examine(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    let id = if what.is_empty() {
        ctx.location()
    } else {
        look::resolve(ctx.world, ctx.actor, what)
            .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?
    };

    // Everything gathered before anything is said, so the borrow of the world
    // ends before the output begins.
    let object = ctx.world.expect(id)?;
    let heading = object.dbref_name();
    let aliases = object.aliases.join(", ");
    let flags = object.flags.to_string();
    let owner = ctx
        .world
        .get(object.owner)
        .map_or_else(|| object.owner.to_string(), |o| o.name.clone());
    let home = object.home.is_valid().then(|| {
        ctx.world
            .get(object.home)
            .map_or_else(|| object.home.to_string(), |o| o.name.clone())
    });
    let leads_to = object.destination.is_valid().then(|| {
        ctx.world
            .get(object.destination)
            .map_or_else(|| object.destination.to_string(), |o| o.name.clone())
    });

    ctx.reply(heading);
    ctx.reply(format!("Owner: {owner}"));
    if !aliases.is_empty() {
        ctx.reply(format!("Also called: {aliases}"));
    }
    if !flags.is_empty() {
        ctx.reply(format!("Flags: {flags}"));
    }
    if let Some(home) = home {
        ctx.reply(format!("Home: {home}"));
    }
    if let Some(to) = leads_to {
        ctx.reply(format!("Leads to: {to}"));
    }

    // Attributes only for whoever controls it. Examining is how a builder
    // reads their own work, not how anyone reads everyone's.
    if controls(ctx.world, ctx.actor, id) {
        let object = ctx.world.expect(id)?;
        let attributes: Vec<(String, String)> = object
            .attrs
            .iter()
            .filter(|(name, attr)| {
                !attr.flags.is_internal()
                    && !crate::db::attr::is_internal(name)
                    && !crate::db::attr::is_lock_attr(name)
            })
            .filter(|(_, attr)| !attr.value.is_empty())
            .map(|(name, attr)| (name.clone(), attr.value.clone()))
            .collect();
        for (name, value) in attributes {
            // A script is many lines; shown as a count rather than in full,
            // since @program prints it properly.
            if name == "SCRIPT" {
                ctx.reply(format!("SCRIPT: {} line(s) — @program to read it", value.lines().count()));
            } else {
                ctx.reply(format!("{name}: {value}"));
            }
        }
        // Locks after, each by its TinyMUSH name and with the things it names
        // named, since the stored form is only numbers.
        use crate::perm::lock::{self, LockType};
        let locks: Vec<String> = LockType::ALL
            .iter()
            .filter_map(|kind| {
                let text = ctx.world.attr_value(id, kind.attr())?.trim();
                if text.is_empty() {
                    return None;
                }
                Some(match lock::parse_stored(text) {
                    Ok(key) => format!("{}: {}", kind.label(), lock::describe(ctx.world, &key)),
                    Err(_) => format!("{}: {text} (does not read; nobody passes it)", kind.label()),
                })
            })
            .collect();
        for line in locks {
            ctx.reply(line);
        }
    }

    let (contents, exits) = {
        let object = ctx.world.expect(id)?;
        let name_of = |ids: &[Dbref]| -> Vec<String> {
            ids.iter()
                .filter_map(|i| ctx.world.get(*i))
                .map(|o| o.dbref_name())
                .collect()
        };
        (name_of(&object.contents), name_of(&object.exits))
    };
    if !contents.is_empty() {
        ctx.reply(format!("Holding: {}", contents.join(", ")));
    }
    if !exits.is_empty() {
        ctx.reply(format!("Ways out: {}", exits.join(", ")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Output, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::world::World;
    use crate::session::Presence;

    fn scene() -> (World, Presence, Dbref, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        for who in [alice, bob] {
            crate::perm::profile::assign(&mut w, who, &["builder".into()]).unwrap();
            w.set_home(who, Dbref::LIMBO).unwrap();
            w.move_to(who, Dbref::LIMBO).unwrap();
        }
        let lamp = w.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        w.set_home(lamp, Dbref::LIMBO).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let mut p = Presence::new();
        p.connect(alice, "10.0.0.1");
        p.connect(bob, "10.0.0.2");
        (w, p, alice, bob, lamp)
    }

    fn run(w: &mut World, p: &Presence, actor: Dbref, line: &str) -> Output {
        let mut ctx = Ctx::new(w, p, actor);
        dispatch(&mut ctx, crate::cmd::commands(), line);
        ctx.out
    }

    fn said(w: &mut World, p: &Presence, actor: Dbref, line: &str) -> String {
        run(w, p, actor, line).lines_for(actor).join("\n")
    }

    #[test]
    fn something_lying_about_can_be_picked_up_and_put_down() {
        let (mut w, p, alice, _, lamp) = scene();
        assert_eq!(said(&mut w, &p, alice, "take lamp"), "You take Brass Lamp.");
        assert_eq!(w.get(lamp).unwrap().location, alice);

        assert_eq!(said(&mut w, &p, alice, "drop lamp"), "You drop Brass Lamp.");
        assert_eq!(w.get(lamp).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn a_name_run_together_can_be_dropped_by_a_word_in_it() {
        // Reported exactly like this: `drop shadow` and nothing happened,
        // with a thing called `theshadow` in hand. Dropping had a matcher of
        // its own \u2014 the whole name, then the start of a word \u2014 and a name with
        // no spaces in it has one word, which starts with "the".
        let (mut w, p, alice, _, _) = scene();
        let shadow = w.create(ObjType::Thing, "theshadow", alice).unwrap();
        w.set_home(shadow, Dbref::LIMBO).unwrap();
        w.move_to(shadow, alice).unwrap();
        assert_eq!(said(&mut w, &p, alice, "drop shadow"), "You drop theshadow.");
        assert_eq!(w.get(shadow).unwrap().location, Dbref::LIMBO);

        // And the order still holds in the hand as it does in the room: what
        // begins with the word beats what merely contains it.
        let box_ = w.create(ObjType::Thing, "shadowbox", alice).unwrap();
        w.set_home(box_, Dbref::LIMBO).unwrap();
        w.move_to(box_, alice).unwrap();
        w.move_to(shadow, alice).unwrap();
        assert_eq!(said(&mut w, &p, alice, "drop shadow"), "You drop shadowbox.");
    }

    #[test]
    fn the_room_is_told_what_you_did() {
        let (mut w, p, alice, bob, _) = scene();
        let out = run(&mut w, &p, alice, "take lamp");
        assert_eq!(out.lines_for(bob), vec!["Alice takes Brass Lamp."]);
        let out = run(&mut w, &p, alice, "drop lamp");
        assert_eq!(out.lines_for(bob), vec!["Alice drops Brass Lamp."]);
    }

    #[test]
    fn anything_lying_in_a_room_may_be_picked_up_whoever_owns_it() {
        // A world where you could not pick up a stranger's dropped lamp would
        // be a strange one. Keeping it is what STICKY answers.
        let (mut w, p, _, bob, lamp) = scene();
        assert_eq!(said(&mut w, &p, bob, "take lamp"), "You take Brass Lamp.");
        assert_eq!(w.get(lamp).unwrap().location, bob);
    }

    #[test]
    fn something_sticky_goes_home_when_it_is_dropped() {
        let (mut w, p, alice, _, lamp) = scene();
        let mut flags = w.get(lamp).unwrap().flags;
        flags.set("STICKY").unwrap();
        w.set_flags(lamp, flags).unwrap();
        let study = w.create(ObjType::Room, "Study", alice).unwrap();
        w.set_home(lamp, study).unwrap();

        run(&mut w, &p, alice, "take lamp");
        assert!(said(&mut w, &p, alice, "drop lamp").contains("goes home"));
        assert_eq!(w.get(lamp).unwrap().location, study);
    }

    #[test]
    fn a_person_is_not_something_you_can_pick_up() {
        let (mut w, p, alice, _, _) = scene();
        assert_eq!(said(&mut w, &p, alice, "take Bob"), "Bob would object.");
    }

    #[test]
    fn a_room_and_a_way_out_are_not_things_you_can_carry() {
        let (mut w, p, alice, _, _) = scene();
        crate::db::grid::dig(&mut w, Dbref::LIMBO, crate::db::grid::Direction::North, "Hall", alice)
            .unwrap();
        assert!(said(&mut w, &p, alice, "take north").contains("not something you can carry"));
        assert!(said(&mut w, &p, alice, "take here").contains("not something you can carry"));
    }

    #[test]
    fn taking_what_you_already_have_says_so() {
        let (mut w, p, alice, _, _) = scene();
        run(&mut w, &p, alice, "take lamp");
        assert!(said(&mut w, &p, alice, "take lamp").contains("already carrying"));
    }

    #[test]
    fn dropping_what_you_are_not_carrying_says_so() {
        let (mut w, p, alice, _, _) = scene();
        assert!(
            said(&mut w, &p, alice, "drop lamp").contains("not carrying")
        );
    }

    #[test]
    fn something_can_be_handed_over() {
        let (mut w, p, alice, bob, lamp) = scene();
        run(&mut w, &p, alice, "take lamp");

        let out = run(&mut w, &p, alice, "give lamp to Bob");
        assert_eq!(out.lines_for(alice), vec!["You give Brass Lamp to Bob."]);
        assert_eq!(out.lines_for(bob), vec!["Alice gives you Brass Lamp."]);
        assert_eq!(w.get(lamp).unwrap().location, bob);
    }

    #[test]
    fn giving_reads_the_way_it_is_said_or_written() {
        let (mut w, p, alice, bob, lamp) = scene();
        run(&mut w, &p, alice, "take lamp");
        run(&mut w, &p, alice, "give lamp=Bob");
        assert_eq!(w.get(lamp).unwrap().location, bob);
    }

    #[test]
    fn you_cannot_give_something_to_someone_who_is_not_there() {
        let (mut w, p, alice, bob, _) = scene();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        w.move_to(bob, hall).unwrap();
        run(&mut w, &p, alice, "take lamp");
        assert!(said(&mut w, &p, alice, "give lamp to Bob").contains("There is no"));
    }

    #[test]
    fn examining_shows_what_a_builder_needs() {
        let (mut w, p, alice, _, lamp) = scene();
        w.set_attr(lamp, "DESC", "It is dented.", alice).unwrap();

        let text = said(&mut w, &p, alice, "examine lamp");
        assert!(text.contains("Brass Lamp(#"), "{text}");
        assert!(text.contains("Owner: Alice"), "{text}");
        assert!(text.contains("DESC: It is dented."), "{text}");
        assert!(text.contains("Home: Limbo"), "{text}");
    }

    #[test]
    fn examining_what_is_not_yours_shows_no_attributes() {
        // Examining is how a builder reads their own work, not how anyone
        // reads everyone's.
        let (mut w, p, _, bob, lamp) = scene();
        w.set_attr(lamp, "DESC", "It is dented.", Dbref::GOD).unwrap();

        let text = said(&mut w, &p, bob, "examine lamp");
        assert!(text.contains("Brass Lamp(#"), "{text}");
        assert!(!text.contains("DESC:"), "{text}");
    }

    #[test]
    fn examining_a_script_says_how_long_it_is_rather_than_printing_it() {
        let (mut w, p, alice, _, lamp) = scene();
        w.set_attr(lamp, "SCRIPT", "on arrive\n say \"hi\"\nend", alice)
            .unwrap();
        let text = said(&mut w, &p, alice, "examine lamp");
        assert!(text.contains("SCRIPT: 3 line(s)"), "{text}");
        assert!(!text.contains("say \"hi\""), "{text}");
    }

    #[test]
    fn examining_with_no_argument_examines_where_you_are() {
        let (mut w, p, alice, _, _) = scene();
        let text = said(&mut w, &p, alice, "examine");
        assert!(text.contains("Limbo(#2R)"), "{text}");
    }
}
