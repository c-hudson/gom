//! The calendars: the hub's half.
//!
//! The calendars themselves are in the world (`db::calendar`); this is
//! telling people about them — a new event on everybody's, a reminder
//! before one starts — counting what is due on the bell, and answering the
//! window.

use std::collections::HashSet;

use super::Hub;
use crate::db::calendar as cal;
use crate::db::object::Dbref;
use crate::db::world::World;
use crate::perm::{self, lock};

/// How often reminders are looked for. Reminders are set in minutes, so a
/// quarter of one is as prompt as anybody can tell.
const SWEEP_SECS: i64 = 15;

/// Whether an object is the Calendar. Its `VIEW`, like the bell.
pub fn is_calendar(world: &World, id: Dbref) -> bool {
    world.get(id).is_some_and(|o| o.otype == crate::db::object::ObjType::Thing)
        && world
            .attr_value(id, "VIEW")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("calendar"))
}

/// What the window asked.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    pub action: String,
    pub calendar: String,
    pub id: u64,
    pub title: String,
    pub at: i64,
    pub minutes: i64,
    pub remind: i64,
    pub place: String,
    pub answer: String,
}

/// What a reminder says. Minutes rounded up: a quarter-hour reminder that
/// went out ten seconds late is still "15 minutes", not fourteen.
fn reminder_text(event: &cal::Event, now: i64) -> String {
    let left = (event.at - now + 59).div_euclid(60);
    let place = if event.place.is_empty() {
        String::new()
    } else {
        format!(", {}", event.place)
    };
    match left {
        i64::MIN..=0 => format!("Starting now: {}{place}", event.title),
        1 => format!("Coming up in 1 minute: {}{place}", event.title),
        n => format!("Coming up in {n} minutes: {}{place}", event.title),
    }
}

impl Hub {
    fn calendar_refuse(&self, session: u64, why: &str) {
        self.send_event(session, serde_json::json!({ "type": "error", "text": why }));
    }

    /// Whether somebody may put an event on everybody's calendar: the
    /// command, and the Calendar tool's receive lock, as News works.
    fn may_post_events(&self, who: Dbref) -> bool {
        perm::may_run(&self.world, who, "@calendar/post")
            && cal::find(&self.world).is_some_and(|tool| lock::may_put_into(&self.world, who, tool))
    }

    /// Answer the Calendar window.
    pub(super) fn calendar_window(&mut self, session: u64, who: Dbref, ask: Ask) {
        if !perm::may_run(&self.world, who, "@calendar") {
            self.calendar_refuse(session, "You cannot see the calendar.");
            return;
        }
        let now = crate::mail::now();
        let global = ask.calendar == "global";
        let holder = if global { cal::GLOBAL } else { who };
        // So the change log says who did it, and the sweep knows who not
        // to tell.
        self.world.set_actor(who);
        match ask.action.as_str() {
            "open" => {
                let event = self.calendar_event(who);
                self.send_event(session, event);
                return;
            }
            "add" => {
                if global && !self.may_post_events(who) {
                    self.calendar_refuse(session, "You may not post on everybody's calendar.");
                    return;
                }
                if !global && !perm::may_run(&self.world, who, "@calendar/add") {
                    self.calendar_refuse(session, "You may not keep a calendar.");
                    return;
                }
                let wanted = cal::Wanted {
                    title: ask.title,
                    at: ask.at,
                    minutes: ask.minutes,
                    remind: ask.remind,
                    place: ask.place,
                };
                if let Err(why) = cal::add(&mut self.world, holder, who, wanted, now) {
                    self.calendar_refuse(session, &why);
                    return;
                }
            }
            "remove" => {
                if !perm::may_run(&self.world, who, "@calendar/remove") {
                    self.calendar_refuse(session, "You may not take events off.");
                    return;
                }
                let Some(event) = cal::events(&self.world, holder).into_iter().find(|e| e.id == ask.id) else {
                    self.calendar_refuse(session, "That event is not there any more.");
                    return;
                };
                if global && event.by != who && who != Dbref::GOD {
                    self.calendar_refuse(session, "That is not yours to take off.");
                    return;
                }
                cal::remove(&mut self.world, holder, ask.id, now);
            }
            "rsvp" => {
                if !global {
                    self.calendar_refuse(session, "Your own calendar has nobody to tell.");
                    return;
                }
                if !perm::may_run(&self.world, who, "@calendar/rsvp") {
                    self.calendar_refuse(session, "You cannot answer an event.");
                    return;
                }
                let going = match ask.answer.as_str() {
                    "yes" => true,
                    "no" => false,
                    _ => {
                        self.calendar_refuse(session, "Yes or no.");
                        return;
                    }
                };
                if cal::rsvp(&mut self.world, cal::GLOBAL, ask.id, who, going, now).is_none() {
                    self.calendar_refuse(session, "That event is not there any more.");
                    return;
                }
            }
            _ => {
                self.calendar_refuse(session, "That is not something the calendar does.");
                return;
            }
        }
        // Everybody's calendar changed for everybody; a person's own for
        // every window they have open. And the bell may have changed either
        // way, which push_views works out — and which also announces a new
        // event on everybody's calendar.
        self.show_calendar(if global { None } else { Some(who) });
        self.push_views();
    }

    /// The calendars as the window draws them, for one viewer.
    pub(super) fn calendar_event(&self, who: Dbref) -> serde_json::Value {
        let mine: Vec<serde_json::Value> = cal::events(&self.world, who)
            .iter()
            .map(|e| self.event_json(who, who, e))
            .collect();
        let global: Vec<serde_json::Value> = cal::events(&self.world, cal::GLOBAL)
            .iter()
            .map(|e| self.event_json(who, cal::GLOBAL, e))
            .collect();
        serde_json::json!({
            "type": "calendar",
            "now": crate::mail::now(),
            "tool": cal::find(&self.world).map(|t| t.as_i64()),
            "may_add": perm::may_run(&self.world, who, "@calendar/add"),
            "may_post": self.may_post_events(who),
            "may_rsvp": perm::may_run(&self.world, who, "@calendar/rsvp"),
            "mine": mine,
            "global": global,
        })
    }

    fn person_name(&self, who: Dbref) -> String {
        self.world.get(who).map_or_else(|| "somebody".to_string(), |o| o.name.clone())
    }

    fn event_json(&self, viewer: Dbref, holder: Dbref, event: &cal::Event) -> serde_json::Value {
        let names = |people: &[Dbref]| people.iter().map(|d| self.person_name(*d)).collect::<Vec<String>>();
        let global = holder == cal::GLOBAL;
        serde_json::json!({
            "id": event.id,
            "title": event.title,
            "at": event.at,
            "minutes": event.minutes,
            "remind": event.remind,
            "where": event.place,
            "by": self.person_name(event.by),
            "calendar": if global { "global" } else { "mine" },
            "yes": names(&event.yes),
            "no": names(&event.no),
            "answer": if event.yes.contains(&viewer) {
                "yes"
            } else if event.no.contains(&viewer) {
                "no"
            } else {
                ""
            },
            "may_remove": !global || event.by == viewer || viewer == Dbref::GOD,
        })
    }

    /// Send the calendars afresh to every window that may be open on them:
    /// one person's, or everybody's.
    fn show_calendar(&mut self, to: Option<Dbref>) {
        let people = match to {
            Some(who) => vec![who],
            None => self.presence.connected(),
        };
        for who in people {
            if !perm::may_run(&self.world, who, "@calendar") {
                continue;
            }
            let event = self.calendar_event(who);
            for session in self.presence.sessions_for(who).to_vec() {
                if self.browsers.contains(&session.id) {
                    self.send_event(session.id, event.clone());
                }
            }
        }
    }

    /// Tell everybody something about everybody's calendar, but whoever did
    /// it and anybody who asked not to be disturbed. A notice to a page, a
    /// line to everyone, as news is told.
    fn tell_calendar(&mut self, except: Dbref, said: &str) {
        for who in self.presence.connected() {
            if who == except
                || !perm::may_run(&self.world, who, "@calendar")
                || self.world.get(who).is_some_and(|o| o.has_flag("HAVEN"))
            {
                continue;
            }
            self.tell_one_of_calendar(who, said);
        }
    }

    fn tell_one_of_calendar(&mut self, who: Dbref, said: &str) {
        for session in self.presence.sessions_for(who).to_vec() {
            if self.browsers.contains(&session.id) {
                self.send_event(session.id, super::notice(said));
            }
        }
        self.send_text(who, &format!("{said}. Type @calendar to see it."));
    }

    /// Announce whatever is new on everybody's calendar, from whichever way
    /// it got there — the window or `@calendar/post`.
    ///
    /// Run at the top of `push_views`, as News is swept. What was known is
    /// kept by id and time, so an event moved to another day is told again
    /// and one taken off is simply forgotten.
    pub(super) fn sweep_calendar(&mut self) {
        let current: HashSet<(u64, i64)> = cal::events(&self.world, cal::GLOBAL)
            .iter()
            .map(|e| (e.id, e.at))
            .collect();
        let Some(known) = self.calendar_known.as_mut() else {
            // The first look: whatever is there was posted before this world
            // started, and has been told.
            self.calendar_known = Some(current);
            return;
        };
        let fresh: Vec<(u64, i64)> = current.difference(known).copied().collect();
        *known = current;
        if fresh.is_empty() {
            return;
        }
        let actor = self.world.actor();
        let poster = if self.world.is_type(actor, crate::db::object::ObjType::Player) {
            actor
        } else {
            Dbref::NOTHING
        };
        for (id, at) in fresh {
            let Some(event) = cal::events(&self.world, cal::GLOBAL)
                .into_iter()
                .find(|e| e.id == id && e.at == at)
            else {
                continue;
            };
            let by = if poster.is_valid() { poster } else { event.by };
            let said = format!(
                "{} put \"{}\" on the calendar for {} UTC",
                self.person_name(by),
                event.title,
                super::mailroom::when(event.at)
            );
            self.tell_calendar(by, &said);
        }
    }

    /// Send out the reminders that have come due, once each.
    ///
    /// Everybody's calendar, and the calendars of the people connected: a
    /// reminder for somebody who is away waits until they are back, and if
    /// the event is over by then it is marked and not said. Called from the
    /// tick that drives the scripts, and throttled here.
    pub(super) fn fire_reminders(&mut self) {
        let now = crate::mail::now();
        if now - self.calendar_swept < SWEEP_SECS {
            return;
        }
        self.calendar_swept = now;
        let mut holders = vec![cal::GLOBAL];
        holders.extend(self.presence.connected());
        let mut fired = false;
        for holder in holders {
            for event in cal::events(&self.world, holder) {
                if event.fired || now < event.reminds_at() {
                    continue;
                }
                if !cal::mark_fired(&mut self.world, holder, event.id, now) {
                    continue;
                }
                fired = true;
                if now >= event.ends() {
                    continue;
                }
                let said = reminder_text(&event, now);
                if holder == cal::GLOBAL {
                    self.tell_calendar(Dbref::NOTHING, &said);
                } else {
                    // Their own reminder, asked for: said even to somebody
                    // who would rather not be disturbed by other people.
                    self.tell_one_of_calendar(holder, &said);
                }
            }
        }
        if fired {
            self.push_views();
        }
    }

    /// What is due for somebody, for the bell: everybody's events and their
    /// own that are inside their reminder window and not yet over. They stay
    /// listed once seen, so they can be opened again, but only count while
    /// they are new.
    pub(super) fn calendar_notices(&self, who: Dbref, items: &mut Vec<(i64, serde_json::Value)>) {
        let Some(tool) = cal::find(&self.world) else { return };
        let now = crate::mail::now();
        for holder in [cal::GLOBAL, who] {
            for event in cal::events(&self.world, holder) {
                if !event.due(now) {
                    continue;
                }
                items.push((
                    event.at,
                    serde_json::json!({
                        "kind": "event",
                        "id": event.id,
                        "dbref": tool.as_i64(),
                        "title": event.title,
                        "at": event.at,
                        "where": event.place,
                        "from": self.person_name(event.by),
                        "calendar": if holder == cal::GLOBAL { "global" } else { "mine" },
                        "seen": cal::is_seen(&self.world, who, holder, &event),
                    }),
                ));
            }
        }
    }

    /// Somebody opened the Calendar. Whatever was due is no longer new to
    /// them: the window shows it all.
    pub(super) fn opened_event(&mut self, who: Dbref, target: Dbref) {
        if !is_calendar(&self.world, target) {
            return;
        }
        let now = crate::mail::now();
        let mut seen = false;
        for holder in [cal::GLOBAL, who] {
            for event in cal::events(&self.world, holder) {
                if event.due(now) && cal::mark_seen(&mut self.world, who, holder, &event) {
                    seen = true;
                }
            }
        }
        if seen {
            self.push_views();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(at: i64, place: &str) -> cal::Event {
        cal::Event {
            id: 1,
            title: "Dinner".into(),
            at,
            minutes: 60,
            remind: 15,
            by: Dbref::GOD,
            place: place.into(),
            yes: Vec::new(),
            no: Vec::new(),
            fired: false,
        }
    }

    #[test]
    fn a_reminder_says_how_long_and_where() {
        assert_eq!(reminder_text(&event(1000 + 15 * 60, ""), 1000), "Coming up in 15 minutes: Dinner");
        assert_eq!(reminder_text(&event(1000 + 15 * 60 - 10, ""), 1000), "Coming up in 15 minutes: Dinner");
        assert_eq!(reminder_text(&event(1000 + 60, "the kitchen"), 1000), "Coming up in 1 minute: Dinner, the kitchen");
        assert_eq!(reminder_text(&event(1000 + 1, ""), 1000), "Coming up in 1 minute: Dinner");
        assert_eq!(reminder_text(&event(1000, ""), 1000), "Starting now: Dinner");
        assert_eq!(reminder_text(&event(900, ""), 1000), "Starting now: Dinner");
    }
}
