//! News and the Notifications bell: the world's half.
//!
//! News itself is in the world (`db::news`); this is telling people about it,
//! and adding it up with their letters for the bell.

use super::Hub;
use crate::db::news;
use crate::db::object::Dbref;
use crate::perm;

/// Whether an object is the bell. Its `VIEW`, like Messages.
pub fn is_notifications(world: &crate::db::world::World, id: Dbref) -> bool {
    world.get(id).is_some_and(|o| o.otype == crate::db::object::ObjType::Thing)
        && world
            .attr_value(id, "VIEW")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("notifications"))
}

impl Hub {
    /// Stamp and announce whatever has arrived in News.
    ///
    /// Run at the top of `push_views`, which everything that could have moved
    /// a thing is followed by — so a drag, `@news/post`, `@teleport`, a script
    /// moving something, all arrive here without any of them having to know
    /// News exists.
    ///
    /// Whoever put it there has, by definition, seen it: the one acting if
    /// they are a person, the item's owner otherwise.
    pub(super) fn sweep_news(&mut self) {
        let fresh = news::stamp_arrivals(&mut self.world, crate::mail::now());
        for item in fresh {
            let actor = self.world.actor();
            let poster = if self.world.is_type(actor, crate::db::object::ObjType::Player) {
                actor
            } else {
                self.world.get(item).map_or(Dbref::NOTHING, |o| o.owner)
            };
            if poster.is_valid() {
                news::mark_seen(&mut self.world, poster, item);
            }
            self.tell_news(poster, item);
        }
    }

    /// Tell everybody here, but whoever posted it, that there is news.
    ///
    /// As a new letter is told: a notice that goes away by itself to a page,
    /// a line to everyone, and nothing at all to somebody who asked not to be
    /// disturbed — their bell still counts it.
    fn tell_news(&mut self, poster: Dbref, item: Dbref) {
        let Some(title) = self.world.get(item).map(|o| o.name.clone()) else { return };
        let from = self
            .world
            .get(poster)
            .map_or_else(|| "somebody".to_string(), |o| o.name.clone());
        let said = format!("News from {from}: {title}");
        for who in self.presence.connected() {
            if who == poster
                || !perm::may_run(&self.world, who, "@news")
                || self.world.get(who).is_some_and(|o| o.has_flag("HAVEN"))
            {
                continue;
            }
            for session in self.presence.sessions_for(who).to_vec() {
                if self.browsers.contains(&session.id) {
                    self.send_event(session.id, super::notice(&said));
                }
            }
            self.send_text(who, &format!("{said}. Type @news to read it."));
        }
    }

    /// Said on arrival: how much news is waiting, if any.
    /// To the connection that arrived only, as with letters.
    pub(super) fn remind_of_news(&mut self, who: Dbref, session: u64) {
        if !perm::may_run(&self.world, who, "@news") {
            return;
        }
        let count = news::unseen(&self.world, who).len();
        let said = match count {
            0 => return,
            1 => "There is 1 item of news you have not read.".to_string(),
            n => format!("There are {n} items of news you have not read."),
        };
        self.send_text_to_session(session, &format!("{said} Type @news to read, or open News."));
    }

    /// Everything waiting for somebody, newest first: their unread letters and
    /// the news they have not opened. The whole count, and at most
    /// `news.bell_items` of the items — a bubble of a thousand rows helps
    /// nobody.
    pub(super) fn notifications(&self, who: Dbref) -> (usize, Vec<serde_json::Value>) {
        let mut items: Vec<(i64, serde_json::Value)> = Vec::new();
        if let Some(mail) = self.mail.as_ref()
            && perm::may_run(&self.world, who, "@mail")
        {
            for letter in mail
                .folder(who, crate::mail::Folder::Inbox)
                .into_iter()
                .filter(|l| !l.read)
            {
                items.push((
                    letter.sent_at,
                    serde_json::json!({
                        "kind": "mail",
                        "id": letter.id,
                        "from": letter.from_name,
                        "subject": letter.subject,
                        "at": letter.sent_at,
                    }),
                ));
            }
        }
        if perm::may_run(&self.world, who, "@news") {
            for item in news::unseen(&self.world, who) {
                let from = self
                    .world
                    .get(item.author)
                    .map_or_else(String::new, |o| o.name.clone());
                let icon = self
                    .world
                    .get(item.id)
                    .map(|o| super::view::icon_for(&self.world, o))
                    .unwrap_or_default();
                items.push((
                    item.posted,
                    serde_json::json!({
                        "kind": "news",
                        "dbref": item.id.as_i64(),
                        "title": item.title,
                        "from": from,
                        "at": item.posted,
                        "icon": icon,
                    }),
                ));
            }
        }
        // Events whose reminder has gone out and which are not over.
        if perm::may_run(&self.world, who, "@calendar") {
            self.calendar_notices(who, &mut items);
        }
        // Pictures shown to a room, for as long as they last. They stay on the
        // list once opened, so they can be opened again, but only count while
        // they are new.
        for id in super::shared::all(&self.world) {
            if super::shared::receives(&self.world, &self.presence, who, id)
                && let Some(item) = super::shared::bell_item(&self.world, who, id)
            {
                items.push(item);
            }
        }
        items.sort_by(|a, b| b.0.cmp(&a.0));
        let count = items.iter().filter(|(_, v)| v["seen"] != true).count();
        let shown = self.config.news.bell_items;
        (count, items.into_iter().take(shown).map(|(_, v)| v).collect())
    }

    /// What the bell shows somebody. `show` asks the page to open it — a
    /// double-click from anywhere but the bar, where a click does that itself.
    pub(super) fn notifications_event(&self, who: Dbref, show: bool) -> serde_json::Value {
        let (count, items) = self.notifications(who);
        serde_json::json!({
            "type": "notifications",
            "count": count,
            "show": show,
            "items": items,
        })
    }

    /// Somebody opened something. If it was news, it is no longer news to them.
    pub(super) fn opened_news(&mut self, who: Dbref, item: Dbref) {
        if news::is_in_news(&self.world, item) && news::mark_seen(&mut self.world, who, item) {
            self.push_views();
        }
    }
}
