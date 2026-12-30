//! Scripts attached to objects, and the events that set them off.
//!
//! A script lives in an object's `SCRIPT` attribute, so it is journalled,
//! snapshotted and restored like everything else a builder writes. It is
//! compiled when it is needed and the result kept, because compiling the same
//! unchanged text on every arrival would be work done for nothing.

use std::collections::HashMap;
use std::sync::Arc;

use crate::db::object::Dbref;
use crate::db::world::World;
use crate::lang::ast::HandlerKind;
use crate::lang::bytecode::Program;
use crate::lang::compiler;
use crate::lang::sched::{Pid, Scheduler, SpawnError};
use crate::lang::value::Value;
use crate::lang::vm::Vm;
use crate::perm;

/// The attribute a script lives in.
pub const ATTR: &str = "SCRIPT";

/// The source on an object, if it has any.
pub fn source_of(world: &World, object: Dbref) -> Option<String> {
    let source = world.attr_value(object, ATTR)?;
    (!source.trim().is_empty()).then(|| source.to_string())
}

/// Compiled scripts, kept until their source changes.
///
/// Keyed by object *and* by the source itself, so editing a script takes effect
/// at once and there is no way to be left running yesterday's version.
#[derive(Default)]
pub struct Scripts {
    compiled: HashMap<Dbref, (String, Arc<Program>)>,
}

impl Scripts {
    pub fn new() -> Self {
        Scripts::default()
    }

    /// The compiled program for an object, compiling it if need be.
    pub fn program(&mut self, world: &World, object: Dbref) -> Option<Result<Arc<Program>, String>> {
        // Compared where it lives rather than copied out: this runs for every
        // object in earshot of every word nobody built in answers, and the
        // cache being up to date is the ordinary case.
        let source = world.attr_value(object, ATTR)?;
        if source.trim().is_empty() {
            return None;
        }

        if let Some((cached_source, program)) = self.compiled.get(&object)
            && cached_source == source
        {
            return Some(Ok(Arc::clone(program)));
        }

        match compiler::build(source) {
            Ok(program) => {
                let program = Arc::new(program);
                self.compiled
                    .insert(object, (source.to_string(), Arc::clone(&program)));
                Some(Ok(program))
            }
            Err(e) => {
                // A script that will not compile is forgotten rather than kept,
                // so fixing it and trying again does not hit a stale failure.
                self.compiled.remove(&object);
                Some(Err(e))
            }
        }
    }

    /// Forget what was compiled for an object.
    pub fn forget(&mut self, object: Dbref) {
        self.compiled.remove(&object);
    }

    pub fn len(&self) -> usize {
        self.compiled.len()
    }

    pub fn is_empty(&self) -> bool {
        self.compiled.is_empty()
    }
}

/// What happened when an event was offered to an object.
#[derive(Debug, Clone, PartialEq)]
pub enum Fired {
    /// A script was set going.
    Started(Pid),
    /// The object has no script, or none that answers to this event.
    Nothing,
    /// The script will not compile.
    Broken(String),
    /// The object already has as many scripts running as it may.
    TooBusy,
}

/// Offer an event to one object.
///
/// The priority comes from the **owner's** profile, not the actor's: a script
/// is its owner's work however it was set off, and should cost them their own
/// share of the machine rather than someone else's.
#[allow(clippy::too_many_arguments)]
pub fn fire(
    world: &World,
    scripts: &mut Scripts,
    scheduler: &mut Scheduler,
    object: Dbref,
    actor: Dbref,
    origin: Option<u64>,
    event: &str,
    arguments: &[Value],
) -> Fired {
    let Some(result) = scripts.program(world, object) else {
        return Fired::Nothing;
    };
    let program = match result {
        Ok(program) => program,
        Err(e) => return Fired::Broken(e),
    };
    if program.handler(HandlerKind::On, event).is_none() {
        return Fired::Nothing;
    }

    let owner = world.get(object).map_or(Dbref::NOTHING, |o| o.owner);
    let priority = perm::priority(world, owner);
    let Some(vm) = Vm::start(
        program,
        HandlerKind::On,
        event,
        arguments,
        scheduler.limits(priority),
    ) else {
        return Fired::Nothing;
    };

    match scheduler.spawn(object, owner, actor, origin, event, priority, vm) {
        Ok(pid) => Fired::Started(pid),
        Err(SpawnError::TooManyQueued { .. }) => Fired::TooBusy,
        Err(SpawnError::NoSuchHandler) => Fired::Nothing,
    }
}

/// Offer an event to everything in a room, and to the room itself.
///
/// `except` keeps an event from being offered back to whoever caused it, which
/// is what stops a talking object from hearing itself and answering forever.
// Eight, and clippy would prefer seven. The three at the front are the world
// and the two things that run scripts in it, which travel together everywhere
// in this module; the rest are genuinely separate facts about one event.
// Bundling them would hide which is which at the call site, and getting the
// actor wrong is precisely the mistake that cost an afternoon here already.
#[allow(clippy::too_many_arguments)]
pub fn fire_in_room(
    world: &World,
    scripts: &mut Scripts,
    scheduler: &mut Scheduler,
    room: Dbref,
    actor: Dbref,
    except: &[Dbref],
    origin: Option<u64>,
    event: &str,
    arguments: &[Value],
) -> Vec<(Dbref, Fired)> {
    let mut targets: Vec<Dbref> = world.get(room).map_or_else(Vec::new, |r| r.contents.clone());
    targets.push(room);

    targets
        .into_iter()
        .filter(|id| !except.contains(id))
        .map(|id| (id, fire(world, scripts, scheduler, id, actor, origin, event, arguments)))
        .filter(|(_, outcome)| *outcome != Fired::Nothing)
        .collect()
}

/// The events the world sets off by itself.
pub const EVENTS: &[&str] = &[
    "arrive",
    "leave",
    "say_heard",
    "double_click",
    "panel_action",
    "panel_open",
    "connect",
    "disconnect",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;

    fn scene() -> (World, Dbref, Dbref) {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut world);
        let alice = world.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut world, alice, &["builder".into()]).unwrap();
        world.move_to(alice, Dbref::LIMBO).unwrap();
        let lamp = world.create(ObjType::Thing, "Lamp", alice).unwrap();
        world.move_to(lamp, Dbref::LIMBO).unwrap();
        (world, lamp, alice)
    }

    fn program(world: &mut World, object: Dbref, source: &str) {
        world.set_attr(object, ATTR, source, Dbref::GOD).unwrap();
    }

    #[test]
    fn an_object_with_no_script_has_nothing_to_fire() {
        let (world, lamp, _) = scene();
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        assert_eq!(
            fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]),
            Fired::Nothing
        );
        assert!(sched.is_empty());
    }

    #[test]
    fn a_script_without_a_handler_for_the_event_does_nothing() {
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on leave\n say \"bye\"\nend leave");
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        assert_eq!(
            fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]),
            Fired::Nothing
        );
    }

    #[test]
    fn a_matching_handler_is_set_going() {
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n say \"hello\"\nend arrive");
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();

        assert!(matches!(
            fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]),
            Fired::Started(_)
        ));
        assert_eq!(sched.len(), 1);
    }

    #[test]
    fn an_event_is_matched_without_regard_to_case() {
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on ARRIVE\n say \"hello\"\nend");
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        assert!(matches!(
            fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]),
            Fired::Started(_)
        ));
    }

    #[test]
    fn a_broken_script_says_what_is_wrong_rather_than_failing_silently() {
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n put 5 count\nend arrive");
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();

        match fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]) {
            Fired::Broken(e) => assert!(e.contains("into"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert!(sched.is_empty());
    }

    #[test]
    fn a_script_is_compiled_once_and_kept() {
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n say \"hello\"\nend arrive");
        let mut scripts = Scripts::new();

        let first = scripts.program(&world, lamp).unwrap().unwrap();
        let second = scripts.program(&world, lamp).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &second), "it was compiled twice");
        assert_eq!(scripts.len(), 1);
    }

    #[test]
    fn editing_a_script_takes_effect_at_once() {
        // Or a builder would be left running yesterday's version.
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n say \"first\"\nend arrive");
        let mut scripts = Scripts::new();
        let first = scripts.program(&world, lamp).unwrap().unwrap();

        program(&mut world, lamp, "on arrive\n say \"second\"\nend arrive");
        let second = scripts.program(&world, lamp).unwrap().unwrap();
        assert!(!Arc::ptr_eq(&first, &second), "the old version was reused");
    }

    #[test]
    fn a_script_that_will_not_compile_is_not_remembered_as_broken() {
        // So fixing it and trying again does not hit a stale failure.
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n put 5 count\nend arrive");
        let mut scripts = Scripts::new();
        assert!(scripts.program(&world, lamp).unwrap().is_err());
        assert!(scripts.is_empty());

        program(&mut world, lamp, "on arrive\n say \"fixed\"\nend arrive");
        assert!(scripts.program(&world, lamp).unwrap().is_ok());
    }

    #[test]
    fn a_scripts_priority_comes_from_its_owner() {
        // A script is its owner's work however it was set off, and should cost
        // them their own share of the machine rather than someone else's.
        let (mut world, lamp, alice) = scene();
        crate::perm::profile::assign(&mut world, alice, &["guest".into()]).unwrap();
        program(&mut world, lamp, "on arrive\n say \"hello\"\nend arrive");

        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        let Fired::Started(pid) = fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[])
        else {
            panic!("it should have started");
        };
        // A guest's priority is the slowest there is.
        assert_eq!(sched.get(pid).unwrap().priority, 10);
    }

    #[test]
    fn an_events_arguments_reach_the_handler() {
        let (mut world, lamp, alice) = scene();
        program(&mut world, lamp, "on arrive who\n say who\nend arrive");
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        assert!(matches!(
            fire(
                &world,
                &mut scripts,
                &mut sched,
                lamp,
                alice,
                None,
                "arrive",
                &[Value::Object(alice)]
            ),
            Fired::Started(_)
        ));
    }

    #[test]
    fn an_object_that_is_already_busy_is_not_given_more() {
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n repeat\n say \"x\"\n end repeat\nend arrive");
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::new(crate::lang::sched::TickLimits {
            per_object: 1,
            ..Default::default()
        });

        assert!(matches!(
            fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]),
            Fired::Started(_)
        ));
        assert_eq!(
            fire(&world, &mut scripts, &mut sched, lamp, Dbref::NOTHING, None, "arrive", &[]),
            Fired::TooBusy
        );
    }

    #[test]
    fn an_event_reaches_everything_in_a_room() {
        let (mut world, lamp, alice) = scene();
        let bell = world.create(ObjType::Thing, "Bell", alice).unwrap();
        world.move_to(bell, Dbref::LIMBO).unwrap();
        program(&mut world, lamp, "on say_heard\n say \"the lamp flickers\"\nend");
        program(&mut world, bell, "on say_heard\n say \"the bell rings\"\nend");

        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        let fired = fire_in_room(
            &world,
            &mut scripts,
            &mut sched,
            Dbref::LIMBO,
            Dbref::NOTHING,
            &[],
            None,
            "say_heard",
            &[],
        );
        assert_eq!(fired.len(), 2);
        assert_eq!(sched.len(), 2);
    }

    #[test]
    fn whoever_caused_an_event_is_not_offered_it() {
        // Or a talking object would hear itself and answer forever.
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on say_heard\n say \"I heard that\"\nend");

        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        let fired = fire_in_room(
            &world,
            &mut scripts,
            &mut sched,
            Dbref::LIMBO,
            Dbref::NOTHING,
            &[lamp],
            None,
            "say_heard",
            &[],
        );
        assert!(fired.is_empty());
        assert!(sched.is_empty());
    }

    #[test]
    fn the_room_itself_can_answer_an_event() {
        let (mut world, _, _) = scene();
        program(
            &mut world,
            Dbref::LIMBO,
            "on arrive\n say \"the walls shift\"\nend",
        );
        let mut scripts = Scripts::new();
        let mut sched = Scheduler::default();
        let fired = fire_in_room(
            &world,
            &mut scripts,
            &mut sched,
            Dbref::LIMBO,
            Dbref::NOTHING,
            &[],
            None,
            "arrive",
            &[],
        );
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].0, Dbref::LIMBO);
    }

    #[test]
    fn a_script_is_stored_where_it_can_be_saved_and_restored() {
        // In an ordinary attribute, so it travels with the world.
        let (mut world, lamp, _) = scene();
        program(&mut world, lamp, "on arrive\n say \"hello\"\nend arrive");
        assert!(source_of(&world, lamp).unwrap().contains("on arrive"));

        let encoded = serde_json::to_string(world.get(lamp).unwrap()).unwrap();
        assert!(encoded.contains("SCRIPT"), "a script must be saved with its object");
    }
}
