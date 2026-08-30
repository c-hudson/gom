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
        help: "@assign <player>=<profile> [profile…] — set who holds what.",
        handler: cmd_assign,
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
        name: "@boot",
        aliases: &[],
        help: "@boot <player> — close their connections.",
        handler: cmd_boot,
    },
    Command {
        name: "@find",
        aliases: &[],
        help: "@find [word] — everything you own, or those whose name has that in it.",
        handler: cmd_find,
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
    only_god(ctx)?;
    let args = args.trim();

    if args.is_empty() {
        return list_profiles(ctx);
    }
    match split_eq(args) {
        Some((left, value)) => {
            let (name, field) = left
                .split_once('/')
                .ok_or(CmdError::NeedsArgument("@profile <name>/<field>=<value>"))?;
            set_field(ctx, name.trim(), field.trim(), value)
        }
        None => show_profile(ctx, args),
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

fn cmd_assign(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    only_god(ctx)?;
    let (who, names) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@assign <player>=<profile> [profile…]"))?;

    let target = ctx
        .world
        .player_by_name(who)
        .or_else(|| look::resolve(ctx.world, ctx.actor, who))
        .filter(|t| ctx.world.is_type(*t, ObjType::Player))
        .ok_or_else(|| fail(format!("There is no player called \"{who}\".")))?;

    profile::assign(ctx.world, target, &words(names)).map_err(fail)?;

    let name = ctx.world.expect(target)?.name.clone();
    let held = profile::assigned_names(ctx.world, target);
    ctx.reply(format!(
        "{name} now holds: {}",
        if held.is_empty() {
            "(nothing)".to_string()
        } else {
            held.join(" ")
        }
    ));
    Ok(())
}

/// Something the actor owns, wherever it is.
///
/// Managing your own things should not require standing next to them: you can
/// already list them with `@find`, and being told "you see no Lamp here" about
/// something you own and put elsewhere is unhelpful.
fn owned_named(ctx: &Ctx<'_>, name: &str) -> Option<Dbref> {
    let actor = ctx.actor;
    let mine: Vec<&crate::db::object::Object> =
        ctx.world.iter().filter(|o| o.owner == actor).collect();
    mine.iter()
        .find(|o| o.matches_name(name))
        .or_else(|| mine.iter().find(|o| o.matches_name_partially(name)))
        .map(|o| o.id)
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
    let (what, where_) =
        split_eq(args).ok_or(CmdError::NeedsArgument("@teleport <object>=<room>"))?;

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

    // Both rooms are told, as they are for walking: something appearing out of
    // nowhere is more startling than someone arriving through a door.
    ctx.out
        .to_room(ctx.world, from, &[id], format!("{name} vanishes."));
    ctx.world.move_to(id, destination)?;
    ctx.out
        .to_room(ctx.world, destination, &[id], format!("{name} appears."));
    ctx.out.to(id, format!("You are somewhere else: {to}."));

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
    Ok(())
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
    if ctx.world.is_type(id, ObjType::Room) || ctx.world.is_type(id, ObjType::Exit) {
        return Err(fail("Only a thing or a character can be a shortcut."));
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
        assert_eq!(crate::net::view::shortcuts_view(&w).len(), 1);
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
        assert!(crate::net::view::shortcuts_view(&w).is_empty());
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
        assert!(crate::net::view::shortcuts_view(&w).is_empty());
    }

    #[test]
    fn a_room_cannot_be_a_shortcut() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, alice, "@global here");
        assert!(reply.contains("Only a thing or a character"), "{reply}");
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
    fn only_god_may_touch_profiles() {
        let (mut w, p, alice) = scene();
        // Alice is an admin, which allows every *command* — and still not this.
        // A profile granting @profile would grant the power to grant itself
        // anything.
        for line in [
            "@profile",
            "@profile guest",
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
        run(&mut w, &p, Dbref::GOD, "@assign Alice=guest");
        assert_eq!(profile::assigned_names(&w, alice), vec!["guest"]);

        // She was an admin a moment ago, and now cannot dig.
        assert!(!crate::perm::may_run(&w, alice, "@dig"));
        assert!(crate::perm::may_run(&w, alice, "say"));
    }

    #[test]
    fn several_profiles_can_be_held_at_once() {
        let (mut w, p, alice) = scene();
        let reply = said(&mut w, &p, Dbref::GOD, "@assign Alice=guest builder");
        assert!(reply.contains("builder guest"), "{reply}");
        assert!(crate::perm::may_run(&w, alice, "@dig"));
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
}
