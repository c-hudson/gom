//! Talking.
//!
//! Everything here is addressed by dbref through the output buffer, never to a
//! socket, so a player holding both a telnet session and a browser tab hears
//! what is said once per connection rather than once per player.

use super::{Command, Ctx, CmdError, CmdResult, fail, look};
use crate::history::Kind;
use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use crate::session::{idle_for, on_for};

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

/// Which of the four ways of talking a line was said in, and to whom.
///
/// Kept so that a line can be worded again after it has been changed. The
/// words are the only thing an edit may touch: who said it, how, and to whom
/// stay exactly as they were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Speech {
    Say,
    Pose { spaced: bool },
    Whisper { to: String },
    Page { to: String },
}

impl Speech {
    /// What the audit log calls it, and who it was to.
    pub fn kind(&self) -> (Kind, Option<String>) {
        match self {
            Speech::Say | Speech::Pose { .. } => (Kind::Speech, None),
            Speech::Whisper { to } | Speech::Page { to } => (Kind::Page, Some(to.clone())),
        }
    }
}

/// The line somebody sees for something said.
///
/// `own` is the speaker's own copy, in the second person. One function for
/// the first time a line is said and for every time it is changed, so an
/// edited line can never read differently from how it would have read had it
/// been typed that way.
pub fn render(speech: &Speech, speaker: &str, text: &str, own: bool) -> String {
    match (speech, own) {
        (Speech::Say, true) => format!("You say, \"{text}\""),
        (Speech::Say, false) => format!("{speaker} says, \"{text}\""),
        // The poser sees exactly what everyone else sees, so there is never
        // any doubt about how it read.
        (Speech::Pose { spaced: true }, _) => format!("{speaker} {text}"),
        (Speech::Pose { spaced: false }, _) => format!("{speaker}{text}"),
        (Speech::Whisper { to }, true) => format!("You whisper, \"{text}\" to {to}."),
        (Speech::Whisper { .. }, false) => format!("{speaker} whispers, \"{text}\""),
        (Speech::Page { to }, true) => format!("You page {to}: {text}"),
        (Speech::Page { .. }, false) => format!("{speaker} pages: {text}"),
    }
}

fn cmd_say(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let text = args.trim();
    if text.is_empty() {
        return Err(CmdError::NeedsArgument("say <text>"));
    }
    let name = ctx.actor_name();
    let speech = Speech::Say;
    ctx.reply(render(&speech, &name, text, true));
    ctx.announce(render(&speech, &name, text, false));
    ctx.remember(Kind::Speech, None, text);
    ctx.spoke(speech, text);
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
    let speech = Speech::Pose { spaced };
    let line = render(&speech, &name, text, false);
    ctx.reply(line.clone());
    ctx.announce(line.clone());
    // The whole line, name and all: a pose *is* the sentence, and recording
    // only the tail would leave "waves" with nobody waving.
    ctx.remember(Kind::Speech, None, line);
    ctx.spoke(speech, text);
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
    let speech = Speech::Whisper { to: target_name.clone() };
    ctx.reply(render(&speech, &speaker, text, true));
    ctx.out.to(target, render(&speech, &speaker, text, false));
    // A whisper is directed speech, so it is logged as a page rather than as
    // something the room heard — because the room did not hear it.
    ctx.remember(Kind::Page, Some(target_name), text);
    ctx.spoke(speech, text);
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
    // And someone may be taking pages from some people and not others.
    if !crate::perm::lock::passes(ctx.world, ctx.actor, target, crate::perm::lock::LockType::Page) {
        return Err(fail(format!("{target_name} is not accepting pages.")));
    }
    if !ctx.presence.is_connected(target) {
        return Err(fail(format!("{target_name} is not connected.")));
    }

    let speaker = ctx.actor_name();
    let speech = Speech::Page { to: target_name.clone() };
    ctx.reply(render(&speech, &speaker, text, true));
    ctx.out.to(target, render(&speech, &speaker, text, false));
    ctx.remember(Kind::Page, Some(target_name), text);
    ctx.spoke(speech, text);
    Ok(())
}

fn cmd_who(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let filter = args.trim().to_lowercase();
    let connected = ctx.presence.connected();

    // TinyMUSH's WHO has two shapes, and which one you get is a permission:
    // `Doing` for everybody, and `Room  Cmds  Host` for a wizard. The
    // permission here is `@hosts` — "may this person be shown where somebody
    // connected from" — because that is exactly what the third column is, and
    // the profile system exists so that who-may-do-what is configuration
    // rather than code.
    let wizard = crate::perm::may_see_hosts(ctx.world, ctx.actor);

    // A row per *connection*, not per player. Somebody logged in from a
    // terminal and a browser is one character in two places, and a list that
    // showed them once could not say that the browser has been idle for an
    // hour while the terminal is being typed at. TinyMUSH walks its descriptor
    // list for the same reason.
    let mut rows: Vec<(time::OffsetDateTime, String)> = Vec::new();
    let mut count = 0usize;
    for who in connected {
        let Some(obj) = ctx.world.get(who) else {
            continue;
        };
        // Somebody hidden is not on the list and is not in the count either —
        // a WHO that said "3 players" and named two would be a worse secret
        // than none. A wizard sees them, with a `D` against the row.
        let hidden = obj.has_flag("DARK");
        if hidden && !wizard {
            continue;
        }
        let matched = filter.is_empty() || obj.name.to_lowercase().starts_with(&filter);
        // Sixteen characters of name and no more, the width of the column:
        // TinyMUSH cuts a longer one off rather than pushing `On For` along.
        let name: String = obj.name.chars().take(NAME_WIDTH).collect();
        let room = obj.location.as_i64();
        for session in ctx.presence.sessions_for(who) {
            // Counted before the name filter, the way TinyMUSH counts: the
            // last line says how many people are logged in, not how many rows
            // it printed, so `who al` narrows the list and leaves it alone.
            count += 1;
            if !matched {
                continue;
            }
            let (online, idle) = ctx.presence.session_times(session);
            let (online, idle) = (on_for(online), idle_for(idle));
            rows.push((session.connected_at, if wizard {
                // `D` for somebody hidden. TinyMUSH puts three more letters in
                // this column — auto-dark, unfindable, suspect — and GOM has
                // no such flags, so the column is one letter wide in practice
                // and three wide on the page, which is what keeps `Room`
                // underneath its heading.
                let flags = if hidden { "D" } else { "" };
                // And the column after the command count is TinyMUSH's for
                // what it knows about the *site* — forbidden, registration,
                // suspect, guest. GOM classifies no sites, so it is blank and
                // still three wide, because `Host` is written above it.
                format!(
                    "{name:<NAME_WIDTH$}{online:>9} {idle:>4}{flags:<3}#{room:<6}{:>5}{:>3}{:<25}",
                    session.commands, "", session.host
                )
            } else {
                // Two spaces after `Idle` and then the DOING, which is where a
                // wizard's WHO puts its flags column. Nothing sets a DOING
                // here yet, so what follows the spaces is empty — and the
                // spaces stay, because the row is the format rather than what
                // happens to be in it today.
                format!("{name:<NAME_WIDTH$}{online:>9} {idle:>4}  ")
            }));
        }
    }

    // Newest connection at the top and the longest-connected at the bottom,
    // the order TinyMUSH's descriptor list comes out in. Stable, so two who
    // arrived in the same instant keep their dbref order.
    rows.sort_by(|a, b| b.0.cmp(&a.0));

    // The header is one literal string in TinyMUSH with the tail chosen from
    // who is asking. The space before `Doing` is the narrower of two: a
    // wizard, who gets a flags column, is given the wider tail instead.
    ctx.reply(if wizard {
        "Player Name        On For Idle   Room    Cmds   Host".to_string()
    } else {
        "Player Name        On For Idle  Doing".to_string()
    });
    for (_, row) in rows {
        ctx.reply(row);
    }

    // `record` is the high-water mark since the server started, and there is
    // no ceiling on connections here, so the maximum is "no".
    ctx.reply(format!(
        "{count} Player{}logged in, {} record, no maximum.",
        if count == 1 { " " } else { "s " },
        ctx.presence.record()
    ));
    Ok(())
}

/// The width of the `Player Name` column, and so the longest name `who` shows.
const NAME_WIDTH: usize = 16;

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
    fn who_is_laid_out_the_way_tinymush_lays_it_out() {
        // The header is TinyMUSH's literal string, and the columns underneath
        // are its `%-16s%9s %4s  %s`: sixteen for the name, nine for `On For`
        // right against its heading, a space, four for `Idle`, then the two
        // spaces before a DOING.
        let (mut w, p, alice, _, _) = scene();
        let out = run(&mut w, &p, alice, "who");
        let lines = out.lines_for(alice);
        assert_eq!(lines[0], "Player Name        On For Idle  Doing");
        let row = lines.iter().find(|l| l.starts_with("Alice")).unwrap();
        assert_eq!(*row, "Alice               00:00   0s  ");
        // The heading and the figure under it end in the same column.
        assert_eq!(lines[0].find("On For").unwrap() + 6, row.find("00:00").unwrap() + 5);
        assert_eq!(lines[0].find("Idle").unwrap() + 4, row.find("0s").unwrap() + 2);
    }

    #[test]
    fn who_lists_everyone_connected() {
        let (mut w, p, alice, _, _) = scene();
        let out = run(&mut w, &p, alice, "who");
        let lines = out.lines_for(alice);
        assert!(lines[0].starts_with("Player Name"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("God")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Alice")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("Bob")), "{lines:?}");
        assert_eq!(
            lines.last().unwrap(),
            &"3 Players logged in, 3 record, no maximum."
        );
    }

    #[test]
    fn a_long_name_is_cut_to_the_width_of_the_column() {
        // TinyMUSH's trimmed_name(): sixteen characters, and the rest of the
        // row keeps its place rather than being pushed along by one name.
        let (mut w, p, alice, _, _) = scene();
        let long = w
            .create(ObjType::Player, "Bartholomew_Constantine", Dbref::GOD)
            .unwrap();
        let mut p = p;
        p.connect(long, "10.0.0.3");
        let out = run(&mut w, &p, alice, "who");
        let lines = out.lines_for(alice);
        let row = lines.iter().find(|l| l.starts_with("Barth")).unwrap();
        assert_eq!(*row, "Bartholomew_Cons    00:00   0s  ");
        // Cut, not wrapped and not allowed to push `On For` along.
        assert!(!row.contains("tantine"), "{row}");
    }

    #[test]
    fn who_omits_the_disconnected_but_remembers_the_record() {
        let (mut w, p, alice, bob, _) = scene();
        let mut p = p;
        p.disconnect_all(bob);
        let lines = run(&mut w, &p, alice, "who").lines_for(alice).join("\n");
        assert!(!lines.contains("Bob"), "{lines}");
        // Three were on at once earlier, and the record says so.
        assert!(
            lines.contains("2 Players logged in, 3 record, no maximum."),
            "{lines}"
        );
    }

    #[test]
    fn who_can_be_narrowed_by_name() {
        let (mut w, p, alice, _, _) = scene();
        let lines = run(&mut w, &p, alice, "who al").lines_for(alice).join("\n");
        assert!(lines.contains("Alice"), "{lines}");
        assert!(!lines.contains("Bob"), "{lines}");
        // The count is of everybody logged in, not of the rows just printed —
        // TinyMUSH counts each connection before it looks at the name it was
        // asked about.
        assert!(
            lines.contains("3 Players logged in, 3 record, no maximum."),
            "{lines}"
        );
    }

    #[test]
    fn who_says_none_rather_than_nothing_when_the_world_is_empty() {
        let (mut w, _, alice, _, _) = scene();
        let empty = Presence::new();
        let out = run(&mut w, &empty, alice, "who");
        let lines = out.lines_for(alice);
        assert_eq!(
            lines.last().unwrap(),
            &"0 Players logged in, 0 record, no maximum."
        );
    }

    #[test]
    fn one_player_is_singular() {
        // "1 Player logged in", not "1 Players" — the plural and the space
        // after it are one and the same choice in TinyMUSH.
        let (mut w, _, alice, _, _) = scene();
        let mut p = Presence::new();
        p.connect(alice, "10.0.0.1");
        let out = run(&mut w, &p, alice, "who");
        let lines = out.lines_for(alice);
        assert_eq!(
            lines.last().unwrap(),
            &"1 Player logged in, 1 record, no maximum."
        );
    }

    // ---- The wizard's WHO ----
    //
    // TinyMUSH prints two different lists and chooses between them by
    // permission. God and admin hold every command, `@hosts` among them, so
    // they get the wider one; a builder does not.

    /// The column a heading starts in, so a row can be held to it.
    fn column_of(header: &str, heading: &str) -> usize {
        header.find(heading).unwrap_or_else(|| panic!("no {heading} in {header:?}"))
    }

    #[test]
    fn a_wizard_is_shown_the_room_the_count_and_the_host() {
        let (mut w, p, _, _, _) = scene();
        let out = run(&mut w, &p, Dbref::GOD, "who");
        let lines = out.lines_for(Dbref::GOD);
        assert_eq!(lines[0], "Player Name        On For Idle   Room    Cmds   Host");

        let row = lines.iter().find(|l| l.starts_with("God")).unwrap();
        // Each value under the heading that names it: the dbref begins where
        // `Room` begins, the count ends where `Cmds` ends, and the address
        // begins where `Host` does.
        assert_eq!(row.find('#').unwrap(), column_of(lines[0], "Room"));
        assert_eq!(row.find("console").unwrap(), column_of(lines[0], "Host"));
        assert!(row.contains(&format!("#{}", Dbref::LIMBO.as_i64())), "{row}");
        // Trimmed of the padding `%-25s` leaves behind, the row ends with it.
        assert_eq!(row.trim_end(), format!("{}console", &row[..row.find("console").unwrap()]));
    }

    #[test]
    fn an_ordinary_list_says_nothing_about_where_anybody_is() {
        // The narrower list is not the wider one with columns hidden: an
        // address is a permission, and a room is not on it either.
        let (mut w, p, alice, _, _) = scene();
        let lines = run(&mut w, &p, alice, "who").lines_for(alice).join("\n");
        assert!(lines.contains("Doing"), "{lines}");
        assert!(!lines.contains("Host"), "{lines}");
        assert!(!lines.contains("10.0.0."), "an address reached a builder: {lines}");
        assert!(!lines.contains("console"), "{lines}");
    }

    #[test]
    fn the_command_count_is_this_connection_and_not_this_person() {
        let (mut w, p, alice, _, _) = scene();
        let mut p = p;
        let second = p.connect(alice, "second-window");
        p.touch_session(alice, second);
        p.touch_session(alice, second);

        let out = run(&mut w, &p, Dbref::GOD, "who");
        let lines = out.lines_for(Dbref::GOD);
        let counts: Vec<&str> = lines
            .iter()
            .filter(|l| l.starts_with("Alice"))
            .map(|l| l.split_whitespace().last().unwrap())
            .collect();
        // Two windows, and the typing happened in one of them. The newer
        // window is listed first.
        assert_eq!(counts, vec!["second-window", "10.0.0.1"], "{lines:?}");
        // `contains`, not `ends_with`: the host column is padded to its
        // twenty-five characters like TinyMUSH's, so the row ends in spaces.
        let busy = lines.iter().find(|l| l.contains("second-window")).unwrap();
        let quiet = lines.iter().find(|l| l.contains("10.0.0.1")).unwrap();
        assert!(busy.contains("    2"), "{busy}");
        assert!(quiet.contains("    0"), "{quiet}");
    }

    #[test]
    fn somebody_hidden_is_off_the_list_and_out_of_the_count() {
        let (mut w, p, alice, bob, _) = scene();
        let mut flags = w.get(bob).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(bob, flags).unwrap();

        // Not named, and not counted either — a list that said three and
        // named two would be a worse secret than none.
        let lines = run(&mut w, &p, alice, "who").lines_for(alice).join("\n");
        assert!(!lines.contains("Bob"), "{lines}");
        assert!(lines.contains("2 Players logged in"), "{lines}");

        // A wizard sees them, with the letter TinyMUSH marks them with.
        let seen = run(&mut w, &p, Dbref::GOD, "who").lines_for(Dbref::GOD).join("\n");
        assert!(seen.contains("3 Players logged in"), "{seen}");
        let row = seen.lines().find(|l| l.starts_with("Bob")).expect("{seen}");
        assert!(row.contains("D  #"), "no D against a hidden row: {row}");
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
        // And counted per connection too, which is what makes the rows and
        // the last line agree.
        assert!(
            lines.contains("4 Players logged in, 4 record, no maximum."),
            "{lines}"
        );
    }

    #[test]
    fn who_puts_the_longest_connected_at_the_bottom() {
        let (mut w, _, alice, bob, _) = scene();
        let now = time::OffsetDateTime::now_utc();
        let mut p = Presence::new();
        p.connect_at(bob, "10.0.0.2", now - time::Duration::hours(3));
        p.connect_at(Dbref::GOD, "console", now - time::Duration::minutes(5));
        p.connect_at(alice, "10.0.0.1", now - time::Duration::hours(1));
        for asker in [alice, Dbref::GOD] {
            let out = run(&mut w, &p, asker, "who");
            let lines = out.lines_for(asker);
            let names: Vec<&str> = lines[1..lines.len() - 1]
                .iter()
                .map(|l| l.split_whitespace().next().unwrap())
                .collect();
            assert_eq!(names, vec!["God", "Alice", "Bob"], "{lines:?}");
        }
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
