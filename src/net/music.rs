//! What a sound player is playing, and where that is heard.
//!
//! A playlist is two things joined: the lines written in the object's `TEXT`,
//! which are URLs, and the tracks that have been dropped into it, which are
//! things inside it carrying a sound. Both are entries; neither is more real
//! than the other.
//!
//! Playback itself is **not written down**. It lives on the `Hub` and dies with
//! the world that held it, which is the right answer for something whose whole
//! content is "where in this song are we now": a position journalled on every
//! drag of a handle would be a change record per frame, and a server that came
//! back up mid-song would be claiming to know something it does not.
//!
//! The clock is one number per event. Each listener works out where they should
//! be from the offset and how long ago the event arrived, so what enters the
//! answer is the network's few tens of milliseconds and not the difference
//! between two machines' idea of the time.

use serde_json::json;

use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;

/// One entry in a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// Where the sound comes from: a URL somebody wrote, or `/sound/<n>`.
    pub src: String,
    /// What to show in the list.
    pub name: String,
    /// The track object, when this entry is one. `None` for a written URL.
    pub dbref: Option<Dbref>,
    /// Set for a track that has been uploaded and not yet approved. It is in
    /// the list, and it is greyed out, and it will not play — saying nothing at
    /// all about it would look like the upload had failed.
    pub waiting: bool,
    /// Whether this is something to look at as well as hear.
    ///
    /// Only ever set for a track this server is storing, where it comes from
    /// the type the server itself chose. A written URL is left `false` and the
    /// page works it out: only the page knows what a browser can play, and the
    /// server has nothing to go on but the text of an address.
    pub video: bool,
}

/// What is playing on one object, and since when.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Playing {
    /// Which entry in the playlist.
    pub track: usize,
    /// Epoch milliseconds when this stretch of playing began.
    pub since: i64,
    /// How far into the track that moment was, in seconds.
    pub offset: f64,
    pub paused: bool,
}

/// What a room is playing: which player object, and where in it.
///
/// The player is carried alongside the position because the state is now kept
/// per **room** rather than per object — a room plays one thing at a time, so
/// starting something is replacing whatever the room had, and the entry has to
/// say what that was.
///
/// Keyed by object, two jukeboxes in one room both played, both broadcast, and
/// `tell_sound_here` sent one event per player in whatever order the map
/// happened to be in. There was no rule to enforce loosely; there was no rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sounding {
    /// The object whose playlist this is.
    pub player: Dbref,
    /// Who put this on.
    ///
    /// Anybody in the room may work the controls — it is a jukebox — but only
    /// the person who started something has closing the window mean stopping
    /// it. For everybody else closing a window is closing a window, which is
    /// the difference between putting the record away and leaving the room.
    ///
    /// Carried across pausing, seeking and skipping: those are working the
    /// record that is on, not putting a new one on. It changes when playback
    /// begins again, which is when somebody has genuinely chosen what plays.
    pub started_by: Dbref,
    pub state: Playing,
}

impl Playing {
    /// Where in the track this is, now.
    pub fn at(&self, now: i64) -> f64 {
        if self.paused {
            return self.offset;
        }
        self.offset + ((now - self.since) as f64 / 1000.0).max(0.0)
    }
}

/// Epoch milliseconds, which is the one thing both ends can agree to count in.
pub fn now_ms() -> i64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

/// The room something is ultimately standing in.
///
/// Walks outward, because a player may sit inside a folder inside a room and
/// the music is still heard by the people in the room. Bounded rather than
/// trusted: containment cannot loop, and a walk that would hang the server if
/// it ever did is not worth the saving.
pub fn room_of(world: &World, id: Dbref) -> Option<Dbref> {
    let mut at = id;
    for _ in 0..32 {
        let object = world.get(at)?;
        if object.otype == ObjType::Room {
            return Some(at);
        }
        if object.location == Dbref::NOTHING {
            return None;
        }
        at = object.location;
    }
    None
}

/// Whether this person is close enough to work the controls.
///
/// Anybody in the room. It is a jukebox: whoever is standing there can change
/// the record, the same way anybody present can join in a game of Connect Four.
pub fn within_reach(world: &World, who: Dbref, player: Dbref) -> bool {
    match (room_of(world, who), room_of(world, player)) {
        (Some(theirs), Some(its)) => theirs == its,
        _ => false,
    }
}

/// Whether an object is meant to be a sound player at all.
///
/// Its `VIEW`, and nothing else. That is what makes this something anybody can
/// build rather than one blessed object: set the view and the thing is a
/// player, whatever it is otherwise called or however it got there.
pub fn is_player(world: &World, id: Dbref) -> bool {
    let asked = world.attr_value(id, "VIEW").unwrap_or_default();
    let asked = asked.trim();
    // Two words for one window. `media` is what it is called now; `sound` is
    // what every jukebox in every world already says, and none of them should
    // stop working because the thing plays films as well.
    asked.eq_ignore_ascii_case("media") || asked.eq_ignore_ascii_case("sound")
}

/// Everything this player would play, in order.
///
/// Written URLs first, then whatever has been dropped in. Both in an order
/// that does not wander: the lines as they were typed, and the tracks by
/// dbref, so two people looking at the same player are looking at the same
/// list and a position in it means the same thing to both.
pub fn playlist(world: &World, player: Dbref) -> Vec<Track> {
    let mut list = Vec::new();
    let Some(object) = world.get(player) else {
        return list;
    };

    for line in object.attr_value("TEXT").unwrap_or_default().lines() {
        let line = line.trim();
        // A blank line is spacing, and a `#` line is somebody's note to
        // themselves. Neither is a song.
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !playable_url(line) {
            continue;
        }
        list.push(Track {
            name: pretty_url(line),
            src: line.to_string(),
            dbref: None,
            waiting: false,
            video: false,
        });
    }

    let mut inside: Vec<Dbref> = object.contents.clone();
    inside.sort();
    for id in inside {
        let Some(thing) = world.get(id) else { continue };
        let state = thing.attr_value("_SND_STATE").unwrap_or_default();
        if state.is_empty() {
            continue;
        }
        list.push(Track {
            src: format!("/sound/{}", id.as_i64()),
            name: {
                let named = thing.attr_value("_SND_NAME").unwrap_or_default();
                if named.is_empty() {
                    thing.name.clone()
                } else {
                    named.to_string()
                }
            },
            dbref: Some(id),
            waiting: state == "pending",
            video: crate::net::sounds::is_video(
                thing.attr_value("_SND_TYPE").unwrap_or_default(),
            ),
        });
    }
    list
}

/// Whether this object is the approval queue rather than an ordinary jukebox.
///
/// One flag, set by the server when it seeds the thing. A playlist that is
/// "everything waiting to be judged" is not a playlist anybody wrote, so it
/// cannot come from `TEXT` — and it must not be something an ordinary player
/// can be turned into by setting an attribute.
pub fn is_queue(world: &World, id: Dbref) -> bool {
    world.attr_value(id, "_TOOL").unwrap_or_default() == "sound-approval"
}

/// Everything waiting to be approved, as a playlist.
///
/// The addresses carry `review=1`, which is what lets a moderator hear a sound
/// nobody else can. It is a request and not a permission: the world checks
/// separately that whoever asked may actually approve, so the flag on its own
/// gets nobody anything.
pub fn pending_list(world: &World) -> Vec<Track> {
    crate::net::pictures::waiting_sounds(world)
        .into_iter()
        .filter_map(|id| {
            let thing = world.get(id)?;
            let named = thing.attr_value("_SND_NAME").unwrap_or_default();
            Some(Track {
                src: format!("/sound/{}?review=1", id.as_i64()),
                name: if named.is_empty() {
                    thing.name.clone()
                } else {
                    named.to_string()
                },
                dbref: Some(id),
                // Every one of them is. The window uses this to know it is
                // looking at a queue rather than at music.
                waiting: true,
                video: crate::net::sounds::is_video(
                    thing.attr_value("_SND_TYPE").unwrap_or_default(),
                ),
            })
        })
        .collect()
}

/// Whether a line is something a page may be asked to load.
///
/// `TEXT` is writable by anybody who can `@set` the object, so this is the one
/// place standing between a playlist and whatever somebody types into it. Only
/// `http` and `https`: `javascript:` and `data:` are the two that turn a
/// playlist into a way of running things in somebody else's page, and `file:`
/// is a way of asking their browser about their own disk.
pub fn playable_url(line: &str) -> bool {
    let lowered = line.trim().to_lowercase();
    lowered.starts_with("https://") || lowered.starts_with("http://")
}

/// What a track is, and the id inside it where there is one.
///
/// `youtube`, `vimeo`, `hls`, `video` or `audio`. The page used to work this
/// out with four families of regular expression over the same text this half
/// already has — and the comment on the one it kept said as much: "the server
/// has nothing to go on for a written URL but the text of it". Neither has the
/// page, and only one of them needs to know.
///
/// `video` says the *stored file* is something to look at, which is decided
/// from its bytes on upload. A written address has only its own text to go on,
/// which is what the rest of this reads.
pub fn kind_of(src: &str, video: bool) -> (&'static str, String) {
    if let Some(id) = youtube_id(src) {
        return ("youtube", id);
    }
    if let Some(id) = vimeo_id(src) {
        return ("vimeo", id);
    }
    if is_hls(src) {
        return ("hls", String::new());
    }
    if video || looks_watchable(src) {
        return ("video", String::new());
    }
    ("audio", String::new())
}

/// Split a web address into its host and the rest.
///
/// The host is lowered because a host is not case-sensitive; the path is not,
/// because a YouTube id is eleven characters of exactly one case.
fn split_url(url: &str) -> Option<(String, &str)> {
    let text = url.trim();
    let at = text.find("://")?;
    let scheme = &text[..at];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = &text[at + 3..];
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    Some((host.to_lowercase(), path))
}

/// The part of a path before any query or fragment.
fn bare(path: &str) -> &str {
    path.split(['?', '#']).next().unwrap_or(path)
}

/// A YouTube video id, if this address names one.
///
/// The three spellings people actually paste: the short link, a watch page,
/// and the embed, shorts and live paths. Held to what an id can be made of, so
/// that a link ending in something else cannot become part of a URL this page
/// then loads.
fn youtube_id(url: &str) -> Option<String> {
    let (host, path) = split_url(url)?;
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let found = if host == "youtu.be" {
        bare(path).split('/').next().unwrap_or_default().to_string()
    } else if host == "youtube.com" || host == "m.youtube.com" {
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        match bare(first) {
            "watch" => path
                .split_once('?')
                .map(|(_, query)| query)
                .unwrap_or_default()
                .split('&')
                .find_map(|pair| pair.strip_prefix("v="))
                .unwrap_or_default()
                .to_string(),
            "embed" | "shorts" | "live" => {
                bare(rest).split('/').next().unwrap_or_default().to_string()
            }
            _ => String::new(),
        }
    } else {
        String::new()
    };

    let ok = (6..=20).contains(&found.chars().count())
        && found
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then_some(found)
}

/// A Vimeo video id, if this address names one.
///
/// By host rather than by looking for the word anywhere in the text, which is
/// what the page did: an address that merely mentioned vimeo.com would have
/// been read as a Vimeo film.
fn vimeo_id(url: &str) -> Option<String> {
    let (host, path) = split_url(url)?;
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = bare(path);
    let digits = if host == "player.vimeo.com" {
        path.strip_prefix("video/")?
    } else if host == "vimeo.com" {
        path.strip_prefix("channels/")
            .and_then(|rest| rest.split_once('/'))
            .map_or(path, |(_, id)| id)
    } else {
        return None;
    };
    let digits = digits.split('/').next().unwrap_or_default();
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
        .then(|| digits.to_string())
}

/// A live stream: a playlist a browser follows rather than a file it fetches.
fn is_hls(url: &str) -> bool {
    let text = url.split('#').next().unwrap_or(url);
    bare(text).to_lowercase().ends_with(".m3u8")
}

/// Whether a written address looks like something with a picture in it.
fn looks_watchable(url: &str) -> bool {
    let path = bare(url).to_lowercase();
    [".mp4", ".webm", ".ogv", ".m4v", ".mov"]
        .iter()
        .any(|end| path.ends_with(end))
}

/// A name for a URL nobody gave a name to: the last part of the path.
fn pretty_url(url: &str) -> String {
    let after = url.split("://").nth(1).unwrap_or(url);
    let path = after.split(['?', '#']).next().unwrap_or(after);
    let last = path.rsplit('/').find(|part| !part.is_empty());
    match last {
        Some(name) if name.contains('.') => name
            .rsplit_once('.')
            .map_or(name, |(stem, _)| stem)
            .to_string(),
        Some(name) => name.to_string(),
        None => url.to_string(),
    }
}

/// What the page is told about a player, whether or not anything is playing.
pub fn event(world: &World, player: Dbref, state: Option<&Playing>, now: i64) -> serde_json::Value {
    let queue = is_queue(world, player);
    let list = if queue {
        pending_list(world)
    } else {
        playlist(world, player)
    };
    let entries: Vec<serde_json::Value> = list
        .iter()
        .map(|track| {
            // What kind of thing it is, worked out from the same text the page
            // was working it out from — and the id inside it, so the page can
            // build the embed without parsing the address again.
            let (kind, id) = kind_of(&track.src, track.video);
            json!({
                "src": track.src,
                "name": track.name,
                "dbref": track.dbref.map(|d| d.as_i64()),
                "waiting": track.waiting,
                "video": track.video,
                "kind": kind,
                "id": id,
            })
        })
        .collect();
    json!({
        "type": "sound",
        "dbref": player.as_i64(),
        "name": world.get(player).map(|o| o.name.clone()).unwrap_or_default(),
        "tracks": entries,
        // A queue is judged, not listened to: the window shows Approve and
        // Delete against each row, and nothing here is broadcast to a room.
        "review": queue,
        "track": state.map(|s| s.track),
        "playing": state.is_some_and(|s| !s.paused),
        "at": state.map_or(0.0, |s| s.at(now)),
        // The one number the clock rests on. A listener works out where they
        // should be from this and how long ago it arrived, so what enters the
        // answer is the network and not two machines disagreeing about the time.
        "now": now,
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_youtube_link_is_read_the_three_ways_people_paste_one() {
        for url in [
            "https://youtu.be/dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://m.youtube.com/watch?feature=share&v=dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "https://youtube.com/shorts/dQw4w9WgXcQ",
            "https://youtube.com/live/dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?t=42",
        ] {
            assert_eq!(kind_of(url, false), ("youtube", "dQw4w9WgXcQ".into()), "{url}");
        }
        // An id is held to what an id is made of, so nothing else can become
        // part of an address the page then loads.
        assert_eq!(kind_of("https://youtu.be/../../etc", false).0, "audio");
        assert_eq!(kind_of("https://youtu.be/short", false).0, "audio");
    }

    #[test]
    fn a_vimeo_link_is_read_by_its_host_and_not_by_the_word() {
        assert_eq!(kind_of("https://vimeo.com/123456", false), ("vimeo", "123456".into()));
        assert_eq!(
            kind_of("https://vimeo.com/channels/staffpicks/987654", false),
            ("vimeo", "987654".into())
        );
        assert_eq!(
            kind_of("https://player.vimeo.com/video/555", false),
            ("vimeo", "555".into())
        );
        // The page looked for the word anywhere in the text, so an address
        // that merely mentioned it was read as a film.
        assert_eq!(kind_of("https://example.com/vimeo.com/123", false).0, "audio");
    }

    #[test]
    fn everything_else_is_a_stream_a_film_or_a_song() {
        assert_eq!(kind_of("https://example.com/live/x.m3u8", false).0, "hls");
        assert_eq!(kind_of("https://example.com/live/x.M3U8?t=1", false).0, "hls");
        assert_eq!(kind_of("https://example.com/a.mp4", false).0, "video");
        assert_eq!(kind_of("https://example.com/a.MOV?x=1", false).0, "video");
        assert_eq!(kind_of("https://example.com/a.mp3", false).0, "audio");
        // A stored file says what it is from its own bytes, which beats
        // guessing from a name that need not have one.
        assert_eq!(kind_of("/sound/42", true).0, "video");
        assert_eq!(kind_of("/sound/42", false).0, "audio");
        // Nothing that is not a web address is any of them.
        assert_eq!(kind_of("javascript:alert(1)", false).0, "audio");
        assert_eq!(kind_of("", false).0, "audio");
    }
    use super::*;
    use crate::db::bootstrap::bootstrap;

    fn scene() -> (World, Dbref) {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        let player = world
            .create(ObjType::Thing, "Jukebox", Dbref::GOD)
            .unwrap();
        world.move_to(player, Dbref::LIMBO).unwrap();
        world.set_attr(player, "VIEW", "sound", Dbref::GOD).unwrap();
        (world, player)
    }

    fn track_of(world: &mut World, into: Dbref, name: &str, state: &str) -> Dbref {
        let id = world.create(ObjType::Thing, name, Dbref::GOD).unwrap();
        world.move_to(id, into).unwrap();
        world.set_attr_internal(id, "_SND_STATE", state).unwrap();
        world.set_attr_internal(id, "_SND_NAME", name).unwrap();
        id
    }

    #[test]
    fn a_playlist_is_what_was_written_and_what_was_dropped_in() {
        let (mut world, player) = scene();
        world
            .set_attr(
                player,
                "TEXT",
                "https://example.org/music/one.mp3\n\n# a note to myself\nhttps://example.org/two.ogg",
                Dbref::GOD,
            )
            .unwrap();
        let dropped = track_of(&mut world, player, "Etude", "approved");

        let list = playlist(&world, player);
        assert_eq!(list.len(), 3, "{list:?}");
        assert_eq!(list[0].name, "one");
        assert_eq!(list[1].name, "two");
        assert_eq!(list[2].src, format!("/sound/{}", dropped.as_i64()));
        assert_eq!(list[2].name, "Etude");
        // A blank line is spacing and a `#` line is somebody's note. Neither is
        // a song.
        assert!(list.iter().all(|t| !t.name.contains("note")));
    }

    #[test]
    fn only_a_scheme_a_page_may_follow_gets_into_a_playlist() {
        // `TEXT` is writable by anybody who can `@set` the object, so this is
        // the one thing standing between a playlist and whatever gets typed
        // into it.
        assert!(playable_url("https://example.org/a.mp3"));
        assert!(playable_url("HTTP://example.org/a.mp3"));
        assert!(!playable_url("javascript:alert(1)"));
        assert!(!playable_url("data:audio/mpeg;base64,AAAA"));
        assert!(!playable_url("file:///etc/passwd"));
        assert!(!playable_url("/sound/5"));
        assert!(!playable_url("just some words"));

        let (mut world, player) = scene();
        world
            .set_attr(player, "TEXT", "javascript:alert(1)\ndata:audio/mp3,AA", Dbref::GOD)
            .unwrap();
        assert!(playlist(&world, player).is_empty());
    }

    #[test]
    fn a_track_waiting_for_approval_is_listed_and_marked() {
        // Saying nothing at all about it would look like the upload failed.
        let (mut world, player) = scene();
        track_of(&mut world, player, "Not yet", "pending");
        let list = playlist(&world, player);
        assert_eq!(list.len(), 1);
        assert!(list[0].waiting, "a pending track is not marked");
    }

    #[test]
    fn a_jukebox_in_a_box_is_still_heard_in_the_room() {
        // The same walk the rest of the desktop does: a thing inside a folder
        // on the floor of a room is in that room.
        let (mut world, player) = scene();
        let crate_ = world.create(ObjType::Thing, "a crate", Dbref::GOD).unwrap();
        world.move_to(crate_, Dbref::LIMBO).unwrap();
        world.move_to(player, crate_).unwrap();
        assert_eq!(room_of(&world, player), Some(Dbref::LIMBO));

        let ada = world.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        assert!(within_reach(&world, ada, player));
    }

    #[test]
    fn somebody_in_another_room_cannot_work_the_controls() {
        let (mut world, player) = scene();
        let ada = world.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        world.move_to(ada, Dbref::MASTER).unwrap();
        assert!(!within_reach(&world, ada, player));
    }

    #[test]
    fn where_a_track_is_follows_from_when_it_started() {
        let state = Playing {
            track: 0,
            since: 10_000,
            offset: 30.0,
            paused: false,
        };
        assert!((state.at(10_000) - 30.0).abs() < 0.001);
        assert!((state.at(15_000) - 35.0).abs() < 0.001);
        // Paused, it is wherever it was stopped, however long ago that was.
        let held = Playing {
            paused: true,
            ..state
        };
        assert!((held.at(999_999) - 30.0).abs() < 0.001);
    }

    #[test]
    fn an_object_is_a_player_because_of_its_view() {
        // Which is what makes this something anybody can build rather than one
        // blessed object.
        let (mut world, player) = scene();
        assert!(is_player(&world, player));
        world.set_attr(player, "VIEW", "folder", Dbref::GOD).unwrap();
        assert!(!is_player(&world, player));
    }
}
