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
use crate::ipc::protocol::SessionEvent;
use crate::net::http::{AppState, requester_token};
use crate::net::Wire;

/// One thing, and where on the desktop it was put.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
pub struct IconAt {
    pub dbref: i64,
    pub x: i64,
    pub y: i64,
}

/// What a browser can say.
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// A line typed into the input box, handled exactly as telnet would.
    ///
    /// `quiet` is for a line the page sent on somebody's behalf rather than
    /// one they typed — dragging a picture, or editing a settings field. The
    /// confirmation is suppressed and the refusal is not.
    Cmd {
        line: String,
        #[serde(default)]
        quiet: bool,
        /// The id of a line this is said in answer to, when it is a reply.
        ///
        /// Only something said takes notice of it: a reply that turns out to
        /// be `look` is just a look.
        #[serde(default)]
        reply_to: Option<u64>,
    },
    /// An emoji given to, or taken back from, something said.
    React { said: u64, emoji: String },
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
    /// New words for something the person said, by the id its line carries.
    EditSaid { said: u64, text: String },
    /// Something asked of the mailbox: `list` a folder, `read`, `mark`,
    /// `delete` or `send`. Only what the act needs is sent.
    Mail {
        act: String,
        #[serde(default)]
        folder: String,
        #[serde(default)]
        id: String,
        #[serde(default)]
        to: String,
        #[serde(default)]
        subject: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        read: bool,
        /// Tokens for files already uploaded for this letter.
        #[serde(default)]
        attachments: Vec<String>,
    },
    /// Something pressed in a Doom window: `start`, `join`, `leave`, `watch`
    /// a seat, or `close` the window.
    Doom {
        dbref: i64,
        act: String,
        #[serde(default)]
        deathmatch: bool,
        #[serde(default)]
        seat: Option<u8>,
    },
    /// Where things have been put on the desktop.
    ///
    /// A list rather than one at a time, because tidying a room places every
    /// icon at once and twenty messages for one gesture would be twenty
    /// pushes of the room back to everybody standing in it.
    PlaceIcons { at: Vec<IconAt> },
    /// Change a character's name, and the other names it answers to.
    ///
    /// Structured rather than the text of `@name`, which takes them together
    /// separated by semicolons: composing that line meant the page had to know
    /// that omitting the aliases clears them and that a name may not hold a
    /// semicolon, which is a fact about a command and not about a name.
    SetName {
        dbref: i64,
        name: String,
        #[serde(default)]
        aliases: Vec<String>,
    },
    /// Change your own password.
    ///
    /// For the same reason: `@password old=new` splits on the first `=`, so
    /// the page refused a password containing one — a rule about the shape of
    /// a command, enforced in a browser.
    SetPassword { old: String, new: String },
    /// How big this browser's window is, in the pixels it draws with.
    ///
    /// Not a preference and not saved: it is what the server needs in order to
    /// decide where a newly arrived icon goes, which used to be worked out in
    /// the page because that is where the number was. Sent when the desktop
    /// opens and when the window is resized, and held only for as long as the
    /// connection is.
    Screen { w: i64, h: i64 },
    /// An icon dragged onto an open folder window.
    ///
    /// Two objects, and the person doing it has to control both of them: what
    /// is being moved, because moving somebody's thing away from them is a
    /// change to their thing, and where it is going, because putting things
    /// into somebody's box is a change to their box.
    PutIn { dbref: i64, into: i64 },
    /// The properties control on a window's title bar.
    ///
    /// Deliberately not `Open`: that fires the object's own `double_click`
    /// handler first, so on a scripted object it would re-run the very script
    /// this is meant to see past. This builds the window and touches nothing.
    Properties { dbref: i64 },
    /// Open an editor on an object — the button beside the script box, and
    /// the picture at the top of a properties window.
    ///
    /// The page could open one by itself, since it has the values already. It
    /// asks instead so that the payload is built in one place, by the half
    /// that knows who may read what.
    ///
    /// Either a `dbref`, or a `what` to be resolved by name — the chooser
    /// lets you type an object instead of picking one, and lets an
    /// administrator type whose pictures to list. Names are resolved by the
    /// world, because resolving a name is a permission question and the page
    /// is in no position to ask it.
    Edit {
        kind: String,
        #[serde(default)]
        dbref: Option<i64>,
        #[serde(default)]
        what: Option<String>,
    },
    /// The desktop's layout, to be remembered on the character.
    Prefs { ui: Value },
    /// The profile editor: show me, or write this.
    ///
    /// Seeing is a command permission; writing is God's. Both are decided where
    /// this is answered, so a window that sends `apply` without being allowed
    /// to gets a refusal and the world gets nothing.
    Profiles {
        #[serde(default)]
        action: String,
        /// Which profile is being looked at, or changed.
        #[serde(default)]
        name: String,
        /// For `apply`: the whole desired state of that profile, because every
        /// layer beneath replaces a profile rather than patching one.
        #[serde(default)]
        change: Option<crate::net::profiles::Change>,
    },
    /// Server Settings: `open` to be shown them, `apply` to change some, and
    /// `apply_reload` to change some and then replace the world so that the
    /// ones read at startup take effect too. God's alone, which is decided
    /// where this is answered.
    Settings {
        #[serde(default)]
        action: String,
        /// For `apply`: the settings to change, by key, and their new values.
        #[serde(default)]
        changes: serde_json::Map<String, serde_json::Value>,
    },
    /// The Bans window: `open` to be shown the table, `pardon` to lift the
    /// ticked ones. God's alone, decided where it is answered.
    Bans {
        #[serde(default)]
        action: String,
        /// For `pardon`: the addresses ticked.
        #[serde(default)]
        hosts: Vec<String>,
    },
    /// A board window: `open`, a finished `stroke`, a `partial` one still
    /// being drawn, `undo` the last of your own, or `clear`.
    Board {
        dbref: i64,
        #[serde(default)]
        action: String,
        /// `{c, w, p: [x, y, …]}`, checked by the world.
        #[serde(default)]
        stroke: serde_json::Value,
    },
    /// The Calendar window: `open`, `add`, `remove`, `rsvp`. Only what the
    /// action needs is sent; `calendar` is `mine` or `global`.
    Calendar {
        #[serde(default)]
        action: String,
        #[serde(default)]
        calendar: String,
        #[serde(default)]
        id: u64,
        #[serde(default)]
        title: String,
        /// Seconds since the epoch, UTC: the page has already localised.
        #[serde(default)]
        at: i64,
        #[serde(default)]
        minutes: i64,
        #[serde(default)]
        remind: i64,
        #[serde(default, rename = "where")]
        place: String,
        /// For `rsvp`: `yes` or `no`.
        #[serde(default)]
        answer: String,
    },
    /// The Media Player's radio: `search` asks the station directory,
    /// `add` writes a station into a player's list. Who may is decided
    /// where it is answered.
    Radio {
        #[serde(default)]
        action: String,
        #[serde(default)]
        query: String,
        #[serde(default)]
        dbref: i64,
        #[serde(default)]
        url: String,
        #[serde(default)]
        name: String,
        /// For `remove`: which entries, by their place in the list.
        #[serde(default)]
        tracks: Vec<usize>,
    },
    /// A control on a sound player: play, pause, stop, seek, pick an entry
    /// while paused, or tell me what is playing here.
    ///
    /// Every field is a request. Which object, whether that object is a player
    /// at all, and whether this person is standing near enough to touch it are
    /// all decided where it is answered.
    Sound {
        dbref: i64,
        action: String,
        /// Seconds into the track, for a seek.
        #[serde(default)]
        at: f64,
        /// Which entry in the playlist. For `ended`, which one finished — a
        /// report about a track that is no longer the one playing is ignored,
        /// so two listeners reaching the end together cannot skip two. For
        /// `pick`, the one highlighted.
        #[serde(default)]
        track: Option<usize>,
    },
    /// Something done to a note through its window: a line added, changed,
    /// joined to the next, deleted, or its box ticked; or the boxes turned on
    /// or off. See [`crate::net::notes`].
    Note {
        dbref: i64,
        /// `add`, `set`, `join`, `delete`, `tick` or `checkmarks`.
        action: String,
        /// For `add`, the line. For `set`, what the line is now — with a break
        /// in it where Enter split it in two.
        #[serde(default)]
        text: String,
        /// For `set`, `delete` and `tick`: which line, counting from nought.
        #[serde(default)]
        line: Option<usize>,
        /// The line as the window saw it. Checked, so a window that has fallen
        /// behind cannot act on what is no longer there.
        #[serde(default)]
        was: String,
        /// For `join`, the line under it, as the window saw that one.
        #[serde(default)]
        next: String,
    },
    /// The object explorer's search box and checkmarks.
    ///
    /// Every field is a request rather than a permission — `all` in
    /// particular, which the page only offers to somebody who may control
    /// other people's things but which arrives here from a page that could
    /// have been made to send anything. It is checked again where it is
    /// answered.
    Explore {
        #[serde(default)]
        query: String,
        #[serde(default)]
        players: bool,
        #[serde(default)]
        mine: bool,
        #[serde(default)]
        connected: bool,
        /// Open the window if it is not already there. Set by the WHO object
        /// and by the first search from a window that is already open; a
        /// search typed into an open window does not need it.
        #[serde(default)]
        open: bool,
    },
    /// The History tab on a player window: what has this person been doing?
    ///
    /// The checkmarks arrive as four flags rather than a list of kinds, so
    /// what the page can ask for is fixed by this type. Which of them are
    /// answered at all depends on who is asking, and that is decided where
    /// this is answered — a page that ticks every box for somebody it does not
    /// control still gets only the connection times.
    History {
        dbref: i64,
        #[serde(default)]
        speech: bool,
        #[serde(default)]
        connections: bool,
        #[serde(default)]
        admin: bool,
        #[serde(default)]
        objects: bool,
        #[serde(default)]
        search: String,
    },
    /// A profile dragged onto a player, or dragged off one.
    ///
    /// Profiles are not objects, so they cannot travel by `PutIn`: there is no
    /// dbref to send. The name goes instead, and whether it names a profile
    /// that exists — and whether this person may hand it out — is settled
    /// where this is answered.
    Assign {
        profile: String,
        who: i64,
        /// True to give it, false to take it away.
        #[serde(default)]
        holds: bool,
    },
    /// How far this person's map should reach.
    ///
    /// The panel is a fixed width, so this is what zooming *is*: fewer squares
    /// across the same space is a bigger room. A request like any other —
    /// what it is clamped to is decided where it is answered.
    MapZoom { radius: i32 },
    /// Accept, decline or withdraw a file sent from one person to another.
    ///
    /// The action is a word rather than a variant each, because which of them
    /// this person may do depends on which end of the transfer they are, and
    /// that is settled where it is answered.
    Transfer { id: String, action: String },
    /// Keep-alive from the page.
    Ping,
}

/// The page's own keep-alive, answered here rather than by the world: it is
/// sent to find out whether this socket still works, and the answer must not
/// depend on whether a world happens to be attached at that moment. Compared as
/// it comes, so this half still reads nothing a page says.
const PING_FROM_PAGE: &str = r#"{"type":"ping"}"#;

/// The most a page may send in one message. Under what crosses to the world in
/// one frame, with room for the frame around it — a message that could not
/// cross used to stop everything anybody sent from crossing.
const MOST_FROM_PAGE: usize = 768 * 1024;

/// Accept the upgrade, if this browser is logged in.
///
/// A page that had a connection and lost its socket says so, in the address:
/// `?resume=<token>&seen=<frames it has had>`, and `&fresh=1` when it is a page
/// reloaded in the same tab, with nothing on it yet.
pub async fn handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(asked): axum::extract::Query<std::collections::HashMap<String, String>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    // The cookie is checked before the upgrade, so an unauthenticated socket is
    // never opened at all rather than being opened and then policed.
    // The token as well as the character. A browser that says goodbye should
    // give up the cookie *this* window was opened with and no other, so the
    // gate has to be told which one that was — and the gate is the only half
    // that ever sees a cookie.
    let Some((who, token)) = requester_token(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "Not connected.").into_response();
    };
    // Being used, so not expiring: a login lasts as long as it goes on being
    // used, not a fixed day from when it began.
    state.gate.logins().touch(&token);
    let host = crate::net::http::client_host(&headers, &state.peer);
    let again = Again {
        token: asked.get("resume").cloned().filter(|t| !t.is_empty()),
        seen: asked.get("seen").and_then(|n| n.parse().ok()).unwrap_or(0),
        fresh: asked.get("fresh").is_some_and(|f| f == "1"),
    };
    upgrade
        .max_message_size(MOST_FROM_PAGE)
        .on_upgrade(move |socket| {
            run(socket, state.link, state.gate, state.config, who, host, token, again)
        })
}

/// What a page that had a connection asks for to have it back.
struct Again {
    token: Option<String>,
    seen: u64,
    fresh: bool,
}

/// Why a socket's reading ended.
enum Gone {
    /// Asked to close: by the world, or by a newer socket taking its place.
    Asked,
    /// The page closed it, with this code if it gave one.
    Closed(Option<u16>),
    /// Nothing heard for too long.
    Silent,
    /// The far end vanished, or broke.
    Lost(String),
}

impl Gone {
    fn reason(&self) -> String {
        match self {
            Gone::Asked => "asked".to_string(),
            Gone::Closed(Some(code)) => format!("closed {code}"),
            Gone::Closed(None) => "closed".to_string(),
            Gone::Silent => "silent".to_string(),
            Gone::Lost(why) => format!("lost: {why}"),
        }
    }
}

/// Serve one browser for as long as it stays connected.
/// Turn serde's complaint into something an operator can act on.
///
/// `unknown variant \`explore\`` is a true sentence and a useless one. It has
/// exactly one cause: the page is newer than the binary reading what it sends.
/// The page's files are read from disk on every request, so a deploy replaces
/// them at once, while a running process goes on holding the binary it was
/// started from. A page that has been updated and a process that has not is
/// not an edge case, it is the ordinary order of a deploy.
///
/// It used to be the gate that had not, and the gate cannot be replaced while
/// anybody is connected — so the honest advice was to restart the whole server,
/// and somebody who ran `@reload` three times was right to be annoyed. Frames
/// now cross as text and are read [in the world](crate::net::Hub::message), so
/// the half that needs the new build is the half `@reload` replaces, and the
/// obvious cure is the one that works.
pub(crate) fn explain_refusal(complaint: &str) -> String {
    if complaint.contains("unknown variant") {
        return format!(
            "This desktop is newer than the world it is talking to, so the \
             world does not know what it just asked for ({complaint}). Rebuild \
             and @reload. The page is already up to date."
        );
    }
    format!("bad message: {complaint}")
}

#[allow(clippy::too_many_arguments)]
async fn run(
    socket: WebSocket,
    link: std::sync::Arc<crate::ipc::link::WorldLink>,
    gate: std::sync::Arc<crate::net::gate::Gate>,
    config: std::sync::Arc<crate::config::Config>,
    who: Dbref,
    host: String,
    token: String,
    again: Again,
) {
    let graces = crate::net::gate::Graces {
        dropped: std::time::Duration::from_secs(config.web.reconnect_grace_secs),
        closed: std::time::Duration::from_secs(config.web.closed_grace_secs),
    };
    // How often the socket is pinged — often enough that a router or a mobile
    // carrier never sees the connection go quiet, many of which forget one in a
    // minute or two — and how long the page may then say nothing at all before
    // the socket is taken to be dead.
    let ping_every = std::time::Duration::from_secs(config.web.keepalive_secs.max(1));
    let silent_for = std::time::Duration::from_secs(config.web.dead_after_secs.max(2));
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Wire>();
    // Pictures of a game, newest only. See `Connection::video`.
    let (video, mut pictures) = tokio::sync::watch::channel::<Option<std::sync::Arc<[u8]>>>(None);

    // Output goes through a channel for the same reason telnet's does: a slow
    // browser must never stall a command that other people are waiting on.
    //
    // Pictures come through a second one that holds only the newest, so a
    // page that cannot keep up misses pictures rather than falling behind —
    // and words are never stuck behind a queue of pictures.
    //
    // And a ping, every so often: the browser answers it by itself, which
    // keeps the connection from going quiet and tells the reading half below
    // that the far end is still there.
    let pump = tokio::spawn(async move {
        let mut watching = true;
        let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + ping_every, ping_every);
        loop {
            tokio::select! {
                message = rx.recv() => {
                    let Some(message) = message else { break };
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
                changed = pictures.changed(), if watching => {
                    if changed.is_err() {
                        watching = false;
                        continue;
                    }
                    let picture = pictures.borrow_and_update().clone();
                    if let Some(picture) = picture
                        && sink.send(Message::Binary(picture.to_vec().into())).await.is_err()
                    {
                        break;
                    }
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = sink.close().await;
    });

    // How the world asks this browser to close itself, for `@boot` — and how
    // a newer socket taking this connection over lets this one go.
    let (closer, mut closed) = tokio::sync::oneshot::channel::<()>();
    let coming = crate::net::gate::Coming {
        out: tx.clone(),
        closer,
        video,
    };

    // The connection this page already had, if it asked for one and it is still
    // here; otherwise a new one, named by the gate like every other. Two
    // authorities handing out session ids meant a browser and a terminal could
    // be given the same one, and then each was sent the other's room.
    let resumed = match again.token.as_deref() {
        Some(asked) => gate.resume(asked, who, again.seen, again.fresh, coming),
        None => Err(coming),
    };
    let (session_id, generation) = match resumed {
        Ok(back) => {
            if back.refresh {
                // A page with nothing on it, or one that missed more than was
                // kept: the world draws it again. Nobody else hears a thing.
                link.session(back.session, SessionEvent::Refreshed);
            }
            tracing::info!(
                %host,
                player = %who,
                session = back.session,
                away_ms = back.away.map_or(0, |a| a.as_millis() as u64),
                replayed = back.replayed,
                fresh = again.fresh,
                "browser resumed"
            );
            (back.session, back.generation)
        }
        Err(coming) => {
            let session_id = gate.next_session();
            gate.open_page(session_id, coming, &host, who, token);
            tracing::info!(%host, player = %who, session = session_id, "browser connected");
            (session_id, 1)
        }
    };

    let mut heard = tokio::time::Instant::now();
    let mut told_gate = heard;
    let gone = loop {
        let incoming = tokio::select! {
            frame = stream.next() => frame,
            _ = &mut closed => break Gone::Asked,
            _ = tokio::time::sleep_until(heard + silent_for) => break Gone::Silent,
        };
        let message = match incoming {
            None => break Gone::Lost("ended".to_string()),
            Some(Err(e)) => break Gone::Lost(e.to_string()),
            Some(Ok(message)) => message,
        };
        heard = tokio::time::Instant::now();
        // Not on every frame: a game of Doom sends thirty-five a second, and
        // how long a page has been away is not measured in milliseconds.
        if heard - told_gate >= std::time::Duration::from_secs(1) {
            gate.heard_from(session_id);
            told_gate = heard;
        }
        match message {
            Message::Text(text) if text.as_str() == PING_FROM_PAGE => {
                let _ = tx.send(Wire::Event(json!({ "type": "pong" })));
            }
            Message::Text(text) => {
                // Handed over as it arrived. Reading it here would mean this
                // half had to know every message the page can send, and this
                // half is the one holding the sockets — it cannot be replaced
                // without dropping everybody, so anything it has to know is
                // something `@reload` cannot teach it.
                //
                // The cost is that a malformed frame is refused a round trip
                // later instead of on the spot. A malformed frame is a bug in
                // the page; nobody is waiting on that path.
                link.session(
                    session_id,
                    SessionEvent::Message {
                        body: text.to_string(),
                    },
                );
            }
            // Keys for a game of Doom. The only thing a page sends as bytes,
            // and handled here rather than in the world: thirty-five a second
            // of them have no business waiting on the world's lock.
            Message::Binary(bytes) => gate.doom_input(session_id, &bytes),
            Message::Close(frame) => break Gone::Closed(frame.map(|f| f.code)),
            // Pings and pongs are answered by the library; hearing one is
            // hearing the page.
            _ => {}
        }
    };

    // A socket gone is not, on its own, somebody gone. Their page comes back
    // for the connection if it can, and the world hears nothing unless it
    // does not come back in time.
    let leaving = match gone {
        Gone::Asked => crate::net::gate::Leaving::Asked,
        // 1001 is "going away": a tab closed, or a page reloaded or navigated.
        Gone::Closed(Some(1001)) => crate::net::gate::Leaving::Closed,
        _ => crate::net::gate::Leaving::Dropped,
    };
    let reason = gone.reason();
    match gate.ended(session_id, generation, leaving, graces) {
        crate::net::gate::Ended::Replaced => {
            tracing::debug!(%host, player = %who, session = session_id, "browser socket taken over");
        }
        crate::net::gate::Ended::Closed => {
            tracing::info!(%host, player = %who, session = session_id, reason, "browser disconnected");
        }
        crate::net::gate::Ended::Parked { until } => {
            let wait = until.saturating_duration_since(tokio::time::Instant::now());
            tracing::info!(
                %host,
                player = %who,
                session = session_id,
                reason,
                wait_secs = wait.as_secs(),
                "browser away; keeping its connection"
            );
            let gate = std::sync::Arc::clone(&gate);
            tokio::spawn(async move {
                tokio::time::sleep_until(until).await;
                if gate.expire(session_id, generation) {
                    tracing::info!(%host, player = %who, session = session_id, "browser gone: it did not come back");
                }
            });
        }
    }

    drop(tx);
    let _ = pump.await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_page_ahead_of_its_server_is_told_what_to_do_about_it() {
        // Reported: `bad message: unknown variant \`explore\`` — a true
        // sentence and a useless one. It has one cause and one cure, and
        // neither is in it. The page's files are read from disk on every
        // request, so a deploy replaces them at once, while a running process
        // goes on holding the binary it started from.
        let said = explain_refusal("unknown variant `explore`, expected one of `cmd`");
        // The complaint is still in there: whoever reads this may want to know
        // which message it was.
        assert!(said.contains("explore"), "{said}");

        // And the cure has to be the right one. This used to be read in the
        // gate, which `@reload` does not replace, so the only honest advice
        // was to restart the whole server — and it was reported by somebody
        // who had run `@reload` three times on the strength of an earlier
        // message that said to. Frames now cross as text and are read in the
        // world, so the plain answer is the true one, and this test is here to
        // notice if that ever quietly stops being so.
        assert!(
            said.contains("Rebuild and @reload"),
            "it does not name the cure that now works: {said}"
        );
        assert!(
            !said.contains("whole"),
            "it is still sending people to restart the whole server: {said}"
        );
    }

    #[test]
    fn every_other_complaint_is_reported_as_it_was_made() {
        // A malformed frame is the page's own bug, and dressing it up as a
        // deploy problem would send somebody restarting a perfectly good world.
        let said = explain_refusal("invalid type: floating point `55.5`, expected i64");
        assert!(said.starts_with("bad message: "), "{said}");
        assert!(!said.contains("@reload"), "{said}");
    }

    use super::*;

    #[test]
    fn the_half_holding_the_socket_does_not_read_what_crosses_it() {
        // The whole of step 32.1, as a property rather than a behaviour.
        //
        // Every message the page can send used to be decoded here, in the half
        // that holds the TCP listener and every open connection — so the half
        // that cannot be replaced without disconnecting everybody had to know
        // about each one, and teaching it a new one cost a full restart. A new
        // `map_zoom` button was reported as broken after a rebuild and three
        // `@reload`s, and it could not have been anything else.
        //
        // Nothing stops somebody putting the parse back, which is why this is
        // here: it would compile, it would pass every other test, and the
        // first sign of it would be the same bug reported again.
        let source = include_str!("ws.rs");
        let run = source
            .split("\nasync fn run(")
            .nth(1)
            .expect("no run()")
            .split("\n}")
            .next()
            .unwrap_or_default();
        assert!(
            !run.contains("ClientMessage"),
            "the gate is reading frames again:\n{run}"
        );
        assert!(
            run.contains("body: text.to_string()"),
            "the frame is not handed across as it arrived:\n{run}"
        );
    }

    fn parse(raw: &str) -> Result<ClientMessage, serde_json::Error> {
        serde_json::from_str(raw)
    }

    #[test]
    fn a_command_frame_is_understood() {
        let m = parse(r#"{"type":"cmd","line":"say hello"}"#).unwrap();
        assert!(matches!(m, ClientMessage::Cmd { line, quiet: false, reply_to: None } if line == "say hello"));
        let m = parse(r#"{"type":"cmd","line":"say yes","reply_to":7}"#).unwrap();
        assert!(matches!(m, ClientMessage::Cmd { reply_to: Some(7), .. }));
    }

    #[test]
    fn a_board_frame_carries_its_stroke_unread() {
        let m = parse(r#"{"type":"board","dbref":9,"action":"stroke","stroke":{"c":1,"w":5,"p":[1,2,3,4]}}"#).unwrap();
        assert!(matches!(m, ClientMessage::Board { dbref: 9, ref action, ref stroke } if action == "stroke" && stroke["p"][2] == 3));
        let m = parse(r#"{"type":"board","dbref":9,"action":"open"}"#).unwrap();
        assert!(matches!(m, ClientMessage::Board { stroke: serde_json::Value::Null, .. }));
    }

    #[test]
    fn a_reaction_frame_is_understood() {
        let m = parse(r#"{"type":"react","said":7,"emoji":"👍"}"#).unwrap();
        assert!(matches!(m, ClientMessage::React { said: 7, emoji } if emoji == "👍"));
    }

    #[test]
    fn a_mail_frame_needs_only_what_its_act_uses() {
        let m = parse(r#"{"type":"mail","act":"list","folder":"sent"}"#).unwrap();
        assert!(matches!(m, ClientMessage::Mail { act, folder, .. } if act == "list" && folder == "sent"));
        let m = parse(r#"{"type":"mail","act":"send","to":"Ada","subject":"Hi","body":"x"}"#).unwrap();
        assert!(matches!(m, ClientMessage::Mail { to, .. } if to == "Ada"));
    }

    #[test]
    fn an_edit_frame_is_understood() {
        let m = parse(r#"{"type":"edit_said","said":7,"text":"hello"}"#).unwrap();
        assert!(matches!(m, ClientMessage::EditSaid { said: 7, text } if text == "hello"));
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

        // Every checkmark left out, which is what an older page would send.
        // They default to off rather than on, so a page that has not learned
        // to ask for speech does not accidentally ask for it.
        let m = parse(r#"{"type":"history","dbref":7}"#).unwrap();
        assert!(matches!(
            m,
            ClientMessage::History {
                dbref: 7,
                speech: false,
                connections: false,
                admin: false,
                objects: false,
                ..
            }
        ));

        let m = parse(r#"{"type":"assign","profile":"builder","who":7,"holds":true}"#).unwrap();
        assert!(matches!(
            m,
            ClientMessage::Assign { who: 7, holds: true, ref profile } if profile == "builder"
        ));
        // Left out means taking it away, so a malformed frame cannot grant
        // anything by omission.
        let m = parse(r#"{"type":"assign","profile":"builder","who":7}"#).unwrap();
        assert!(matches!(m, ClientMessage::Assign { holds: false, .. }));
    }

    #[test]
    fn a_line_the_page_sent_on_somebody_s_behalf_can_be_marked_quiet() {
        // The page writes attributes as you drag and type, and the world
        // confirming each one back is noise. Absent means loud, so a client
        // that has never heard of this keeps behaving as it did.
        let m = parse(r#"{"type":"cmd","line":"@set #1/ZOOM=200","quiet":true}"#).unwrap();
        assert!(matches!(m, ClientMessage::Cmd { quiet: true, .. }));
        let m = parse(r#"{"type":"cmd","line":"look"}"#).unwrap();
        assert!(matches!(m, ClientMessage::Cmd { quiet: false, .. }));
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
        assert!(matches!(m, ClientMessage::Cmd { line, .. } if line.is_empty()));
    }
}
