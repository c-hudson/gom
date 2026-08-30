//! Creating a world from nothing.
//!
//! Three objects underpin every GOM world, at fixed dbrefs:
//!
//! - `#0` **Master Room** — holds global shortcut objects, which appear on
//!   every player's desktop regardless of where they are standing.
//! - `#1` **God** — the first character, owner of the world, exempt from every
//!   permission check.
//! - `#2` **Limbo** — the default home and the room new characters appear in.
//!
//! They are created in that order because the order fixes the dbrefs, and the
//! rest of the server refers to them by number.

use super::grid::{self, Coords};
use super::object::{Dbref, ObjType};
use super::password::{self, PasswordError};
use super::world::World;

/// What a first boot produced.
#[derive(Debug)]
pub struct Bootstrap {
    /// Set only when the server generated God's password itself, in which case
    /// it must be shown to the operator once — it is not recoverable later.
    pub generated_password: Option<String>,
}

/// Build the three founding objects in an empty world.
///
/// Pass `god_password` to set a known password; pass `None` to have one
/// generated, which is then returned for display and never stored in the clear.
///
/// # Panics
///
/// If `world` is not empty. A bootstrap over an existing world would allocate
/// the wrong dbrefs and quietly produce a broken database.
pub fn bootstrap(
    world: &mut World,
    god_password: Option<&str>,
) -> Result<Bootstrap, PasswordError> {
    assert!(
        world.is_empty(),
        "bootstrap requires an empty world; loading an existing one is the snapshot loader's job"
    );

    // #0 — created before God exists, so it is briefly ownerless.
    let master = world
        .create(ObjType::Room, "Master Room", Dbref::NOTHING)
        .expect("master room in an empty world");
    assert_eq!(master, Dbref::MASTER);

    // #1 — owns itself, having no predecessor to be owned by.
    let god = world
        .create_self_owned(ObjType::Player, "God")
        .expect("God in an empty world");
    assert_eq!(god, Dbref::GOD);

    // #2
    let limbo = world
        .create(ObjType::Room, "Limbo", god)
        .expect("Limbo in an empty world");
    assert_eq!(limbo, Dbref::LIMBO);

    world.set_owner(master, god).expect("master room exists");

    // The master room is a container for global objects, not a place. Parking
    // it off-grid keeps it from squatting on the origin, where it would block
    // digging and make a coordinate lookup ambiguous.
    grid::set_coords(world, master, Coords::OFFGRID).expect("master room is a room");
    grid::set_coords(world, limbo, Coords::ORIGIN).expect("Limbo is a room");
    super::background::assign_default(world, limbo);

    // Anyone may make Limbo their home; it is the fallback for everyone.
    let mut flags = world.get(limbo).expect("Limbo exists").flags;
    flags.set("ABODE").expect("ABODE is a known flag");
    world.set_flags(limbo, flags).expect("Limbo exists");

    world
        .set_attr_internal(
            master,
            "DESC",
            "Objects here appear on every player's desktop.",
        )
        .expect("master room exists");
    world
        .set_attr_internal(
            limbo,
            "DESC",
            "A quiet grey room. Everything that has nowhere else to be ends up here.",
        )
        .expect("Limbo exists");
    world
        .set_attr_internal(god, "DESC", "The architect of this world.")
        .expect("God exists");

    // God is assigned the god profile; the seeded profiles arrive in phase 5,
    // but the assignment attribute is written now so it is never absent.
    world
        .set_attr_internal(god, "_PROFILES", "god")
        .expect("God exists");

    world.set_home(god, limbo).expect("God exists");
    world.move_to(god, limbo).expect("God and Limbo exist");

    let generated = match god_password {
        Some(p) => {
            password::set_password(world, god, p)?;
            None
        }
        None => {
            let p = password::generate();
            password::set_password(world, god, &p)?;
            Some(p)
        }
    };

    Ok(Bootstrap {
        generated_password: generated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_world_has_exactly_three_objects() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        assert_eq!(w.len(), 3);
        assert_eq!(w.high_water(), 3);
    }

    #[test]
    fn the_founding_objects_land_on_their_fixed_dbrefs() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();

        let master = w.get(Dbref::MASTER).unwrap();
        assert_eq!(master.otype, ObjType::Room);
        assert_eq!(master.name, "Master Room");

        let god = w.get(Dbref::GOD).unwrap();
        assert_eq!(god.otype, ObjType::Player);
        assert_eq!(god.name, "God");

        let limbo = w.get(Dbref::LIMBO).unwrap();
        assert_eq!(limbo.otype, ObjType::Room);
        assert_eq!(limbo.name, "Limbo");
    }

    #[test]
    fn god_owns_everything_including_itself() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        for id in [Dbref::MASTER, Dbref::GOD, Dbref::LIMBO] {
            assert_eq!(w.get(id).unwrap().owner, Dbref::GOD, "{id} is not God's");
        }
    }

    #[test]
    fn god_starts_in_limbo_and_calls_it_home() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let god = w.get(Dbref::GOD).unwrap();
        assert_eq!(god.location, Dbref::LIMBO);
        assert_eq!(god.home, Dbref::LIMBO);
        assert!(w.get(Dbref::LIMBO).unwrap().contents.contains(&Dbref::GOD));
    }

    #[test]
    fn limbo_is_abode_so_anyone_may_live_there() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        assert!(w.get(Dbref::LIMBO).unwrap().has_flag("ABODE"));
    }

    #[test]
    fn gods_password_verifies_and_a_wrong_one_does_not() {
        let mut w = World::new();
        let report = bootstrap(&mut w, Some("opensesame")).unwrap();
        assert!(report.generated_password.is_none());

        assert!(password::verify(&w, Dbref::GOD, "opensesame").is_ok());
        assert_eq!(
            password::verify(&w, Dbref::GOD, "opensesami"),
            Err(PasswordError::Wrong)
        );
        assert_eq!(
            password::verify(&w, Dbref::GOD, ""),
            Err(PasswordError::Wrong)
        );
    }

    #[test]
    fn a_generated_password_is_returned_once_and_works() {
        let mut w = World::new();
        let report = bootstrap(&mut w, None).unwrap();
        let generated = report
            .generated_password
            .expect("a password should have been generated");

        assert!(password::verify(&w, Dbref::GOD, &generated).is_ok());
        // Returned in the clear exactly once; the world holds only the hash.
        assert!(
            w.attr_value(Dbref::GOD, "_PASSWORD")
                .unwrap()
                .starts_with("$argon2id$")
        );
        assert!(!w.attr_value(Dbref::GOD, "_PASSWORD").unwrap().contains(&generated));
    }

    #[test]
    fn god_is_assigned_the_god_profile() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        assert_eq!(w.attr_value(Dbref::GOD, "_PROFILES"), Some("god"));
    }

    #[test]
    fn founding_objects_carry_their_registry_defaults() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        // Every registered attribute exists from the start, described or not.
        assert!(w.attr_value(Dbref::LIMBO, "BACKGROUND").is_some());
        assert!(w.attr_value(Dbref::LIMBO, "_GX").is_some());
        assert!(w.attr_value(Dbref::GOD, "_VISITED").is_some());
        // The bootstrap's own descriptions replaced the defaults.
        assert!(
            w.attr_value(Dbref::LIMBO, "DESC")
                .unwrap()
                .contains("quiet grey room")
        );
    }

    #[test]
    fn the_founding_objects_cannot_be_destroyed() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        for id in [Dbref::MASTER, Dbref::GOD, Dbref::LIMBO] {
            assert!(w.destroy(id).is_err(), "{id} was destructible");
        }
        assert_eq!(w.len(), 3);
    }

    #[test]
    fn a_short_god_password_is_refused() {
        let mut w = World::new();
        assert!(matches!(
            bootstrap(&mut w, Some("abc")),
            Err(PasswordError::TooShort { .. })
        ));
    }

    #[test]
    #[should_panic(expected = "bootstrap requires an empty world")]
    fn bootstrapping_twice_panics_rather_than_corrupting_dbrefs() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let _ = bootstrap(&mut w, Some("opensesame"));
    }
}
