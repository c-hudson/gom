//! The profile editor's half of the world.
//!
//! Two permissions, and the difference between them is the whole design.
//!
//! **Seeing** is a command permission like any other: whoever may run
//! `@profile` may open the editor and read every profile in it. That is a
//! useful thing to hand an administrator — knowing what a profile grants, and
//! being able to answer "why can that person do that", is most of
//! administration.
//!
//! **Changing** is God's, and stays God's. `src/cmd/admin.rs` says why, and the
//! reasoning holds: a profile that granted the power to edit profiles would be
//! a profile granting the power to grant itself anything, so the permission
//! would be God's by another name and the second name would be the dangerous
//! one, because it would look like less.
//!
//! One other rule follows from the first. Somebody who may only *see* is shown
//! every profile and everything each one grants — but under People they are
//! shown only themselves, and not by filtering a list that was gathered.
//! Whether anybody else holds a profile is not a stranger's business, so it is
//! never collected.

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde_json::json;

use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use crate::perm;
use crate::perm::profile::{self, Commands, Profile, Scope};

/// Whether this person may look at **every** profile there is.
pub fn may_see(world: &World, who: Dbref) -> bool {
    perm::may_run(world, who, "@profile")
}

/// The profiles this person may look at.
///
/// Everybody may read the ones they hold. What a profile grants you is a fact
/// about what *you* are allowed to do, and a server that refused to tell
/// somebody why they cannot use a command is keeping a secret from the one
/// person it is about — which is how "You are not allowed to look at profiles"
/// came to be the answer to somebody opening their own.
///
/// Seeing everybody else's is a different question, and stays where it was:
/// whoever may run `@profile`. Changing one is God's, and is asked in
/// [`apply`].
pub fn visible_to(world: &World, who: Dbref) -> Vec<Profile> {
    let every = profile::all(world);
    if may_see(world, who) {
        return every;
    }
    let held = profile::assigned_names(world, who);
    every.into_iter().filter(|p| held.contains(&p.name)).collect()
}

/// Whether this person may change anything in it.
///
/// God, and not a permission. See the note at the top of this file.
pub fn may_edit(who: Dbref) -> bool {
    who == Dbref::GOD
}

/// Everything one apply may change about one profile.
///
/// The **whole** desired state, not a list of differences. Every layer beneath
/// this replaces a profile rather than patching one — `Commands` is `All` or a
/// set, and there is no add-one-command anywhere — so a difference would have
/// to be turned back into a whole state before it could be written, and the
/// place to do that is the place that knows what the person was looking at.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, PartialEq)]
pub struct Change {
    /// `Commands::All` rather than a list.
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub commands: Vec<String>,
    /// Everybody who should hold it when this is done.
    #[serde(default)]
    pub holders: Vec<i64>,
    #[serde(default)]
    pub read: String,
    #[serde(default)]
    pub write: String,
    #[serde(default)]
    pub delete: String,
    /// Zero means "whatever it was", not "the fastest there is".
    ///
    /// A page with an empty box used to send the default itself, which was the
    /// number 5 written down in a second place. An absent field is now the
    /// absence of a choice, and the profile keeps the priority it had.
    #[serde(default)]
    pub priority: u8,
    #[serde(default)]
    pub hosts: String,
    #[serde(default)]
    pub allow: String,
    #[serde(default)]
    pub deny: String,
    #[serde(default)]
    pub make_characters: bool,
    #[serde(default)]
    pub description: String,
}

/// A scope by the name the page uses, or the one it already had.
fn scope_of(said: &str, unchanged: Scope) -> Scope {
    match said.trim().to_lowercase().as_str() {
        "nothing" => Scope::Nothing,
        "own" => Scope::Own,
        "not_gods" => Scope::NotGods,
        "everything" => Scope::Everything,
        // An unreadable value leaves the profile as it is. A window sending
        // nonsense is a bug in the window, and widening somebody's reach
        // because of one would be the worst possible way to find out.
        _ => unchanged,
    }
}

fn words(said: &str) -> Vec<String> {
    said.split_whitespace().map(str::to_string).collect()
}

/// Who holds what, in one pass.
///
/// The only existing way to ask this walks every object once per profile
/// (`show_profile`). A window listing seven profiles would do it seven times,
/// so this does it once and hands back a map.
pub fn holders(world: &World) -> HashMap<String, Vec<Dbref>> {
    let mut held: HashMap<String, Vec<Dbref>> = HashMap::new();
    for object in world.iter() {
        if object.otype != ObjType::Player {
            continue;
        }
        for name in profile::assigned_names(world, object.id) {
            held.entry(name).or_default().push(object.id);
        }
    }
    held
}

/// What the editor is looking at.
///
/// `chosen` is a request, not a promise: a name nobody recognises falls back to
/// the first profile there is, so a window opened on a profile somebody has
/// just deleted shows something rather than nothing.
pub fn event(world: &World, who: Dbref, chosen: &str) -> serde_json::Value {
    let editing = may_edit(who);
    let held = holders(world);
    // Only what this person may look at. A reader who is not an administrator
    // sees the profiles they hold and no others — not a filtered list with the
    // rest greyed out, but a list the rest were never in.
    let every = visible_to(world, who);

    let picked = profile::canon(chosen);
    let profile = every
        .iter()
        .find(|p| p.name == picked)
        .or_else(|| every.first());

    let listed: Vec<serde_json::Value> = every
        .iter()
        .map(|p| {
            json!({
                "name": p.name,
                "built_in": profile::is_builtin(&p.name),
                // How many hold it — but only when that is this person's
                // business. Otherwise whether *they* do, which is a fact about
                // themselves.
                "held": if editing {
                    held.get(&p.name).map_or(0, Vec::len)
                } else {
                    usize::from(profile::assigned_names(world, who).contains(&p.name))
                },
            })
        })
        .collect();

    let mut answer = json!({
        "type": "profiles",
        "mine": editing,
        "profiles": listed,
        "chosen": profile.map(|p| p.name.clone()).unwrap_or_default(),
        // The reaches a profile can be given, each with the words for it. The
        // page used to hold this list, which meant holding this enum's own
        // serialised spelling.
        "scopes": crate::perm::profile::SCOPES
            .iter()
            .map(|(value, words)| json!({ "value": value, "words": words }))
            .collect::<Vec<_>>(),
    });

    if let Some(p) = profile {
        let granted: BTreeSet<&str> = match &p.commands {
            Commands::All => BTreeSet::new(),
            Commands::Only(set) => set.iter().map(String::as_str).collect(),
        };
        // Every command there is, with the line of help the table already
        // carries. Canonical names only — `may_run` matches those and never an
        // alias, so offering an alias would offer something that grants nothing.
        let commands: Vec<serde_json::Value> = crate::cmd::commands()
            .iter()
            .map(|command| {
                json!({
                    "name": command.name,
                    "help": command.help,
                    "granted": matches!(p.commands, Commands::All)
                        || granted.contains(command.name),
                })
            })
            .collect();

        // A profile can list a name the editor never shows: an alias, which
        // grants nothing because `may_run` only ever checks canonical names
        // (the shipped `guest` lists a dozen of them), or a command that has
        // since been removed. Neither is offered as a row, so neither can be
        // ticked — and a window that quietly dropped what it would not show
        // would delete them on the first save. They are reported, and `apply`
        // keeps them.
        let mut known: BTreeSet<&str> = BTreeSet::new();
        for command in crate::cmd::commands() {
            known.insert(command.name);
            known.extend(command.aliases.iter().copied());
        }
        let stale: Vec<&str> = granted
            .iter()
            .copied()
            .filter(|name| !known.contains(name))
            .collect();

        answer["all"] = matches!(p.commands, Commands::All).into();
        answer["commands"] = commands.into();
        answer["stale"] = stale.into();
        answer["settings"] = json!({
            "description": p.description,
            "read": scope_name(p.read),
            "write": scope_name(p.write),
            "delete": scope_name(p.delete),
            "priority": p.priority,
            "hosts": p.net_hosts.join(" "),
            "allow": p.login_allow.join(" "),
            "deny": p.login_deny.join(" "),
            "make_characters": p.can_create_character,
            "built_in": profile::is_builtin(&p.name),
        });
        answer["people"] = people(world, who, &p.name, &held, editing).into();
    }
    answer
}

/// The People tab.
///
/// For somebody who may edit, everybody. For anybody else, themselves — and
/// only themselves, gathered rather than filtered. A list that was collected
/// and then trimmed is a list that was collected.
fn people(
    world: &World,
    who: Dbref,
    name: &str,
    held: &HashMap<String, Vec<Dbref>>,
    editing: bool,
) -> Vec<serde_json::Value> {
    let holds = |id: Dbref| held.get(name).is_some_and(|list| list.contains(&id));
    let one = |id: Dbref| {
        world.get(id).map(|object| {
            json!({
                "dbref": id.as_i64(),
                "name": object.name,
                "holds": holds(id),
            })
        })
    };
    if !editing {
        return one(who).into_iter().collect();
    }
    let mut all: Vec<Dbref> = world
        .iter()
        .filter(|o| o.otype == ObjType::Player)
        .map(|o| o.id)
        .collect();
    all.sort();
    all.into_iter().filter_map(one).collect()
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Nothing => "nothing",
        Scope::Own => "own",
        Scope::NotGods => "not_gods",
        Scope::Everything => "everything",
    }
}

/// Write one profile, and the list of who holds it.
///
/// The only thing in this file that changes anything, and it refuses anybody
/// but God. Everything before it is reading.
pub fn apply(world: &mut World, who: Dbref, name: &str, change: &Change) -> Result<String, String> {
    if !may_edit(who) {
        return Err("Only God may change a profile.".to_string());
    }
    let picked = profile::canon(name);
    let Some(had) = profile::get(world, &picked) else {
        return Err(format!("There is no profile called \"{picked}\"."));
    };

    let after = Profile {
        name: had.name.clone(),
        description: if change.description.trim().is_empty() {
            had.description.clone()
        } else {
            change.description.trim().to_string()
        },
        commands: if change.all {
            Commands::All
        } else {
            // What was ticked, plus whatever was in the set that the editor
            // never showed. An editor that lists eighty commands must not
            // silently delete an eighty-first it never put on screen — and
            // there are such names: the shipped profiles list aliases, which
            // grant nothing and are nobody's to lose by accident.
            let shown: BTreeSet<&str> = crate::cmd::commands().iter().map(|c| c.name).collect();
            let kept = match &had.commands {
                Commands::All => Vec::new(),
                Commands::Only(set) => set
                    .iter()
                    .filter(|name| !shown.contains(name.as_str()))
                    .cloned()
                    .collect(),
            };
            Commands::only(
                change
                    .commands
                    .iter()
                    .map(|c| c.to_lowercase())
                    .chain(kept),
            )
        },
        read: scope_of(&change.read, had.read),
        write: scope_of(&change.write, had.write),
        delete: scope_of(&change.delete, had.delete),
        // Clamped rather than refused. The page holds it to the same range, so
        // anything outside it is a bug rather than a choice, and a profile that
        // would not save because of one would be a profile nobody could fix.
        // Nothing at all keeps what it had, which is what an empty box means.
        priority: if change.priority == 0 {
            had.priority
        } else {
            change.priority.clamp(1, 10)
        },
        net_hosts: words(&change.hosts),
        can_create_character: change.make_characters,
        login_allow: words(&change.allow),
        login_deny: words(&change.deny),
    };

    let changed = after != had;
    if changed {
        world.set_actor(who);
        profile::put(world, &after)?;
    }

    // Who holds it. Worked out against what is held now, so only the people
    // whose list actually changes are written to.
    let wanted: BTreeSet<Dbref> = change.holders.iter().map(|d| Dbref::new(*d)).collect();
    let held = holders(world);
    let before: BTreeSet<Dbref> = held.get(&picked).cloned().unwrap_or_default().into_iter().collect();

    let mut moved = 0usize;
    for id in wanted.union(&before) {
        let should = wanted.contains(id);
        if should == before.contains(id) {
            continue;
        }
        // Only players hold profiles, and a name that has since stopped being
        // one is not an error worth failing the whole apply over.
        if world.get(*id).map(|o| o.otype) != Some(ObjType::Player) {
            continue;
        }
        let mut names = profile::assigned_names(world, *id);
        names.retain(|n| n != &picked);
        if should {
            names.push(picked.clone());
        }
        world.set_actor(who);
        profile::assign(world, *id, &names)?;
        moved += 1;
    }

    Ok(match (changed, moved) {
        (false, 0) => format!("Nothing about \"{picked}\" changed."),
        (true, 0) => format!("\"{picked}\" is changed."),
        (false, n) => format!("\"{picked}\" is now held by {n} more or fewer."),
        (true, n) => format!("\"{picked}\" is changed, and {n} character(s) with it."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;

    fn scene() -> (World, Dbref, Dbref) {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        profile::seed(&mut world);
        let ada = world.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        profile::assign(&mut world, ada, &["admin".to_string()]).unwrap();
        let bob = world.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        world.move_to(bob, Dbref::LIMBO).unwrap();
        (world, ada, bob)
    }

    #[test]
    fn an_admin_may_read_every_profile_and_change_none() {
        // The split the whole file is built around. Knowing what a profile
        // grants is most of administration; being able to grant yourself
        // anything is not.
        let (mut world, ada, _bob) = scene();
        assert!(may_see(&world, ada), "an admin cannot open it");
        assert!(!may_edit(ada), "an admin can change it");
        assert!(may_edit(Dbref::GOD));

        let seen = event(&world, ada, "wizard");
        assert_eq!(seen["mine"], false);
        // Everything is there to read, which is the point of letting them open
        // it at all.
        assert!(seen["profiles"].as_array().unwrap().len() >= 6);
        assert!(!seen["commands"].as_array().unwrap().is_empty());

        let refused = apply(&mut world, ada, "wizard", &Change::default());
        assert!(refused.is_err(), "an admin changed a profile");
        // And nothing moved.
        assert!(profile::get(&world, "wizard").is_some());
    }

    #[test]
    fn somebody_who_may_only_look_sees_only_themselves_under_people() {
        // Not filtered. Whether anybody else holds a profile is not a
        // stranger's business, so it is never gathered.
        let (world, ada, _bob) = scene();
        let seen = event(&world, ada, "admin");
        let listed = seen["people"].as_array().unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0]["dbref"], ada.as_i64());
        assert_eq!(listed[0]["holds"], true);

        // God sees the room.
        let all = event(&world, Dbref::GOD, "admin");
        assert!(all["people"].as_array().unwrap().len() > 1);
    }

    #[test]
    fn an_ordinary_player_cannot_open_it_at_all() {
        let (world, _ada, bob) = scene();
        assert!(!may_see(&world, bob), "a player may open the profile editor");
    }

    #[test]
    fn every_command_is_offered_by_its_canonical_name_and_no_alias() {
        // `may_run` matches the canonical name and never an alias, so offering
        // one would offer something that grants nothing.
        let (world, _ada, _bob) = scene();
        let seen = event(&world, Dbref::GOD, "guest");
        let offered: Vec<&str> = seen["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        for command in crate::cmd::commands() {
            assert!(offered.contains(&command.name), "{} is missing", command.name);
            for alias in command.aliases {
                assert!(!offered.contains(alias), "{alias} is offered as if it granted something");
            }
        }
    }

    #[test]
    fn a_profile_that_grants_everything_says_so_rather_than_ticking_everything() {
        let (world, _ada, _bob) = scene();
        let seen = event(&world, Dbref::GOD, "admin");
        assert_eq!(seen["all"], true);
        // And one that does not.
        let some = event(&world, Dbref::GOD, "guest");
        assert_eq!(some["all"], false);
        assert!(
            some["commands"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["granted"] == true)
        );
    }

    #[test]
    fn an_empty_priority_keeps_the_one_it_had() {
        // The page used to fill an empty box with the number 5, which is the
        // default written down in a second place — and a page that guessed
        // wrong would quietly re-rank a profile nobody meant to touch.
        let (mut world, _ada, _bob) = scene();
        let before = profile::get(&world, "builder").expect("a builder profile");
        let change = Change {
            all: false,
            commands: vec!["look".into()],
            holders: Vec::new(),
            read: String::new(),
            write: String::new(),
            delete: String::new(),
            priority: 0,
            hosts: String::new(),
            allow: String::new(),
            deny: String::new(),
            make_characters: before.can_create_character,
            description: String::new(),
        };
        apply(&mut world, Dbref::GOD, "builder", &change).expect("it should apply");
        let after = profile::get(&world, "builder").expect("still there");
        assert_eq!(after.priority, before.priority);

        // And a number that is there is still taken, and still clamped.
        let asked = Change { priority: 99, ..change };
        apply(&mut world, Dbref::GOD, "builder", &asked).expect("it should apply");
        assert_eq!(profile::get(&world, "builder").unwrap().priority, 10);
    }

    #[test]
    fn applying_changes_the_commands_the_scopes_and_the_holders_at_once() {
        let (mut world, ada, bob) = scene();
        let change = Change {
            all: false,
            commands: vec!["look".into(), "say".into()],
            holders: vec![bob.as_i64()],
            read: "everything".into(),
            write: "not_gods".into(),
            delete: "own".into(),
            priority: 3,
            hosts: "*.example.org".into(),
            allow: String::new(),
            deny: String::new(),
            make_characters: true,
            description: "a courier".into(),
        };
        world.set_attr_internal(Dbref::MASTER, "_PROFILE_COURIER", "").unwrap();
        profile::put(&mut world, &Profile::empty("courier")).unwrap();
        apply(&mut world, Dbref::GOD, "courier", &change).unwrap();

        let after = profile::get(&world, "courier").expect("it went missing");
        assert!(after.commands.allows("look") && after.commands.allows("say"));
        assert!(!after.commands.allows("@dig"));
        assert_eq!(after.read, Scope::Everything);
        assert_eq!(after.write, Scope::NotGods);
        assert_eq!(after.priority, 3);
        assert_eq!(after.net_hosts, vec!["*.example.org".to_string()]);
        assert!(after.can_create_character);
        assert!(profile::assigned_names(&world, bob).contains(&"courier".to_string()));
        assert!(!profile::assigned_names(&world, ada).contains(&"courier".to_string()));
    }

    #[test]
    fn applying_the_same_thing_twice_writes_nothing_the_second_time() {
        // What makes an editor safe to press OK on. `Commands` is a sorted set
        // and serialises identically each time, so an unchanged profile really
        // is byte-identical and the journal records nothing.
        let (mut world, _ada, _bob) = scene();
        let seen = event(&world, Dbref::GOD, "guest");
        let settings = &seen["settings"];
        let granted: Vec<String> = seen["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["granted"] == true)
            .map(|c| c["name"].as_str().unwrap().to_string())
            .collect();
        let same = Change {
            all: false,
            commands: granted,
            holders: holders(&world).get("guest").cloned().unwrap_or_default()
                .iter().map(|d| d.as_i64()).collect(),
            read: settings["read"].as_str().unwrap().into(),
            write: settings["write"].as_str().unwrap().into(),
            delete: settings["delete"].as_str().unwrap().into(),
            priority: settings["priority"].as_u64().unwrap() as u8,
            hosts: settings["hosts"].as_str().unwrap().into(),
            allow: settings["allow"].as_str().unwrap().into(),
            deny: settings["deny"].as_str().unwrap().into(),
            make_characters: settings["make_characters"].as_bool().unwrap(),
            description: settings["description"].as_str().unwrap().into(),
        };
        let _ = world.take_pending();
        let said = apply(&mut world, Dbref::GOD, "guest", &same).unwrap();
        assert!(said.contains("Nothing"), "{said}");
        assert!(
            world.pending().is_empty(),
            "an unchanged profile was written anyway: {:?}",
            world.pending()
        );
    }

    #[test]
    fn a_scope_nobody_can_read_leaves_the_profile_alone() {
        // A window sending nonsense is a bug in the window, and widening
        // somebody's reach because of one would be the worst way to find out.
        assert_eq!(scope_of("everything", Scope::Own), Scope::Everything);
        assert_eq!(scope_of("nonsense", Scope::Own), Scope::Own);
        assert_eq!(scope_of("", Scope::NotGods), Scope::NotGods);
    }

    #[test]
    fn a_command_a_profile_lists_that_no_longer_exists_is_reported() {
        // Nothing validates a profile's set against the command table, and a
        // window that quietly dropped an unknown name would lose it on the
        // next save.
        let (mut world, _ada, _bob) = scene();
        let mut odd = Profile::empty("courier");
        odd.commands = Commands::only(["look".to_string(), "@teleportal".to_string()]);
        profile::put(&mut world, &odd).unwrap();
        let seen = event(&world, Dbref::GOD, "courier");
        let stale: Vec<&str> = seen["stale"].as_array().unwrap()
            .iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(stale, vec!["@teleportal"]);

        // An alias is not stale. It grants nothing, because `may_run` checks
        // canonical names only — but it is a name somebody wrote, and the
        // shipped `guest` profile is full of them.
        let guest = event(&world, Dbref::GOD, "guest");
        let none: Vec<&str> = guest["stale"].as_array().unwrap()
            .iter().map(|v| v.as_str().unwrap()).collect();
        assert!(none.is_empty(), "aliases reported as missing commands: {none:?}");
    }
}
