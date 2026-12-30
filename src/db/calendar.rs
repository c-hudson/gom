//! Calendars: one for everybody, kept on the master room, and one of each
//! person's own, kept on their character.
//!
//! An event is a title at a time, for so many minutes, with a reminder so
//! many minutes before it. A whole calendar is one attribute of JSON, read
//! and written whole: five hundred events at most, and nothing that ended
//! more than a month ago, so it never grows past a few dozen kilobytes and a
//! write is never more than that.
//!
//! Times are seconds since the epoch, UTC, as letters are dated. The page
//! shows them in the viewer's own zone; a terminal is told "UTC".
//!
//! Who may put an event on everybody's calendar is the Calendar tool's receive
//! lock, as News works. Who may do anything at all is the command list —
//! `@calendar/add`, `@calendar/post`, `@calendar/rsvp` — so the window and the
//! terminal keep the same rules.
//!
//! What each person has been reminded of is kept on them, as `holder:id:at`
//! triples: the time as well as the id, because an event moved to another
//! day is news again.

use serde::{Deserialize, Serialize};

use super::bootstrap::TOOL_ATTR;
use super::object::Dbref;
use super::world::World;

/// What the Calendar tool is marked with, among the seeded tools.
pub const TOOL: &str = "calendar";
/// Where a calendar's events are kept.
pub const ATTR: &str = "_CALENDAR";
/// Which reminders somebody has seen: `holder:id:at`, separated by spaces.
pub const SEEN: &str = "_CAL_SEEN";

/// The most events one calendar holds.
pub const MOST: usize = 500;
/// How long an event is kept after it has ended.
pub const KEEP_PAST: i64 = 30 * 24 * 60 * 60;
/// How far ahead an event may be put.
pub const FARTHEST: i64 = 10 * 365 * 24 * 60 * 60;
pub const TITLE_MOST: usize = 120;
pub const PLACE_MOST: usize = 80;
/// The longest an event, or a reminder before one, may be: a week, in minutes.
pub const LONGEST: i64 = 7 * 24 * 60;
pub const DEFAULT_MINUTES: i64 = 60;
pub const DEFAULT_REMIND: i64 = 15;

fn default_minutes() -> i64 {
    DEFAULT_MINUTES
}

fn default_remind() -> i64 {
    DEFAULT_REMIND
}

/// One event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: u64,
    pub title: String,
    /// When it starts, in seconds since the epoch.
    pub at: i64,
    #[serde(default = "default_minutes")]
    pub minutes: i64,
    /// How many minutes before it the reminder goes out; 0 for none.
    #[serde(default = "default_remind")]
    pub remind: i64,
    /// Who put it there.
    pub by: Dbref,
    #[serde(default, rename = "where", skip_serializing_if = "String::is_empty")]
    pub place: String,
    /// Who said they are going, and who said they are not. Everybody's
    /// calendar only; a person's own has nobody to ask.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yes: Vec<Dbref>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no: Vec<Dbref>,
    /// Whether the reminder has gone out, so it goes out once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fired: bool,
}

impl Event {
    pub fn ends(&self) -> i64 {
        self.at + self.minutes * 60
    }

    pub fn reminds_at(&self) -> i64 {
        self.at - self.remind * 60
    }

    /// Inside its reminder window and not yet over: what the bell shows.
    pub fn due(&self, now: i64) -> bool {
        now >= self.reminds_at() && now < self.ends()
    }
}

/// What somebody asked to put on a calendar, before it is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub title: String,
    pub at: i64,
    pub minutes: i64,
    pub remind: i64,
    pub place: String,
}

/// The Calendar tool, if the world has one — the master room first, where
/// it is seeded, and the whole world only if somebody has moved it.
pub fn find(world: &World) -> Option<Dbref> {
    let is_it = |id: &Dbref| {
        world
            .get(*id)
            .is_some_and(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == TOOL)
    };
    world
        .get(Dbref::MASTER)
        .and_then(|m| m.contents.iter().copied().find(is_it))
        .or_else(|| world.iter().map(|o| o.id).find(is_it))
}

/// Everybody's calendar lives on the master room.
pub const GLOBAL: Dbref = Dbref::MASTER;

/// What is on a calendar, soonest first.
pub fn events(world: &World, holder: Dbref) -> Vec<Event> {
    let Some(text) = world.attr_value(holder, ATTR) else { return Vec::new() };
    let mut events: Vec<Event> = serde_json::from_str(text.trim()).unwrap_or_default();
    events.sort_by(|a, b| a.at.cmp(&b.at).then(a.id.cmp(&b.id)));
    events
}

/// Write a calendar back, less what ended a month ago.
fn write(world: &mut World, holder: Dbref, mut events: Vec<Event>, now: i64) -> Result<(), String> {
    events.retain(|e| e.ends() >= now - KEEP_PAST);
    if events.len() > MOST {
        return Err(format!("That calendar is full: {MOST} events is the most it holds."));
    }
    let text = if events.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&events).map_err(|e| e.to_string())?
    };
    world
        .set_attr_internal(holder, ATTR, text)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Check what was asked for, and say what is wrong with it.
pub fn check(wanted: Wanted, now: i64) -> Result<Wanted, String> {
    let title = wanted.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err("An event needs a title.".into());
    }
    if title.chars().count() > TITLE_MOST {
        return Err(format!("A title is at most {TITLE_MOST} characters."));
    }
    let place = wanted.place.split_whitespace().collect::<Vec<_>>().join(" ");
    if place.chars().count() > PLACE_MOST {
        return Err(format!("A place is at most {PLACE_MOST} characters."));
    }
    if wanted.at < now - KEEP_PAST || wanted.at > now + FARTHEST {
        return Err("That is not a time an event can be at.".into());
    }
    let minutes = if wanted.minutes <= 0 { DEFAULT_MINUTES } else { wanted.minutes };
    if minutes > LONGEST {
        return Err("An event is at most a week long.".into());
    }
    if wanted.remind < 0 || wanted.remind > LONGEST {
        return Err("A reminder is at most a week before.".into());
    }
    Ok(Wanted { title, at: wanted.at, minutes, remind: wanted.remind, place })
}

/// Put an event on a calendar.
pub fn add(world: &mut World, holder: Dbref, by: Dbref, wanted: Wanted, now: i64) -> Result<Event, String> {
    let wanted = check(wanted, now)?;
    let mut all = events(world, holder);
    let id = all.iter().map(|e| e.id).max().unwrap_or(0) + 1;
    let event = Event {
        id,
        title: wanted.title,
        at: wanted.at,
        minutes: wanted.minutes,
        remind: wanted.remind,
        by,
        place: wanted.place,
        yes: Vec::new(),
        no: Vec::new(),
        // Nothing to remind anybody of if the window has already begun.
        fired: now >= wanted.at - wanted.remind * 60,
    };
    all.push(event.clone());
    write(world, holder, all, now)?;
    Ok(event)
}

/// Take an event off, and say which it was.
pub fn remove(world: &mut World, holder: Dbref, id: u64, now: i64) -> Option<Event> {
    let mut all = events(world, holder);
    let at = all.iter().position(|e| e.id == id)?;
    let gone = all.remove(at);
    write(world, holder, all, now).ok()?;
    Some(gone)
}

/// Say whether somebody is going. The other answer is withdrawn.
pub fn rsvp(world: &mut World, holder: Dbref, id: u64, who: Dbref, going: bool, now: i64) -> Option<Event> {
    let mut all = events(world, holder);
    let event = all.iter_mut().find(|e| e.id == id)?;
    event.yes.retain(|d| *d != who);
    event.no.retain(|d| *d != who);
    if going {
        event.yes.push(who);
    } else {
        event.no.push(who);
    }
    let changed = event.clone();
    write(world, holder, all, now).ok()?;
    Some(changed)
}

/// Note that an event's reminder has gone out. `false` if it already had.
pub fn mark_fired(world: &mut World, holder: Dbref, id: u64, now: i64) -> bool {
    let mut all = events(world, holder);
    let Some(event) = all.iter_mut().find(|e| e.id == id) else { return false };
    if event.fired {
        return false;
    }
    event.fired = true;
    write(world, holder, all, now).is_ok()
}

/// Put an event's reminder back, as if it had never gone out — for tests,
/// which cannot wait for one to come due.
#[cfg(test)]
pub fn unfire(world: &mut World, holder: Dbref, id: u64, now: i64) {
    let mut all = events(world, holder);
    if let Some(event) = all.iter_mut().find(|e| e.id == id) {
        event.fired = false;
    }
    write(world, holder, all, now).expect("the calendar can be written");
}

fn seen_triples(world: &World, who: Dbref) -> Vec<(Dbref, u64, i64)> {
    world
        .attr_value(who, SEEN)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|triple| {
            let mut parts = triple.splitn(3, ':');
            let holder = parts.next()?.parse().ok()?;
            let id = parts.next()?.parse().ok()?;
            let at = parts.next()?.parse().ok()?;
            Some((holder, id, at))
        })
        .collect()
}

pub fn is_seen(world: &World, who: Dbref, holder: Dbref, event: &Event) -> bool {
    seen_triples(world, who).contains(&(holder, event.id, event.at))
}

/// Note that somebody has seen an event's reminder. `false` if they had.
///
/// What is kept is pruned to what is still on the two calendars they can
/// see, so the list is as long as those and no longer.
pub fn mark_seen(world: &mut World, who: Dbref, holder: Dbref, event: &Event) -> bool {
    let mut still: Vec<(Dbref, u64, i64)> = Vec::new();
    for h in [GLOBAL, who] {
        still.extend(events(world, h).into_iter().map(|e| (h, e.id, e.at)));
    }
    let mut seen: Vec<(Dbref, u64, i64)> = seen_triples(world, who)
        .into_iter()
        .filter(|triple| still.contains(triple))
        .collect();
    let this = (holder, event.id, event.at);
    if seen.contains(&this) {
        return false;
    }
    seen.push(this);
    let text: Vec<String> = seen.iter().map(|(h, id, at)| format!("{h}:{id}:{at}")).collect();
    world.set_attr_internal(who, SEEN, text.join(" ")).is_ok()
}

/// Forget somebody's own calendar and what they have seen — for a guest,
/// whose character is handed to the next visitor.
pub fn forget(world: &mut World, who: Dbref) {
    for attr in [ATTR, SEEN] {
        if world.attr_value(who, attr).is_some_and(|v| !v.is_empty()) {
            let _ = world.set_attr_internal(who, attr, "");
        }
    }
}

/// What somebody can see that has not finished: everybody's events and their
/// own, soonest first, each with the calendar it is on.
pub fn upcoming(world: &World, who: Dbref, now: i64) -> Vec<(Dbref, Event)> {
    let mut all: Vec<(Dbref, Event)> = Vec::new();
    for holder in [GLOBAL, who] {
        all.extend(events(world, holder).into_iter().filter(|e| e.ends() >= now).map(|e| (holder, e)));
    }
    all.sort_by(|a, b| a.1.at.cmp(&b.1.at).then(a.0.cmp(&b.0)).then(a.1.id.cmp(&b.1.id)));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::{bootstrap, seed_admin_tools};
    use crate::db::object::ObjType;

    fn world() -> (World, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed_admin_tools(&mut w);
        let ada = w.create_self_owned(ObjType::Player, "Ada").unwrap();
        (w, ada)
    }

    fn dinner(at: i64) -> Wanted {
        Wanted { title: "Dinner".into(), at, minutes: 90, remind: 15, place: "the kitchen".into() }
    }

    #[test]
    fn the_tool_is_seeded_and_the_calendars_start_empty() {
        let (w, ada) = world();
        assert!(find(&w).is_some(), "no Calendar in the master room");
        assert!(events(&w, GLOBAL).is_empty());
        assert!(events(&w, ada).is_empty());
    }

    #[test]
    fn an_event_is_kept_whole_and_comes_back_soonest_first() {
        let (mut w, ada) = world();
        let later = add(&mut w, ada, ada, dinner(2000), 1000).unwrap();
        let sooner = add(&mut w, ada, ada, Wanted { title: "  Tea   time ".into(), ..dinner(1500) }, 1000).unwrap();
        assert_eq!(sooner.title, "Tea time", "spaces are tidied");
        assert_eq!(later.id, 1);
        assert_eq!(sooner.id, 2);
        let listed = events(&w, ada);
        assert_eq!(listed.iter().map(|e| e.id).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(listed[1].place, "the kitchen");
        assert_eq!(listed[1].ends(), 2000 + 90 * 60);
        assert_eq!(listed[1].reminds_at(), 2000 - 15 * 60);
        assert!(!listed[1].fired);
        assert!(events(&w, GLOBAL).is_empty(), "a personal event is not everybody's");
    }

    #[test]
    fn what_is_asked_for_is_checked() {
        let now = 1_000_000;
        let bad = |wanted: Wanted| check(wanted, now).unwrap_err();
        assert_eq!(bad(Wanted { title: "   ".into(), ..dinner(now) }), "An event needs a title.");
        assert!(bad(Wanted { title: "x".repeat(121), ..dinner(now) }).contains("120"));
        assert!(bad(Wanted { place: "x".repeat(81), ..dinner(now) }).contains("80"));
        assert!(bad(Wanted { minutes: LONGEST + 1, ..dinner(now) }).contains("a week"));
        assert!(bad(Wanted { remind: -1, ..dinner(now) }).contains("a week"));
        assert!(bad(dinner(now - KEEP_PAST - 1)).contains("not a time"));
        assert!(bad(dinner(now + FARTHEST + 1)).contains("not a time"));
        let defaulted = check(Wanted { minutes: 0, ..dinner(now) }, now).unwrap();
        assert_eq!(defaulted.minutes, DEFAULT_MINUTES);
    }

    #[test]
    fn an_event_already_in_its_window_needs_no_reminder() {
        let (mut w, ada) = world();
        let soon = add(&mut w, ada, ada, dinner(1000 + 10 * 60), 1000).unwrap();
        assert!(soon.fired, "a reminder for ten minutes ago would go out at once");
        let later = add(&mut w, ada, ada, dinner(1000 + 20 * 60), 1000).unwrap();
        assert!(!later.fired);
        assert!(mark_fired(&mut w, ada, later.id, 1000));
        assert!(!mark_fired(&mut w, ada, later.id, 1000), "once");
        assert!(events(&w, ada).iter().all(|e| e.fired));
    }

    #[test]
    fn going_or_not_is_one_answer_a_person_and_removing_says_what_went() {
        let (mut w, ada) = world();
        let event = add(&mut w, GLOBAL, Dbref::GOD, dinner(5000), 1000).unwrap();
        rsvp(&mut w, GLOBAL, event.id, ada, true, 1000).unwrap();
        let again = rsvp(&mut w, GLOBAL, event.id, ada, false, 1000).unwrap();
        assert_eq!(again.yes, Vec::<Dbref>::new());
        assert_eq!(again.no, vec![ada]);
        assert!(rsvp(&mut w, GLOBAL, 99, ada, true, 1000).is_none());

        let gone = remove(&mut w, GLOBAL, event.id, 1000).unwrap();
        assert_eq!(gone.title, "Dinner");
        assert!(events(&w, GLOBAL).is_empty());
        assert_eq!(w.attr_value(GLOBAL, ATTR), Some(""), "an empty calendar is an empty attribute");
        assert!(remove(&mut w, GLOBAL, event.id, 1000).is_none());
    }

    #[test]
    fn a_calendar_forgets_last_month_and_holds_only_so_much() {
        let (mut w, ada) = world();
        let then = 10_000_000;
        let old = add(&mut w, ada, ada, dinner(then), then).unwrap();
        // A month and a minute after it ended.
        let now = old.ends() + KEEP_PAST + 60;
        assert_eq!(events(&w, ada).len(), 1, "it has not been swept yet");
        add(&mut w, ada, ada, dinner(now + 60), now).unwrap();
        let left = events(&w, ada);
        assert_eq!(left.len(), 1, "the one that ended a month ago went with the write");
        assert_eq!(left[0].at, now + 60);

        for i in 0..MOST - 1 {
            add(&mut w, ada, ada, dinner(now + 100 + i as i64), now).unwrap();
        }
        assert_eq!(events(&w, ada).len(), MOST);
        let full = add(&mut w, ada, ada, dinner(now + 99_999), now).unwrap_err();
        assert!(full.contains("full"), "{full}");
    }

    #[test]
    fn what_was_seen_is_kept_by_time_as_well_as_number() {
        let (mut w, ada) = world();
        let now = 1000;
        let event = add(&mut w, GLOBAL, Dbref::GOD, dinner(now + 600), now).unwrap();
        assert!(!is_seen(&w, ada, GLOBAL, &event));
        assert!(mark_seen(&mut w, ada, GLOBAL, &event));
        assert!(!mark_seen(&mut w, ada, GLOBAL, &event), "once is enough");
        assert!(is_seen(&w, ada, GLOBAL, &event));

        // Taken off and put back at another time with the same number: new.
        remove(&mut w, GLOBAL, event.id, now).unwrap();
        let moved = add(&mut w, GLOBAL, Dbref::GOD, dinner(now + 1200), now).unwrap();
        assert_eq!(moved.id, event.id);
        assert!(!is_seen(&w, ada, GLOBAL, &moved));
        assert!(mark_seen(&mut w, ada, GLOBAL, &moved));
        assert_eq!(
            w.attr_value(ada, SEEN),
            Some(format!("{GLOBAL}:{}:{}", moved.id, moved.at).as_str()),
            "the old triple was pruned with its event"
        );

        forget(&mut w, ada);
        assert!(!is_seen(&w, ada, GLOBAL, &moved));
    }

    #[test]
    fn upcoming_is_both_calendars_with_nothing_over() {
        let (mut w, ada) = world();
        let now = 1000;
        add(&mut w, GLOBAL, Dbref::GOD, dinner(now + 7200), now).unwrap();
        add(&mut w, ada, ada, dinner(now + 3600), now).unwrap();
        add(&mut w, ada, ada, Wanted { minutes: 10, ..dinner(now - 3600) }, now).unwrap();
        let listed = upcoming(&w, ada, now);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].0, ada, "soonest first");
        assert_eq!(listed[1].0, GLOBAL);
        assert!(listed[0].1.due(now + 3600 - 15 * 60));
        assert!(!listed[0].1.due(now + 3600 - 16 * 60));
        assert!(!listed[0].1.due(now + 3600 + 90 * 60));
    }
}
