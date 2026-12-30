//! Permissions: who may do what, and to which objects.
//!
//! Every question of the form "may this character do that?" is answered here
//! and nowhere else. Commands ask; they do not decide. That is what makes the
//! rules auditable — there is one place to read, and one place to change.
//!
//! Three rules underlie the rest:
//!
//! - **God is bound by nothing.** Checked first, and short-circuits.
//! - **Everyone may change what they own.** A floor no profile lowers.
//! - **Rights are the union across a character's profiles.** Adding a profile
//!   only ever grants.

pub mod lock;
pub mod profile;

use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use profile::{Profile, Scope};

/// What is being asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// See it, and read its attributes. Consumed by the settings window in 7.8.
    #[allow(dead_code)]
    Read,
    /// Change it: rename, describe, set flags and attributes.
    Write,
    /// Destroy it.
    Delete,
}

impl std::fmt::Display for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Access::Read => "look at",
            Access::Write => "change",
            Access::Delete => "destroy",
        })
    }
}

/// The profiles a character holds, for asking questions of.
fn profiles_of(world: &World, actor: Dbref) -> Vec<Profile> {
    profile::assigned(world, actor)
}

/// How far a character's rights reach for one kind of access.
fn reach(world: &World, actor: Dbref, access: Access) -> Scope {
    profiles_of(world, actor)
        .iter()
        .map(|p| match access {
            Access::Read => p.read,
            Access::Write => p.write,
            Access::Delete => p.delete,
        })
        .fold(Scope::Nothing, Scope::widest)
}

/// May the actor do this to that object?
///
/// The single question every command asks. Answering it in one place is what
/// keeps the rules the same everywhere — a command that decided for itself
/// would eventually decide differently.
pub fn can(world: &World, actor: Dbref, target: Dbref, access: Access) -> bool {
    // God is bound by nothing, and is checked before anything can go wrong.
    if actor == Dbref::GOD {
        return true;
    }
    let Some(object) = world.get(target) else {
        return false;
    };

    // Everyone may change what they own. A floor, not a scope: no profile
    // lowers it, because a character who could not touch their own things
    // would have nothing at all.
    if object.owner == actor {
        return true;
    }
    // And a character is always their own.
    if target == actor {
        return true;
    }

    match reach(world, actor, access) {
        Scope::Everything => true,
        // A wizard may change anything that is not God's. One who could
        // rewrite God could make themselves God.
        Scope::NotGods => object.owner != Dbref::GOD && target != Dbref::GOD,
        Scope::Own | Scope::Nothing => false,
    }
}

/// May the actor run this command at all?
///
/// Separate from [`can`]: whether a command exists for you is a different
/// question from what you may point it at. A guest is stopped by this, not by
/// ownership — they own nothing for ownership to have an opinion about.
pub fn may_run(world: &World, actor: Dbref, command: &str) -> bool {
    if actor == Dbref::GOD {
        return true;
    }
    // Not a character — a script running on an object, say — is governed by
    // its owner's profiles.
    let asking = if world.is_type(actor, ObjType::Player) {
        actor
    } else {
        world.get(actor).map_or(actor, |o| o.owner)
    };
    if asking == Dbref::GOD {
        return true;
    }
    profiles_of(world, asking)
        .iter()
        .any(|p| p.commands.allows(command))
}

/// The script priority a character runs at: 1 is fastest, 10 slowest.
///
/// The best of their profiles', since rights are a union.
#[allow(dead_code)]
/// May this person moderate uploaded pictures?
///
/// One question with one answer, asked in four places: who sees a picture that
/// is waiting to be approved rather than its blur, who is exempt from the
/// limit on how many may be waiting at once, who may approve or reject one,
/// and who the Admin shortcut appears for.
///
/// Expressed as a command permission rather than as "holds the admin profile",
/// because the profile system exists precisely so that who-may-do-what is
/// configuration rather than code. God can hand `@approve` to another profile
/// and every one of those four answers follows.
pub fn may_moderate(world: &World, who: Dbref) -> bool {
    may_run(world, who, "@approve")
}

/// May this person be shown where somebody connected from?
///
/// The same bargain [`may_moderate`] makes, for the same reason: an address is
/// a permission, and the profile system exists so that who-may-do-what is
/// configuration rather than code. Hung on `@hosts`, so God can grant it to a
/// profile and every place that shows an address follows — the object
/// explorer, the audit, and the command itself — without any of them keeping a
/// rule of their own.
///
/// Deliberately **not** "whoever controls them". A wizard may edit somebody's
/// description without being told what part of the world they sit in; those
/// are different questions and this is the narrower one.
pub fn may_see_hosts(world: &World, who: Dbref) -> bool {
    may_run(world, who, "@hosts")
}

/// Does this person's reach go past their own things?
///
/// The profile system's own answer to "are you somebody who looks after other
/// people's things" — `Scope::NotGods` is the wizard's reach and
/// `Scope::Everything` is God's, and both are written down in the profile
/// rather than inferred from a command somebody happens to hold.
///
/// Asked of **write** rather than read. Every built-in profile down to `player`
/// reads everything, so reading is not what distinguishes anybody; what a
/// caretaker has that an ordinary character does not is the reach to change
/// something that is not theirs.
pub fn looks_after_others(world: &World, who: Dbref) -> bool {
    if who == Dbref::GOD {
        return true;
    }
    matches!(
        reach(world, who, Access::Write),
        Scope::NotGods | Scope::Everything
    )
}

pub fn priority(world: &World, actor: Dbref) -> u8 {
    if actor == Dbref::GOD {
        return 1;
    }
    profiles_of(world, actor)
        .iter()
        .map(|p| p.priority)
        .min()
        .unwrap_or(profile::DEFAULT_PRIORITY)
}

/// May a script owned by this character reach that host?
///
/// Consumed by step 7.1, when scripts first reach outside.
///
/// God-owned objects may connect anywhere; everyone else only where a profile
/// says. Consumed by step 7.1.
#[allow(dead_code)]
pub fn may_reach(world: &World, owner: Dbref, host: &str) -> bool {
    if owner == Dbref::GOD {
        return true;
    }
    profiles_of(world, owner).iter().any(|p| p.may_reach(host))
}

/// May someone connecting from this host use this character?
///
/// Every profile the character holds must admit them: a deny in any of them is
/// a deny, or a blacklist could be escaped by holding a second profile.
#[allow(dead_code)]
pub fn admits_host(world: &World, who: Dbref, host: &str) -> bool {
    if who == Dbref::GOD {
        return true;
    }
    let held = profiles_of(world, who);
    if held.is_empty() {
        return true;
    }
    held.iter().all(|p| p.admits(host))
}

/// May this character create new characters?
#[allow(dead_code)]
pub fn may_create_character(world: &World, actor: Dbref) -> bool {
    actor == Dbref::GOD
        || profiles_of(world, actor)
            .iter()
            .any(|p| p.can_create_character)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;

    /// A world with one character per profile, each owning a thing.
    struct Scene {
        world: World,
        /// (profile name, character, the thing they own)
        cast: Vec<(&'static str, Dbref, Dbref)>,
        gods_thing: Dbref,
    }

    fn scene() -> Scene {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        profile::seed(&mut world);

        let gods_thing = world.create(ObjType::Thing, "Sceptre", Dbref::GOD).unwrap();

        let mut cast = Vec::new();
        for name in ["admin", "wizard", "builder", "player", "guest"] {
            let who = world
                .create(ObjType::Player, format!("{name}-character"), Dbref::GOD)
                .unwrap();
            profile::assign(&mut world, who, &[name.to_string()]).unwrap();
            let thing = world
                .create(ObjType::Thing, format!("{name}-thing"), who)
                .unwrap();
            cast.push((name, who, thing));
        }
        Scene {
            world,
            cast,
            gods_thing,
        }
    }

    fn who(scene: &Scene, profile: &str) -> Dbref {
        scene.cast.iter().find(|(n, _, _)| *n == profile).unwrap().1
    }

    fn thing_of(scene: &Scene, profile: &str) -> Dbref {
        scene.cast.iter().find(|(n, _, _)| *n == profile).unwrap().2
    }

    // ---- The matrix ----

    #[test]
    fn the_permission_matrix_holds() {
        let s = scene();
        // (actor's profile, target, access, expected)
        let expectations: &[(&str, &str, Access, bool)] = &[
            // Everyone may change what they own.
            ("admin", "own", Access::Write, true),
            ("wizard", "own", Access::Write, true),
            ("builder", "own", Access::Write, true),
            ("player", "own", Access::Write, true),
            ("guest", "own", Access::Write, true),
            // An ordinary player may not change someone else's.
            ("player", "other", Access::Write, false),
            ("builder", "other", Access::Write, false),
            ("guest", "other", Access::Write, false),
            // A wizard or admin may.
            ("wizard", "other", Access::Write, true),
            ("admin", "other", Access::Write, true),
            // But not God's.
            ("wizard", "gods", Access::Write, false),
            ("admin", "gods", Access::Write, false),
            ("wizard", "gods", Access::Delete, false),
            ("admin", "gods", Access::Delete, false),
            // Looking is open to everyone.
            ("player", "other", Access::Read, true),
            ("guest", "gods", Access::Read, true),
            // Destroying follows the same shape as changing.
            ("player", "other", Access::Delete, false),
            ("wizard", "other", Access::Delete, true),
        ];

        for (actor_profile, target_kind, access, expected) in expectations {
            let actor = who(&s, actor_profile);
            let target = match *target_kind {
                "own" => thing_of(&s, actor_profile),
                "gods" => s.gods_thing,
                // Something owned by whoever is not the actor.
                _ => {
                    let other = if *actor_profile == "player" { "builder" } else { "player" };
                    thing_of(&s, other)
                }
            };
            assert_eq!(
                can(&s.world, actor, target, *access),
                *expected,
                "{actor_profile} {access} {target_kind}"
            );
        }
    }

    #[test]
    fn god_is_bound_by_nothing() {
        let s = scene();
        for (_, _, thing) in &s.cast {
            for access in [Access::Read, Access::Write, Access::Delete] {
                assert!(can(&s.world, Dbref::GOD, *thing, access));
            }
        }
        assert!(can(&s.world, Dbref::GOD, Dbref::MASTER, Access::Delete));
    }

    #[test]
    fn a_wizard_cannot_change_god_himself() {
        // Not merely what God owns: God's own object too. One who could
        // rewrite God could make themselves God.
        let s = scene();
        let wizard = who(&s, "wizard");
        assert!(!can(&s.world, wizard, Dbref::GOD, Access::Write));
        assert!(!can(&s.world, wizard, Dbref::GOD, Access::Delete));
        // Looking is still allowed.
        assert!(can(&s.world, wizard, Dbref::GOD, Access::Read));
    }

    #[test]
    fn a_character_is_always_their_own() {
        let s = scene();
        for (_, character, _) in &s.cast {
            assert!(can(&s.world, *character, *character, Access::Write));
        }
    }

    #[test]
    fn a_character_with_no_profiles_can_still_touch_their_own_things() {
        let mut s = scene();
        let alice = s.world.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let hers = s.world.create(ObjType::Thing, "Hers", alice).unwrap();
        s.world.set_attr_internal(alice, "_PROFILES", "").unwrap();

        assert!(can(&s.world, alice, hers, Access::Write), "lost her own things");
        assert!(!can(&s.world, alice, s.gods_thing, Access::Write));
        // And can run nothing at all.
        assert!(!may_run(&s.world, alice, "say"));
    }

    #[test]
    fn nothing_can_be_done_to_an_object_that_does_not_exist() {
        let s = scene();
        assert!(!can(&s.world, who(&s, "wizard"), Dbref(999), Access::Read));
        // Except by God, for whom the question never arises.
        assert!(can(&s.world, Dbref::GOD, Dbref(999), Access::Read));
    }

    // ---- Commands ----

    #[test]
    fn a_guest_may_talk_and_move_but_not_build() {
        let s = scene();
        let guest = who(&s, "guest");
        for allowed in ["say", "pose", "look", "north", "home", "who"] {
            assert!(may_run(&s.world, guest, allowed), "{allowed} refused");
        }
        for refused in ["@dig", "@create", "@destroy", "@set", "page"] {
            assert!(!may_run(&s.world, guest, refused), "{refused} allowed");
        }
    }

    #[test]
    fn a_builder_may_dig_and_a_player_may_not() {
        let s = scene();
        assert!(may_run(&s.world, who(&s, "builder"), "@dig"));
        assert!(!may_run(&s.world, who(&s, "player"), "@dig"));
        // But both may make things of their own.
        assert!(may_run(&s.world, who(&s, "player"), "@create"));
    }

    #[test]
    fn an_address_is_for_god_admins_and_wizards_and_nobody_else() {
        // The whole reason this is a command rather than a field: the profile
        // system decides it, so God can hand `@hosts` to a profile and every
        // place that shows an address follows. The wizard profile lists it and
        // the builder profile does not, which is what draws the line without
        // anything saying "admin" in code.
        let s = scene();
        assert!(may_see_hosts(&s.world, Dbref::GOD));
        assert!(may_see_hosts(&s.world, who(&s, "admin")));
        assert!(may_see_hosts(&s.world, who(&s, "wizard")));
        assert!(!may_see_hosts(&s.world, who(&s, "builder")));
        assert!(!may_see_hosts(&s.world, who(&s, "player")));
        assert!(!may_see_hosts(&s.world, who(&s, "guest")));
    }

    #[test]
    fn controlling_somebody_is_not_being_told_where_they_are() {
        // Deliberately narrower than `can(.., Write)`. Somebody may edit
        // somebody's description without being told what part of the world
        // they sit in; those are different questions. The built-in wizard
        // holds both, so the proof is a wizard with `@hosts` taken away.
        let mut s = scene();
        let mut caretaker = profile::get(&s.world, "wizard").unwrap();
        caretaker.name = "caretaker".into();
        if let profile::Commands::Only(held) = &mut caretaker.commands {
            held.remove("@hosts");
        }
        profile::put(&mut s.world, &caretaker).unwrap();
        let wizard = s
            .world
            .create(ObjType::Player, "caretaker-character", Dbref::GOD)
            .unwrap();
        profile::assign(&mut s.world, wizard, &["caretaker".to_string()]).unwrap();
        // A character who owns themselves, as one made by logging in does. The
        // cast are God's, and a wizard may not touch God's.
        let ada = s.world.create(ObjType::Player, "Ada", Dbref::NOTHING).unwrap();
        s.world.set_owner(ada, ada).unwrap();

        assert!(
            can(&s.world, wizard, ada, Access::Write),
            "a wizard cannot write to an ordinary character, so this proves nothing"
        );
        assert!(!may_see_hosts(&s.world, wizard));
    }

    #[test]
    fn an_admin_may_run_every_command_including_ones_added_later() {
        let s = scene();
        let admin = who(&s, "admin");
        assert!(may_run(&s.world, admin, "@dig"));
        assert!(may_run(&s.world, admin, "a_command_invented_next_year"));
    }

    #[test]
    fn holding_two_profiles_grants_the_sum_of_both() {
        let mut s = scene();
        let alice = s.world.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        profile::assign(&mut s.world, alice, &["guest".into()]).unwrap();
        assert!(!may_run(&s.world, alice, "@dig"));

        profile::assign(&mut s.world, alice, &["guest".into(), "builder".into()]).unwrap();
        assert!(may_run(&s.world, alice, "@dig"), "the wider profile did not apply");
        assert!(may_run(&s.world, alice, "say"));
    }

    #[test]
    fn a_script_is_governed_by_the_profiles_of_whoever_owns_it() {
        let s = scene();
        let guests_thing = thing_of(&s, "guest");
        let builders_thing = thing_of(&s, "builder");
        assert!(!may_run(&s.world, guests_thing, "@dig"));
        assert!(may_run(&s.world, builders_thing, "@dig"));
    }

    // ---- Priority, hosts, character creation ----

    #[test]
    fn priority_is_the_best_of_a_characters_profiles() {
        let mut s = scene();
        assert_eq!(priority(&s.world, Dbref::GOD), 1);
        assert_eq!(priority(&s.world, who(&s, "guest")), 10);
        assert_eq!(priority(&s.world, who(&s, "player")), 5);

        let guest = who(&s, "guest");
        profile::assign(&mut s.world, guest, &["guest".into(), "wizard".into()]).unwrap();
        assert_eq!(priority(&s.world, guest), 3, "the better priority did not win");
    }

    #[test]
    fn only_god_owned_objects_reach_anywhere_by_default() {
        let mut s = scene();
        assert!(may_reach(&s.world, Dbref::GOD, "anywhere.example"));
        assert!(!may_reach(&s.world, who(&s, "wizard"), "example.com"));

        // Until God says otherwise.
        let mut builder = profile::get(&s.world, "builder").unwrap();
        builder.net_hosts = vec!["*.trusted.net".into()];
        profile::put(&mut s.world, &builder).unwrap();

        let who_builder = who(&s, "builder");
        assert!(may_reach(&s.world, who_builder, "api.trusted.net"));
        assert!(!may_reach(&s.world, who_builder, "elsewhere.net"));
    }

    #[test]
    fn a_deny_in_any_profile_keeps_a_host_out() {
        // Or a blacklist could be escaped by holding a second profile.
        let mut s = scene();
        let alice = s.world.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();

        let mut restricted = Profile::empty("restricted");
        restricted.login_deny = vec!["10.0.0.5".into()];
        profile::put(&mut s.world, &restricted).unwrap();
        profile::assign(&mut s.world, alice, &["player".into(), "restricted".into()]).unwrap();

        assert!(!admits_host(&s.world, alice, "10.0.0.5"));
        assert!(admits_host(&s.world, alice, "10.0.0.9"));
    }

    #[test]
    fn who_may_make_characters_is_a_profile_question() {
        let s = scene();
        assert!(may_create_character(&s.world, Dbref::GOD));
        assert!(may_create_character(&s.world, who(&s, "admin")));
        assert!(may_create_character(&s.world, who(&s, "wizard")));
        assert!(!may_create_character(&s.world, who(&s, "player")));
        assert!(!may_create_character(&s.world, who(&s, "guest")));
    }
}
