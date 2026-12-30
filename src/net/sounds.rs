//! Uploaded sound: who may hear it, and which bytes they get.
//!
//! The picture rules with one deliberate difference. A picture nobody has
//! approved is shown blurred — there is something to draw, and drawing it
//! badly says "a picture is here and nobody has looked at it yet". Sound has no
//! such halfway house. A few seconds of heavily degraded audio says less than
//! the filename does and costs a transcoder to make, so a sound that has not
//! been approved is simply **not served at all**, to anybody, until it is.
//!
//! Which makes the approval queue the one place anybody decides whether a file
//! should be on this server, and means nothing can be heard before somebody has
//! decided it.
//!
//! As with pictures, the rule is asserted here, in the process that holds the
//! world, on the bytes themselves. Nothing the gate does or fails to do can
//! undo it.

use crate::db::blob::BlobHash;
use crate::db::object::Dbref;
use crate::db::world::World;
use crate::net::pictures::Errand;
use crate::perm;

/// The content types a stored sound may be served as.
///
/// A closed list, checked on the way out rather than trusted from the
/// attribute. The bytes are whatever was uploaded — there is no re-encoding
/// step for audio the way there is for pictures — so the one thing that must
/// not happen is this server naming them something a browser will treat as
/// markup. `nosniff` on the response is the other half of that.
fn content_type_of(named: &str) -> &'static str {
    match named {
        "audio/ogg" => "audio/ogg",
        "audio/wav" => "audio/wav",
        "audio/flac" => "audio/flac",
        "audio/mp4" => "audio/mp4",
        "video/mp4" => "video/mp4",
        "video/webm" => "video/webm",
        "video/ogg" => "video/ogg",
        _ => "audio/mpeg",
    }
}

/// Whether what is stored here is something to look at as well as hear.
///
/// Read from the type this server chose, not from the name of the file or
/// anything a browser was told — the same closed list, asked a second
/// question. The page uses it to decide which element to play a track with,
/// and a wrong answer is a black rectangle rather than a security problem.
pub fn is_video(named: &str) -> bool {
    content_type_of(named).starts_with("video/")
}

/// Which sound this viewer gets, if any.
///
/// `review` is the same flag the pictures have: asked in order to *judge* it,
/// which is the only reason a sound nobody has approved is ever sent. It is a
/// request and not a permission — the second half of the condition is checked
/// here, in the world, so nothing a browser sends can grant it.
pub fn served_to(
    world: &World,
    viewer: Dbref,
    target: Dbref,
    review: bool,
) -> Option<(BlobHash, &'static str)> {
    let object = world.get(target)?;
    let state = object.attr_value("_SND_STATE").unwrap_or_default();
    if state.is_empty() {
        return None;
    }
    if state == "pending" && !(review && perm::may_moderate(world, viewer)) {
        // Silence rather than a stand-in. There is nothing to substitute.
        return None;
    }
    let hash = BlobHash::parse(object.attr_value("_SND_FULL").unwrap_or_default())?;
    Some((
        hash,
        content_type_of(object.attr_value("_SND_TYPE").unwrap_or_default()),
    ))
}

/// What to fetch for `/sound/<n>`, decided under the world lock.
///
/// Only the deciding happens here. The reading is [`crate::net::pictures::run_errand`],
/// which runs with the lock let go — see the note on [`Errand`]. A song is
/// several megabytes and a browser scrubbing through one asks for a dozen
/// pieces of it; doing that on the lock every connection goes through would
/// make seeking the most expensive thing anybody on the server could do.
pub fn answer_sound(
    hub: &crate::net::Hub,
    viewer: Dbref,
    target: Dbref,
    review: bool,
) -> Option<Errand> {
    let (hash, content_type) = served_to(&hub.world, viewer, target, review)?;
    Some(Errand {
        store: hub.world.blobs()?.clone(),
        hash,
        content_type: content_type.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use crate::db::object::ObjType;

    /// A world with one sound-carrying thing, and somebody who is not God.
    fn scene(state: &str) -> (World, Dbref, Dbref) {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut world);
        let ada = world.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();

        let track = world.create(ObjType::Thing, "a song", ada).unwrap();
        world.move_to(track, Dbref::LIMBO).unwrap();
        world
            .set_attr_internal(track, "_SND_FULL", "a".repeat(64))
            .unwrap();
        world.set_attr_internal(track, "_SND_TYPE", "audio/mpeg").unwrap();
        world.set_attr_internal(track, "_SND_STATE", state).unwrap();
        (world, track, ada)
    }

    #[test]
    fn nobody_hears_a_sound_that_has_not_been_approved() {
        // The whole rule, and the difference from pictures: there is no blur to
        // fall back on, so a pending sound is served to nobody at all.
        let (world, track, ada) = scene("pending");
        assert!(served_to(&world, ada, track, false).is_none());
        // Not even to somebody who could approve it, unless they say that is
        // what they are doing.
        assert!(served_to(&world, Dbref::GOD, track, false).is_none());
    }

    #[test]
    fn only_somebody_who_may_approve_it_may_hear_it_first() {
        // How a moderator listens to what they are being asked to allow. The
        // flag says which question is being asked; the permission is checked
        // here, so a browser sending it changes nothing for anybody else.
        let (world, track, ada) = scene("pending");
        assert!(served_to(&world, Dbref::GOD, track, true).is_some());
        assert!(
            served_to(&world, ada, track, true).is_none(),
            "asking to review it was enough on its own"
        );
    }

    #[test]
    fn an_approved_sound_is_for_everybody() {
        let (world, track, ada) = scene("approved");
        assert!(served_to(&world, ada, track, false).is_some());
        assert!(served_to(&world, Dbref::GOD, track, false).is_some());
    }

    #[test]
    fn an_object_with_no_sound_has_nothing_to_serve() {
        let (mut world, track, ada) = scene("approved");
        world.set_attr_internal(track, "_SND_STATE", "").unwrap();
        assert!(served_to(&world, ada, track, false).is_none());
        assert!(served_to(&world, ada, Dbref::LIMBO, false).is_none());
    }

    #[test]
    fn a_film_is_served_as_one_and_an_unapproved_one_is_not_served_at_all() {
        // The rule that made sound different from pictures holds for video and
        // for the same reason, only more so: a few seconds of a bad film says
        // more than a filename, not less. There is no blur to fall back on.
        let (mut world, track, ada) = scene("pending");
        world.set_attr_internal(track, "_SND_TYPE", "video/mp4").unwrap();
        assert!(served_to(&world, ada, track, false).is_none());
        assert!(served_to(&world, Dbref::GOD, track, false).is_none());
        // And to a moderator who says that is what they are doing.
        let (hash, kind) = served_to(&world, Dbref::GOD, track, true).expect("refused a review");
        let _ = hash;
        assert_eq!(kind, "video/mp4");

        world.set_attr_internal(track, "_SND_STATE", "approved").unwrap();
        assert_eq!(served_to(&world, ada, track, false).map(|(_, k)| k), Some("video/mp4"));
    }

    #[test]
    fn whether_there_is_anything_to_look_at_comes_from_the_type() {
        assert!(is_video("video/mp4"));
        assert!(is_video("video/webm"));
        assert!(is_video("video/ogg"));
        assert!(!is_video("audio/mpeg"));
        assert!(!is_video("audio/ogg"));
        // Asked of the closed list, not of the string, so a type this server
        // never chose cannot answer yes.
        assert!(!is_video("video/quicktime"));
        assert!(!is_video(""));
    }

    #[test]
    fn a_type_the_server_did_not_choose_is_not_repeated_back() {
        // The bytes are whatever was uploaded — audio has no re-encoding step
        // the way pictures do — so the one thing that must not happen is this
        // server naming them something a browser will treat as markup.
        assert_eq!(content_type_of("audio/ogg"), "audio/ogg");
        // An M4A, which was served as an MP3 and played as nothing.
        assert_eq!(content_type_of("audio/mp4"), "audio/mp4");
        assert_eq!(content_type_of("text/html"), "audio/mpeg");
        assert_eq!(content_type_of("image/svg+xml"), "audio/mpeg");
        assert_eq!(content_type_of(""), "audio/mpeg");
        // Widening the list for video did not open it: a type this server
        // never chose still falls back rather than being repeated.
        assert_eq!(content_type_of("video/mp4"), "video/mp4");
        assert_eq!(content_type_of("video/x-msvideo"), "audio/mpeg");
    }
}
