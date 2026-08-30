//! What changed, and what it was before.
//!
//! Every mutation the world accepts is recorded here, carrying **both** the
//! old and the new value. The after-image is what a standby needs to catch up;
//! the before-image is what makes a change undoable, and undoable changes are
//! the whole of the requirement to roll the world backwards to any moment.
//!
//! Records are produced at the level of the world's own primitives, not at the
//! level of commands. Destroying a room therefore does not record one large
//! "room destroyed" event: it records each person sent home, each door removed
//! and finally the room itself. Replaying that forward rebuilds it exactly, and
//! unwinding it in reverse puts everyone back where they were standing.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::object::{Attr, Dbref, FlagSet, Object};

/// A log sequence number: a strictly increasing id for one change.
///
/// Gaps in this sequence are how a standby knows it has missed something.
pub type Lsn = u64;

/// One change to the world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub lsn: Lsn,
    #[serde(with = "time::serde::rfc3339")]
    pub ts: OffsetDateTime,
    /// Who caused it. `#-1` for changes the server made on its own behalf.
    pub actor: Dbref,
    pub op: Op,
}

impl ChangeRecord {
    /// The object this change is about. Consumed by the restore tool in 4.5.
    #[allow(dead_code)]
    pub fn target(&self) -> Dbref {
        self.op.target()
    }
}

/// The change itself, with everything needed to redo or undo it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// The whole object is kept rather than just its name and type, so replay
    /// reproduces it exactly — including its creation time, which recreating
    /// it from scratch would not.
    Create { id: Dbref, object: Box<Object> },
    Destroy { id: Dbref, object: Box<Object> },
    Move { id: Dbref, before: Dbref, after: Dbref },
    /// `after` is `None` when the attribute was removed rather than changed.
    SetAttr {
        id: Dbref,
        name: String,
        before: Option<Attr>,
        after: Option<Attr>,
    },
    SetName { id: Dbref, before: String, after: String },
    SetAliases {
        id: Dbref,
        before: Vec<String>,
        after: Vec<String>,
    },
    SetOwner { id: Dbref, before: Dbref, after: Dbref },
    SetHome { id: Dbref, before: Dbref, after: Dbref },
    SetDestination { id: Dbref, before: Dbref, after: Dbref },
    SetFlags { id: Dbref, before: FlagSet, after: FlagSet },
}

/// Read by the journal writer in 4.2 and the restore tool in 4.5.
#[allow(dead_code)]
impl Op {
    pub fn target(&self) -> Dbref {
        match self {
            Op::Create { id, .. }
            | Op::Destroy { id, .. }
            | Op::Move { id, .. }
            | Op::SetAttr { id, .. }
            | Op::SetName { id, .. }
            | Op::SetAliases { id, .. }
            | Op::SetOwner { id, .. }
            | Op::SetHome { id, .. }
            | Op::SetDestination { id, .. }
            | Op::SetFlags { id, .. } => *id,
        }
    }

    /// A short description, for logs and for the restore tool's output.
    pub fn describe(&self) -> String {
        match self {
            Op::Create { id, object } => format!("create {id} {}", object.otype),
            Op::Destroy { id, object } => format!("destroy {id} {}", object.name),
            Op::Move { id, before, after } => format!("move {id} {before} -> {after}"),
            Op::SetAttr { id, name, after, .. } => match after {
                Some(_) => format!("set {id}/{name}"),
                None => format!("clear {id}/{name}"),
            },
            Op::SetName { id, after, .. } => format!("name {id} = {after}"),
            Op::SetAliases { id, .. } => format!("aliases {id}"),
            Op::SetOwner { id, after, .. } => format!("owner {id} = {after}"),
            Op::SetHome { id, after, .. } => format!("home {id} = {after}"),
            Op::SetDestination { id, after, .. } => format!("link {id} -> {after}"),
            Op::SetFlags { id, after, .. } => format!("flags {id} = {after}"),
        }
    }

    /// True when this change did nothing.
    ///
    /// Setting a value to what it already was is not worth a journal record,
    /// and filtering those out here keeps every writer from having to check.
    pub fn is_noop(&self) -> bool {
        match self {
            Op::Move { before, after, .. } => before == after,
            Op::SetAttr { before, after, .. } => before == after,
            Op::SetName { before, after, .. } => before == after,
            Op::SetAliases { before, after, .. } => before == after,
            Op::SetOwner { before, after, .. }
            | Op::SetHome { before, after, .. }
            | Op::SetDestination { before, after, .. } => before == after,
            Op::SetFlags { before, after, .. } => before == after,
            Op::Create { .. } | Op::Destroy { .. } => false,
        }
    }

    /// The change that undoes this one.
    ///
    /// Reverting is expressed as another `Op` rather than as a separate code
    /// path, so forward replay and backward rewind run through exactly the same
    /// application logic and cannot disagree about what a change means.
    pub fn inverse(&self) -> Op {
        match self {
            Op::Create { id, object } => Op::Destroy {
                id: *id,
                object: object.clone(),
            },
            Op::Destroy { id, object } => Op::Create {
                id: *id,
                object: object.clone(),
            },
            Op::Move { id, before, after } => Op::Move {
                id: *id,
                before: *after,
                after: *before,
            },
            Op::SetAttr {
                id,
                name,
                before,
                after,
            } => Op::SetAttr {
                id: *id,
                name: name.clone(),
                before: after.clone(),
                after: before.clone(),
            },
            Op::SetName { id, before, after } => Op::SetName {
                id: *id,
                before: after.clone(),
                after: before.clone(),
            },
            Op::SetAliases { id, before, after } => Op::SetAliases {
                id: *id,
                before: after.clone(),
                after: before.clone(),
            },
            Op::SetOwner { id, before, after } => Op::SetOwner {
                id: *id,
                before: *after,
                after: *before,
            },
            Op::SetHome { id, before, after } => Op::SetHome {
                id: *id,
                before: *after,
                after: *before,
            },
            Op::SetDestination { id, before, after } => Op::SetDestination {
                id: *id,
                before: *after,
                after: *before,
            },
            Op::SetFlags { id, before, after } => Op::SetFlags {
                id: *id,
                before: *after,
                after: *before,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::object::ObjType;

    fn thing() -> Box<Object> {
        Box::new(Object::new(Dbref(7), ObjType::Thing, "Lamp", Dbref::GOD))
    }

    #[test]
    fn every_op_names_its_target() {
        let ops = [
            Op::Create { id: Dbref(7), object: thing() },
            Op::Destroy { id: Dbref(7), object: thing() },
            Op::Move { id: Dbref(7), before: Dbref(1), after: Dbref(2) },
            Op::SetAttr { id: Dbref(7), name: "DESC".into(), before: None, after: None },
            Op::SetName { id: Dbref(7), before: "a".into(), after: "b".into() },
            Op::SetAliases { id: Dbref(7), before: vec![], after: vec![] },
            Op::SetOwner { id: Dbref(7), before: Dbref(1), after: Dbref(2) },
            Op::SetHome { id: Dbref(7), before: Dbref(1), after: Dbref(2) },
            Op::SetDestination { id: Dbref(7), before: Dbref(1), after: Dbref(2) },
            Op::SetFlags { id: Dbref(7), before: FlagSet::EMPTY, after: FlagSet(1) },
        ];
        for op in &ops {
            assert_eq!(op.target(), Dbref(7), "{op:?}");
            assert!(!op.describe().is_empty());
        }
    }

    #[test]
    fn inverting_twice_returns_the_original() {
        // This is what lets a rewind be replayed forward again.
        let ops = [
            Op::Create { id: Dbref(7), object: thing() },
            Op::Move { id: Dbref(7), before: Dbref(1), after: Dbref(2) },
            Op::SetName { id: Dbref(7), before: "a".into(), after: "b".into() },
            Op::SetFlags { id: Dbref(7), before: FlagSet::EMPTY, after: FlagSet(3) },
            Op::SetAttr {
                id: Dbref(7),
                name: "DESC".into(),
                before: Some(Attr::new("old", Dbref::GOD)),
                after: Some(Attr::new("new", Dbref::GOD)),
            },
        ];
        for op in &ops {
            assert_eq!(&op.inverse().inverse(), op, "{op:?}");
        }
    }

    #[test]
    fn creating_and_destroying_invert_each_other() {
        let create = Op::Create { id: Dbref(7), object: thing() };
        assert!(matches!(create.inverse(), Op::Destroy { .. }));
        assert!(matches!(create.inverse().inverse(), Op::Create { .. }));
    }

    #[test]
    fn setting_an_attribute_inverts_to_the_value_it_had() {
        let op = Op::SetAttr {
            id: Dbref(7),
            name: "DESC".into(),
            before: None,
            after: Some(Attr::new("mossy", Dbref::GOD)),
        };
        // Undoing a first-time set removes the attribute again.
        match op.inverse() {
            Op::SetAttr { before, after, .. } => {
                assert_eq!(before, Some(Attr::new("mossy", Dbref::GOD)));
                assert_eq!(after, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_change_that_changes_nothing_is_recognized() {
        assert!(Op::Move { id: Dbref(7), before: Dbref(1), after: Dbref(1) }.is_noop());
        assert!(!Op::Move { id: Dbref(7), before: Dbref(1), after: Dbref(2) }.is_noop());
        assert!(
            Op::SetName { id: Dbref(7), before: "a".into(), after: "a".into() }.is_noop()
        );
        // Creating and destroying always count, even of an identical object.
        assert!(!Op::Create { id: Dbref(7), object: thing() }.is_noop());
        assert!(!Op::Destroy { id: Dbref(7), object: thing() }.is_noop());
    }

    #[test]
    fn a_record_round_trips_through_json() {
        // The journal is written as JSON, one record per line, so this is the
        // format the standby will actually read.
        let record = ChangeRecord {
            lsn: 42,
            ts: OffsetDateTime::UNIX_EPOCH,
            actor: Dbref::GOD,
            op: Op::SetAttr {
                id: Dbref(7),
                name: "DESC".into(),
                before: Some(Attr::new("old", Dbref::GOD)),
                after: Some(Attr::new("new", Dbref::GOD)),
            },
        };
        let encoded = serde_json::to_string(&record).unwrap();
        assert!(encoded.contains(r#""op":"set_attr""#), "{encoded}");
        assert_eq!(serde_json::from_str::<ChangeRecord>(&encoded).unwrap(), record);
    }

    #[test]
    fn a_whole_object_survives_the_round_trip() {
        let mut object = Object::new(Dbref(7), ObjType::Room, "Hall", Dbref::GOD);
        object.attrs.insert("DESC".into(), Attr::new("stone", Dbref::GOD));
        object.flags.set("DARK").unwrap();

        let record = ChangeRecord {
            lsn: 1,
            ts: OffsetDateTime::UNIX_EPOCH,
            actor: Dbref::GOD,
            op: Op::Destroy { id: Dbref(7), object: Box::new(object.clone()) },
        };
        let back: ChangeRecord =
            serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
        match back.op {
            // Recreating from a name and type would lose the creation time and
            // everything set since; keeping the object whole does not.
            Op::Destroy { object: restored, .. } => assert_eq!(*restored, object),
            other => panic!("{other:?}"),
        }
    }
}
