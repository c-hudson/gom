//! Putting a picture into the world.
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

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::db::object::{Dbref, ObjType};
use crate::media::{self, Purpose};
use crate::net::http::{AppState, requester};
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
}

#[derive(Debug, Deserialize, Default)]
pub struct UploadQuery {
    #[serde(default, rename = "as")]
    pub which: As,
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

fn refuse(status: StatusCode, why: impl Into<String>) -> Response {
    let why = why.into();
    (
        status,
        axum::Json(serde_json::json!({ "ok": false, "error": why })),
    )
        .into_response()
}

pub async fn upload(
    State(state): State<AppState>,
    Path(dbref): Path<i64>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return refuse(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    let target = Dbref::new(dbref);

    // Everything that can be decided without looking at the picture is decided
    // here, under a lock that is taken and released before any real work.
    let allowed = {
        let Ok(hub) = state.hub.lock() else {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "The world is busy.");
        };
        let world = &hub.world;

        if !perm::may_run(world, who, "@upload") {
            return refuse(
                StatusCode::FORBIDDEN,
                "You are not allowed to upload pictures.",
            );
        }
        let Some(object) = world.get(target) else {
            return refuse(StatusCode::NOT_FOUND, format!("There is no object {target}."));
        };
        if !perm::can(world, who, target, perm::Access::Write) {
            return refuse(
                StatusCode::FORBIDDEN,
                format!("You do not control {}.", object.name),
            );
        }
        let (attribute, purpose) = match destination(object.otype, query.which) {
            Ok(pair) => pair,
            Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
        };

        // The limit on pictures waiting to be approved. Anyone who can approve
        // has none, since a queue they can empty themselves needs no bound.
        if !perm::may_moderate(world, who) {
            let most = state.config.world.pending_pictures_per_player;
            let waiting = pending_for(world, who);
            // Replacing the picture on something that is already waiting does
            // not add to the queue, so it stays allowed at the limit.
            let replacing =
                object.attr_value("_PIC_STATE").unwrap_or_default() == "pending"
                    && object.attr_value("_PIC_BY").unwrap_or_default() == who.to_string();
            if waiting >= most && !replacing {
                return refuse(
                    StatusCode::FORBIDDEN,
                    format!(
                        "You already have {waiting} picture{} waiting to be approved, \
                         and {most} at a time is the limit. Once one of them is \
                         approved or removed you can upload another.",
                        if waiting == 1 { "" } else { "s" }
                    ),
                );
            }
        }

        Allowed { attribute, purpose }
    };

    // The slow part, off the lock and off the async runtime's worker threads.
    let limits = state.config.media_limits();
    let purpose = allowed.purpose;
    let raw = body.to_vec();
    let derived = match tokio::task::spawn_blocking(move || media::derive(&raw, purpose, &limits))
        .await
    {
        Ok(Ok(derived)) => derived,
        Ok(Err(e)) => return refuse(StatusCode::BAD_REQUEST, e.to_string()),
        Err(_) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "That picture could not be prepared.",
            );
        }
    };

    // Back under the lock, briefly, to store what came out.
    let outcome = {
        let Ok(mut hub) = state.hub.lock() else {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "The world is busy.");
        };
        hub.world.set_actor(who);
        match keep(&mut hub.world, target, who, allowed.attribute, &derived) {
            Ok(state) => {
                hub.push_views();
                state
            }
            Err(why) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, why),
        }
    };

    axum::Json(serde_json::json!({
        "ok": true,
        "dbref": target.as_i64(),
        "state": outcome,
        "width": derived.width,
        "height": derived.height,
    }))
    .into_response()
}

/// Store the three sizes and hang the picture on the object.
///
/// Everything that decides whether a picture may be *seen* lives in the
/// reserved `_` namespace, which refuses writes from everyone including God.
/// If a builder could set `_PIC_STATE` they could approve their own picture and
/// the queue would be decoration.
fn keep(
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

/// Body limit for the upload route, as a tower layer.
pub fn body_limit(config: &Arc<crate::config::Config>) -> axum::extract::DefaultBodyLimit {
    // Some slack over the picture limit, so an upload that is a little too big
    // is refused by the image pipeline with an explanation rather than by the
    // web server with a bare 413.
    axum::extract::DefaultBodyLimit::max(config.web.max_upload_bytes + 64 * 1024)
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
}

