//! `@lock` and `@unlock`: saying who may do what with a thing.
//!
//! TinyMUSH's commands for TinyMUSH's locks; the language itself, and what
//! each kind of lock guards, is `perm::lock`'s.
//!
//! ```text
//! @lock[/type] <object>=<key>
//! @lock[/type] <object>          show it
//! @unlock[/type] <object>
//! ```

use super::{CmdError, CmdResult, Command, Ctx, controls, fail, look};
use crate::db::object::Dbref;
use crate::db::world::World;
use crate::perm::lock::{self, LockType};
use crate::perm::profile;

pub static COMMANDS: &[Command] = &[
    Command {
        name: "@lock",
        aliases: &[],
        help: "@lock[/type] <object>=<key> — say who may use it. Types: default, \
               enter, leave, page, use, give, receive, drop, tport. \
               See help locks.",
        handler: cmd_lock,
    },
    Command {
        name: "@unlock",
        aliases: &[],
        help: "@unlock[/type] <object> — take a lock off again.",
        handler: cmd_unlock,
    },
];

const TYPES: &str = "default, enter, leave, page, use, give, receive, drop, tport";

fn kind(ctx: &Ctx<'_>) -> Result<LockType, CmdError> {
    let switch = ctx.switch.as_deref().unwrap_or("");
    LockType::from_switch(switch)
        .ok_or_else(|| fail(format!("There is no \"/{switch}\" lock. Locks: {TYPES}.")))
}

/// What a name means to somebody locking something.
///
/// What they can see first, as every command has it; then the shortcut bar,
/// because that is where the things everybody shares live — News among them —
/// and nobody stands in the master room to see them; then any character by
/// name, since a lock naming a person should not need them in the room.
pub(crate) fn find(world: &World, actor: Dbref, name: &str) -> Result<Dbref, String> {
    let name = name.trim();
    if let Some(player) = name.strip_prefix('*') {
        return world
            .player_by_name(player)
            .ok_or_else(|| format!("There is nobody called \"{}\".", player.trim()));
    }
    if name.starts_with('#') {
        return match name.parse::<Dbref>() {
            Ok(d) if world.exists(d) => Ok(d),
            _ => Err(format!("There is no object {name}.")),
        };
    }
    match look::candidates(world, actor, name).as_slice() {
        [one] => return Ok(*one),
        [] => {}
        _ => return Err(format!("I don't know which \"{name}\" you mean.")),
    }
    if let Some(shared) = world.get(Dbref::MASTER).and_then(|master| {
        master
            .contents
            .iter()
            .copied()
            .find(|id| world.get(*id).is_some_and(|o| o.matches_name(name)))
    }) {
        return Ok(shared);
    }
    world
        .player_by_name(name)
        .ok_or_else(|| format!("I don't see \"{name}\" here."))
}

fn target(ctx: &Ctx<'_>, name: &str) -> Result<Dbref, CmdError> {
    let id = find(ctx.world, ctx.actor, name).map_err(fail)?;
    if !controls(ctx.world, ctx.actor, id) {
        let name = ctx.world.expect(id)?.name.clone();
        return Err(fail(format!("You do not control {name}.")));
    }
    Ok(id)
}

fn cmd_lock(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    const USAGE: &str = "@lock[/type] <object>=<key>";
    let kind = kind(ctx)?;
    let (what, key) = match args.split_once('=') {
        Some((what, key)) => (what.trim(), Some(key.trim())),
        None => (args.trim(), None),
    };
    if what.is_empty() {
        return Err(CmdError::NeedsArgument(USAGE));
    }
    let id = target(ctx, what)?;
    let name = ctx.world.expect(id)?.name.clone();

    match key {
        // Asked, not told: say what it is.
        None => {
            let line = match lock::key_of(ctx.world, id, kind) {
                Some(key) => format!("{} on {name}: {}", kind.label(), lock::describe(ctx.world, &key)),
                None if lock::is_set(ctx.world, id, kind) => {
                    format!("{name} has a {} that does not read; nobody passes it.", kind.label())
                }
                None => format!("{name} has no {}.", kind.label()),
            };
            ctx.reply(line);
            Ok(())
        }
        // TinyMUSH's way of unlocking, too.
        Some("") => unlock(ctx, id, kind),
        Some(text) => {
            let (world, actor) = (&*ctx.world, ctx.actor);
            let key = lock::parse(
                text,
                &|name| find(world, actor, name),
                &|p| profile::get(world, p).is_some(),
            )
            .map_err(|e| fail(e.to_string()))?;
            ctx.world.set_lock(id, kind.attr(), Some(key.to_string()), ctx.actor)?;
            ctx.reply("Locked.");
            Ok(())
        }
    }
}

fn unlock(ctx: &mut Ctx<'_>, id: Dbref, kind: LockType) -> CmdResult {
    ctx.world.set_lock(id, kind.attr(), None, ctx.actor)?;
    ctx.reply("Unlocked.");
    Ok(())
}

fn cmd_unlock(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
    let kind = kind(ctx)?;
    let what = args.trim();
    if what.is_empty() {
        return Err(CmdError::NeedsArgument("@unlock[/type] <object>"));
    }
    let id = target(ctx, what)?;
    unlock(ctx, id, kind)
}

#[cfg(test)]
mod tests {
    use crate::cmd::{commands, dispatch, Ctx};
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::{Dbref, ObjType};
    use crate::db::world::World;
    use crate::perm::profile;
    use crate::session::Presence;

    struct Scene {
        world: World,
        presence: Presence,
        ada: Dbref,
        bob: Dbref,
        box_: Dbref,
    }

    fn scene() -> Scene {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        profile::seed(&mut world);
        let ada = world.create_self_owned(ObjType::Player, "Ada").unwrap();
        let bob = world.create_self_owned(ObjType::Player, "Bob").unwrap();
        profile::assign(&mut world, ada, &["builder".to_string()]).unwrap();
        profile::assign(&mut world, bob, &["player".to_string()]).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        world.move_to(bob, Dbref::LIMBO).unwrap();
        let box_ = world.create(ObjType::Thing, "Box", ada).unwrap();
        world.move_to(box_, Dbref::LIMBO).unwrap();
        Scene { world, presence: Presence::new(), ada, bob, box_ }
    }

    fn run(s: &mut Scene, who: Dbref, line: &str) -> Vec<String> {
        let mut ctx = Ctx::new(&mut s.world, &s.presence, who);
        dispatch(&mut ctx, commands(), line);
        ctx.out.lines_for(who).into_iter().map(str::to_string).collect()
    }

    #[test]
    fn a_name_is_kept_as_a_number() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        assert_eq!(run(&mut s, ada, "@lock Box=Bob|me"), ["Locked."]);
        assert_eq!(
            s.world.attr_value(s.box_, "LOCK"),
            Some(format!("{}|{}", s.bob, s.ada).as_str())
        );
        let shown = run(&mut s, ada, "@lock box");
        assert_eq!(shown, [format!("Lock on Box: Bob({})|Ada({})", s.bob, s.ada)]);
    }

    #[test]
    fn each_switch_writes_its_own_lock() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        for (switch, attr) in [
            ("enter", "ENTERLOCK"),
            ("receive", "RECEIVELOCK"),
            ("tport", "TPORTLOCK"),
            ("teleport", "TPORTLOCK"),
            ("DEFAULT", "LOCK"),
        ] {
            assert_eq!(run(&mut s, ada, &format!("@lock/{switch} Box=me")), ["Locked."]);
            assert_eq!(s.world.attr_value(s.box_, attr), Some(s.ada.to_string().as_str()));
        }
        assert_eq!(run(&mut s, ada, "@unlock/receive Box"), ["Unlocked."]);
        assert_eq!(s.world.attr_value(s.box_, "RECEIVELOCK"), None);
        assert_eq!(run(&mut s, ada, "@lock/enter Box="), ["Unlocked."]);
        assert_eq!(s.world.attr_value(s.box_, "ENTERLOCK"), None);
        let refused = run(&mut s, ada, "@lock/sideways Box=me");
        assert!(refused[0].contains("no \"/sideways\" lock"), "{refused:?}");
    }

    #[test]
    fn only_whoever_controls_it() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        let said = run(&mut s, bob, "@lock Box=me");
        assert_eq!(said, ["You do not control Box."]);
        assert_eq!(s.world.attr_value(s.box_, "LOCK"), None);
        assert!(run(&mut s, ada, "@lock Box=profile^nobody")[0].contains("no profile"));
        assert!(run(&mut s, ada, "@lock Box=SEX/male")[0].contains("GOMTalk"));
    }

    #[test]
    fn a_shared_thing_is_found_by_name() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        let board = s.world.create(ObjType::Thing, "Noticeboard", Dbref::GOD).unwrap();
        s.world.move_to(board, Dbref::MASTER).unwrap();
        s.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        assert_eq!(run(&mut s, Dbref::GOD, "@lock/receive Noticeboard=profile^player"), ["Locked."]);
        assert_eq!(s.world.attr_value(board, "RECEIVELOCK"), Some("profile^player"));
    }

    #[test]
    fn examine_shows_locks_to_whoever_controls_it() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        run(&mut s, ada, "@lock/give Box=!Bob");
        let mine = run(&mut s, ada, "examine Box");
        assert!(mine.iter().any(|l| l == &format!("GiveLock: !Bob({})", s.bob)), "{mine:?}");
        assert!(!mine.iter().any(|l| l.starts_with("GIVELOCK")));
        let theirs = run(&mut s, bob, "examine Box");
        assert!(!theirs.iter().any(|l| l.contains("GiveLock")));
    }

    #[test]
    fn set_by_hand_is_refused() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        assert!(run(&mut s, ada, "@set Box/LOCK=#1")[0].contains("@lock"));
        assert!(run(&mut s, ada, "&lock Box=#1")[0].contains("@lock"));
        run(&mut s, ada, "@lock Box=me");
        assert!(run(&mut s, ada, "&lock Box=")[0].contains("@unlock"));
        assert!(s.world.attr_value(s.box_, "LOCK").is_some());
        s.world.set_lock(s.box_, "LOCK", None, ada).unwrap();
        assert_eq!(s.world.attr_value(s.box_, "LOCK"), None);
    }

    #[test]
    fn other_slashed_commands_are_still_themselves() {
        let mut s = scene();
        #[allow(unused_variables)]
        let (ada, bob) = (s.ada, s.bob);
        let said = run(&mut s, ada, "@mail/sent");
        assert!(!said.iter().any(|l| l.contains("do not understand")), "{said:?}");
        let said = run(&mut s, ada, "@examine/nope Box");
        assert!(said[0].contains("do not understand"), "{said:?}");
    }
}

/// What each lock guards, from the commands' side.
#[cfg(test)]
mod guards {
    use crate::cmd::{commands, dispatch, Ctx};
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};
    use crate::db::object::{Dbref, ObjType};
    use crate::db::visits;
    use crate::db::world::World;
    use crate::perm::profile;
    use crate::session::Presence;

    struct Scene {
        world: World,
        presence: Presence,
        ada: Dbref,
        bob: Dbref,
        key: Dbref,
        box_: Dbref,
        gallery: Dbref,
        north: Dbref,
    }

    fn scene() -> Scene {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        profile::seed(&mut world);
        let ada = world.create_self_owned(ObjType::Player, "Ada").unwrap();
        let bob = world.create_self_owned(ObjType::Player, "Bob").unwrap();
        profile::assign(&mut world, ada, &["builder".to_string()]).unwrap();
        profile::assign(&mut world, bob, &["player".to_string()]).unwrap();
        for who in [ada, bob, Dbref::GOD] {
            world.move_to(who, Dbref::LIMBO).unwrap();
        }
        let key = world.create(ObjType::Thing, "Brass Key", ada).unwrap();
        world.move_to(key, ada).unwrap();
        let box_ = world.create(ObjType::Thing, "Box", ada).unwrap();
        world.move_to(box_, Dbref::LIMBO).unwrap();
        let gallery = grid::dig(&mut world, Dbref::LIMBO, Direction::North, "Gallery", Dbref::GOD).unwrap();
        let north = world
            .get(Dbref::LIMBO)
            .unwrap()
            .exits
            .iter()
            .copied()
            .find(|e| world.get(*e).unwrap().destination == gallery)
            .unwrap();
        let mut presence = Presence::new();
        presence.connect(ada, "here");
        presence.connect(bob, "here");
        Scene { world, presence, ada, bob, key, box_, gallery, north }
    }

    /// What `who` typing `line` shows to `who`, and to `watcher`.
    fn run(s: &mut Scene, who: Dbref, line: &str, watcher: Dbref) -> (String, String) {
        let mut ctx = Ctx::new(&mut s.world, &s.presence, who);
        dispatch(&mut ctx, commands(), line);
        (ctx.out.lines_for(who).join("\n"), ctx.out.lines_for(watcher).join("\n"))
    }

    fn lock(s: &mut Scene, line: &str) {
        let (said, _) = run(s, Dbref::GOD, line, Dbref::GOD);
        assert_eq!(said, "Locked.", "{line}");
    }

    #[test]
    fn a_locked_thing_stays_where_it_is() {
        let mut s = scene();
        let (ada, bob, box_) = (s.ada, s.bob, s.box_);
        lock(&mut s, "@lock Box=Ada");
        s.world.set_attr(box_, "FAIL", "It is bolted to the floor.", ada).unwrap();
        s.world.set_attr(box_, "OFAIL", "tugs at the box.", ada).unwrap();
        let (said, seen) = run(&mut s, bob, "take Box", ada);
        assert_eq!(said, "It is bolted to the floor.");
        assert_eq!(seen, "Bob tugs at the box.");
        assert_eq!(s.world.get(box_).unwrap().location, Dbref::LIMBO);
        // The owner is asked like anybody else: this lock names Ada, so she
        // passes it — but a lock naming only Bob would stop her too.
        run(&mut s, ada, "take Box", ada);
        assert_eq!(s.world.get(box_).unwrap().location, ada);
    }

    #[test]
    fn a_locked_door_lets_through_only_whom_it_names() {
        let mut s = scene();
        let (ada, bob, key, gallery, north) = (s.ada, s.bob, s.key, s.gallery, s.north);
        lock(&mut s, &format!("@lock {north}=+{key}"));
        let (said, _) = run(&mut s, bob, "north", bob);
        assert_eq!(said, "You can't go that way.");
        assert_eq!(s.world.get(bob).unwrap().location, Dbref::LIMBO);
        run(&mut s, ada, "north", ada);
        assert_eq!(s.world.get(ada).unwrap().location, gallery, "Ada carries the key");

        // A walk across the map does not plan a way through it.
        visits::mark(&mut s.world, bob, Dbref::LIMBO);
        visits::mark(&mut s.world, bob, gallery);
        let mut ctx = Ctx::new(&mut s.world, &s.presence, bob);
        dispatch(&mut ctx, commands(), &format!("goto {gallery}"));
        assert_eq!(ctx.notice.as_deref(), Some("Something blocks the way."));
        s.world.move_to(key, bob).unwrap();
        let mut ctx = Ctx::new(&mut s.world, &s.presence, bob);
        dispatch(&mut ctx, commands(), &format!("goto {gallery}"));
        assert_eq!(s.world.get(bob).unwrap().location, gallery);
    }

    #[test]
    fn getting_in_and_out() {
        let mut s = scene();
        let (ada, bob, box_) = (s.ada, s.bob, s.box_);
        let mut flags = s.world.get(box_).unwrap().flags;
        flags.set("ENTER_OK").unwrap();
        s.world.set_flags(box_, flags).unwrap();
        lock(&mut s, "@lock/enter Box=!Bob");
        s.world.set_attr(box_, "EFAIL", "The lid will not budge.", ada).unwrap();
        let (said, _) = run(&mut s, bob, "enter Box", bob);
        assert_eq!(said, "The lid will not budge.");
        run(&mut s, ada, "enter Box", ada);
        assert_eq!(s.world.get(ada).unwrap().location, box_);

        lock(&mut s, &format!("@lock/leave {box_}=Bob"));
        let (said, _) = run(&mut s, ada, "leave", ada);
        assert_eq!(said, "You can't leave.");
        assert_eq!(s.world.get(ada).unwrap().location, box_);
        // Home is always a way out, as it is in TinyMUSH.
        run(&mut s, ada, "home", ada);
        assert_ne!(s.world.get(ada).unwrap().location, box_);
    }

    #[test]
    fn giving_asks_both_the_thing_and_whoever_would_get_it() {
        let mut s = scene();
        let (ada, bob, key) = (s.ada, s.bob, s.key);
        run(&mut s, bob, "@lock/receive me=!Ada", bob);
        let (said, _) = run(&mut s, ada, "give Brass Key to Bob", ada);
        assert_eq!(said, "Bob does not want Brass Key.");
        run(&mut s, bob, "@unlock/receive me", bob);
        run(&mut s, ada, "@lock/give Brass Key=!Ada", ada);
        let (said, _) = run(&mut s, ada, "give Brass Key to Bob", ada);
        assert_eq!(said, "You can't give that away.");
        run(&mut s, ada, "@lock/drop Brass Key=!Ada", ada);
        let (said, _) = run(&mut s, ada, "drop Brass Key", ada);
        assert_eq!(said, "You can't drop that.");
        assert_eq!(s.world.get(key).unwrap().location, ada);
    }

    #[test]
    fn a_page_lock_is_asked_of_whoever_pages() {
        let mut s = scene();
        let (ada, bob) = (s.ada, s.bob);
        run(&mut s, bob, "@lock/page me=!Ada", bob);
        let (said, heard) = run(&mut s, ada, "page Bob=hello", bob);
        assert_eq!(said, "Bob is not accepting pages.");
        assert!(heard.is_empty());
        let (_, heard) = run(&mut s, Dbref::GOD, "page Bob=hello", bob);
        assert!(heard.contains("hello"));
    }

    #[test]
    fn a_teleport_lock_is_asked_unless_you_control_the_place() {
        let mut s = scene();
        let (ada, gallery) = (s.ada, s.gallery);
        profile::assign(&mut s.world, ada, &["wizard".to_string()]).unwrap();
        lock(&mut s, &format!("@lock/tport {gallery}=!Ada"));
        let (said, _) = run(&mut s, ada, "@teleport Gallery", ada);
        assert_eq!(said, "You can't teleport there.");
        assert_eq!(s.world.get(ada).unwrap().location, Dbref::LIMBO);
        run(&mut s, Dbref::GOD, "@teleport Gallery", Dbref::GOD);
        assert_eq!(s.world.get(Dbref::GOD).unwrap().location, gallery);
    }
}
