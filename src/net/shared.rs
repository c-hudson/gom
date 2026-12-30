//! Pictures shown to a room: dropped on the text window, kept on the bell.
//!
//! A shared picture is an object like any other with a picture on it — a Thing
//! owned by whoever shared it, standing nowhere — so everything pictures
//! already do comes with it for nothing: the blur until somebody approves it,
//! the approval queue, the address that changes when it is approved, and the
//! picture window with its sizing.
//!
//! What is its own is how long it lasts. It is kept for the **connections**
//! that were in the room when it was shared, and goes when the last of them
//! has closed. Connections rather than people, because somebody who logs in a
//! second time did not receive the picture on that second connection, and
//! keeping it alive for as long as they held any connection at all would let
//! it outlast everybody who ever saw it.
//!
//! Everything here is `_` attributes, which nobody can write — not even God —
//! so nobody can add themselves to the list of who received one.

use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use crate::session::Presence;

/// Every live shared picture, on the master room. A list kept rather than a
/// walk of the store, which is the whole store at a million objects.
const LIST: &str = "_SHARED_PICTURES";
/// The room it was shared in, for the bell to say where.
const ROOM: &str = "_SHARE_ROOM";
/// When, in seconds since 1970, which is what the bell sorts by.
const AT: &str = "_SHARE_AT";
/// The connections it was shared with, and has not yet lost.
const SESSIONS: &str = "_SHARE_SESSIONS";
/// Who has opened it, so it stops counting as new for them.
const SEEN: &str = "_SHARE_SEEN";
/// What the public address carries, so it cannot be guessed from the dbref.
const TOKEN: &str = "_SHARE_TOKEN";

/// Whether this object is a shared picture.
pub fn is_shared(world: &World, id: Dbref) -> bool {
    world
        .attr_value(id, TOKEN)
        .is_some_and(|token| !token.is_empty())
}

/// Every shared picture there is.
pub fn all(world: &World) -> Vec<Dbref> {
    world
        .attr_value(Dbref::MASTER, LIST)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|word| word.parse::<i64>().ok())
        .map(Dbref::new)
        .filter(|id| is_shared(world, *id))
        .collect()
}

fn set_all(world: &mut World, ids: &[Dbref]) {
    let text = ids
        .iter()
        .map(|id| id.as_i64().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let _ = world.set_attr_internal(Dbref::MASTER, LIST, text);
}

fn numbers(world: &World, id: Dbref, attribute: &str) -> Vec<u64> {
    world
        .attr_value(id, attribute)
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect()
}

fn set_numbers(world: &mut World, id: Dbref, attribute: &str, values: &[u64]) {
    let text = values
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let _ = world.set_attr_internal(id, attribute, text);
}

/// The connections a picture was shared with that are still open.
pub fn sessions(world: &World, id: Dbref) -> Vec<u64> {
    numbers(world, id, SESSIONS)
}

/// Make a shared picture out of one already prepared, and hand it to
/// everybody connected in `room`.
///
/// Every connection of everybody there, the sharer's own included: each of
/// them has been shown it, so each of them keeps it.
pub fn share(
    world: &mut World,
    presence: &Presence,
    who: Dbref,
    room: Dbref,
    derived: &crate::media::Derived,
) -> Result<Dbref, String> {
    let name = world
        .get(who)
        .map_or_else(|| "somebody".to_string(), |o| o.name.clone());
    let id = world
        .create(ObjType::Thing, format!("Picture shared by {name}"), who)
        .map_err(|e| e.to_string())?;
    // Standing nowhere: not in anybody's pockets, not on anybody's desktop.
    // It is reached from the bell and from the address, and from nowhere else.
    super::pictures::keep(world, id, who, "PICTURE", derived)?;

    let mut receivers: Vec<u64> = world
        .get(room)
        .map(|r| r.contents.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|one| world.is_type(*one, ObjType::Player))
        .flat_map(|one| presence.sessions_for(one).iter().map(|s| s.id).collect::<Vec<_>>())
        .collect();
    receivers.sort_unstable();
    receivers.dedup();

    let mut token = [0u8; 16];
    rand::fill(&mut token);
    let token: String = token.iter().map(|b| format!("{b:02x}")).collect();

    for (attribute, value) in [
        (ROOM, room.as_i64().to_string()),
        (AT, crate::mail::now().to_string()),
        (TOKEN, token),
        // Nobody has opened it yet, the sharer included: their bell counts it
        // like everybody else's, which is how they see that it went out.
        (SEEN, String::new()),
    ] {
        world
            .set_attr_internal(id, attribute, value)
            .map_err(|e| e.to_string())?;
    }
    set_numbers(world, id, SESSIONS, &receivers);

    let mut list = all(world);
    list.push(id);
    set_all(world, &list);
    Ok(id)
}

/// Whether somebody is one of the people a picture was shared with, on a
/// connection that is still open.
pub fn receives(world: &World, presence: &Presence, who: Dbref, id: Dbref) -> bool {
    let kept = sessions(world, id);
    presence
        .sessions_for(who)
        .iter()
        .any(|session| kept.contains(&session.id))
}

/// Whether somebody has opened it.
pub fn seen_by(world: &World, who: Dbref, id: Dbref) -> bool {
    world
        .attr_value(id, SEEN)
        .unwrap_or_default()
        .split_whitespace()
        .any(|word| word == who.as_i64().to_string())
}

/// Somebody has opened it. `true` if that is news.
pub fn mark_seen(world: &mut World, who: Dbref, id: Dbref) -> bool {
    if !is_shared(world, id) || seen_by(world, who, id) {
        return false;
    }
    let mut seen = world.attr_value(id, SEEN).unwrap_or_default().to_string();
    if !seen.is_empty() {
        seen.push(' ');
    }
    seen.push_str(&who.as_i64().to_string());
    world.set_attr_internal(id, SEEN, seen).is_ok()
}

/// What the bell says about one, for somebody it was shared with.
pub fn bell_item(world: &World, who: Dbref, id: Dbref) -> Option<(i64, serde_json::Value)> {
    let object = world.get(id)?;
    let at: i64 = object.attr_value(AT).unwrap_or_default().parse().unwrap_or(0);
    let from = world
        .get(object.owner)
        .map_or_else(String::new, |o| o.name.clone());
    let room = object
        .attr_value(ROOM)
        .unwrap_or_default()
        .parse::<i64>()
        .ok()
        .map(Dbref::new)
        .and_then(|r| world.get(r))
        .map_or_else(String::new, |r| r.name.clone());
    Some((
        at,
        serde_json::json!({
            "kind": "picture",
            "dbref": id.as_i64(),
            "from": from,
            "where": room,
            "at": at,
            "icon": super::view::icon_for(world, object),
            "seen": seen_by(world, who, id),
        }),
    ))
}

/// A connection has closed, or turned out never to have been one of these.
///
/// Returns the pictures that nobody is left holding.
pub fn forget_session(world: &mut World, session: u64) -> Vec<Dbref> {
    let mut emptied = Vec::new();
    for id in all(world) {
        let mut kept = sessions(world, id);
        let before = kept.len();
        kept.retain(|s| *s != session);
        if kept.len() != before {
            set_numbers(world, id, SESSIONS, &kept);
        }
        if kept.is_empty() {
            emptied.push(id);
        }
    }
    emptied
}

/// Drop every connection that is no longer open, and return the pictures
/// nobody is left holding.
///
/// For a world that has just started: whatever closed while there was no
/// world to hear it — every connection, when the gate itself was restarted —
/// is forgotten here.
pub fn prune(world: &mut World, presence: &Presence) -> Vec<Dbref> {
    let live: Vec<u64> = presence
        .connected()
        .into_iter()
        .flat_map(|who| presence.sessions_for(who).iter().map(|s| s.id).collect::<Vec<_>>())
        .collect();
    let mut emptied = Vec::new();
    for id in all(world) {
        let mut kept = sessions(world, id);
        let before = kept.len();
        kept.retain(|s| live.contains(s));
        if kept.len() != before {
            set_numbers(world, id, SESSIONS, &kept);
        }
        if kept.is_empty() {
            emptied.push(id);
        }
    }
    emptied
}

/// Get rid of one: its files, the object, and its place in the list.
pub fn expire(world: &mut World, id: Dbref) {
    let list: Vec<Dbref> = all(world).into_iter().filter(|one| *one != id).collect();
    set_all(world, &list);
    if world.exists(id) {
        let _ = super::pictures::remove(world, id);
        let _ = world.destroy(id);
    }
}

/// The address of one, for a line of text — or `None` when the master room
/// has not been told this server's `Hostname`.
pub fn link(world: &World, port: u16, id: Dbref) -> Option<String> {
    let host = world.attr_value(Dbref::MASTER, "HOSTNAME")?.trim().to_string();
    if host.is_empty() {
        return None;
    }
    let token = world.attr_value(id, TOKEN)?;
    Some(format!("http://{host}:{port}/shared/{}/{token}", id.as_i64()))
}

/// The world's half of `/shared/<n>/<token>`, which needs no login.
///
/// Somebody at a terminal has no browser cookie, and it is them the address
/// in the text line is for. So the token is the permission, and what comes
/// back is exactly what a stranger would be shown: blurred until approved.
pub fn answer_link(world: &World, path: &str) -> Option<super::pictures::Errand> {
    let rest = path.strip_prefix("/shared/")?;
    let (number, token) = rest.split_once('/')?;
    let id = Dbref::new(number.parse().ok()?);
    if !is_shared(world, id) || world.attr_value(id, TOKEN)? != token {
        return None;
    }
    super::pictures::errand_for(world, Dbref::NOTHING, id, false, false)
}

/// How long a world waits before deciding which connections did not come back.
///
/// Past the thirty seconds the gate gives itself to hand its connections to a
/// new world, so nobody still being introduced is taken for gone.
const REJOIN_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

impl super::Hub {
    /// A connection has closed, or has just opened and so was never shown
    /// anything. Whatever nobody is left holding goes.
    pub fn lose_shares(&mut self, session: u64) {
        let emptied = forget_session(&mut self.world, session);
        if emptied.is_empty() {
            return;
        }
        for id in emptied {
            expire(&mut self.world, id);
        }
        self.push_views();
    }

    /// Once, a minute after starting: forget every connection that did not
    /// come back to this world.
    pub fn prune_shares_once(&mut self) {
        if self.shares_pruned || self.started.elapsed() < REJOIN_GRACE {
            return;
        }
        self.shares_pruned = true;
        let emptied = prune(&mut self.world, &self.presence);
        if emptied.is_empty() {
            return;
        }
        for id in emptied {
            expire(&mut self.world, id);
        }
        self.push_views();
    }

    /// Whether somebody may open this. Anything that is not a shared picture,
    /// yes; one that is, only for the people it was shared with and for
    /// whoever may approve it.
    pub(super) fn may_open_share(&self, who: Dbref, id: Dbref) -> bool {
        !is_shared(&self.world, id)
            || receives(&self.world, &self.presence, who, id)
            || crate::perm::may_moderate(&self.world, who)
    }

    /// Somebody opened one: it stays on their bell, but is no longer new.
    pub(super) fn opened_share(&mut self, who: Dbref, id: Dbref) {
        if mark_seen(&mut self.world, who, id) {
            self.push_views();
        }
    }

    /// Tell the room a picture has been shared, with where to see it for
    /// anybody at a terminal.
    pub fn announce_share(&mut self, who: Dbref, id: Dbref, port: u16) {
        let Some(sharer) = self.world.get(who) else { return };
        let (name, room) = (sharer.name.clone(), sharer.location);
        let tail = match link(&self.world, port, id) {
            Some(url) => format!(" ({url})"),
            None => String::new(),
        };
        self.send_text(who, &format!("You share a picture{tail}."));
        let mut out = crate::cmd::Output::new();
        out.to_room(&self.world, room, &[who], format!("{name} shares a picture{tail}."));
        self.deliver_from(&out, who, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;

    fn derived() -> crate::media::Derived {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(8, 6, image::Rgb([200, 30, 30]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        crate::media::derive(&png, crate::media::Purpose::Picture, &Default::default()).unwrap()
    }

    fn scene() -> (World, Presence, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        // Leaked rather than returned: the directory has to outlive the world,
        // and every test here would otherwise carry it around unused.
        let dir = Box::leak(Box::new(crate::db::blob::scratch::Dir::new()));
        w.attach_blobs(dir.blobs());
        crate::perm::profile::seed(&mut w);
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        for who in [alice, bob] {
            crate::perm::profile::assign(&mut w, who, &["builder".into()]).unwrap();
            w.move_to(who, Dbref::LIMBO).unwrap();
        }
        (w, Presence::new(), alice, bob)
    }

    #[test]
    fn it_lasts_as_long_as_the_connections_it_was_shown_to() {
        let (mut w, mut p, alice, bob) = scene();
        let a1 = p.connect(alice, "a");
        let a2 = p.connect(alice, "a");
        let b1 = p.connect(bob, "b");
        let id = share(&mut w, &p, alice, Dbref::LIMBO, &derived()).unwrap();
        assert!(receives(&w, &p, bob, id));

        // A connection Bob opens afterwards was never shown it.
        let b2 = p.connect(bob, "b");
        assert!(forget_session(&mut w, a1).is_empty());
        assert!(forget_session(&mut w, b1).is_empty());
        p.disconnect(bob, b1);
        assert!(!receives(&w, &p, bob, id), "a later login counted");
        assert_eq!(forget_session(&mut w, b2), Vec::<Dbref>::new());

        assert_eq!(forget_session(&mut w, a2), vec![id]);
        expire(&mut w, id);
        assert!(!w.exists(id));
        assert!(all(&w).is_empty());
    }

    #[test]
    fn a_world_that_restarts_forgets_connections_that_are_gone() {
        let (mut w, mut p, alice, _) = scene();
        p.connect(alice, "a");
        let id = share(&mut w, &p, alice, Dbref::LIMBO, &derived()).unwrap();
        assert!(prune(&mut w, &p).is_empty());
        assert_eq!(prune(&mut w, &Presence::new()), vec![id]);
    }

    #[test]
    fn the_address_needs_a_hostname_and_the_right_token() {
        let (mut w, mut p, alice, _) = scene();
        p.connect(alice, "a");
        let id = share(&mut w, &p, alice, Dbref::LIMBO, &derived()).unwrap();
        assert_eq!(link(&w, 4201, id), None);

        w.set_attr_internal(Dbref::MASTER, "HOSTNAME", "mud.example.org").unwrap();
        let url = link(&w, 4201, id).unwrap();
        let path = url.strip_prefix("http://mud.example.org:4201").unwrap();
        assert!(answer_link(&w, path).is_some());
        assert!(answer_link(&w, &format!("/shared/{}/nottheone", id.as_i64())).is_none());

        expire(&mut w, id);
        assert!(answer_link(&w, path).is_none());
    }

    #[test]
    fn opening_it_is_remembered_for_each_person_the_sharer_included() {
        let (mut w, mut p, alice, bob) = scene();
        p.connect(alice, "a");
        p.connect(bob, "b");
        let id = share(&mut w, &p, alice, Dbref::LIMBO, &derived()).unwrap();
        assert!(!seen_by(&w, alice, id));
        assert!(!seen_by(&w, bob, id));
        assert!(mark_seen(&mut w, alice, id));
        assert!(mark_seen(&mut w, bob, id));
        assert!(!mark_seen(&mut w, bob, id));
        assert!(seen_by(&w, bob, id));
    }
}
