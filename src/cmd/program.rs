//! Writing scripts from inside the world.
//!
//! A telnet session has no editor, so a script is built a line at a time — the
//! way MUDs have always done it. The browser gets something better later; this
//! has to work with nothing but a prompt.

use super::{Command, Ctx, CmdError, CmdResult, controls, fail, look};
use crate::db::object::Dbref;
use crate::lang::compiler;
use crate::lang::script;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@program",
        aliases: &["@prog"],
        help: "@program <object> — show its script. \
               @program <object>=<line> — add a line. \
               @program <object>= — clear it.",
        handler: cmd_program,
    },
    Command {
        name: "@unprogram",
        aliases: &[],
        help: "@unprogram <object> — remove its script entirely.",
        handler: cmd_unprogram,
    },
    Command {
        name: "@ps",
        aliases: &["@scripts"],
        help: "@ps — list the scripts that are running.",
        handler: cmd_ps,
    },
    Command {
        name: "@kill",
        aliases: &[],
        help: "@kill <number> — stop a running script.",
        handler: cmd_kill,
    },
    Command {
        name: "@check",
        aliases: &[],
        help: "@check <object> — read its script and say whether it makes sense.",
        handler: cmd_check,
    },
];

/// Find something the actor controls.
fn target(ctx: &Ctx<'_>, name: &str) -> Result<Dbref, CmdError> {
    let found = look::resolve(ctx.world, ctx.actor, name)
        .ok_or_else(|| fail(format!("You see no \"{name}\" here.")))?;
    if !controls(ctx.world, ctx.actor, found) {
        let what = ctx.world.expect(found)?.name.clone();
        return Err(fail(format!("You do not control {what}.")));
    }
    Ok(found)
}

fn cmd_program(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    match args.split_once('=') {
        None => {
            let what = args.trim();
            if what.is_empty() {
                return Err(CmdError::NeedsArgument("@program <object>[=<line>]"));
            }
            show(ctx, target(ctx, what)?)
        }
        Some((what, line)) => {
            let id = target(ctx, what.trim())?;
            if line.trim().is_empty() && line.is_empty() {
                return clear(ctx, id);
            }
            append(ctx, id, line)
        }
    }
}

fn show(ctx: &mut Ctx<'_>, id: Dbref) -> CmdResult {
    let name = ctx.world.expect(id)?.name.clone();
    let Some(source) = script::source_of(ctx.world, id) else {
        ctx.reply(format!("{name} has no script."));
        return Ok(());
    };

    ctx.reply(format!("Script on {name}:"));
    for (at, line) in source.lines().enumerate() {
        // Numbered, because an error will name a line and there is no editor
        // here to count them in.
        ctx.reply(format!("{:>3}  {line}", at + 1));
    }
    report(ctx, &source);
    Ok(())
}

fn append(ctx: &mut Ctx<'_>, id: Dbref, line: &str) -> CmdResult {
    let existing = script::source_of(ctx.world, id).unwrap_or_default();
    let source = if existing.is_empty() {
        line.to_string()
    } else {
        format!("{existing}\n{line}")
    };
    let actor = ctx.actor;
    ctx.world
        .set_attr(id, script::ATTR, source.clone(), actor)?;

    let number = source.lines().count();
    ctx.reply(format!("{number:>3}  {line}"));
    // Checked after every line, so a mistake is reported where it was made
    // rather than at the end of an afternoon's typing.
    report(ctx, &source);
    Ok(())
}

fn clear(ctx: &mut Ctx<'_>, id: Dbref) -> CmdResult {
    let actor = ctx.actor;
    ctx.world.set_attr(id, script::ATTR, "", actor)?;
    let name = ctx.world.expect(id)?.name.clone();
    ctx.reply(format!("Script on {name} cleared."));
    Ok(())
}

fn cmd_unprogram(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("@unprogram <object>"));
    }
    let id = target(ctx, what)?;
    clear(ctx, id)
}

fn cmd_check(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("@check <object>"));
    }
    let id = target(ctx, what)?;
    let name = ctx.world.expect(id)?.name.clone();

    let Some(source) = script::source_of(ctx.world, id) else {
        ctx.reply(format!("{name} has no script."));
        return Ok(());
    };
    match compiler::build(&source) {
        Ok(program) => {
            let events = program.events();
            ctx.reply(if events.is_empty() {
                format!("{name}'s script makes sense, but answers to nothing.")
            } else {
                format!("{name} answers to: {}", events.join(", "))
            });
        }
        Err(e) => ctx.reply(format!("{name}'s script will not run: {e}")),
    }
    Ok(())
}

fn cmd_ps(ctx: &mut Ctx<'_>, _: &str) -> CmdResult {
    // Everyone sees their own; whoever may change a thing may see its scripts.
    let mut rows = Vec::new();
    for process in ctx.scripts.iter() {
        if !controls(ctx.world, ctx.actor, process.object) {
            continue;
        }
        let name = ctx
            .world
            .get(process.object)
            .map_or_else(|| process.object.to_string(), |o| o.name.clone());
        let state = match &process.state {
            crate::lang::sched::State::Sleeping { .. } => "waiting",
            crate::lang::sched::State::Blocked { .. } => "outside",
            crate::lang::sched::State::Ready => "running",
            crate::lang::sched::State::Finished => "done",
            crate::lang::sched::State::Failed(_) => "stopped",
        };
        rows.push(format!(
            "{:>4}  {:<16} {:<12} {:<8} line {}",
            process.pid, name, process.event, state, process.line()
        ));
    }

    if rows.is_empty() {
        ctx.reply("Nothing of yours is running.");
        return Ok(());
    }
    ctx.reply(format!(
        "{:>4}  {:<16} {:<12} {:<8} {}",
        "No.", "On", "Event", "State", "At"
    ));
    for row in rows {
        ctx.reply(row);
    }
    Ok(())
}

fn cmd_kill(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let number = args.trim();
    if number.is_empty() {
        return Err(CmdError::NeedsArgument("@kill <number>"));
    }
    let pid: u64 = number
        .parse()
        .map_err(|_| fail(format!("\"{number}\" is not a script number. Try @ps.")))?;

    let Some(process) = ctx.scripts.get(pid) else {
        return Err(fail(format!("There is no script number {pid}.")));
    };
    let object = process.object;
    if !controls(ctx.world, ctx.actor, object) {
        return Err(fail("That is not yours to stop."));
    }
    let name = ctx
        .world
        .get(object)
        .map_or_else(|| object.to_string(), |o| o.name.clone());

    ctx.kill_script = Some(pid);
    ctx.reply(format!("Stopped script {pid} on {name}."));
    Ok(())
}

/// Say whether a script makes sense, without repeating what is fine.
fn report(ctx: &mut Ctx<'_>, source: &str) {
    if let Err(e) = compiler::build(source) {
        ctx.reply(format!("(not yet: {e})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Output, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;
    use crate::db::world::World;
    use crate::session::Presence;

    fn scene() -> (World, Presence, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, alice, &["builder".into()]).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let mut p = Presence::new();
        p.connect(alice, "10.0.0.1");
        (w, p, alice, lamp)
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
    fn a_script_is_written_a_line_at_a_time() {
        let (mut w, p, alice, lamp) = scene();
        run(&mut w, &p, alice, "@program Lamp=on arrive");
        run(&mut w, &p, alice, "@program Lamp=  say \"hello\"");
        run(&mut w, &p, alice, "@program Lamp=end arrive");

        let source = script::source_of(&w, lamp).unwrap();
        assert_eq!(source, "on arrive\n  say \"hello\"\nend arrive");
    }

    #[test]
    fn each_line_is_numbered_as_it_is_added() {
        let (mut w, p, alice, _) = scene();
        // The first line of the reply is the line, numbered; anything after it
        // is a note about the script not yet being finished.
        let first = said(&mut w, &p, alice, "@program Lamp=on arrive");
        assert_eq!(first.lines().next().unwrap(), "  1  on arrive");

        let second = said(&mut w, &p, alice, "@program Lamp=end arrive");
        assert_eq!(second.lines().next().unwrap(), "  2  end arrive");
        // And now it is finished, so there is nothing more to say.
        assert_eq!(second.lines().count(), 1, "{second}");
    }

    #[test]
    fn a_mistake_is_reported_where_it_was_made() {
        // Rather than at the end of an afternoon's typing.
        let (mut w, p, alice, _) = scene();
        run(&mut w, &p, alice, "@program Lamp=on arrive");
        let reply = said(&mut w, &p, alice, "@program Lamp=  put 5 count");
        assert!(reply.contains("not yet"), "{reply}");
        assert!(reply.contains("into"), "{reply}");
    }

    #[test]
    fn an_unfinished_script_is_reported_as_such() {
        let (mut w, p, alice, _) = scene();
        let reply = said(&mut w, &p, alice, "@program Lamp=on arrive");
        assert!(reply.contains("never closed"), "{reply}");
    }

    #[test]
    fn a_script_can_be_read_back_with_line_numbers() {
        let (mut w, p, alice, _) = scene();
        run(&mut w, &p, alice, "@program Lamp=on arrive");
        run(&mut w, &p, alice, "@program Lamp=  say \"hello\"");
        run(&mut w, &p, alice, "@program Lamp=end arrive");

        let shown = said(&mut w, &p, alice, "@program Lamp");
        assert!(shown.contains("Script on Lamp:"), "{shown}");
        assert!(shown.contains("  1  on arrive"), "{shown}");
        assert!(shown.contains("  3  end arrive"), "{shown}");
    }

    #[test]
    fn an_object_with_no_script_says_so() {
        let (mut w, p, alice, _) = scene();
        assert_eq!(said(&mut w, &p, alice, "@program Lamp"), "Lamp has no script.");
    }

    #[test]
    fn a_script_can_be_cleared() {
        let (mut w, p, alice, lamp) = scene();
        run(&mut w, &p, alice, "@program Lamp=on arrive");
        assert!(said(&mut w, &p, alice, "@program Lamp=").contains("cleared"));
        assert!(script::source_of(&w, lamp).is_none());
    }

    #[test]
    fn unprogram_removes_it_too() {
        let (mut w, p, alice, lamp) = scene();
        run(&mut w, &p, alice, "@program Lamp=on arrive");
        assert!(said(&mut w, &p, alice, "@unprogram Lamp").contains("cleared"));
        assert!(script::source_of(&w, lamp).is_none());
    }

    #[test]
    fn checking_says_what_a_script_answers_to() {
        let (mut w, p, alice, _) = scene();
        for line in [
            "on arrive",
            "  say \"hello\"",
            "end arrive",
            "on leave",
            "  say \"bye\"",
            "end leave",
        ] {
            run(&mut w, &p, alice, &format!("@program Lamp={line}"));
        }
        let reply = said(&mut w, &p, alice, "@check Lamp");
        assert!(reply.contains("arrive"), "{reply}");
        assert!(reply.contains("leave"), "{reply}");
    }

    #[test]
    fn checking_a_broken_script_says_why() {
        let (mut w, p, alice, _) = scene();
        run(&mut w, &p, alice, "@program Lamp=put 5 count");
        let reply = said(&mut w, &p, alice, "@check Lamp");
        assert!(reply.contains("will not run"), "{reply}");
    }

    #[test]
    fn you_cannot_program_what_you_do_not_control() {
        let (mut w, p, alice, _) = scene();
        let idol = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(idol, Dbref::LIMBO).unwrap();

        assert_eq!(
            said(&mut w, &p, alice, "@program Idol=on arrive"),
            "You do not control Idol."
        );
        assert!(script::source_of(&w, idol).is_none());
    }

    #[test]
    fn a_script_survives_being_saved_and_loaded() {
        let (mut w, p, alice, lamp) = scene();
        run(&mut w, &p, alice, "@program Lamp=on arrive");
        run(&mut w, &p, alice, "@program Lamp=  say \"hello\"");
        run(&mut w, &p, alice, "@program Lamp=end arrive");

        let encoded = serde_json::to_string(w.get(lamp).unwrap()).unwrap();
        let back: crate::db::object::Object = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            back.attr_value("SCRIPT").unwrap(),
            "on arrive\n  say \"hello\"\nend arrive"
        );
    }
}
