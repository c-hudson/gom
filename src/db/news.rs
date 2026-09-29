//! News: a folder in the master room, whose contents are news for everybody.
//!
//! Anything put in it — by dragging, by `@news/post`, by anything that moves
//! a thing — is an item. It is stamped with when it arrived the first time it
//! is seen there, and that stamp is what makes it news: everybody who has not
//! opened it since is told about it and has it counted on their bell.
//!
//! Who may put things in is the folder's receive lock (`perm::lock`), which
//! the server gives it when it makes it and nobody after.
//!
//! What each person has read is kept on them, as the items' dbrefs paired with
//! the stamp they had when read. The pair rather than the dbref alone, because
//! dbrefs are reused: something destroyed and its number handed to a new item
//! should be news, not something already read.

use super::bootstrap::TOOL_ATTR;
use super::object::{Dbref, ObjType};
use super::world::World;

/// What News is marked with, among the seeded tools.
pub const TOOL: &str = "news";
/// When an item arrived in News, in seconds since the epoch.
pub const POSTED: &str = "_POSTED";
/// What a person has read: `#dbref:posted`, separated by spaces.
pub const SEEN: &str = "_NEWS_SEEN";

/// The News folder, if the world has one.
///
/// The shortcut bar first, where it is seeded and almost certainly still is;
/// the whole world only if somebody has moved it.
pub fn find(world: &World) -> Option<Dbref> {
    let is_news = |id: &Dbref| {
        world
            .get(*id)
            .is_some_and(|o| o.attr_value(TOOL_ATTR).unwrap_or_default() == TOOL)
    };
    world
        .get(Dbref::MASTER)
        .and_then(|m| m.contents.iter().copied().find(is_news))
        .or_else(|| world.iter().map(|o| o.id).find(is_news))
}

/// One item of news.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: Dbref,
    pub title: String,
    /// Whose it is, which is who posted it.
    pub author: Dbref,
    /// When it arrived; 0 until it has been stamped.
    pub posted: i64,
}

fn posted(world: &World, id: Dbref) -> Option<i64> {
    world.attr_value(id, POSTED)?.trim().parse().ok()
}

/// Everything in News, newest first.
///
/// Things only: a person standing in the folder is not news, and neither is
/// anything DARK.
pub fn items(world: &World) -> Vec<Item> {
    let Some(news) = find(world) else { return Vec::new() };
    let Some(folder) = world.get(news) else { return Vec::new() };
    let mut items: Vec<Item> = folder
        .contents
        .iter()
        .filter_map(|id| world.get(*id))
        .filter(|o| o.otype == ObjType::Thing && !o.has_flag("DARK"))
        .map(|o| Item {
            id: o.id,
            title: o.name.clone(),
            author: o.owner,
            posted: posted(world, o.id).unwrap_or(0),
        })
        .collect();
    items.sort_by(|a, b| b.posted.cmp(&a.posted).then(b.id.cmp(&a.id)));
    items
}

fn seen_pairs(world: &World, who: Dbref) -> Vec<(Dbref, i64)> {
    world
        .attr_value(who, SEEN)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|pair| {
            let (id, at) = pair.split_once(':')?;
            Some((id.parse().ok()?, at.parse().ok()?))
        })
        .collect()
}

pub fn is_seen(world: &World, who: Dbref, item: &Item) -> bool {
    seen_pairs(world, who).contains(&(item.id, item.posted))
}

/// What somebody has not read yet, newest first.
pub fn unseen(world: &World, who: Dbref) -> Vec<Item> {
    let seen = seen_pairs(world, who);
    items(world)
        .into_iter()
        .filter(|item| !seen.contains(&(item.id, item.posted)))
        .collect()
}

/// Is this thing an item of news?
pub fn is_in_news(world: &World, id: Dbref) -> bool {
    let Some(news) = find(world) else { return false };
    world
        .get(id)
        .is_some_and(|o| o.location == news && o.otype == ObjType::Thing)
}

/// Note that somebody has read an item. `false` if they already had.
///
/// What is kept is pruned to what is still in News, so the list is as long as
/// the folder and no longer, however much has come and gone.
pub fn mark_seen(world: &mut World, who: Dbref, id: Dbref) -> bool {
    let all = items(world);
    let Some(item) = all.iter().find(|i| i.id == id) else { return false };
    let mut seen: Vec<(Dbref, i64)> = seen_pairs(world, who)
        .into_iter()
        .filter(|pair| all.iter().any(|i| (i.id, i.posted) == *pair))
        .collect();
    if seen.contains(&(item.id, item.posted)) {
        return false;
    }
    seen.push((item.id, item.posted));
    let text: Vec<String> = seen.iter().map(|(id, at)| format!("{id}:{at}")).collect();
    world.set_attr_internal(who, SEEN, text.join(" ")).is_ok()
}

/// Stamp whatever has arrived in News since last asked, and say what it was.
pub fn stamp_arrivals(world: &mut World, now: i64) -> Vec<Dbref> {
    let fresh: Vec<Dbref> = items(world)
        .into_iter()
        .filter(|item| posted(world, item.id).is_none())
        .map(|item| item.id)
        .collect();
    for id in &fresh {
        let _ = world.set_attr_internal(*id, POSTED, now.to_string());
    }
    fresh
}

/// Forget everything somebody has read — for a guest, whose character is
/// handed to the next visitor, who has read nothing.
pub fn forget(world: &mut World, who: Dbref) {
    if world.attr_value(who, SEEN).is_some_and(|v| !v.is_empty()) {
        let _ = world.set_attr_internal(who, SEEN, "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::{bootstrap, seed_admin_tools};

    fn world() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        seed_admin_tools(&mut w);
        let ada = w.create_self_owned(ObjType::Player, "Ada").unwrap();
        let news = find(&w).expect("News is seeded");
        (w, ada, news)
    }

    fn post(w: &mut World, news: Dbref, title: &str, at: i64) -> Dbref {
        let id = w.create(ObjType::Thing, title, Dbref::GOD).unwrap();
        w.move_to(id, news).unwrap();
        assert_eq!(stamp_arrivals(w, at), vec![id]);
        id
    }

    #[test]
    fn news_is_what_nobody_has_read() {
        let (mut w, ada, news) = world();
        assert!(unseen(&w, ada).is_empty());
        let first = post(&mut w, news, "Opening", 100);
        let second = post(&mut w, news, "Hours", 200);
        let titles: Vec<String> = unseen(&w, ada).into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["Hours", "Opening"], "newest first");

        assert!(mark_seen(&mut w, ada, first));
        assert!(!mark_seen(&mut w, ada, first), "once is enough");
        assert_eq!(unseen(&w, ada).len(), 1);
        assert!(is_in_news(&w, second));
        assert!(!is_in_news(&w, ada));

        // Stamped once: asking again finds nothing new.
        assert!(stamp_arrivals(&mut w, 300).is_empty());
    }

    #[test]
    fn a_number_used_again_is_news_again() {
        let (mut w, ada, news) = world();
        let first = post(&mut w, news, "Old", 100);
        mark_seen(&mut w, ada, first);
        w.destroy(first).unwrap();
        let again = post(&mut w, news, "New", 200);
        assert_eq!(unseen(&w, ada).len(), 1, "{again} read as already seen");
    }

    #[test]
    fn what_has_gone_is_forgotten() {
        let (mut w, ada, news) = world();
        let a = post(&mut w, news, "A", 1);
        let b = post(&mut w, news, "B", 2);
        mark_seen(&mut w, ada, a);
        w.move_to(a, Dbref::LIMBO).unwrap();
        mark_seen(&mut w, ada, b);
        assert_eq!(w.attr_value(ada, SEEN), Some(format!("{b}:2").as_str()));
        forget(&mut w, ada);
        assert_eq!(unseen(&w, ada).len(), 1);
    }
}
