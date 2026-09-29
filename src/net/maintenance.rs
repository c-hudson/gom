//! Reading and replacing an object's script from outside the world.
//!
//! For maintenance on a server that is running: a script long enough to be
//! worth keeping in a file is a script nobody wants to retype a line at a time
//! at a prompt, and taking the server down to edit the database is not an
//! answer when people are connected to it.
//!
//! Two things, deliberately apart:
//!
//! * [`describe`] says who an object *is* — its name, its owner, what kind of
//!   thing it is, and what script it has now. Nothing is changed by asking.
//! * [`program`] replaces the script.
//!
//! They are two calls because looking is not changing. A dbref is four
//! characters and the difference between the right object and somebody else's
//! is one of them, so the way to be sure is to look first — and a tool that
//! could only write would give nobody the chance.
//!
//! Neither invents a permission. `describe` asks exactly what looking at an
//! object asks, and `program` exactly what `@program` asks — the same
//! `perm::can` in the same process that holds the world, so a rule cannot come
//! out differently depending on which door somebody used.

use crate::db::object::Dbref;
use crate::ipc::protocol::Reply;
use crate::lang::script;
use crate::net::Hub;
use crate::perm;

/// Who an object is, for somebody deciding whether to write to it.
pub fn describe(hub: &Hub, viewer: Dbref, target: Dbref) -> Reply {
    let Some(object) = hub.world.get(target) else {
        return Reply::NotFound;
    };
    if !perm::can(&hub.world, viewer, target, perm::Access::Read) {
        return Reply::Refused {
            message: format!("You cannot look at {target}."),
        };
    }

    let source = script::source_of(&hub.world, target).unwrap_or_default();
    let owner = hub
        .world
        .get(object.owner)
        .map_or_else(String::new, |o| o.name.clone());
    // Whether they may *write* it is said here rather than found out by
    // trying: somebody checking an object before they overwrite it wants to
    // know that the write will be allowed, not to discover it afterwards.
    let mine = perm::can(&hub.world, viewer, target, perm::Access::Write);

    // What it has, so somebody can see there is a DESC before replacing it —
    // and so a name typed with a typo shows up as a new attribute rather than
    // as a change that quietly went somewhere else. Sizes only: an object may
    // carry a great deal of text and this is a summary, not a dump.
    let mut attributes: Vec<serde_json::Value> = object
        .attrs
        .iter()
        .filter(|(name, attr)| {
            !attr.flags.is_internal()
                && !crate::db::object::is_reserved_attr_name(name)
                && !crate::db::attr::is_lock_attr(name)
        })
        .map(|(name, attr)| {
            serde_json::json!({
                "name": name,
                "bytes": attr.value.len(),
                "lines": if attr.value.is_empty() { 0 } else { attr.value.lines().count() },
            })
        })
        .collect();
    attributes.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));

    let body = serde_json::json!({
        "dbref": target.as_i64(),
        "name": object.name,
        "attributes": attributes,
        "kind": object.otype.name(),
        "owner": owner,
        "owner_dbref": object.owner.as_i64(),
        "aliases": object.aliases,
        "script_bytes": source.len(),
        "script_lines": if source.is_empty() { 0 } else { source.lines().count() },
        "may_change": mine,
    });
    Reply::Uploaded {
        body: body.to_string(),
    }
}

/// One attribute's value, in full.
///
/// The other half of looking before writing: a summary says an object *has* a
/// DESC, and this says what it is — which is what somebody wants before they
/// replace it, and what they want to keep if they are only changing part of it.
pub fn read_attribute(hub: &Hub, viewer: Dbref, target: Dbref, name: &str) -> Reply {
    if hub.world.get(target).is_none() {
        return Reply::NotFound;
    }
    if !perm::can(&hub.world, viewer, target, perm::Access::Read) {
        return Reply::Refused {
            message: format!("You cannot look at {target}."),
        };
    }
    let canon = crate::db::object::canon_attr_name(name);
    // The reserved namespace is the server's own — login history, host
    // records, where a room sits on the grid. Not readable here for the same
    // reason it is not writable: it is not anybody's business but the
    // server's, and a tool that showed it would be a way around that.
    if crate::db::object::is_reserved_attr_name(&canon) {
        return Reply::Refused {
            message: format!("{canon} belongs to the server."),
        };
    }

    let Some(value) = hub.world.attr_value(target, &canon) else {
        return Reply::Refused {
            message: format!("There is no {canon} on {target}."),
        };
    };
    let body = serde_json::json!({
        "dbref": target.as_i64(),
        "name": canon,
        "value": value,
        "bytes": value.len(),
    });
    Reply::Uploaded {
        body: body.to_string(),
    }
}

/// Set one attribute, with the rules `@set` applies.
///
/// Those rules are not restated here — `World::set_attr` validates against the
/// attribute registry and refuses the reserved namespace, and that is the same
/// call the command makes. A number outside its range, a setting that does not
/// apply to this kind of thing, a name beginning with an underscore: all
/// refused, and refused for the same reason and with the same words, whichever
/// way somebody asked.
///
/// An empty value clears, which for a registered attribute means putting it
/// back to its default rather than making it vanish — again, what `@set` does.
pub fn set_attribute(hub: &mut Hub, who: Dbref, target: Dbref, name: &str, value: &str) -> Reply {
    if hub.world.get(target).is_none() {
        return Reply::NotFound;
    }
    if !perm::can(&hub.world, who, target, perm::Access::Write) {
        let object = hub
            .world
            .get(target)
            .map_or_else(|| target.to_string(), |o| o.name.clone());
        return Reply::Refused {
            message: format!("You do not control {object}."),
        };
    }

    let canon = crate::db::object::canon_attr_name(name);
    if canon.is_empty() {
        return Reply::Refused {
            message: "Which attribute?".to_string(),
        };
    }
    // A script written through here would go round the compile check that
    // `program` makes, which is the one thing standing between a running
    // server and a script that fails on somebody else's click.
    if canon == script::ATTR {
        return Reply::Refused {
            message: format!("Use `gom program` for {canon}, so it is checked before it is written."),
        };
    }

    // So the change log says who did it. `set_attr` takes `who` to decide
    // whether they *may*; the actor is a separate thing, and is what the
    // journal records.
    hub.world.set_actor(who);
    let result = if value.is_empty() {
        hub.world.clear_attr(target, &canon)
    } else {
        hub.world.set_attr(target, &canon, value, who)
    };
    if let Err(e) = result {
        return Reply::Refused {
            message: e.to_string(),
        };
    }

    let body = serde_json::json!({
        "dbref": target.as_i64(),
        "name": canon,
        "bytes": value.len(),
        "cleared": value.is_empty(),
    });
    Reply::Uploaded {
        body: body.to_string(),
    }
}

/// Replace an object's script.
///
/// Refused rather than half-written when the script does not compile. A server
/// people are connected to is the worst place to leave a broken script: it
/// fails later, on somebody else's click, as a line in a log nobody is
/// reading. The one already there goes on working until a replacement is known
/// to be readable.
pub fn program(hub: &mut Hub, who: Dbref, target: Dbref, source: &str) -> Reply {
    if hub.world.get(target).is_none() {
        return Reply::NotFound;
    }
    if !perm::can(&hub.world, who, target, perm::Access::Write) {
        let name = hub
            .world
            .get(target)
            .map_or_else(|| target.to_string(), |o| o.name.clone());
        return Reply::Refused {
            message: format!("You do not control {name}."),
        };
    }
    if let Some(fault) = crate::lang::compiler::check(source) {
        return Reply::Refused {
            message: format!("Line {}: {}", fault.line, fault.message),
        };
    }

    hub.world.set_actor(who);
    if let Err(e) = hub.world.set_attr(target, script::ATTR, source, who) {
        return Reply::Refused {
            message: e.to_string(),
        };
    }
    // Nothing to invalidate: the compiled-script cache keeps the source it
    // was built from and recompiles when it no longer matches, so the next
    // thing to fire this object gets the new program.

    let name = hub
        .world
        .get(target)
        .map_or_else(String::new, |o| o.name.clone());
    let body = serde_json::json!({
        "dbref": target.as_i64(),
        "name": name,
        "lines": if source.trim().is_empty() { 0 } else { source.lines().count() },
        "bytes": source.len(),
    });
    Reply::Uploaded {
        body: body.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;
    use crate::db::world::World;

    fn scene() -> (Hub, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let mut h = Hub::new(w);
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        let lamp = h.world.create(ObjType::Thing, "Brass Lamp", ada).unwrap();
        h.world.move_to(lamp, Dbref::LIMBO).unwrap();
        (h, ada, lamp)
    }

    fn json(reply: Reply) -> serde_json::Value {
        match reply {
            Reply::Uploaded { body } => serde_json::from_str(&body).expect("JSON"),
            other => panic!("expected an answer, got {other:?}"),
        }
    }

    #[test]
    fn looking_says_who_an_object_is() {
        // The whole point of it: a dbref is four characters, and this is how
        // somebody about to write to one finds out whether it is the one they
        // meant.
        let (h, ada, lamp) = scene();
        let about = json(describe(&h, ada, lamp));
        assert_eq!(about["dbref"], lamp.as_i64());
        assert_eq!(about["name"], "Brass Lamp");
        assert_eq!(about["kind"], "thing");
        assert_eq!(about["owner"], "Ada");
        assert_eq!(about["may_change"], true);
    }

    #[test]
    fn looking_says_whether_the_write_will_be_allowed() {
        // Rather than leaving somebody to find out by trying it.
        let (mut h, ada, _lamp) = scene();
        let theirs = h.world.create(ObjType::Thing, "Not Hers", Dbref::GOD).unwrap();
        let about = json(describe(&h, ada, theirs));
        assert_eq!(about["may_change"], false);
    }

    #[test]
    fn looking_changes_nothing() {
        let (h, ada, lamp) = scene();
        let before = h.world.attr_value(lamp, "SCRIPT").unwrap_or_default().to_string();
        let _ = describe(&h, ada, lamp);
        assert_eq!(h.world.attr_value(lamp, "SCRIPT").unwrap_or_default(), before);
    }

    #[test]
    fn a_script_can_be_replaced_whole() {
        let (mut h, ada, lamp) = scene();
        let source = "on double_click\n  tell the actor \"hello\"\nend double_click";
        let done = json(program(&mut h, ada, lamp, source));
        assert_eq!(done["lines"], 3);
        assert_eq!(h.world.attr_value(lamp, "SCRIPT").unwrap_or_default(), source);
    }

    #[test]
    fn somebody_who_does_not_control_it_is_refused() {
        // The same rule `@program` asks, asked in the same place. A second
        // door into the database must not be a second set of rules.
        let (mut h, ada, _lamp) = scene();
        let theirs = h.world.create(ObjType::Thing, "Not Hers", Dbref::GOD).unwrap();
        h.world
            .set_attr_internal(theirs, "SCRIPT", "on arrive\n  say \"mine\"\nend arrive")
            .unwrap();

        let reply = program(&mut h, ada, theirs, "on arrive\n  say \"yours\"\nend arrive");
        assert!(
            matches!(&reply, Reply::Refused { message } if message.contains("do not control")),
            "{reply:?}"
        );
        assert!(
            h.world.attr_value(theirs, "SCRIPT").unwrap_or_default().contains("mine"),
            "the script was written despite the refusal"
        );
    }

    #[test]
    fn a_script_that_does_not_compile_is_refused_rather_than_written() {
        // A server people are connected to is the worst place to leave a
        // broken script: it fails later, on somebody else's click, as a line
        // in a log nobody is reading.
        let (mut h, ada, lamp) = scene();
        let good = "on arrive\n  say \"here\"\nend arrive";
        program(&mut h, ada, lamp, good);

        let reply = program(&mut h, ada, lamp, "on arrive\n  repeat with i = 1 to\nend arrive");
        assert!(
            matches!(&reply, Reply::Refused { message } if message.contains("Line 2")),
            "{reply:?}"
        );
        assert_eq!(
            h.world.attr_value(lamp, "SCRIPT").unwrap_or_default(),
            good,
            "the working script was replaced by one that does not compile"
        );
    }

    #[test]
    fn an_attribute_can_be_read_and_written() {
        let (mut h, ada, lamp) = scene();
        let done = json(set_attribute(&mut h, ada, lamp, "desc", "It is dented."));
        // The name is canonical however it was typed, as `@set` makes it.
        assert_eq!(done["name"], "DESC");
        let got = json(read_attribute(&h, ada, lamp, "DESC"));
        assert_eq!(got["value"], "It is dented.");
    }

    #[test]
    fn looking_lists_what_an_object_carries() {
        // So a name typed with a typo shows up as a new attribute rather than
        // as a change that quietly went somewhere else.
        let (mut h, ada, lamp) = scene();
        set_attribute(&mut h, ada, lamp, "DESC", "It is dented.");
        let about = json(describe(&h, ada, lamp));
        let names: Vec<String> = about["attributes"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|a| a["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"DESC".to_string()), "{names:?}");
        // In an order somebody can find something in.
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn setting_applies_the_rules_the_command_applies() {
        // Not restated here — the same `World::set_attr` the command calls —
        // so a value refused at a prompt is refused here for the same reason
        // and with the same words.
        let (mut h, ada, lamp) = scene();
        let too_big = set_attribute(&mut h, ada, lamp, "ZOOM", "9999");
        assert!(
            matches!(&too_big, Reply::Refused { message } if message.contains("between")),
            "{too_big:?}"
        );
        let wrong_kind = set_attribute(&mut h, ada, lamp, "THEME", "aqua");
        assert!(
            matches!(&wrong_kind, Reply::Refused { message } if message.contains("does not apply")),
            "{wrong_kind:?}"
        );
    }

    #[test]
    fn the_servers_own_namespace_is_not_reachable_either_way() {
        // Login history, host records, where a room sits on the grid: not
        // anybody's business but the server's, and a tool that could read or
        // write them would be a way around that.
        let (mut h, ada, lamp) = scene();
        h.world.set_attr_internal(lamp, "_SECRET", "hidden").unwrap();
        assert!(matches!(read_attribute(&h, ada, lamp, "_SECRET"), Reply::Refused { .. }));
        assert!(matches!(set_attribute(&mut h, ada, lamp, "_SECRET", "mine"), Reply::Refused { .. }));
        assert_eq!(h.world.attr_value(lamp, "_SECRET").unwrap_or_default(), "hidden");
        // And it is not listed, so it cannot be read that way either.
        let about = json(describe(&h, ada, lamp));
        let listed = about["attributes"].to_string();
        assert!(!listed.contains("_SECRET"), "{listed}");
    }

    #[test]
    fn a_script_has_to_go_through_the_compiler() {
        // Setting SCRIPT as an attribute would go round the check that stands
        // between a running server and a script that fails on somebody else's
        // click.
        let (mut h, ada, lamp) = scene();
        let reply = set_attribute(&mut h, ada, lamp, "SCRIPT", "rubbish");
        assert!(
            matches!(&reply, Reply::Refused { message } if message.contains("gom program")),
            "{reply:?}"
        );
        assert!(h.world.attr_value(lamp, "SCRIPT").unwrap_or_default().is_empty());
    }

    #[test]
    fn an_empty_value_clears_rather_than_writing_an_empty_one() {
        // Which for a registered attribute means putting it back to its
        // default — again, what `@set` does.
        let (mut h, ada, lamp) = scene();
        set_attribute(&mut h, ada, lamp, "ZOOM", "220");
        assert_eq!(h.world.attr_value(lamp, "ZOOM").unwrap_or_default(), "220");
        let done = json(set_attribute(&mut h, ada, lamp, "ZOOM", ""));
        assert_eq!(done["cleared"], true);
        assert_eq!(h.world.attr_value(lamp, "ZOOM").unwrap_or_default(), "100");
    }

    #[test]
    fn somebody_who_does_not_control_it_cannot_set_anything_either() {
        let (mut h, ada, _lamp) = scene();
        let theirs = h.world.create(ObjType::Thing, "Not Hers", Dbref::GOD).unwrap();
        h.world.set_attr_internal(theirs, "DESC", "Mine.").unwrap();
        let reply = set_attribute(&mut h, ada, theirs, "DESC", "Yours.");
        assert!(
            matches!(&reply, Reply::Refused { message } if message.contains("do not control")),
            "{reply:?}"
        );
        assert_eq!(h.world.attr_value(theirs, "DESC").unwrap_or_default(), "Mine.");
    }

    #[test]
    fn an_object_that_is_not_there_is_not_there() {
        let (mut h, ada, _lamp) = scene();
        let nowhere = Dbref::new(9999);
        assert!(matches!(describe(&h, ada, nowhere), Reply::NotFound));
        assert!(matches!(program(&mut h, ada, nowhere, "on arrive\nend arrive"), Reply::NotFound));
    }

    #[test]
    fn the_new_script_is_what_runs_next() {
        // The compiled-script cache keeps the source it was built from, so
        // there is nothing to invalidate — but that is a property worth
        // holding on to rather than assuming.
        let (mut h, ada, lamp) = scene();
        let mut scripts = crate::lang::script::Scripts::new();
        program(&mut h, ada, lamp, "on arrive\n  say \"first\"\nend arrive");
        let first = scripts.program(&h.world, lamp).unwrap().unwrap();
        assert!(first.handler(crate::lang::ast::HandlerKind::On, "arrive").is_some());

        program(&mut h, ada, lamp, "on leave\n  say \"second\"\nend leave");
        let second = scripts.program(&h.world, lamp).unwrap().unwrap();
        assert!(
            second.handler(crate::lang::ast::HandlerKind::On, "leave").is_some(),
            "the old program was served after the script changed"
        );
        assert!(second.handler(crate::lang::ast::HandlerKind::On, "arrive").is_none());
    }
}
