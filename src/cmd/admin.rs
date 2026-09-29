//! Commands for looking after profiles.
//!
//! Only God reaches these. That is not a matter of the command table — a
//! profile granting `@profile` would be a profile granting the power to grant
//! itself anything — so the check is made here, in the handlers, against the
//! actor's identity rather than against their permissions.

use std::collections::BTreeSet;

use super::{Command, Ctx, CmdError, CmdResult, fail, look};
use crate::db::object::{Dbref, ObjType};
use crate::perm::profile::{self, Commands, Profile, Scope};

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@profile",
        aliases: &[],
        help: "@profile [name] — list profiles, or show one. \
               @profile <name>/<field>=<value> to change one.",
        handler: cmd_profile,
    },
    Command {
        name: "@newprofile",
        aliases: &[],
        help: "@newprofile <name> — make a new, empty profile.",
        handler: cmd_newprofile,
    },
    Command {
        name: "@delprofile",
        aliases: &[],
        help: "@delprofile <name> — remove a profile.",
        handler: cmd_delprofile,
    },
    Command {
        name: "@assign",
        aliases: &[],
        help: "@assign <player>=<profile> [profile…] — give somebody a profile,                keeping the ones they already hold.",
        handler: cmd_assign,
    },
    Command {
        name: "@deassign",
        aliases: &["@unassign"],
        help: "@deassign <player>=<profile> [profile…] — take a profile away,                leaving the ones you did not name alone.",
        handler: cmd_deassign,
    },
    Command {
        name: "@password",
        aliases: &["@newpassword"],
        help: "@password <old>=<new> — change your own password.",
        handler: cmd_password,
    },
    Command {
        name: "@teleport",
        aliases: &["@tel"],
        help: "@teleport <object>=<room> — send something somewhere.",
        handler: cmd_teleport,
    },
    Command {
        name: "@chown",
        aliases: &[],
        help: "@chown <object>=<player> — give something to someone.",
        handler: cmd_chown,
    },
    Command {
        name: "@reload",
        aliases: &[],
        help: "@reload — pick up a new binary and a renewed certificate.",
        handler: cmd_reload,
    },
    Command {
        name: "@profiles",
        aliases: &[],
        help: "@profiles [name] — open the profile editor, or list them.",
        handler: cmd_profiles,
    },
    Command {
        name: "@boot",
        aliases: &[],
        help: "@boot <player> — close their connections.",
        handler: cmd_boot,
    },
    Command {
        name: "@hosts",
        aliases: &[],
        help: "@hosts <player> — where somebody has connected from.",
        handler: cmd_hosts,
    },
    Command {
        name: "@wall",
        aliases: &["@announce"],
        help: "@wall <text> — say something to everybody connected.",
        handler: cmd_wall,
    },
    Command {
        name: "@find",
        aliases: &[],
        help: "@find [word] — everything you own, or those whose name has that in it.",
        handler: cmd_find,
    },
    Command {
        name: "@bind",
        aliases: &[],
        help: "@bind — which key does what. @bind <action>=<key> to move one.",
        handler: cmd_bind,
    },
    Command {
        name: "@theme",
        aliases: &[],
        help: "@theme — the desktop themes on offer. @theme <name> to wear one.",
        handler: cmd_theme,
    },
    Command {
        name: "@pending",
        aliases: &["@waiting"],
        help: "@pending — pictures waiting to be approved.",
        handler: cmd_pending,
    },
    Command {
        name: "@approve",
        aliases: &[],
        help: "@approve <object> — let everyone see its uploaded picture.",
        handler: cmd_approve,
    },
    Command {
        name: "@reject",
        aliases: &[],
        help: "@reject <object> — destroy its uploaded picture. The object stays.",
        handler: cmd_reject,
    },
    Command {
        name: "@global",
        aliases: &[],
        help: "@global <object> — put it on everyone's shortcut bar.",
        handler: cmd_global,
    },
    Command {
        name: "@unglobal",
        aliases: &[],
        help: "@unglobal <object> — take it off the shortcut bar.",
        handler: cmd_unglobal,
    },
    Command {
        name: "@netallow",
        aliases: &[],
        help: "@netallow <profile>=<host> [host…] — where scripts may connect. \
               * means anywhere; give no hosts to forbid all.",
        handler: cmd_netallow,
    },
];

/// Refuse anyone but God.
fn only_god(ctx: &Ctx<'_>) -> Result<(), CmdError> {
    if ctx.actor == Dbref::GOD {
        return Ok(());
    }
    // Deliberately the same wording whoever asks: what profiles exist and who
    // holds them is not a wizard's business either.
    Err(fail("Only God may do that."))
}

fn split_eq(args: &str) -> Option<(&str, &str)> {
    args.split_once('=').map(|(a, b)| (a.trim(), b.trim()))
}

fn cmd_profile(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let args = args.trim();

    // Reading and writing part company here. Whoever the command table lets
    // run this may *look* — knowing what a profile grants is most of
    // administration, and the dispatcher has already asked that question.
    // Changing one is still God's, for the reason at the top of this file, and
    // the check sits on the branch that changes rather than on the door.
    if args.is_empty() {
        return list_profiles(ctx);
    }
    match split_eq(args) {
        Some((left, value)) => {
            only_god(ctx)?;
            let (name, field) = left
                .split_once('/')
                .ok_or(CmdError::NeedsArgument("@profile <name>/<field>=<value>"))?;
            set_field(ctx, name.trim(), field.trim(), value)
        }
        None => show_profile(ctx, args),
    }
}

/// Open the profile editor, for somebody who has a window to open it in.
///
/// The listing goes out either way, because a terminal has nowhere to put a
/// window and an empty answer would look like a refusal.
fn cmd_profiles(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let wanted = args.trim().to_string();
    ctx.show_profiles = Some(wanted.clone());
    if wanted.is_empty() {
        list_profiles(ctx)
    } else {
        show_profile(ctx, &wanted)
    }
}

fn list_profiles(ctx: &mut Ctx<'_>) -> CmdResult {
    let mut profiles = profile::all(ctx.world);
    profiles.sort_by(|a, b| a.name.cmp(&b.name));

    ctx.reply(format!("{:<10} {:>4}  {}", "Profile", "Pri", "Description"));
    for p in &profiles {
        ctx.reply(format!("{:<10} {:>4}  {}", p.name, p.priority, p.description));
    }
    ctx.reply(format!("{} profile(s).", profiles.len()));
    Ok(())
}

fn show_profile(ctx: &mut Ctx<'_>, name: &str) -> CmdResult {
    let p = profile::get(ctx.world, name)
        .ok_or_else(|| fail(format!("There is no profile called \"{name}\".")))?;

    let commands = match &p.commands {
        Commands::All => "all".to_string(),
        Commands::Only(set) if set.is_empty() => "(none)".to_string(),
        Commands::Only(set) => set.iter().cloned().collect::<Vec<_>>().join(" "),
    };
    let list = |v: &Vec<String>| {
        if v.is_empty() {
            "(none)".to_string()
        } else {
            v.join(" ")
        }
    };

    let holders: Vec<String> = ctx
        .world
        .iter()
        .filter(|o| o.otype == ObjType::Player)
        .filter(|o| profile::assigned_names(ctx.world, o.id).contains(&p.name))
        .map(|o| o.name.clone())
        .collect();

    ctx.reply(format!("Profile: {}", p.name));
    ctx.reply(format!("  {}", p.description));
    ctx.reply(format!("  priority        {}", p.priority));
    ctx.reply(format!("  read            {}", scope_name(p.read)));
    ctx.reply(format!("  write           {}", scope_name(p.write)));
    ctx.reply(format!("  delete          {}", scope_name(p.delete)));
    ctx.reply(format!("  make characters {}", yes_no(p.can_create_character)));
    ctx.reply(format!("  hosts           {}", list(&p.net_hosts)));
    ctx.reply(format!("  login allow     {}", list(&p.login_allow)));
    ctx.reply(format!("  login deny      {}", list(&p.login_deny)));
    ctx.reply(format!("  commands        {commands}"));
    ctx.reply(format!(
        "  held by         {}",
        if holders.is_empty() {
            "(nobody)".to_string()
        } else {
            holders.join(" ")
        }
    ));
    Ok(())
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Nothing => "nothing",
        Scope::Own => "own",
        Scope::NotGods => "everything but God's",
        Scope::Everything => "everything",
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn parse_scope(value: &str) -> Result<Scope, CmdError> {
    match value.trim().to_lowercase().replace([' ', '-'], "_").as_str() {
        "nothing" | "none" => Ok(Scope::Nothing),
        "own" => Ok(Scope::Own),
        "not_gods" | "notgods" | "all_but_god" => Ok(Scope::NotGods),
        "everything" | "all" => Ok(Scope::Everything),
        other => Err(fail(format!(
            "\"{other}\" is not a reach. Try: nothing, own, not_gods, everything."
        ))),
    }
}

fn words(value: &str) -> Vec<String> {
    value.split_whitespace().map(str::to_string).collect()
}

fn set_field(ctx: &mut Ctx<'_>, name: &str, field: &str, value: &str) -> CmdResult {
    let mut p = profile::get(ctx.world, name)
        .ok_or_else(|| fail(format!("There is no profile called \"{name}\".")))?;

    match field.to_lowercase().as_str() {
        "description" | "desc" => p.description = value.to_string(),
        "priority" => {
            let n: u8 = value
                .trim()
                .parse()
                .map_err(|_| fail("A priority is a whole number from 1 to 10."))?;
            if !(1..=10).contains(&n) {
                return Err(fail("A priority runs from 1 (fastest) to 10 (slowest)."));
            }
            p.priority = n;
        }
        "read" => p.read = parse_scope(value)?,
        "write" => p.write = parse_scope(value)?,
        "delete" => p.delete = parse_scope(value)?,
        "commands" => {
            p.commands = if value.trim().eq_ignore_ascii_case("all") {
                Commands::All
            } else {
                Commands::Only(
                    value
                        .split_whitespace()
                        .map(|c| c.to_lowercase())
                        .collect::<BTreeSet<_>>(),
                )
            };
        }
        "hosts" | "net" => p.net_hosts = words(value),
        "allow" | "login_allow" => p.login_allow = words(value),
        "deny" | "login_deny" => p.login_deny = words(value),
        "create_character" | "characters" => {
            p.can_create_character = matches!(
                value.trim().to_lowercase().as_str(),
                "yes" | "true" | "on" | "1"
            );
        }
        other => {
            return Err(fail(format!(
                "\"{other}\" is not a field. Try: description, priority, read, write, \
                 delete, commands, hosts, allow, deny, create_character."
            )));
        }
    }

    profile::put(ctx.world, &p).map_err(fail)?;
    ctx.reply(format!("{}/{field} set.", p.name));
    Ok(())
}

fn cmd_newprofile(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let name = profile::canon(args);
    if name.is_empty() {
        return Err(CmdError::NeedsArgument("@newprofile <name>"));
    }
    if profile::get(ctx.world, &name).is_some() {
        return Err(fail(format!("There is already a profile called \"{name}\".")));
    }
    // Empty rather than copied from `player`: a new profile that quietly
    // granted things would be a poor place to start.
    profile::put(ctx.world, &Profile::empty(&name)).map_err(fail)?;
    ctx.reply(format!("Profile {name} created, granting nothing."));
    Ok(())
}

fn cmd_delprofile(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let name = profile::canon(args);
    if name.is_empty() {
        return Err(CmdError::NeedsArgument("@delprofile <name>"));
    }
    if profile::get(ctx.world, &name).is_none() {
        return Err(fail(format!("There is no profile called \"{name}\".")));
    }
    profile::remove(ctx.world, &name).map_err(fail)?;
    ctx.reply(format!("Profile {name} removed. Anyone holding it now holds nothing by it."));
    Ok(())
}

/// Give somebody a profile, keeping what they already hold.
///
/// It used to state the whole list, which is what the layer beneath it still
/// does and what the profile editor needs. As something to type it was a trap:
/// `@assign Ada=admin` and then `@assign Ada=wizard` reads like two grants and
/// was one grant and one silent revocation. Rights are a union everywhere else
/// in this server — `perm::may_run` asks every profile somebody holds — so a
/// command that added to the union is the one that matches what a profile is.
///
/// Several at once still works, and now means several added. A name said twice,
/// or a profile somebody already holds, is not an error: asking for what is
/// already true is somebody making sure, and the answer is the list either way.
fn cmd_assign(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let (who, names) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@assign <player>=<profile> [profile…]"))?;
    let asked = words(names);
    if asked.is_empty() {
        // It used to clear everything, which is a thing worth having and not a
        // thing worth doing by leaving a line unfinished.
        return Err(fail(
            "Which profile? @deassign takes them away, one or several at a time.",
        ));
    }

    let target = player_named(ctx, who)?;
    let added = profile::grant(ctx.world, target, &asked).map_err(fail)?;
    let name = ctx.world.expect(target)?.name.clone();
    if added.is_empty() {
        ctx.reply(format!("{name} already holds {}.", asked.join(" ")));
    }
    ctx.reply(holding(ctx, target, &name));
    Ok(())
}

/// Take a profile away, leaving the ones you did not name alone.
///
/// The other half of `@assign`, and the reason that one could stop replacing:
/// between them every list is reachable one profile at a time, which is how
/// somebody actually works — "she needs building too" is a sentence about one
/// profile, not about the set of them.
fn cmd_deassign(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let (who, names) = split_eq(args)
        .ok_or(CmdError::NeedsArgument("@deassign <player>=<profile> [profile…]"))?;
    let asked = words(names);
    if asked.is_empty() {
        return Err(fail("Which profile?"));
    }

    let target = player_named(ctx, who)?;
    let taken = profile::revoke(ctx.world, target, &asked).map_err(fail)?;
    let name = ctx.world.expect(target)?.name.clone();
    if taken.is_empty() {
        // Not an error. Somebody making sure a profile is gone is not somebody
        // making a mistake, and the answer they want is the list.
        ctx.reply(format!("{name} does not hold {}.", asked.join(" ")));
    }
    ctx.reply(holding(ctx, target, &name));
    Ok(())
}

/// The player that name means, however it was said.
fn player_named(ctx: &mut Ctx<'_>, who: &str) -> Result<Dbref, CmdError> {
    ctx.world
        .player_by_name(who)
        .or_else(|| look::resolve(ctx.world, ctx.actor, who))
        .filter(|t| ctx.world.is_type(*t, ObjType::Player))
        .ok_or_else(|| fail(format!("There is no player called \"{who}\".")))
}

/// What somebody holds, said the same way whichever command asked.
///
/// Always said, even when nothing changed, because the whole of what went wrong
/// with the old `@assign` was that the list it left behind was not the list the
/// person thought they had asked for.
fn holding(ctx: &Ctx<'_>, target: Dbref, name: &str) -> String {
    let held = profile::assigned_names(ctx.world, target);
    format!(
        "{name} now holds: {}",
        if held.is_empty() {
            "(nothing)".to_string()
        } else {
            held.join(" ")
        }
    )
}

/// Something the actor owns, wherever it is.
///
/// Managing your own things should not require standing next to them: you can
/// already list them with `@find`, and being told "you see no Lamp here" about
/// something you own and put elsewhere is unhelpful.
fn owned_named(ctx: &Ctx<'_>, name: &str) -> Option<Dbref> {
    let actor = ctx.actor;
    let mine: Vec<Dbref> = ctx
        .world
        .iter()
        .filter(|o| o.owner == actor)
        .map(|o| o.id)
        .collect();
    crate::cmd::look::nearest(ctx.world, &mine, name).first().copied()
}

/// Change your own password.
///
/// The old one is required even though the server could simply take the new
/// one: a connection left open at an unattended terminal should not be enough
/// to lock its owner out of their own character.
fn cmd_password(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (old, new) = split_eq(args)
        .ok_or(CmdError::NeedsArgument("@password <old password>=<new password>"))?;

    let actor = ctx.actor;
    crate::db::password::verify(ctx.world, actor, old)
        .map_err(|_| fail("That is not your current password."))?;
    crate::db::password::set_password(ctx.world, actor, new)
        .map_err(|e| fail(e.to_string()))?;

    ctx.reply("Your password is changed.");
    Ok(())
}

fn cmd_teleport(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    // `@teleport <room>` sends you, `@teleport <object>=<room>` sends something
    // else. The one-argument form is how TinyMUSH does it and how anyone who
    // has used one will type it — and refusing it with a usage line, while the
    // desktop sat unchanged because nothing had moved, is exactly what it
    // looked like when this was reported as the GUI not updating.
    let (what, where_) = match split_eq(args) {
        Some(pair) => pair,
        None if !args.trim().is_empty() => ("me", args.trim()),
        None => return Err(CmdError::NeedsArgument("@teleport <room>, or <object>=<room>")),
    };

    let id = look::resolve(ctx.world, ctx.actor, what)
        .or_else(|| ctx.world.player_by_name(what))
        .or_else(|| owned_named(ctx, what))
        .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?;
    if !crate::cmd::controls(ctx.world, ctx.actor, id) {
        let name = ctx.world.expect(id)?.name.clone();
        return Err(fail(format!("You do not control {name}.")));
    }

    let destination = ctx
        .world
        .iter()
        .find(|o| o.otype == ObjType::Room && o.matches_name(where_))
        .map(|o| o.id)
        .or_else(|| look::resolve(ctx.world, ctx.actor, where_))
        .ok_or_else(|| fail(format!("There is no room called \"{where_}\".")))?;

    let name = ctx.world.expect(id)?.name.clone();
    let to = ctx.world.expect(destination)?.name.clone();
    let from = ctx.world.get(id).map(|o| o.location).unwrap_or(Dbref::NOTHING);

    if from == destination {
        return Err(fail(format!("{name} is already there.")));
    }
    // A place may say who may arrive in it this way; whoever controls it is
    // not asked. As TinyMUSH has it, the lock is asked of what is being sent.
    if !crate::cmd::controls(ctx.world, ctx.actor, destination)
        && !crate::perm::lock::passes(ctx.world, id, destination, crate::perm::lock::LockType::Teleport)
    {
        return Err(fail("You can't teleport there."));
    }

    // Both rooms are told, as they are for walking: something appearing out of
    // nowhere is more startling than someone arriving through a door.
    ctx.out
        .to_room(ctx.world, from, &[id], format!("{name} vanishes."));
    ctx.world.move_to(id, destination)?;
    ctx.out
        .to_room(ctx.world, destination, &[id], format!("{name} appears."));
    ctx.out.to(id, format!("You are somewhere else: {to}."));

    // Everything walking through a door does, because arriving is arriving
    // however you got there. Without these a teleport was invisible to any
    // script watching the room, left no mark on the map's fog, and did not
    // count as having arrived when icons were sorted by arrival.
    crate::db::visits::mark(ctx.world, id, destination);
    let _ = ctx
        .world
        .set_attr_internal(id, "_ARRIVED", crate::cmd::movement::now());
    if id == ctx.actor {
        look::show_room(ctx, destination);
        // Reported as movement, so the rooms hear `leave` and `arrive`.
        ctx.moved = Some((Dbref::NOTHING, destination));
    }

    ctx.reply(format!("{name} sent to {to}."));
    Ok(())
}

fn cmd_chown(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let (what, whom) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@chown <object>=<player>"))?;

    let id = look::resolve(ctx.world, ctx.actor, what)
        .or_else(|| owned_named(ctx, what))
        .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?;
    if !crate::cmd::controls(ctx.world, ctx.actor, id) {
        let name = ctx.world.expect(id)?.name.clone();
        return Err(fail(format!("You do not control {name}.")));
    }
    if ctx.world.is_type(id, ObjType::Player) {
        // A character belongs to itself, and giving one away would be giving
        // away a person.
        return Err(fail("A character belongs to itself."));
    }

    let owner = ctx
        .world
        .player_by_name(whom)
        .ok_or_else(|| fail(format!("There is no player called \"{whom}\".")))?;

    let name = ctx.world.expect(id)?.name.clone();
    let their_name = ctx.world.expect(owner)?.name.clone();
    ctx.world.set_owner(id, owner)?;
    ctx.reply(format!("{name} now belongs to {their_name}."));
    ctx.out
        .to(owner, format!("{name} is yours now."));
    Ok(())
}

fn cmd_boot(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let whom = args.trim();
    if whom.is_empty() {
        return Err(CmdError::NeedsArgument("@boot <player>"));
    }
    let who = ctx
        .world
        .player_by_name(whom)
        .ok_or_else(|| fail(format!("There is no player called \"{whom}\".")))?;
    if who == Dbref::GOD {
        return Err(fail("God cannot be turned out of their own world."));
    }
    if !ctx.presence.is_connected(who) {
        let name = ctx.world.expect(who)?.name.clone();
        return Err(fail(format!("{name} is not connected.")));
    }

    let name = ctx.world.expect(who)?.name.clone();
    ctx.out.to(who, "You have been disconnected.");
    // Recorded for the hub to act on, like `@kill`: connections are the
    // session layer's to close, not a command's.
    ctx.boot = Some(who);
    ctx.reply(format!("{name} disconnected."));
    // Which is the only trace it leaves. The connection closing looks exactly
    // like the person quitting — the room hears the same thing, and presence
    // is not in the database — so without this line nothing anywhere says that
    // somebody was turned out rather than leaving.
    ctx.remember(crate::history::Kind::Boot, Some(name), "");
    Ok(())
}

/// Where somebody has connected from.
///
/// This command is also the *permission*. `perm::may_see_hosts` asks whether
/// somebody may run it, which is how an address becomes configuration rather
/// than code: God can grant `@hosts` to a profile and every place that shows
/// one follows, and neither the object explorer nor the audit needs a rule of
/// its own. The same bargain `@approve` makes for moderation.
///
/// An address is a fact about a *person*, not about a character — it says
/// roughly where they live and what else they might be logged in as. Neither
/// the wizard nor the builder profile lists this, so it is God and admins
/// until somebody decides otherwise.
fn cmd_hosts(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let whom = args.trim();
    if whom.is_empty() {
        return Err(CmdError::NeedsArgument("@hosts <player>"));
    }
    let who = ctx
        .world
        .player_by_name(whom)
        .or_else(|| look::resolve(ctx.world, ctx.actor, whom))
        .filter(|t| ctx.world.is_type(*t, ObjType::Player))
        .ok_or_else(|| fail(format!("There is no player called \"{whom}\".")))?;

    let name = ctx.world.expect(who)?.name.clone();
    let last = ctx
        .world
        .attr_value(who, "_LAST_HOST")
        .unwrap_or_default()
        .to_string();
    let history = ctx
        .world
        .attr_value(who, "_LOGIN_HISTORY")
        .unwrap_or_default()
        .to_string();

    if last.is_empty() {
        ctx.reply(format!("{name} has never connected."));
        return Ok(());
    }
    ctx.reply(format!("{name} last connected from {last}."));
    // Newest last, which is the order it is written in, and the last few
    // rather than all twenty: this is a question asked at a prompt.
    let lines: Vec<&str> = history.lines().filter(|l| !l.trim().is_empty()).collect();
    for line in lines.iter().rev().take(5).rev() {
        ctx.reply(format!("  {line}"));
    }
    Ok(())
}

/// Say something to everybody on the server.
///
/// Not `announce`, which reaches a room: this reaches every connection there
/// is, which is why it is the one thing here that can interrupt a person no
/// matter where they have gone to be alone. Nothing else in GOM can do that,
/// so it is worth its own command rather than being a flag on `say` — and
/// worth writing down, which is the other half of why it exists.
///
/// Who may is settled by the command table: the dispatcher checks `may_run`
/// against the name before this is reached, and neither the wizard nor the
/// builder profile lists it. God and admins, then, and nobody else.
fn cmd_wall(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let text = args.trim();
    if text.is_empty() {
        return Err(CmdError::NeedsArgument("@wall <text>"));
    }
    let name = ctx.actor_name();
    let line = format!("{name} announces: {text}");
    // Everybody, the speaker included. Somebody who has just interrupted the
    // whole server should see exactly what everybody else saw, rather than a
    // confirmation that only resembles it.
    for who in ctx.presence.connected() {
        ctx.out.to(who, line.clone());
    }
    ctx.remember(crate::history::Kind::Wall, None, text);
    Ok(())
}

/// Pick up everything a running server can be given without being stopped.
///
/// God only, and one command rather than the two this used to be. `@reload`
/// re-read the certificate and `@restart` replaced the world — but replacing
/// the world *already* re-read the certificate on the way past, in
/// [`crate::net::supervise`], so one was a strict subset of the other and
/// anybody who wanted both had to know which order to type them in.
///
/// What is lost is only what was never written down: scripts that were
/// running, panels half built, windows that were open. The database is saved
/// before the world goes and loaded after. Nobody is disconnected — the
/// sockets are held by the other half, which is the entire reason GOM is two
/// processes.
///
/// Certificates alone, stopping nothing, is still `SIGHUP`, which is what a
/// renewal hook sends anyway. This is for a person, and a person who has just
/// renewed a certificate has almost always just built something too.
///
/// Part of the answer arrives a moment later and from somewhere else. The
/// certificate is the gate's, not this process's, so all a command can do is
/// ask — and the gate replies straight down the asker's own connection, which
/// it is holding.
fn cmd_reload(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    if !args.trim().is_empty() {
        return Err(fail(
            "@reload takes nothing. It re-reads the certificate and replaces \
             the world with whatever binary is now on disk.",
        ));
    }
    // The binary that would be run is checked before this one is given up.
    // `--check` already exists and loads the configuration exactly as a real
    // start would, so a broken deploy is refused here — while there is still a
    // world to refuse it — rather than discovered as a world that will not come
    // back. Worth the moment it takes: the alternative is a MUD that is down.
    //
    // The certificate is still re-read, and that is the point of doing it this
    // way round rather than refusing the whole command: somebody whose build
    // is broken and whose certificate has expired needs the half that works,
    // and telling them to go and find `SIGHUP` would be a poor answer.
    if let Err(why) = check_replacement() {
        ctx.reply(format!(
            "Not replacing the world: {why} The one you have is still running."
        ));
        ctx.reply("Asking for the certificate to be re-read anyway.");
        ctx.reload_certificates = true;
        return Ok(());
    }

    // What is running, and what is about to be. Said now rather than only
    // afterwards, because the two together are what tell somebody whether the
    // thing they just built is the thing about to be loaded — and if they are
    // the same, they can stop and go and build it.
    let running = crate::exe::running_build();
    let loading = crate::exe::on_disk_build();
    if running == loading {
        ctx.reply(format!(
            "Running {running}, and the binary on disk is the same one. \
             Restarting anyway, but nothing new will be loaded."
        ));
    } else {
        ctx.reply(format!("Running {running}; loading {loading}."));
    }
    // And which half this will not touch.
    //
    // `@reload` replaces the world. The gate in front of it — the listener,
    // every open socket, the TLS setup, the login page, the routes — is the
    // same process it has always been, and a rebuild does not reach it. That
    // used to be something people found out by running this three times and
    // getting the same error back, so it is said here, where whoever just
    // rebuilt is looking.
    if let Some(gate) = crate::exe::gate_build()
        && gate != loading
    {
        ctx.reply(format!(
            "The gate in front of this world is still running {gate}. \
             @reload does not replace it — that needs the server restarted."
        ));
    }
    // Asked for before the world is given up, so that the answer comes back
    // while there is still somebody here to make sense of it. The supervisor
    // re-reads the certificate again when it starts the replacement; this one
    // is what gets a *reply*, and a renewal that failed is worth hearing about
    // from the command that asked for it.
    ctx.reply("Asking for the certificate to be re-read.");
    ctx.reload_certificates = true;
    ctx.reply("Saving. You will be told when the new world is up.");
    ctx.restart = true;
    Ok(())
}

/// Run the binary that would replace this world, and see whether it starts.
fn check_replacement() -> Result<(), String> {
    // The path taken at startup, not `current_exe`. Rebuilding is the whole
    // reason anybody types `@reload`, and a rebuild unlinks the running
    // binary — after which `current_exe` names a file that no longer exists
    // and this check refuses every restart, which is the one moment it must
    // not.
    let binary = crate::exe::path();
    let output = std::process::Command::new(&binary)
        .arg("--check")
        .arg("--config")
        .arg(crate::config::path())
        .output()
        .map_err(|e| format!("{} would not run ({e}).", binary.display()))?;
    if output.status.success() {
        return Ok(());
    }
    // The reason, not merely the fact. An operator who has just deployed
    // something broken wants to know what is wrong with it.
    let said = String::from_utf8_lossy(&output.stderr);
    // All of it to the log. A parse error is five lines with a caret under the
    // offending column, which is exactly what somebody fixing it wants and is
    // not what a line of MUD output can carry.
    tracing::error!(binary = %binary.display(), "{}", said.trim());
    Err(format!("{} says: {}.", binary.display(), why_it_failed(&said)))
}

/// The one line of a failed `--check` worth putting in front of a person.
///
/// The *first* line that says anything, not the last. A configuration error
/// leads with the file and the position and then draws a caret under the
/// column, so the last line is the fragment without the context — and, because
/// the output ends with a blank line, `lines().last()` was the blank one.
/// Somebody whose deploy was broken was told `says: .` and nothing else.
fn why_it_failed(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it would not start");
    // The binary is already named by the caller, and it names itself again at
    // the front of everything it prints.
    line.strip_prefix("gom: ").unwrap_or(line).to_string()
}

fn cmd_find(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let word = args.trim().to_lowercase();
    let actor = ctx.actor;

    let found: Vec<String> = ctx
        .world
        .iter()
        .filter(|o| o.owner == actor)
        .filter(|o| word.is_empty() || o.name.to_lowercase().contains(&word))
        .map(|o| {
            let where_ = ctx
                .world
                .get(o.location)
                .map_or_else(|| "nowhere".to_string(), |l| l.name.clone());
            format!("{}  in {where_}", o.dbref_name())
        })
        .collect();

    if found.is_empty() {
        ctx.reply(if word.is_empty() {
            "You own nothing.".to_string()
        } else {
            format!("You own nothing called \"{word}\".")
        });
        return Ok(());
    }
    for line in &found {
        ctx.reply(line.clone());
    }
    ctx.reply(format!("{} thing(s).", found.len()));
    Ok(())
}

/// Choose how the desktop looks.
///
/// A command rather than something only the browser can do, so a person at a
/// terminal can set the theme their browser will use the next time they open
/// one — and so there is one path for the change however it was asked for.
fn cmd_bind(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let args = args.trim();
    if args.is_empty() {
        ctx.reply("Keys in the world window:");
        let bound = crate::keys::bindings(ctx.world, ctx.actor);
        for action in crate::keys::ACTIONS {
            let key = bound
                .iter()
                .find(|(name, _)| *name == action.name)
                .map(|(_, key)| key.as_str())
                .unwrap_or(action.default);
            let moved = if key == action.default { "" } else { " (moved)" };
            // Both columns padded, so the dashes line up however long a key's
            // name happens to be — `End` and `ArrowDown` in one list is
            // otherwise a ragged edge down the middle of it.
            ctx.reply(format!(
                "  {:<16} {:<18} — {}",
                action.name,
                format!("{key}{moved}"),
                action.doc
            ));
        }
        ctx.reply("@bind <action>=<key> to move one, @bind <action>= to put it back.");
        ctx.reply("A key is named the way a browser names it: ArrowUp, End, Escape, F2.");
        return Ok(());
    }

    // The empty right-hand side is the whole point of `split_eq` here: it is
    // how somebody says "put this one back", so it has to survive being split.
    let (action, key) = split_eq(args).ok_or(CmdError::NeedsArgument("@bind <action>=<key>"))?;
    let actor = ctx.actor;
    let said = crate::keys::bind(ctx.world, actor, action, key).map_err(fail)?;
    ctx.reply(said);
    Ok(())
}

fn cmd_theme(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let themes = crate::db::attr::THEMES;
    let wanted = args.trim().to_lowercase();
    let wearing = crate::net::view::theme_of(ctx.world, ctx.actor);

    if wanted.is_empty() {
        ctx.reply("Desktop themes:");
        for name in themes {
            let mark = if *name == wearing { " (yours)" } else { "" };
            ctx.reply(format!("  {name}{mark}"));
        }
        ctx.reply("@theme <name> to wear one.");
        return Ok(());
    }

    if !themes.contains(&wanted.as_str()) {
        return Err(fail(format!(
            "There is no theme called \"{wanted}\". There is {}.",
            themes.join(", ")
        )));
    }

    // Through the ordinary attribute path, so the registry's own list is what
    // accepts or refuses it — the same check the settings window gets.
    let actor = ctx.actor;
    ctx.world.set_attr(actor, "THEME", &wanted, actor)?;
    ctx.reply(format!(
        "Your desktop is {wanted} now.{}",
        if ctx.world.is_type(ctx.actor, ObjType::Player) {
            " A browser will change as soon as it hears."
        } else {
            ""
        }
    ));
    Ok(())
}

/// Pictures waiting to be looked at, newest first.
///
/// The gallery in the master room shows these as thumbnails; this is the same
/// list for anyone at a terminal, which is the rule the whole server follows —
/// one dispatcher, and the browser gets no commands of its own.
fn cmd_pending(ctx: &mut Ctx<'_>, _args: &str) -> CmdResult {
    may_moderate(ctx)?;
    let waiting = crate::net::pictures::waiting(ctx.world);
    if waiting.is_empty() {
        ctx.reply("No pictures are waiting to be approved.");
        return Ok(());
    }
    ctx.reply(format!(
        "{} picture{} waiting:",
        waiting.len(),
        if waiting.len() == 1 { "" } else { "s" }
    ));
    for id in waiting {
        let object = ctx.world.expect(id)?;
        let by = object.attr_value("_PIC_BY").unwrap_or_default().to_string();
        let uploader = by
            .parse::<Dbref>()
            .ok()
            .and_then(|d| ctx.world.get(d))
            .map(|o| o.name.clone())
            .unwrap_or_else(|| by.clone());
        ctx.reply(format!("  {}({}) — from {uploader}", object.name, object.id));
    }
    Ok(())
}

/// Let a picture be seen.
fn cmd_approve(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let id = picture_named(ctx, args, "@approve")?;
    let name = ctx.world.expect(id)?.name.clone();
    if ctx.world.attr_value(id, "_PIC_STATE") == Some("approved") {
        return Err(fail(format!("{name}'s picture is already approved.")));
    }
    ctx.world.set_attr_internal(id, "_PIC_STATE", "approved")?;
    ctx.reply(format!("{name}'s picture is approved and everyone can see it."));
    Ok(())
}

/// Take a picture away for good.
///
/// The bytes go, not merely the reference. A rejection that left the picture on
/// disk, still fetchable by anyone who knew its hash, would not be a rejection.
/// The object itself stays: somebody's lamp is still their lamp.
fn cmd_reject(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let id = picture_named(ctx, args, "@reject")?;
    let name = ctx.world.expect(id)?.name.clone();
    let removed = crate::net::pictures::remove(ctx.world, id).map_err(fail)?;
    ctx.reply(format!(
        "{name}'s picture is gone{}.",
        if removed == 0 {
            " (there was nothing stored)"
        } else {
            ""
        }
    ));
    Ok(())
}

/// Refuse anyone who may not moderate pictures.
fn may_moderate(ctx: &Ctx<'_>) -> Result<(), CmdError> {
    if crate::perm::may_moderate(ctx.world, ctx.actor) {
        return Ok(());
    }
    Err(fail("Only God and administrators may do that."))
}

/// The object named, if the asker may moderate and it has a picture at all.
fn picture_named(ctx: &Ctx<'_>, args: &str, usage: &'static str) -> Result<Dbref, CmdError> {
    may_moderate(ctx)?;
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument(match usage {
            "@approve" => "@approve <object>",
            _ => "@reject <object>",
        }));
    }
    // By dbref anywhere in the world, not only what is underfoot: a moderator
    // works from a list, and the thing on it is usually somewhere else.
    let id = what
        .parse::<Dbref>()
        .ok()
        .filter(|d| ctx.world.exists(*d))
        .or_else(|| look::resolve(ctx.world, ctx.actor, what))
        .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?;
    if ctx
        .world
        .attr_value(id, "_PIC_STATE")
        .unwrap_or_default()
        .is_empty()
    {
        let name = ctx.world.expect(id)?.name.clone();
        return Err(fail(format!("{name} has no uploaded picture.")));
    }
    Ok(id)
}

/// Put something on every desktop.
///
/// Not restricted to God: the design asks for a profile to be able to grant
/// this, and the command table is where that is decided. What it *is*
/// restricted to is things you control — a shortcut is furniture for the whole
/// world, and hanging someone else's belongings there is not yours to do.
fn cmd_global(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("@global <object>"));
    }
    // Among the shortcuts as well as nearby: something already on the bar is
    // no longer in the room, and "you see no Beacon here" would be a poor way
    // to learn that it is already where you were putting it.
    let id = look::resolve(ctx.world, ctx.actor, what)
        .or_else(|| shortcut_named(ctx, what))
        .ok_or_else(|| fail(format!("You see no \"{what}\" here.")))?;

    // What kind of thing it is comes first: that is true whoever is asking,
    // and "you do not control Limbo" would be a confusing way to learn that a
    // room could never have been a shortcut anyway.
    // Things only. A room or an exit could never have been furniture, and a
    // person is not furniture either — the bar is for objects everyone shares,
    // and somebody standing in the master room is still a person standing
    // somewhere, not a button.
    if !ctx.world.is_type(id, ObjType::Thing) {
        return Err(fail("Only a thing can be a shortcut."));
    }
    if !crate::cmd::controls(ctx.world, ctx.actor, id) {
        let name = ctx.world.expect(id)?.name.clone();
        return Err(fail(format!("You do not control {name}.")));
    }

    let name = ctx.world.expect(id)?.name.clone();
    if ctx.world.get(id).map(|o| o.location) == Some(Dbref::MASTER) {
        return Err(fail(format!("{name} is already a shortcut.")));
    }

    ctx.world.move_to(id, Dbref::MASTER)?;
    ctx.reply(format!(
        "{name} is now on everyone's shortcut bar. @unglobal {name} to take it off."
    ));
    Ok(())
}

/// A shortcut answering to a name.
fn shortcut_named(ctx: &Ctx<'_>, name: &str) -> Option<Dbref> {
    ctx.world
        .get(Dbref::MASTER)?
        .contents
        .iter()
        .copied()
        .find(|id| ctx.world.get(*id).is_some_and(|o| o.matches_name(name)))
}

fn cmd_unglobal(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("@unglobal <object>"));
    }

    // Not in the room, so it is found among the shortcuts by name.
    let id = shortcut_named(ctx, what)
        .ok_or_else(|| fail(format!("There is no shortcut called \"{what}\".")))?;

    if !crate::cmd::controls(ctx.world, ctx.actor, id) {
        let name = ctx.world.expect(id)?.name.clone();
        return Err(fail(format!("You do not control {name}.")));
    }

    let name = ctx.world.expect(id)?.name.clone();
    // Back to whoever put it there, since the master room is nowhere and
    // leaving it adrift would lose it.
    let home = ctx.world.home_or_limbo(id);
    let destination = if home.is_valid() { home } else { ctx.location() };
    ctx.world.move_to(id, destination)?;
    ctx.reply(format!("{name} is no longer a shortcut."));
    Ok(())
}

fn cmd_netallow(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let (name, hosts) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@netallow <profile>=<host> [host…]"))?;
    set_field(ctx, name, "hosts", hosts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{Output, dispatch};
    use crate::db::bootstrap::bootstrap;
    use crate::db::world::World;
    use crate::session::Presence;

    #[test]
    fn a_deploy_that_will_not_start_is_told_what_is_wrong_with_it() {
        // Reported by running it: a broken configuration answered
        // "gom says: ." — a sentence with the reason cut out of it.
        //
        // Two things went wrong at once. `--check` writes a parse error as
        // several lines with a caret under the offending column and a blank
        // line after it, so the *last* line was the blank one; and the last
        // line would have been the wrong one to pick anyway, because the
        // context — which file, which line, which column — is at the front.
        let said = why_it_failed(
            "gom: parsing config file /srv/gom.toml: TOML parse error at line 1, column 6\n               |\n1 | this is not toml\n  |      ^\nkey with no value, expected `=`\n\n",
        );
        assert!(said.contains("/srv/gom.toml"), "no file named: {said}");
        assert!(said.contains("line 1, column 6"), "no position: {said}");
        // The caller already names the binary, and this named it again.
        assert!(!said.starts_with("gom: "), "it says its own name twice: {said}");
    }

    #[test]
    fn a_deploy_that_fails_silently_still_says_something() {
        // Nothing on stderr at all — a binary that exits non-zero without a
        // word. There is still a sentence to finish.
        assert_eq!(why_it_failed(""), "it would not start");
        assert_eq!(why_it_failed("\n  \n\n"), "it would not start");
    }

    fn scene() -> (World, Presence, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        profile::assign(&mut w, alice, &["admin".into()]).unwrap();
        let mut p = Presence::new();
        p.connect(Dbref::GOD, "console");
        p.connect(alice, "10.0.0.1");
        (w, p, alice)
    }

    fn run(w: &mut World, p: &Presence, actor: Dbref, line: &str) -> Output {
        let mut ctx = Ctx::new(w, p, actor);
        dispatch(&mut ctx, crate::cmd::commands(), line);
        ctx.out
    }

    fn said(w: &mut World, p: &Presence, actor: Dbref, line: &str) -> String {
        run(w, p, actor, line).lines_for(actor).join("\n")
    }

    // ---- Looking after yourself ----

    #[test]
    fn your_password_can_be_changed_but_only_with_the_old_one() {
        // A connection left open at an unattended terminal should not be
        // enough to lock its owner out of their own character.
        let (mut w, p, alice) = scene();
        crate::db::password::set_password(&mut w, alice, "hunter2000").unwrap();

        assert!(
            said(&mut w, &p, alice, "@password wrong=newsecret").contains("not your current")
        );
        assert!(crate::db::password::verify(&w, alice, "hunter2000").is_ok());

        assert!(
            said(&mut w, &p, alice, "@password hunter2000=newsecret").contains("is changed")
        );
        assert!(crate::db::password::verify(&w, alice, "newsecret").is_ok());
    }

    #[test]
    fn a_new_password_must_be_long_enough() {
        let (mut w, p, alice) = scene();
        crate::db::password::set_password(&mut w, alice, "hunter2000").unwrap();
        assert!(said(&mut w, &p, alice, "@password hunter2000=abc").contains("at least"));
        assert!(crate::db::password::verify(&w, alice, "hunter2000").is_ok());
    }

    #[test]
    fn you_can_find_what_you_own() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();

        let text = said(&mut w, &p, alice, "@find");
        assert!(text.contains("Brass Lamp"), "{text}");
        assert!(!text.contains("Rock"), "{text}");

        assert!(said(&mut w, &p, alice, "@find lamp").contains("Brass Lamp"));
        assert!(said(&mut w, &p, alice, "@find dragon").contains("nothing called"));
    }

    // ---- Moving things about ----

    #[test]
    fn something_can_be_sent_somewhere() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let study = w.create(ObjType::Room, "Study", alice).unwrap();

        assert!(said(&mut w, &p, alice, "@teleport Lamp=Study").contains("sent to Study"));
        assert_eq!(w.get(lamp).unwrap().location, study);
    }

    #[test]
    fn both_rooms_are_told_when_something_is_sent() {
        // Something appearing out of nowhere is more startling than someone
        // arriving through a door.
        let (mut w, p, alice) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let study = w.create(ObjType::Room, "Study", alice).unwrap();
        let watcher = w.create(ObjType::Player, "Watcher", Dbref::GOD).unwrap();
        w.move_to(watcher, study).unwrap();

        let out = run(&mut w, &p, alice, "@teleport Lamp=Study");
        assert_eq!(out.lines_for(bob), vec!["Lamp vanishes."]);
        assert_eq!(out.lines_for(watcher), vec!["Lamp appears."]);
    }

    #[test]
    fn you_cannot_send_what_you_do_not_control() {
        let (mut w, p, alice) = scene();
        let idol = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(idol, Dbref::LIMBO).unwrap();
        w.create(ObjType::Room, "Study", alice).unwrap();
        assert_eq!(
            said(&mut w, &p, alice, "@teleport Idol=Study"),
            "You do not control Idol."
        );
    }

    #[test]
    fn something_can_be_given_away_for_good() {
        let (mut w, p, alice) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let out = run(&mut w, &p, alice, "@chown Lamp=Bob");
        assert!(out.lines_for(alice).join("").contains("belongs to Bob"));
        assert_eq!(out.lines_for(bob), vec!["Lamp is yours now."]);
        assert_eq!(w.get(lamp).unwrap().owner, bob);
    }

    #[test]
    fn a_character_belongs_to_itself() {
        // Giving one away would be giving away a person.
        let (mut w, p, _) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        w.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        assert!(
            said(&mut w, &p, Dbref::GOD, "@chown Bob=God").contains("belongs to itself")
        );
    }

    // ---- Turning someone out ----

    #[test]
    fn only_god_may_turn_someone_out() {
        let (mut w, p, alice) = scene();
        assert_eq!(said(&mut w, &p, alice, "@boot God"), "Only God may do that.");
    }

    #[test]
    fn god_cannot_be_turned_out_of_their_own_world() {
        let (mut w, mut p, _) = scene();
        p.connect(Dbref::GOD, "console");
        assert!(said(&mut w, &p, Dbref::GOD, "@boot God").contains("their own world"));
    }

    #[test]
    fn someone_who_is_not_connected_cannot_be_turned_out() {
        let (mut w, p, _) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        assert!(said(&mut w, &p, Dbref::GOD, "@boot Bob").contains("not connected"));
    }

    #[test]
    fn turning_someone_out_tells_them_why() {
        let (mut w, p, alice) = scene();
        let out = run(&mut w, &p, Dbref::GOD, "@boot Alice");
        assert_eq!(out.lines_for(alice), vec!["You have been disconnected."]);
        assert!(out.lines_for(Dbref::GOD).join("").contains("Alice disconnected"));
    }

    // ---- Shortcuts ----

    #[test]
    fn something_of_yours_can_be_put_on_everyones_bar() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Beacon", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let reply = said(&mut w, &p, alice, "@global Beacon");
        assert!(reply.contains("everyone's shortcut bar"), "{reply}");
        assert_eq!(w.get(lamp).unwrap().location, Dbref::MASTER);
        // The Admin shortcut is there from the start, so this is one more.
        let names: Vec<String> = crate::net::view::shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(names.contains(&"Beacon".to_string()), "{names:?}");
    }

    #[test]
    fn a_shortcut_can_be_taken_down_again() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Beacon", alice).unwrap();
        w.set_home(lamp, Dbref::LIMBO).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        run(&mut w, &p, alice, "@global Beacon");

        let reply = said(&mut w, &p, alice, "@unglobal Beacon");
        assert!(reply.contains("no longer a shortcut"), "{reply}");
        // Back home rather than left adrift: the master room is nowhere.
        assert_eq!(w.get(lamp).unwrap().location, Dbref::LIMBO);
        let names: Vec<String> = crate::net::view::shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!names.contains(&"Beacon".to_string()), "{names:?}");
    }

    #[test]
    fn hanging_someone_elses_belongings_on_the_bar_is_refused() {
        // A shortcut is furniture for the whole world, and that is not yours
        // to do with someone else's things.
        let (mut w, p, alice) = scene();
        let idol = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(idol, Dbref::LIMBO).unwrap();
        assert_eq!(
            said(&mut w, &p, alice, "@global Idol"),
            "You do not control Idol."
        );
        let names: Vec<String> = crate::net::view::shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!names.contains(&"Idol".to_string()), "{names:?}");
    }

    #[test]
    fn a_room_cannot_be_a_shortcut() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, alice, "@global here");
        assert!(reply.contains("Only a thing"), "{reply}");
    }

    #[test]
    fn something_already_on_the_bar_is_not_put_there_twice() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Beacon", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        run(&mut w, &p, alice, "@global Beacon");
        assert!(said(&mut w, &p, alice, "@global Beacon").contains("already a shortcut"));
    }

    #[test]
    fn taking_down_something_that_is_not_a_shortcut_says_so() {
        let (mut w, p, alice) = scene();
        assert!(
            said(&mut w, &p, alice, "@unglobal Nothing").contains("no shortcut called")
        );
    }

    #[test]
    fn only_god_may_change_a_profile() {
        let (mut w, p, alice) = scene();
        // Alice is an admin, which allows every *command*. Reading and writing
        // part company here: a profile granting the power to edit profiles
        // would grant the power to grant itself anything, so every form that
        // changes one is still God's.
        for line in [
            "@profile guest/commands=all",
            "@newprofile courier",
            "@delprofile guest",
            "@assign Alice=god",
            "@netallow player=*",
        ] {
            assert_eq!(said(&mut w, &p, alice, line), "Only God may do that.", "{line}");
        }
        // And nothing happened in passing.
        assert!(profile::get(&w, "courier").is_none());
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin"]);
        assert!(matches!(
            profile::get(&w, "guest").unwrap().commands,
            profile::Commands::Only(_)
        ));
    }

    #[test]
    fn an_admin_may_read_a_profile_without_being_able_to_change_it() {
        // Knowing what a profile grants — being able to answer "why can that
        // person do that" — is most of what administration is, and it hands
        // over no power at all.
        let (mut w, p, alice) = scene();
        let listed = said(&mut w, &p, alice, "@profile");
        assert!(listed.contains("guest"), "an admin cannot list profiles: {listed}");
        let shown = said(&mut w, &p, alice, "@profile guest");
        assert!(shown.contains("guest"), "an admin cannot read one: {shown}");
        assert_ne!(shown, "Only God may do that.");

        // A player who was never given the command still cannot.
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        profile::assign(&mut w, bob, &["guest".to_string()]).unwrap();
        let refused = said(&mut w, &p, bob, "@profile");
        assert!(refused.contains("not allowed"), "{refused}");
    }

    #[test]
    fn the_profiles_can_be_listed_and_read() {
        let (mut w, p, _) = scene();
        let listing = said(&mut w, &p, Dbref::GOD, "@profile");
        for name in ["god", "admin", "wizard", "builder", "player", "guest"] {
            assert!(listing.contains(name), "{name} missing from {listing}");
        }

        let shown = said(&mut w, &p, Dbref::GOD, "@profile guest");
        assert!(shown.contains("Profile: guest"), "{shown}");
        assert!(shown.contains("priority        10"), "{shown}");
        assert!(shown.contains("say"), "{shown}");
    }

    #[test]
    fn showing_a_profile_says_who_holds_it() {
        let (mut w, p, _) = scene();
        let shown = said(&mut w, &p, Dbref::GOD, "@profile admin");
        assert!(shown.contains("held by         Alice"), "{shown}");
        let shown = said(&mut w, &p, Dbref::GOD, "@profile guest");
        assert!(shown.contains("held by         (nobody)"), "{shown}");
    }

    #[test]
    fn a_new_profile_grants_nothing() {
        let (mut w, p, _) = scene();
        assert!(said(&mut w, &p, Dbref::GOD, "@newprofile courier").contains("granting nothing"));

        let courier = profile::get(&w, "courier").unwrap();
        assert!(matches!(courier.commands, Commands::Only(ref c) if c.is_empty()));
        assert!(courier.net_hosts.is_empty());
        assert!(!courier.can_create_character);
    }

    #[test]
    fn a_profile_cannot_be_created_twice() {
        let (mut w, p, _) = scene();
        run(&mut w, &p, Dbref::GOD, "@newprofile courier");
        assert!(
            said(&mut w, &p, Dbref::GOD, "@newprofile courier").contains("already a profile")
        );
    }

    #[test]
    fn fields_can_be_changed_one_at_a_time() {
        let (mut w, p, _) = scene();
        run(&mut w, &p, Dbref::GOD, "@newprofile courier");

        run(&mut w, &p, Dbref::GOD, "@profile courier/description=Carries messages.");
        run(&mut w, &p, Dbref::GOD, "@profile courier/priority=3");
        run(&mut w, &p, Dbref::GOD, "@profile courier/write=not_gods");
        run(&mut w, &p, Dbref::GOD, "@profile courier/commands=say page look");
        run(&mut w, &p, Dbref::GOD, "@profile courier/create_character=yes");

        let c = profile::get(&w, "courier").unwrap();
        assert_eq!(c.description, "Carries messages.");
        assert_eq!(c.priority, 3);
        assert_eq!(c.write, Scope::NotGods);
        assert!(c.commands.allows("page"));
        assert!(!c.commands.allows("@dig"));
        assert!(c.can_create_character);
    }

    #[test]
    fn commands_can_be_opened_all_the_way() {
        let (mut w, p, _) = scene();
        run(&mut w, &p, Dbref::GOD, "@newprofile courier");
        run(&mut w, &p, Dbref::GOD, "@profile courier/commands=all");
        assert!(matches!(
            profile::get(&w, "courier").unwrap().commands,
            Commands::All
        ));
    }

    #[test]
    fn a_nonsense_value_is_refused_with_the_choices() {
        let (mut w, p, _) = scene();
        let reply = said(&mut w, &p, Dbref::GOD, "@profile player/write=sideways");
        assert!(reply.contains("is not a reach"), "{reply}");
        assert!(reply.contains("not_gods"), "{reply}");

        let reply = said(&mut w, &p, Dbref::GOD, "@profile player/colour=blue");
        assert!(reply.contains("is not a field"), "{reply}");

        let reply = said(&mut w, &p, Dbref::GOD, "@profile player/priority=99");
        assert!(reply.contains("1 (fastest)"), "{reply}");
    }

    #[test]
    fn a_profile_that_does_not_exist_cannot_be_changed() {
        let (mut w, p, _) = scene();
        assert!(
            said(&mut w, &p, Dbref::GOD, "@profile archmage/priority=1")
                .contains("no profile called")
        );
    }

    #[test]
    fn the_builtin_profiles_cannot_be_deleted() {
        let (mut w, p, _) = scene();
        assert!(said(&mut w, &p, Dbref::GOD, "@delprofile guest").contains("cannot be removed"));
        assert!(profile::get(&w, "guest").is_some());
    }

    #[test]
    fn a_profile_can_be_made_and_removed_again() {
        let (mut w, p, _) = scene();
        run(&mut w, &p, Dbref::GOD, "@newprofile courier");
        assert!(said(&mut w, &p, Dbref::GOD, "@delprofile courier").contains("removed"));
        assert!(profile::get(&w, "courier").is_none());
    }

    #[test]
    fn assigning_changes_what_a_character_may_do() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, Dbref::GOD, "@deassign Alice=admin");
        run(&mut w, &p, Dbref::GOD, "@assign Alice=guest");
        assert_eq!(profile::assigned_names(&w, alice), vec!["guest"]);

        // She was an admin a moment ago, and now cannot dig.
        assert!(!crate::perm::may_run(&w, alice, "@dig"));
        assert!(crate::perm::may_run(&w, alice, "say"));
    }

    #[test]
    fn a_second_assign_adds_rather_than_replacing() {
        // Reported: "I assigned my character admin and then the wizard profile
        // and the profile removed the admin profile." Two grants read as two
        // grants, and rights are a union everywhere else in this server.
        let (mut w, p, alice) = scene();
        run(&mut w, &p, Dbref::GOD, "@deassign Alice=admin");
        run(&mut w, &p, Dbref::GOD, "@assign Alice=admin");
        let reply = said(&mut w, &p, Dbref::GOD, "@assign Alice=wizard");
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin", "wizard"]);
        assert!(reply.contains("admin wizard"), "{reply}");
    }

    #[test]
    fn several_profiles_can_be_held_at_once() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, Dbref::GOD, "@assign Alice=guest builder");
        assert!(reply.contains("admin builder guest"), "{reply}");
        assert!(crate::perm::may_run(&w, alice, "@dig"));
    }

    #[test]
    fn a_profile_said_twice_is_somebody_making_sure() {
        // Not an error either way round: saying the same thing twice in one
        // line, or saying again what is already true.
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, Dbref::GOD, "@assign Alice=builder builder");
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin", "builder"]);
        assert!(!reply.contains("no profile"), "{reply}");

        let again = said(&mut w, &p, Dbref::GOD, "@assign Alice=builder");
        assert!(again.contains("already holds builder"), "{again}");
        assert!(again.contains("admin builder"), "{again}");
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin", "builder"]);
    }

    #[test]
    fn deassigning_takes_one_away_and_leaves_the_rest() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, Dbref::GOD, "@assign Alice=builder guest");
        let reply = said(&mut w, &p, Dbref::GOD, "@deassign Alice=guest");
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin", "builder"]);
        assert!(reply.contains("admin builder"), "{reply}");

        // Several at once, and the ones not named are not touched.
        run(&mut w, &p, Dbref::GOD, "@deassign Alice=builder admin");
        assert!(profile::assigned_names(&w, alice).is_empty());
    }

    #[test]
    fn taking_away_what_is_not_held_says_so_rather_than_failing() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, Dbref::GOD, "@deassign Alice=guest");
        assert!(reply.contains("does not hold guest"), "{reply}");
        assert!(reply.contains("admin"), "the list was not said back: {reply}");
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin"]);
    }

    #[test]
    fn a_deleted_profile_leaves_a_name_that_can_still_be_swept_up() {
        // `@delprofile` does not go looking for the people holding it, so the
        // name stays on them. `@assign` must not choke on it — one deleted
        // profile would otherwise stop somebody being granted anything ever
        // again — and `@deassign` is the only way to sweep it up.
        let (mut w, p, alice) = scene();
        run(&mut w, &p, Dbref::GOD, "@newprofile courier");
        run(&mut w, &p, Dbref::GOD, "@assign Alice=courier");
        run(&mut w, &p, Dbref::GOD, "@delprofile courier");
        assert!(profile::assigned_names(&w, alice).contains(&"courier".to_string()));

        let reply = said(&mut w, &p, Dbref::GOD, "@assign Alice=builder");
        assert!(reply.contains("builder"), "a dead name blocked a grant: {reply}");

        run(&mut w, &p, Dbref::GOD, "@deassign Alice=courier");
        assert!(!profile::assigned_names(&w, alice).contains(&"courier".to_string()));
    }

    #[test]
    fn a_line_with_no_profile_on_it_asks_which_rather_than_clearing() {
        // It used to clear everything, which is a thing worth having and not a
        // thing worth doing by leaving a line unfinished.
        let (mut w, p, alice) = scene();
        assert!(said(&mut w, &p, Dbref::GOD, "@assign Alice=").contains("Which profile?"));
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin"]);
        assert!(said(&mut w, &p, Dbref::GOD, "@deassign Alice=").contains("Which profile?"));
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin"]);
    }

    #[test]
    fn a_profile_that_does_not_exist_cannot_be_assigned() {
        let (mut w, p, alice) = scene();
        assert!(
            said(&mut w, &p, Dbref::GOD, "@assign Alice=archmage").contains("no profile called")
        );
        assert_eq!(profile::assigned_names(&w, alice), vec!["admin"]);
    }

    #[test]
    fn a_stranger_cannot_be_assigned_anything() {
        let (mut w, p, _) = scene();
        assert!(said(&mut w, &p, Dbref::GOD, "@assign Mallory=guest").contains("no player called"));
    }

    #[test]
    fn netallow_opens_and_closes_the_way_out() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, Dbref::GOD, "@assign Alice=builder");
        assert!(!crate::perm::may_reach(&w, alice, "api.trusted.net"));

        run(&mut w, &p, Dbref::GOD, "@netallow builder=*.trusted.net");
        assert!(crate::perm::may_reach(&w, alice, "api.trusted.net"));
        assert!(!crate::perm::may_reach(&w, alice, "elsewhere.net"));

        // And giving no hosts closes it again.
        run(&mut w, &p, Dbref::GOD, "@netallow builder=");
        assert!(!crate::perm::may_reach(&w, alice, "api.trusted.net"));
    }

    #[test]
    fn login_lists_can_be_set() {
        let (mut w, p, alice) = scene();
        run(&mut w, &p, Dbref::GOD, "@profile admin/deny=10.0.0.5");
        assert!(!crate::perm::admits_host(&w, alice, "10.0.0.5"));
        assert!(crate::perm::admits_host(&w, alice, "10.0.0.9"));

        run(&mut w, &p, Dbref::GOD, "@profile admin/allow=*.trusted.net");
        assert!(crate::perm::admits_host(&w, alice, "host.trusted.net"));
        assert!(!crate::perm::admits_host(&w, alice, "10.0.0.9"));
    }

    #[test]
    fn changes_to_profiles_are_recorded_in_the_change_log() {
        // They live in the world, so they are journalled like anything else.
        let (mut w, p, _) = scene();
        w.take_pending();
        run(&mut w, &p, Dbref::GOD, "@newprofile courier");
        assert!(!w.pending().is_empty(), "the new profile was not recorded");
    }

    // ---- Moderating pictures ------------------------------------------------

    use crate::db::blob::scratch;

    /// The usual scene, plus somewhere to keep pictures and an ordinary player
    /// who has uploaded one.
    fn gallery() -> (scratch::Dir, World, Presence, Dbref, Dbref, Dbref) {
        let dir = scratch::Dir::new();
        let (mut w, mut p, admin) = scene();
        w.attach_blobs(dir.blobs());

        let ada = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        w.move_to(ada, Dbref::LIMBO).unwrap();
        profile::assign(&mut w, ada, &["player".into()]).unwrap();
        p.connect(ada, "10.0.0.2");

        let thing = w.create(ObjType::Thing, "Portrait", ada).unwrap();
        w.move_to(thing, Dbref::LIMBO).unwrap();
        let full = w.put_blob(b"the picture".to_vec()).unwrap();
        let thumb = w.put_blob(b"the small one".to_vec()).unwrap();
        let blur = w.put_blob(b"the soft one".to_vec()).unwrap();
        for (name, value) in [
            ("_PIC_FULL", full.as_str()),
            ("_PIC_THUMB", thumb.as_str()),
            ("_PIC_BLUR", blur.as_str()),
            ("_PIC_STATE", "pending"),
            ("_PIC_BY", &ada.to_string()),
            ("_PIC_AT", "2026-08-30T12:00:00Z"),
        ] {
            w.set_attr_internal(thing, name, value).unwrap();
        }
        w.set_attr_internal(thing, "PICTURE", format!("/picture/{}", thing.as_i64()))
            .unwrap();
        (dir, w, p, admin, ada, thing)
    }

    #[test]
    fn an_admin_sees_what_is_waiting() {
        let (_dir, mut w, p, admin, _ada, _thing) = gallery();
        let said = said(&mut w, &p, admin, "@pending");
        assert!(said.contains("1 picture waiting"), "{said}");
        assert!(said.contains("Portrait"), "{said}");
        assert!(said.contains("from Ada"), "{said}");
    }

    #[test]
    fn an_ordinary_player_may_not_see_the_queue_or_act_on_it() {
        let (_dir, mut w, p, _admin, ada, thing) = gallery();
        for line in ["@pending", &format!("@approve #{}", thing.as_i64())] {
            let said = said(&mut w, &p, ada, line);
            // Refused by the command table before the handler is even reached,
            // since the profile does not carry these. The handler checks again
            // anyway, for the case where a profile does grant one of them.
            assert!(
                said.contains("not allowed"),
                "a player got {said:?} from {line:?}"
            );
        }
        assert_eq!(
            w.attr_value(thing, "_PIC_STATE"),
            Some("pending"),
            "nothing should have changed"
        );
    }

    #[test]
    fn seeing_the_queue_is_not_the_same_as_being_allowed_to_act_on_it() {
        // Moderation is the `@approve` permission, so a profile that hands out
        // `@pending` alone gets past the command table and is stopped by the
        // handler. That second check is the reason this cannot be granted by
        // accident.
        let (_dir, mut w, p, _admin, ada, _thing) = gallery();
        let mut relaxed = profile::get(&w, "player").unwrap();
        relaxed.commands = Commands::only(["look", "say", "@pending"]);
        profile::put(&mut w, &relaxed).unwrap();

        assert!(!crate::perm::may_moderate(&w, ada));
        let said = said(&mut w, &p, ada, "@pending");
        assert!(said.contains("Only God and administrators"), "{said}");
    }

    #[test]
    fn approving_lets_the_picture_be_seen() {
        let (_dir, mut w, p, admin, _ada, thing) = gallery();
        let said = said(&mut w, &p, admin, &format!("@approve #{}", thing.as_i64()));
        assert!(said.contains("approved"), "{said}");
        assert_eq!(w.attr_value(thing, "_PIC_STATE"), Some("approved"));
    }

    #[test]
    fn approving_twice_says_so_rather_than_pretending_to_work() {
        let (_dir, mut w, p, admin, _ada, thing) = gallery();
        let line = format!("@approve #{}", thing.as_i64());
        said(&mut w, &p, admin, &line);
        let again = said(&mut w, &p, admin, &line);
        assert!(again.contains("already approved"), "{again}");
    }

    #[test]
    fn rejecting_destroys_the_bytes_and_leaves_the_object() {
        let (_dir, mut w, p, admin, _ada, thing) = gallery();
        let hashes: Vec<String> = ["_PIC_FULL", "_PIC_THUMB", "_PIC_BLUR"]
            .iter()
            .map(|n| w.attr_value(thing, n).unwrap().to_string())
            .collect();

        let said = said(&mut w, &p, admin, &format!("@reject #{}", thing.as_i64()));
        assert!(said.contains("gone"), "{said}");

        for hash in hashes {
            let parsed = crate::db::blob::BlobHash::parse(&hash).unwrap();
            assert!(
                !w.blobs().unwrap().has(&parsed),
                "a rejected picture is still on disk"
            );
        }
        assert!(w.exists(thing), "the object itself should survive");
        assert_eq!(w.attr_value(thing, "_PIC_STATE"), Some(""));
        assert_eq!(w.attr_value(thing, "PICTURE"), Some(""));
    }

    #[test]
    fn rejecting_frees_a_place_in_the_queue() {
        let (_dir, mut w, p, admin, ada, thing) = gallery();
        assert_eq!(crate::net::pictures::pending_for(&w, ada), 1);
        said(&mut w, &p, admin, &format!("@reject #{}", thing.as_i64()));
        assert_eq!(crate::net::pictures::pending_for(&w, ada), 0);
    }

    #[test]
    fn a_picture_two_objects_are_wearing_is_not_destroyed_by_one_rejection() {
        // The one place content-addressing needs care: the same bytes on two
        // objects are one file, and rejecting one must not blank the other.
        let (_dir, mut w, p, admin, ada, thing) = gallery();
        let full = w.attr_value(thing, "_PIC_FULL").unwrap().to_string();
        let other = w.create(ObjType::Thing, "Copy", ada).unwrap();
        w.set_attr_internal(other, "_PIC_FULL", full.clone()).unwrap();

        said(&mut w, &p, admin, &format!("@reject #{}", thing.as_i64()));
        let parsed = crate::db::blob::BlobHash::parse(&full).unwrap();
        assert!(
            w.blobs().unwrap().has(&parsed),
            "the copy's picture was destroyed along with the original's"
        );
    }

    #[test]
    fn there_is_nothing_to_approve_on_something_with_no_picture() {
        let (_dir, mut w, p, admin, _ada, _thing) = gallery();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        let said = said(&mut w, &p, admin, &format!("@approve #{}", rock.as_i64()));
        assert!(said.contains("no uploaded picture"), "{said}");
    }

    #[test]
    fn an_empty_queue_says_so() {
        let (mut w, p, admin) = scene();
        assert!(said(&mut w, &p, admin, "@pending").contains("No pictures"));
    }

    // ---- Teleporting -------------------------------------------------------

    #[test]
    fn one_argument_teleports_you_the_way_tinymush_does() {
        // The form anyone who has used a MUSH will type. It used to be refused
        // with a usage line, and since nothing moved, the desktop sat unchanged
        // — which is what "the GUI does not update" turned out to be.
        let (mut w, p, admin) = scene();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();

        let said = said(&mut w, &p, admin, "@teleport Hall");
        assert!(said.contains("Hall"), "{said}");
        assert_eq!(w.get(admin).unwrap().location, hall);
    }

    #[test]
    fn teleporting_counts_as_arriving() {
        // Everything walking through a door does. Without these a teleport was
        // invisible to any script watching the room, left no mark on the map's
        // fog, and did not count as having arrived when icons were sorted by
        // arrival time.
        let (mut w, p, admin) = scene();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        said(&mut w, &p, admin, "@teleport Hall");

        let visited = crate::db::visits::of(&w, admin);
        assert!(visited.contains(&hall), "the map's fog did not learn the room");
        assert!(
            !w.attr_value(admin, "_ARRIVED").unwrap_or_default().is_empty(),
            "arriving by teleport did not count as arriving"
        );
    }

    #[test]
    fn teleporting_yourself_is_reported_as_movement() {
        // Which is what makes the rooms hear `leave` and `arrive`.
        let (mut w, p, admin) = scene();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let mut ctx = crate::cmd::Ctx::new(&mut w, &p, admin);
        let _ = dispatch(&mut ctx, crate::cmd::commands(), "@teleport Hall");
        assert_eq!(ctx.moved.map(|(_, to)| to), Some(hall));
    }

    #[test]
    fn teleporting_something_else_still_needs_the_long_form() {
        let (mut w, p, admin) = scene();
        let hall = w.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let rock = w.create(ObjType::Thing, "Rock", admin).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();

        said(&mut w, &p, admin, "@teleport Rock = Hall");
        assert_eq!(w.get(rock).unwrap().location, hall);
        // And the sender did not go with it.
        assert_ne!(w.get(admin).unwrap().location, hall);
    }

    #[test]
    fn teleporting_where_you_already_are_says_so() {
        let (mut w, p, admin) = scene();
        let said = said(&mut w, &p, admin, "@teleport Limbo");
        assert!(said.contains("already there"), "{said}");
    }
}
