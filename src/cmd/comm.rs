//! Talking.
//!
//! Everything here is addressed by dbref through the output buffer, never to a
//! socket, so a player holding both a telnet session and a browser tab hears
//! what is said once per connection rather than once per player.

use super::{Command, Ctx, CmdError, CmdResult, fail, look};
use crate::history::Kind;
use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use crate::session::brief_duration;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "say",
        aliases: &[],
        help: r#"say <text>  (or "text) — speak to everyone in the room."#,
        handler: cmd_say,
    },
    Command {
        name: "pose",
        aliases: &["emote"],
        help: "pose <action>  (or :action) — act something out.",
        handler: cmd_pose,
    },
    Command {
        name: "semipose",
        aliases: &[],
        help: "semipose <action>  (or ;action) — pose with no space after your name.",
        handler: cmd_semipose,
    },
    Command {
        name: "whisper",
        aliases: &[],
        help: "whisper <player>=<text> — speak quietly to someone in the room.",
        handler: cmd_whisper,
    },
    Command {
        name: "page",
        aliases: &["p"],
        help: "page <player>=<text> — reach someone anywhere in the world.",
        handler: cmd_page,
    },
    Command {
        name: "who",
        aliases: &["wh"],
        help: "who — list who is connected.",
        handler: cmd_who,
    },
];

fn cmd_say(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let text = args.trim();
    if text.is_empty() {
        return Err(CmdError::NeedsArgument("say <text>"));
    }
    let name = ctx.actor_name();
    ctx.reply(format!("You say, \"{text}\""));
    ctx.announce(format!("{name} says, \"{text}\""));
    ctx.remember(Kind::Speech, None, text);
    Ok(())
}

fn cmd_pose(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    pose(ctx, args, true)
}

fn cmd_semipose(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    pose(ctx, args, false)
}

/// A pose reads as a sentence beginning with the actor's name.
///
/// `spaced` is the difference between `Alice waves.` and `Alice's hat falls
/// off.` — the second needs the name to run straight into the text.
fn pose(ctx: &mut Ctx<'_>, args: &str, spaced: bool) -> CmdResult {
    let text = args.trim();
    if text.is_empty() {
        return Err(CmdError::NeedsArgument("pose <action>"));
    }
    let name = ctx.actor_name();
    let line = if spaced {
        format!("{name} {text}")
    } else {
        format!("{name}{text}")
    };
    // The poser sees exactly what everyone else sees, so there is never any
    // doubt about how it read.
    ctx.reply(line.clone());
    ctx.announce(line.clone());
    // The whole line, name and all: a pose *is* the sentence, and recording
    // only the tail would leave "waves" with nobody waving.
    ctx.remember(Kind::Speech, None, line);
    Ok(())
}

/// Split `target=message`, the form TinyMUSH uses for directed speech.
fn split_target(args: &str) -> Option<(&str, &str)> {
    let (who, what) = args.split_once('=')?;
    let who = who.trim();
    if who.is_empty() {
        return None;
    }
    Some((who, what.trim()))
}

fn cmd_whisper(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (name, text) = split_target(args)
        .ok_or(CmdError::NeedsArgument("whisper <player>=<text>"))?;

    // Whispering reaches only the room, which is what makes it different from
    // a page: you must be able to lean over to them.
    let target = look::resolve(ctx.world, ctx.actor, name)
        .filter(|t| ctx.world.is_type(*t, ObjType::Player))
        .filter(|t| ctx.world.get(*t).is_some_and(|o| o.location == ctx.location()))
        .ok_or_else(|| fail(format!("There is no \"{name}\" here.")))?;

    if target == ctx.actor {
        return Err(fail("You mutter to yourself."));
    }

    let speaker = ctx.actor_name();
    let target_name = ctx.world.expect(target)?.name.clone();
    ctx.reply(format!("You whisper, \"{text}\" to {target_name}."));
    ctx.out
        .to(target, format!("{speaker} whispers, \"{text}\""));
    // A whisper is directed speech, so it is logged as a page rather than as
    // something the room heard — because the room did not hear it.
    ctx.remember(Kind::Page, Some(target_name), text);
    Ok(())
}

fn cmd_page(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (name, text) = split_target(args).ok_or(CmdError::NeedsArgument("page <player>=<text>"))?;

    // A page reaches across the world, so it is matched against every
    // character by name rather than against what is in the room.
    let target = ctx
        .world
        .player_by_name(name)
        .or_else(|| {
            look::resolve(ctx.world, ctx.actor, name)
                .filter(|t| ctx.world.is_type(*t, ObjType::Player))
        })
        .ok_or_else(|| fail(format!("There is no player called \"{name}\".")))?;

    if target == ctx.actor {
        return Err(fail("You page yourself, and hear nothing back."));
    }

    let target_obj = ctx.world.expect(target)?;
    let target_name = target_obj.name.clone();

    if target_obj.has_flag("HAVEN") {
        return Err(fail(format!("{target_name} is not accepting pages.")));
    }
    if !ctx.presence.is_connected(target) {
        return Err(fail(format!("{target_name} is not connected.")));
    }

    let speaker = ctx.actor_name();
    ctx.reply(format!("You page {target_name}: {text}"));
    ctx.out.to(target, format!("{speaker} pages: {text}"));
    ctx.remember(Kind::Page, Some(target_name), text);
    Ok(())
}

fn cmd_who(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let filter = args.trim().to_lowercase();
    let connected = ctx.presence.connected();

    // A row per *connection*, not per player. Somebody logged in from a
    // terminal and a browser is one character in two places, and a list that
    // showed them once could not say that the browser has been idle for an
    // hour while the terminal is being typed at.
    let mut rows: Vec<String> = Vec::new();
    let mut people = 0usize;
    let mut connections = 0usize;
    for who in connected {
        let Some(obj) = ctx.world.get(who) else {
            continue;
        };
        if !filter.is_empty() && !obj.name.to_lowercase().starts_with(&filter) {
            continue;
        }
        let name = obj.name.clone();
        people += 1;
        for session in ctx.presence.sessions_for(who) {
            let (online, idle) = ctx.presence.session_times(session);
            rows.push(format!(
                "{name:<20} {:>8} {:>6}",
                brief_duration(online),
                brief_duration(idle)
            ));
            connections += 1;
        }
    }

    ctx.reply(format!(
        "{:<20} {:>8} {:>6}",
        "Player Name", "On For", "Idle"
    ));
    for row in rows {
        ctx.reply(row);
    }
    // Both numbers when they differ, because the rows and the count would
    // otherwise disagree and leave somebody counting.
    ctx.reply(if connections == people {
        match people {
            1 => "1 player connected.".to_string(),
            n => format!("{n} players connected."),
        }
    } else {
        format!(
            "{connections} connections from {people} player{}.",
            if people == 1 { "" } else { "s" }
        )
    });
    Ok(())
}

/// Everyone who can hear what is said in a room.
///
/// Objects are not addressed: things in a room are scenery until a script on
/// them says otherwise, which is what phase 6's `say_heard` event is for.
///
/// Consumed by the `say_heard` event dispatch in step 6.6.
#[allow(dead_code)]
pub fn listeners(world: &World, room: Dbref) -> Vec<Dbref> {
    world.get(room).map_or_else(Vec::new, |r| {
        r.contents
            .iter()
            .copied()
            .filter(|id| world.is_type(*id, ObjType::Player))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Output, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};
    use crate::session::Presence;

    /// Limbo with Alice and Bob in it, a Hall to the north, and everyone
    /// connected.
    fn scene() -> (World, Presence, Dbref, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        for who in [alice, bob] {
            crate::perm::profile::assign(&mut w, who, &["builder".into()]).unwrap();
        }
        w.move_to(alice, Dbref::LIMBO).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();

        let mut p = Presence::new();
        p.connect(Dbref::GOD, "console");
        p.connect(alice, "10.0.0.1");
        p.connect(bob, "10.0.0.2");
        (w, p, alice, bob, hall)
    }

    fn run(world: &mut World, presence: &Presence, actor: Dbref, line: &str) -> Output {
        let mut ctx = Ctx::new(world, presence, actor);
        dispatch(&mut ctx, crate::cmd::commands(), line);
        ctx.out
    }

    // ---- say ----

    #[test]
    fn saying_is_heard_by_the_room() {
        let (mut w, p, alice, bob, _) = scene();
        let out = run(&mut w, &p, alice, "say hello");
        assert_eq!(out.lines_for(alice), vec![r#"You say, "hello""#]);
        assert_eq!(out.lines_for(bob), vec![r#"Alice says, "hello""#]);
        assert_eq!(out.lines_for(Dbref::GOD), vec![r#"Alice says, "hello""#]);
    }

    #[test]
    fn saying_is_not_heard_from_another_room() {
        let (mut w, p, alice, bob, hall) = scene();
        w.move_to(bob, hall).unwrap();
        let out = run(&mut w, &p, alice, "say hello");
        assert!(out.lines_for(bob).is_empty());
    }

    #[test]
    fn the_quote_shorthand_and_the_verb_agree() {
        let (mut w, p, alice, _, _) = scene();
        let a = run(&mut w, &p, alice, r#""hello there"#);
        let b = run(&mut w, &p, alice, "say hello there");
        assert_eq!(a, b);
    }

    #[test]
    fn saying_nothing_asks_for_something_to_say() {
        let (mut w, p, alice, _, _) = scene();
        let out = run(&mut w, &p, alice, "say");
        assert_eq!(out.lines_for(alice), vec!["Usage: say <text>"]);
    }

    #[test]
    fn punctuation_and_quotes_in_speech_survive() {
        let (mut w, p, alice, bob, _) = scene();
        let out = run(&mut w, &p, alice, r#"say it's "fine", really"#);
        assert_eq!(
            out.lines_for(bob),
            vec![r#"Alice says, "it's "fine", really""#]
        );
    }

    // ---- pose ----

    #[test]
    fn posing_reads_as_a_sentence_and_the_poser_sees_it_too() {
        let (mut w, p, alice, bob, _) = scene();
        let out = run(&mut w, &p, alice, "pose waves slowly.");
        // Everyone sees the identical line, so there is no doubt how it read.
        assert_eq!(out.lines_for(alice), vec!["Alice waves slowly."]);
        assert_eq!(out.lines_for(bob), vec!["Alice waves slowly."]);
    }

    #[test]
    fn semipose_runs_the_name_into_the_text() {
        let (mut w, p, alice, bob, _) = scene();
        let out = run(&mut w, &p, alice, ";'s hat falls off.");
        assert_eq!(out.lines_for(bob), vec!["Alice's hat falls off."]);
    }

    #[test]
    fn the_pose_shorthands_reach_the_right_commands() {
        let (mut w, p, alice, bob, _) = scene();
        assert_eq!(
            run(&mut w, &p, alice, ":waves").lines_for(bob),
            vec!["Alice waves"]
        );
        assert_eq!(
            run(&mut w, &p, alice, "emote waves").lines_for(bob),
            vec!["Alice waves"]
        );
    }

    // ---- whisper ----

    #[test]
    fn whispering_reaches_only_its_target() {
        let (mut w, p, alice, bob, _) = scene();
        let out = run(&mut w, &p, alice, "whisper Bob=meet me later");
        assert_eq!(
            out.lines_for(alice),
            vec![r#"You whisper, "meet me later" to Bob."#]
        );
        assert_eq!(
            out.lines_for(bob),
            vec![r#"Alice whispers, "meet me later""#]
        );
        // God is in the room and hears nothing.
        assert!(out.lines_for(Dbref::GOD).is_empty());
    }

    #[test]
    fn whispering_needs_them_to_be_in_the_room() {
        let (mut w, p, alice, bob, hall) = scene();
        w.move_to(bob, hall).unwrap();
        let out = run(&mut w, &p, alice, "whisper Bob=hello");
        assert_eq!(out.lines_for(alice), vec![r#"There is no "Bob" here."#]);
        assert!(out.lines_for(bob).is_empty());
    }

    #[test]
    fn whispering_to_a_thing_is_refused() {
        let (mut w, p, alice, _, _) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        let out = run(&mut w, &p, alice, "whisper Rock=hello");
        assert_eq!(out.lines_for(alice), vec![r#"There is no "Rock" here."#]);
    }

    #[test]
    fn whispering_without_the_equals_sign_shows_the_form() {
        let (mut w, p, alice, _, _) = scene();
        for line in ["whisper Bob hello", "whisper", "whisper =hello"] {
            let out = run(&mut w, &p, alice, line);
            assert_eq!(
                out.lines_for(alice),
                vec!["Usage: whisper <player>=<text>"],
                "on {line}"
            );
        }
    }

    // ---- page ----

    #[test]
    fn paging_crosses_rooms() {
        let (mut w, p, alice, bob, hall) = scene();
        w.move_to(bob, hall).unwrap();
        let out = run(&mut w, &p, alice, "page Bob=where are you?");
        assert_eq!(out.lines_for(alice), vec!["You page Bob: where are you?"]);
        assert_eq!(out.lines_for(bob), vec!["Alice pages: where are you?"]);
    }

    #[test]
    fn paging_someone_who_is_not_connected_says_so() {
        let (mut w, p, alice, bob, _) = scene();
        let mut p = p;
        p.disconnect_all(bob);
        let out = run(&mut w, &p, alice, "page Bob=hello");
        assert_eq!(out.lines_for(alice), vec!["Bob is not connected."]);
        assert!(out.lines_for(bob).is_empty());
    }

    #[test]
    fn a_haven_player_refuses_pages() {
        let (mut w, p, alice, bob, _) = scene();
        let mut flags = w.get(bob).unwrap().flags;
        flags.set("HAVEN").unwrap();
        w.set_flags(bob, flags).unwrap();

        let out = run(&mut w, &p, alice, "page Bob=hello");
        assert_eq!(out.lines_for(alice), vec!["Bob is not accepting pages."]);
        assert!(out.lines_for(bob).is_empty());
    }

    #[test]
    fn paging_a_stranger_says_who_is_missing() {
        let (mut w, p, alice, _, _) = scene();
        let out = run(&mut w, &p, alice, "page Mallory=hello");
        assert_eq!(
            out.lines_for(alice),
            vec![r#"There is no player called "Mallory"."#]
        );
    }

    #[test]
    fn paging_yourself_is_gently_refused() {
        let (mut w, p, alice, _, _) = scene();
        let out = run(&mut w, &p, alice, "page Alice=hello");
        assert_eq!(
            out.lines_for(alice),
            vec!["You page yourself, and hear nothing back."]
        );
    }

    // ---- who ----

    #[test]
    fn who_lists_everyone_connected() {
        let (mut w, p, alice, _, _) = scene();
        let out = run(&mut w, &p, alice, "who");
        let lines = out.lines_for(alice);
        assert!(lines[0].starts_with("Player Name"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("God")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Alice")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Bob")), "{lines:?}");
        assert_eq!(lines.last().unwrap(), &"3 players connected.");
    }

    #[test]
    fn who_omits_the_disconnected() {
        let (mut w, p, alice, bob, _) = scene();
        let mut p = p;
        p.disconnect_all(bob);
        let lines = run(&mut w, &p, alice, "who").lines_for(alice).join("\n");
        assert!(!lines.contains("Bob"), "{lines}");
        assert!(lines.contains("2 players connected."), "{lines}");
    }

    #[test]
    fn who_can_be_narrowed_by_name() {
        let (mut w, p, alice, _, _) = scene();
        let lines = run(&mut w, &p, alice, "who al").lines_for(alice).join("\n");
        assert!(lines.contains("Alice"), "{lines}");
        assert!(!lines.contains("Bob"), "{lines}");
        assert!(lines.contains("1 player connected."), "{lines}");
    }

    #[test]
    fn who_says_none_rather_than_nothing_when_the_world_is_empty() {
        let (mut w, _, alice, _, _) = scene();
        let empty = Presence::new();
        let out = run(&mut w, &empty, alice, "who");
        let lines = out.lines_for(alice);
        assert_eq!(lines.last().unwrap(), &"0 players connected.");
    }

    #[test]
    fn who_lists_every_connection_a_player_holds() {
        // A row per connection, the way TinyMUSH does it. Somebody logged in
        // from a terminal and a browser is one character in two places, and a
        // list that showed them once could not say that the browser has been
        // idle for an hour while the terminal is being typed at.
        let (mut w, p, alice, _, _) = scene();
        let mut p = p;
        p.connect(alice, "second-window");
        let lines = run(&mut w, &p, alice, "who").lines_for(alice).join("\n");
        assert_eq!(lines.matches("Alice").count(), 2, "{lines}");
        // Both numbers, because the rows and a single count would otherwise
        // disagree and leave somebody counting.
        assert!(lines.contains("4 connections from 3 players."), "{lines}");
    }

    #[test]
    fn who_says_players_plainly_when_nobody_has_two_windows() {
        // The ordinary case should not be made to read like the unusual one.
        let (mut w, p, alice, _, _) = scene();
        let lines = run(&mut w, &p, alice, "who").lines_for(alice).join("\n");
        assert!(lines.contains("3 players connected."), "{lines}");
        assert!(!lines.contains("connections from"), "{lines}");
    }

    // ---- listeners ----

    #[test]
    fn only_players_hear_what_is_said() {
        let (mut w, _, _, _, _) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        let heard = listeners(&w, Dbref::LIMBO);
        assert!(!heard.contains(&rock));
        assert_eq!(heard.len(), 3);
        assert!(listeners(&w, Dbref(999)).is_empty());
    }
}
