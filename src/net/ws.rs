//! The browser's live connection to the world.
//!
//! Everything a browser types goes through the same dispatcher a telnet client
//! uses. There are no GUI-only commands: two command tables would drift apart,
//! and a player who moved between a terminal and a browser would find the world
//! behaving differently in each.
//!
//! What the browser gets *extra* is structured state — the room, the map, the
//! contents of a window — carried alongside the text as [`Wire::Event`].

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::db::object::Dbref;
use crate::net::http::{AppState, requester};
use crate::net::{Shared, Wire};

/// What a browser can say.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// A line typed into the input box, handled exactly as telnet would.
    Cmd { line: String },
    /// A button pressed on a panel a script opened, with whatever was picked.
    // Read in 11.3, once the hub knows which panels are open.
    #[allow(dead_code)]
    PanelAction {
        id: String,
        button: String,
        #[serde(default)]
        selection: Vec<String>,
    },
    /// An item on a panel double-clicked.
    #[allow(dead_code)]
    PanelOpen { id: String, item: String },
    /// A double-click on an object's icon. Answered in step 7.3.
    Open { dbref: i64 },
    /// The properties control on a window's title bar.
    ///
    /// Deliberately not `Open`: that fires the object's own `double_click`
    /// handler first, so on a scripted object it would re-run the very script
    /// this is meant to see past. This builds the window and touches nothing.
    Properties { dbref: i64 },
    /// The desktop's layout, to be remembered on the character.
    Prefs { ui: Value },
    /// Keep-alive from the page.
    Ping,
}

/// Accept the upgrade, if this browser is logged in.
pub async fn handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    // The cookie is checked before the upgrade, so an unauthenticated socket is
    // never opened at all rather than being opened and then policed.
    let Some(who) = requester(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "Not connected.").into_response();
    };
    let host = crate::net::http::client_host(&headers);
    upgrade.on_upgrade(move |socket| {
        run(socket, state.hub, state.gate, state.config, who, host)
    })
}

/// Serve one browser for as long as it stays connected.
async fn run(
    socket: WebSocket,
    hub: Shared,
    gate: std::sync::Arc<crate::net::gate::Gate>,
    config: std::sync::Arc<crate::config::Config>,
    who: Dbref,
    host: String,
) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Wire>();

    // Output goes through a channel for the same reason telnet's does: a slow
    // browser must never stall a command that other people are waiting on.
    let pump = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            let payload = match message {
                Wire::Text(text) => json!({ "type": "text", "text": text }),
                Wire::Event(event) => event,
            };
            let encoded = match serde_json::to_string(&payload) {
                Ok(s) => s,
                Err(_) => continue,
            };
            if sink.send(Message::Text(encoded.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    // How the world asks this browser to close itself, for `@boot`.
    let (closer, mut closed) = tokio::sync::oneshot::channel::<()>();

    // Named by the gate, like every other connection. Two authorities handing
    // out session ids meant a browser and a terminal could be given the same
    // one, and then each was sent the other's room.
    let session_id = gate.next_session();
    gate.attach(session_id, tx.clone(), Some(closer));
    {
        let mut h = match hub.lock() {
            Ok(h) => h,
            Err(_) => return,
        };
        h.log_in_as(who, &host, session_id);
        h.attach(session_id);
    }

    {
        let mut h = match hub.lock() {
            Ok(h) => h,
            Err(_) => return,
        };
        let name = h.world.get(who).map(|o| o.name.clone()).unwrap_or_default();
        // The page needs to know who it is before it can label anything.
        //
        // It is also told what an upload may be, so that it can shrink a large
        // photograph to fit rather than refuse it. Sent rather than written
        // into the page, because a limit the page believed and the server did
        // not would show up as uploads failing for no visible reason.
        let _ = tx.send(Wire::Event(json!({
            "type": "hello",
            "dbref": who.as_i64(),
            "name": name,
            "upload": {
                "max_bytes": config.web.max_upload_bytes,
                "max_pixels": config.web.max_upload_pixels,
                "largest_edge": crate::media::LARGEST_EDGE,
            },
            // So the page can offer exactly the themes that exist, rather than
            // keeping a list of its own that could drift from this one.
            "themes": crate::db::attr::THEMES,
            // Same reasoning: the page tells somebody how long a password must
            // be, and should be told rather than deciding for itself.
            "password_min": crate::db::password::MIN_LENGTH,
        })));
        h.announce_presence(who, "has connected.");
        h.show_surroundings(who);
        // A brand new connection has seen nothing, so any memory of an older
        // session that happened to reuse this id must not suppress the first
        // room it is sent.
        h.invalidate_view(session_id);
        h.push_views();
    }

    tracing::info!(%host, player = %who, "browser connected");

    loop {
        let incoming = tokio::select! {
            frame = stream.next() => match frame {
                Some(frame) => frame,
                None => break,
            },
            _ = &mut closed => break,
        };
        let Ok(message) = incoming else { break };
        match message {
            Message::Text(text) => {
                if let Some(reply) = handle(&hub, who, &text) {
                    let _ = tx.send(Wire::Event(reply));
                }
            }
            Message::Close(_) => break,
            // Pings and pongs are answered by the library; binary frames are
            // not part of this protocol.
            _ => {}
        }
    }

    {
        let mut h = match hub.lock() {
            Ok(h) => h,
            Err(_) => return,
        };
        // Only if this call is what ended it: a booted connection has already
        // been announced.
        if h.log_out(who, session_id) && !h.presence.is_connected(who) {
            h.announce_presence(who, "has disconnected.");
        }
        // Everyone left behind should see the icon go.
        h.push_views();
    }
    // The world has forgotten the session; the gate lets go of the socket.
    gate.detach(session_id);
    tracing::info!(%host, player = %who, "browser disconnected");

    drop(tx);
    let _ = pump.await;
}

/// Act on one message from the page. Returns anything to send straight back.
fn handle(hub: &Shared, who: Dbref, raw: &str) -> Option<Value> {
    let message: ClientMessage = match serde_json::from_str(raw) {
        Ok(m) => m,
        Err(e) => {
            // A malformed frame is the page's bug, not the player's; say so
            // rather than dropping it silently.
            return Some(json!({ "type": "error", "text": format!("bad message: {e}") }));
        }
    };

    match message {
        ClientMessage::Cmd { line } => {
            let mut h = hub.lock().ok()?;
            // The same dispatcher, the same command table, the same world.
            h.run_command(who, &line);
            None
        }
        ClientMessage::Open { dbref } => {
            // A write lock, not a read one: an object with a script answers a
            // double-click itself, and starting that script changes the world.
            let mut h = hub.lock().ok()?;
            h.double_clicked(who, Dbref::new(dbref))
        }
        ClientMessage::PanelAction {
            id,
            button,
            selection,
        } => {
            // Cancel is the way out of every panel and never reaches a script:
            // backing out of a window should not be an event anyone has to
            // remember to handle.
            let mut h = hub.lock().ok()?;
            if button == crate::net::panel::CANCEL {
                h.panel_closed(&id, who);
                return None;
            }
            // The selection arrives as space-separated text rather than as a
            // list, because GOMTalk has no list — but it does have `words` and
            // `word`, which is how it reads every other collection.
            let picked = selection.join(" ");
            let arguments = [
                crate::lang::value::Value::text(button),
                crate::lang::value::Value::text(picked),
            ];
            h.panel_answer(who, &id, "panel_action", &arguments, true)
                .map(|why| json!({ "type": "error", "text": why }))
        }
        ClientMessage::PanelOpen { id, item } => {
            let mut h = hub.lock().ok()?;
            // Opening an item leaves the panel where it is: looking at one
            // picture should not throw away the list you were working through.
            h.panel_answer(who, &id, "panel_open", &[crate::lang::value::Value::text(item)], false)
                .map(|why| json!({ "type": "error", "text": why }))
        }
        ClientMessage::Properties { dbref } => {
            let h = hub.lock().ok()?;
            let target = Dbref::new(dbref);
            match crate::net::view::properties_event(&h.world, &h.presence, who, target) {
                Some(window) => Some(window),
                None => Some(json!({
                    "type": "error",
                    "text": format!("You cannot look at #{dbref}."),
                })),
            }
        }
        ClientMessage::Prefs { ui } => {
            let encoded = match crate::net::view::check_prefs(&ui) {
                Ok(encoded) => encoded,
                Err(why) => return Some(json!({ "type": "error", "text": why })),
            };
            let mut h = hub.lock().ok()?;
            h.remember_layout(who, &encoded);
            None
        }
        ClientMessage::Ping => Some(json!({ "type": "pong" })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<ClientMessage, serde_json::Error> {
        serde_json::from_str(raw)
    }

    #[test]
    fn a_command_frame_is_understood() {
        let m = parse(r#"{"type":"cmd","line":"say hello"}"#).unwrap();
        assert!(matches!(m, ClientMessage::Cmd { line } if line == "say hello"));
    }

    #[test]
    fn a_double_click_frame_is_understood() {
        let m = parse(r#"{"type":"open","dbref":7}"#).unwrap();
        assert!(matches!(m, ClientMessage::Open { dbref: 7 }));
    }

    #[test]
    fn a_layout_frame_is_understood() {
        let m = parse(r#"{"type":"prefs","ui":{"height":320}}"#).unwrap();
        assert!(matches!(m, ClientMessage::Prefs { ui } if ui["height"] == 320));
    }

    #[test]
    fn a_ping_frame_is_understood() {
        assert!(matches!(parse(r#"{"type":"ping"}"#).unwrap(), ClientMessage::Ping));
    }

    #[test]
    fn nonsense_is_refused_rather_than_guessed_at() {
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"type":"launch_missiles"}"#).is_err());
        // A command frame without its line is incomplete, not an empty command.
        assert!(parse(r#"{"type":"cmd"}"#).is_err());
    }

    #[test]
    fn an_empty_command_line_is_allowed_through() {
        // Pressing return is a real event; the dispatcher decides it means
        // nothing, which is not the socket layer's call to make.
        let m = parse(r#"{"type":"cmd","line":""}"#).unwrap();
        assert!(matches!(m, ClientMessage::Cmd { line } if line.is_empty()));
    }
}
