//! Room backgrounds.
//!
//! Every room gets one. A room whose owner has not chosen a picture is given
//! one of the built-in scenes when it is created, so no room is ever a blank
//! rectangle — and because the choice is made once and stored, a room does not
//! change its appearance every time somebody walks in.

use super::object::{Dbref, ObjType};
use super::world::World;

/// The scenes shipped in `web/assets/backgrounds`, fetched by `fetch-art`.
///
/// Names only: the path is built by [`url_for`], so moving the directory is a
/// change in one place.
pub const SCENES: &[&str] = &["library", "campfire", "tavern", "parlour", "hall"];

/// Where the page loads a scene from.
pub fn url_for(scene: &str) -> String {
    format!("/assets/backgrounds/{scene}.jpg")
}

/// The scene a room should be given at creation.
///
/// Chosen from the room's own dbref rather than at random, so the same room
/// always has the same background — including after a snapshot is reloaded,
/// which a random choice would silently change.
pub fn scene_for(room: Dbref) -> &'static str {
    let index = room.as_i64().rem_euclid(SCENES.len() as i64) as usize;
    SCENES[index]
}

/// Give a room a background if it has not got one.
///
/// Written through the server's own attribute path, since this happens as part
/// of creating the room rather than at anyone's request. An owner may change it
/// afterwards with `@set here/BACKGROUND=...`.
pub fn assign_default(world: &mut World, room: Dbref) {
    if !world.is_type(room, ObjType::Room) {
        return;
    }
    if !world.attr_value(room, "BACKGROUND").unwrap_or_default().is_empty() {
        return;
    }
    let url = url_for(scene_for(room));
    let _ = world.set_attr_internal(room, "BACKGROUND", url);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};

    fn world() -> World {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        w
    }

    #[test]
    fn every_scene_is_on_disk() {
        // The list and the files must not drift apart, or rooms would ask the
        // page for pictures that are not there.
        for scene in SCENES {
            let path = format!("web/assets/backgrounds/{scene}.jpg");
            assert!(
                std::path::Path::new(&path).exists(),
                "{path} is missing — run: cargo run --bin fetch-art"
            );
        }
    }

    #[test]
    fn the_credits_account_for_every_scene() {
        let credits = std::fs::read_to_string("web/assets/backgrounds/CREDITS.md")
            .expect("CREDITS.md — run: cargo run --bin fetch-art");
        for scene in SCENES {
            assert!(credits.contains(&format!("## {scene}.jpg")), "{scene} uncredited");
        }
    }

    #[test]
    fn a_room_always_gets_the_same_scene() {
        // Chosen from the dbref, not at random, so reloading a snapshot cannot
        // silently redecorate the world.
        let first = scene_for(Dbref(7));
        for _ in 0..20 {
            assert_eq!(scene_for(Dbref(7)), first);
        }
    }

    #[test]
    fn scenes_are_spread_across_neighbouring_rooms() {
        let chosen: Vec<&str> = (0..5).map(|n| scene_for(Dbref(n))).collect();
        let distinct: std::collections::HashSet<_> = chosen.iter().collect();
        assert_eq!(distinct.len(), SCENES.len(), "{chosen:?}");
    }

    #[test]
    fn a_dug_room_comes_with_a_background() {
        let mut w = world();
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        assign_default(&mut w, hall);
        let background = w.attr_value(hall, "BACKGROUND").unwrap();
        assert!(background.starts_with("/assets/backgrounds/"), "{background}");
        assert!(background.ends_with(".jpg"), "{background}");
    }

    #[test]
    fn a_chosen_background_is_never_overwritten() {
        let mut w = world();
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        w.set_attr(hall, "BACKGROUND", "/assets/mine.jpg", Dbref::GOD).unwrap();
        assign_default(&mut w, hall);
        assert_eq!(w.attr_value(hall, "BACKGROUND"), Some("/assets/mine.jpg"));
    }

    #[test]
    fn only_rooms_get_backgrounds() {
        let mut w = world();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assign_default(&mut w, rock);
        assert_eq!(w.attr_value(rock, "BACKGROUND"), None);
    }
}
