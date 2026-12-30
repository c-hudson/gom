//! Profiles: what a character is allowed to do.
//!
//! A profile is a named bundle of permissions, and a character holds one or
//! more. What they may do is the union of what their profiles allow, so adding
//! a profile only ever grants — never takes away — which makes the effect of
//! an assignment easy to reason about.
//!
//! Profiles are stored **in the world**, as attributes on the master room, so
//! they are journalled, snapshotted and restored exactly like everything else
//! rather than needing a persistence path of their own.
//!
//! `remove`, `is_builtin` and the host lists are reached through `@profile`
//! and `@netallow` in step 5.3.
#![allow(dead_code)]

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::db::object::Dbref;
use crate::db::world::World;

/// Prefix for the attribute a profile is stored in.
const ATTR_PREFIX: &str = "_PROFILE_";

/// Attribute holding a character's profile names.
pub const ASSIGNMENT_ATTR: &str = "_PROFILES";

/// How far a permission reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Not at all.
    Nothing,
    /// Only what this character owns.
    Own,
    /// Anything except what God owns — the reach of a wizard.
    NotGods,
    /// Anything at all.
    Everything,
}

impl Scope {
    /// Which of two reaches is longer. Rights are the union across profiles.
    pub fn widest(self, other: Scope) -> Scope {
        self.max(other)
    }
}

/// Every reach there is, as the word on the wire and the words to read.
///
/// Here rather than in the page. The tokens are this enum's own spelling —
/// `not_gods` is what `Scope::NotGods` serialises to — so a copy in the
/// browser was a copy of a Rust enum's serialisation, kept in step by hand and
/// silently wrong the day a variant was added.
pub const SCOPES: &[(&str, &str)] = &[
    ("nothing", "nothing"),
    ("own", "their own things"),
    ("not_gods", "everything but God\u{2019}s"),
    ("everything", "everything"),
];

/// Which commands a profile may run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Commands {
    /// Every command there is, including ones added later.
    All,
    /// Only these, by name. Sorted, so a profile serializes identically each
    /// time it is written and the journal does not record phantom changes.
    Only(BTreeSet<String>),
}

impl Commands {
    pub fn only<I, S>(names: I) -> Commands
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Commands::Only(names.into_iter().map(Into::into).collect())
    }

    pub fn allows(&self, command: &str) -> bool {
        match self {
            Commands::All => true,
            Commands::Only(names) => names.contains(&command.to_lowercase()),
        }
    }
}

/// A named bundle of permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    /// One line, shown by `@profile`.
    pub description: String,
    pub commands: Commands,
    pub read: Scope,
    pub write: Scope,
    pub delete: Scope,
    /// Script priority, 1 (fastest) to 10 (slowest). A character's effective
    /// priority is the best of their profiles'.
    pub priority: u8,
    /// Hosts scripts owned by this character may reach. `*` means anywhere.
    /// Only God may change this.
    pub net_hosts: Vec<String>,
    /// May characters be created by someone holding this profile?
    pub can_create_character: bool,
    /// Hosts allowed to connect. Empty means anywhere not denied.
    pub login_allow: Vec<String>,
    /// Hosts refused. Checked after the allow list, so a deny always wins.
    pub login_deny: Vec<String>,
}

impl Profile {
    /// A profile that grants nothing, to be built upon.
    pub fn empty(name: impl Into<String>) -> Profile {
        Profile {
            name: name.into(),
            description: String::new(),
            commands: Commands::Only(BTreeSet::new()),
            read: Scope::Own,
            write: Scope::Own,
            delete: Scope::Own,
            priority: DEFAULT_PRIORITY,
            net_hosts: Vec::new(),
            can_create_character: false,
            login_allow: Vec::new(),
            login_deny: Vec::new(),
        }
    }

    /// Does this profile let its holder reach `host`?
    pub fn may_reach(&self, host: &str) -> bool {
        self.net_hosts.iter().any(|pattern| matches_host(pattern, host))
    }

    /// May someone connecting from `host` use this profile?
    ///
    /// A deny always wins: a blacklist that could be overridden by adding an
    /// allow entry would not be a blacklist.
    pub fn admits(&self, host: &str) -> bool {
        if self.login_deny.iter().any(|p| matches_host(p, host)) {
            return false;
        }
        self.login_allow.is_empty()
            || self.login_allow.iter().any(|p| matches_host(p, host))
    }
}

/// Priority given to a profile that does not say otherwise.
pub const DEFAULT_PRIORITY: u8 = 5;

/// Match a host against a pattern.
///
/// `*` matches anything; `*.example.com` matches any subdomain and the domain
/// itself. Deliberately simple: a permission rule nobody can predict the
/// meaning of is worse than one that cannot express every case.
pub fn matches_host(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim().to_lowercase();
    let host = host.trim().to_lowercase();
    if pattern == "*" {
        return true;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        return host == suffix || host.ends_with(&format!(".{suffix}"));
    }
    pattern == host
}

// ---- The six that every world starts with --------------------------------

/// Build the profiles a new world is seeded with.
pub fn builtin() -> Vec<Profile> {
    vec![
        Profile {
            name: "god".into(),
            description: "The architect. Bound by nothing.".into(),
            commands: Commands::All,
            read: Scope::Everything,
            write: Scope::Everything,
            delete: Scope::Everything,
            priority: 1,
            net_hosts: vec!["*".into()],
            can_create_character: true,
            ..Profile::empty("god")
        },
        Profile {
            name: "admin".into(),
            description: "May run every command, and change anything but God's.".into(),
            commands: Commands::All,
            // Everything except what God owns. An admin who could rewrite God
            // could make themselves God, and the distinction would be a
            // formality.
            read: Scope::Everything,
            write: Scope::NotGods,
            delete: Scope::NotGods,
            priority: 2,
            net_hosts: Vec::new(),
            can_create_character: true,
            ..Profile::empty("admin")
        },
        Profile {
            name: "wizard".into(),
            description: "May change anything that is not God's.".into(),
            commands: Commands::only([
                "help", "?", "look", "l", "north", "south", "east", "west", "n", "s", "e", "w", "go",
                "move", "goto", "home", "enter", "in", "leave", "out", "quit", "say", "pose", "emote", "semipose", "whisper", "page", "p",
                "who", "wh", "inventory", "i", "inv", "take", "get", "pick", "drop", "put", "give", "examine", "ex", "@dig", "@open", "@create", "@name",
                "@describe", "@desc", "@destroy", "@link", "@set", "@setattr", "@picture", "@pic", "@iconsize", "@picture", "@pic", "@iconsize",
                "@program", "@prog", "@unprogram", "@check", "@ps", "@scripts", "@kill",
                "@password", "@newpassword", "@find", "@chown",
                "@global", "@unglobal", "@teleport", "@tel",
                "@upload", "@download", "@theme", "@caption",
                "@mail", "@mail/sent", "@mail/reply", "@mail/delete",
                "@lock", "@unlock",
                "@news", "@news/post",
                "@calendar", "@calendar/add", "@calendar/post", "@calendar/remove", "@calendar/rsvp",
                // Where people connected from, which is also what gives a
                // wizard the wider `who`.
                "@hosts",
            ]),
            read: Scope::Everything,
            write: Scope::NotGods,
            delete: Scope::NotGods,
            priority: 3,
            can_create_character: true,
            ..Profile::empty("wizard")
        },
        Profile {
            name: "builder".into(),
            description: "May build, and change what they own.".into(),
            commands: Commands::only([
                "help", "?", "look", "l", "north", "south", "east", "west", "n", "s", "e", "w", "go",
                "move", "goto", "home", "enter", "in", "leave", "out", "quit", "say", "pose", "emote", "semipose", "whisper", "page", "p",
                "who", "wh", "inventory", "i", "inv", "take", "get", "pick", "drop", "put", "give", "examine", "ex", "@dig", "@open", "@create", "@name",
                "@describe", "@desc", "@destroy", "@link", "@set", "@setattr", "@picture", "@pic", "@iconsize", "@picture", "@pic", "@iconsize",
                "@program", "@prog", "@unprogram", "@check", "@ps", "@scripts", "@kill",
                "@password", "@newpassword", "@find", "@chown", "@upload", "@download", "@theme", "@caption",
                "@mail", "@mail/sent", "@mail/reply", "@mail/delete",
                "@lock", "@unlock",
                "@news", "@news/post",
                "@calendar", "@calendar/add", "@calendar/post", "@calendar/remove", "@calendar/rsvp",
            ]),
            read: Scope::Everything,
            write: Scope::Own,
            delete: Scope::Own,
            priority: 4,
            ..Profile::empty("builder")
        },
        Profile {
            name: "player".into(),
            description: "An ordinary character.".into(),
            commands: Commands::only([
                "help", "?", "look", "l", "north", "south", "east", "west", "n", "s", "e", "w", "go",
                "move", "goto", "home", "enter", "in", "leave", "out", "quit", "say", "pose", "emote", "semipose", "whisper", "page", "p",
                "who", "wh", "inventory", "i", "inv", "take", "get", "pick", "drop", "put", "give", "examine", "ex", "@create", "@name", "@describe",
                "@desc", "@destroy", "@link", "@set", "@setattr", "@picture", "@pic", "@iconsize",
                // A player may already make things; refusing to let them give
                // one a script would be an odd place to draw a line.
                "@program", "@prog", "@unprogram", "@check", "@ps", "@scripts", "@kill",
                "@password", "@newpassword", "@find", "@chown", "@upload", "@download", "@theme", "@caption",
                "@mail", "@mail/sent", "@mail/reply", "@mail/delete",
                "@lock", "@unlock",
                "@news", "@news/post",
                "@calendar", "@calendar/add", "@calendar/post", "@calendar/remove", "@calendar/rsvp",
            ]),
            read: Scope::Everything,
            write: Scope::Own,
            delete: Scope::Own,
            priority: DEFAULT_PRIORITY,
            ..Profile::empty("player")
        },
        Profile {
            name: "guest".into(),
            description: "May talk and move about, and nothing else.".into(),
            commands: Commands::only([
                "help", "?", "look", "l", "north", "south", "east", "west", "n", "s", "e", "w", "go",
                "move", "goto", "home", "enter", "in", "leave", "out", "quit",
                "say", "pose", "emote", "semipose", "who", "wh",
                "inventory", "i", "inv",
                // How your own desktop looks is nobody else's business.
                "@theme",
                // Everybody may read the news, a guest included; posting is
                // for those with characters of their own. The calendar the
                // same: a guest's own would be handed to the next visitor.
                "@news",
                "@calendar",
            ]),
            read: Scope::Everything,
            // Own, like everyone: the rule that a person may change what they
            // own holds for guests too. What keeps a guest harmless is the
            // command list — with no way to create anything, a guest owns
            // nothing for that permission to apply to.
            write: Scope::Own,
            delete: Scope::Own,
            priority: 10,
            ..Profile::empty("guest")
        },
    ]
}

// ---- Where profiles live ---------------------------------------------------

fn attr_for(name: &str) -> String {
    format!("{ATTR_PREFIX}{}", name.trim().to_uppercase())
}

/// Canonical form of a profile name.
pub fn canon(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Read one profile.
pub fn get(world: &World, name: &str) -> Option<Profile> {
    let raw = world.attr_value(Dbref::MASTER, &attr_for(name))?;
    serde_json::from_str(raw).ok()
}

/// Every profile, by name.
pub fn all(world: &World) -> Vec<Profile> {
    let Some(master) = world.get(Dbref::MASTER) else {
        return Vec::new();
    };
    master
        .attrs
        .iter()
        .filter(|(name, _)| name.starts_with(ATTR_PREFIX))
        .filter_map(|(_, attr)| serde_json::from_str::<Profile>(&attr.value).ok())
        .collect()
}

pub fn names(world: &World) -> Vec<String> {
    let mut found: Vec<String> = all(world).into_iter().map(|p| p.name).collect();
    found.sort();
    found
}

/// Write a profile. Server-side only: `@profile` in step 5.3 is what lets God
/// reach this, and nothing else does.
pub fn put(world: &mut World, profile: &Profile) -> Result<(), String> {
    let name = canon(&profile.name);
    if name.is_empty() {
        return Err("A profile needs a name.".into());
    }
    let encoded = serde_json::to_string(profile).map_err(|e| e.to_string())?;
    world
        .set_attr_internal(Dbref::MASTER, &attr_for(&name), encoded)
        .map_err(|e| e.to_string())
}

/// Forget a profile.
pub fn remove(world: &mut World, name: &str) -> Result<(), String> {
    if is_builtin(name) {
        return Err(format!("The {} profile cannot be removed.", canon(name)));
    }
    world
        .set_attr_internal(Dbref::MASTER, &attr_for(name), String::new())
        .map_err(|e| e.to_string())
}

/// Is this one of the profiles the world cannot do without?
pub fn is_builtin(name: &str) -> bool {
    let name = canon(name);
    builtin().iter().any(|p| p.name == name)
}

/// Create the built-in profiles, leaving any that already exist alone.
///
/// Run at every boot rather than only at bootstrap, so a world made before a
/// profile existed gains it on the next start instead of quietly lacking it.
pub fn seed(world: &mut World) -> usize {
    let mut added = 0;
    for profile in builtin() {
        if get(world, &profile.name).is_none() && put(world, &profile).is_ok() {
            added += 1;
        }
    }
    added
}

/// Give the built-in profiles any commands the server has gained since they
/// were written down.
///
/// [`seed`] only ever *creates* a profile, which is right for a world that
/// lacks one and no use at all to a world that has an older copy. Every command
/// added to a built-in profile since a world was made is missing from it — so a
/// player in an old world cannot `@upload` a picture, because their `player`
/// profile predates uploads existing.
///
/// **Only commands, and only added.** Nothing is removed, and the scopes,
/// priority and description are left exactly as they are: those are the fields
/// an operator is most likely to have tuned, and an upgrade that reset them
/// would be worse than one that never ran. A profile somebody has made
/// themselves is not touched at all.
///
/// The one thing this can do that an operator might not want is give a built-in
/// profile back a command they deliberately took away. It says so in the log
/// when it happens, and the answer is to make a profile of your own rather than
/// to edit one the server keeps updating.
pub fn upgrade_builtin(world: &mut World) -> usize {
    let mut added = 0;
    for shipped in builtin() {
        let Some(mut have) = get(world, &shipped.name) else {
            continue;
        };
        let (Commands::Only(wanted), Commands::Only(held)) = (&shipped.commands, &mut have.commands)
        else {
            // `All` gains everything by definition, so there is nothing to add.
            continue;
        };
        let missing: Vec<String> = wanted.difference(held).cloned().collect();
        if missing.is_empty() {
            continue;
        }
        tracing::info!(
            profile = %shipped.name,
            commands = %missing.join(" "),
            "added commands this profile predates"
        );
        for command in missing {
            held.insert(command);
            added += 1;
        }
        let _ = put(world, &have);
    }
    added
}

// ---- Who holds what --------------------------------------------------------

/// The profile names assigned to a character.
pub fn assigned_names(world: &World, who: Dbref) -> Vec<String> {
    world
        .attr_value(who, ASSIGNMENT_ATTR)
        .unwrap_or_default()
        .split_whitespace()
        .map(canon)
        .filter(|n| !n.is_empty())
        .collect()
}

/// The profiles a character actually holds.
///
/// A name that no longer matches a profile is skipped: deleting a profile must
/// not silently grant its holders something else.
pub fn assigned(world: &World, who: Dbref) -> Vec<Profile> {
    assigned_names(world, who)
        .into_iter()
        .filter_map(|name| get(world, &name))
        .collect()
}

/// Set a character's profiles. Server-side only.
///
/// The **whole** list, replacing whatever was held. That is what the profile
/// editor needs, since it applies one profile's holders against what they were
/// — but it is a sharp thing to hand to a person typing, which is why
/// [`grant`] and [`revoke`] exist and are what `@assign` and `@deassign` use.
pub fn assign(world: &mut World, who: Dbref, names: &[String]) -> Result<(), String> {
    let canonical = tidy(names);

    for name in &canonical {
        if get(world, name).is_none() {
            return Err(format!("There is no profile called \"{name}\"."));
        }
    }
    world
        .set_attr_internal(who, ASSIGNMENT_ATTR, canonical.join(" "))
        .map_err(|e| e.to_string())
}

/// Canonical, sorted, and each name once.
///
/// Sorted so that the stored order is the same however it was typed, and
/// deduplicated because naming a profile twice is a person saying the same
/// thing twice rather than asking for something impossible.
fn tidy(names: &[String]) -> Vec<String> {
    let mut canonical: Vec<String> =
        names.iter().map(|n| canon(n)).filter(|n| !n.is_empty()).collect();
    canonical.sort();
    canonical.dedup();
    canonical
}

/// Add profiles to what somebody already holds. What was actually added.
///
/// Every name must be a profile that exists — granting something that is not
/// there is a typo, and the answer to a typo is to say so rather than to write
/// it down. Names already held are not an error: asking for what is already
/// true is a person making sure, and the answer is the list either way.
///
/// What it does **not** re-check is the names already held. A profile that has
/// since been deleted leaves its name behind on everybody who held it —
/// [`remove`] does not go looking for them, and [`assigned`] skips what it
/// cannot find — so validating the whole list here would mean one deleted
/// profile stopped a person from ever being granted another.
pub fn grant(world: &mut World, who: Dbref, names: &[String]) -> Result<Vec<String>, String> {
    let asked = tidy(names);
    for name in &asked {
        if get(world, name).is_none() {
            return Err(format!("There is no profile called \"{name}\"."));
        }
    }
    let mut held = assigned_names(world, who);
    let added: Vec<String> = asked.into_iter().filter(|n| !held.contains(n)).collect();
    if added.is_empty() {
        return Ok(added);
    }
    held.extend(added.iter().cloned());
    held.sort();
    held.dedup();
    world
        .set_attr_internal(who, ASSIGNMENT_ATTR, held.join(" "))
        .map_err(|e| e.to_string())?;
    Ok(added)
}

/// Take profiles away, leaving the rest alone. What was actually taken.
///
/// A name that is not held is not an error, for the same reason a duplicate is
/// not: somebody making sure of something is not somebody making a mistake.
///
/// A name that is not a profile at all is not an error either, and here that is
/// the point rather than a kindness. A deleted profile leaves its name behind
/// on whoever held it, and this is the only way to sweep one up.
pub fn revoke(world: &mut World, who: Dbref, names: &[String]) -> Result<Vec<String>, String> {
    let asked = tidy(names);
    let held = assigned_names(world, who);
    let taken: Vec<String> = asked.into_iter().filter(|n| held.contains(n)).collect();
    if taken.is_empty() {
        return Ok(taken);
    }
    let kept: Vec<String> = held.into_iter().filter(|n| !taken.contains(n)).collect();
    world
        .set_attr_internal(who, ASSIGNMENT_ATTR, kept.join(" "))
        .map_err(|e| e.to_string())?;
    Ok(taken)
}

#[cfg(test)]
mod tests {

    #[test]
    fn an_older_profile_gains_commands_the_server_has_added() {
        // The bug this exists for. `@upload` was added to the player profile
        // long after some worlds were made, and `seed` only ever *creates* a
        // profile — so those worlds kept the list they were written with, and
        // an ordinary player was told they were not allowed to upload a
        // picture by a rule nobody had chosen.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        seed(&mut w);

        // Put the profile back the way an older server left it.
        let mut old = get(&w, "player").expect("a player profile");
        if let Commands::Only(names) = &mut old.commands {
            names.remove("@upload");
        }
        put(&mut w, &old).unwrap();
        assert!(!get(&w, "player").unwrap().commands.allows("@upload"));

        assert!(upgrade_builtin(&mut w) > 0, "nothing was added");
        assert!(
            get(&w, "player").unwrap().commands.allows("@upload"),
            "the player still cannot upload"
        );
    }

    #[test]
    fn upgrading_adds_and_never_takes_away() {
        // An operator who has granted a built-in profile something extra keeps
        // it. An upgrade that pruned back to the shipped list would undo work
        // somebody did on purpose.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        seed(&mut w);

        let mut theirs = get(&w, "player").expect("a player profile");
        if let Commands::Only(names) = &mut theirs.commands {
            names.insert("@dig".to_string());
        }
        put(&mut w, &theirs).unwrap();

        upgrade_builtin(&mut w);
        assert!(
            get(&w, "player").unwrap().commands.allows("@dig"),
            "a command the operator granted was taken away"
        );
    }

    #[test]
    fn upgrading_leaves_the_tuneable_fields_alone() {
        // Scopes, priority and the description are what an operator is most
        // likely to have changed, and are none of an upgrade's business.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        seed(&mut w);

        let mut theirs = get(&w, "player").expect("a player profile");
        theirs.priority = 2;
        theirs.description = "Ours, not yours.".into();
        theirs.read = Scope::Own;
        if let Commands::Only(names) = &mut theirs.commands {
            names.remove("@upload");
        }
        put(&mut w, &theirs).unwrap();

        upgrade_builtin(&mut w);
        let after = get(&w, "player").unwrap();
        assert!(after.commands.allows("@upload"), "the command was not added");
        assert_eq!(after.priority, 2, "priority was reset");
        assert_eq!(after.description, "Ours, not yours.", "description was reset");
        assert_eq!(after.read, Scope::Own, "a scope was reset");
    }

    #[test]
    fn everybody_but_a_guest_has_a_mailbox() {
        // Found on the first real server: Messages is shown to whoever may
        // run @mail, and the wizard profile had been left off the list, so a
        // wizard's bar had no Messages on it at all. Every built-in profile is
        // asked, so the next one added cannot be missed the same way.
        for profile in builtin() {
            for command in ["@mail", "@mail/sent", "@mail/reply", "@mail/delete"] {
                assert_eq!(
                    profile.commands.allows(command),
                    profile.name != "guest",
                    "{} and {command}",
                    profile.name
                );
            }
        }
    }

    #[test]
    fn everybody_reads_the_news_and_all_but_guests_may_ask_to_post() {
        for profile in builtin() {
            assert!(profile.commands.allows("@news"), "{}", profile.name);
            assert_eq!(profile.commands.allows("@news/post"), profile.name != "guest", "{}", profile.name);
            assert!(profile.commands.allows("@calendar"), "{}", profile.name);
            for own in ["@calendar/add", "@calendar/post", "@calendar/remove", "@calendar/rsvp"] {
                assert_eq!(profile.commands.allows(own), profile.name != "guest", "{} {own}", profile.name);
            }
        }
    }

    #[test]
    fn everybody_but_a_guest_may_lock_what_they_own() {
        for profile in builtin() {
            for command in ["@lock", "@unlock"] {
                assert_eq!(
                    profile.commands.allows(command),
                    profile.name != "guest",
                    "{} and {command}",
                    profile.name
                );
            }
        }
    }

    #[test]
    fn a_profile_somebody_made_is_not_touched() {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        seed(&mut w);

        let mine = Profile {
            name: "librarian".into(),
            commands: Commands::only(["look", "say"]),
            ..Profile::empty("librarian")
        };
        put(&mut w, &mine).unwrap();

        upgrade_builtin(&mut w);
        assert_eq!(get(&w, "librarian").unwrap(), mine, "somebody's own profile was edited");
    }

    #[test]
    fn a_world_already_up_to_date_is_left_alone() {
        // It runs on every start, so the second start must be a no-op — or the
        // journal would record a change every time the server came up.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        seed(&mut w);
        assert_eq!(upgrade_builtin(&mut w), 0);
    }
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;

    fn world() -> World {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed(&mut w);
        w
    }

    #[test]
    fn a_new_world_has_the_six() {
        let w = world();
        assert_eq!(
            names(&w),
            vec!["admin", "builder", "god", "guest", "player", "wizard"]
        );
    }

    #[test]
    fn seeding_twice_changes_nothing() {
        let mut w = world();
        let before = all(&w).len();
        assert_eq!(seed(&mut w), 0, "existing profiles were replaced");
        assert_eq!(all(&w).len(), before);
    }

    #[test]
    fn seeding_adds_a_profile_a_world_was_made_without() {
        let mut w = world();
        // As if `guest` had been added to the server after this world was made.
        w.set_attr_internal(Dbref::MASTER, "_PROFILE_GUEST", "").unwrap();
        assert!(get(&w, "guest").is_none());
        assert_eq!(seed(&mut w), 1);
        assert!(get(&w, "guest").is_some());
    }

    #[test]
    fn profiles_survive_a_round_trip_through_the_world() {
        let w = world();
        let guest = get(&w, "guest").expect("no guest profile");
        assert_eq!(guest.priority, 10);
        assert!(guest.commands.allows("say"));
        assert!(!guest.commands.allows("@dig"));
        assert_eq!(guest.write, Scope::Own);
    }

    #[test]
    fn the_building_profiles_may_write_scripts() {
        let w = world();
        for name in ["player", "builder", "wizard"] {
            let p = get(&w, name).unwrap();
            assert!(p.commands.allows("@program"), "{name} cannot write a script");
            assert!(p.commands.allows("@check"), "{name} cannot check a script");
        }
        // A guest may not, having nothing to write one on.
        assert!(!get(&w, "guest").unwrap().commands.allows("@program"));
    }

    #[test]
    fn a_name_is_matched_however_it_is_capitalized() {
        let w = world();
        assert!(get(&w, "GUEST").is_some());
        assert!(get(&w, " Guest ").is_some());
        assert!(get(&w, "gUeSt").is_some());
    }

    #[test]
    fn god_is_bound_by_nothing_and_admin_is_bound_by_god() {
        let w = world();
        let god = get(&w, "god").unwrap();
        assert_eq!(god.write, Scope::Everything);
        assert_eq!(god.delete, Scope::Everything);

        // An admin who could rewrite God could make themselves God.
        let admin = get(&w, "admin").unwrap();
        assert_eq!(admin.write, Scope::NotGods);
        assert_eq!(admin.delete, Scope::NotGods);
        assert!(matches!(admin.commands, Commands::All));
    }

    #[test]
    fn a_guest_may_talk_and_move_and_nothing_else() {
        let w = world();
        let guest = get(&w, "guest").unwrap();
        for allowed in ["say", "pose", "north", "look", "home", "who"] {
            assert!(guest.commands.allows(allowed), "{allowed} was refused");
        }
        for refused in ["@dig", "@create", "@destroy", "page", "whisper"] {
            assert!(!guest.commands.allows(refused), "{refused} was allowed");
        }
        // A guest may change what they own, like anyone — but with no way to
        // create anything, they own nothing for that to apply to.
        assert_eq!(guest.write, Scope::Own);
        assert!(!guest.commands.allows("@create"));
    }

    #[test]
    fn command_names_are_matched_case_insensitively() {
        let commands = Commands::only(["say", "@dig"]);
        assert!(commands.allows("SAY"));
        assert!(commands.allows("@DIG"));
        assert!(!commands.allows("@destroy"));
        assert!(Commands::All.allows("anything at all"));
    }

    #[test]
    fn a_wider_reach_wins_when_profiles_are_combined() {
        // Rights are the union, so adding a profile only ever grants.
        assert_eq!(Scope::Own.widest(Scope::Everything), Scope::Everything);
        assert_eq!(Scope::Nothing.widest(Scope::Own), Scope::Own);
        assert_eq!(Scope::NotGods.widest(Scope::Own), Scope::NotGods);
        assert_eq!(Scope::Everything.widest(Scope::NotGods), Scope::Everything);
    }

    #[test]
    fn assignment_round_trips() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        assign(&mut w, alice, &["builder".into(), "player".into()]).unwrap();

        let held: Vec<String> = assigned(&w, alice).into_iter().map(|p| p.name).collect();
        assert_eq!(held, vec!["builder", "player"]);
    }

    #[test]
    fn assignment_is_tidied_and_deduplicated() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        assign(
            &mut w,
            alice,
            &["Player".into(), "  player ".into(), "builder".into()],
        )
        .unwrap();
        assert_eq!(assigned_names(&w, alice), vec!["builder", "player"]);
    }

    #[test]
    fn granting_keeps_what_was_already_held() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        assign(&mut w, alice, &["player".into()]).unwrap();

        let added = grant(&mut w, alice, &["builder".into()]).unwrap();
        assert_eq!(added, vec!["builder"]);
        assert_eq!(assigned_names(&w, alice), vec!["builder", "player"]);

        // Again, and the second time is nothing to do rather than an error.
        let added = grant(&mut w, alice, &["builder".into(), "Builder".into()]).unwrap();
        assert!(added.is_empty());
        assert_eq!(assigned_names(&w, alice), vec!["builder", "player"]);
    }

    #[test]
    fn granting_something_that_is_not_a_profile_writes_nothing() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        // Refused whole: the real name beside it is not written either, or a
        // typo in one word would half-do what was asked.
        let err = grant(&mut w, alice, &["builder".into(), "archmage".into()]).unwrap_err();
        assert!(err.contains("no profile called"), "{err}");
        assert_eq!(assigned_names(&w, alice), vec!["player"]);
    }

    #[test]
    fn revoking_leaves_everything_it_was_not_asked_about() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        assign(&mut w, alice, &["builder".into(), "guest".into(), "player".into()]).unwrap();

        let taken = revoke(&mut w, alice, &["guest".into()]).unwrap();
        assert_eq!(taken, vec!["guest"]);
        assert_eq!(assigned_names(&w, alice), vec!["builder", "player"]);

        // Something not held is not an error, and takes nothing with it.
        let taken = revoke(&mut w, alice, &["guest".into()]).unwrap();
        assert!(taken.is_empty());
        assert_eq!(assigned_names(&w, alice), vec!["builder", "player"]);
    }

    #[test]
    fn a_name_left_behind_by_a_deleted_profile_blocks_nothing_and_can_be_swept_up() {
        // `remove` does not go looking for the people holding it, so the name
        // stays. Validating the whole list on every grant would mean one
        // deleted profile stopped somebody being granted anything ever again.
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        put(&mut w, &Profile::empty("courier")).unwrap();
        assign(&mut w, alice, &["courier".into(), "player".into()]).unwrap();
        remove(&mut w, "courier").unwrap();

        grant(&mut w, alice, &["builder".into()]).unwrap();
        assert_eq!(assigned_names(&w, alice), vec!["builder", "courier", "player"]);

        let taken = revoke(&mut w, alice, &["courier".into()]).unwrap();
        assert_eq!(taken, vec!["courier"]);
        assert_eq!(assigned_names(&w, alice), vec!["builder", "player"]);
    }

    #[test]
    fn a_profile_that_does_not_exist_cannot_be_assigned() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        // A new character already holds `player`, from the attribute registry's
        // default, so the check is that a refused assignment changes nothing.
        assert_eq!(assigned_names(&w, alice), vec!["player"]);
        let err = assign(&mut w, alice, &["archmage".into()]).unwrap_err();
        assert!(err.contains("no profile called"), "{err}");
        assert_eq!(assigned_names(&w, alice), vec!["player"]);
    }

    #[test]
    fn a_deleted_profile_grants_nothing_to_its_holders() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        put(&mut w, &Profile::empty("courier")).unwrap();
        assign(&mut w, alice, &["courier".into(), "player".into()]).unwrap();

        remove(&mut w, "courier").unwrap();
        // The name is still written on her, but it grants nothing.
        assert_eq!(assigned_names(&w, alice), vec!["courier", "player"]);
        let held: Vec<String> = assigned(&w, alice).into_iter().map(|p| p.name).collect();
        assert_eq!(held, vec!["player"]);
    }

    #[test]
    fn the_builtin_profiles_cannot_be_removed() {
        let mut w = world();
        for name in ["god", "admin", "wizard", "builder", "player", "guest"] {
            assert!(remove(&mut w, name).is_err(), "{name} was removable");
            assert!(get(&w, name).is_some());
        }
    }

    #[test]
    fn a_new_character_is_an_ordinary_player() {
        // From the attribute registry's default, so nobody is ever created
        // without any profile at all.
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        assert_eq!(assigned_names(&w, alice), vec!["player"]);
        let held: Vec<String> = assigned(&w, alice).into_iter().map(|p| p.name).collect();
        assert_eq!(held, vec!["player"]);
    }

    #[test]
    fn god_holds_the_god_profile_from_the_start() {
        let w = world();
        assert_eq!(assigned_names(&w, Dbref::GOD), vec!["god"]);
    }

    #[test]
    fn profiles_are_not_writable_by_a_player() {
        let mut w = world();
        // They live in the reserved namespace, so no command can reach them.
        assert!(
            w.set_attr(Dbref::MASTER, "_PROFILE_GUEST", "{}", Dbref::GOD)
                .is_err()
        );
        assert!(w.set_attr(Dbref::GOD, ASSIGNMENT_ATTR, "god", Dbref::GOD).is_err());
    }

    // ---- Host patterns ----

    #[test]
    fn a_star_matches_anything() {
        assert!(matches_host("*", "example.com"));
        assert!(matches_host("*", "10.0.0.1"));
    }

    #[test]
    fn a_subdomain_pattern_covers_the_domain_itself() {
        assert!(matches_host("*.example.com", "api.example.com"));
        assert!(matches_host("*.example.com", "deep.api.example.com"));
        assert!(matches_host("*.example.com", "example.com"));
        // And nothing that merely ends with the same letters.
        assert!(!matches_host("*.example.com", "notexample.com"));
        assert!(!matches_host("*.example.com", "example.com.evil.net"));
    }

    #[test]
    fn an_exact_pattern_matches_only_itself() {
        assert!(matches_host("example.com", "EXAMPLE.COM"));
        assert!(!matches_host("example.com", "api.example.com"));
    }

    #[test]
    fn scripts_reach_only_where_their_profile_allows() {
        let w = world();
        assert!(get(&w, "god").unwrap().may_reach("anywhere.example"));
        // Everyone else starts with nowhere, until God says otherwise.
        assert!(!get(&w, "player").unwrap().may_reach("example.com"));
        assert!(!get(&w, "wizard").unwrap().may_reach("example.com"));
    }

    #[test]
    fn a_denied_host_cannot_be_allowed_back_in() {
        // A blacklist that an allow entry could override would not be one.
        let mut profile = Profile::empty("restricted");
        profile.login_allow = vec!["*".into()];
        profile.login_deny = vec!["10.0.0.5".into()];
        assert!(profile.admits("10.0.0.9"));
        assert!(!profile.admits("10.0.0.5"));
    }

    #[test]
    fn an_empty_allow_list_admits_anyone_not_denied() {
        let profile = Profile::empty("open");
        assert!(profile.admits("anywhere"));
    }

    #[test]
    fn an_allow_list_admits_only_what_is_on_it() {
        let mut profile = Profile::empty("closed");
        profile.login_allow = vec!["*.trusted.net".into()];
        assert!(profile.admits("host.trusted.net"));
        assert!(!profile.admits("host.elsewhere.net"));
    }

    #[test]
    fn a_profile_serializes_the_same_way_every_time() {
        // Otherwise writing an unchanged profile would record a change and the
        // journal would fill with phantom edits.
        let profile = builtin().into_iter().find(|p| p.name == "wizard").unwrap();
        let once = serde_json::to_string(&profile).unwrap();
        let twice = serde_json::to_string(&profile).unwrap();
        assert_eq!(once, twice);
        let back: Profile = serde_json::from_str(&once).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), once);
    }
}
