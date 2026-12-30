//! Which key does what.
//!
//! Four things the text window does that somebody might want on a different
//! key, and a place to say so. Not a keyboard editor: the page has a handful of
//! shortcuts rather than a command language, and a screen for rebinding four
//! keys would be more machinery than the thing it configures.
//!
//! What is deliberately *not* here is Enter. Sending a line is the one
//! shortcut nobody rebinds, every chat window on earth agrees about it, and a
//! character who bound it to something unreachable would have no way left to
//! type the command that put it back.
//!
//! Nor are Ctrl+P, Ctrl+N and Ctrl+U, which the typing box answers to the way
//! a shell does. A binding here is one key with no modifier on it, and those
//! are fixed for the same reason a shell's are: everybody's fingers already
//! know them.
//!
//! A binding is the name the browser gives a key — `ArrowUp`, `End`,
//! `Escape`, `F2`, `a` — because that is what the page compares against, and
//! translating between two spellings of a key is a table that would be wrong
//! for somebody's keyboard layout. The server keeps the string and does not
//! pretend to understand it.

use crate::db::object::Dbref;
use crate::db::world::World;

/// Where a character's bindings are kept.
pub const ATTR: &str = "_KEYS";

/// The most a binding may be, so the attribute cannot be filled with a novel.
const LONGEST: usize = 24;

/// One thing the window can be asked to do.
pub struct Action {
    /// What it is called, in the attribute and in `@bind`.
    pub name: &'static str,
    /// The key it is on until somebody says otherwise.
    pub default: &'static str,
    /// What it does, for `@bind` with nothing after it.
    pub doc: &'static str,
}

/// Everything that can be bound.
///
/// Short on purpose. Each of these is a single key doing a single thing, with
/// nothing else depending on which key it is — which is what makes rebinding
/// one safe to do without a screen full of warnings.
pub const ACTIONS: &[Action] = &[
    Action {
        name: "history-back",
        default: "ArrowUp",
        doc: "the command before this one",
    },
    Action {
        name: "history-forward",
        default: "ArrowDown",
        doc: "the command after it",
    },
    Action {
        name: "catch-up",
        default: "End",
        doc: "jump to the newest line when the window has stopped following",
    },
    Action {
        name: "focus-input",
        default: "Escape",
        doc: "put the cursor back in the typing box from anywhere",
    },
];

/// The action of that name, if there is one.
pub fn action(name: &str) -> Option<&'static Action> {
    let wanted = name.trim().to_lowercase();
    ACTIONS.iter().find(|a| a.name == wanted)
}

/// What every key does for this character: the defaults, with theirs on top.
///
/// Always complete. The page is handed the whole set rather than the changes,
/// so it never has to hold a second copy of the defaults to fill the gaps with
/// — and the day one of the defaults changes, it changes in one place.
pub fn bindings(world: &World, who: Dbref) -> Vec<(&'static str, String)> {
    let theirs = world.attr_value(who, ATTR).unwrap_or_default();
    ACTIONS
        .iter()
        .map(|action| {
            let bound = theirs
                .split_whitespace()
                .filter_map(|pair| pair.split_once('='))
                .find(|(name, _)| *name == action.name)
                .map(|(_, key)| key.to_string());
            (action.name, bound.unwrap_or_else(|| action.default.to_string()))
        })
        .collect()
}

/// Put one action on a key, or back on its own with an empty `key`.
///
/// Refuses a key already spoken for, because the alternative is one keystroke
/// doing two things and no way to tell which from looking at the list. The
/// answer to wanting a swap is to clear one of them first, which is two
/// commands and an obvious story rather than one command and a silent winner.
pub fn bind(world: &mut World, who: Dbref, name: &str, key: &str) -> Result<String, String> {
    let action = action(name).ok_or_else(|| {
        let names: Vec<&str> = ACTIONS.iter().map(|a| a.name).collect();
        format!(
            "There is nothing called \"{name}\" to bind. There is {}.",
            names.join(", ")
        )
    })?;
    let key = key.trim();

    if !key.is_empty() {
        if key.len() > LONGEST || key.contains(char::is_whitespace) || key.contains('=') {
            return Err(format!("\"{key}\" is not the name of a key."));
        }
        if let Some((taken, _)) = bindings(world, who)
            .into_iter()
            .find(|(other, bound)| *other != action.name && bound == key)
        {
            return Err(format!("{key} is already {taken}."));
        }
    }

    let mut kept: Vec<String> = world
        .attr_value(who, ATTR)
        .unwrap_or_default()
        .split_whitespace()
        .filter(|pair| !pair.starts_with(&format!("{}=", action.name)))
        .map(str::to_string)
        .collect();
    if !key.is_empty() && key != action.default {
        kept.push(format!("{}={key}", action.name));
    }
    kept.sort();

    world
        .set_attr_internal(who, ATTR, kept.join(" "))
        .map_err(|e| e.to_string())?;

    if key.is_empty() {
        return Ok(format!(
            "{} is back on {}.",
            action.name, action.default
        ));
    }
    Ok(format!("{} is on {key} now.", action.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;

    fn scene() -> (World, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        (w, alice)
    }

    #[test]
    fn everybody_starts_on_the_defaults() {
        let (w, alice) = scene();
        let bound = bindings(&w, alice);
        assert_eq!(bound.len(), ACTIONS.len());
        for (name, key) in bound {
            let action = action(name).expect("an action with no name");
            assert_eq!(key, action.default, "{name} did not start where it should");
        }
    }

    #[test]
    fn the_page_is_always_handed_the_whole_set() {
        // Defaults and overrides together, so the page never has to keep a
        // second copy of the defaults to fill the gaps with.
        let (mut w, alice) = scene();
        bind(&mut w, alice, "catch-up", "F2").unwrap();
        let bound = bindings(&w, alice);
        assert_eq!(bound.len(), ACTIONS.len());
        assert_eq!(
            bound.iter().find(|(n, _)| *n == "catch-up").unwrap().1,
            "F2"
        );
        assert_eq!(
            bound.iter().find(|(n, _)| *n == "history-back").unwrap().1,
            "ArrowUp"
        );
    }

    #[test]
    fn a_binding_can_be_put_back() {
        let (mut w, alice) = scene();
        bind(&mut w, alice, "catch-up", "F2").unwrap();
        let said = bind(&mut w, alice, "catch-up", "").unwrap();
        assert!(said.contains("End"), "{said}");
        assert_eq!(
            bindings(&w, alice)
                .iter()
                .find(|(n, _)| *n == "catch-up")
                .unwrap()
                .1,
            "End"
        );
        // And nothing is left behind in the attribute to grow for ever.
        assert_eq!(w.attr_value(alice, ATTR).unwrap_or_default(), "");
    }

    #[test]
    fn binding_something_to_its_own_default_writes_nothing_down() {
        // Otherwise every character would accumulate a line saying the key is
        // where it already was, and the day a default changed they would all
        // be pinned to the old one.
        let (mut w, alice) = scene();
        bind(&mut w, alice, "catch-up", "End").unwrap();
        assert_eq!(w.attr_value(alice, ATTR).unwrap_or_default(), "");
    }

    #[test]
    fn a_key_already_spoken_for_is_refused() {
        // One keystroke doing two things is a list nobody can read, and the
        // page would have to pick a winner with nothing to pick on.
        let (mut w, alice) = scene();
        let refused = bind(&mut w, alice, "catch-up", "ArrowUp").unwrap_err();
        assert!(refused.contains("history-back"), "{refused}");
        // And the one that was already there is untouched.
        assert_eq!(
            bindings(&w, alice)
                .iter()
                .find(|(n, _)| *n == "catch-up")
                .unwrap()
                .1,
            "End"
        );
    }

    #[test]
    fn a_key_may_be_rebound_to_what_it_already_is() {
        // The clash check must not count the action against itself, or putting
        // a key back where it is would be refused as a conflict with itself.
        let (mut w, alice) = scene();
        bind(&mut w, alice, "catch-up", "F2").unwrap();
        assert!(bind(&mut w, alice, "catch-up", "F2").is_ok());
    }

    #[test]
    fn nonsense_is_refused_rather_than_stored() {
        let (mut w, alice) = scene();
        assert!(bind(&mut w, alice, "fly", "F2").is_err());
        assert!(bind(&mut w, alice, "catch-up", "a key with spaces").is_err());
        assert!(bind(&mut w, alice, "catch-up", &"F".repeat(99)).is_err());
        assert!(bind(&mut w, alice, "catch-up", "a=b").is_err());
        assert_eq!(w.attr_value(alice, ATTR).unwrap_or_default(), "");
    }

    #[test]
    fn a_player_cannot_write_their_own_bindings_by_hand() {
        // `_KEYS` is in the reserved namespace like everything else the server
        // keeps, so it arrives through `bind` or not at all — which is what
        // makes the clash check something that cannot be walked around.
        let (mut w, alice) = scene();
        assert!(w.set_attr(alice, ATTR, "catch-up=ArrowUp", Dbref::GOD).is_err());
    }

    #[test]
    fn sending_a_line_is_not_on_the_list() {
        // Bound to an unreachable key, it would take away the means of typing
        // the command that put it back.
        assert!(action("send").is_none());
        assert!(!ACTIONS.iter().any(|a| a.default == "Enter"));
    }
}
