//! Tidying the world owes itself, done a little at a time.
//!
//! Destroying a room is cheap. Finding every reference to it is not: a dbref
//! can be written down anywhere — in a player's map, in an object's home — and
//! the only way to find all of them is to walk the whole store. At a million
//! objects that walk is a fraction of a second, and it would be spent holding
//! the one world lock, so it is a fraction of a second in which nobody on the
//! server can type. `destroy` did exactly that twice over and it was only ever
//! affordable because no world here has got large yet.
//!
//! So the tidying is written down instead of done. A **chore** says what is
//! owed and about which dbref; the sweep gives one chore a slice of a few
//! thousand objects, lets go of the world, and comes back. A slice is under a
//! couple of milliseconds, which is below the threshold at which somebody
//! typing notices anything at all — the same trade, and the same shape, as the
//! sliced walk the object explorer does in [`crate::net::explore`].
//!
//! ## Why the dbref is withheld
//!
//! The moment a dbref is freed it is the *first* one handed back out
//! ([`World::allocate`] pops a stack), so between destroying a room and
//! finishing the tidying there is a window in which the number means two
//! things at once. Somebody's map would show a room they had never walked into,
//! because the number they had visited now belongs to something else.
//!
//! A chore therefore carries the types its dbref must not be handed out as
//! until it is done. That is the chore's business and not this module's: what
//! is dangerous about a dead room's number is that it might become a room, and
//! nothing at all is wrong with it becoming a thing an hour earlier. A later
//! chore about a destroyed *player* will withhold `PLAYER` and say nothing
//! about rooms. Several chores may name one dbref; what binds is the union of
//! their masks, and the number is free again only when the last of them is
//! gone.
//!
//! ## Why the queue is an attribute
//!
//! Because a snapshot is a header line and one object per line
//! ([`super::snapshot`]) and there is nowhere in it for state that belongs to
//! the world rather than to an object. Everything that has ever needed to
//! survive a restart here is an internal `_` attribute on a bootstrap object —
//! the profile definitions live on the master room exactly this way. Writing an
//! attribute is [`Op::SetAttr`](super::change::Op), so the queue journals,
//! snapshots, replays, rewinds and reaches a standby follower without a line of
//! new code in any of them. A new `Op` variant would have needed all five
//! taught about it, and would have broken a standby running the old binary.
//!
//! ## Why the cursor is *not*
//!
//! The queue records what is owed; how far a sweep has got is kept in memory
//! and thrown away. A server that stops halfway through starts that chore again
//! from the top, which costs a tenth of a second and nothing else, because both
//! chores are idempotent. Persisting the cursor would mean a journal record
//! every couple of milliseconds for the duration of every sweep — paying
//! permanently to save something worth almost nothing.

use super::attr::{applies, type_bit};
use super::object::{Dbref, ObjType};
use super::visits;
use super::world::World;

/// Where the queue is kept: one attribute on the master room.
const ATTR: &str = "_CHORES";

/// How many objects one slice looks at before letting go of the world.
///
/// Smaller than the explorer's sixteen thousand, and for a reason rather than
/// out of caution: that walk matches a name, while a chore reads and sometimes
/// rewrites an attribute, which is the more expensive of the two by enough to
/// matter. Four thousand keeps a slice inside the couple of milliseconds that
/// is the whole point of slicing at all, and a million objects is then two
/// hundred and fifty slices — a moment in total, spent in pieces nobody waits
/// behind.
pub const SLICE: usize = 4_000;

/// What tidying is owed.
///
/// One variant per kind of dangling reference. They are deliberately narrow:
/// a chore that did several things at once could not be finished, or
/// withheld for, one thing at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Take a destroyed room out of every player's map.
    ForgetVisits,
    /// Send everything whose home was a destroyed room to the default home.
    Rehome,
}

impl Kind {
    /// The word written in the queue. Words rather than numbers, because the
    /// queue is a text attribute somebody may one day read with `@examine`.
    pub fn name(self) -> &'static str {
        match self {
            Kind::ForgetVisits => "forget-visits",
            Kind::Rehome => "rehome",
        }
    }

    fn parse(word: &str) -> Option<Kind> {
        match word {
            "forget-visits" => Some(Kind::ForgetVisits),
            "rehome" => Some(Kind::Rehome),
            _ => None,
        }
    }
}

/// One piece of tidying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chore {
    /// The dbref it is about — the one that was destroyed.
    pub about: Dbref,
    /// What is owed.
    pub kind: Kind,
    /// Types `about` must not be handed out as until this is done, as the
    /// bitmask [`super::attr::applies`] already uses for which types an
    /// attribute belongs to.
    pub withheld: u8,
}

impl Chore {
    /// One line of the queue: `12 forget-visits room`.
    fn line(&self) -> String {
        format!(
            "{} {} {}",
            self.about.as_i64(),
            self.kind.name(),
            mask_name(self.withheld)
        )
    }

    fn parse(line: &str) -> Option<Chore> {
        let mut words = line.split_whitespace();
        let about: Dbref = words.next()?.parse().ok()?;
        let kind = Kind::parse(words.next()?)?;
        let withheld = mask_from(words.next().unwrap_or("-"));
        Some(Chore {
            about,
            kind,
            withheld,
        })
    }
}

/// The types in a mask, as words, or `-` for none.
fn mask_name(mask: u8) -> String {
    let mut words = Vec::new();
    for (bit, word) in [
        (applies::ROOM, "room"),
        (applies::PLAYER, "player"),
        (applies::THING, "thing"),
        (applies::EXIT, "exit"),
    ] {
        if mask & bit != 0 {
            words.push(word);
        }
    }
    if words.is_empty() {
        return "-".to_string();
    }
    words.join(",")
}

fn mask_from(words: &str) -> u8 {
    let mut mask = 0;
    for word in words.split(',') {
        mask |= match word.trim() {
            "room" => applies::ROOM,
            "player" => applies::PLAYER,
            "thing" => applies::THING,
            "exit" => applies::EXIT,
            _ => 0,
        };
    }
    mask
}

/// Everything the world currently owes itself, oldest first.
///
/// A line that will not parse is dropped. Only this module writes the
/// attribute, so nothing should ever be in there that does not belong — but a
/// server that refused to start tidying because of one bad line would be
/// holding every dbref in the queue for ever.
pub fn chores(world: &World) -> Vec<Chore> {
    world
        .attr_value(Dbref::MASTER, ATTR)
        .unwrap_or_default()
        .lines()
        .filter_map(Chore::parse)
        .collect()
}

fn write(world: &mut World, list: &[Chore]) {
    let text = list.iter().map(Chore::line).collect::<Vec<_>>().join("\n");
    let _ = world.set_attr_internal(Dbref::MASTER, ATTR, text);
}

/// Add a chore, unless the same one is already waiting.
pub fn add(world: &mut World, chore: Chore) {
    let mut list = chores(world);
    if list.contains(&chore) {
        return;
    }
    list.push(chore);
    write(world, &list);
}

/// Cross one off. Whether it was there.
pub fn done(world: &mut World, chore: &Chore) -> bool {
    let list = chores(world);
    let kept: Vec<Chore> = list.iter().copied().filter(|c| c != chore).collect();
    if kept.len() == list.len() {
        return false;
    }
    write(world, &kept);
    true
}

/// The types this dbref must not be handed out as, over every chore about it.
pub fn withheld(world: &World, about: Dbref) -> u8 {
    chores(world)
        .iter()
        .filter(|c| c.about == about)
        .fold(0, |mask, c| mask | c.withheld)
}

/// Whether this dbref may be handed out as this type.
pub fn may_reuse(world: &World, about: Dbref, otype: ObjType) -> bool {
    withheld(world, about) & type_bit(otype) == 0
}

/// The tidying a destroyed room leaves behind.
///
/// Raised inside [`World::destroy`] rather than by whoever asked for the
/// destruction, so that every way a room can die is covered — the `@destroy`
/// command, and the rollback when a dig fails halfway — and so that the chores
/// are recorded in the same breath as the destruction rather than in a second
/// one that could be missed.
pub fn after_destroying_room(world: &mut World, room: Dbref) {
    for kind in [Kind::ForgetVisits, Kind::Rehome] {
        add(
            world,
            Chore {
                about: room,
                kind,
                // As a room and only as a room. Both of these prune references
                // that are supposed to name a room, so a thing or an exit
                // taking the number back straight away confuses nobody.
                withheld: applies::ROOM,
            },
        );
    }
}

/// How far a slice got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Stopped at the slice limit; the next one starts here.
    More(usize),
    /// The store ran out. The chore is finished.
    Done,
}

/// Do one slice of one chore, starting at dbref `from`.
pub fn slice(world: &mut World, chore: &Chore, from: usize, default_home: Dbref) -> Progress {
    slice_of(world, chore, from, default_home, SLICE)
}

/// The same, with the size of the slice said out loud.
///
/// Taken as an argument rather than read from [`SLICE`] so that a test can
/// prove a walk stops and resumes correctly without needing a world of four
/// thousand objects to make it happen. The alternative — a second copy of this
/// loop living in the tests — is a second copy of the one thing here that has
/// to be right.
///
/// Walks by slot rather than over the live objects, because a walk that can be
/// put down and picked up needs somewhere to write down where it stopped, and a
/// dbref is the only name a slot has that stays put in between.
fn slice_of(
    world: &mut World,
    chore: &Chore,
    from: usize,
    default_home: Dbref,
    limit: usize,
) -> Progress {
    let end = world.high_water();
    let mut at = from;
    let mut looked = 0;

    while at < end && looked < limit {
        let id = Dbref(at as i64);
        at += 1;
        looked += 1;
        if world.get(id).is_none() {
            continue;
        }
        match chore.kind {
            Kind::ForgetVisits => {
                visits::forget(world, id, chore.about);
            }
            Kind::Rehome => rehome(world, id, chore.about, default_home),
        }
    }

    if at < end { Progress::More(at) } else { Progress::Done }
}

/// Send one object home again, if the home it had is the one that was
/// destroyed.
///
/// The destination is the configured default home, which is what a character
/// created today is given. Falling back to Limbo if that is not a room is the
/// same guard [`World::home_or_limbo`] applies at the moment somebody actually
/// goes home: a setting that names a room which has since been destroyed must
/// not turn into a homeless world.
fn rehome(world: &mut World, id: Dbref, gone: Dbref, default_home: Dbref) {
    if world.get(id).map(|o| o.home) != Some(gone) {
        return;
    }
    let to = if world.is_type(default_home, ObjType::Room) {
        default_home
    } else {
        Dbref::LIMBO
    };
    let _ = world.set_home(id, to);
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
    fn a_chore_survives_being_written_down_and_read_back() {
        // The queue is text on an attribute, so this round trip is the whole
        // of its persistence: everything else — snapshot, journal, replay,
        // standby — carries that attribute already.
        for kind in [Kind::ForgetVisits, Kind::Rehome] {
            let chore = Chore {
                about: Dbref(12),
                kind,
                withheld: applies::ROOM | applies::PLAYER,
            };
            let read = Chore::parse(&chore.line()).expect("a chore did not read back");
            assert_eq!(read, chore, "wrote {:?}", chore.line());
        }
    }

    #[test]
    fn a_mask_of_nothing_still_reads_back_as_nothing() {
        // An empty list of words would leave a line of two fields, and the
        // parser would have to guess what the missing one meant.
        let chore = Chore {
            about: Dbref(3),
            kind: Kind::Rehome,
            withheld: 0,
        };
        assert!(chore.line().ends_with(" -"), "{}", chore.line());
        assert_eq!(Chore::parse(&chore.line()), Some(chore));
    }

    #[test]
    fn nonsense_in_the_queue_is_dropped_rather_than_refused() {
        // Only this module writes it, so this should never happen — but a
        // world that would not start tidying because of one bad line would
        // hold every dbref in the queue for ever.
        let mut w = world();
        w.set_attr_internal(Dbref::MASTER, ATTR, "12 forget-visits room\nrubbish\n")
            .unwrap();
        assert_eq!(chores(&w).len(), 1);
    }

    #[test]
    fn a_chore_is_added_once_and_crossed_off_once() {
        let mut w = world();
        let chore = Chore {
            about: Dbref(9),
            kind: Kind::Rehome,
            withheld: applies::ROOM,
        };
        add(&mut w, chore);
        add(&mut w, chore);
        assert_eq!(chores(&w), vec![chore]);
        assert!(done(&mut w, &chore));
        assert!(chores(&w).is_empty());
        assert!(!done(&mut w, &chore), "crossed the same chore off twice");
    }

    #[test]
    fn what_is_withheld_is_the_union_of_every_chore_about_it() {
        // Two chores about one dbref, and the number is only free again once
        // both are gone.
        let mut w = world();
        let forget = Chore {
            about: Dbref(9),
            kind: Kind::ForgetVisits,
            withheld: applies::ROOM,
        };
        let rehome = Chore {
            about: Dbref(9),
            kind: Kind::Rehome,
            withheld: applies::PLAYER,
        };
        add(&mut w, forget);
        add(&mut w, rehome);
        assert_eq!(withheld(&w, Dbref(9)), applies::ROOM | applies::PLAYER);
        assert!(!may_reuse(&w, Dbref(9), ObjType::Room));
        assert!(!may_reuse(&w, Dbref(9), ObjType::Player));
        assert!(may_reuse(&w, Dbref(9), ObjType::Thing));
        done(&mut w, &forget);
        assert!(may_reuse(&w, Dbref(9), ObjType::Room));
        assert!(!may_reuse(&w, Dbref(9), ObjType::Player));
    }

    #[test]
    fn a_dbref_nobody_owes_anything_about_is_withheld_from_nothing() {
        let w = world();
        assert_eq!(withheld(&w, Dbref(9)), 0);
        for otype in [ObjType::Room, ObjType::Player, ObjType::Thing, ObjType::Exit] {
            assert!(may_reuse(&w, Dbref(9), otype));
        }
    }

    #[test]
    fn a_destroyed_room_stops_being_on_anybodys_map() {
        let mut w = world();
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        visits::mark(&mut w, alice, Dbref::LIMBO);
        visits::mark(&mut w, alice, hall);
        visits::mark(&mut w, bob, hall);

        w.destroy(hall).unwrap();
        // Still there: destroying wrote the chore down rather than doing it.
        assert!(visits::of(&w, alice).contains(&hall));

        let chore = chores(&w)
            .into_iter()
            .find(|c| c.kind == Kind::ForgetVisits)
            .expect("destroying a room left no chore to forget it");
        assert_eq!(slice(&mut w, &chore, 0, Dbref::LIMBO), Progress::Done);

        assert_eq!(visits::of(&w, alice), vec![Dbref::LIMBO]);
        assert!(visits::of(&w, bob).is_empty());
    }

    #[test]
    fn a_home_that_was_destroyed_becomes_the_default_home() {
        let mut w = world();
        let cottage =
            grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Cottage", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, cottage).unwrap();

        w.destroy(cottage).unwrap();
        let chore = chores(&w)
            .into_iter()
            .find(|c| c.kind == Kind::Rehome)
            .expect("destroying a room left no chore to rehome its residents");
        assert_eq!(slice(&mut w, &chore, 0, Dbref::LIMBO), Progress::Done);

        assert_eq!(w.get(alice).unwrap().home, Dbref::LIMBO);
    }

    #[test]
    fn a_default_home_that_is_not_a_room_falls_back_to_limbo() {
        // The setting names a dbref, and a dbref can be destroyed. A world
        // that had been pointed at a room which no longer exists must not end
        // up handing out homes that are not places.
        let mut w = world();
        let cottage =
            grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Cottage", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.set_home(alice, cottage).unwrap();
        w.destroy(cottage).unwrap();

        let chore = chores(&w)
            .into_iter()
            .find(|c| c.kind == Kind::Rehome)
            .unwrap();
        slice(&mut w, &chore, 0, Dbref(9999));
        assert_eq!(w.get(alice).unwrap().home, Dbref::LIMBO);
    }

    #[test]
    fn a_slice_stops_at_the_limit_and_says_where_to_start_again() {
        // The property the whole design rests on: a walk of the store can be
        // put down and picked up, so it never holds the world for long.
        let mut w = world();
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        visits::mark(&mut w, alice, hall);
        w.destroy(hall).unwrap();
        let chore = chores(&w)
            .into_iter()
            .find(|c| c.kind == Kind::ForgetVisits)
            .unwrap();

        // One object at a time, which is what `SLICE` would be on a world big
        // enough for it to bite.
        let mut at = 0;
        let mut slices = 0;
        loop {
            let end = (at + 1).min(w.high_water());
            let progress = slice_of(&mut w, &chore, at, Dbref::LIMBO, 1);
            slices += 1;
            assert!(slices < 1000, "the sweep never finished");
            match progress {
                Progress::More(next) => {
                    assert_eq!(next, end, "a slice did not resume where it stopped");
                    at = next;
                }
                Progress::Done => break,
            }
        }
        assert!(slices > 1, "the whole store went by in one slice");
        assert!(visits::of(&w, alice).is_empty());
    }
}
