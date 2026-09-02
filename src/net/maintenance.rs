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

    let body = serde_json::json!({
        "dbref": target.as_i64(),
        "name": object.name,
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
