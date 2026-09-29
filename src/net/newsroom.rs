//! News and the Notifications bell: the world's half.
//!
//! News itself is in the world (`db::news`); this is telling people about it,
//! and adding it up with their letters for the bell.

use super::Hub;
use crate::db::news;
use crate::db::object::Dbref;
use crate::perm;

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
    pub(super) fn remind_of_news(&mut self, who: Dbref) {
        if !perm::may_run(&self.world, who, "@news") {
            return;
        }
        let count = news::unseen(&self.world, who).len();
        let said = match count {
            0 => return,
            1 => "There is 1 item of news you have not read.".to_string(),
            n => format!("There are {n} items of news you have not read."),
        };
        self.send_text(who, &format!("{said} Type @news to read, or open News."));
    }

    /// Somebody opened something. If it was news, it is no longer news to them.
    pub(super) fn opened_news(&mut self, who: Dbref, item: Dbref) {
        if news::is_in_news(&self.world, item) && news::mark_seen(&mut self.world, who, item) {
            self.push_views();
        }
    }
}
