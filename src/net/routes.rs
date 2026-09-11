//! Paths the world answers for itself.
//!
//! Every other route on this server is compiled into the gate — the half that
//! holds the TCP listener and every open socket, and therefore the half that
//! cannot be replaced while anybody is connected. So each one of them was paid
//! for with a full restart, and each new one would cost another.
//!
//! A path that matches no route and no file in the web root is offered here
//! before anybody is told no. Which puts a new endpoint in the world, and the
//! world is what `@restart` replaces.
//!
//! Two things are different from writing a handler up in [`crate::net::http`],
//! and both follow from there being no router here that knows what a route is:
//!
//! * **Permission is this function's job.** No handler was written for this
//!   path, so nothing checked anything on the way in. `viewer` is who the gate
//!   says is asking, from the cookie it alone can see — a request cannot claim
//!   to be somebody, but neither is it stopped from asking.
//! * **A path nobody claims must answer [`Reply::NotFound`]**, so the gate can
//!   fall back to the 404 the web root already wrote. Answering something else
//!   would make every mistyped URL look like a route that exists.

use crate::db::object::Dbref;
use crate::ipc::protocol::Reply;
use crate::net::Hub;

/// Answer one path, or say that nothing here claims it.
pub fn answer(
    hub: &Hub,
    method: &str,
    path: &str,
    query: &str,
    viewer: Option<Dbref>,
    body: &[u8],
) -> Reply {
    let _ = (query, body);
    match (method, path) {
        ("GET", "/api/world") => world(hub, viewer),
        _ => Reply::NotFound,
    }
}

/// What this world is, for somebody who has just rebuilt it.
///
/// The gate's `/version` reports the build the world said it was running when
/// it last said hello. This is the world answering for itself, which is a
/// different question with the same words: if this says the build you just
/// compiled, the thing you compiled is the thing now running.
fn world(hub: &Hub, viewer: Option<Dbref>) -> Reply {
    // Not 403. A stranger has no business learning which paths exist here, and
    // the honest answer to "is there anything at this address for you" is no.
    let Some(_) = viewer else {
        return Reply::NotFound;
    };
    // Players rather than connections: somebody logged in twice is one person,
    // and a headcount that says otherwise is the kind of number people stop
    // trusting.
    json(&serde_json::json!({
        "build": crate::exe::running_build(),
        "players": hub.presence.connected().len(),
    }))
}

/// A 200 carrying JSON.
fn json(value: &serde_json::Value) -> Reply {
    Reply::Served {
        status: 200,
        content_type: "application/json; charset=utf-8".to_string(),
        body: serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> Hub {
        let mut w = crate::db::world::World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        Hub::new(w)
    }

    #[test]
    fn a_path_nobody_claims_is_not_found() {
        // And must be exactly this, so the gate can hand back the 404 the web
        // root already wrote rather than inventing a second one.
        let h = hub();
        assert_eq!(
            answer(&h, "GET", "/no/such/thing", "", Some(Dbref::GOD), &[]),
            Reply::NotFound
        );
    }

    #[test]
    fn the_wrong_method_is_not_found_either() {
        // A route is a method and a path together. `POST /api/world` is not a
        // route here, and saying so plainly is better than answering a GET to
        // somebody who asked for something else.
        let h = hub();
        assert_eq!(
            answer(&h, "POST", "/api/world", "", Some(Dbref::GOD), &[]),
            Reply::NotFound
        );
    }

    #[test]
    fn a_stranger_is_told_nothing_is_there() {
        // Not a 403: whether a path exists is itself something a stranger has
        // no business learning.
        let h = hub();
        assert_eq!(answer(&h, "GET", "/api/world", "", None, &[]), Reply::NotFound);
    }

    #[test]
    fn the_world_says_what_build_it_is_running() {
        // The operator question this whole arrangement exists for: `@restart`
        // has run, and did the thing I compiled actually start?
        let h = hub();
        let Reply::Served {
            status,
            content_type,
            body,
        } = answer(&h, "GET", "/api/world", "", Some(Dbref::GOD), &[])
        else {
            panic!("no answer");
        };
        assert_eq!(status, 200);
        assert!(content_type.contains("json"), "{content_type}");
        let said: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(said["build"], crate::exe::running_build());
        assert_eq!(said["players"], 0);
    }

    #[test]
    fn somebody_connected_twice_is_counted_once() {
        // A headcount of connections rather than people is a number that goes
        // wrong the first time anybody opens a second window.
        let mut h = hub();
        h.presence.connect(Dbref::GOD, "10.0.0.1");
        h.presence.connect(Dbref::GOD, "10.0.0.2");
        let Reply::Served { body, .. } = answer(&h, "GET", "/api/world", "", Some(Dbref::GOD), &[])
        else {
            panic!("no answer");
        };
        let said: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(said["players"], 1);
    }
}
