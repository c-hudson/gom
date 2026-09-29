//! Help, written by the rest of the program.
//!
//! Nothing here is a separate document to be kept in step. A command's help
//! comes from the command table, an attribute's from the registry, and the
//! language's from the lists the interpreter actually consults. Adding a
//! command or an attribute documents it; there is no second place to forget.
//!
//! What a person is shown reflects what they may do: `help` lists the commands
//! their profiles allow, because a list of things you cannot use is not help.

use super::{Command, Ctx, CmdResult, fail};
use crate::db::attr;
use crate::db::object::ObjType;
use crate::lang::host;
use crate::lang::script;
use crate::perm;

pub static COMMANDS: &[Command] = &[Command {
    name: "help",
    aliases: &["?"],
    help: "help [topic] — what there is, and how to use it.",
    handler: cmd_help,
}];

/// Topics that are not commands or attributes.
const TOPICS: &[(&str, &str)] = &[
    ("commands", "everything you may type"),
    ("attributes", "what an object can be given"),
    ("scripting", "the language objects are written in"),
    ("events", "what sets a script going"),
    ("verbs", "what a script can do"),
    ("functions", "what a script can work out"),
    ("profiles", "who is allowed what"),
    ("locks", "who may do what with a thing"),
];

fn cmd_help(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let topic = args.trim().to_lowercase();
    match topic.as_str() {
        "" => overview(ctx),
        "commands" => commands(ctx),
        "attributes" => attributes(ctx),
        "scripting" | "gomtalk" | "language" => scripting(ctx),
        "events" => events(ctx),
        "verbs" => list(ctx, "A script can do:", host::VERBS),
        "functions" => list(ctx, "A script can work out:", host::FUNCTIONS),
        "profiles" => profiles(ctx),
        "locks" | "lock" => locks(ctx),
        _ => specific(ctx, args.trim()),
    }
}

fn overview(ctx: &mut Ctx<'_>) -> CmdResult {
    ctx.reply("GOM — a world you can walk around in and build.");
    ctx.reply("");
    ctx.reply("  look          see where you are");
    ctx.reply("  north, n      go that way (also south, east, west)");
    ctx.reply("  say <words>   speak, or just \"words");
    ctx.reply("  who           see who is about");
    ctx.reply("");
    ctx.reply("help <topic> for more:");
    for (name, about) in TOPICS {
        ctx.reply(format!("  {name:<12}  {about}"));
    }
    ctx.reply("");
    ctx.reply("help <command> or help <attribute> for one thing in particular.");
    Ok(())
}

fn commands(ctx: &mut Ctx<'_>) -> CmdResult {
    // Only what this person may actually run: a list of things you cannot use
    // is not help.
    let mut plain = Vec::new();
    let mut building = Vec::new();
    for command in super::commands() {
        if !perm::may_run(ctx.world, ctx.actor, command.name) {
            continue;
        }
        if command.name.starts_with('@') {
            building.push(command.name);
        } else {
            plain.push(command.name);
        }
    }

    ctx.reply("What you may type:");
    ctx.reply(wrap(&plain));
    if !building.is_empty() {
        ctx.reply("");
        ctx.reply("For building:");
        ctx.reply(wrap(&building));
    }
    ctx.reply("");
    ctx.reply("help <command> for what one of them does.");
    Ok(())
}

fn locks(ctx: &mut Ctx<'_>) -> CmdResult {
    for line in [
        "Locks say who may do what with a thing, as TinyMUSH's do.",
        "",
        "  @lock[/type] <object>=<key>    set one",
        "  @lock[/type] <object>          see it",
        "  @unlock[/type] <object>        take it off",
        "",
        "Types, and what each guards:",
        "  default   picking it up; going through it, for an exit",
        "  enter     getting into it",
        "  leave     getting out of it",
        "  page      paging you, when set on yourself",
        "  use       double-clicking it, and words typed to it",
        "  give      giving it away, or putting it somewhere",
        "  receive   giving things to it, or putting things in it",
        "  drop      dropping it",
        "  tport     teleporting to it",
        "",
        "Keys:",
        "  Ada          is Ada, or carries Ada",
        "  =Ada         is Ada",
        "  +Brass Key   carries the Brass Key",
        "  $Box         has the same owner as the Box",
        "  @Box         passes the Box's own lock",
        "  SEX:m*       has SEX matching m* (* and ? are wildcards)",
        "  profile^admin  holds the admin profile",
        "  a & b, a | b, !a, (a)   and, or, not, grouping",
        "",
        "Names are turned into numbers when the lock is set. God passes every",
        "lock; a thing with no lock stops nobody. Whoever may change a container",
        "may always put things in it; a receive lock lets others in as well, and",
        "is asked of the one putting, not the thing put.",
        "FAIL and OFAIL say what happens on failing a default lock, EFAIL and",
        "OEFAIL an enter lock, LFAIL and OLFAIL a leave lock.",
        "",
        "TinyMUSH's evaluation locks (ATTR/value) are not here: they run MUSHcode,",
        "and GOM objects are written in GOMTalk, so there is no softcode to run.",
    ] {
        ctx.reply(line);
    }
    Ok(())
}

/// Lay names out in lines that fit a terminal.
fn wrap(names: &[&str]) -> String {
    let mut lines = Vec::new();
    let mut line = String::from("  ");
    for name in names {
        if line.len() + name.len() + 2 > 72 {
            lines.push(std::mem::replace(&mut line, String::from("  ")));
        }
        line.push_str(name);
        line.push_str("  ");
    }
    if !line.trim().is_empty() {
        lines.push(line);
    }
    lines.join("\n")
}

fn attributes(ctx: &mut Ctx<'_>) -> CmdResult {
    ctx.reply("What an object can be given:");
    for spec in attr::ATTR_SPECS.iter().filter(|s| s.user_settable()) {
        ctx.reply(format!("  {:<12}  {}", spec.name, first_sentence(spec.doc)));
    }
    ctx.reply("");
    ctx.reply("Set one with: @set <object>/<attribute>=<value>");
    ctx.reply("The server keeps others of its own, which nobody may change.");
    Ok(())
}

/// The first sentence of a doc, for a listing.
fn first_sentence(doc: &str) -> String {
    let tidy: String = doc.split_whitespace().collect::<Vec<_>>().join(" ");
    match tidy.find(". ") {
        Some(at) => tidy[..=at].to_string(),
        None => tidy,
    }
}

fn scripting(ctx: &mut Ctx<'_>) -> CmdResult {
    ctx.reply("GOMTalk — what objects are written in.");
    ctx.reply("");
    ctx.reply("  on arrive who");
    ctx.reply("    wait 2 seconds");
    ctx.reply("    say \"Welcome,\" && the name of who");
    ctx.reply("  end arrive");
    ctx.reply("");
    ctx.reply("Write one a line at a time with @program <object>=<line>,");
    ctx.reply("read it back with @program <object>, and check it with @check.");
    ctx.reply("@ps shows what is running; @kill stops one.");
    ctx.reply("");
    ctx.reply("  put 5 into count            remember something");
    ctx.reply("  put \"mossy\" into the desc of me   change a property");
    ctx.reply("  if a is b then …            ask a question");
    ctx.reply("  repeat with i = 1 to 5      do it again");
    ctx.reply("  exit repeat / return        stop early");
    ctx.reply("");
    ctx.reply(format!("Words you need not define: {}", host::WORDS.join(", ")));
    ctx.reply("help events, help verbs, help functions for the rest.");
    Ok(())
}

fn events(ctx: &mut Ctx<'_>) -> CmdResult {
    ctx.reply("What sets a script going:");
    for event in script::EVENTS {
        ctx.reply(format!("  on {event}"));
    }
    ctx.reply("");
    ctx.reply("An object is offered every event that happens where it is.");
    Ok(())
}

fn list(ctx: &mut Ctx<'_>, heading: &str, names: &[&str]) -> CmdResult {
    ctx.reply(heading);
    ctx.reply(wrap(names));
    Ok(())
}

fn profiles(ctx: &mut Ctx<'_>) -> CmdResult {
    let mut all = perm::profile::all(ctx.world);
    all.sort_by(|a, b| a.name.cmp(&b.name));

    ctx.reply("Who is allowed what:");
    for profile in &all {
        ctx.reply(format!("  {:<10}  {}", profile.name, profile.description));
    }
    let held = perm::profile::assigned_names(ctx.world, ctx.actor);
    ctx.reply("");
    ctx.reply(if held.is_empty() {
        "You hold none of them.".to_string()
    } else {
        format!("You hold: {}", held.join(", "))
    });
    Ok(())
}

/// Help for one command or one attribute.
fn specific(ctx: &mut Ctx<'_>, name: &str) -> CmdResult {
    if let Some(command) = super::commands()
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name) || c.aliases.iter().any(|a| a.eq_ignore_ascii_case(name)))
    {
        ctx.reply(command.help);
        if !command.aliases.is_empty() {
            ctx.reply(format!("Also: {}", command.aliases.join(", ")));
        }
        // Said plainly, because finding out by being refused is worse.
        if !perm::may_run(ctx.world, ctx.actor, command.name) {
            ctx.reply("You are not allowed to use it.");
        }
        return Ok(());
    }

    if let Some(spec) = attr::spec(name) {
        ctx.reply(format!("{} — an attribute.", spec.name));
        ctx.reply(spec.doc.split_whitespace().collect::<Vec<_>>().join(" "));
        let kinds: Vec<&str> = [
            ObjType::Room,
            ObjType::Player,
            ObjType::Thing,
            ObjType::Exit,
        ]
        .into_iter()
        .filter(|t| spec.applies(*t))
        .map(|t| t.name())
        .collect();
        ctx.reply(format!("On: {}", kinds.join(", ")));
        ctx.reply(if spec.user_settable() {
            format!("Starts as: \"{}\". Change it with @set.", spec.default)
        } else {
            "The server keeps this one; nobody may change it.".to_string()
        });
        return Ok(());
    }

    Err(fail(format!(
        "There is no help for \"{name}\". Try help on its own to see what there is."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Output, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::Dbref;
    use crate::db::world::World;
    use crate::session::Presence;

    fn scene() -> (World, Presence, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        let mut p = Presence::new();
        p.connect(alice, "10.0.0.1");
        (w, p, alice)
    }

    fn said(w: &mut World, p: &Presence, actor: Dbref, line: &str) -> String {
        let mut ctx = Ctx::new(w, p, actor);
        dispatch(&mut ctx, crate::cmd::commands(), line);
        let out: Output = ctx.out;
        out.lines_for(actor).join("\n")
    }

    #[test]
    fn help_on_its_own_says_what_there_is() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help");
        assert!(text.contains("look"), "{text}");
        for (topic, _) in TOPICS {
            assert!(text.contains(topic), "{topic} is not offered");
        }
    }

    #[test]
    fn the_short_way_of_asking_works_too() {
        let (mut w, p, alice) = scene();
        assert_eq!(said(&mut w, &p, alice, "?"), said(&mut w, &p, alice, "help"));
    }

    #[test]
    fn every_command_has_help_and_it_comes_from_the_command_table() {
        // There is no second document to keep in step.
        let (mut w, p, _) = scene();
        for command in crate::cmd::commands() {
            assert!(!command.help.is_empty(), "{} has no help", command.name);
            let text = said(&mut w, &p, Dbref::GOD, &format!("help {}", command.name));
            assert!(
                text.contains(command.help.split(" — ").next().unwrap_or(command.name)),
                "help {} gave: {text}",
                command.name
            );
        }
    }

    #[test]
    fn a_command_can_be_asked_about_by_any_of_its_names() {
        let (mut w, p, alice) = scene();
        let full = said(&mut w, &p, alice, "help look");
        let short = said(&mut w, &p, alice, "help l");
        assert_eq!(full, short);
        assert!(full.contains("Also: l"), "{full}");
    }

    #[test]
    fn the_command_list_shows_only_what_you_may_run() {
        // A list of things you cannot use is not help.
        let (mut w, p, alice) = scene();
        crate::perm::profile::assign(&mut w, alice, &["guest".into()]).unwrap();

        let text = said(&mut w, &p, alice, "help commands");
        assert!(text.contains("say"), "{text}");
        assert!(!text.contains("@dig"), "{text}");

        // God, who may run everything, sees it.
        let text = said(&mut w, &p, Dbref::GOD, "help commands");
        assert!(text.contains("@dig"), "{text}");
    }

    #[test]
    fn being_told_you_may_not_use_something_beats_finding_out_by_refusal() {
        let (mut w, p, alice) = scene();
        crate::perm::profile::assign(&mut w, alice, &["guest".into()]).unwrap();
        let text = said(&mut w, &p, alice, "help @dig");
        assert!(text.contains("@dig <name>=<direction>"), "{text}");
        assert!(text.contains("not allowed"), "{text}");
    }

    #[test]
    fn attributes_are_listed_from_the_registry() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help attributes");
        for spec in attr::ATTR_SPECS.iter().filter(|s| s.user_settable()) {
            assert!(text.contains(spec.name), "{} is not listed", spec.name);
        }
        // And the server's own are not offered as things to set.
        assert!(!text.contains("_PASSWORD"), "{text}");
    }

    #[test]
    fn one_attribute_can_be_asked_about() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help icon_size");
        assert!(text.contains("ICON_SIZE"), "{text}");
        assert!(text.contains("Starts as: \"64\""), "{text}");
        assert!(text.contains("thing"), "{text}");
    }

    #[test]
    fn an_attribute_the_server_keeps_says_so() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help _password");
        assert!(text.contains("nobody may change"), "{text}");
    }

    #[test]
    fn the_language_is_documented_from_what_the_interpreter_consults() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help scripting");
        assert!(text.contains("on arrive"), "{text}");
        assert!(text.contains("@program"), "{text}");

        let verbs = said(&mut w, &p, alice, "help verbs");
        for verb in host::VERBS {
            assert!(verbs.contains(verb), "{verb} is not listed");
        }
        let functions = said(&mut w, &p, alice, "help functions");
        for function in host::FUNCTIONS {
            assert!(functions.contains(function), "{function} is not listed");
        }
        let events = said(&mut w, &p, alice, "help events");
        for event in script::EVENTS {
            assert!(events.contains(event), "{event} is not listed");
        }
    }

    #[test]
    fn the_profiles_are_listed_with_what_you_hold() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help profiles");
        assert!(text.contains("guest"), "{text}");
        assert!(text.contains("You hold: player"), "{text}");
    }

    #[test]
    fn asking_about_something_that_is_not_there_says_where_to_look() {
        let (mut w, p, alice) = scene();
        let text = said(&mut w, &p, alice, "help frobnicate");
        assert!(text.contains("no help"), "{text}");
        assert!(text.contains("help on its own"), "{text}");
    }

    #[test]
    fn help_is_something_everyone_may_ask_for() {
        // Including a guest, who has the most need of it.
        let w = &mut scene().0;
        crate::perm::profile::seed(w);
        for name in ["guest", "player", "builder", "wizard", "admin"] {
            let profile = crate::perm::profile::get(w, name).unwrap();
            assert!(profile.commands.allows("help"), "{name} cannot ask for help");
        }
    }

    #[test]
    fn long_lists_are_wrapped_to_fit_a_terminal() {
        let many: Vec<&str> = vec!["averylongcommandname"; 12];
        let wrapped = wrap(&many);
        assert!(wrapped.contains('\n'), "it should have wrapped");
        for line in wrapped.lines() {
            assert!(line.len() <= 74, "line too long: {line:?}");
        }
    }
}
