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
    // The master room is not a place, but its background is what a stranger
    // sees behind the login page, so it is the one picture in the world that
    // must never be missing.
    super::background::assign_default(world, master);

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

    seed_admin_tools(world);
    seed_trash(world);

    let generated = match god_password {
        Some(p) => {
            password::long_enough(p, password::MIN_LENGTH)?;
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

/// Marks the objects this file creates, so they can be recognised again.
///
/// A name would not do: somebody may rename the Admin shortcut, and finding it
/// gone the next morning and making a second one would be worse than useless.
pub const TOOL_ATTR: &str = "_TOOL";

/// A fingerprint of the script this server last wrote into a seeded tool.
///
/// The recurring bug in this codebase, and this is the fourth time: something
/// is seeded once and then never revisited, so a world that has already booted
/// keeps whatever it was given the first time. Connect Four shipped, was
/// improved four times over, and every world that already had one went on
/// playing the first version — dots in the squares, buttons that did not line
/// up, and no way to start again.
///
/// So each tool remembers what it was handed. On every start, a tool whose
/// script still matches its stamp is one nobody has touched, and it is brought
/// up to date; one that does not match has been rewritten by somebody, and is
/// theirs. No list of old versions to keep, and it works for every version
/// after this one without anybody having to remember to add anything.
///
/// A tool with *no* stamp predates this and is upgraded once, on the reasoning
/// that it cannot have been edited by anybody who then also kept the server
/// from writing a stamp. That costs an edit made before this existed, which is
/// a real cost and worth saying out loud; from the next start it is exact.
pub const TOOL_STAMP: &str = "_TOOL_SCRIPT";

/// A stable fingerprint of some text.
///
/// FNV-1a, spelled out, because this one is written into the database: a hash
/// from the standard library is not promised to give the same answer between
/// Rust versions, and a stamp that changed under a world would upgrade every
/// tool once for no reason.
fn fingerprint(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.trim().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Write a tool's script and remember what was written.
fn stamp_script(world: &mut World, id: Dbref, script: &str) {
    let _ = world.set_attr_internal(id, "SCRIPT", script);
    let _ = world.set_attr_internal(id, TOOL_STAMP, fingerprint(script));
}

/// Bring a seeded tool up to date, unless somebody has made it their own.
///
/// `true` when it was rewritten, for the log — an operator restarting a server
/// should be able to see that their Connect Four changed and why.
fn refresh(world: &mut World, id: Dbref, write: fn(&mut World, Dbref)) -> bool {
    let script = world.attr_value(id, "SCRIPT").unwrap_or_default().to_string();
    let stamped = world.attr_value(id, TOOL_STAMP).unwrap_or_default().to_string();
    let ours = stamped.is_empty() || stamped == fingerprint(&script);
    if !ours {
        // Said, because it looks exactly like the new binary not having been
        // loaded: everything else changed, and this did not.
        tracing::warn!(
            tool = %world.get(id).map(|o| o.name.clone()).unwrap_or_default(),
            "not brought up to date: its script has been changed on this server, \
             so this build's version of it was left out"
        );
        return false;
    }
    write(world, id);
    world.attr_value(id, "SCRIPT").unwrap_or_default() != script
}

/// Give a world the Admin shortcut and the Approval Gallery if it has not got
/// them, and say how many were added.
///
/// Run on **every** start, not only when a world is created — the same as
/// `profile::seed`, and for the same reason: a world made before these existed
/// should gain them rather than quietly lacking them. That is not a hypothetical
/// case. It is what happens to every world made before this was written.
///
/// These are written in GOMTalk rather than built into the server, which is the
/// point of the panel mechanism: if the only window a script could open were
/// this one, it would not be a mechanism, it would be a gallery with a coat of
/// paint. Everything below could have been typed in by a player with the right
/// permissions, and can be read, changed or thrown away the same way.
///
/// `VISIBLE_TO` keeps it off everyone else's shortcut bar. It names `@approve`
/// rather than a profile, so seeing it and being able to use it are the same
/// question.
/// The name the Trash character is made with.
///
/// A name and not an identity: it is found by its marker, so renaming it is
/// somebody's business and does not make a second one.
pub const TRASH_NAME: &str = "Trash";

/// Give a world its Trash character if it has not got one.
///
/// Trash owns what a destroyed player owned. The point of it is an owner that
/// **cannot be destroyed and cannot come back as somebody else** — a freed
/// dbref is the first one handed out again, and `perm::can` grants an owner
/// everything over what they own, so a character landing on a dead player's
/// number would inherit rights over a stranger's rooms. Handing those objects
/// to something permanent does not defer that problem; it ends it.
///
/// Five things were decided here rather than left open, and each is the small
/// answer rather than the general one:
///
/// * **Which dbref.** Whatever is free. It cannot be a fixed low number —
///   `#0`, `#1` and `#2` are the master room, God and Limbo, and `#3` is a real
///   object in every world that already exists — so it is created like
///   anything else and found by the marker every seeded object already carries.
/// * **It holds no profiles.** `perm::may_run` is the union of what somebody's
///   profiles allow, so none of them allows nothing: Trash cannot run a
///   command, and neither can a script on an object it owns, since a
///   non-player actor is judged by its owner's profiles. A new character is
///   given `player` by the attribute registry, so this is cleared rather than
///   left.
/// * **It has no password.** `password::check` refuses an empty stored hash
///   outright rather than comparing against it, so there is no password that
///   connects as Trash and none can be set by anybody but God.
/// * **It lives in the master room.** Nobody stands there, so Trash is in no
///   room's contents and on nobody's screen — and what it inherits is moved
///   inside Trash, which keeps that out of the world's rooms too.
/// * **It cannot be destroyed.** [`World::destroy`] refuses it by name of its
///   marker, the way it already refuses the three founding objects. An owner
///   that could be destroyed would leave exactly the dangling owners this
///   exists to prevent, one level up.
pub fn seed_trash(world: &mut World) -> bool {
    if !world.exists(Dbref::MASTER) {
        return false;
    }
    if crate::db::upkeep::trash(world).is_some() {
        return false;
    }
    // A character belongs to itself, like God. `@chown` has always refused to
    // give a person away, and an owner of Trash would be somebody with rights
    // over everything that was ever thrown away.
    let Ok(id) = world.create_self_owned(ObjType::Player, TRASH_NAME) else {
        // A world where somebody has already made a character called Trash.
        // Theirs, and not something to take away from them: the marker is what
        // makes this one Trash, so the next start tries again under whatever
        // name is free by then.
        return false;
    };
    let _ = world.set_attr_internal(id, TOOL_ATTR, "trash");
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "What nobody owns any more. Things their owner left behind are in here; \
         rooms and doorways stayed where they were.",
    );
    // Nothing at all, which is what makes it harmless. See above.
    let _ = crate::perm::profile::assign(world, id, &[]);
    let _ = world.move_to(id, Dbref::MASTER);
    true
}

pub fn seed_admin_tools(world: &mut World) -> usize {
    let god = Dbref::GOD;
    let master = Dbref::MASTER;
    if !world.exists(god) || !world.exists(master) {
        return 0;
    }


    let mut added = 0;
    let admin = match existing(world, "admin") {
        Some(id) => {
            // Made by an older server, when this was a script rather than a
            // folder. `seed_admin_tools` runs on every start precisely so that
            // a world can catch up with the one it is running on.
            if refresh(world, id, write_admin) {
                tracing::info!("the Admin shortcut has been brought up to date");
            }
            id
        }
        None => {
            let Ok(id) = world.create(ObjType::Thing, "Admin", god) else {
                return added;
            };
            added += 1;
            world.move_to(id, master).expect("the master room exists");
            let _ = world.set_attr_internal(id, TOOL_ATTR, "admin");
            write_admin(world, id);
            id
        }
    };

    match existing(world, "logout") {
        Some(id) => {
            // It was once written as `logout the actor`, which no longer
            // parses at all — a world that booted on that version carried a
            // Logout that did nothing but write an error to the log.
            if refresh(world, id, write_logout) {
                tracing::info!("the Logout shortcut has been brought up to date");
            }
        }
        None => {
            if let Ok(logout) = world.create(ObjType::Thing, "Logout", god) {
                added += 1;
                world.move_to(logout, master).expect("the master room exists");
                let _ = world.set_attr_internal(logout, TOOL_ATTR, "logout");
                write_logout(world, logout);
            }
        }
    }

    for (tool, name, write) in [
        (
            "picture-editor",
            "Picture Editor",
            write_picture_editor as fn(&mut World, Dbref),
        ),
        ("script-editor", "Script Editor", write_script_editor),
        ("who", "WHO", write_who),
        ("explorer", "Object Explorer", write_explorer),
    ] {
        match existing(world, tool) {
            Some(id) => {
                if refresh(world, id, write) {
                    tracing::info!(tool, "brought up to date");
                }
            }
            None => {
                if let Ok(id) = world.create(ObjType::Thing, name, god) {
                    added += 1;
                    world.move_to(id, master).expect("the master room exists");
                    let _ = world.set_attr_internal(id, TOOL_ATTR, tool);
                    write(world, id);
                }
            }
        }
    }

    // Not in the master room: a game is somewhere you go, not something on
    // everybody's desktop. Room 2 is where people arrive.
    // A whiteboard in Limbo, beside the games: anybody standing there draws
    // on it, and anybody can make another with `@set thing/VIEW=board`.
    match existing(world, "whiteboard") {
        Some(id) => {
            if refresh(world, id, write_whiteboard) {
                tracing::info!("the Whiteboard has been brought up to date");
            }
        }
        None => {
            if world.exists(Dbref::LIMBO)
                && let Ok(id) = world.create(ObjType::Thing, "Whiteboard", god)
            {
                added += 1;
                world.move_to(id, Dbref::LIMBO).expect("room 2 exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "whiteboard");
                write_whiteboard(world, id);
            }
        }
    }

    match existing(world, "connect-four") {
        Some(id) => {
            if refresh(world, id, write_connect_four) {
                tracing::info!("Connect Four has been brought up to date");
            }
        }
        None => {
            if world.exists(Dbref::LIMBO)
                && let Ok(id) = world.create(ObjType::Thing, "Connect Four", god)
            {
                added += 1;
                world.move_to(id, Dbref::LIMBO).expect("room 2 exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "connect-four");
                write_connect_four(world, id);
            }
        }
    }

    // Wherever Connect Four is, rather than at a fixed address of its own.
    //
    // A new world has both in room 2. A world somebody has tidied has them in
    // whatever they made to keep such things in — a folder called Apps, say —
    // and a calculator that appeared in the lobby instead would be a thing they
    // had to put away again. The two belong together, so one follows the other.
    // Chess, beside Connect Four for the same reason the Calculator is. A copy
    // somebody installed by hand — uploaded to a server before it shipped
    // one — is recognised by the marker its script opens with and made the
    // seeder's own, rather than being given a twin.
    let chess = match existing(world, "chess") {
        Some(id) => Some(id),
        None => adopt(world, "chess", CHESS_MARKER),
    };
    match chess {
        Some(id) => {
            if refresh(world, id, write_chess) {
                tracing::info!("Chess has been brought up to date");
            }
        }
        None => {
            let beside = existing(world, "connect-four")
                .and_then(|game| world.get(game).map(|o| o.location))
                .filter(|where_| world.exists(*where_))
                .unwrap_or(Dbref::LIMBO);
            if world.exists(beside)
                && let Ok(id) = world.create(ObjType::Thing, "Chess", god)
            {
                added += 1;
                world.move_to(id, beside).expect("somewhere to put it");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "chess");
                write_chess(world, id);
            }
        }
    }

    match existing(world, "calculator") {
        Some(id) => {
            if refresh(world, id, write_calculator) {
                tracing::info!("the Calculator has been brought up to date");
            }
        }
        None => {
            let beside = existing(world, "connect-four")
                .and_then(|game| world.get(game).map(|o| o.location))
                .filter(|where_| world.exists(*where_))
                .unwrap_or(Dbref::LIMBO);
            if world.exists(beside)
                && let Ok(id) = world.create(ObjType::Thing, "Calculator", god)
            {
                added += 1;
                world.move_to(id, beside).expect("somewhere to put it");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "calculator");
                write_calculator(world, id);
            }
        }
    }

    // Beside the game, and for the same reason: a jukebox is somewhere you go
    // and stand, not something that follows you about on a shortcut bar.
    match existing(world, "sound-player") {
        Some(id) => {
            if refresh(world, id, write_sound_player) {
                tracing::info!("the Media Player has been brought up to date");
            }
        }
        None => {
            if world.exists(Dbref::LIMBO)
                && let Ok(id) = world.create(ObjType::Thing, "Media Player", god)
            {
                added += 1;
                world.move_to(id, Dbref::LIMBO).expect("room 2 exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "sound-player");
                write_sound_player(world, id);
            }
        }
    }

    // On everybody's shortcut bar, since a letter can arrive wherever you are.
    // Seen by whoever may use `@mail`, which leaves guests out: a guest's
    // character is emptied and handed on, and would have nowhere to keep one.
    match existing(world, "messages") {
        Some(id) => {
            if refresh(world, id, write_messages) {
                tracing::info!("Messages has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Messages", god) {
                added += 1;
                world.move_to(id, master).expect("the master room exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "messages");
                write_messages(world, id);
            }
        }
    }

    // News, beside Messages on everybody's bar: a folder whose contents are
    // news for everyone. Locked when it is made so that admins may post to it,
    // and never locked again — an owner who has since unlocked it, or locked
    // it differently, meant to.
    match existing(world, crate::db::news::TOOL) {
        Some(id) => {
            if refresh(world, id, write_news) {
                tracing::info!("News has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "News", god) {
                added += 1;
                world.move_to(id, master).expect("the master room exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, crate::db::news::TOOL);
                let _ = world.set_lock(id, "RECEIVELOCK", Some("profile^admin".into()), god);
                write_news(world, id);
            }
        }
    }

    // The Calendar, beside News: everybody's events, and each person's own.
    // Locked the same way, so that admins may post to everybody's.
    match existing(world, crate::db::calendar::TOOL) {
        Some(id) => {
            if refresh(world, id, write_calendar) {
                tracing::info!("the Calendar has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Calendar", god) {
                added += 1;
                world.move_to(id, master).expect("the master room exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, crate::db::calendar::TOOL);
                let _ = world.set_lock(id, "RECEIVELOCK", Some("profile^admin".into()), god);
                write_calendar(world, id);
            }
        }
    }

    // The bell, on everybody's bar: what is waiting for each person — letters
    // and news — counted on its icon and listed when it is clicked.
    match existing(world, NOTIFICATIONS) {
        Some(id) => {
            if refresh(world, id, write_notifications) {
                tracing::info!("Notifications has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Notifications", god) {
                added += 1;
                world.move_to(id, master).expect("the master room exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, NOTIFICATIONS);
                write_notifications(world, id);
            }
        }
    }

    // Beside the Media Player: another thing you go and stand beside with
    // other people, rather than carry about.
    match existing(world, "doom") {
        Some(id) => {
            if refresh(world, id, write_doom) {
                tracing::info!("Doom has been brought up to date");
            }
        }
        None => {
            let beside = existing(world, "sound-player")
                .and_then(|player| world.get(player).map(|o| o.location))
                .filter(|where_| world.exists(*where_))
                .unwrap_or(Dbref::LIMBO);
            if world.exists(beside)
                && let Ok(id) = world.create(ObjType::Thing, "Doom", god)
            {
                added += 1;
                world.move_to(id, beside).expect("somewhere to put it");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "doom");
                write_doom(world, id);
            }
        }
    }

    // Its own thing beside the Gallery, not a section of it. A sound cannot be
    // blurred, so a queue of them has nothing in common with a wall of blurred
    // pictures except the word "pending" — and one window that did both would
    // be two lists sharing a title.
    match existing(world, "sound-approval") {
        Some(id) => {
            if refresh(world, id, write_sound_approval) {
                tracing::info!("the Media Approval has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Media Approval", god) {
                added += 1;
                world.move_to(id, admin).expect("the Admin object exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "sound-approval");
                write_sound_approval(world, id);
            }
        }
    }

    match existing(world, "profiles") {
        Some(id) => {
            if refresh(world, id, write_profiles) {
                tracing::info!("the Profiles tool has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Profiles", god) {
                added += 1;
                world.move_to(id, admin).expect("the Admin object exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "profiles");
                write_profiles(world, id);
            }
        }
    }

    match existing(world, "server-settings") {
        Some(id) => {
            if refresh(world, id, write_server_settings) {
                tracing::info!("the Server Settings tool has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Server Settings", god) {
                added += 1;
                world.move_to(id, admin).expect("the Admin object exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "server-settings");
                write_server_settings(world, id);
            }
        }
    }

    match existing(world, "bans") {
        Some(id) => {
            if refresh(world, id, write_bans) {
                tracing::info!("the Bans tool has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "Bans", god) {
                added += 1;
                world.move_to(id, admin).expect("the Admin object exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "bans");
                write_bans(world, id);
            }
        }
    }

    match existing(world, "profile-folder") {
        Some(id) => {
            if refresh(world, id, write_profile_folder) {
                tracing::info!("the Profiles folder has been brought up to date");
            }
        }
        None => {
            if let Ok(id) = world.create(ObjType::Thing, "All Profiles", god) {
                added += 1;
                world.move_to(id, admin).expect("the Admin object exists");
                let _ = world.set_attr_internal(id, TOOL_ATTR, "profile-folder");
                write_profile_folder(world, id);
            }
        }
    }

    match existing(world, "gallery") {
        Some(id) => {
            // What this server wrote it may replace; a gallery somebody has
            // rewritten is theirs. Which of the two it is, the stamp says.
            if refresh(world, id, write_gallery) {
                tracing::info!("the Approval Gallery has been brought up to date");
            }
        }
        None => {
            if let Ok(gallery) = world.create(ObjType::Thing, "Approval Gallery", god) {
                added += 1;
                // Inside the Admin object, which is where its double-click
                // list looks.
                world.move_to(gallery, admin).expect("the Admin object exists");
                let _ = world.set_attr_internal(gallery, TOOL_ATTR, "gallery");
                write_gallery(world, gallery);
            }
        }
    }

    dress_tools(world);
    added
}

/// A tool somebody installed by hand, recognised by the marker its script
/// opens with, and made the seeder's own: `_TOOL` set, the stamp left empty,
/// so `refresh` brings it up to date once and stamps it. From then on the
/// ordinary rule holds — a copy somebody edits is theirs.
fn adopt(world: &mut World, tool: &str, marker: &str) -> Option<Dbref> {
    let found = world
        .iter()
        .find(|o| {
            o.otype == ObjType::Thing
                && o.attr_value(TOOL_ATTR).unwrap_or_default().is_empty()
                && o.attr_value("SCRIPT").unwrap_or_default().trim_start().starts_with(marker)
        })
        .map(|o| o.id)?;
    let _ = world.set_attr_internal(found, TOOL_ATTR, tool);
    tracing::info!(%found, tool, "adopted a copy somebody had installed by hand");
    Some(found)
}

/// The seeded tool marked this way, if the world has one.
fn existing(world: &World, tool: &str) -> Option<Dbref> {
    world
        .iter()
        .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == tool)
        .map(|o| o.id)
}

/// The picture each seeded tool wears, from `web/assets/icons`. See the
/// CREDITS file there for where they came from.
const TOOL_ICONS: &[(&str, &str)] = &[
    ("admin", "admin.svg"),
    ("logout", "logout.svg"),
    ("picture-editor", "picture-editor.svg"),
    ("script-editor", "script-editor.svg"),
    ("who", "who.svg"),
    ("explorer", "explorer.svg"),
    ("gallery", "gallery.svg"),
    ("sound-player", "media-player.svg"),
    ("sound-approval", "media-approval.svg"),
    ("messages", "messages.svg"),
    (crate::db::news::TOOL, "news.svg"),
    (crate::db::calendar::TOOL, "calendar.svg"),
    ("whiteboard", "whiteboard.svg"),
    (NOTIFICATIONS, "bell.svg"),
    ("doom", "doom.svg"),
    ("profiles", "profiles.svg"),
    ("profile-folder", "all-profiles.svg"),
    ("server-settings", "server-settings.svg"),
    ("bans", "bans.svg"),
    ("calculator", "calculator.svg"),
    ("connect-four", "connect-four.svg"),
    ("chess", "chess.svg"),
];

/// Where the server keeps the icons it ships.
pub(crate) const SHIPPED_ICONS: &str = "/assets/icons/";

/// Give every seeded tool its icon, on every start — and never over one
/// somebody chose.
///
/// Apart from the script, because an icon is not the script: a tool whose
/// owner has rewritten what it does is still worth a picture, and one whose
/// owner has given it a picture keeps it. An `ICON` that is empty or one of
/// ours is ours to set; anything else is somebody's, and is left alone. An
/// uploaded `PICTURE` is somebody's too, and shows instead of ours — `ICON`
/// would otherwise win over it, since an icon is what a picture is for.
fn dress_tools(world: &mut World) {
    for (tool, file) in TOOL_ICONS {
        let Some(id) = existing(world, tool) else { continue };
        let icon = world.attr_value(id, "ICON").unwrap_or_default().trim().to_string();
        if !icon.is_empty() && !icon.starts_with(SHIPPED_ICONS) {
            continue;
        }
        let pictured = !world.attr_value(id, "PICTURE").unwrap_or_default().trim().is_empty();
        let wanted = if pictured { String::new() } else { format!("{SHIPPED_ICONS}{file}") };
        if icon != wanted {
            let _ = world.set_attr_internal(id, "ICON", &wanted);
        }
    }
}

/// The gallery script as first shipped, when it glued a "d" onto the button's
/// name to make a past tense.
///
/// It read `1 picture(s) approve d.` — the join it used puts a space in — and
/// `1 picture(s) rejectd.` for the other button, which nobody had looked at.
#[cfg(test)]
const OLD_GALLERY_SCRIPT: &str = "\
on double_click
  put pending() into waiting
  if words(waiting) is 0 then
    tell the actor \"Nothing is waiting to be approved.\"
    exit double_click
  end if
  new panel \"Approval Gallery\"
  arrange \"thumbnails\"
  choose \"many\"
  repeat with i = 1 to words(waiting)
    add word(i, waiting)
  end repeat
  button \"approve\" \"Approve\"
  danger \"reject\" \"Delete\"
  show panel to the actor
end double_click

on panel_action pressed picked
  put 0 into done
  repeat with i = 1 to words(picked)
    if pressed is \"approve\" then
      approve word(i, picked)
    else
      reject word(i, picked)
    end if
    put done + 1 into done
  end repeat
  if done is 0 then
    tell the actor \"Nothing was picked.\"
  else
    tell the actor done && \"picture(s)\" && pressed && \"d.\"
  end if
end panel_action

on panel_open what
  new panel \"A closer look\"
  arrange \"thumbnails\"
  add what
  show panel to the actor
end panel_open
";

/// The Logout script as first shipped, when the verb took an argument.
///
/// Kept for the same reason as the Admin one below: what this server wrote it
/// may replace, and what anybody else wrote is theirs.
#[cfg(test)]
const OLD_LOGOUT_SCRIPT: &str = "\
on double_click
  tell the actor \"Goodbye.\"
  logout the actor
end double_click
";

/// The script Admin used to carry, before `VIEW = folder` did the same thing.
///
/// Kept so an existing world can be upgraded without trampling somebody who
/// has deliberately rewritten it: what we wrote, we may replace; what anyone
/// else wrote is theirs.
#[cfg(test)]
const OLD_ADMIN_SCRIPT: &str = "\
on double_click
  new panel \"Admin\"
  arrange \"list\"
  put things(me) into inside
  repeat with i = 1 to words(inside)
    add word(i, inside)
  end repeat
  show panel to the actor
end double_click

on panel_open what
  send \"double_click\" to what
end panel_open
";

fn write_admin(world: &mut World, admin: Dbref) {
    let _ = world.set_attr_internal(admin, "VISIBLE_TO", "@approve");
    let _ = world.set_attr_internal(
        admin,
        "DESC",
        "Tools for looking after the world. Double-click to see what is inside.",
    );
    // A folder, rather than a script that hand-rolls one. What it used to do —
    // list what is inside and open whatever was chosen — is what a folder is.
    let _ = world.set_attr_internal(admin, "VIEW", "folder");
    stamp_script(world, admin, "");
}

/// The Logout shortcut.
///
/// No `VISIBLE_TO`, unlike Admin: everybody needs a way out, and a way out that
/// only some people can see is not one.
///
/// A script rather than something the server knows about, for the reason the
/// whole panel mechanism exists — and it is two lines, which is a fair
/// demonstration that the mechanism is worth having. `quit` takes nothing and
/// always means whoever set it off, so there is no way to write a Logout
/// object that turns somebody *else* out of the world.
fn write_logout(world: &mut World, logout: Dbref) {
    let _ = world.set_attr_internal(
        logout,
        "DESC",
        "Double-click to leave the world. You will be asked to connect again.",
    );
    stamp_script(world, logout, "\
on double_click
  tell the actor \"Goodbye.\"
  quit
end double_click
",
    );
}

/// The picture editor, as an application.
///
/// Two lines, and that is the point: the widget is page code — a script gets
/// ten statements a tick and a drag fires sixty events a second — so what a
/// script does is *name* an editor and say what to open it on. Everything
/// below could have been typed in by anybody with the right permissions, and
/// can be read, changed or thrown away the same way.
fn write_picture_editor(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Double-click to choose one of your pictures and set its zoom and \
         centring. Drag the picture to move it, and use the wheel or the \
         slider to zoom.",
    );
    stamp_script(world, id, "\
on double_click
  edit \"pictures\" of the actor
end double_click
",
    );
}

/// The script editor, likewise.
///
/// Opened on itself, which is a fair demonstration: the first thing it shows
/// you is the two lines that opened it.
fn write_script_editor(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Double-click to write GOMTalk with colour and line numbers. It opens \
         on itself; the button beside any object's SCRIPT opens it on that.",
    );
    stamp_script(world, id, "\
on double_click
  edit \"script\" of me
end double_click
",
    );
}

/// WHO, which is the object explorer with its question already asked.
///
/// The oldest command in any MUD, and here it is not a command at all: it is
/// the same window the explorer opens, with People and Connected already
/// ticked and the answer already in it. Which is the whole reason there is one
/// window rather than two — a WHO that was its own thing would be a second
/// list of people to keep agreeing with the first.
fn write_who(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Double-click to see who is connected. It is the object explorer with \
         Players and Connected already ticked, so you can widen the search from \
         there rather than starting again.",
    );
    stamp_script(world, id, "\
on double_click
  explore \"connected\"
end double_click
",
    );
}

/// The same window, opened on your own things.
fn write_explorer(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Double-click to look through your own things. Tick Players to search \
         characters as well, and Connected to narrow those to whoever is here. \
         The box takes part of a name, or a pattern with * and ?.",
    );
    stamp_script(world, id, "\
on double_click
  explore \"\"
end double_click
",
    );
}

/// A jukebox, and the shortest of these by a long way.
///
/// There is no script at all. An object is a sound player because its `VIEW`
/// says so, and nothing else — so what makes this one a jukebox is one
/// attribute, and anybody who sets the same attribute on a shoebox has a
/// jukebox in a shoebox. That is the point of doing it through the view rather
/// than through a blessed object: this one is an example, not a mechanism.
///
/// Its `TEXT` is the playlist, and its playlist starts out explaining itself.
/// Lines that are not web addresses are skipped, so the instructions can live
/// in the thing they are instructions for and cost nothing.
/// Rename a seeded tool, if this server is what named it.
///
/// Only the name. `_TOOL` is how the seeder finds what it wrote, so changing
/// that would make it fail to recognise its own work and seed a second of
/// everything on the next boot. And only where the name is one this server
/// chose: anything renamed by hand is somebody's, and an upgrade that quietly
/// took that away would be worse than one that never ran.
fn rename_tool(world: &mut World, id: Dbref, was: &str, now: &str) {
    if world.get(id).map(|o| o.name.as_str()) != Some(was) {
        return;
    }
    let _ = world.set_name(id, now);
}

fn write_sound_player(world: &mut World, id: Dbref) {
    rename_tool(world, id, "Sound Player", "Media Player");
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "A jukebox. Double-click it for the player: a progress bar you can drag, \
         and everybody in the room hears the same thing at the same time. Its \
         TEXT is the playlist — one web address per line — and a sound file \
         dropped onto it is added to the end.",
    );
    // The view is the whole of what makes this a player. Set the same on
    // anything else and that is a player too.
    let _ = world.set_attr_internal(id, "VIEW", "sound");

    // Only when there is nothing there. This runs on every start, and the
    // playlist is precisely the part somebody is expected to change — a
    // starting point that came back every restart would be a starting point
    // nobody could leave.
    if world.attr_value(id, "TEXT").unwrap_or_default().trim().is_empty() {
        let _ = world.set_attr_internal(
            id,
            "TEXT",
            "\
# This is the playlist. One web address to a line.
#
# A line that is not a web address is ignored, which is why these are here.
# Only http and https: anything else is refused, because a playlist that
# could hold any address at all would be a way of running things inside
# somebody else's browser.
#
# A YouTube link plays through YouTube's own player. Anything else has to be
# a sound file whose host allows other sites to read it.
#
# Drop a sound file onto this object and it becomes a track inside it. It
# will not play for anybody until an administrator has approved it.
",
        );
    }

    // No script, and stamped as having none. `refresh` compares the stamp with
    // a fingerprint of whatever `SCRIPT` holds now, so this says "the server
    // wrote this and left it scriptless" — and the moment somebody gives it a
    // script, it stops being the server's to rewrite.
    stamp_script(world, id, "");
}

/// The queue of sounds waiting to be allowed.
///
/// A sound player, and that is the whole trick: its playlist is everything
/// waiting rather than anything anybody wrote, so it reuses the window that
/// already exists — the list, the bar, the controls — and adds only Approve
/// and Delete against each row. What makes it the queue rather than a jukebox
/// is its `_TOOL`, which the server sets and nobody else can, so an ordinary
/// player cannot be turned into one by writing an attribute.
///
/// Only somebody who may approve can open it, checked where it is answered.
/// What it plays carries `review=1`, which is the one way a sound nobody has
/// approved is ever heard — and nothing about it is broadcast to the room,
/// because judging a sound is not something a room does together.
fn write_sound_approval(world: &mut World, id: Dbref) {
    rename_tool(world, id, "Sound Approval", "Media Approval");
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Sounds people have uploaded and nobody has allowed yet. Double-click \
         to hear them one at a time and decide. Nothing here plays for anybody \
         else until it is approved.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "sound");
    // Seen by the people who can act on it, the same rule the Admin object
    // uses: being able to see it and being able to use it are one question.
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "@approve");
    stamp_script(world, id, "");
}

/// Messages: letters to people who are not here, kept until they read them.
///
/// A view and nothing else, like Profiles: what it opens is decided by its
/// `VIEW`, and the letters are kept beside the world rather than on it.
fn write_messages(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Your letters. Write to anybody with a character, here or not, and they \
         are told when they next arrive. Double-click to open. From a terminal, \
         @mail does the same.",
    );
    let _ = world.set_attr_internal(id, "VIEW", crate::net::mailroom::VIEW);
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "@mail");
    stamp_script(world, id, "");
}

/// What the bell is marked with, among the seeded tools.
pub const NOTIFICATIONS: &str = "notifications";

/// Notifications: the bell. A view and nothing else — what it shows is each
/// person's own, worked out by the server when they look.
fn write_notifications(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "What is waiting for you: letters you have not read, and news you have \
         not seen. The number on it is how many. Click it to see them.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "notifications");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "");
    stamp_script(world, id, "");
}

/// News: whatever is put in it is news for everybody.
///
/// A folder, so it opens as one even while empty, and so its icon takes
/// things dropped on it. Who may is its receive lock — `@lock/receive News=…`.
fn write_news(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "News for everybody. Anything put in here is announced, and waits on \
         everyone's bell until they have opened it. Double-click to read. From a \
         terminal, @news does the same. Who may post is its receive lock.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "folder");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "@news");
    stamp_script(world, id, "");
}

/// The Whiteboard: a canvas everybody in the room draws on together.
fn write_whiteboard(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "A board everybody in the room draws on together, and sees drawn on \
         as it happens, freehand or in straight lines. Anyone standing here \
         may draw, or erase the whole board, unless it is locked for use; \
         whoever may change it may save the drawing as its picture. Any \
         thing becomes one with VIEW=board.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "board");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "");
    stamp_script(world, id, "");
}

/// The Calendar: everybody's events and your own, with reminders.
fn write_calendar(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Everybody's calendar and your own. An event is announced when it is \
         put on everybody's, reminded of before it starts, and counted on the \
         bell while it is due. Say whether you are going to one of everybody's. \
         From a terminal, @calendar does the same. Who may post to everybody's \
         is its receive lock.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "calendar");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "@calendar");
    stamp_script(world, id, "");
}

/// Doom, for up to four people in a room and anybody else there to watch.
///
/// A view and nothing else, like the Media Player: what it is, is its `VIEW`,
/// and the game runs in the server rather than in a script.
fn write_doom(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Doom, for up to four people in this room. Double-click it to start a \
         game or join one; everybody else here with the desktop open watches. \
         Arrows or WASD move, Ctrl or a click fires, Space opens doors, Shift \
         runs, 1 to 7 change weapons, Tab shows the map, T talks.",
    );
    let _ = world.set_attr_internal(id, "VIEW", crate::net::doom_table::VIEW);
    stamp_script(world, id, "");
}

/// The profile editor, as an object.
///
/// A view and nothing else, like the Media Player: the window is opened by what
/// the object says it is, so a script would only get in the way of the
/// double-click that opens it.
///
/// Seen by whoever may run `@profile`, which is the same question the editor
/// asks when it is opened — so a shortcut somebody can see is a shortcut that
/// will work, and one that would refuse is not offered.
fn write_profiles(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Every profile, what each one may do, and who holds it. Double-click to \
         open. Reading is for anybody who may run @profile; changing a profile \
         is God's alone.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "profiles");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "@profile");
    stamp_script(world, id, "");
}

/// Server Settings: everything that controls how the server works, changed
/// from inside the game. God's alone — hidden from everybody else, admins
/// included, and refused to them if they find a way to ask. See
/// [`crate::settings`].
fn write_server_settings(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "How the server works: logins, limits, timeouts, the programs it runs. \
         Double-click to open, change what you need, Review to see exactly what \
         will change, then Save. Only God can see this. @config does the same \
         from a terminal.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "settings");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", crate::net::view::GOD_ONLY);
    stamp_script(world, id, "");
}

/// Bans: the addresses turned away for probing, with a way to let one back
/// in. God's alone, like Server Settings, and for the same reason: who may
/// reach the server is nobody else's lever. See [`crate::net::guard`].
fn write_bans(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Addresses banned for probing the server, how long each has left, and \
         what request earned it. Tick the ones banned in error and press \
         Pardon. Only God can see this. From a terminal, @bans does the same.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "bans");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", crate::net::view::GOD_ONLY);
    stamp_script(world, id, "");
}

/// The Profiles folder: every profile there is, as icons you can drag.
///
/// Beside the Profiles editor rather than instead of it, and named apart from
/// it, because they answer different questions. The editor is where a profile
/// is *changed* — a table of every command with a checkmark against each. This
/// is where one is *handed out*: drag it onto somebody's window to give it to
/// them, and drag it off theirs to take it back.
///
/// Both draw from the same list, so nothing has to be kept in step. Seen by
/// whoever may run `@profile`; whether a drag is allowed is God's question and
/// is asked where the drag is answered.
fn write_profile_folder(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "Every profile there is. Drag one onto somebody's window to give it to          them, and off their window to take it away. Double-click a profile to          open the editor on it. Giving and taking away is God's alone.",
    );
    let _ = world.set_attr_internal(id, "VIEW", "profilefolder");
    let _ = world.set_attr_internal(id, "VISIBLE_TO", "@profile");
    stamp_script(world, id, "");
}

/// A calculator, written in GOMTalk like anything anybody else would build.
///
/// Four rows of keys drawn as coloured items on a dark ground, and the sum so
/// far written across the top of the window. It keeps its whole state in four
/// attributes and does its arithmetic with the language's own operators, so
/// there is nothing in it a person could not have typed into the script editor
/// themselves — which is the point of it being here.
///
/// The keys are panel *items* rather than buttons because a button in this
/// window has two appearances, ordinary and dangerous, while an item can be any
/// of the eleven colours and either shape. A keypad wants colour more than it
/// wants anything else.
fn write_calculator(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "A calculator. Double-click it for a keypad, or type CALC 12 * 8 from \
         a terminal. It remembers what is on its display between uses, the way \
         one left on a desk does.",
    );
    // What is on the display, as text rather than as a number: a number cannot
    // hold "0." while somebody is halfway through typing "0.5", and cannot
    // tell a fresh "0" from one they typed.
    let _ = world.set_attr_internal(id, "SHOWN", "0");
    // The number waiting on the other side of a pending operator.
    let _ = world.set_attr_internal(id, "LEFT", "");
    let _ = world.set_attr_internal(id, "OP", "");
    // Whether the next digit starts a new number rather than being added to
    // the end of the one showing. True after an operator or an equals.
    let _ = world.set_attr_internal(id, "FRESH", "1");
    // An operator pressed while another was still pending, held while the
    // first sum is worked out. `send` queues rather than runs, so the new
    // operator cannot simply be stored — the sum that has not happened yet
    // would overwrite it.
    let _ = world.set_attr_internal(id, "NEXTOP", "");
    stamp_script(world, id, CALCULATOR);
}

/// The calculator, as a script somebody could have typed.
pub const CALCULATOR: &str = r#"
-- A calculator.
--
-- The display is the window's title, because a panel has nowhere else to put a
-- line of its own and a calculator is mostly display.
--
-- Four things are remembered: SHOWN is what is on the display, LEFT is the
-- number waiting on the other side of a pending operator, OP is that operator,
-- and FRESH says whether the next digit starts a new number or joins the one
-- already showing.

on double_click
  send "draw" to me
end double_click

on draw
  put the SHOWN of me into shown
  put the OP of me into op
  put shown into reading
  -- What is pending, shown beside the number, so somebody coming back to a
  -- half-finished sum can see what it was waiting for.
  if op is not "" then
    -- Nothing typed since the operator was pressed: the left-hand side and the
    -- operator, and a space where the next number goes. Showing SHOWN here
    -- read as "12 + 12", because SHOWN is still the number that became the
    -- left-hand side and has not been replaced yet.
    put the LEFT of me && op into reading
    if the FRESH of me is "0" then
      put the LEFT of me && op && shown into reading
    end if
  end if

  new panel "Calculator"
  -- The read-out. It used to be the window's title, for want of anywhere else
  -- to put a line -- which is a number in the one part of a window nobody
  -- reads for one, and the one part that is not there at all when the window
  -- is behind another.
  display reading
  arrange "thumbnails"
  columns 4
  choose "none"
  shape "square"
  -- A dark ground, so the keys are the only lit thing in the window.
  ground "black"

  -- The keypad, row by row. `add <key> <label>`: the key is what comes back
  -- when it is pressed, and the label is what is written on it.
  put "7 8 9 over 4 5 6 times 1 2 3 minus 0 dot equals plus" into keys
  -- What is written on each one. A square wears its label on its face, which
  -- is what tells a 7 from a 9; only a round counter wears it as a name.
  put "7 8 9 / 4 5 6 * 1 2 3 - 0 . = +" into faces
  repeat with i = 1 to 16
    put word(i, keys) into k
    add k word(i, faces)
    -- Digits in one colour, the four operators in another, equals apart from
    -- both: three jobs, three colours, and a keypad anybody has seen before.
    if k is "over" or k is "times" or k is "minus" or k is "plus" then
      colour "orange"
    else
      colour "blue"
    end if
    if k is "equals" then
      colour "green"
    end if
  end repeat

  -- Clearing is the one key that throws work away, so it is the one that is
  -- drawn as something to be careful with.
  danger "clear" "Clear"
  show panel to the actor
end draw

on panel_open key
  put the SHOWN of me into shown
  put the FRESH of me into fresh

  -- A digit. Single characters, so a plain `contains` on the ten of them is
  -- exactly the right question.
  if length(key) is 1 and "0123456789" contains key then
    if fresh is "1" then
      set the SHOWN of me to key
      set the FRESH of me to "0"
    else
      if shown is "0" then
        set the SHOWN of me to key
      else
        set the SHOWN of me to shown & key
      end if
    end if
    send "draw" to me
    exit panel_open
  end if

  if key is "dot" then
    if fresh is "1" then
      set the SHOWN of me to "0."
      set the FRESH of me to "0"
    else
      -- A second point in one number is not a number.
      if shown contains "." then
        send "draw" to me
        exit panel_open
      end if
      set the SHOWN of me to shown & "."
    end if
    send "draw" to me
    exit panel_open
  end if

  if key is "clear" then
    set the SHOWN of me to "0"
    set the LEFT of me to ""
    set the OP of me to ""
    set the FRESH of me to "1"
    send "draw" to me
    exit panel_open
  end if

  if key is "equals" then
    send "work" to me
    exit panel_open
  end if

  -- One of the four operators. Pressing one while another is already pending
  -- works the sum out first, so 2 + 3 + 4 adds up the way anybody expects
  -- rather than forgetting the first half.
  put "" into op
  if key is "plus" then
    put "+" into op
  end if
  if key is "minus" then
    put "-" into op
  end if
  if key is "times" then
    put "*" into op
  end if
  if key is "over" then
    put "/" into op
  end if
  if op is "" then
    exit panel_open
  end if

  if the OP of me is not "" and fresh is "0" then
    send "work" to me
    -- `send` queues rather than runs, so the operator cannot be stored here:
    -- it would be overwritten by the sum that has not happened yet. It is
    -- left for `work` to pick up.
    set the NEXTOP of me to op
    exit panel_open
  end if
  set the LEFT of me to the SHOWN of me
  set the OP of me to op
  set the FRESH of me to "1"
  send "draw" to me
end panel_open

on work
  put the OP of me into op
  put number(the LEFT of me) into a
  put number(the SHOWN of me) into b
  put b into answer

  if op is "/" and b is 0 then
    -- Asked before it is done, because dividing by nothing stops a script
    -- dead. A calculator that fell over would be a calculator somebody had to
    -- be told about.
    set the SHOWN of me to "0"
    set the LEFT of me to ""
    set the OP of me to ""
    set the NEXTOP of me to ""
    set the FRESH of me to "1"
    tell the actor "Nothing divides by zero."
    send "draw" to me
    exit work
  end if

  if op is "+" then
    put a + b into answer
  end if
  if op is "-" then
    put a - b into answer
  end if
  if op is "*" then
    put a * b into answer
  end if
  if op is "/" then
    put a / b into answer
  end if

  -- Rounded, or a third shows as sixteen digits and the window is wider than
  -- the screen. Ten places is more than a keypad this size can be asked for.
  set the SHOWN of me to round(answer, 10) & ""
  set the LEFT of me to ""
  set the OP of me to the NEXTOP of me
  set the NEXTOP of me to ""
  -- A pending operator needs the answer kept as the left-hand side, which is
  -- what makes 2 + 3 + 4 carry on rather than start again.
  if the OP of me is not "" then
    set the LEFT of me to the SHOWN of me
  end if
  set the FRESH of me to "1"
  send "draw" to me
end work

-- The same sum from a terminal, where there is no window to press.
on command_calc rest
  put words(rest) into n
  if n is 0 then
    tell the actor "Calculator: it says" && the SHOWN of me & ". Try CALC 12 * 8."
    exit command_calc
  end if
  if n is not 3 then
    tell the actor "Say it as three words: CALC 12 * 8"
    exit command_calc
  end if
  put number(word(1, rest)) into a
  put word(2, rest) into op
  put number(word(3, rest)) into b
  if op is "/" and b is 0 then
    tell the actor "Nothing divides by zero."
    exit command_calc
  end if
  put "" into answer
  if op is "+" then
    put a + b into answer
  end if
  if op is "-" then
    put a - b into answer
  end if
  if op is "*" then
    put a * b into answer
  end if
  if op is "/" then
    put a / b into answer
  end if
  if answer is "" then
    tell the actor "I know + - * and /, and not" && op & "."
    exit command_calc
  end if
  put round(answer, 10) & "" into answer
  set the SHOWN of me to answer
  set the LEFT of me to ""
  set the OP of me to ""
  set the FRESH of me to "1"
  tell the actor word(1, rest) && op && word(3, rest) && "=" && answer
end command_calc
"#;

/// Connect Four, written in GOMTalk like anything anybody else would build.
///
/// The point of it is that it is not special. It stores its board in its own
/// attributes, draws itself with the same `panel` verbs the Approval Gallery
/// uses, and talks to the room with `emit` — so it plays in a browser and at a
/// telnet prompt at the same time, and somebody who wants a different game can
/// read this one and write theirs.
///
/// The board is sixty-four cells in one attribute, `.` for empty, read with
/// `word(i, board)` where `i` is `(row - 1) * 8 + column` and row 1 is the top.
/// One attribute rather than eight rows because GOMTalk has no way to name an
/// attribute from a variable — `the R4 of me` is fixed when the script is
/// read, so a loop over rows could not reach them.
/// Chess, for two, with every rule of the game. See `scripts/chess.gom`.
pub const CHESS: &str = include_str!("scripts/chess.gom");
/// What the first line of the chess script says, which is how a copy of it
/// installed by hand is known for what it is.
pub const CHESS_MARKER: &str = "-- gom:chess";

fn write_chess(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "A game of chess for two, with all the rules. Double-click it, pick \
         somebody who is here, and they get to accept or decline; whoever \
         challenges plays white. In the window one click picks up a piece and \
         shows where it may go, a second puts it down. Double-click while a \
         game is on to watch it. From a terminal: CHESS <name>, CHESS ACCEPT, \
         CHESS MOVE e2e4, and CHESS HELP for the rest.",
    );
    let _ = world.set_attr_internal(id, "STATE", "idle");
    // A clean slate, every attribute the game keeps: a tool brought up to date
    // — or a copy adopted after a game was played on it by hand — must not be
    // left showing a board from a game that is over. STATE alone was not
    // enough; the board and the names of who played lingered, and opening it
    // drew that dead position.
    for attr in [
        "OFFERW", "OFFERB", "HOWW", "HOWB", "PLAYW", "PLAYB", "MODEW", "MODEB", "WATCH", "BOARD",
        "CASTLE", "EP", "HALF", "MOVENO", "SEL", "LEGAL", "LAST", "HIST", "MSG", "RESULT", "CHECK",
        "PROMO", "DRAWBY", "CONFIRM",
    ] {
        let _ = world.set_attr_internal(id, attr, "");
    }
    let _ = world.set_attr_internal(id, "ASKED", "0");
    stamp_script(world, id, CHESS);
}

fn write_connect_four(world: &mut World, id: Dbref) {
    let _ = world.set_attr_internal(
        id,
        "DESC",
        "A game of Connect Four for two. Double-click it, pick somebody who is \
         here, and they get to accept or decline. Double-click it again to see \
         a challenge you have closed, or to withdraw one nobody has answered. \
         The board shows in a window for both players and in the room for \
         everyone watching. From a terminal: CHALLENGE <name>, ACCEPT, \
         DECLINE, and PLAY <column>.",
    );
    let _ = world.set_attr_internal(id, "STATE", "idle");
    // A challenge waiting for an answer, kept apart from the game being
    // played: a game in progress must survive an offer that is declined, and
    // must not be thrown away until one is accepted.
    let _ = world.set_attr_internal(id, "OFFERO", "");
    let _ = world.set_attr_internal(id, "OFFERX", "");
    // The column somebody asked for, handed from whichever way they asked —
    // a square pressed in the window, or `play 4` typed at a prompt — to the
    // one handler that knows the rules of a move.
    let _ = world.set_attr_internal(id, "ASKED", "0");
    stamp_script(world, id, CONNECT_FOUR);
}

/// The game, as a script somebody could have typed.
pub const CONNECT_FOUR: &str = r#"

on double_click
  -- A question you have been asked comes before anything else here: closing
  -- the window is not an answer, and this is the way back to one.
  if the OFFERX of me is the actor then
    send "ask" to me
    exit double_click
  end if
  if the STATE of me is "playing" then
    send "draw" to me
    exit double_click
  end if
  send "challenge" to me
end double_click

on challenge
  -- An offer only stands while somebody can still answer it. This is written
  -- out again in command_challenge below rather than shared, because `send`
  -- queues an event instead of running it: a handler cannot ask another one a
  -- question and read the answer.
  put the OFFERO of me into asker
  put the OFFERX of me into asked
  if asked is not "" then
    -- Both still at a keyboard, asked as two questions rather than one: a
    -- bare `no` is an empty variable in GOMTalk and not the opposite of yes,
    -- so this is written the way the language actually answers.
    put 0 into here
    if the connected of asker then
      if the connected of asked then
        put 1 into here
      end if
    end if
    if here is 0 then
      set the OFFERO of me to ""
      set the OFFERX of me to ""
      put "" into asked
    end if
  end if
  if asked is not "" then
    if the actor is asked then
      send "ask" to me
      exit challenge
    end if
    if the actor is asker then
      -- Asking again withdraws what nobody answered. Without this the only
      -- way past a challenge somebody closed and forgot is a restart.
      tell the actor "Your challenge to" && name(asked) && "is withdrawn."
      tell asked name(the actor) && "has withdrawn the challenge."
      set the OFFERO of me to ""
      set the OFFERX of me to ""
    end if
  end if
  if the OFFERX of me is not "" then
    tell the actor name(asker) && "has challenged" && name(asked) & ", and that is still waiting to be answered."
    exit challenge
  end if
  put around(the actor) into everyone
  put 0 into found
  new panel "Connect Four"
  choose "one"
  repeat with i = 1 to words(everyone)
    put word(i, everyone) into who
    if the kind of who is "player" and the connected of who and who is not the actor then
      add who
      put found + 1 into found
    end if
  end repeat
  if found is 0 then
    tell the actor "There is nobody else here to play against."
    if the BOARD of me is not "" then
      send "draw" to me
    end if
    exit challenge
  end if
  button "challenge" "Challenge"
  show panel to the actor
end challenge

on panel_action pressed picked
  if pressed is "challenge" then
    if words(picked) is 0 then
      tell the actor "Pick somebody to play against."
      exit panel_action
    end if
    set the OFFERO of me to the actor
    set the OFFERX of me to word(1, picked)
    -- Asked with a button, so the game comes back in a window. How somebody
    -- answers is the whole of how they are asking to be shown it, and it is
    -- only knowable at the moment they answer.
    set the HOWO of me to "window"
    send "ask" to me
    tell the actor "Challenge sent. Waiting for an answer."
    emit name(the actor) && "challenges" && name(word(1, picked)) && "to Connect Four."
    if the STATE of me is "playing" then
      send "draw" to me
    end if
    exit panel_action
  end if
  if pressed is "decline" then
    -- Through the same handler the typed word uses, so that a window left
    -- open on a challenge that has since gone says so rather than declining
    -- something nobody is offering.
    send "refuse" to me
    if the STATE of me is "playing" then
      send "draw" to me
    end if
    exit panel_action
  end if
  if pressed is "accept" then
    set the HOWX of me to "window"
    send "begin" to me
    exit panel_action
  end if
  if pressed is "again" or pressed is "restart" then
    send "challenge" to me
    exit panel_action
  end if

  exit panel_action
end panel_action

-- The question, asked. One handler for the first time and every time after,
-- so a challenge somebody closed comes back exactly as it went out.
on ask
  put the OFFERO of me into asker
  put the OFFERX of me into asked
  if asked is "" then
    exit ask
  end if
  new panel "Connect Four"
  add "who" (name(asker) && "has challenged you to Connect Four.")
  button "accept" "Accept"
  button "decline" "Decline"
  show panel to asked
  -- And in words as well as in a window, because a window can be closed and
  -- these two words are how it is answered without one.
  tell asked name(asker) && "challenges you to Connect Four. Type ACCEPT to play, or DECLINE to refuse."
end ask

-- Refusing, from either end: the one who was asked declines, and the one who
-- asked withdraws. Both leave nothing waiting.
on refuse
  put the OFFERO of me into asker
  put the OFFERX of me into asked
  if asked is "" then
    tell the actor "There is no challenge waiting."
    exit refuse
  end if
  if the actor is asked then
    emit name(the actor) && "declines the game."
    set the OFFERO of me to ""
    set the OFFERX of me to ""
    exit refuse
  end if
  if the actor is asker then
    tell asked name(the actor) && "has withdrawn the challenge."
    tell the actor "Challenge withdrawn."
    set the OFFERO of me to ""
    set the OFFERX of me to ""
    exit refuse
  end if
  tell the actor "That challenge is not yours to answer."
end refuse

on panel_open place
  set the ASKED of me to number(place)
  send "drop" to me
end panel_open

on drop
  put the ASKED of me into col
  if col < 1 or col > 8 then
    exit drop
  end if
  if the STATE of me is not "playing" then
    tell the actor "No game is going on."
    exit drop
  end if
  put the TURN of me into turn
  put the PLAYO of me into po
  put the PLAYX of me into px
  if turn is "O" and the actor is not po then
    tell the actor "It is not your turn."
    exit drop
  end if
  if turn is "X" and the actor is not px then
    tell the actor "It is not your turn."
    exit drop
  end if

  put the BOARD of me into b
  put 0 into landed
  repeat with k = 1 to 8
    put 9 - k into r
    if landed is 0 and word((r - 1) * 8 + col, b) is "." then
      put r into landed
    end if
  end repeat
  if landed is 0 then
    tell the actor "That column is full."
    exit drop
  end if

  put (landed - 1) * 8 + col into spot
  put "" into nb
  repeat with i = 1 to 64
    if i is spot then
      put nb && turn into nb
    else
      put nb && word(i, b) into nb
    end if
  end repeat
  set the BOARD of me to nb
  set the MOVES of me to the MOVES of me + 1

  set the WIN of me to ""
  put "0 1 1 0 1 1 1 -1" into dirs
  repeat with d = 1 to 4
    put number(word(d * 2 - 1, dirs)) into dr
    put number(word(d * 2, dirs)) into dc
    put "" into line
    put 0 into run
    repeat with s = 1 to 7
      put landed + dr * (s - 4) into rr
      put col + dc * (s - 4) into cc
      put 0 into ok
      if rr >= 1 and rr <= 8 and cc >= 1 and cc <= 8 then
        if word((rr - 1) * 8 + cc, nb) is turn then
          put 1 into ok
        end if
      end if
      if ok is 1 then
        put line && ((rr - 1) * 8 + cc) into line
        put run + 1 into run
      else
        put "" into line
        put 0 into run
      end if
      if run >= 4 and the WIN of me is "" then
        set the WIN of me to line
      end if
    end repeat
  end repeat

  if the WIN of me is not "" then
    set the STATE of me to "over"
    set the MSG of me to "*** " & name(the actor) & " won the game! ***"
    emit "*** " & name(the actor) & " won the game! ***"
  else
    if the MOVES of me >= 64 then
      set the STATE of me to "over"
      set the MSG of me to "The board is full. A draw."
      emit "Connect Four: the board is full. A draw."
    else
      if turn is "O" then
        set the TURN of me to "X"
        set the MSG of me to name(px) && "(X) to play."
      else
        set the TURN of me to "O"
        set the MSG of me to name(po) && "(O) to play."
      end if
    end if
  end if
  send "draw" to me
end drop

on begin
  -- A window outlives the question in it: a challenge can be withdrawn or
  -- declined while somebody is still looking at the Accept button. Checked
  -- here rather than only where ACCEPT is typed, so that both ways of
  -- answering are held to it.
  if the OFFERX of me is "" then
    tell the actor "That challenge is no longer waiting."
    exit begin
  end if
  if the actor is not the OFFERX of me then
    tell the actor "That challenge is not yours to accept."
    exit begin
  end if
  set the PLAYO of me to the OFFERO of me
  set the PLAYX of me to the OFFERX of me
  -- And how each of them answered, kept for as long as the game lasts:
  -- somebody who accepted in words is playing in words from here on.
  set the MODEO of me to the HOWO of me
  set the MODEX of me to the HOWX of me
  set the OFFERO of me to ""
  set the OFFERX of me to ""
  put "" into b
  repeat with i = 1 to 64
    put b && "." into b
  end repeat
  set the BOARD of me to b
  set the WIN of me to ""
  set the MOVES of me to 0
  set the TURN of me to "O"
  set the STATE of me to "playing"
  set the MSG of me to name(the PLAYO of me) && "(O) to play."
  emit "Connect Four:" && name(the PLAYO of me) && "(O) against" && name(the PLAYX of me) && "(X)."
  send "draw" to me
end begin

on draw
  put the BOARD of me into b
  put the WIN of me into win
  put the PLAYO of me into po
  put the PLAYX of me into px
  put the TURN of me into turn
  put po into mover
  if turn is "X" then
    put px into mover
  end if
  -- Who is told the board rather than shown it.
  --
  -- A player gets one or the other and never both, and which one was settled
  -- by the way they answered the challenge: typing ACCEPT is an answer from a
  -- prompt and pressing the button is an answer from the desktop, and each is
  -- a person saying how they want to be shown the game. Everybody else nearby
  -- is a watcher, and a watcher is told: standing in the room while two people
  -- play is the only way to follow a game you are not in.
  --
  -- Told rather than emitted, which fixes a second thing along the way:
  -- `emit` speaks into the room the *object* is in, so a game put away in a
  -- folder was announcing the board to the folder.
  put "" into seats
  if the MODEO of me is not "window" then
    put seats && po into seats
  end if
  if the MODEX of me is not "window" then
    put seats && px into seats
  end if
  put around(po) into nearby
  repeat with i = 1 to words(nearby)
    put word(i, nearby) into onlooker
    if the kind of onlooker is "player" and the connected of onlooker and onlooker is not po and onlooker is not px then
      -- A board is eleven lines and an object is stopped after five hundred,
      -- so the room is told a dozen deep. That is more people than ever stand
      -- round one game, and it is a bound rather than a rule.
      if words(seats) < 12 then
        put seats && onlooker into seats
      end if
    end if
  end repeat
  repeat with s = 1 to words(seats)
    put word(s, seats) into reader
    tell reader "    ---------------    -----------------------------------"
    repeat with r = 1 to 8
      put "|" into line
      repeat with c = 1 to 8
        put (r - 1) * 8 + c into spot
        put word(spot, b) into ch
        if ch is "." then
          put " " into ch
        end if
        -- The four that won it, marked in the words as they are ringed in the
        -- window. `%xi` is inverse video and `%xn` is back to normal; the
        -- server turns both into the escapes a terminal wants on the way out.
        -- They take up no room on the screen, so the board goes on lining up
        -- under its numbers, which a bracket or a star would not.
        put 0 into won
        repeat with k = 1 to words(win)
          if number(word(k, win)) is spot then
            put 1 into won
          end if
        end repeat
        if won is 1 then
          put "%xi" & ch & "%xn" into ch
        end if
        put line & ch & "|" into line
      end repeat
      put "" into side
      if r is 1 then
        put "           Connect Four" into side
      end if
      if r is 3 then
        put "  O:" && name(po) into side
      end if
      if r is 4 then
        put "  X:" && name(px) into side
      end if
      if r is 6 then
        put "  " & the MSG of me into side
      end if
      repeat until length(side) >= 35
        put side & " " into side
      end repeat
      tell reader "   " & line & "  |" & side & "|"
    end repeat
    tell reader "    ---------------    -----------------------------------"
    tell reader "    1 2 3 4 5 6 7 8"
  end repeat
  -- The two playing, and then whoever set this off if they are neither: a
  -- watcher who double-clicked the board, or somebody who went looking for an
  -- opponent, found nobody, and should still get the last game back with its
  -- buttons rather than one line of text and no way on.
  repeat with v = 1 to 3
    put po into who
    if v is 2 then
      put px into who
    end if
    if v is 3 then
      put the actor into who
    end if
    -- One window each, however the three names line up. Nobody gets two,
    -- and a player who answered in words gets none: they were told the board
    -- above, and a window arriving anyway is the thing being fixed here.
    put 0 into showit
    if v is 1 then
      if the MODEO of me is "window" then
        put 1 into showit
      end if
    end if
    if v is 2 then
      if the MODEX of me is "window" then
        put 1 into showit
      end if
      if who is po then
        put 0 into showit
      end if
    end if
    if v is 3 then
      if who is not po then
        if who is not px then
          put 1 into showit
        end if
      end if
    end if
    if showit is 1 then
      -- The title says what this is and nothing more. Who is playing and
      -- whose turn it is go under the board, where there is room for them:
      -- in the title they were cut short to fit the bar.
      new panel "Connect Four"
      arrange "thumbnails"
      columns 8
      -- The columns' numbers along the bottom, so "play 4" can be found on
      -- the board. Nothing down the side: a piece falls to where it falls,
      -- and the rows are never named.
      across "1 2 3 4 5 6 7 8"
      choose "none"
      -- A board rather than a grid of boxes: round pieces on a yellow ground,
      -- with the empty squares showing through as holes. `ground` colours the
      -- part of the window above the rule the buttons sit under, which is the
      -- board and nothing else.
      shape "round"
      ground "yellow"
      repeat with r = 1 to 8
        repeat with c = 1 to 8
          put word((r - 1) * 8 + c, b) into ch
          if ch is "." then
            put "" into ch
          end if
          add c ch
          -- The colours of the game itself. The label stays what it was —
          -- a coloured piece wears it as its name rather than across its
          -- face, so a player who cannot tell red from yellow is still told
          -- which is which.
          if ch is "O" then
            colour "red"
          end if
          if ch is "X" then
            colour "blue"
          end if
        end repeat
      end repeat
      repeat with i = 1 to words(win)
        highlight number(word(i, win))
      end repeat
      -- In the window's colours rather than the letters the words use.
      status "Red:" && name(po) && " ·  Blue:" && name(px)
      if the STATE of me is "playing" then
        if who is mover then
          status "Your turn."
        else
          if turn is "O" then
            status name(mover) && "(red) to play."
          else
            status name(mover) && "(blue) to play."
          end if
        end if
      else
        status the MSG of me
      end if
      -- There is always a way to start another one. A finished board with no
      -- button on it is a window somebody has to close and come back to.
      if the STATE of me is "playing" then
        button "restart" "Restart"
      else
        button "again" "New game"
      end if
      show panel to who
    end if
  end repeat
end draw

on command_challenge who
  if who is "" then
    tell the actor "Challenge whom? Try: challenge Ada"
    exit command_challenge
  end if
  -- The same rule the double-click path uses, written out again for the same
  -- reason: `send` queues, so there is no handler to ask.
  put the OFFERO of me into asker
  put the OFFERX of me into asked
  if asked is not "" then
    -- Both still at a keyboard, asked as two questions rather than one: a
    -- bare `no` is an empty variable in GOMTalk and not the opposite of yes,
    -- so this is written the way the language actually answers.
    put 0 into here
    if the connected of asker then
      if the connected of asked then
        put 1 into here
      end if
    end if
    if here is 0 then
      set the OFFERO of me to ""
      set the OFFERX of me to ""
      put "" into asked
    end if
  end if
  if asked is not "" then
    if the actor is asked then
      tell the actor name(asker) && "has challenged you. Type ACCEPT to play, or DECLINE to refuse."
      send "ask" to me
      exit command_challenge
    end if
    if the actor is asker then
      tell the actor "Your challenge to" && name(asked) && "is withdrawn."
      tell asked name(the actor) && "has withdrawn the challenge."
      set the OFFERO of me to ""
      set the OFFERX of me to ""
    end if
  end if
  if the OFFERX of me is not "" then
    tell the actor name(asker) && "has challenged" && name(asked) & ", and that is still waiting to be answered."
    exit command_challenge
  end if
  put around(the actor) into everyone
  put "" into found
  repeat with i = 1 to words(everyone)
    put word(i, everyone) into someone
    if the kind of someone is "player" and name(someone) is who then
      put someone into found
    end if
  end repeat
  if found is "" then
    tell the actor "There is nobody here called" && who & "."
    exit command_challenge
  end if
  if found is the actor then
    tell the actor "You cannot play against yourself."
    exit command_challenge
  end if
  put 0 into awake
  if the connected of found then
    put 1 into awake
  end if
  if awake is 0 then
    tell the actor name(found) && "is asleep."
    exit command_challenge
  end if
  set the OFFERO of me to the actor
  set the OFFERX of me to found
  -- Typed, so the game comes back in words. See panel_action above.
  set the HOWO of me to "text"
  send "ask" to me
  tell the actor "Challenge sent. Waiting for an answer."
  emit name(the actor) && "challenges" && name(found) && "to Connect Four."
end command_challenge

on command_accept ignored
  if the OFFERX of me is "" then
    tell the actor "Nobody has challenged you."
    exit command_accept
  end if
  if the actor is not the OFFERX of me then
    tell the actor "That challenge is not yours to accept."
    exit command_accept
  end if
  set the HOWX of me to "text"
  send "begin" to me
end command_accept

on command_decline ignored
  send "refuse" to me
end command_decline

on command_withdraw ignored
  send "refuse" to me
end command_withdraw

on command_play where
  if where is "" then
    tell the actor "Play which column? Try: play 4"
    exit command_play
  end if
  set the ASKED of me to number(where)
  send "drop" to me
end command_play
"#;

fn write_gallery(world: &mut World, gallery: Dbref) {
    let _ = world.set_attr_internal(
        gallery,
        "DESC",
        "Pictures people have uploaded, waiting to be looked at.",
    );
    stamp_script(world, gallery, "\
on double_click
  put pending() into waiting
  if words(waiting) is 0 then
    tell the actor \"Nothing is waiting to be approved.\"
    exit double_click
  end if
  new panel \"Approval Gallery\"
  arrange \"thumbnails\"
  choose \"many\"
  repeat with i = 1 to words(waiting)
    add word(i, waiting)
  end repeat
  button \"approve\" \"Approve\"
  danger \"reject\" \"Delete\"
  show panel to the actor
end double_click

on panel_action pressed picked
  put 0 into done
  repeat with i = 1 to words(picked)
    if pressed is \"approve\" then
      approve word(i, picked)
    else
      reject word(i, picked)
    end if
    put done + 1 into done
  end repeat
  if done is 0 then
    tell the actor \"Nothing was picked.\"
  else
    if pressed is \"approve\" then
      tell the actor done && \"picture(s) approved. Everyone can see them now.\"
    else
      tell the actor done && \"picture(s) removed.\"
    end if
  end if
end panel_action

on panel_open what
  new panel \"A closer look\"
  arrange \"thumbnails\"
  add what
  show panel to the actor
end panel_open
",
    );
}

#[cfg(test)]
mod tests {

    #[test]
    fn every_seeded_tool_wears_an_icon_the_server_ships() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let web = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
        for (tool, _) in TOOL_ICONS {
            let id = existing(&w, tool).unwrap_or_else(|| panic!("no {tool}"));
            let icon = w.attr_value(id, "ICON").unwrap_or_default();
            assert!(icon.starts_with(SHIPPED_ICONS), "{tool} has no icon: {icon:?}");
            let file = web.join(icon.trim_start_matches('/'));
            assert!(file.is_file(), "{tool}'s icon {icon} is not in web/");
        }
        // And every tool there is, apart from Trash, which is a character.
        let bare: Vec<String> = w
            .iter()
            .filter(|o| o.attr_value(TOOL_ATTR).is_some_and(|t| !t.is_empty() && t != "trash"))
            .filter(|o| o.attr_value("ICON").unwrap_or_default().is_empty())
            .map(|o| o.name.clone())
            .collect();
        assert!(bare.is_empty(), "seeded with no icon: {bare:?}");
    }

    #[test]
    fn an_icon_or_picture_somebody_chose_is_left_alone() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let doom = existing(&w, "doom").unwrap();
        let calc = existing(&w, "calculator").unwrap();
        w.set_attr_internal(doom, "ICON", "https://example.org/mine.png").unwrap();
        w.set_attr_internal(calc, "PICTURE", "/picture/10").unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(doom, "ICON"), Some("https://example.org/mine.png"));
        // Ours is taken off, so the uploaded picture is what shows.
        assert_eq!(w.attr_value(calc, "ICON").unwrap_or_default(), "");
        // And put back if the picture goes.
        w.set_attr_internal(calc, "PICTURE", "").unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(calc, "ICON"), Some("/assets/icons/calculator.svg"));
    }

    /// Every script this server ships must compile, and the message must name
    /// the line when one does not.
    ///
    /// A seeded script that does not parse is the worst kind of broken: it is
    /// written into every new world, it fails only when somebody touches the
    /// object, and it fails as a log line nobody is reading. The Logout
    /// shortcut shipped in exactly that state once, saying `logout the actor`
    /// after the verb had become `quit`.
    #[test]
    fn every_script_this_server_ships_compiles() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        seed_admin_tools(&mut w);

        let mut checked = 0;
        for object in w.iter() {
            let source = object.attr_value("SCRIPT").unwrap_or_default();
            if source.trim().is_empty() {
                continue;
            }
            checked += 1;
            if let Some(fault) = crate::lang::compiler::check(source) {
                let line = source
                    .lines()
                    .nth(fault.line.saturating_sub(1) as usize)
                    .unwrap_or("")
                    .trim();
                panic!(
                    "{}'s script does not compile at line {}: {}\n  {line}",
                    object.name, fault.line, fault.message
                );
            }
        }
        assert!(checked >= 4, "only {checked} scripts were checked");

        // And Othello, which is not seeded — it was written onto the owner's
        // own server — but is kept here and must compile all the same.
        let othello = include_str!("scripts/othello.gom");
        if let Some(fault) = crate::lang::compiler::check(othello) {
            panic!("othello.gom does not compile at line {}: {}", fault.line, fault.message);
        }
    }

    #[test]
    fn the_calculator_reads_out_in_a_read_out_rather_than_in_its_title() {
        // Reported: "The output seems to be displayed on the title bar, which
        // isn't a very standard way of doing it." It was, for want of anywhere
        // else to put a line — and a title is the one part of a window nobody
        // reads for a number and the one part that is not there when the
        // window is behind another.
        assert!(
            CALCULATOR.contains("display reading"),
            "the calculator has no read-out"
        );
        assert!(
            CALCULATOR.contains("new panel \"Calculator\""),
            "the window is titled with something other than what it is"
        );
        assert!(
            !CALCULATOR.contains("new panel \"Calculator: \""),
            "the sum is still being written into the title bar"
        );
    }

    #[test]
    fn every_key_on_the_calculator_wears_its_own_face() {
        // Reported: "just shows blue, green, and yellow squares. There are no
        // numbers on each square." The page was hiding the label of anything
        // coloured, which is right for a counter and wrong for a key — but a
        // keypad whose two lists had drifted apart would look the same from
        // the outside, so both halves are checked.
        let keys: Vec<&str> = line_after(CALCULATOR, "into keys");
        let faces: Vec<&str> = line_after(CALCULATOR, "into faces");
        assert_eq!(keys.len(), 16, "sixteen keys: {keys:?}");
        assert_eq!(
            keys.len(),
            faces.len(),
            "a key with no face, or a face on no key: {keys:?} against {faces:?}"
        );
        for face in &faces {
            assert!(!face.is_empty(), "a blank key: {faces:?}");
        }
        // The loop that draws them counts to that number and no other.
        assert!(
            CALCULATOR.contains("repeat with i = 1 to 16"),
            "the keypad is drawn some number of times that is not sixteen"
        );
    }

    /// The words inside the quoted string on the line that ends with `tail`.
    fn line_after<'a>(script: &'a str, tail: &str) -> Vec<&'a str> {
        let line = script
            .lines()
            .find(|l| l.trim_end().ends_with(tail))
            .unwrap_or_else(|| panic!("no line ending in {tail:?}"));
        let start = line.find('"').expect("a quoted list") + 1;
        let rest = &line[start..];
        let end = rest.find('"').expect("a closing quote");
        rest[..end].split_whitespace().collect()
    }

    #[test]
    fn the_calculator_never_divides_by_nothing() {
        // Dividing by zero stops a script dead — not an error a handler can
        // catch, the end of it. Both ways in ask first, and a calculator that
        // fell over on a key anybody might press would be one nobody trusted.
        let guards = CALCULATOR.matches("is \"/\" and b is 0").count();
        assert_eq!(
            guards, 2,
            "the keypad and the typed command must each ask before dividing"
        );
    }

    #[test]
    fn the_calculator_is_coloured_and_says_which_keys_are_which() {
        for said in ["ground \"black\"", "colour \"blue\"", "colour \"orange\"", "colour \"green\""] {
            assert!(CALCULATOR.contains(said), "the keypad is missing {said}");
        }
        // Clear is the one key drawn as something to be careful with, and the
        // only one that is a button rather than an item.
        assert!(CALCULATOR.contains("danger \"clear\""));
    }

    #[test]
    fn the_game_is_in_room_two_and_belongs_to_nobody_in_particular() {
        // Where people arrive, rather than on everybody's desktop: a game is
        // somewhere you go.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed_admin_tools(&mut w);

        let game = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "connect-four")
            .expect("no Connect Four was seeded");
        assert_eq!(game.location, Dbref::LIMBO);
        assert_eq!(game.owner, Dbref::GOD);
        assert_eq!(game.attr_value("STATE").unwrap_or_default(), "idle");
    }

    #[test]
    fn chess_is_seeded_beside_connect_four_and_a_copy_installed_by_hand_is_adopted() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let chess = existing(&w, "chess").expect("no Chess");
        let four = existing(&w, "connect-four").expect("no Connect Four");
        assert_eq!(w.get(chess).unwrap().location, w.get(four).unwrap().location);
        assert!(w.attr_value(chess, "SCRIPT").unwrap_or_default().starts_with(CHESS_MARKER));

        // A world that never had one, but where somebody uploaded the script
        // to a thing of their own in a folder: that thing becomes the Chess,
        // where it is, and no second one appears.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let shipped = existing(&w, "chess").unwrap();
        w.destroy(shipped).unwrap();
        let apps = w.create(ObjType::Thing, "Apps", Dbref::GOD).unwrap();
        w.move_to(apps, Dbref::LIMBO).unwrap();
        let mine = w.create(ObjType::Thing, "Chess", Dbref::GOD).unwrap();
        w.move_to(mine, apps).unwrap();
        let older = format!("{CHESS_MARKER}\non double_click\n  tell the actor \"old\"\nend double_click\n");
        w.set_attr(mine, "SCRIPT", &older, Dbref::GOD).unwrap();
        // A game was played on the hand-installed copy before the server
        // learned to ship one: its board and result must not survive adoption.
        w.set_attr_internal(mine, "STATE", "over").unwrap();
        w.set_attr_internal(mine, "BOARD", "a stale board").unwrap();
        w.set_attr_internal(mine, "MSG", "Someone wins.").unwrap();
        w.set_attr_internal(mine, "PLAYW", "#1").unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(mine, "STATE"), Some("idle"), "a finished game survived adoption");
        assert_eq!(w.attr_value(mine, "BOARD"), Some(""), "the old board survived adoption");
        assert_eq!(w.attr_value(mine, "MSG"), Some(""));
        assert_eq!(w.attr_value(mine, "PLAYW"), Some(""));
        assert_eq!(existing(&w, "chess"), Some(mine), "the uploaded copy was not adopted");
        assert_eq!(w.iter().filter(|o| o.name == "Chess").count(), 1, "a twin was made");
        assert_eq!(w.get(mine).unwrap().location, apps, "it was moved");
        assert_eq!(w.attr_value(mine, "SCRIPT"), Some(CHESS), "it was not brought up to date");
        assert!(!w.attr_value(mine, TOOL_STAMP).unwrap_or_default().is_empty(), "it was not stamped");
        // And from then on, a copy somebody edits is theirs.
        w.set_attr(mine, "SCRIPT", &older, Dbref::GOD).unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(mine, "SCRIPT"), Some(older.as_str()));
    }

    #[test]
    fn seeding_twice_does_not_make_two_games() {
        // `seed_admin_tools` runs on every start, which is what lets an older
        // world catch up — and would make a second board every boot if the
        // marker were not looked for first.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed_admin_tools(&mut w);
        seed_admin_tools(&mut w);
        let games = w
            .iter()
            .filter(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "connect-four")
            .count();
        assert_eq!(games, 1);
    }
    use super::*;


    #[test]
    fn a_fresh_world_has_the_three_founding_objects_and_the_admin_tools() {
        // #0 #1 #2 are the world; the rest are the seeded shortcuts — Admin,
        // Logout, and the Approval Gallery inside Admin. Those are ordinary
        // objects written in GOMTalk, not part of the machinery: God can
        // rename, reprogram or destroy them like anything else.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let seeded = w
            .iter()
            .filter(|o| o.attr_value(TOOL_ATTR).is_some_and(|v| !v.is_empty()))
            .count();
        assert_eq!(
            seeded, 23,
            "Admin, Logout, the two editors, WHO, the Object Explorer, the \
             Approval Gallery, Media Approval, Profiles, All Profiles, Server Settings, Connect \
             Four, Chess, the Media Player, Doom, Messages, News, the Calendar, Notifications, the \
             Calculator, the Whiteboard and Trash"
        );
        assert_eq!(w.len(), 3 + seeded);
        assert_eq!(w.high_water(), 3 + seeded);
    }

    #[test]
    fn the_admin_tools_are_ordinary_objects_rather_than_features() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();

        let admin = w
            .iter()
            .find(|o| o.name == "Admin")
            .expect("an Admin shortcut");
        assert_eq!(admin.location, Dbref::MASTER, "it should be a shortcut");
        assert_eq!(
            admin.attr_value("VISIBLE_TO"),
            Some("@approve"),
            "it should be hidden from people who cannot use it"
        );

        let gallery = w
            .iter()
            .find(|o| o.name == "Approval Gallery")
            .expect("an Approval Gallery");
        assert_eq!(gallery.location, admin.id, "it lives inside the Admin object");

        // Everybody's way out, and it compiles: a seeded script that did not
        // would be an error in the log and a shortcut that did nothing.
        let logout = w
            .iter()
            .find(|o| o.name == "Logout")
            .expect("a Logout shortcut");
        assert_eq!(logout.location, Dbref::MASTER, "it should be a shortcut");
        assert_eq!(
            logout.attr_value("VISIBLE_TO").unwrap_or_default(),
            "",
            "a way out only some people can see is not one"
        );
        let source = logout.attr_value("SCRIPT").unwrap_or_default().to_string();
        crate::lang::compiler::build(&source)
            .unwrap_or_else(|e| panic!("the logout script does not compile: {e}"));
        assert!(source.contains("quit"), "{source}");

        // Admin is a folder — the plainest description of a thing whose whole
        // job is to hold other things. It used to be a script that listed its
        // own contents, which is a folder written out longhand.
        assert_eq!(admin.attr_value("VIEW"), Some("folder"));
        assert_eq!(
            admin.attr_value("SCRIPT").unwrap_or_default(),
            "",
            "the folder script should be gone, not merely unused"
        );

        // The Gallery keeps its script: thumbnails with multi-select and
        // Approve and Delete is exactly the bespoke thing panels are for, so
        // the mechanism is still demonstrated by an object that needs it.
        let source = w.attr_value(gallery.id, "SCRIPT").unwrap_or_default().to_string();
        assert!(!source.is_empty(), "the gallery has no script");
        let program = crate::lang::compiler::build(&source)
            .unwrap_or_else(|e| panic!("the gallery's script does not compile: {e}"));
        assert!(
            program
                .handler(crate::lang::ast::HandlerKind::On, "double_click")
                .is_some(),
            "the gallery does not answer a double-click"
        );
    }

    #[test]
    fn an_admin_made_by_an_older_server_becomes_a_folder() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let admin = w.iter().find(|o| o.name == "Admin").unwrap().id;

        // Put it back the way an older server left it.
        w.set_attr_internal(admin, "SCRIPT", OLD_ADMIN_SCRIPT).unwrap();
        // An older server wrote no stamp, so neither does this.
        w.forget_attr(admin, TOOL_STAMP);
        w.set_attr_internal(admin, "VIEW", "auto").unwrap();

        assert_eq!(seed_admin_tools(&mut w), 0, "nothing new should be made");
        assert_eq!(w.attr_value(admin, "VIEW"), Some("folder"));
        assert_eq!(w.attr_value(admin, "SCRIPT"), Some(""));
    }

    #[test]
    fn an_admin_somebody_has_rewritten_is_left_alone() {
        // An upgrade that quietly deleted somebody's work would be worse than
        // one that never ran.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let admin = w.iter().find(|o| o.name == "Admin").unwrap().id;

        let mine = "on double_click\n  say \"mine\"\nend double_click";
        w.set_attr_internal(admin, "SCRIPT", mine).unwrap();
        w.set_attr_internal(admin, "VIEW", "auto").unwrap();

        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(admin, "SCRIPT"), Some(mine));
        assert_eq!(w.attr_value(admin, "VIEW"), Some("auto"));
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
        // The seeded shortcuts are ordinary objects and are not protected —
        // only the world itself is. Counted from what was seeded rather than
        // written down, so adding a seventh tool is not also a failing test.
        let seeded = w
            .iter()
            .filter(|o| o.attr_value(TOOL_ATTR).is_some_and(|v| !v.is_empty()))
            .count();
        assert_eq!(w.len(), 3 + seeded);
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

    #[test]
    fn the_gallery_says_what_it_did_rather_than_gluing_a_d_on() {
        // It used to join the button's name to "d." with the operator that
        // puts a space between its halves, so approving reported
        // "1 picture(s) approve d." — and the other button, which nobody had
        // read, said "rejectd".
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let gallery = w.iter().find(|o| o.name == "Approval Gallery").unwrap().id;
        let source = w.attr_value(gallery, "SCRIPT").unwrap_or_default().to_string();

        assert!(!source.contains("&& \"d.\""), "still gluing a d on:\n{source}");
        assert!(source.contains("picture(s) approved"), "{source}");
        assert!(source.contains("picture(s) removed"), "{source}");
        crate::lang::compiler::build(&source)
            .unwrap_or_else(|e| panic!("the gallery script does not compile: {e}"));
    }

    #[test]
    fn the_two_editors_are_applications_rather_than_features() {
        // The demonstration that the mechanism is a mechanism: each is an
        // ordinary object with a two-line script, seeded like everything else
        // and changeable by anybody who owns it.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();

        for (name, kind) in [("Picture Editor", "pictures"), ("Script Editor", "script")] {
            let app = w
                .iter()
                .find(|o| o.name == name)
                .unwrap_or_else(|| panic!("no {name}"));
            assert_eq!(app.location, Dbref::MASTER, "{name} is not a shortcut");
            assert_eq!(
                app.attr_value("VISIBLE_TO").unwrap_or_default(),
                "",
                "{name} is hidden from somebody"
            );
            let source = app.attr_value("SCRIPT").unwrap_or_default().to_string();
            assert!(source.contains(&format!("edit \"{kind}\"")), "{source}");
            // Two lines, and they compile.
            crate::lang::compiler::build(&source)
                .unwrap_or_else(|e| panic!("{name}'s script does not compile: {e}"));
            assert!(
                source.lines().filter(|l| !l.trim().is_empty()).count() <= 3,
                "{name} is longer than an application needs to be:\n{source}"
            );
        }
    }

    #[test]
    fn a_gallery_written_by_an_older_server_is_brought_up_to_date() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let gallery = w.iter().find(|o| o.name == "Approval Gallery").unwrap().id;

        w.set_attr_internal(gallery, "SCRIPT", OLD_GALLERY_SCRIPT).unwrap();
        // An older server wrote no stamp, so neither does this.
        w.forget_attr(gallery, TOOL_STAMP);
        assert_eq!(seed_admin_tools(&mut w), 0, "nothing new should be made");

        let source = w.attr_value(gallery, "SCRIPT").unwrap_or_default().to_string();
        assert!(source.contains("picture(s) approved"), "it was left as it was");
        crate::lang::compiler::build(&source).expect("the replacement does not compile");
    }

    #[test]
    fn a_game_from_an_older_server_is_brought_up_to_date() {
        // The bug this exists for, and the fourth of its kind: Connect Four
        // was only ever *created*. A world that already had one went on
        // playing the version it was first given — dots in the squares,
        // buttons that did not line up with their columns, and no way to start
        // again — however many times the game was improved.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let game = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "connect-four")
            .expect("no game")
            .id;

        // Put an older version there, stampless, as an older server left it.
        w.set_attr_internal(game, "SCRIPT", "on double_click\n  say \"old\"\nend double_click")
            .unwrap();
        w.forget_attr(game, TOOL_STAMP);

        assert_eq!(seed_admin_tools(&mut w), 0, "a second game was made");
        let source = w.attr_value(game, "SCRIPT").unwrap_or_default().to_string();
        assert!(source.contains("command_play"), "the game was left as it was");
        assert!(!source.contains("say \"old\""), "the old version is still there");
    }

    #[test]
    fn a_tool_is_brought_up_to_date_every_time_it_changes() {
        // Not once, against a copy of one old version kept for the purpose:
        // the stamp says whether what is there is still what we wrote, so it
        // works for every version after this one without anybody having to
        // remember to add anything.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let game = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "connect-four")
            .expect("no game")
            .id;

        // Two generations of somebody else's server, one after the other.
        for older in ["on draw\n  say \"one\"\nend draw", "on draw\n  say \"two\"\nend draw"] {
            stamp_script(&mut w, game, older);
            assert_eq!(w.attr_value(game, "SCRIPT").unwrap_or_default(), older);
            seed_admin_tools(&mut w);
            assert!(
                w.attr_value(game, "SCRIPT")
                    .unwrap_or_default()
                    .contains("command_play"),
                "a stamped older version was not replaced"
            );
        }
    }

    #[test]
    fn a_game_somebody_has_rewritten_is_theirs() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let game = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "connect-four")
            .expect("no game")
            .id;

        // Written by a person: the stamp no longer matches what is there.
        let theirs = "on double_click\n  say \"my game now\"\nend double_click";
        w.set_attr_internal(game, "SCRIPT", theirs).unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(
            w.attr_value(game, "SCRIPT").unwrap_or_default(),
            theirs,
            "somebody's own work was overwritten"
        );
    }

    #[test]
    fn a_stamp_does_not_change_under_a_world() {
        // It is written into the database, so it has to mean the same thing
        // next time. A hash from the standard library is not promised to,
        // which would upgrade every tool once for no reason after an
        // unrelated upgrade of the compiler.
        assert_eq!(fingerprint("on draw\n  say \"hello\"\nend draw"), "edd1653ec7021c26");
        assert_eq!(fingerprint(""), "cbf29ce484222325");
        // And leading or trailing space is not a difference worth upgrading a
        // world over.
        assert_eq!(fingerprint("  a script  "), fingerprint("a script"));
    }

    #[test]
    fn a_tool_this_server_named_is_renamed_and_one_somebody_else_named_is_not() {
        // Only the name changes, and only where the name is one this server
        // chose. `_TOOL` is how the seeder finds what it wrote — change that
        // and it stops recognising its own work and seeds a second of
        // everything on the next boot.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed_admin_tools(&mut w);
        let player = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "sound-player")
            .expect("no player")
            .id;

        // As an older world has it.
        w.set_name(player, "Sound Player").unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.get(player).unwrap().name, "Media Player");
        assert_eq!(
            w.attr_value(player, TOOL_ATTR),
            Some("sound-player"),
            "the marker moved, so the next boot would seed a second one"
        );

        // Somebody's own name is somebody's own.
        w.set_name(player, "The Wurlitzer").unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.get(player).unwrap().name, "The Wurlitzer");

        // And seeding again makes nothing new, whichever name it is wearing.
        let before = w.iter().count();
        seed_admin_tools(&mut w);
        assert_eq!(w.iter().count(), before, "a second set of tools appeared");
    }

    #[test]
    fn a_jukebox_answers_to_either_word_for_what_it_is() {
        // `media` is what it is called now; `sound` is what every jukebox in
        // every world already says, and none of them should stop working
        // because the thing plays films as well.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let thing = w.create(ObjType::Thing, "Wurlitzer", Dbref::GOD).unwrap();

        w.set_attr(thing, "VIEW", "sound", Dbref::GOD).unwrap();
        assert!(crate::net::music::is_player(&w, thing));
        w.set_attr(thing, "VIEW", "media", Dbref::GOD).unwrap();
        assert!(crate::net::music::is_player(&w, thing));
        w.set_attr(thing, "VIEW", "folder", Dbref::GOD).unwrap();
        assert!(!crate::net::music::is_player(&w, thing));
    }

    #[test]
    fn a_playlist_somebody_has_written_survives_a_restart() {
        // `seed_admin_tools` runs on every start, and the playlist is exactly
        // the part somebody is expected to change. A starting point that came
        // back every restart would be a starting point nobody could leave.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let player = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "sound-player")
            .expect("no sound player")
            .id;

        let mine = "https://example.org/a.mp3\nhttps://example.org/b.mp3";
        w.set_attr(player, "TEXT", mine, Dbref::GOD).unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(
            w.attr_value(player, "TEXT").unwrap_or_default(),
            mine,
            "a restart overwrote the playlist"
        );

        // But the parts the server does maintain are still put back.
        w.set_attr(player, "VIEW", "folder", Dbref::GOD).unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(player, "VIEW").unwrap_or_default(), "sound");
    }

    #[test]
    fn the_sound_player_is_a_player_because_of_its_view_and_has_no_script() {
        // Which is the whole point of doing it this way: the object is an
        // example, not a mechanism. A script would also take the double-click
        // away from the window it is meant to open.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let player = w
            .iter()
            .find(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == "sound-player")
            .expect("no sound player");
        assert_eq!(player.attr_value("VIEW").unwrap_or_default(), "sound");
        assert!(
            player.attr_value("SCRIPT").unwrap_or_default().is_empty(),
            "the player has a script, which would swallow the double-click"
        );
        // It starts in the room people arrive in, beside the game.
        assert_eq!(player.location, Dbref::LIMBO);
    }

    #[test]
    fn every_seeded_tool_is_stamped_when_it_is_written() {
        // A tool with no stamp is upgraded once on trust. One written by this
        // server should never be in that position.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed_admin_tools(&mut w);
        for object in w.iter() {
            if object.attr_value(TOOL_ATTR).unwrap_or_default().is_empty() {
                continue;
            }
            // A stamp is a fingerprint of a script, and it is what lets this
            // server tell a tool nobody has touched from one somebody has
            // rewritten. A seeded object with no script has nothing to
            // fingerprint and nothing to bring up to date — Trash is marked
            // so that a second one is never made, which is the other half of
            // what the marker is for.
            if object.attr_value("SCRIPT").unwrap_or_default().trim().is_empty() {
                continue;
            }
            let stamped = object.attr_value(TOOL_STAMP).unwrap_or_default();
            assert!(!stamped.is_empty(), "{} was written without a stamp", object.name);
            assert_eq!(
                stamped,
                fingerprint(object.attr_value("SCRIPT").unwrap_or_default()),
                "{}'s stamp is not of its script",
                object.name
            );
        }
    }

    #[test]
    fn a_gallery_somebody_has_rewritten_is_left_alone() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let gallery = w.iter().find(|o| o.name == "Approval Gallery").unwrap().id;

        let theirs = "on double_click\n  tell the actor \"Mine.\"\nend double_click\n";
        w.set_attr_internal(gallery, "SCRIPT", theirs).unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(gallery, "SCRIPT"), Some(theirs));
    }

    #[test]
    fn a_logout_written_by_an_older_server_is_brought_up_to_date() {
        // It was first shipped as `logout the actor`, which no longer parses.
        // A world that had booted once on that version would carry a shortcut
        // that did nothing but write an error to the log.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let logout = w.iter().find(|o| o.name == "Logout").unwrap().id;

        w.set_attr_internal(logout, "SCRIPT", OLD_LOGOUT_SCRIPT).unwrap();
        // An older server wrote no stamp, so neither does this.
        w.forget_attr(logout, TOOL_STAMP);
        assert_eq!(seed_admin_tools(&mut w), 0, "nothing new should be made");

        let source = w.attr_value(logout, "SCRIPT").unwrap_or_default().to_string();
        assert!(source.contains("quit"), "it was left as it was: {source}");
        crate::lang::compiler::build(&source).expect("the replacement does not compile");
    }

    #[test]
    fn a_logout_somebody_has_rewritten_is_left_alone() {
        // Only what this server wrote is replaced. An upgrade that quietly
        // deleted somebody's work would be worse than one that never ran.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let logout = w.iter().find(|o| o.name == "Logout").unwrap().id;

        let theirs = "on double_click\n  tell the actor \"Not today.\"\nend double_click\n";
        w.set_attr_internal(logout, "SCRIPT", theirs).unwrap();
        seed_admin_tools(&mut w);
        assert_eq!(w.attr_value(logout, "SCRIPT"), Some(theirs));
    }

    #[test]
    fn a_world_made_before_the_admin_tools_existed_gains_them() {
        // Not hypothetical: it is what happens to every world created before
        // they were written, which is why this is seeded on every start rather
        // than only when a world is made.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();

        // Take them away, as an older world would never have had them.
        let tools: Vec<Dbref> = w
            .iter()
            .filter(|o| o.attr_value(TOOL_ATTR).is_some_and(|v| !v.is_empty()))
            // Trash is seeded, but it is not one of these and it is not
            // destructible: an owner that could be destroyed would leave the
            // dangling owners it exists to prevent. `seed_trash` makes it and
            // this is about `seed_admin_tools`.
            .filter(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() != "trash")
            .map(|o| o.id)
            .collect();
        assert_eq!(
            tools.len(),
            22,
            "Admin, Logout, two editors, WHO, the Explorer, the Gallery, Server Settings, \
             Media Approval, Profiles, All Profiles, Connect Four, the \
             Sound Player, Doom, Messages, News, Notifications and the Calculator"
        );
        for id in tools {
            w.destroy(id).unwrap();
        }
        assert!(w.iter().all(|o| o.name != "Admin"));

        assert_eq!(seed_admin_tools(&mut w), 22, "all of them should come back");
        for name in [
            "Admin",
            "Calendar",
            "Whiteboard",
            "Chess",
            "Logout",
            "Picture Editor",
            "Script Editor",
            "WHO",
            "Object Explorer",
            "Approval Gallery",
            "Connect Four",
            "Calculator",
            "Media Player",
            "Doom",
            "Messages",
            "Media Approval",
            "Profiles",
            "All Profiles",
            "Server Settings",
            "Bans",
        ] {
            assert!(w.iter().any(|o| o.name == name), "{name} did not come back");
        }
    }

    #[test]
    fn seeding_a_world_that_already_has_them_adds_nothing() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let before = w.len();
        for _ in 0..3 {
            assert_eq!(seed_admin_tools(&mut w), 0);
        }
        assert_eq!(w.len(), before, "starting the server should not breed them");
    }

    #[test]
    fn renaming_the_admin_shortcut_does_not_get_you_a_second_one() {
        // The marker is an attribute rather than the name, so somebody who
        // calls it "Tools" does not find a fresh "Admin" beside it tomorrow.
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let admin = w.iter().find(|o| o.name == "Admin").unwrap().id;
        w.set_name(admin, "Tools".to_string()).unwrap();

        assert_eq!(seed_admin_tools(&mut w), 0);
        assert!(
            w.iter().all(|o| o.name != "Admin"),
            "a second Admin was made beside the renamed one"
        );
    }

    #[test]
    fn the_gallery_alone_comes_back_if_only_it_is_missing() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let gallery = w.iter().find(|o| o.name == "Approval Gallery").unwrap().id;
        w.destroy(gallery).unwrap();

        assert_eq!(seed_admin_tools(&mut w), 1);
        let restored = w.iter().find(|o| o.name == "Approval Gallery").unwrap();
        let admin = w.iter().find(|o| o.name == "Admin").unwrap();
        assert_eq!(
            restored.location, admin.id,
            "it should go back inside the Admin object"
        );
    }
}
