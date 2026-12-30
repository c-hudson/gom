//! Pictures: getting them into the world, and deciding who may see them.
//!
//! Both halves live together because both turn on the same handful of reserved
//! attributes, and a rule about who may see a picture is not much use if it is
//! written down in one file and enforced in another.
//!
//! # Coming in
//!
//! A browser drops a file on an object and it arrives here. Three rules decide
//! whether it is kept, and all three are asked before the picture is even
//! decoded, because decoding is the expensive part and there is no sense paying
//! for it on an upload that was never going to be allowed:
//!
//! 1. May this person upload at all? That is the `@upload` command permission,
//!    which is how guests are kept out — by leaving it off the guest profile
//!    rather than by naming guests anywhere in this file.
//! 2. Do they control what they are dropping it on?
//! 3. Are they already at their limit of pictures waiting to be approved?
//!
//! The decoding then happens **away from the world lock**. That lock covers the
//! whole world, everyone's presence and everyone's output at once, so holding
//! it while a photograph is resized would stop every other player on the server
//! for as long as that took.
//!
//! # Going out
//!
//! A picture nobody has approved is served **blurred** — not the real bytes
//! with a blur drawn over them, but a different, smaller file with the detail
//! genuinely thrown away. A blur applied by the page would be undone by anyone
//! who opened the developer tools, which is no protection at all. Whether the
//! real picture or the stand-in goes out is decided here and nowhere else.

use std::sync::Arc;

use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::db::blob::BlobHash;
use crate::db::object::{Dbref, ObjType};
use crate::media::{self, Purpose};
use crate::ipc::protocol::{Reply, Span};
use crate::perm;

/// `?as=` — what the picture is meant to be, when the object's own type is not
/// the whole story. A room might want an icon rather than a new background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum As {
    #[default]
    Default,
    Icon,
    Picture,
    Background,
    /// Shown to everybody in the room rather than hung on anything: dropped
    /// on the text window. See [`crate::net::shared`].
    Share,
}

impl As {
    /// Read the `?as=` a gate passed along. Anything unrecognised is the
    /// object's own idea of what a picture is for, which is the safe default.
    pub fn parse(word: &str) -> As {
        match word.trim().to_lowercase().as_str() {
            "icon" => As::Icon,
            "picture" => As::Picture,
            "background" => As::Background,
            "share" => As::Share,
            _ => As::Default,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            As::Default => "default",
            As::Icon => "icon",
            As::Picture => "picture",
            As::Background => "background",
            As::Share => "share",
        }
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct UploadQuery {
    #[serde(default, rename = "as")]
    pub which: As,
    /// What the file was called, for a track to be named after.
    ///
    /// A raw-body upload carries no filename, so the page sends one. Only ever
    /// used as a name to show — never as a path, never to decide a type.
    #[serde(default)]
    pub name: String,
}

/// What was actually uploaded, read from the bytes rather than from whatever
/// the browser called it.
///
/// A `Content-Type` header is a claim by whoever is uploading; this is the
/// file saying what it is. It matters more for audio than for pictures,
/// because a picture is decoded and re-encoded — whatever arrives, what is
/// stored is provably an image this server produced — while a sound is kept
/// exactly as it came in. So the magic bytes are the only thing that ever
/// decides a stored sound is a sound.
pub fn audio_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"ID3") {
        return Some("audio/mpeg");
    }
    if bytes.starts_with(b"OggS") {
        // Ogg is a container and says nothing by itself: the same four bytes
        // begin a song and a film. What is in it is named in the first page's
        // payload, so that is where the answer is.
        return match ogg_codec(bytes) {
            Some("video") => None,
            _ => Some("audio/ogg"),
        };
    }
    if bytes.starts_with(b"fLaC") {
        return Some("audio/flac");
    }
    // An M4A: the MP4 container with only sound in it, which `video_type`
    // already declines. AAC in one of these is what a phone records and what a
    // copy from YouTube keeps.
    if bytes.len() > 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand.starts_with(b"M4A") || brand.starts_with(b"M4B") {
            return Some("audio/mp4");
        }
    }
    if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        return Some("audio/wav");
    }
    // A bare MPEG frame sync: eleven bits set. An MP3 with its tag stripped
    // starts this way and nothing else here does — a JPEG begins `FF D8`, and
    // `D8 & E0` is not `E0`.
    if bytes.len() > 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        return Some("audio/mpeg");
    }
    None
}

/// What kind of thing an Ogg stream carries, from its first page.
///
/// The page header is 27 bytes and then a table of segment lengths, `bytes[26]`
/// of them; the payload begins after that, and starts with the codec's own
/// identifier. Theora is the only video codec worth recognising here; anything
/// else, including anything unreadable, is taken as audio, which is what this
/// server did before it could tell the difference.
fn ogg_codec(bytes: &[u8]) -> Option<&'static str> {
    let segments = *bytes.get(26)? as usize;
    let at = 27usize.checked_add(segments)?;
    let payload = bytes.get(at..)?;
    if payload.starts_with(b"\x80theora") {
        return Some("video");
    }
    Some("audio")
}

/// What kind of video this is, from its first bytes.
///
/// The same bargain [`audio_type`] makes, and for the same reason: video is
/// stored exactly as it arrived — there is no re-encoding step the way there is
/// for a picture — so the file itself is the only thing that gets to say what
/// it is. A `Content-Type` is a claim by whoever is uploading.
pub fn video_type(bytes: &[u8]) -> Option<&'static str> {
    // ISO base media: a box length, then `ftyp`, then the brand. The brand is
    // what separates a film from an audio-only `.m4a`, which is the same
    // container with nothing to look at.
    if bytes.len() > 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand.starts_with(b"M4A") || brand.starts_with(b"M4B") {
            return None;
        }
        return Some("video/mp4");
    }
    // Matroska, and WebM with it. An audio-only WebM is served as video too and
    // plays perfectly well: what is missing is a picture, not a codec.
    if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        return Some("video/webm");
    }
    if bytes.starts_with(b"OggS") && ogg_codec(bytes) == Some("video") {
        return Some("video/ogg");
    }
    None
}

/// How many sounds this person has waiting to be approved.
///
/// Counted by looking rather than kept as a tally, exactly as the pictures are:
/// approving or removing one frees a place immediately, and there is no second
/// number that can drift away from the first.
pub fn pending_sounds_for(world: &crate::db::world::World, who: Dbref) -> usize {
    world
        .iter()
        .filter(|o| o.attr_value("_SND_STATE").unwrap_or_default() == "pending")
        .filter(|o| o.attr_value("_SND_BY").unwrap_or_default() == who.to_string())
        .count()
}

/// The attribute an uploaded picture is hung on, and how large to keep it.
fn destination(otype: ObjType, wanted: As) -> Result<(&'static str, Purpose), String> {
    let by_type = match otype {
        ObjType::Room => ("BACKGROUND", Purpose::Background),
        ObjType::Player => ("ICON", Purpose::Picture),
        ObjType::Thing => ("PICTURE", Purpose::Picture),
        // Exits are not drawn, so there is nowhere for a picture to show.
        ObjType::Exit => return Err("An exit has nowhere to show a picture.".into()),
    };
    Ok(match wanted {
        As::Default => by_type,
        As::Icon => ("ICON", Purpose::Picture),
        As::Picture => ("PICTURE", Purpose::Picture),
        As::Background => ("BACKGROUND", Purpose::Background),
        As::Share => ("PICTURE", Purpose::Picture),
    })
}

/// How many pictures this person has waiting to be approved.
///
/// Counted from the world rather than kept in a tally somewhere, so approving
/// or removing one frees a place immediately and there is no second number to
/// drift out of step with the first.
pub fn pending_for(world: &crate::db::world::World, who: Dbref) -> usize {
    world
        .iter()
        .filter(|o| o.attr_value("_PIC_STATE").unwrap_or_default() == "pending")
        .filter(|o| o.attr_value("_PIC_BY").unwrap_or_default() == who.to_string())
        .count()
}

/// What the checks decided, before any decoding happens.
struct Allowed {
    attribute: &'static str,
    purpose: Purpose,
}


/// Take a picture somebody has dropped on an object.
///
/// The world's half of `/upload/<n>`. Runs on a blocking task — decoding and
/// re-encoding a photograph is real work — so it may take the lock, and does
/// so twice with the slow part in between: everything that can be decided
/// without looking at the picture is decided first, the picture is prepared
/// off the lock, and what came out is stored under it again.
pub fn answer_upload(
    hub: &crate::net::Shared,
    config: &crate::config::Config,
    who: Dbref,
    target: Dbref,
    which: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Reply {
    // Decided from the bytes, before anything else looks at them. A sound and a
    // picture go different ways from here, and only the file itself gets to say
    // which — a `Content-Type` is a claim by whoever is uploading.
    if let Some(content_type) = audio_type(&bytes).or_else(|| video_type(&bytes)) {
        return answer_sound_upload(hub, config, who, target, name, content_type, bytes);
    }
    let which = As::parse(which);
    let allowed = {
        let Ok(hub) = hub.lock() else {
            return Reply::Away;
        };
        let world = &hub.world;

        if !perm::may_run(world, who, "@upload") {
            return refused("You are not allowed to upload pictures.");
        }
        let Some(object) = world.get(target) else {
            return refused(format!("There is no object {target}."));
        };
        if which == As::Share {
            // Shown to a room rather than changing it, so what matters is
            // being there, not owning the place.
            if world.get(who).map(|o| o.location) != Some(target) {
                return refused("You can only share a picture with the room you are in.");
            }
        } else if !perm::can(world, who, target, perm::Access::Write) {
            return refused(format!("You do not control {}.", object.name));
        }
        let (attribute, purpose) = match destination(object.otype, which) {
            Ok(pair) => pair,
            Err(why) => return refused(why),
        };

        // The limit on pictures waiting to be approved. Anyone who can approve
        // has none, since a queue they can empty themselves needs no bound.
        if !perm::may_moderate(world, who) {
            let most = config.world.pending_pictures_per_player;
            let waiting = pending_for(world, who);
            // Replacing the picture on something that is already waiting does
            // not add to the queue, so it stays allowed at the limit.
            let replacing = which != As::Share
                && object.attr_value("_PIC_STATE").unwrap_or_default() == "pending"
                && object.attr_value("_PIC_BY").unwrap_or_default() == who.to_string();
            if waiting >= most && !replacing {
                return refused(format!(
                    "You already have {waiting} picture{} waiting to be approved, \
                     and {most} at a time is the limit. Once one of them is \
                     approved or removed you can upload another.",
                    if waiting == 1 { "" } else { "s" }
                ));
            }
        }

        Allowed { attribute, purpose }
    };

    // The slow part, off the lock.
    let derived = match media::derive(&bytes, allowed.purpose, &config.media_limits()) {
        Ok(derived) => derived,
        Err(e) => return refused(e.to_string()),
    };

    // Back under the lock, briefly, to store what came out.
    let outcome = {
        let Ok(mut hub) = hub.lock() else {
            return Reply::Away;
        };
        hub.world.set_actor(who);
        if which == As::Share {
            return shared_upload(&mut hub, config, who, target, &derived);
        }
        match keep(&mut hub.world, target, who, allowed.attribute, &derived) {
            Ok(state) => {
                hub.push_views();
                state
            }
            Err(why) => return refused(why),
        }
    };

    Reply::Uploaded {
        body: serde_json::json!({
            "ok": true,
            "dbref": target.as_i64(),
            "state": outcome,
            "width": derived.width,
            "height": derived.height,
        })
        .to_string(),
    }
}

/// The rest of a picture dropped on the text window: make it, tell the room.
fn shared_upload(
    hub: &mut crate::net::Hub,
    config: &crate::config::Config,
    who: Dbref,
    room: Dbref,
    derived: &media::Derived,
) -> Reply {
    let id = match super::shared::share(&mut hub.world, &hub.presence, who, room, derived) {
        Ok(id) => id,
        Err(why) => return refused(why),
    };
    let state = hub
        .world
        .attr_value(id, "_PIC_STATE")
        .unwrap_or_default()
        .to_string();
    hub.announce_share(who, id, config.server.port);
    hub.push_views();
    Reply::Uploaded {
        body: serde_json::json!({
            "ok": true,
            "shared": true,
            "dbref": id.as_i64(),
            "state": state,
            "width": derived.width,
            "height": derived.height,
        })
        .to_string(),
    }
}

/// A sound dropped onto something.
///
/// Unlike a picture, this does not become an attribute of what it was dropped
/// on: it becomes a **new thing inside it**. A jukebox holds records. Approval
/// is per track and `_SND_STATE` is one value, so a player carrying its own
/// sound could hold exactly one song and could not have that approved
/// separately from the next one.
///
/// There is also no `media::derive` step here. Audio is stored exactly as it
/// arrived, which is why [`audio_type`] reads the bytes rather than the header,
/// and why the serving route sets `nosniff`.
fn answer_sound_upload(
    hub: &crate::net::Shared,
    config: &crate::config::Config,
    who: Dbref,
    into: Dbref,
    name: &str,
    content_type: &'static str,
    bytes: Vec<u8>,
) -> Reply {
    // Its own limit, and video's own again. A song is not a photograph — three
    // minutes of ordinary MP3 is four or five megabytes, where two is generous
    // for a picture — and a minute of video is several times a song.
    let video = content_type.starts_with("video/");
    let most = if video {
        config.web.max_upload_video_bytes
    } else {
        config.web.max_upload_audio_bytes
    };
    if bytes.len() > most {
        return refused(format!(
            "That {} is {}, and {} is the most this server takes.",
            if video { "video" } else { "sound" },
            media::bytes_in_words(bytes.len()),
            media::bytes_in_words(most)
        ));
    }

    let Ok(mut hub) = hub.lock() else {
        return Reply::Away;
    };
    if !perm::may_run(&hub.world, who, "@upload") {
        return refused("You are not allowed to upload.");
    }
    let Some(object) = hub.world.get(into) else {
        return refused(format!("There is no object {into}."));
    };
    let (its_name, otype) = (object.name.clone(), object.otype);
    // You must control what you are dropping it into. A track becomes a thing
    // inside that object, and putting things inside somebody else's box is a
    // change to their box.
    if !perm::can(&hub.world, who, into, perm::Access::Write) {
        return refused(format!("You do not control {its_name}."));
    }
    if otype == ObjType::Exit {
        return refused("An exit cannot hold anything.");
    }

    if !perm::may_moderate(&hub.world, who) {
        let allowed = config.world.pending_sounds_per_player;
        let waiting = pending_sounds_for(&hub.world, who);
        if waiting >= allowed {
            return refused(format!(
                "You already have {waiting} sound{} waiting to be approved, \
                 and {allowed} at a time is the limit. Once one of them is \
                 approved or removed you can upload another.",
                if waiting == 1 { "" } else { "s" }
            ));
        }
    }

    let was = hub.playing_src(into);
    hub.world.set_actor(who);
    let track = match keep_sound(&mut hub.world, into, who, name, content_type, bytes) {
        Ok(track) => track,
        Err(why) => return refused(why),
    };
    let state = hub
        .world
        .attr_value(track, "_SND_STATE")
        .unwrap_or_default()
        .to_string();
    // Everybody with the player's window open, who would otherwise not see
    // the new track until they closed it and opened it again.
    hub.refresh_player(into, was);
    hub.push_views();

    Reply::Uploaded {
        body: serde_json::json!({
            "ok": true,
            "sound": true,
            "dbref": track.as_i64(),
            "into": into.as_i64(),
            "state": state,
        })
        .to_string(),
    }
}

/// Make the track, and hang the sound on it.
fn keep_sound(
    world: &mut crate::db::world::World,
    into: Dbref,
    who: Dbref,
    name: &str,
    content_type: &'static str,
    bytes: Vec<u8>,
) -> Result<Dbref, String> {
    keep_named(world, into, who, track_name(name), content_type, bytes)
}

/// The same, under a name that is already fit to show.
///
/// A file's name has a path and an extension to take off; a downloaded copy's
/// title has neither, and "Mr. Brightside" or "AC/DC – Thunderstruck" put
/// through [`track_name`] would come out as "Mr" and "DC – Thunderstruck".
pub(crate) fn keep_named(
    world: &mut crate::db::world::World,
    into: Dbref,
    who: Dbref,
    shown: String,
    content_type: &'static str,
    bytes: Vec<u8>,
) -> Result<Dbref, String> {
    let full = world.put_blob(bytes).map_err(|e| e.to_string())?;
    // Somebody who could already approve a sound has, by uploading it,
    // approved this one.
    let state = if perm::may_moderate(world, who) {
        "approved"
    } else {
        "pending"
    };
    let track = world
        .create(ObjType::Thing, shown.clone(), who)
        .map_err(|e| e.to_string())?;
    world.move_to(track, into).map_err(|e| e.to_string())?;

    let now = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default();
    for (attribute, value) in [
        ("_SND_FULL", full.as_str().to_string()),
        ("_SND_TYPE", content_type.to_string()),
        ("_SND_STATE", state.to_string()),
        ("_SND_BY", who.to_string()),
        ("_SND_AT", now),
        ("_SND_NAME", shown),
    ] {
        world
            .set_attr_internal(track, attribute, value)
            .map_err(|e| e.to_string())?;
    }
    Ok(track)
}

/// A name to show, out of whatever the page said the file was called.
///
/// Only ever a name. Any path is thrown away rather than cleaned — a filename
/// that arrived with directories in it is not one this server has any business
/// reconstructing — and the extension goes with it, because "song.mp3" is a
/// file and "song" is a track.
fn track_name(name: &str) -> String {
    let bare = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let bare = bare.rsplit_once('.').map_or(bare, |(stem, _)| stem);
    let cleaned: String = bare.chars().filter(|c| !c.is_control()).take(64).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "a sound".to_string()
    } else {
        cleaned.to_string()
    }
}

fn refused(message: impl Into<String>) -> Reply {
    Reply::Refused {
        message: message.into(),
    }
}

/// Store the three sizes and hang the picture on the object.
///
/// Everything that decides whether a picture may be *seen* lives in the
/// reserved `_` namespace, which refuses writes from everyone including God.
/// If a builder could set `_PIC_STATE` they could approve their own picture and
/// the queue would be decoration.
pub(crate) fn keep(
    world: &mut crate::db::world::World,
    target: Dbref,
    who: Dbref,
    attribute: &str,
    derived: &media::Derived,
) -> Result<&'static str, String> {
    let full = world
        .put_blob(derived.full.clone())
        .map_err(|e| e.to_string())?;
    let thumb = world
        .put_blob(derived.thumb.clone())
        .map_err(|e| e.to_string())?;
    let blur = world
        .put_blob(derived.blur.clone())
        .map_err(|e| e.to_string())?;
    // Only an animation has one. A still replacing an animation clears it, so
    // nothing goes on describing a picture that is no longer there.
    let poster = match &derived.poster {
        Some(poster) => world
            .put_blob(poster.clone())
            .map_err(|e| e.to_string())?
            .as_str()
            .to_string(),
        None => String::new(),
    };

    // Someone who could already approve pictures has, in effect, approved this
    // one by uploading it.
    let state = if perm::may_moderate(world, who) {
        "approved"
    } else {
        "pending"
    };

    let now = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default();
    for (name, value) in [
        ("_PIC_FULL", full.as_str().to_string()),
        ("_PIC_THUMB", thumb.as_str().to_string()),
        ("_PIC_BLUR", blur.as_str().to_string()),
        ("_PIC_POSTER", poster),
        ("_PIC_TYPE", derived.content_type.to_string()),
        ("_PIC_STATE", state.to_string()),
        ("_PIC_BY", who.to_string()),
        ("_PIC_AT", now.clone()),
    ] {
        world
            .set_attr_internal(target, name, value)
            .map_err(|e| e.to_string())?;
    }

    // The public attribute holds a URL, exactly as it did when pictures were
    // paths to files the server already served. Every part of the page that
    // draws an icon, a background or a picture window keeps working untouched.
    world
        .set_attr_internal(target, attribute, format!("/picture/{}", target.as_i64()))
        .map_err(|e| e.to_string())?;

    Ok(state)
}

/// Which of an object's stored pictures a particular person is served.
///
/// The whole moderation rule, in one function, so there is one place to look
/// and one place to get it wrong. Everything else about pictures — the gallery,
/// the icons, the approval buttons — is arrangement around this.
fn served_to(
    world: &crate::db::world::World,
    viewer: Dbref,
    target: Dbref,
    want_thumb: bool,
    review: bool,
) -> Option<(BlobHash, &'static str)> {
    let object = world.get(target)?;
    let state = object.attr_value("_PIC_STATE").unwrap_or_default();
    if state.is_empty() {
        return None;
    }

    // Waiting to be approved: the stand-in, for everybody.
    //
    // Including whoever could approve it — which is the point. A moderator who
    // saw every pending picture clear had no way to tell, looking at a room,
    // that anything was waiting at all; the queue was only visible by opening
    // the queue. Blurred, the desktop itself says what needs attention.
    //
    // The one exception is *reviewing* one, where seeing it is the entire
    // purpose. That takes both: a request that says so, and a viewer who may
    // actually approve. Neither alone is enough, and the second is checked
    // here — in the world — so nothing a browser sends can grant it.
    //
    // This catches the thumbnail too: a clear thumbnail of an unapproved
    // picture shows exactly what the blur is there to hide.
    if state == "pending" && !(review && perm::may_moderate(world, viewer)) {
        let blur = BlobHash::parse(object.attr_value("_PIC_BLUR").unwrap_or_default())?;
        // The blur is always written opaque, so it is always a JPEG.
        return Some((blur, "image/jpeg"));
    }

    let which = if want_thumb { "_PIC_THUMB" } else { "_PIC_FULL" };
    let hash = BlobHash::parse(object.attr_value(which).unwrap_or_default())?;
    Some((hash, stored_type(object)))
}

/// What kind of file an object's full picture and thumbnail are.
///
/// One of the three this server writes, and nothing else: the attribute is
/// the server's own, but what a browser is told should not be a string read
/// back out of the world.
fn stored_type(object: &crate::db::object::Object) -> &'static str {
    match object.attr_value("_PIC_TYPE").unwrap_or_default() {
        "image/png" => "image/png",
        "image/gif" => "image/gif",
        _ => "image/jpeg",
    }
}

/// Serve an object's picture, or the blurred stand-in for it.
///
/// The world's half of `/picture/<n>`: it decides *what bytes*, and the gate
/// decides what an HTTP response looks like. That division is the whole point
/// of the split — the rule about who may see an unapproved picture is asserted
/// on bytes here, in the process that holds the world, and cannot be undone by
/// anything the gate does or fails to do.
pub fn answer_picture(
    hub: &crate::net::Hub,
    viewer: Dbref,
    target: Dbref,
    thumb: bool,
    review: bool,
) -> Option<Errand> {
    // A picture shared with a room is for the people who were in it, and for
    // whoever is asked to approve it — not for anybody who counts dbrefs.
    if super::shared::is_shared(&hub.world, target)
        && !super::shared::receives(&hub.world, &hub.presence, viewer, target)
        && !perm::may_moderate(&hub.world, viewer)
    {
        return None;
    }
    errand_for(&hub.world, viewer, target, thumb, review)
}

/// Which bytes to fetch for somebody, as an errand to run off the lock.
pub(crate) fn errand_for(
    world: &crate::db::world::World,
    viewer: Dbref,
    target: Dbref,
    thumb: bool,
    review: bool,
) -> Option<Errand> {
    let (hash, content_type) = served_to(world, viewer, target, thumb, review)?;
    Some(Errand {
        store: world.blobs()?.clone(),
        hash,
        content_type: content_type.to_string(),
    })
}

/// A blob to fetch, once the world lock has been let go of.
///
/// The permission question is answered in the world, holding the lock, because
/// that is the invariant this whole file exists to defend. The *reading* is a
/// whole file off a disk, and holding the one lock every connection and the
/// scheduler go through while that happens is how one large picture becomes
/// everybody's problem. So the world says what to fetch and from where, hands
/// it back, and the fetching happens with nobody waiting.
///
/// `Blobs` is only a path, so carrying one out of the lock costs a `PathBuf`.
pub struct Errand {
    pub store: crate::db::blob::Blobs,
    pub hash: BlobHash,
    pub content_type: String,
}

/// The most one ranged answer carries.
///
/// A media element asks for `bytes=N-` — everything from here on — on its
/// first request and on every seek. Answered literally, a seek in a 64 MB film
/// read the rest of the film into memory and sent it to the gate as one
/// message before the browser saw a byte of it: the wait grew with the file,
/// the player fell behind the room and seeked again, and the one ordered
/// channel everybody's chat rides on carried the whole film in between.
///
/// A server may answer a range with less than was asked, saying exactly what
/// it sent in `Content-Range`, and every browser's media element simply asks
/// for the next piece as it plays. Four megabytes is a few seconds of the
/// largest film and a few milliseconds across the link.
///
/// Only for what a media element plays ([`run_media_errand`]). A download is
/// left whole: a resumed one asks `bytes=N-` too, and a download manager
/// handed less is not something to find out about from a user.
pub const MAX_SPAN: u64 = 4 * 1024 * 1024;

/// [`run_errand`], for something a media element will play: a range is
/// answered at most [`MAX_SPAN`] at a time.
pub fn run_media_errand(errand: Option<Errand>, span: Option<Span>) -> Reply {
    errand_within(errand, span, MAX_SPAN)
}

/// Do the errand: read the bytes, or the part of them that was asked for.
///
/// Called with the world lock **not** held. Nothing here touches the world —
/// `Blobs` is a path, and a blob never changes, which is what makes reading one
/// something that needs no coordination with anybody.
///
/// The span is resolved *here*, against a length measured a moment ago, because
/// this is the only place that knows it. `Range` counts both of its ends
/// inclusively and a Rust slice does not; converting in one place is how that
/// stays a detail rather than an off-by-one waiting to happen.
pub fn run_errand(errand: Option<Errand>, span: Option<Span>) -> Reply {
    errand_within(errand, span, u64::MAX)
}

/// The errand, with a range cut to at most `most` bytes. A request with no
/// range at all is still the whole thing, because nothing but a range can say
/// "and now the next piece".
fn errand_within(errand: Option<Errand>, span: Option<Span>, most: u64) -> Reply {
    let Some(errand) = errand else {
        return Reply::NotFound;
    };
    let etag = format!("\"{}\"", errand.hash);

    let Some(span) = span else {
        // The whole thing: every picture, and the first request for a song.
        // One read, nothing measured.
        let Ok(Some(bytes)) = errand.store.get(&errand.hash) else {
            return Reply::NotFound;
        };
        return Reply::Bytes {
            content_type: errand.content_type,
            // The tag is the hash of what is actually being sent. A viewer who
            // was seeing the blur and is now allowed the real picture gets a
            // different tag and so a fresh copy, without anything having to
            // remember to invalidate anything.
            etag,
            from: 0,
            total: bytes.len() as u64,
            bytes,
        };
    };

    let Ok(Some(total)) = errand.store.size(&errand.hash) else {
        return Reply::NotFound;
    };
    let (first, last) = match span {
        // A suffix longer than the file is the whole file — what the
        // specification says, and the only sensible reading anyway.
        Span::Suffix { len } => (total.saturating_sub(len.min(total)), total.saturating_sub(1)),
        Span::Whence { first, last } => (
            first,
            last.unwrap_or(total.saturating_sub(1))
                .min(total.saturating_sub(1)),
        ),
    };
    if total == 0 || first >= total || first > last {
        return Reply::TooFar { total };
    }
    let last = last.min(first.saturating_add(most - 1));
    let len = (last - first + 1) as usize;
    let Ok(Some(bytes)) = errand.store.get_span(&errand.hash, first, len) else {
        return Reply::NotFound;
    };
    Reply::Bytes {
        content_type: errand.content_type,
        etag,
        from: first,
        total,
        bytes,
    }
}

/// The picture behind the login page.
///
/// Deliberately narrow, and the narrowness is the point: an **approved**
/// picture only, never the blurred stand-in, and only ever the master room's.
/// This is the one thing served to somebody with no session at all, and a
/// picture nobody has looked at yet has no business being the first thing a
/// stranger sees of this world.
pub fn answer_splash(hub: &crate::net::Hub, config: &crate::config::Config) -> Reply {
    let background = hub
        .world
        .attr_value(Dbref::MASTER, "BACKGROUND")
        .unwrap_or_default()
        .trim()
        .to_string();
    if background.is_empty() {
        return Reply::NotFound;
    }

    // An uploaded picture, rather than a file that shipped with the server.
    if let Some(rest) = background.strip_prefix("/picture/") {
        let Ok(target) = rest.split('/').next().unwrap_or_default().parse::<Dbref>() else {
            return Reply::NotFound;
        };
        let Some(object) = hub.world.get(target) else {
            return Reply::NotFound;
        };
        if object.attr_value("_PIC_STATE").unwrap_or_default() != "approved" {
            return Reply::NotFound;
        }
        let Some(hash) = BlobHash::parse(object.attr_value("_PIC_FULL").unwrap_or_default()) else {
            return Reply::NotFound;
        };
        let content_type = stored_type(object);
        return match hub.world.blobs().map(|store| store.get(&hash)) {
            Some(Ok(Some(bytes))) => Reply::Bytes {
                content_type: content_type.to_string(),
                etag: format!("\"{hash}\""),
                from: 0,
                total: bytes.len() as u64,
                bytes,
            },
            _ => Reply::NotFound,
        };
    }

    // Otherwise a file that shipped with the server. Read here rather than by
    // the gate, so that `Splash` has one answer shape and the gate never has to
    // learn what a `BACKGROUND` looks like.
    let Some(relative) = crate::net::http::safe_path(&background) else {
        return Reply::NotFound;
    };
    // A folder being worked on wins, as it does for the rest of the page.
    if let Some(dev) = &config.web.dev_root
        && let Ok(bytes) = std::fs::read(dev.join(&relative))
    {
        return Reply::Bytes {
            content_type: crate::net::http::content_type(&relative).to_string(),
            etag: String::new(),
            from: 0,
            total: bytes.len() as u64,
            bytes,
        };
    }
    match crate::web_assets::get(&relative) {
        Some(asset) => Reply::Bytes {
            content_type: asset.content_type.to_string(),
            etag: format!("\"{}\"", asset.tag),
            from: 0,
            total: asset.bytes.len() as u64,
            bytes: asset.bytes.to_vec(),
        },
        None => Reply::NotFound,
    }
}

/// Everything waiting to be approved, newest first.
///
/// Newest first because a queue a moderator works through from the top should
/// put the thing somebody is waiting on at the top.
pub fn waiting(world: &crate::db::world::World) -> Vec<Dbref> {
    let mut found: Vec<(String, Dbref)> = world
        .iter()
        .filter(|o| o.attr_value("_PIC_STATE").unwrap_or_default() == "pending")
        .map(|o| {
            (
                o.attr_value("_PIC_AT").unwrap_or_default().to_string(),
                o.id,
            )
        })
        .collect();
    // Uploaded-at is RFC 3339, which sorts correctly as text. Ties break by
    // dbref so the order is the same every time it is asked for — the views
    // are compared by hash, and an order that wobbled would resend endlessly.
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.into_iter().map(|(_, id)| id).collect()
}

/// Every sound waiting to be approved, newest first.
///
/// The same shape and the same ordering rule as the pictures: uploaded-at is
/// RFC 3339 and sorts as text, ties break by dbref, so the order is the same
/// every time it is asked for.
pub fn waiting_sounds(world: &crate::db::world::World) -> Vec<Dbref> {
    let mut found: Vec<(String, Dbref)> = world
        .iter()
        .filter(|o| o.attr_value("_SND_STATE").unwrap_or_default() == "pending")
        .map(|o| {
            (
                o.attr_value("_SND_AT").unwrap_or_default().to_string(),
                o.id,
            )
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    found.into_iter().map(|(_, id)| id).collect()
}

/// Destroy an uploaded sound: the bytes, and every trace of it on the object.
///
/// The object goes with it, unlike a picture. A picture is something a lamp
/// wears and the lamp is still a lamp without it; a track *is* the sound — an
/// object left behind carrying nothing would be a nameless empty thing in
/// somebody's jukebox.
pub fn remove_sound(world: &mut crate::db::world::World, target: Dbref) -> Result<usize, String> {
    let Some(object) = world.get(target) else {
        return Ok(0);
    };
    let hash = object.attr_value("_SND_FULL").unwrap_or_default().to_string();
    let mut gone = 0;
    if let Some(hash) = BlobHash::parse(&hash) {
        // Not if something else is wearing the same sound. Two tracks of the
        // same recording are one blob, and rejecting one must not silence the
        // other.
        if !referenced_elsewhere(world, &hash, target) {
            // Best effort, and the object goes either way. Bytes that could not
            // be purged are a few kilobytes nothing points at any more; a track
            // that survived being rejected is a moderator's decision undone.
            // Of the two, only one is worth failing over, and it is not this.
            match world.purge_blob(&hash) {
                Ok(true) => gone += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(error = %e, %target, "a rejected sound's bytes stayed"),
            }
        }
    }
    world.destroy(target).map_err(|e| e.to_string())?;
    Ok(gone)
}

/// Destroy an object's picture: the bytes, and every trace of it on the object.
///
/// Returns how many stored pictures were actually removed. The object itself is
/// left alone — somebody's lamp is still their lamp.
pub fn remove(world: &mut crate::db::world::World, target: Dbref) -> Result<usize, String> {
    let Some(object) = world.get(target) else {
        return Err(format!("There is no object {target}."));
    };
    let hashes: Vec<BlobHash> = ["_PIC_FULL", "_PIC_THUMB", "_PIC_BLUR", "_PIC_POSTER"]
        .iter()
        .filter_map(|name| BlobHash::parse(object.attr_value(name).unwrap_or_default()))
        .collect();

    // Which public attribute was pointing at the picture. Cleared only if it
    // still points here: a builder who has since set a path of their own
    // should keep it.
    let ours = format!("/picture/{}", target.as_i64());
    let public: Vec<&str> = ["PICTURE", "ICON", "BACKGROUND"]
        .into_iter()
        .filter(|name| object.attr_value(name).unwrap_or_default() == ours)
        .collect();

    let mut removed = 0;
    for hash in &hashes {
        // A hash shared with another object is not ours to destroy. This is
        // the one place content-addressing needs care: two objects wearing the
        // same picture share the file.
        if referenced_elsewhere(world, hash, target) {
            continue;
        }
        if world.purge_blob(hash).map_err(|e| e.to_string())? {
            removed += 1;
        }
    }
    for name in [
        "_PIC_FULL", "_PIC_THUMB", "_PIC_BLUR", "_PIC_POSTER", "_PIC_STATE", "_PIC_TYPE", "_PIC_BY",
        "_PIC_AT",
    ] {
        world
            .set_attr_internal(target, name, "")
            .map_err(|e| e.to_string())?;
    }
    for name in public {
        world
            .set_attr_internal(target, name, "")
            .map_err(|e| e.to_string())?;
    }
    Ok(removed)
}

/// Is this picture also worn by something other than `except`?
fn referenced_elsewhere(
    world: &crate::db::world::World,
    hash: &BlobHash,
    except: Dbref,
) -> bool {
    world.iter().filter(|o| o.id != except).any(|o| {
        // The registry's list rather than this one's own. A second copy here
        // would be a second place to forget `_SND_FULL` when it was added,
        // and forgetting one means deleting bytes something is still using.
        crate::db::attr::HOLDS_BLOB
            .iter()
            .any(|name| o.attr_value(name).unwrap_or_default() == hash.as_str())
    })
}

/// Body limit for the upload route, as a tower layer.
pub fn body_limit(config: &Arc<crate::config::Config>) -> axum::extract::DefaultBodyLimit {
    // The larger of the two limits, because one route carries both kinds and
    // this layer cannot know which is coming. Each kind then checks its own and
    // can say which was exceeded — which is the point of the slack as well: an
    // upload a little too big is refused with an explanation rather than by the
    // web server with a bare 413.
    let most = config
        .web
        .max_upload_bytes
        .max(config.web.max_upload_audio_bytes)
        .max(config.web.max_upload_video_bytes);
    axum::extract::DefaultBodyLimit::max(most + 64 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::world::World;

    /// A world set up the way a booting server sets one up: bootstrapped, and
    /// then seeded with the six profiles. `bootstrap` alone does not do the
    /// second half, which is worth knowing before writing a permission test
    /// that quietly asks an empty profile table.
    fn world() -> World {
        let mut w = World::new();
        bootstrap(&mut w, Some("hunter2000")).unwrap();
        crate::perm::profile::seed(&mut w);
        w
    }

    #[test]
    fn a_picture_goes_where_the_object_can_show_it() {
        assert_eq!(
            destination(ObjType::Room, As::Default).unwrap(),
            ("BACKGROUND", Purpose::Background)
        );
        assert_eq!(
            destination(ObjType::Player, As::Default).unwrap(),
            ("ICON", Purpose::Picture)
        );
        assert_eq!(
            destination(ObjType::Thing, As::Default).unwrap(),
            ("PICTURE", Purpose::Picture)
        );
    }

    #[test]
    fn an_exit_has_nowhere_to_show_one() {
        let refused = destination(ObjType::Exit, As::Default).unwrap_err();
        assert!(refused.contains("nowhere"), "{refused}");
    }

    #[test]
    fn asking_for_an_icon_on_a_room_overrides_the_usual_choice() {
        assert_eq!(
            destination(ObjType::Room, As::Icon).unwrap(),
            ("ICON", Purpose::Picture)
        );
    }

    #[test]
    fn nothing_is_waiting_in_an_empty_world() {
        assert_eq!(pending_for(&world(), Dbref::GOD), 0);
    }

    #[test]
    fn only_this_persons_pending_pictures_are_counted() {
        let mut w = world();
        let alice = w
            .create(ObjType::Player, "Alice", Dbref::GOD)
            .unwrap();

        for (owner, state) in [
            (alice, "pending"),
            (alice, "pending"),
            (alice, "approved"),
            (Dbref::GOD, "pending"),
        ] {
            let thing = w.create(ObjType::Thing, "Snapshot", owner).unwrap();
            w.set_attr_internal(thing, "_PIC_STATE", state).unwrap();
            w.set_attr_internal(thing, "_PIC_BY", owner.to_string())
                .unwrap();
        }

        assert_eq!(pending_for(&w, alice), 2, "approved ones do not count");
        assert_eq!(pending_for(&w, Dbref::GOD), 1, "other people's do not count");
    }

    #[test]
    fn approving_one_frees_a_place() {
        let mut w = world();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        let thing = w.create(ObjType::Thing, "Snapshot", alice).unwrap();
        w.set_attr_internal(thing, "_PIC_STATE", "pending").unwrap();
        w.set_attr_internal(thing, "_PIC_BY", alice.to_string())
            .unwrap();
        assert_eq!(pending_for(&w, alice), 1);

        w.set_attr_internal(thing, "_PIC_STATE", "approved").unwrap();
        assert_eq!(
            pending_for(&w, alice),
            0,
            "the count comes from the world, so approving frees a place at once"
        );
    }

    #[test]
    fn a_guest_may_not_upload_and_a_player_may() {
        // Guests are kept out by not having the command, not by being named.
        let mut w = world();
        let guest = w.create(ObjType::Player, "Wanderer", Dbref::GOD).unwrap();
        w.set_attr_internal(guest, "_PROFILES", "guest").unwrap();
        assert!(!perm::may_run(&w, guest, "@upload"));

        let player = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        assert!(perm::may_run(&w, player, "@upload"));
    }

    #[test]
    fn god_may_moderate_and_an_ordinary_player_may_not() {
        let mut w = world();
        let player = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        assert!(perm::may_moderate(&w, Dbref::GOD));
        assert!(!perm::may_moderate(&w, player));
    }

    #[test]
    fn an_admin_may_moderate() {
        let mut w = world();
        let admin = w.create(ObjType::Player, "Vera", Dbref::GOD).unwrap();
        w.set_attr_internal(admin, "_PROFILES", "admin").unwrap();
        assert!(perm::may_moderate(&w, admin));
    }

    #[test]
    fn a_wizard_may_change_nearly_everything_but_may_not_approve_pictures() {
        // Deliberate: moderation was asked to be god and admins.
        let mut w = world();
        let wizard = w.create(ObjType::Player, "Merlin", Dbref::GOD).unwrap();
        w.set_attr_internal(wizard, "_PROFILES", "wizard").unwrap();
        assert!(perm::may_run(&w, wizard, "@upload"));
        assert!(!perm::may_moderate(&w, wizard));
    }

    // ---- Who is served what -------------------------------------------------

    use crate::db::blob::scratch;

    /// A world with a store, a moderator, an ordinary player, and one object
    /// carrying a picture in a given state.
    #[test]
    fn what_a_file_is_comes_from_the_file() {
        // A `Content-Type` is a claim by whoever is uploading. It matters more
        // here than for pictures: a picture is decoded and re-encoded, so what
        // is stored is provably an image this server made, while a sound is
        // kept exactly as it arrived.
        assert_eq!(audio_type(b"ID3\x04\x00rest of it"), Some("audio/mpeg"));
        assert_eq!(audio_type(b"OggS\x00\x02rest"), Some("audio/ogg"));
        assert_eq!(audio_type(b"fLaC\x00\x00rest"), Some("audio/flac"));
        assert_eq!(audio_type(b"RIFF____WAVEfmt "), Some("audio/wav"));
        // A tagless MP3 begins with a frame sync: eleven bits set.
        assert_eq!(audio_type(b"\xff\xfb\x90\x00"), Some("audio/mpeg"));

        // And the things that must not be mistaken for one. A JPEG starts
        // `FF D8`, which is the near miss the frame-sync check has to survive.
        assert_eq!(audio_type(b"\xff\xd8\xff\xe0\x00\x10JFIF"), None);
        assert_eq!(audio_type(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(audio_type(b"<svg xmlns=\"...\">"), None);
        assert_eq!(audio_type(b"GIF89a"), None);
        assert_eq!(audio_type(b""), None);
        assert_eq!(audio_type(b"RIFF____AVI "), None);
    }

    #[test]
    fn what_a_film_is_comes_from_the_file_too() {
        // The same bargain the sounds make: video is stored exactly as it
        // arrived, so the file itself is the only thing that gets to say what
        // it is. A `Content-Type` is a claim by whoever is uploading.
        let mut mp4 = vec![0, 0, 0, 0x18];
        mp4.extend_from_slice(b"ftypisom");
        mp4.extend_from_slice(b"\0\0\x02\0");
        assert_eq!(video_type(&mp4), Some("video/mp4"));

        let webm = b"\x1a\x45\xdf\xa3\x01\x00\x00\x00";
        assert_eq!(video_type(webm), Some("video/webm"));

        // Not a film. An `.m4a` is the same container with nothing to look at,
        // and sending it to a video element would show a black rectangle.
        let mut m4a = vec![0, 0, 0, 0x18];
        m4a.extend_from_slice(b"ftypM4A ");
        m4a.extend_from_slice(b"\0\0\x02\0");
        assert_eq!(video_type(&m4a), None);
        // It is a sound, which is what it was all along.
        assert_eq!(audio_type(&m4a), Some("audio/mp4"));
        assert_eq!(audio_type(&mp4), None, "a film was taken for a song");

        assert_eq!(video_type(b"ID3\x03\x00\x00\x00"), None);
        assert_eq!(video_type(b"\xff\xd8\xff\xe0 a jpeg"), None);
        assert_eq!(video_type(b""), None);
    }

    #[test]
    fn ogg_is_a_container_and_is_asked_what_is_in_it() {
        // The same four bytes begin a song and a film. Before this, every Ogg
        // was taken for audio and a video one would have played as a black
        // rectangle with sound.
        let ogg = |codec: &[u8]| {
            let mut page = vec![0u8; 27];
            page[0..4].copy_from_slice(b"OggS");
            // One segment in the table, so the payload starts at 28.
            page[26] = 1;
            page.push(30);
            page.extend_from_slice(codec);
            page
        };
        assert_eq!(video_type(&ogg(b"\x80theora")), Some("video/ogg"));
        assert_eq!(audio_type(&ogg(b"\x80theora")), None, "a film was taken for a song");

        assert_eq!(audio_type(&ogg(b"\x01vorbis")), Some("audio/ogg"));
        assert_eq!(video_type(&ogg(b"\x01vorbis")), None);

        // Anything unreadable is taken as audio, which is what this server did
        // before it could tell the difference at all.
        assert_eq!(audio_type(b"OggS"), Some("audio/ogg"));
    }

    #[test]
    fn a_track_is_named_after_the_file_and_nothing_else_about_it() {
        // Only ever a name. A filename that arrived with directories in it is
        // not one this server has any business reconstructing.
        assert_eq!(track_name("Nocturne.mp3"), "Nocturne");
        assert_eq!(track_name("/home/someone/music/Nocturne.mp3"), "Nocturne");
        assert_eq!(track_name("C:\\Music\\Nocturne.mp3"), "Nocturne");
        assert_eq!(track_name("../../etc/passwd"), "passwd");
        assert_eq!(track_name("  spaced  .ogg"), "spaced");
        assert_eq!(track_name(""), "a sound");
        assert_eq!(track_name("   "), "a sound");
        assert_eq!(track_name(".mp3"), "a sound");
        // Control characters would be a way to write anywhere on a line.
        assert_eq!(track_name("one\ntwo.mp3"), "onetwo");
        // And a name nobody could read is a name nobody needs.
        assert!(track_name(&"x".repeat(500)).len() <= 64);
    }

    /// A store holding one blob of a known length, for the range tests.
    fn a_blob_of(len: usize) -> (scratch::Dir, Errand) {
        let dir = scratch::Dir::new();
        let store = dir.blobs();
        let bytes: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let hash = store.put(&bytes).expect("storing");
        let errand = Errand {
            store,
            hash,
            content_type: "audio/mpeg".to_string(),
        };
        (dir, errand)
    }

    fn sliced(errand: Errand, span: Option<Span>) -> (u64, u64, Vec<u8>) {
        match run_errand(Some(errand), span) {
            Reply::Bytes {
                from, total, bytes, ..
            } => (from, total, bytes),
            other => panic!("expected bytes, got {other:?}"),
        }
    }

    fn played(errand: Errand, span: Option<Span>) -> (u64, u64, Vec<u8>) {
        match run_media_errand(Some(errand), span) {
            Reply::Bytes {
                from, total, bytes, ..
            } => (from, total, bytes),
            other => panic!("expected bytes, got {other:?}"),
        }
    }

    #[test]
    fn a_range_covers_both_of_the_bytes_it_names() {
        // HTTP counts both ends in and a Rust slice does not. This is the one
        // place that difference is converted, so it is the one place to get it
        // wrong: `bytes=0-499` is five hundred bytes, not four hundred and
        // ninety-nine.
        let (_dir, errand) = a_blob_of(1000);
        let (from, total, bytes) = sliced(
            errand,
            Some(Span::Whence {
                first: 0,
                last: Some(499),
            }),
        );
        assert_eq!((from, total, bytes.len()), (0, 1000, 500));
    }

    #[test]
    fn an_open_ended_range_runs_to_the_end() {
        let (_dir, errand) = a_blob_of(1000);
        let (from, total, bytes) = sliced(
            errand,
            Some(Span::Whence {
                first: 900,
                last: None,
            }),
        );
        assert_eq!((from, total, bytes.len()), (900, 1000, 100));
    }

    #[test]
    fn an_open_ended_range_is_answered_a_piece_at_a_time() {
        // What every media element sends, first and on every seek. Answered
        // whole, a seek in a large film waited for the rest of the film to be
        // read and carried before a byte of it arrived.
        let size = (MAX_SPAN + MAX_SPAN / 2) as usize;
        let (_dir, errand) = a_blob_of(size);
        let copy = |e: &Errand| Errand {
            store: e.store.clone(),
            hash: e.hash.clone(),
            content_type: e.content_type.clone(),
        };
        let (again, download) = (copy(&errand), copy(&errand));
        let (from, total, first) = played(errand, Some(Span::Whence { first: 0, last: None }));
        assert_eq!((from, total, first.len() as u64), (0, size as u64, MAX_SPAN));
        // And the next ask carries on exactly where that one stopped.
        let (from, total, rest) = played(
            again,
            Some(Span::Whence {
                first: MAX_SPAN,
                last: None,
            }),
        );
        assert_eq!((from, total), (MAX_SPAN, size as u64));
        assert_eq!(rest.len(), size - MAX_SPAN as usize);
        let expected: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        assert_eq!([first, rest].concat(), expected, "the two pieces do not make the file");
        // A download resuming is not a media element, and is left whole.
        let (_, _, whole) = sliced(download, Some(Span::Whence { first: 0, last: None }));
        assert_eq!(whole.len(), size);
    }

    #[test]
    fn a_suffix_is_counted_back_from_the_end() {
        let (_dir, errand) = a_blob_of(1000);
        let (from, total, bytes) = sliced(errand, Some(Span::Suffix { len: 100 }));
        assert_eq!((from, total, bytes.len()), (900, 1000, 100));
    }

    #[test]
    fn a_suffix_longer_than_the_file_is_the_file() {
        // What the specification says, and the only sensible reading anyway.
        let (_dir, errand) = a_blob_of(50);
        let (from, total, bytes) = sliced(errand, Some(Span::Suffix { len: 4000 }));
        assert_eq!((from, total, bytes.len()), (0, 50, 50));
    }

    #[test]
    fn a_range_that_runs_off_the_end_is_cut_rather_than_refused() {
        // Asking for more than there is happens on every last request of every
        // download. It is not an error; it is the end of the file.
        let (_dir, errand) = a_blob_of(100);
        let (from, total, bytes) = sliced(
            errand,
            Some(Span::Whence {
                first: 90,
                last: Some(9999),
            }),
        );
        assert_eq!((from, total, bytes.len()), (90, 100, 10));
    }

    #[test]
    fn a_range_starting_past_the_end_says_how_long_the_thing_is() {
        // `416`, carrying the real length — a `404` here makes a browser give
        // up on the element rather than ask again for something sensible.
        let (_dir, errand) = a_blob_of(100);
        match run_errand(
            Some(errand),
            Some(Span::Whence {
                first: 500,
                last: None,
            }),
        ) {
            Reply::TooFar { total } => assert_eq!(total, 100),
            other => panic!("expected TooFar, got {other:?}"),
        }
    }

    #[test]
    fn asking_for_no_range_still_hands_over_everything() {
        // Every picture, and the first request for a song.
        let (_dir, errand) = a_blob_of(321);
        let (from, total, bytes) = sliced(errand, None);
        assert_eq!((from, total, bytes.len()), (0, 321, 321));
    }

    #[test]
    fn the_bytes_of_a_range_are_the_bytes_at_that_offset() {
        // The part a length check cannot catch: right size, wrong place.
        let (_dir, errand) = a_blob_of(1000);
        let whole = match run_errand(
            Some(Errand {
                store: errand.store.clone(),
                hash: errand.hash.clone(),
                content_type: errand.content_type.clone(),
            }),
            None,
        ) {
            Reply::Bytes { bytes, .. } => bytes,
            other => panic!("{other:?}"),
        };
        let (_, _, part) = sliced(
            errand,
            Some(Span::Whence {
                first: 250,
                last: Some(299),
            }),
        );
        assert_eq!(part, &whole[250..=299]);
    }

    fn scene(state: &str) -> (scratch::Dir, World, Dbref, Dbref, Dbref) {
        let dir = scratch::Dir::new();
        let mut w = world();
        w.attach_blobs(dir.blobs());

        let ada = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        let vera = w.create(ObjType::Player, "Vera", Dbref::GOD).unwrap();
        w.set_attr_internal(vera, "_PROFILES", "admin").unwrap();

        let thing = w.create(ObjType::Thing, "Portrait", ada).unwrap();
        let full = w.put_blob(b"the real picture".to_vec()).unwrap();
        let thumb = w.put_blob(b"a small real picture".to_vec()).unwrap();
        let blur = w.put_blob(b"a soft wash of nothing".to_vec()).unwrap();
        for (name, value) in [
            ("_PIC_FULL", full.as_str()),
            ("_PIC_THUMB", thumb.as_str()),
            ("_PIC_BLUR", blur.as_str()),
            ("_PIC_TYPE", "image/jpeg"),
            ("_PIC_STATE", state),
            ("_PIC_BY", &ada.to_string()),
        ] {
            w.set_attr_internal(thing, name, value).unwrap();
        }
        (dir, w, thing, ada, vera)
    }

    /// What a viewer actually receives when they open the object.
    fn bytes_for(w: &World, viewer: Dbref, thing: Dbref, thumb: bool) -> Vec<u8> {
        served(w, viewer, thing, thumb, false)
    }

    /// What a viewer receives when they ask to *review* it.
    fn review_bytes(w: &World, viewer: Dbref, thing: Dbref, thumb: bool) -> Vec<u8> {
        served(w, viewer, thing, thumb, true)
    }

    fn served(w: &World, viewer: Dbref, thing: Dbref, thumb: bool, review: bool) -> Vec<u8> {
        let (hash, _) = served_to(w, viewer, thing, thumb, review).expect("something is served");
        w.blobs().unwrap().get(&hash).unwrap().expect("bytes")
    }

    #[test]
    fn a_stranger_is_served_the_blur_and_not_the_picture() {
        // The claim the whole feature rests on, asserted on bytes rather than
        // on a class name or a header: what leaves the server is a different
        // file, not the real one with something drawn over it.
        let (_dir, w, thing, ada, _vera) = scene("pending");
        let stranger = ada; // even the uploader: one rule, no exceptions
        assert_eq!(bytes_for(&w, stranger, thing, false), b"a soft wash of nothing");
        assert_ne!(bytes_for(&w, stranger, thing, false), b"the real picture");
    }

    #[test]
    fn the_thumbnail_of_an_unapproved_picture_is_blurred_too() {
        // A clear thumbnail would show exactly what the blur is there to hide.
        let (_dir, w, thing, ada, _vera) = scene("pending");
        assert_eq!(bytes_for(&w, ada, thing, true), b"a soft wash of nothing");
    }

    #[test]
    fn even_an_administrator_sees_the_blur_until_they_go_to_review_it() {
        // A moderator who saw every pending picture clear had no way to tell,
        // looking at a room, that anything was waiting at all — the queue was
        // the only place it was visible. Blurred everywhere else, the desktop
        // itself says what needs attention.
        let (_dir, w, thing, _ada, vera) = scene("pending");
        for viewer in [Dbref::GOD, vera] {
            assert_eq!(
                bytes_for(&w, viewer, thing, false),
                b"a soft wash of nothing",
                "an approver was shown a picture they had not approved"
            );
            assert_eq!(bytes_for(&w, viewer, thing, true), b"a soft wash of nothing");
        }
    }

    #[test]
    fn reviewing_it_is_the_one_way_to_see_it() {
        // Otherwise there would be no way to approve anything.
        let (_dir, w, thing, _ada, vera) = scene("pending");
        assert_eq!(review_bytes(&w, Dbref::GOD, thing, false), b"the real picture");
        assert_eq!(review_bytes(&w, vera, thing, false), b"the real picture");
        assert_eq!(review_bytes(&w, vera, thing, true), b"a small real picture");
    }

    #[test]
    fn asking_to_review_does_not_make_anybody_a_reviewer() {
        // The flag rides in on a URL, so it is a request and never a
        // permission. Somebody who cannot approve gets the blur however they
        // ask for it — including the uploader, who has the most reason to try.
        let (_dir, w, thing, ada, _vera) = scene("pending");
        assert_eq!(review_bytes(&w, ada, thing, false), b"a soft wash of nothing");
        assert_eq!(review_bytes(&w, ada, thing, true), b"a soft wash of nothing");
    }

    #[test]
    fn an_approved_picture_is_the_picture_however_it_is_asked_for() {
        let (_dir, w, thing, ada, vera) = scene("approved");
        for viewer in [ada, vera, Dbref::GOD] {
            assert_eq!(bytes_for(&w, viewer, thing, false), b"the real picture");
            assert_eq!(review_bytes(&w, viewer, thing, false), b"the real picture");
        }
    }

    #[test]
    fn once_approved_everyone_sees_it() {
        let (_dir, w, thing, ada, _vera) = scene("approved");
        assert_eq!(bytes_for(&w, ada, thing, false), b"the real picture");
        assert_eq!(bytes_for(&w, ada, thing, true), b"a small real picture");
    }

    #[test]
    fn the_blur_is_always_offered_as_a_jpeg() {
        // It is written opaque whatever the original was, so saying otherwise
        // would be a lie a browser might act on.
        let (_dir, w, thing, ada, _vera) = scene("pending");
        let (_, content_type) = served_to(&w, ada, thing, false, false).unwrap();
        assert_eq!(content_type, "image/jpeg");
    }

    #[test]
    fn a_see_through_picture_keeps_its_type_once_approved() {
        let (_dir, mut w, thing, ada, _vera) = scene("approved");
        w.set_attr_internal(thing, "_PIC_TYPE", "image/png").unwrap();
        let (_, content_type) = served_to(&w, ada, thing, false, false).unwrap();
        assert_eq!(content_type, "image/png");
    }

    /// A three-frame animated GIF, made the slow way but small.
    fn little_animation() -> Vec<u8> {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut out = Vec::new();
        {
            let mut encoder = GifEncoder::new_with_speed(&mut out, 30);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for n in 0..3u8 {
                let picture = image::RgbaImage::from_pixel(16, 16, image::Rgba([n * 80, 20, 200, 255]));
                let delay = image::Delay::from_numer_denom_ms(100, 1);
                encoder.encode_frame(image::Frame::from_parts(picture, 0, 0, delay)).unwrap();
            }
        }
        out
    }

    #[test]
    fn an_animation_is_kept_as_one_and_its_blur_is_not() {
        let (_dir, mut w, thing, ada, _vera) = scene("approved");
        let derived =
            media::derive(&little_animation(), media::Purpose::Picture, &media::Limits::default()).unwrap();
        assert_eq!(derived.frames, 3);
        // Kept by somebody who may moderate, so it is approved at once.
        keep(&mut w, thing, Dbref::GOD, "PICTURE", &derived).unwrap();
        for thumb in [false, true] {
            let (_, content_type) = served_to(&w, ada, thing, thumb, false).unwrap();
            assert_eq!(content_type, "image/gif", "thumb: {thumb}");
        }
        let poster = w.attr_value(thing, "_PIC_POSTER").unwrap_or_default().to_string();
        assert!(!poster.is_empty(), "no poster was kept");
        // Waiting to be approved, it is the still blur like anything else.
        w.set_attr_internal(thing, "_PIC_STATE", "pending").unwrap();
        let (_, content_type) = served_to(&w, ada, thing, false, false).unwrap();
        assert_eq!(content_type, "image/jpeg");

        // A still in its place takes the poster away with the animation.
        let still = media::derive(&solid_png(), media::Purpose::Picture, &media::Limits::default()).unwrap();
        keep(&mut w, thing, Dbref::GOD, "PICTURE", &still).unwrap();
        assert_eq!(w.attr_value(thing, "_PIC_POSTER").unwrap_or_default(), "");

        // And removing a picture removes its poster's file with it.
        let animated = media::derive(&little_animation(), media::Purpose::Picture, &media::Limits::default()).unwrap();
        keep(&mut w, thing, Dbref::GOD, "PICTURE", &animated).unwrap();
        let poster = BlobHash::parse(w.attr_value(thing, "_PIC_POSTER").unwrap_or_default()).unwrap();
        remove(&mut w, thing).unwrap();
        assert!(w.blobs().unwrap().get(&poster).unwrap().is_none(), "the poster was left behind");
    }

    fn solid_png() -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9])))
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn an_object_with_no_picture_serves_nothing() {
        let (_dir, mut w, _thing, ada, _vera) = scene("approved");
        let bare = w.create(ObjType::Thing, "Rock", ada).unwrap();
        assert!(served_to(&w, ada, bare, false, false).is_none());
        assert!(served_to(&w, ada, Dbref::new(9999), false, false).is_none());
    }

    #[test]
    fn what_is_served_changes_the_moment_it_is_approved() {
        // The tag sent to browsers is the hash of what is actually sent, so
        // this difference is also what makes a cached blur be replaced.
        let (_dir, mut w, thing, ada, _vera) = scene("pending");
        let (before, _) = served_to(&w, ada, thing, false, false).unwrap();
        w.set_attr_internal(thing, "_PIC_STATE", "approved").unwrap();
        let (after, _) = served_to(&w, ada, thing, false, false).unwrap();
        assert_ne!(before, after);
    }
}
