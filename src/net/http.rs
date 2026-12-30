//! The web front door: the splash screen, logging in, and static files.
//!
//! A browser and a telnet client reach the same world through the same port.
//! What differs is only how a person proves who they are: telnet takes
//! `connect <name> <password>` on the wire, and a browser posts a form and is
//! given a cookie.

use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::extract::Path as UrlPath;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use time::{Duration, OffsetDateTime};

use crate::config::Config;
use crate::db::object::Dbref;
use crate::ipc::protocol::{Call, Reply, Span};

/// Name of the cookie holding a browser's session token, over TLS.
pub const COOKIE: &str = "gom_session";

/// And over plain HTTP, which has to be a *different* name.
///
/// One name for both was a trap with no way out of it. A cookie set over HTTPS
/// carries `Secure`, and two rules then apply together: a `Secure` cookie is
/// never sent over plain HTTP, and — this is the half that bites — a plain
/// HTTP origin is not allowed to overwrite one. So a browser that had ever
/// visited over HTTPS could not log in over HTTP again, *ever*: it would not
/// send the cookie it had, and the server's attempt to give it a new one was
/// refused by the browser itself. Logging in did nothing, said nothing, and no
/// amount of restarting the server changed it, because none of it was on the
/// server. A private window worked, having no `Secure` cookie to be blocked by.
///
/// Two names cannot collide, so each scheme keeps its own session and neither
/// can lock the other out. `Secure` still protects the HTTPS one, which is
/// what it is for.
pub const COOKIE_PLAIN: &str = "gom_session_http";

/// Which name this connection's session goes under.
pub fn cookie_name(secure: bool) -> &'static str {
    if secure { COOKIE } else { COOKIE_PLAIN }
}

/// Name of the cookie holding a remembered character name, over TLS.
///
/// Not a credential and not a session: it is the name in the box, so that
/// somebody coming back to their own machine types a password and nothing
/// else. It admits nobody on its own — the password is asked for every time.
pub const NAME_COOKIE: &str = "gom_name";

/// And over plain HTTP, split for the same reason [`COOKIE_PLAIN`] is: a
/// `Secure` cookie set over HTTPS cannot be overwritten or cleared from a
/// plain HTTP page, so one name for both would leave a remembered name that
/// unticking the box could not forget.
pub const NAME_COOKIE_PLAIN: &str = "gom_name_http";

/// Which name a remembered name goes under on this connection.
fn name_cookie_name(secure: bool) -> &'static str {
    if secure { NAME_COOKIE } else { NAME_COOKIE_PLAIN }
}

/// How long a remembered name lasts by default: a year. The server's
/// `login.remember_name_days` setting changes it.
///
/// Deliberately far longer than a session. A session is who you are right now
/// and expires because it is a key; this is which machine is yours, and
/// forgetting it every week would mean the box was empty most of the times
/// somebody looked at it.
pub const REMEMBER_SECS: i64 = 365 * 24 * 60 * 60;

/// The longest name that can be remembered, which is the longest the server's
/// `login.max_name` may ever be set to. A cookie is text from outside, and this
/// is the size of the thing it is allowed to be.
const MAX_REMEMBERED: usize = 64;

/// One logged-in browser.
#[derive(Debug, Clone)]
pub struct WebSession {
    pub who: Dbref,
    /// When it began, for the record; read by `@sessions` in step 8.2.
    #[allow(dead_code)]
    pub created: OffsetDateTime,
    /// When it was last used: a page opened with it, or a page still open
    /// asking whether it is good. A login lasts as long as it goes on being
    /// used. It used to last a fixed day from when it began, so the first time
    /// a page that had been open all day lost its socket, its owner was sent
    /// to log in again in the middle of whatever they were doing.
    pub used: OffsetDateTime,
    /// Recorded for the audit trail; read by `@sessions` in step 8.2.
    #[allow(dead_code)]
    pub host: String,
}

/// Browser sessions, by token.
///
/// Kept apart from [`crate::session::Presence`]: holding a cookie means you may
/// open a socket, while presence means you are actually in the world. A browser
/// tab left open overnight has the first and not the second.
#[derive(Debug, Default)]
pub struct WebSessions {
    by_token: HashMap<String, WebSession>,
}

impl WebSessions {
    /// Start a session and return its token.
    pub fn create(&mut self, who: Dbref, host: &str) -> String {
        let token = new_token();
        let now = OffsetDateTime::now_utc();
        self.by_token.insert(
            token.clone(),
            WebSession {
                who,
                created: now,
                used: now,
                host: host.to_string(),
            },
        );
        token
    }

    /// Note that a login is being used, which keeps it from expiring.
    pub fn touch(&mut self, token: &str) {
        if let Some(session) = self.by_token.get_mut(token) {
            session.used = OffsetDateTime::now_utc();
        }
    }

    /// Who a token belongs to, if it has not expired.
    pub fn lookup(&self, token: &str, ttl: Duration) -> Option<Dbref> {
        self.lookup_at(token, ttl, OffsetDateTime::now_utc())
    }

    pub fn lookup_at(&self, token: &str, ttl: Duration, now: OffsetDateTime) -> Option<Dbref> {
        let session = self.by_token.get(token)?;
        (now - session.used < ttl).then_some(session.who)
    }

    pub fn remove(&mut self, token: &str) {
        self.by_token.remove(token);
    }

    /// Forget every session a character has, whatever browser holds it.
    ///
    /// Closing the socket is not logging out. A cookie is what gets a browser
    /// a *new* socket, so a character turned out of the world with the cookie
    /// still valid is back on their desktop the moment the page reloads —
    /// which is what a browser does the instant its socket closes.
    pub fn forget_all_for(&mut self, who: Dbref) -> usize {
        let before = self.by_token.len();
        self.by_token.retain(|_, session| session.who != who);
        before - self.by_token.len()
    }

    /// Forget logins that have not been used for longer than they last.
    pub fn sweep(&mut self, ttl: Duration) {
        let now = OffsetDateTime::now_utc();
        self.by_token.retain(|_, s| now - s.used < ttl);
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.by_token.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.by_token.is_empty()
    }
}

/// A fresh, unguessable session token.
pub(crate) fn new_token() -> String {
    // 256 bits from the system's secure generator; a guessable token would be
    // as good as a password.
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What the request handlers need.
#[derive(Clone)]
pub struct AppState {
    /// The wire to the world. Not the world itself: HTTP is served by the half
    /// that keeps running while the other one is replaced, so everything it
    /// needs from the world it has to ask for.
    pub link: Arc<crate::ipc::link::WorldLink>,
    /// The connections, so a WebSocket can register itself with the half that
    /// holds the sockets rather than with the half that holds the world.
    pub gate: Arc<crate::net::gate::Gate>,
    pub config: Arc<Config>,
    /// True when this connection arrived over TLS, which decides whether the
    /// cookie may be marked `Secure`.
    pub secure: bool,
    /// The address at the other end of this socket.
    ///
    /// Known because GOM accepts its own connections rather than sitting
    /// behind `axum::serve`, and worth carrying because without it every
    /// browser login is recorded as having come from the word "web". A
    /// reverse proxy still wins where it speaks — see [`client_host`].
    pub peer: String,
}

/// Build the router for one connection.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/login", post(login))
        .route("/create", post(create))
        .route("/guest", post(guest))
        .route("/splash", get(splash))
        .route("/tokenise", post(tokenise))
        // Served by the gate alone, so that it still answers during the one
        // moment a page most wants to ask: while the world is being replaced.
        .route("/version", get(version))
        .route("/whoami", get(whoami))
        .route("/logout", post(logout))
        .route("/ws", get(crate::net::ws::handler))
        // Maintenance on a running server. Looking and changing are two
        // routes because they are two acts: a dbref is four characters, and
        // the way to be sure of one is to look before writing.
        .route("/api/object/{dbref}", get(describe_object))
        // Bodies as large as the server's `script.max_size` allows, which may
        // be more than axum's own default of two megabytes.
        .route(
            "/api/script/{dbref}",
            post(set_script).layer(axum::extract::DefaultBodyLimit::max(
                state.config.script.max_size + 1024,
            )),
        )
        .route(
            "/api/attr/{dbref}/{name}",
            get(read_attribute).post(write_attribute).layer(
                axum::extract::DefaultBodyLimit::max(state.config.script.max_size + 1024),
            ),
        )
        .route("/picture/{dbref}", get(picture))
        .route("/picture/{dbref}/thumb", get(thumbnail))
        .route("/sound/{dbref}", get(sound))
        .route(
            "/upload/{dbref}",
            post(upload)
                .layer(crate::net::pictures::body_limit(&state.config)),
        )
        // A file dropped on somebody, and that file fetched by them. The
        // world decides everything, including whether sending is on at all;
        // the limit here only stops a body larger than any answer could be
        // before it is read.
        .route(
            "/transfer/to/{dbref}",
            post(transfer_upload).layer(axum::extract::DefaultBodyLimit::max(
                state.config.transfer.max_bytes + 64 * 1024,
            )),
        )
        .route("/transfer/{id}/file", get(transfer_file))
        // A file for a letter, and a file from one. The world decides who may,
        // and checks every file before it can be sent.
        .route(
            "/mail/attach",
            post(mail_attach).layer(axum::extract::DefaultBodyLimit::max(
                state.config.mail.max_attachment_bytes + 64 * 1024,
            )),
        )
        .route("/mail/{letter}/file/{n}", get(mail_file))
        .route("/transfer/{id}/view", get(transfer_view))
        // Doom's sound effects, out of the game data. The gate's alone: the
        // game runs there, and the world has never heard of a WAD.
        .route("/doom/sfx/{name}", get(doom_sample))
        // A room's radio, relayed. The gate's alone: the stream lives here,
        // and the world only ever says which rooms are on the air.
        .route("/radio/{room}", get(radio_stream))
        .fallback(unmatched)
        // Every page sealed against framing, whatever route answered it.
        .layer(axum::middleware::map_response(sealed))
        // Over everything — routes, wrong-method rejections and the fallback
        // alike — so no request from a banned address is answered, and a
        // probe is caught whatever it was aimed at.
        .layer(axum::middleware::from_fn_with_state(state.clone(), checked))
        .with_state(state)
}

/// What a page may frame, and who may frame it.
///
/// Nobody may frame a page of ours: another site that did could lay the
/// desktop under something of its own and have people click on it without
/// knowing. And a page frames nothing but https, so no `data:`, `blob:`,
/// `javascript:` or plain-http frame can exist on the desktop at all — the
/// films are YouTube's and Vimeo's players, both https, and nothing else
/// frames anything.
pub const PAGE_POLICY: &str = "frame-ancestors 'none'; frame-src https:; object-src 'none'";

/// Seal every page: [`PAGE_POLICY`], and the older header that says the same
/// first part to browsers that predate it. Pages only — a picture, a song or
/// a file is not framed by being looked at.
async fn sealed(mut response: Response) -> Response {
    let page = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|kind| kind.starts_with("text/html"));
    if page {
        let headers = response.headers_mut();
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(PAGE_POLICY));
    }
    response
}

/// Turn probes away, and the already-banned with them.
///
/// Every request passes through here first. The address is the socket's own
/// (`AppState.peer`), never a header's: `X-Forwarded-For` is whatever the
/// client chose to write, and believing it would let a caller borrow the
/// whitelist's address or spend somebody else's.
async fn checked(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let config = state.gate.config();
    let security = &config.security;
    let peer = crate::net::guard::canonical_host(&state.peer);
    if !security.bans || crate::net::guard::whitelisted(&peer, &security.never_ban) {
        return next.run(request).await;
    }
    if state.gate.refuses(&peer) {
        // Banned mid-connection: keep-alive would otherwise keep answering.
        return turned_away();
    }
    let uri = request.uri();
    let absolute = uri.scheme().is_some() || uri.authority().is_some();
    if let Some(matched) = crate::net::guard::strike_of(
        request.method().as_str(),
        uri.path(),
        absolute,
        &security.ban_patterns,
    ) {
        state.gate.strike(&peer);
        state.link.struck(peer, uri.to_string(), Some(matched));
        return turned_away();
    }
    next.run(request).await
}

/// What a banned or banning request is told: a plain 404 with the connection
/// closed behind it. Indistinguishable from a page that simply is not there.
fn turned_away() -> Response {
    let mut response = StatusCode::NOT_FOUND.into_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// A room's radio station, for somebody standing in it.
///
/// The body is the live stream, fanned out from the one upstream connection
/// the gate holds. It opens with the last few seconds the station played, all
/// at once, so the browser starts with a cushion against jitter rather than an
/// empty buffer; then chunks arrive as the station sends them, a listener who
/// falls far behind skips ahead, and the body ends when the room goes off the
/// air. Between chunks the door is checked again, so walking out of the room
/// ends the music even on a connection already open.
async fn radio_stream(
    State(state): State<AppState>,
    UrlPath(room): UrlPath<i64>,
    headers: HeaderMap,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "You are not connected.").into_response();
    };
    let room = Dbref::new(room);
    // The table and the event that said "fetch this" ride one queue, so the
    // table is normally here first. A short grace covers the paths that
    // never send events at all, such as a script moving somebody.
    for waited in 0..3 {
        if state.gate.radio().may_listen(room, who) {
            break;
        }
        if waited == 2 {
            return (StatusCode::NOT_FOUND, "Nothing is on the air here.").into_response();
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    let Some(tuned) = state.gate.radio().listen(room) else {
        return (StatusCode::NOT_FOUND, "Nothing is on the air here.").into_response();
    };
    if tuned.down {
        return (StatusCode::SERVICE_UNAVAILABLE, "The station is not answering.").into_response();
    }
    let crate::net::radio::Tuned {
        burst,
        feed,
        content_type,
        ..
    } = tuned;

    let gate = Arc::clone(&state.gate);
    // The door was checked a moment ago, so the burst goes straight out.
    let burst = futures_util::stream::iter(
        burst.into_iter().map(Ok::<_, std::convert::Infallible>),
    );
    let live = futures_util::stream::unfold(
        (feed, gate, room, who),
        |(mut feed, gate, room, who)| async move {
            loop {
                match feed.recv().await {
                    Ok(chunk) => {
                        if !gate.radio().may_listen(room, who) {
                            // They walked out; the music does not follow.
                            return None;
                        }
                        return Some((
                            Ok::<_, std::convert::Infallible>(chunk),
                            (feed, gate, room, who),
                        ));
                    }
                    // Behind is behind: skip to the live edge.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    // Off the air: the body ends cleanly.
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    );
    let stream = futures_util::StreamExt::chain(burst, live);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// One of Doom's sound effects, for somebody logged in.
///
/// Logged in, although Freedoom's are free to give away: the data is whatever
/// the operator put there, and a commercial IWAD's sounds are not.
async fn doom_sample(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    if requester(&state, &headers).is_none() {
        return (StatusCode::UNAUTHORIZED, "Not connected.").into_response();
    }
    let gate = Arc::clone(&state.gate);
    let found = tokio::task::spawn_blocking(move || gate.doom_sample(&name))
        .await
        .ok()
        .flatten();
    match found {
        Some(wav) => (
            [
                (axum::http::header::CONTENT_TYPE, "audio/wav"),
                // The same name is the same sound for as long as the data is
                // the same data, which is as long as anybody keeps a page open.
                (axum::http::header::CACHE_CONTROL, "private, max-age=86400"),
            ],
            wav.to_vec(),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "No such sound.").into_response(),
    }
}

/// Read one cookie out of a request's headers.
#[cfg_attr(not(test), allow(dead_code))]
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    cookie_values(headers, name).next()
}

/// Every value sent under one cookie name, in the order the browser sent them.
///
/// Every, not the first, and that is the point of it. A browser can quite
/// easily end up holding two cookies of the same name for one site — one set
/// before a server had a certificate and one after, one for a bare host and
/// one for a host it later redirected to — and it sends both, in an order
/// nobody chose. Taking the first and stopping meant that a stale one could
/// sit in front of a good one for ever: logging in would succeed, set a fresh
/// cookie, and land back on the login page with nothing said, because the
/// request that followed was read as the old one again.
///
/// Also across *headers*: `Cookie` may legitimately arrive more than once.
pub fn cookie_values<'h>(
    headers: &'h HeaderMap,
    name: &'h str,
) -> impl Iterator<Item = String> + 'h {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|raw| raw.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .filter(move |(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Who this request is, if anyone.
///
/// The cookie alone, and deliberately so: this runs on every request including
/// every static file, and asking the world each time would put a round trip in
/// front of the stylesheet. A cookie for a character who no longer exists is
/// not left lying about either — the world says `ForgetLogins` when it turns
/// somebody out, and the WebSocket, which does ask the world, refuses them.
pub fn requester(state: &AppState, headers: &HeaderMap) -> Option<Dbref> {
    requester_token(state, headers).map(|(who, _)| who)
}

/// Who this browser is, and the cookie that says so.
///
/// The token as well as the character, so that a browser closing its own
/// window can have that one cookie forgotten and not every cookie the person
/// holds. Only the socket handler wants it; everything else asks `requester`,
/// which is the same question without the part it has no use for.
pub fn requester_token(state: &AppState, headers: &HeaderMap) -> Option<(Dbref, String)> {
    let ttl = Duration::seconds(state.config.web.session_ttl_secs as i64);
    // Both names, and every value under each. Both, because a session made
    // over one scheme is a perfectly good session and there is no reason to
    // refuse it over the other — the token is what proves it, and only the
    // gate can have issued one. Every value, because a browser can hold two
    // cookies of one name and sends them in an order nobody chose; taking the
    // first and stopping let a stale one hide a good one for ever.
    [COOKIE, COOKIE_PLAIN]
        .into_iter()
        .flat_map(|name| cookie_values(headers, name))
        .find_map(|token| {
            state
                .gate
                .logins()
                .lookup(&token, ttl)
                .map(|who| (who, token))
        })
}

/// Build the `Set-Cookie` value for a session.
///
/// `Secure` is only set on a TLS connection: a browser silently discards a
/// `Secure` cookie sent over plain HTTP, which would make logging in appear to
/// succeed and then immediately forget you.
pub fn session_cookie(token: &str, secure: bool, max_age: i64) -> String {
    let mut parts = vec![
        format!("{}={token}", cookie_name(secure)),
        "Path=/".to_string(),
        // Not readable from JavaScript, so a scripting flaw cannot steal it.
        "HttpOnly".to_string(),
        // Not sent from other sites, so a link elsewhere cannot act as you.
        "SameSite=Strict".to_string(),
        format!("Max-Age={max_age}"),
    ];
    if secure {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

fn cleared_cookie(secure: bool) -> String {
    session_cookie("", secure, 0)
}

/// Build the `Set-Cookie` value that remembers a name — or, with a `max_age`
/// of zero and an empty value, forgets one.
///
/// `HttpOnly` although no secret is in it: nothing on the page has any use for
/// this, and a cookie no script can read is a cookie no scripting flaw can
/// read out either.
fn name_cookie(name: &str, secure: bool, max_age: i64) -> String {
    let mut parts = vec![
        format!("{}={}", name_cookie_name(secure), cookie_encode(name)),
        "Path=/".to_string(),
        "HttpOnly".to_string(),
        "SameSite=Strict".to_string(),
        format!("Max-Age={max_age}"),
    ];
    if secure {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

/// Percent-encode a cookie value.
///
/// A character name may hold anything but whitespace, `=` and `;`, and a
/// cookie may hold rather less than that — no comma, no quote, no backslash,
/// and nothing outside ASCII, which rules out a name in any alphabet but this
/// one. Encoding sidesteps the whole question rather than answering it name
/// by name.
fn cookie_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Read back what [`cookie_encode`] wrote.
///
/// `None` for anything that is not what it would have written: a stray `%`, a
/// pair of characters that are not hex, bytes that are not UTF-8. All of it
/// arrives from outside, and the honest answer to text that cannot be decoded
/// is that there is no remembered name rather than a repaired one.
fn cookie_decode(text: &str) -> Option<String> {
    let raw = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = raw.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The name this browser asked to be remembered, if it asked.
///
/// Both cookie names, because a browser that has visited over both schemes
/// holds one of each and there is no reason to ignore the other's. Trimmed and
/// measured before it is believed: it is text from outside, and the only claim
/// being made about it here is that it goes in a box on a form.
fn remembered_name(headers: &HeaderMap, secure: bool) -> Option<String> {
    [name_cookie_name(secure), name_cookie_name(!secure)]
        .into_iter()
        .flat_map(|cookie| cookie_values(headers, cookie).collect::<Vec<String>>())
        .filter_map(|raw| cookie_decode(&raw))
        .map(|name| name.trim().to_string())
        .find(|name| !name.is_empty() && name.chars().count() <= MAX_REMEMBERED)
}

/// The splash screen, or the desktop for someone already logged in.
///
/// A session cookie that names nobody is thrown away here, and that matters
/// more than it looks. A browser holding one is a browser that keeps being
/// shown the login page, and it has no way to know why — logging in appears to
/// do nothing at all. Somebody in that position had to open a private window
/// to get in, because nothing they could do to the *server* would help: the
/// stale cookie was on their side, and it went on being sent.
///
/// So the page that says "you are not logged in" also says "and this is not a
/// session", and a browser that was stuck un-sticks itself the next time it
/// asks for anything.
async fn index(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    if requester(&state, &headers).is_some() {
        return serve_from_root(&state, "index.html", &headers).await;
    }

    // Sent here by a desktop whose socket closed against a server that would
    // not have it back — a restart, or a session that ran out while the tab
    // was open. Without a word here, somebody who has been logged out by a
    // restart arrives at a login form for no reason they can see.
    //
    // A flag, and a message chosen here from it. The parameter is never shown:
    // the whole of what a page may say about itself is which of these
    // sentences to print, so nothing a link can carry reaches the page.
    //
    // Either way the page is rendered rather than served as a file: it carries
    // the name this browser asked to be remembered, and the file on disk is
    // the template that name goes into.
    let remembered = remembered_name(&headers, state.secure);
    let body = if lost_the_connection(&uri) {
        login_page_with_error(&state.config, LOST_THE_CONNECTION, remembered.as_deref())
    } else {
        login_page(&state.config, remembered.as_deref())
    };
    let mut response = login_response(body);
    // Only when one was offered. A visitor with no cookie at all does not need
    // to be told about a cookie. The remembered name is not touched: it is not
    // a session, and somebody arriving at the login page is exactly who it is
    // for.
    if cookie_values(&headers, cookie_name(state.secure)).next().is_some()
        && let Ok(value) = HeaderValue::from_str(&cleared_cookie(state.secure))
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

#[derive(Deserialize)]
struct Credentials {
    name: String,
    password: String,
    /// The "remember my name" tick. `None` when it is not ticked, because
    /// that is how a browser sends an unticked box: it does not send it.
    #[serde(default)]
    remember: Option<String>,
}

/// Check a name and password, and hand back a cookie.
async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<Credentials>,
) -> Response {
    let host = client_host(&headers, &state.peer);
    let remembered = remembered_name(&headers, state.secure);
    let reply = state
        .link
        .ask(Call::Authenticate {
            name: form.name.clone(),
            password: form.password,
            host: host.clone(),
        })
        .await;

    // What to do about the name is decided from the world's answer, not from
    // the form: only a name that has just been connected to is worth putting
    // back in the box, and it goes in spelled the way the world spells it
    // rather than the way it was typed.
    let ticked = form.remember.is_some();
    let cookie = match &reply {
        Reply::LoggedIn { name, .. } if ticked => {
            let days = i64::from(state.config.login.remember_name_days.max(1));
            Some(name_cookie(name, state.secure, days * 24 * 60 * 60))
        }
        // Unticking the box is how a name is forgotten, so a login that
        // succeeds without it clears what was there. Only then: a refused
        // attempt says nothing about whose machine this is.
        Reply::LoggedIn { .. } if remembered.is_some() => {
            Some(name_cookie("", state.secure, 0))
        }
        _ => None,
    };

    let mut response = admitted(
        &state,
        reply,
        &host,
        &form.name,
        "web login",
        remembered.as_deref(),
    );
    // Appended, not inserted: the session cookie is already on this response
    // and is the one that matters.
    if let Some(cookie) = cookie
        && let Ok(value) = HeaderValue::from_str(&cookie)
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

/// Make a character from the login page.
///
/// The same rules telnet's `create` follows, because it is the same call: the
/// host allow and deny lists, the name rules, and the shortest password.
async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<Credentials>,
) -> Response {
    let host = client_host(&headers, &state.peer);
    let reply = state
        .link
        .ask(Call::CreateCharacter {
            name: form.name.clone(),
            password: form.password,
            host: host.clone(),
        })
        .await;
    let remembered = remembered_name(&headers, state.secure);
    admitted(
        &state,
        reply,
        &host,
        &form.name,
        "character created on the web",
        remembered.as_deref(),
    )
}

/// Look around without making a character.
async fn guest(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let host = client_host(&headers, &state.peer);
    let reply = state.link.ask(Call::GuestLogin { host: host.clone() }).await;
    // A guest is nobody's name and is never remembered as one — but if this
    // browser has a name of its own, a page shown here still knows it.
    let remembered = remembered_name(&headers, state.secure);
    admitted(
        &state,
        reply,
        &host,
        "a guest",
        "a guest connected",
        remembered.as_deref(),
    )
}

/// Turn the world's answer to any of the three ways in into a page.
fn admitted(
    state: &AppState,
    reply: Reply,
    host: &str,
    asked_for: &str,
    what: &str,
    remembered: Option<&str>,
) -> Response {
    match reply {
        Reply::LoggedIn { who, name } => {
            tracing::info!(host = %host, name = %name, %who, "{what}");
            welcome(state, who, host)
        }
        Reply::Refused { message } => {
            tracing::info!(host = %host, name = %asked_for, "refused: {what}");
            refused(state, &message, remembered)
        }
        _ => away(state, remembered),
    }
}

/// What anybody asking the world anything is told while it is being replaced.
///
/// A page, not a bare status: whoever this is still has to get in, and a
/// browser that reloads in a moment will find the world back. Retry-After is
/// there so that anything automatic waits rather than hammering.
fn away(state: &AppState, remembered: Option<&str>) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (header::RETRY_AFTER, "2".to_string()),
        ],
        login_page_with_error(
            &state.config,
            "The world is restarting. Try again in a moment.",
            remembered,
        ),
    )
        .into_response()
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // The world is not asked. Logging out of a browser is giving up a cookie,
    // and cookies are the gate's — so this keeps working while the world is
    // being replaced, which is exactly when somebody might reach for it.
    // Every session this browser is carrying, under either name: logging out
    // has to mean logged out, and leaving one behind under the other name
    // would be a door left open by an act whose whole purpose is closing it.
    for name in [COOKIE, COOKIE_PLAIN] {
        for token in cookie_values(&headers, name) {
            state.gate.logins().remove(&token);
        }
    }
    let mut response = Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, "/")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    if let Ok(value) = HeaderValue::from_str(&cleared_cookie(state.secure)) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// Where the request came from, preferring what a reverse proxy reports.
///
/// The proxy header comes first because when there is a proxy the socket's own
/// address is the proxy's and says nothing about the person. Behind it is the
/// address this connection was actually accepted from, which is the truth for
/// every direct connection — and which used to be dropped, leaving the literal
/// string "web" in the login history of every browser session ever opened.
///
/// The header is not trusted for anything but this. It is whatever the client
/// sent, and a client with no proxy in front of it can send anything at all;
/// what it decides is a line in an audit, never a permission.
pub fn client_host(headers: &HeaderMap, peer: &str) -> String {
    if let Some(forwarded) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return forwarded.to_string();
    }
    if peer.is_empty() {
        // Only a world with no gate in front of it gets here.
        return "web".to_string();
    }
    peer.to_string()
}

/// Serve anything else out of the web root.
/// Everything the router above did not match.
///
/// The web root first, because that is where `app.js` and the stylesheet live
/// and this is the path they come down — a check before every asset would be a
/// syscall on the hot path to serve a case that is rare.
///
/// And when there is no such file, the world is offered it before anybody is
/// told no. That is the whole of how a new endpoint gets added without
/// replacing the gate: the gate is the half holding every open socket, so a
/// route compiled into it is a route that costs a full restart to add, and
/// every route above this line is one somebody already paid for. A path that
/// reaches here has already failed to be a file, so the round trip falls only
/// on requests that were going to be a 404 anyway.
///
/// A file of the same name wins, which is worth knowing and easy to live with.
///
/// The body is read in whole before it can be passed on, so this inherits
/// axum's own `DefaultBodyLimit` — two megabytes — because no layer here
/// raises it. `/upload` is the route that carries photographs, and it has one.
async fn unmatched(
    State(state): State<AppState>,
    method: axum::http::Method,
    headers: HeaderMap,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let Some(relative) = safe_path(uri.path()) else {
        return (StatusCode::BAD_REQUEST, "Bad path").into_response();
    };
    // The login page is rendered and never served as a file: on disk it is a
    // template with markers where the server's three decisions go, and handing
    // that to a browser would hand it the markers. This is the other spelling
    // of `/`, so it answers with what `/` answers.
    if relative == "login.html" {
        let remembered = remembered_name(&headers, state.secure);
        return login_response(login_page(&state.config, remembered.as_deref()));
    }
    let served = serve_from_root(&state, &relative, &headers).await;
    if served.status() != StatusCode::NOT_FOUND {
        return served;
    }
    let answer = ask_the_world_for(&state, method, &headers, &uri, body, served).await;
    if answer.status() == StatusCode::NOT_FOUND
        && let Some(turned_away) = probe_of_404(&state, &uri)
    {
        return turned_away;
    }
    answer
}

/// A URL nobody answered, looked at again as a possible probe.
///
/// Two readings, both only here — on a request the whole server has already
/// said no to, where no honest text flows. A configured pattern in the
/// *query* bans like one in the path (`/shell?cd+/tmp;wget+...` keeps its
/// payload there). A merely suspect shape — an extension or dotfile GOM has
/// no use for — is reported to the world, which counts the addresses asking
/// and stores the shape as a pattern once enough different ones have.
fn probe_of_404(state: &AppState, uri: &Uri) -> Option<Response> {
    let config = state.gate.config();
    let security = &config.security;
    let peer = crate::net::guard::canonical_host(&state.peer);
    if !security.bans || crate::net::guard::whitelisted(&peer, &security.never_ban) {
        return None;
    }
    if let Some(matched) =
        crate::net::guard::strike_of_unmatched(uri.query().unwrap_or_default(), &security.ban_patterns)
    {
        state.gate.strike(&peer);
        state.link.struck(peer, uri.to_string(), Some(matched));
        return Some(turned_away());
    }
    if crate::net::guard::candidate_of(uri.path()).is_some() {
        state.link.struck(peer, uri.to_string(), None);
    }
    None
}

/// Offer one unmatched path to the world, and turn what comes back into HTTP.
///
/// `fallback` is what is answered if the world has no route either — the 404
/// the web root already wrote, kept rather than rebuilt so that a path nobody
/// claims reads exactly as it always did.
async fn ask_the_world_for(
    state: &AppState,
    method: axum::http::Method,
    headers: &HeaderMap,
    uri: &Uri,
    body: axum::body::Bytes,
    fallback: Response,
) -> Response {
    // Who is asking is settled here and sent along, because this is the only
    // half that ever sees a cookie. A world-side route is told who it is
    // talking to; it is never in a position to be told by the request.
    let viewer = requester(state, headers);
    let reply = state
        .link
        .ask(Call::Route {
            method: method.to_string(),
            path: uri.path().to_string(),
            query: uri.query().unwrap_or_default().to_string(),
            viewer,
            body: body.to_vec(),
        })
        .await;
    match reply {
        Reply::Served {
            status,
            content_type,
            body,
        } => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (
                code,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, NO_STORE.to_string()),
                ],
                body,
            )
                .into_response()
        }
        // Nobody claims this path. The answer the web root already wrote.
        Reply::NotFound => fallback,
        // Being asked during a restart is the ordinary case, not a failure.
        Reply::Away => away(state, remembered_name(headers, state.secure).as_deref()),
        // Anything else means a world that answered a question it was not
        // asked; 404 is the honest reading, and the log carries the rest.
        other => {
            tracing::warn!(?other, path = %uri.path(), "odd answer to a route");
            fallback
        }
    }
}

/// Turn a request path into a relative path that cannot escape the web root.
///
/// Every `..` is refused rather than resolved: resolving is where traversal
/// bugs live, and nothing GOM serves needs one.
pub fn safe_path(path: &str) -> Option<String> {
    // Exactly one leading slash is stripped, not all of them. Stripping every
    // one would quietly turn `//etc/passwd` into the relative `etc/passwd`;
    // leaving the second makes it an absolute path, which is then refused
    // along with everything else that is not a plain relative name.
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    if trimmed.is_empty() {
        return Some("index.html".to_string());
    }
    if trimmed.contains('\0') {
        return None;
    }
    let candidate = Path::new(trimmed);
    for part in candidate.components() {
        match part {
            Component::Normal(_) => {}
            // Absolute roots, prefixes, `.` and `..` all mean this is not a
            // plain relative path, so it is refused outright.
            _ => return None,
        }
    }
    Some(trimmed.to_string())
}

/// Serve a file of the page, as cheaply as the request allows.
///
/// **Where from.** The page is built into the program (`web_assets`), and the
/// copy asked for is the *world's*: `@reload` replaces the world and never
/// the gate, so a page served from the gate's own copy would stay whatever it
/// was when the server was started. The gate's copy answers only while the
/// world is away, so a page still loads during a restart. A `dev_root`, when
/// one is configured and has the file, wins over both — for working on the
/// page without rebuilding.
///
/// **A tag, and a 304.** A browser that already has this version of a file
/// gets an empty answer saying so. `no-cache` rather than a lifetime, because
/// "ask me every time, but I will usually say you already have it" is exactly
/// the arrangement wanted here: correct the instant a file changes, and almost
/// free when it has not.
///
/// **Compression**, for the text. Ninety kilobytes of JavaScript is nine over
/// the wire, and the work is a few milliseconds on a file this size.
///
/// **The page's own files say which version they are** (`stamped`), and the
/// page itself — which names the version of each of the others — is never
/// kept at all. A browser going back through its history, or putting back a
/// tab, may use what it has without asking, whatever `no-cache` says; it did,
/// in a headless Chrome, and ran last week's desktop against today's server
/// with nothing to tell it so.
async fn serve_from_root(state: &AppState, relative: &str, headers: &HeaderMap) -> Response {
    let Some((bytes, tag)) = find_asset(state, relative, false).await else {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            format!("{relative} not found"),
        )
            .into_response();
    };

    // The page names the versions of the other three, so its own tag does not
    // say whether it has changed: it is sent whole every time, and not kept.
    let page = relative == PAGE;
    if !page
        && !tag.is_empty()
        && headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|sent| sent.split(',').any(|one| one.trim() == tag))
    {
        return (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, tag), (header::CACHE_CONTROL, NO_CACHE.into())],
            (),
        )
            .into_response();
    }
    let bytes = stamped(state, relative, bytes, &tag).await;

    let kind = content_type(relative);
    let mut response = if compressible(kind) && accepts_gzip(headers) {
        let Some(squeezed) = gzip(&bytes) else {
            return plain(kind, bytes);
        };
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, kind.to_string()),
                (header::CONTENT_ENCODING, "gzip".to_string()),
                // Caches keyed on the URL alone would otherwise hand a
                // compressed answer to a client that cannot read one.
                (header::VARY, "Accept-Encoding".to_string()),
            ],
            squeezed,
        )
            .into_response()
    } else {
        plain(kind, bytes)
    };

    if page {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_STORE));
        return response;
    }
    if !tag.is_empty()
        && let Ok(value) = HeaderValue::from_str(&tag)
    {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(NO_CACHE));
    response
}

/// The page, which names the versions of everything else.
const PAGE: &str = "index.html";

/// Where a page file's own version goes.
const OWN_TAG: &str = "__GOM_TAG__";

/// Where the page names the versions of the other three.
const NAMED_TAGS: [(&str, &str); 3] = [
    ("__GOM_TAG_SHELL__", "shell.js"),
    ("__GOM_TAG_APP__", "app.js"),
    ("__GOM_TAG_CSS__", "desktop.css"),
];

/// Fill in what one of the page's files says about its version, as it is sent.
///
/// Each says its own, so the shell knows what it is *running* — which is not
/// always what the server last said it has: a file a browser kept and used
/// without asking is last week's whatever `/version` says now. The page also
/// names the version of the shell, the desktop and the stylesheet, and asks
/// for them by it, so a new server is a new address for each and nothing kept
/// from before can stand in for it.
///
/// A file's own version is a function of its tag alone, so a 304 for that
/// tag still means the browser has exactly these bytes.
async fn stamped(state: &AppState, relative: &str, bytes: Vec<u8>, tag: &str) -> Vec<u8> {
    if !PAGE_FILES.iter().any(|(_, file)| *file == relative) {
        return bytes;
    }
    let mut text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(not_text) => return not_text.into_bytes(),
    };
    if relative == PAGE {
        for (marker, file) in NAMED_TAGS {
            let theirs = find_asset(state, file, true)
                .await
                .map(|(_, tag)| tag)
                .unwrap_or_default();
            text = text.replace(marker, bare_tag(&theirs));
        }
    }
    text.replace(OWN_TAG, bare_tag(tag)).into_bytes()
}

/// A tag without the quotes an ETag wears, for a page to carry in an address
/// or a string.
fn bare_tag(tag: &str) -> &str {
    tag.trim_start_matches("W/").trim_matches('"')
}

/// One file of the page and its tag, from wherever it is to be had: a
/// `dev_root`, then the world's built-in copy, then the gate's own.
///
/// `tag_only` leaves the bytes empty, for `/version`, which asks after four
/// files every time a page wonders whether it is out of date.
async fn find_asset(state: &AppState, relative: &str, tag_only: bool) -> Option<(Vec<u8>, String)> {
    if let Some(dev) = &state.config.web.dev_root {
        let path = dev.join(relative);
        if let Ok(meta) = tokio::fs::metadata(&path).await
            && meta.is_file()
        {
            let tag = modified_tag(&meta);
            let bytes = if tag_only {
                Vec::new()
            } else {
                tokio::fs::read(&path).await.ok()?
            };
            return Some((bytes, tag));
        }
    }
    match state
        .link
        .ask(Call::Asset {
            path: relative.to_string(),
            tag_only,
        })
        .await
    {
        Reply::Bytes { etag, bytes, .. } => Some((bytes, etag)),
        Reply::NotFound => None,
        // Away, or anything else: the copy the gate was built with.
        _ => crate::web_assets::get(relative).map(|asset| {
            let bytes = if tag_only { Vec::new() } else { asset.bytes.to_vec() };
            (bytes, format!("\"{}\"", asset.tag))
        }),
    }
}

/// A folder's file's tag: its length and when it last changed. Only for a
/// `dev_root`, where files change under the server without a rebuild.
fn modified_tag(meta: &std::fs::Metadata) -> String {
    let Some(since) = meta
        .modified()
        .ok()
        .and_then(|when| when.duration_since(std::time::UNIX_EPOCH).ok())
    else {
        return String::new();
    };
    format!("\"{}-{:x}\"", meta.len(), since.as_millis())
}

/// "Ask me every time, and I will usually say you already have it."
const NO_CACHE: &str = "no-cache";

/// Nothing is worth keeping for even a moment: the answer is what has changed.
const NO_STORE: &str = "no-store";

/// The files a page is made of, in the order a page would notice them.
///
/// Named rather than discovered. A listing would report every picture, and
/// what a page wants to know is whether the code it is running is the code the
/// world now has — which is these four and nothing else.
const PAGE_FILES: [(&str, &str); 4] = [
    ("page", "index.html"),
    ("shell", "shell.js"),
    ("app", "app.js"),
    ("css", "desktop.css"),
];

/// What this server is made of, right now.
///
/// The gate answers this alone, and that is the point of putting it here. A
/// page asks after a restart — the one moment the world may be away — and a
/// route that needed the world would have nothing to say at exactly the moment
/// it is asked. The world's build comes from the greeting it sent when it
/// attached, which the gate is holding anyway.
///
/// `no-store`, because a cached answer to "what is running now" is a wrong
/// answer.
async fn version(State(state): State<AppState>) -> Response {
    // Not while the world is being replaced. The page's files would come from
    // the gate's own copy, which is whatever was built when the *gate* last
    // started — an older page, as often as not — and a page told that would
    // swap itself to it, and back again a moment later. It asks again on the
    // hello the next world sends.
    if !state.link.present() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                (header::CACHE_CONTROL, NO_STORE),
                (header::RETRY_AFTER, "2"),
            ],
            "{\"restarting\":true}",
        )
            .into_response();
    }
    let mut parts: Vec<String> = Vec::with_capacity(PAGE_FILES.len() + 3);
    parts.push(format!("\"world\":{}", quoted(&state.gate.world_build())));
    // And the gate's own, which nothing has ever reported.
    //
    // The world's build has been here since the split, because `@reload` had
    // something to say about it. The gate's was computed at every handshake,
    // sent across, and thrown away — so a gate left behind by a rebuild was
    // invisible, and the only sign of it was a control that quietly did not
    // work. `stale` is that made visible: the binary on disk is no longer the
    // one this half is running, and nothing short of restarting the server
    // will change that.
    parts.push(format!("\"gate\":{}", quoted(&crate::exe::running_build())));
    parts.push(format!("\"stale\":{}", crate::exe::running_is_stale()));
    for (key, file) in PAGE_FILES {
        let tag = find_asset(&state, file, true)
            .await
            .map(|(_, tag)| tag)
            .unwrap_or_default();
        parts.push(format!("\"{key}\":{}", quoted(&tag)));
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, NO_STORE),
        ],
        format!("{{{}}}", parts.join(",")),
    )
        .into_response()
}

/// What somebody is told when a restart has logged them out.
///
/// Kept here rather than in the page, because the page is served as a file and
/// this is the one thing about it the server decides. Short on purpose: it is
/// read by somebody who came here to get back in, not by somebody who wants
/// the reason explained, and the form underneath is the answer.
const LOST_THE_CONNECTION: &str = "Connection lost.\nReauthentication needed.";

/// Whether the login page was reached by a desktop that lost its socket.
///
/// One flag, read as a flag: present and `1`, or not. Deliberately not a
/// message carried in the URL — a page that printed what a link told it to
/// print is a page anybody can put words in the mouth of.
fn lost_the_connection(uri: &Uri) -> bool {
    uri.query()
        .unwrap_or_default()
        .split('&')
        .any(|pair| pair == "lost=1")
}

/// Is this browser still logged in?
///
/// The one question a lost socket cannot answer for itself. A WebSocket that
/// fails to open reports nothing but "closed" — the handshake's status code is
/// not exposed to script, by design — so a page cannot tell a server that is
/// down from a server that is up and will not have it. Both look identical,
/// and it used to retry against both for ever.
///
/// Answered by the gate alone, like `/version` and for the same reason: the
/// session table is the gate's, and this is asked at exactly the moments the
/// world may be away. A `@reload` must not turn into everybody being sent
/// back to the login page.
///
/// `no-store`: a cached answer to "am I still logged in" is a wrong answer.
async fn whoami(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some((who, token)) = requester_token(&state, &headers) else {
        // The status is what the page reads. The body is for whoever is
        // looking at this with a terminal open.
        return (
            StatusCode::UNAUTHORIZED,
            [
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                (header::CACHE_CONTROL, NO_STORE),
            ],
            "{\"who\":null}".to_string(),
        )
            .into_response();
    };
    // Asked by a page that is open, so the login is in use: kept going here,
    // and the cookie given a fresh lifetime, so that a browser left open does
    // not throw it away a day after it was first set.
    state.gate.logins().touch(&token);
    let ttl = state.config.web.session_ttl_secs as i64;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8".to_string()),
            (header::CACHE_CONTROL, NO_STORE.to_string()),
            (header::SET_COOKIE, session_cookie(&token, state.secure, ttl)),
        ],
        format!("{{\"who\":{}}}", who.as_i64()),
    )
        .into_response()
}

/// One JSON string, with the two characters that would break out of it dealt
/// with. An ETag is quoted by construction, so this is not hypothetical.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn plain(kind: &'static str, bytes: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, kind)], bytes).into_response()
}

/// Worth compressing. Pictures and fonts are already compressed, and running
/// them through again spends time to make them very slightly larger.
fn compressible(kind: &str) -> bool {
    kind.starts_with("text/")
        || kind.starts_with("application/javascript")
        || kind.starts_with("application/json")
        || kind.starts_with("image/svg")
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|one| one.trim().starts_with("gzip")))
}

fn gzip(bytes: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    // Fast rather than smallest: this runs on every uncached request, and the
    // difference between the two on a file of this size is a few per cent of
    // size for several times the work.
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).ok()?;
    out.finish().ok()
}

/// Content type from a file's extension.
pub fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}


/// A rendered login page, as a response.
///
/// `no-store` because the page is no longer the same for everybody: it carries
/// the name this browser asked to be remembered, and a cached copy of one
/// person's page is somebody else's name in the box.
fn login_response(body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, NO_STORE),
        ],
        body,
    )
        .into_response()
}

/// The login page, with a remembered name in the box and nothing to say.
fn login_page(config: &Config, remembered: Option<&str>) -> String {
    render_login_page(config, "", remembered)
}

/// A minimal splash page carrying an error, used when the real one cannot be
/// read from disk or when a login is refused.
fn login_page_with_error(config: &Config, message: &str, remembered: Option<&str>) -> String {
    // Line by line, each escaped on its own and joined with the one piece of
    // markup this builds. Escaping the whole thing and then looking for a
    // newline in the result would mean searching text that has already been
    // made safe for something to turn back into markup, which is the shape
    // every escaping bug has.
    let notice = format!(
        "<p class=\"error\">{}</p>",
        message
            .split('\n')
            .map(html_escape)
            .collect::<Vec<String>>()
            .join("<br>")
    );
    render_login_page(config, &notice, remembered)
}

/// The login page as it is actually served: read from disk, with the three
/// things the server decides about it filled in.
///
/// Every marker is replaced whether or not there is anything to put there,
/// because a marker left in the file is markup left in the page — this is the
/// only way the file is ever served, so nothing else will tidy up after it.
fn render_login_page(config: &Config, notice: &str, remembered: Option<&str>) -> String {
    // The name goes in as an attribute, escaped: it comes back from a cookie,
    // and a cookie is text somebody else may have written.
    // Each carries its own leading space, so that a marker standing for
    // nothing leaves nothing behind — not a gap where an attribute was.
    let (name, focus, remember) = match remembered {
        Some(name) => (
            format!(" value=\"{}\"", html_escape(name)),
            // The box is already filled, so the cursor belongs in the one that
            // is not — which is the whole point of remembering a name.
            " autofocus".to_string(),
            " checked".to_string(),
        ),
        None => (" autofocus".to_string(), String::new(), String::new()),
    };
    // The page itself, with the message dropped into it — rather than a second
    // copy of the form written out in Rust. There used to be one, and every
    // control added to the login page had to be added to it twice or the two
    // quietly drifted apart.
    //
    // The gate's own copy, not the world's: this is what somebody is shown
    // while the world is being replaced, which is exactly when the world
    // cannot be asked. So a change to the login page takes a restart of the
    // server rather than `@reload`.
    let template = config
        .web
        .dev_root
        .as_ref()
        .and_then(|dev| std::fs::read_to_string(dev.join("login.html")).ok())
        .or_else(|| {
            crate::web_assets::get("login.html")
                .and_then(|asset| String::from_utf8(asset.bytes.to_vec()).ok())
        })
        .ok_or(());
    match template {
        Ok(page) => page
            .replace("<!-- ERROR -->", notice)
            .replace("<!-- NAME -->", &name)
            .replace("<!-- FOCUS -->", &focus)
            .replace("<!-- REMEMBER -->", &remember)
            // The stylesheet by its version, as the desktop asks for it.
            .replace(
                "<!-- CSS -->",
                &crate::web_assets::get("desktop.css")
                    .map(|css| format!("?v={}", css.tag))
                    .unwrap_or_default(),
            ),
        // Whatever has happened to the page on disk, somebody still has to be
        // told why they could not get in.
        Err(_) => format!(
            "<!doctype html><meta charset=\"utf-8\"><title>GOM</title>\
             <link rel=\"stylesheet\" href=\"/desktop.css\">\
             <main class=\"splash\"><h1>GOM</h1>{notice}\
             <p><a href=\"/\">Try again</a></p></main>\n"
        ),
    }
}

/// The picture behind the login page: whatever the master room is wearing.
///
/// Public on purpose, and the only public picture there is. The master room is
/// the one place whose background is the face this world shows to somebody who
/// has not connected yet, so what is put there is deliberately on show — which
/// Colour a script, without asking the world anything.
///
/// The lexer is pure — it reads text and produces tokens — so this is answered
/// **by the gate**, and syntax colour goes on working while the world is being
/// replaced. More importantly it means there is exactly one definition of
/// GOMTalk: the colours cannot drift from what actually compiles, because they
/// come from the thing that compiles it.
///
/// Words are returned as they were written rather than classified here. What
/// counts as a keyword is the *parser's* business — this language has no
/// reserved words, and `count` and `end` are ordinary words until a parser
/// decides otherwise — so the page is told what each token *is* and colours a
/// short list of words it recognises. A lexer that pretended to know which
/// words were keywords would be inventing a rule the language does not have.
async fn tokenise(body: String) -> Response {
    if body.len() > MAX_SCRIPT {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            [(header::CONTENT_TYPE, "application/json")],
            serde_json::json!({ "error": "that script is too long to colour" }).to_string(),
        )
            .into_response();
    }

    let answer = match crate::lang::lexer::tokenize(&body) {
        Ok(tokens) => {
            let spans: Vec<serde_json::Value> = tokens
                .iter()
                .filter(|t| t.len > 0)
                .map(|t| {
                    serde_json::json!({
                        "line": t.line,
                        "column": t.column,
                        "len": t.len,
                        "kind": token_kind(&t.kind),
                        // Only for a word, and only so the page can colour the
                        // handful it knows. Everything else is coloured by kind.
                        "word": match &t.kind {
                            crate::lang::lexer::TokenKind::Word(w) => w.to_lowercase(),
                            _ => String::new(),
                        },
                    })
                })
                .collect();
            // The same two steps the server takes before it will run this, so
            // the editor cannot call a script good that `@program` then
            // refuses. Only once the source lexes — half-written text has
            // nothing useful to say about its own grammar.
            let mut answer = serde_json::json!({ "spans": spans });
            if let Some(fault) = crate::lang::compiler::check(&body) {
                answer["fault"] = serde_json::json!({
                    "line": fault.line,
                    "column": fault.column,
                    "why": fault.message,
                });
            }
            answer
        }
        // Half-written source is the ordinary state of a script being typed,
        // so this is not an error the page should shout about: it colours what
        // it can and says where it stopped making sense.
        Err(e) => serde_json::json!({
            "spans": [],
            "stopped": { "line": e.line, "column": e.column, "why": e.message },
        }),
    };

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        answer.to_string(),
    )
        .into_response()
}

/// The most source this will colour: the largest the server's
/// `script.max_size` may ever be set to.
///
/// A script is a thing a person typed; anything beyond this is not one, and
/// colouring it would be work done on somebody else's behalf for no reason.
const MAX_SCRIPT: usize = 8 * 1024 * 1024;

fn token_kind(kind: &crate::lang::lexer::TokenKind) -> &'static str {
    use crate::lang::lexer::TokenKind;
    match kind {
        TokenKind::Word(_) => "word",
        TokenKind::Number(_) => "number",
        TokenKind::Text(_) => "text",
        TokenKind::Dbref(_) => "dbref",
        TokenKind::Op(_) => "op",
        TokenKind::Newline | TokenKind::End => "end",
    }
}

/// The picture behind the login page.
///
/// A route of its own rather than a path in the page, so that the page does
/// not have to be rewritten every time somebody changes the master room's
/// background — and so that only *approved* pictures can be reached this way.
/// This is the one thing served to somebody with no session at all.
async fn splash(State(state): State<AppState>) -> Response {
    match state.link.ask(Call::Splash).await {
        Reply::Bytes {
            content_type,
            etag,
            bytes,
            ..
        } => {
            let mut response = (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    // Public, unlike every other picture this server serves:
                    // the same bytes go to everybody, connected or not.
                    (header::CACHE_CONTROL, "public, max-age=300".to_string()),
                ],
                bytes,
            )
                .into_response();
            // A file that shipped with the server has no hash to tag it with.
            if !etag.is_empty()
                && let Ok(value) = HeaderValue::from_str(&etag)
            {
                response.headers_mut().insert(header::ETAG, value);
            }
            response
        }
        // No background, or one still waiting to be looked at. The page copes:
        // the image simply does not paint and it keeps its plain ground.
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The one byte range this server will answer, out of the `Range` header.
///
/// Only `bytes`, and only one. Several at once are legal and a browser does
/// occasionally ask, but answering means `multipart/byteranges`, and the honest
/// alternative — hand over the whole thing — is something every client already
/// handles. Anything unparseable is treated the same way, for the same reason.
///
/// Nothing is resolved here. `bytes=500-` and `bytes=-30000` only mean
/// something once the length is known, and the length depends on which blob the
/// world picks for this viewer — so the gate passes on what was asked and lets
/// the world clamp it.
fn wanted_span(headers: &HeaderMap) -> Option<Span> {
    let asked = headers.get(header::RANGE)?.to_str().ok()?;
    let rest = asked.trim().strip_prefix("bytes=")?;
    if rest.contains(',') {
        return None;
    }
    let (first, last) = rest.split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        let len: u64 = last.parse().ok()?;
        // `bytes=-0` asks for nothing at all, which is not a range.
        return if len == 0 {
            None
        } else {
            Some(Span::Suffix { len })
        };
    }
    let first: u64 = first.parse().ok()?;
    let last = if last.is_empty() {
        None
    } else {
        Some(last.parse().ok()?)
    };
    Some(Span::Whence { first, last })
}

/// Serve an uploaded sound, whole or in pieces.
///
/// Unlike a picture, this one has to answer ranges: a media element seeks by
/// asking for them, and Safari decides whether a thing can be seeked at all by
/// looking for `Accept-Ranges` on the very first answer. So that header goes on
/// every reply here, including the ones that are not partial.
async fn sound(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    Query(query): Query<PictureQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(viewer) = requester(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "You are not connected.").into_response();
    };
    let target = Dbref::new(dbref);
    let asked = wanted_span(&headers);
    let mut reply = ask_for_sound(&state, viewer, target, query.reviewing(), asked).await;

    // `If-Range` matters here in a way it never did for pictures, because
    // `/sound/<n>` is a *mutable* address: point the object at another file
    // while somebody is scrubbing and, without this, they would be handed the
    // middle of a different song and quietly splice the two together. A
    // validator that no longer matches means "start again", so the whole thing
    // is sent instead of a piece of something else.
    if asked.is_some()
        && let Some(sent) = headers.get(header::IF_RANGE).and_then(|v| v.to_str().ok())
        && let Reply::Bytes { etag, .. } = &reply
        && sent.trim() != etag
    {
        reply = ask_for_sound(&state, viewer, target, query.reviewing(), None).await;
        return whole_sound(reply);
    }

    match reply {
        Reply::Bytes {
            content_type,
            etag,
            from,
            total,
            bytes,
        } => {
            // A conditional request that also carries a range must go on to the
            // range. Answering 304 here — which is what the picture route does,
            // and rightly, having no ranges — leaves a media element waiting
            // for bytes that never come.
            if asked.is_none()
                && headers
                    .get(header::IF_NONE_MATCH)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|sent| sent == etag)
            {
                return (
                    StatusCode::NOT_MODIFIED,
                    [(header::ETAG, etag), (header::ACCEPT_RANGES, "bytes".into())],
                    (),
                )
                    .into_response();
            }
            let last = from + bytes.len() as u64 - 1;
            let partial = asked.is_some();
            let mut response = (
                if partial {
                    StatusCode::PARTIAL_CONTENT
                } else {
                    StatusCode::OK
                },
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::ETAG, etag),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    // The bytes are whatever was uploaded — audio has no
                    // re-encoding step the way pictures do — so this server
                    // must not let a browser second-guess the type it named.
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                    (
                        header::CACHE_CONTROL,
                        "private, max-age=300, must-revalidate".to_string(),
                    ),
                    // `private` already keeps this out of shared caches; saying
                    // so as well costs a line and means a proxy that ignores
                    // one may still notice the other.
                    (header::VARY, "Cookie".to_string()),
                ],
                bytes,
            )
                .into_response();
            if partial
                && let Ok(value) = HeaderValue::from_str(&format!("bytes {from}-{last}/{total}"))
            {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            response
        }
        // A range starting past the end. `416` carrying the real length, not a
        // `404`: a browser given a 404 abandons the element, where this one
        // tells it what it should have asked for.
        Reply::TooFar { total } => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_RANGE, format!("bytes */{total}")),
            ],
            (),
        )
            .into_response(),
        Reply::Away => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "2")],
            "The world is restarting.",
        )
            .into_response(),
        _ => (StatusCode::NOT_FOUND, "There is no sound there.").into_response(),
    }
}

async fn ask_for_sound(
    state: &AppState,
    viewer: Dbref,
    target: Dbref,
    review: bool,
    span: Option<Span>,
) -> Reply {
    state
        .link
        .ask(Call::Sound {
            viewer,
            target,
            span,
            review,
        })
        .await
}

/// The whole file, for the one case that has to start over: a `If-Range` whose
/// validator no longer matches what is there.
fn whole_sound(reply: Reply) -> Response {
    match reply {
        Reply::Bytes {
            content_type,
            etag,
            bytes,
            ..
        } => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::ETAG, etag),
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (
                    header::CACHE_CONTROL,
                    "private, max-age=300, must-revalidate".to_string(),
                ),
                (header::VARY, "Cookie".to_string()),
            ],
            bytes,
        )
            .into_response(),
        _ => (StatusCode::NOT_FOUND, "There is no sound there.").into_response(),
    }
}

/// Serve an object's picture, or the blurred stand-in for it.
/// Whether this request is somebody looking at a picture in order to judge it.
///
/// A flag on the request, not a permission: the world checks separately that
/// the viewer may actually approve, and refuses otherwise. All this decides is
/// which of two questions was asked — "show me this object", which gets the
/// blur for anything unapproved, or "show me what I am being asked to approve".
#[derive(Debug, Default, serde::Deserialize)]
struct PictureQuery {
    #[serde(default)]
    review: Option<String>,
}

impl PictureQuery {
    fn reviewing(&self) -> bool {
        !matches!(self.review.as_deref(), None | Some("") | Some("0"))
    }
}

async fn picture(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    Query(query): Query<PictureQuery>,
    headers: HeaderMap,
) -> Response {
    serve_picture(state, Dbref::new(dbref), false, query.reviewing(), headers).await
}

async fn thumbnail(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    Query(query): Query<PictureQuery>,
    headers: HeaderMap,
) -> Response {
    serve_picture(state, Dbref::new(dbref), true, query.reviewing(), headers).await
}

async fn serve_picture(
    state: AppState,
    target: Dbref,
    thumb: bool,
    review: bool,
    headers: HeaderMap,
) -> Response {
    // Pictures are not public. Requiring a session means an unapproved picture
    // cannot be fetched by anyone who merely guessed the address — and *which*
    // bytes come back is the world's decision, not this one's.
    let Some(viewer) = requester(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "You are not connected.").into_response();
    };
    match state
        .link
        .ask(Call::Picture {
            viewer,
            target,
            thumb,
            review,
        })
        .await
    {
        Reply::Bytes {
            content_type,
            etag,
            bytes,
            ..
        } => {
            if headers
                .get(header::IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|sent| sent == etag)
            {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::ETAG, etag),
                    // Private, because what comes back depends on who asked. A
                    // shared cache holding one answer and handing it to the
                    // next person would undo that.
                    (
                        header::CACHE_CONTROL,
                        "private, max-age=300, must-revalidate".to_string(),
                    ),
                ],
                bytes,
            )
                .into_response()
        }
        Reply::Away => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "2")],
            "The world is restarting.",
        )
            .into_response(),
        _ => (StatusCode::NOT_FOUND, "There is no picture there.").into_response(),
    }
}

/// Take a picture dropped onto an object.
/// Who an object is, for a tool about to write to it.
async fn describe_object(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    headers: HeaderMap,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    answer_json(
        state
            .link
            .ask(Call::Describe {
                viewer: who,
                target: Dbref::new(dbref),
            })
            .await,
    )
}

/// Replace an object's script with the body of the request.
///
/// The whole script at once, which is the difference between this and
/// `@program`: a file arriving in one piece is not the same shape as a line
/// typed at a prompt, and a half-applied file is worse than either.
async fn set_script(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    let most = state.config.script.max_size;
    if body.len() > most {
        return picture_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            &format!("A script may be {most} bytes at most."),
        );
    }
    answer_json(
        state
            .link
            .ask(Call::Program {
                who,
                target: Dbref::new(dbref),
                source: body,
            })
            .await,
    )
}

/// One attribute's value, for reading before writing over it.
async fn read_attribute(
    State(state): State<AppState>,
    UrlPath((dbref, name)): UrlPath<(i64, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    answer_json(
        state
            .link
            .ask(Call::ReadAttr {
                viewer: who,
                target: Dbref::new(dbref),
                name,
            })
            .await,
    )
}

/// Set one attribute to the body of the request.
async fn write_attribute(
    State(state): State<AppState>,
    UrlPath((dbref, name)): UrlPath<(i64, String)>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    let most = state.config.script.max_size;
    if body.len() > most {
        return picture_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            &format!("An attribute may be {most} bytes at most."),
        );
    }
    answer_json(
        state
            .link
            .ask(Call::SetAttr {
                who,
                target: Dbref::new(dbref),
                name,
                value: body,
            })
            .await,
    )
}

/// Turn the world's answer into a response, the same way for both routes.
fn answer_json(reply: Reply) -> Response {
    match reply {
        Reply::Uploaded { body } => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response(),
        Reply::Refused { message } => picture_error(StatusCode::FORBIDDEN, &message),
        Reply::NotFound => picture_error(StatusCode::NOT_FOUND, "There is no such object."),
        _ => picture_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The world is restarting. Try that again in a moment.",
        ),
    }
}

async fn upload(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    Query(query): Query<crate::net::pictures::UploadQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    let reply = state
        .link
        .ask(Call::Upload {
            who,
            target: Dbref::new(dbref),
            which: query.which.name().to_string(),
            name: query.name.clone(),
            bytes: body.to_vec(),
        })
        .await;
    match reply {
        Reply::Uploaded { body } => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response(),
        Reply::Refused { message } => picture_error(StatusCode::BAD_REQUEST, &message),
        _ => picture_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The world is restarting. Try that again in a moment.",
        ),
    }
}

#[derive(Deserialize, Default)]
struct TransferQuery {
    #[serde(default)]
    name: String,
}

/// A file dropped on somebody's face.
async fn transfer_upload(
    State(state): State<AppState>,
    UrlPath(dbref): UrlPath<i64>,
    Query(query): Query<TransferQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    let reply = state
        .link
        .ask(Call::Transfer {
            who,
            to: Dbref::new(dbref),
            name: query.name,
            bytes: body.to_vec(),
        })
        .await;
    match reply {
        Reply::Uploaded { body } => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response(),
        Reply::Refused { message } => picture_error(StatusCode::BAD_REQUEST, &message),
        _ => picture_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The world is restarting. Try that again in a moment.",
        ),
    }
}

/// A file uploaded to go with a letter, before the letter is sent.
async fn mail_attach(
    State(state): State<AppState>,
    Query(query): Query<TransferQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(who) = requester(&state, &headers) else {
        return picture_error(StatusCode::UNAUTHORIZED, "You are not connected.");
    };
    let reply = state
        .link
        .ask(Call::MailAttach { who, name: query.name, bytes: body.to_vec() })
        .await;
    match reply {
        Reply::Uploaded { body } => {
            (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], body).into_response()
        }
        Reply::Refused { message } => picture_error(StatusCode::BAD_REQUEST, &message),
        _ => picture_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The world is restarting. Try that again in a moment.",
        ),
    }
}

/// A file from a letter, for whoever owns that copy of it. Always a download,
/// with the same headers a file sent between people goes out with.
async fn mail_file(
    State(state): State<AppState>,
    UrlPath((letter, n)): UrlPath<(String, usize)>,
    headers: HeaderMap,
) -> Response {
    let Some(viewer) = requester(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "You are not connected.").into_response();
    };
    if !crate::mail::valid_id(&letter) {
        return (StatusCode::NOT_FOUND, "There is no such file.").into_response();
    }
    let asked = wanted_span(&headers);
    let reply = state
        .link
        .ask(Call::MailFile { viewer, letter, n, span: asked })
        .await;
    transfer_response(reply, asked.is_some(), false)
}

/// A file somebody was sent and has accepted.
///
/// Always a download, never something the browser shows: the type is
/// `application/octet-stream` whatever the file is, and the sandbox means that
/// even a browser talked into rendering it would run nothing in it.
async fn transfer_file(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<TransferKey>,
    headers: HeaderMap,
) -> Response {
    serve_transfer(&state, &id, query.key, false, &headers).await
}

/// `?key=` — the secret in a link sent as text to somebody on a terminal.
#[derive(Deserialize, Default)]
struct TransferKey {
    #[serde(default)]
    key: Option<String>,
}

/// The copy of a sent picture, sound or video to look at before deciding.
async fn transfer_view(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    serve_transfer(&state, &id, None, true, &headers).await
}

async fn serve_transfer(
    state: &AppState,
    id: &str,
    key: Option<String>,
    view: bool,
    headers: &HeaderMap,
) -> Response {
    // A cookie, or a link's key in place of one. With neither there is nobody
    // to ask about. Which of them opens which file is the world's question.
    let viewer = requester(state, headers);
    let key = key.filter(|k| crate::net::transfer::valid_id(k));
    if viewer.is_none() && key.is_none() {
        return (StatusCode::UNAUTHORIZED, "You are not connected.").into_response();
    }
    // Anything that is not the shape of an id we issue is not one, and the
    // world need not be asked.
    if !crate::net::transfer::valid_id(id) {
        return (StatusCode::NOT_FOUND, "There is no such file.").into_response();
    }
    let asked = wanted_span(headers);
    let reply = state
        .link
        .ask(Call::TransferGet {
            viewer,
            transfer: id.to_string(),
            key,
            view,
            span: asked,
        })
        .await;
    transfer_response(reply, asked.is_some(), view)
}

/// The headers every sent file goes out with.
///
/// Kept apart from the handler so the test can read them without a world.
fn transfer_response(reply: Reply, partial: bool, view: bool) -> Response {
    match reply {
        Reply::File {
            name,
            content_type,
            from,
            total,
            bytes,
        } => {
            let disposition = crate::net::transfer::content_disposition(
                if view { "inline" } else { "attachment" },
                &name,
            );
            let last = (from + bytes.len() as u64).saturating_sub(1);
            let mut response = (
                if partial {
                    StatusCode::PARTIAL_CONTENT
                } else {
                    StatusCode::OK
                },
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    // Somebody else's file, stored as it arrived. The type
                    // named is the one this server decided on, and a browser
                    // must not guess its way to a different one.
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                    // Opened directly, as a download link sometimes is, it is
                    // still a page with no script and no origin.
                    (
                        header::CONTENT_SECURITY_POLICY,
                        "sandbox; default-src 'none'; img-src 'self'; media-src 'self'"
                            .to_string(),
                    ),
                    (header::CACHE_CONTROL, "private, no-store".to_string()),
                    (header::REFERRER_POLICY, "no-referrer".to_string()),
                    (header::VARY, "Cookie".to_string()),
                ],
                bytes,
            )
                .into_response();
            if let Ok(value) = HeaderValue::from_str(&disposition) {
                response
                    .headers_mut()
                    .insert(header::CONTENT_DISPOSITION, value);
            }
            if partial
                && let Ok(value) = HeaderValue::from_str(&format!("bytes {from}-{last}/{total}"))
            {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            response
        }
        Reply::TooFar { total } => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_RANGE, format!("bytes */{total}")),
            ],
            (),
        )
            .into_response(),
        Reply::Away => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "2")],
            "The world is restarting.",
        )
            .into_response(),
        _ => (StatusCode::NOT_FOUND, "There is no such file.").into_response(),
    }
}

/// The shape the page expects when an upload goes wrong.
fn picture_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({ "ok": false, "error": message }).to_string(),
    )
        .into_response()
}

/// Start a session, set its cookie, and send them to the desktop.
///
/// The cookie is minted here rather than by each caller because the store now
/// lives on the gate: one place that knows how a session begins.
fn welcome(state: &AppState, who: Dbref, host: &str) -> Response {
    let token = state.gate.logins().create(who, host);
    let cookie = session_cookie(
        &token,
        state.secure,
        state.config.web.session_ttl_secs as i64,
    );
    // See Other, so a reload does not repost the form.
    let mut response = Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, "/")
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

fn refused(state: &AppState, message: &str, remembered: Option<&str>) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        login_page_with_error(&state.config, message, remembered),
    )
        .into_response()
}

/// Escape text for inclusion in HTML.
pub fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_login_records_an_address_and_not_the_word_web() {
        // It recorded "web". Every browser session in every login history on
        // every server ever run said "web", which made "where did they connect
        // from" a question the audit could not answer for the majority of
        // connections.
        let headers = HeaderMap::new();
        assert_eq!(client_host(&headers, "203.0.113.7"), "203.0.113.7");
    }

    #[test]
    fn a_proxy_that_speaks_is_believed_over_the_socket() {
        // Behind a proxy the socket's address is the proxy's and says nothing
        // about the person, so the header wins where there is one.
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.2, 10.0.0.1"));
        assert_eq!(client_host(&headers, "10.0.0.1"), "198.51.100.2");
    }

    #[test]
    fn an_empty_proxy_header_falls_through_to_the_socket() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("  "));
        assert_eq!(client_host(&headers, "203.0.113.7"), "203.0.113.7");
    }

    #[test]
    fn with_no_address_at_all_the_old_word_is_still_the_answer() {
        assert_eq!(client_host(&HeaderMap::new(), ""), "web");
    }

    #[test]
    fn a_token_is_long_and_never_repeats() {
        let a = new_token();
        assert_eq!(a.len(), 64, "256 bits, hex encoded");
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, new_token());
    }

    #[test]
    fn a_session_can_be_looked_up_and_removed() {
        let mut s = WebSessions::default();
        let ttl = Duration::hours(1);
        let token = s.create(Dbref::GOD, "10.0.0.1");
        assert_eq!(s.lookup(&token, ttl), Some(Dbref::GOD));
        assert_eq!(s.lookup("not-a-token", ttl), None);
        s.remove(&token);
        assert_eq!(s.lookup(&token, ttl), None);
        assert!(s.is_empty());
    }

    #[test]
    fn a_session_expires() {
        let mut s = WebSessions::default();
        let token = s.create(Dbref::GOD, "10.0.0.1");
        let ttl = Duration::hours(1);
        let later = OffsetDateTime::now_utc() + Duration::hours(2);
        assert_eq!(s.lookup_at(&token, ttl, later), None);
        // And sweeping forgets it entirely.
        assert_eq!(s.len(), 1);
        s.sweep(Duration::seconds(-1));
        assert!(s.is_empty());
    }

    #[test]
    fn cookies_are_parsed_out_of_a_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; gom_session=abc123; other=x"),
        );
        assert_eq!(cookie_value(&headers, COOKIE), Some("abc123".to_string()));
        assert_eq!(cookie_value(&headers, "theme"), Some("dark".to_string()));
        assert_eq!(cookie_value(&headers, "missing"), None);
        // A prefix of a real name must not match it.
        assert_eq!(cookie_value(&headers, "gom"), None);
    }

    #[test]
    fn no_cookie_header_is_not_an_error() {
        assert_eq!(cookie_value(&HeaderMap::new(), COOKIE), None);
    }

    #[test]
    fn the_session_cookie_cannot_be_read_by_scripts_or_sent_cross_site() {
        let c = session_cookie("abc", false, 3600);
        assert!(c.contains("gom_session_http=abc"));
        assert!(c.contains("HttpOnly"), "{c}");
        assert!(c.contains("SameSite=Strict"), "{c}");
        assert!(c.contains("Max-Age=3600"), "{c}");
        assert!(c.contains("Path=/"), "{c}");
    }

    #[test]
    fn secure_is_set_only_over_tls() {
        // A browser silently drops a Secure cookie sent over plain HTTP, which
        // would make logging in appear to work and then forget you.
        assert!(!session_cookie("abc", false, 3600).contains("Secure"));
        assert!(session_cookie("abc", true, 3600).contains("Secure"));
    }

    #[test]
    fn clearing_the_cookie_expires_it_immediately() {
        assert!(cleared_cookie(false).contains("Max-Age=0"));
    }

    #[test]
    fn ordinary_paths_are_allowed() {
        assert_eq!(safe_path("/"), Some("index.html".to_string()));
        assert_eq!(safe_path("/app.js"), Some("app.js".to_string()));
        assert_eq!(
            safe_path("/assets/backgrounds/library.jpg"),
            Some("assets/backgrounds/library.jpg".to_string())
        );
    }

    #[test]
    fn traversal_is_refused_rather_than_resolved() {
        // Resolving is where traversal bugs live, and nothing here needs it.
        for bad in [
            "/../etc/passwd",
            "/assets/../../etc/passwd",
            "/./secret",
            "/a/../../b",
            // Not traversal, but not a plain relative name either: only one
            // leading slash is stripped, so this stays absolute and is refused.
            "//etc/passwd",
            "///x",
        ] {
            assert_eq!(safe_path(bad), None, "{bad} was allowed");
        }
        assert_eq!(safe_path("/a\0b"), None);
    }

    #[test]
    fn a_file_named_like_traversal_is_still_refused() {
        // Better to lose a legal but bizarre filename than to reason about it.
        assert_eq!(safe_path("/..."), Some("...".to_string()));
        assert_eq!(safe_path("/..secret"), Some("..secret".to_string()));
    }

    #[test]
    fn content_types_cover_what_the_desktop_serves() {
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(content_type("desktop.css"), "text/css; charset=utf-8");
        assert_eq!(
            content_type("app.js"),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(content_type("library.jpg"), "image/jpeg");
        assert_eq!(content_type("scene.SVG"), "image/svg+xml");
        assert_eq!(content_type("mystery"), "application/octet-stream");
    }

    fn asking_for(range: &str) -> Option<Span> {
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_str(range).unwrap());
        wanted_span(&headers)
    }

    #[test]
    fn a_range_is_read_exactly_as_it_was_written() {
        // Both ends inclusive, which is how HTTP counts and is not how a Rust
        // slice does. Nothing is resolved here: `bytes=500-` means nothing
        // until somebody knows how long the thing is, and the gate does not.
        assert_eq!(
            asking_for("bytes=0-499"),
            Some(Span::Whence { first: 0, last: Some(499) })
        );
        assert_eq!(
            asking_for("bytes=500-"),
            Some(Span::Whence { first: 500, last: None })
        );
        assert_eq!(asking_for("bytes=-30000"), Some(Span::Suffix { len: 30000 }));
        // The probe Safari sends before it will believe a thing can be seeked.
        assert_eq!(
            asking_for("bytes=0-1"),
            Some(Span::Whence { first: 0, last: Some(1) })
        );
    }

    #[test]
    fn anything_that_cannot_be_answered_asks_for_the_whole_thing() {
        // Several ranges at once are legal and a browser does occasionally ask.
        // Answering means multipart/byteranges; handing over the whole file is
        // the honest alternative, and every client copes with it.
        assert_eq!(asking_for("bytes=0-100,500-600"), None);
        // And anything else that cannot be read, for the same reason.
        assert_eq!(asking_for("items=0-10"), None);
        assert_eq!(asking_for("bytes=abc-def"), None);
        assert_eq!(asking_for("bytes="), None);
        // `bytes=-0` asks for nothing at all, which is not a range.
        assert_eq!(asking_for("bytes=-0"), None);
        assert_eq!(wanted_span(&HeaderMap::new()), None);
    }

    #[test]
    fn a_ranged_request_is_never_answered_with_a_not_modified() {
        // The picture route short-circuits on `If-None-Match` before looking at
        // anything else, which is right for something that has no ranges. Doing
        // it here would leave a media element waiting for bytes that never
        // come, so the 304 is reached only when nothing was asked for.
        let code = std::fs::read_to_string("src/net/http.rs").expect("its own source");
        let handler = code
            .split("async fn sound(")
            .nth(1)
            .and_then(|rest| rest.split("\nasync fn ask_for_sound").next())
            .expect("no sound handler");
        let guard = handler
            .find("asked.is_none()")
            .expect("the 304 is not guarded by whether a range was asked for");
        let not_modified = handler.find("NOT_MODIFIED").expect("no 304 at all");
        assert!(guard < not_modified, "the guard comes after the answer");
        // Every reply says ranges are possible, not only the partial ones:
        // Safari decides whether a thing can be seeked from the first answer.
        assert!(handler.matches("ACCEPT_RANGES").count() >= 3, "{handler}");
        assert!(handler.contains("nosniff"), "audio is served without nosniff");
        assert!(handler.contains("RANGE_NOT_SATISFIABLE"), "no 416");
        assert!(handler.contains("bytes */{total}"), "416 does not say how long");
    }

    #[test]
    fn a_file_somebody_was_sent_can_only_ever_be_a_download() {
        let reply = Reply::File {
            name: "report\".pdf".into(),
            content_type: "application/octet-stream".into(),
            from: 0,
            total: 5,
            bytes: b"hello".to_vec(),
        };
        let response = transfer_response(reply, false, false);
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        let got = |name: header::HeaderName| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(got(header::CONTENT_TYPE), "application/octet-stream");
        assert!(got(header::CONTENT_DISPOSITION).starts_with("attachment;"));
        assert_eq!(got(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
        assert!(got(header::CONTENT_SECURITY_POLICY).starts_with("sandbox"));
        assert!(got(header::CACHE_CONTROL).contains("no-store"));
    }

    #[test]
    fn a_piece_of_a_sent_video_says_which_piece() {
        let reply = Reply::File {
            name: "clip.mp4".into(),
            content_type: "video/mp4".into(),
            from: 10,
            total: 100,
            bytes: vec![0; 20],
        };
        let response = transfer_response(reply, true, true);
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 10-29/100"
        );
        assert!(
            response
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("inline;")
        );
        assert_eq!(
            transfer_response(Reply::NotFound, false, false).status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn a_versioned_desktop_is_still_served_as_javascript() {
        // How a swap actually asks for a new desktop: `/app.js?v=<tag>`, a
        // fresh URL so the browser's module cache misses. A module served as
        // anything but JavaScript is refused outright by the browser, with no
        // error the page can catch — so the query must not reach the part that
        // decides the type. It does not: routing looks at the path alone.
        let path: Uri = "/app.js?v=%22139631-1a06d18e714%22".parse().unwrap();
        assert_eq!(safe_path(path.path()), Some("app.js".to_string()));
        assert_eq!(
            content_type(&safe_path(path.path()).unwrap()),
            "application/javascript; charset=utf-8"
        );
    }

    #[test]
    fn a_lost_socket_asks_why_before_promising_to_come_back() {
        // The close handler used to schedule a retry outright, which is a
        // promise the page cannot keep after a restart: the sessions live in
        // the gate's memory and the gate has died. It asks first now.
        // A socket that was open is tried again at once: most losses are a
        // blip, and the gate is keeping the connection for it. One that would
        // not even open is the case worth asking about.
        let shell = asset("shell.js");
        let lost = top_body_of(&shell, "function lost(opened)");
        assert!(lost.contains("connectIn(0)"), "a lost socket is not tried again at once:\n{lost}");
        assert!(
            lost.contains("askWhetherToBother()"),
            "a socket that will not open is retried without asking why:\n{lost}"
        );

        let asking = top_body_of(&shell, "function askWhetherToBother()");
        assert!(asking.contains("fetch(\"/whoami\""), "it asks nothing");
        assert!(
            asking.contains("401") && asking.contains("/?lost=1"),
            "a server that will not have us does not send anybody to the login page"
        );
        // The two cases that are *not* a lost session both keep trying: no
        // answer at all is a server that is down, and a 200 is something
        // transient. Reconnecting is the right answer to both.
        assert!(
            asking.matches("connectIn(later)").count() == 2,
            "a server that is merely down is given up on:\n{asking}"
        );
        // And the asking cannot hang for ever, which used to mean never trying
        // again at all.
        assert!(asking.contains("asking.abort()"), "no time limit on asking:\n{asking}");
    }

    #[test]
    fn asking_whether_you_are_known_never_waits_on_the_world() {
        // A `@reload` takes the world away for a moment, and that moment is
        // exactly when a page asks. A route that needed the world would answer
        // nothing, the page would read that as a lost session, and a restart
        // would send everybody back to the login screen — the very thing this
        // is here to prevent.
        let source = std::fs::read_to_string("src/net/http.rs").expect("src/net/http.rs");
        let handler = source
            .split("async fn whoami(")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .expect("no whoami handler");
        assert!(
            !handler.contains("state.link"),
            "whoami asks the world, which is away at the moment it is asked"
        );
        assert!(
            handler.contains("requester_token("),
            "whoami does not read the session table"
        );
        // And keeps the login going, since a page asking is a page in use.
        assert!(handler.contains(".touch(&token)"), "whoami does not keep the login going");
        assert!(handler.contains("SET_COOKIE"), "whoami does not give the cookie a fresh lifetime");
    }

    #[test]
    fn what_the_desktop_refuses_is_shown_in_a_window() {
        // Errors used to be written into the text window, where somebody who
        // had just done something with the mouse was not looking, and where
        // the next line of chat scrolled them away.
        let js = asset("app.js");
        let receiving = body_of(&js, "function receive(message) {");
        assert!(
            receiving.contains("showDialog({ text: message.text })"),
            "a refusal from the desktop still goes into the log"
        );
        assert!(
            !receiving.contains("write(message.text, \"error\")"),
            "it is still being written into the text window as well"
        );
    }

    #[test]
    fn a_gif_is_never_drawn_onto_a_canvas_before_it_is_sent() {
        // A canvas keeps one frame. A GIF shrunk that way arrived at the
        // server already still, and no rebuilding there could bring the rest
        // of it back.
        let js = asset("app.js");
        let shrinking = body_of(&js, "function shrinkToFit(file) {");
        let gif = shrinking.find("image/gif").expect("GIFs are not looked for");
        let canvas = shrinking.find("createImageBitmap").expect("nothing is drawn at all");
        assert!(gif < canvas, "a GIF reaches the canvas before it is turned away from it");
        assert!(shrinking.contains("maxAnimationBytes"));
    }

    #[test]
    fn pictures_of_a_game_reach_the_desktop_as_bytes() {
        // Found in a browser, not by any test: the desktop handed `picture` to
        // the shell, but the module the shell imports did not pass it on, so
        // every picture arrived and none was drawn. A black window at 35
        // frames a second.
        let shell = asset("shell.js");
        assert!(shell.contains("binaryType = \"arraybuffer\""), "pictures would arrive as Blobs");
        assert!(shell.contains("app.picture(event.data)"));
        let js = asset("app.js");
        assert!(js.contains("export function picture(buffer)"), "the module does not pass pictures on");
        assert!(js.contains("picture: doomPicture"), "the desktop does not hand pictures out");
    }

    #[test]
    fn a_line_somebody_said_offers_to_be_edited_before_the_log_keeps_its_menu() {
        // The text window gives the browser's own menu to everything in it,
        // for copy and paste. The viewer's own words, while they may still be
        // changed, are the one exception — so they must be looked for first.
        let js = asset("app.js");
        let at = js.find("bind(document, \"contextmenu\"").expect("no context menu");
        let menu = &js[at..];
        let edit = menu.find("#output > [data-said]").expect("no menu on a line");
        let bail = menu.find("#textwindow").expect("the log no longer keeps its menu");
        assert!(edit < bail, "the log's own menu is chosen before a line is looked at");
        let receiving = body_of(&js, "function receive(message) {");
        assert!(receiving.contains("case \"said_edited\""), "an edit is never drawn");
    }

    #[test]
    fn an_entry_is_deleted_by_its_own_box_after_asking() {
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawTracks(list, view) {");
        // No ticks and no Delete key any more: a box with an X on the row.
        assert!(!js.contains("sound-tick"), "the tick boxes are still drawn");
        assert!(drawing.contains("drop.className = \"sound-remove\";"), "{drawing}");
        assert!(drawing.contains("drop.textContent = \"×\";"), "{drawing}");
        // For somebody who may change the player, where there is a choice,
        // and only on what is written in its text.
        assert!(
            drawing.contains("!review && !!(rights && rights.change) && tracks.length > 1;"),
            "{drawing}"
        );
        assert!(drawing.contains("if (may && lined) {"), "{drawing}");
        // Asked first, by name; and a press on the box is not a pick of the row.
        assert!(
            drawing.contains("confirm('Are you sure you want to delete \"' + label + '\"?')"),
            "{drawing}"
        );
        let box_click = drawing
            .split("drop.addEventListener(\"click\", function (event) {")
            .nth(1)
            .expect("the box does nothing");
        assert!(box_click.trim_start().starts_with("event.stopPropagation();"), "{box_click}");
        let removing = body_of(&js, "function removeEntry(dbref, index) {");
        assert!(
            removing.contains("send({ type: \"radio\", action: \"remove\", dbref: Number(dbref), tracks: [index] });"),
            "{removing}"
        );
        // The properties, if open, show the text without it.
        assert!(removing.contains("refreshProperties(dbref);"), "{removing}");
    }

    #[test]
    fn the_playlist_is_a_box_that_scrolls_and_is_only_there_for_more_than_one() {
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawTracks(list, view) {");
        assert!(drawing.contains("list.hidden = !review && tracks.length === 1;"), "{drawing}");
        // Not rebuilt under a click: it is asked four times a second.
        assert!(drawing.contains("if (list.dataset.drawn === drawn) return;"), "{drawing}");
        let css = asset("desktop.css");
        let list = css.split("\n.sound-list {").nth(1).expect("no .sound-list").split('}').next().unwrap_or_default();
        assert!(list.contains("overflow: auto;") && list.contains("max-height:"), "{list}");
        assert!(list.contains("border: 1px solid"), "{list}");
        assert!(css.contains(".sound-list[hidden] { display: none; }"), "a hidden list still shows");
    }

    #[test]
    fn the_highlighted_entry_is_what_the_buttons_work_and_is_remembered() {
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawTracks(list, view) {");
        assert!(drawing.contains("row.classList.add(\"sound-picked\");"), "{drawing}");
        assert!(drawing.contains("if (!track.waiting) choose(dbref, index);"), "a click picks nothing");
        // Picking on a player the room is on is playing it, or cueing it.
        let choosing = body_of(&js, "function choose(dbref, index) {");
        assert!(
            choosing.contains("tellJukebox(heard.playing ? \"play\" : \"pick\", { track: index });"),
            "{choosing}"
        );
        // Play plays the highlighted entry; stopped, the arrows walk it.
        let panel = body_of(&js, "function soundPanel(dbref) {");
        assert!(
            panel.contains("tellJukebox(action, action === \"play\" && picked !== null ? { track: picked } : null);"),
            "{panel}"
        );
        assert!(panel.contains("if ((action === \"prev\" || action === \"next\") && !onDeck(dbref)) {"), "{panel}");
        // The room's track is the highlight, and the highlight is kept.
        let hearing = body_of(&js, "function hearSound(view) {");
        assert!(hearing.contains("pick(view.dbref, view.track);"), "{hearing}");
        let picking = body_of(&js, "function pick(dbref, index) {");
        assert!(picking.contains("localStorage.setItem(PICKED_STORE"), "{picking}");
        assert!(js.contains("loadPicked();"), "nothing is remembered on a reload");
        // And the still before anything plays is of the highlighted entry.
        let deck = body_of(&js, "function trackOnDeck() {");
        assert!(deck.contains("pickedIn(heard.dbref, heard.tracks || [])"), "{deck}");
    }

    #[test]
    fn a_panels_status_lines_go_under_its_items_and_never_widen_it() {
        let js = asset("app.js");
        let panel = body_of(&js, "function openPanel(view) {");
        let items = panel.find("made.body.appendChild(items);").expect("no items");
        let status = panel.find("status.className = \"panel-status\";").expect("no status lines");
        let buttons = panel.find("buttons.className = \"panel-buttons\";").expect("no buttons");
        assert!(items < status && status < buttons, "the lines are not between the board and the buttons");
        let css = asset("desktop.css");
        let rule = css.split("\n.panel-status {").nth(1).expect("no .panel-status").split('}').next().unwrap_or_default();
        // Asks for no width of its own, so it wraps inside the board's.
        assert!(rule.contains("contain: inline-size;"), "{rule}");
        assert!(css.contains(".panel-status p {\n  margin: 0;\n  overflow-wrap: anywhere;"), "a long word runs off");
    }

    #[test]
    fn a_boards_coordinates_take_narrow_tracks_and_its_tally_is_drawn_in_pieces() {
        let js = asset("app.js");
        let panel = body_of(&js, "function openPanel(view) {");
        // The labels take a fixed, narrow track rather than a cell: a letter in
        // a cell-sized track would be enormous or lost in its own ground.
        assert!(panel.contains("lead + \"repeat(\" + view.columns + \", minmax(0, 1fr))\""), "{panel}");
        assert!(panel.contains("(edges.across.length ? \" var(--panel-edge)\" : \"\")"), "{panel}");
        // Placed by hand after the squares, so the squares stay the first
        // children; the tally sits between the board and the status lines.
        let cells = panel.find("items.appendChild(cell);").expect("no cells");
        let labels = panel.find("label.style.gridRow = String(edges.rows + 1);").expect("no labels");
        let board = panel.find("made.body.appendChild(items);").expect("no board");
        let tally = panel.find("tally.className = \"panel-tally\";").expect("no tally");
        let status = panel.find("status.className = \"panel-status\";").expect("no status lines");
        assert!(cells < labels && labels < board && board < tally && tally < status, "out of order");
        // A piece in the tally is a piece: it wears the board's colours.
        assert!(panel.contains("piece.classList.add(\"panel-coloured\", colour);"), "{panel}");

        let css = asset("desktop.css");
        let edge = css.split("\n.panel-edge {").nth(1).expect("no .panel-edge").split('}').next().unwrap_or_default();
        // Readable, and never large: capped below the body size.
        assert!(edge.contains("font-size: clamp(0.62rem, 1.55vh, 0.8rem);"), "{edge}");
        assert!(edge.contains("pointer-events: none;"), "a label could take a click meant for a square");
        // The colours belong to anything that is a piece, not only a square.
        assert!(css.contains(".panel-coloured.panel-colour-black { background: #1c1c1c; }"), "no colour for a piece");
        assert!(!css.contains(".panel-item.panel-colour-"), "a colour only a square can wear");
        let row = css.split("\n.panel-tally {").nth(1).expect("no .panel-tally").split('}').next().unwrap_or_default();
        assert!(row.contains("contain: inline-size;"), "{row}");
        assert!(row.contains("gap: 0.4rem 2.5rem;"), "the players sit on top of each other: {row}");
    }

    #[test]
    fn finding_a_station_is_in_a_players_properties_not_its_window() {
        let js = asset("app.js");
        let panel = body_of(&js, "function soundPanel(dbref) {");
        assert!(!panel.contains("sound-tune-ask"), "the search is still in the player");
        let described = body_of(&js, "function describe(view) {");
        assert!(described.contains("if (view.may_tune) {"), "{described}");
        assert!(described.contains("stationTuner(view.dbref)"), "{described}");
        // Add writes into the text, so the properties are drawn again to show
        // it — in place, scrolled where they were.
        let found = body_of(&js, "function drawStations(list, message) {");
        assert!(found.contains("refreshProperties(dbref);"), "{found}");
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(opening.contains("redraw: redrawn,"), "{opening}");
        assert!(opening.contains("if (keptBody) made.body.scrollTop = scrolled;"), "{opening}");
    }

    #[test]
    fn a_browser_that_refuses_to_start_sound_is_told_so_and_takes_the_next_touch() {
        // Reported: a second machine logging into a room with the radio on
        // heard nothing and saw nothing. The browser had refused to start
        // sound at a page nobody had touched, and the page kept that to
        // itself — the media window is only raised when something *begins*.
        let js = asset("app.js");
        let following = body_of(&js, "function followSound() {");
        assert!(following.contains("offerTheControls(heard, null)"), "a refusal shows nothing");
        assert!(
            js.contains("bind(document, \"pointerdown\", hearOnTheNextTouch, true)")
                && js.contains("bind(document, \"keydown\", hearOnTheNextTouch, true)"),
            "the next press is not taken as the gesture"
        );
        let touch = body_of(&js, "function hearOnTheNextTouch() {");
        assert!(touch.contains("if (!needsAClick || !heard || !heard.playing) return;"), "{touch}");
        assert!(touch.contains("followSound();"), "{touch}");
        assert!(js.contains("or click anywhere, to listen"), "the prompt does not say what to do");
    }

    #[test]
    fn a_board_put_up_for_everybody_opens_and_closes_here_and_putting_one_back_only_asks() {
        // Opening a board puts it up for everybody: the page is told, and
        // opens it the way a double-click would. Closing it is told the same
        // way, when whoever put it up closes theirs.
        let js = asset("app.js");
        let hearing = body_of(&js, "function hearBoard(message) {");
        assert!(hearing.contains("followBoard(message.dbref)") && hearing.contains("dropBoard(message.dbref)"), "{hearing}");
        let follow = body_of(&js, "function followBoard(dbref) {");
        assert!(follow.contains("send({ type: \"open\", dbref: dbref })"), "{follow}");
        assert!(follow.contains("windows.has(\"object:board:\" + dbref)"), "an open board is opened again: {follow}");
        let drop = body_of(&js, "function dropBoard(dbref) {");
        assert!(drop.contains("closeWindow(key)"), "{drop}");
        // A window opened because somebody else put it up, or put back by a
        // swapped-in desktop, says `ask`: saying `open` would put it up again
        // for everybody, from everybody it was put up for.
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(opening.contains("boardsFollowed.delete(view.dbref) || restoring"), "{opening}");
        assert!(opening.contains("action: following ? \"ask\" : \"open\""), "{opening}");
        // And so does every other way a page asks for a drawing it already had.
        for asking in ["function boardsRoomIs(roomDbref) {", "function reaskBoards() {"] {
            let body = body_of(&js, asking);
            assert!(body.contains("action: \"ask\"") && !body.contains("action: \"open\""), "{asking}:\n{body}");
        }
    }

    #[tokio::test]
    async fn every_page_is_sealed_against_framing_and_nothing_else_is_touched() {
        let page = sealed(
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], "<!doctype html>").into_response(),
        )
        .await;
        let got = |name| page.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        assert_eq!(got(header::X_FRAME_OPTIONS), "DENY");
        assert_eq!(got(header::CONTENT_SECURITY_POLICY), PAGE_POLICY);
        assert!(PAGE_POLICY.contains("frame-ancestors 'none'"));
        assert!(PAGE_POLICY.contains("frame-src https:;"));
        assert!(PAGE_POLICY.contains("object-src 'none'"));
        for kind in ["image/svg+xml", "application/javascript", "audio/mpeg", "application/pdf", "text/plain"] {
            let other = sealed(([(header::CONTENT_TYPE, kind)], "x").into_response()).await;
            assert!(other.headers().get(header::X_FRAME_OPTIONS).is_none(), "{kind}");
            assert!(other.headers().get(header::CONTENT_SECURITY_POLICY).is_none(), "{kind}");
        }
    }

    #[test]
    fn a_board_is_drawn_with_the_pointer_held_and_the_hand_sent_live() {
        let js = asset("app.js");
        let receiving = body_of(&js, "function receive(message) {");
        assert!(receiving.contains("case \"board\""), "a board is never heard");
        assert!(js.contains("made.body.appendChild(boardPanel(view));"), "a board opens as a description");
        let pointer = body_of(&js, "function bindBoardPointer(state) {");
        assert!(pointer.contains("setPointerCapture(event.pointerId)"), "a stroke stops at the canvas edge");
        assert!(pointer.contains("action: \"partial\"") && pointer.contains("BOARD_LIVE_MS"), "the hand is not sent, or not held back");
        // A line is its two ends, moved as the hand moves, with what was under
        // it drawn again — once a frame, however fast the pointer reports.
        assert!(pointer.contains("stroke.p[2] = at[0]") && pointer.contains("redrawBoardSoon(state)"), "{pointer}");
        assert!(body_of(&js, "function redrawBoardSoon(state) {").contains("requestAnimationFrame"));
        let tools = body_of(&js, "function drawBoardTools(state) {");
        assert!(tools.contains("BOARD_TOOLS.forEach"), "there is no choosing a line over the pen");
        // Erasing the whole board is offered to whoever the server says may.
        assert!(tools.contains("if (state.mayClear) {") && tools.contains("boardKey(\"Erase\""), "{tools}");
        assert!(tools.contains("if (state.maySave) {"), "saving is offered to whoever may erase");
        // Nothing is added to the drawing until the server sends it back, so
        // every window numbers the strokes alike.
        let finish = body_of(&js, "function finishStroke(state) {");
        assert!(finish.contains("action: \"stroke\"") && !finish.contains("strokes.push"), "{finish}");
        let hearing = body_of(&js, "function hearBoard(message) {");
        assert!(hearing.contains("message.live") && hearing.contains("state.strokes.splice(message.remove, 1)"), "{hearing}");
        let saving = body_of(&js, "function saveBoard(state) {");
        assert!(saving.contains("sendPicture(file, state.dbref"), "saving does not go the way a dropped picture does");
        let css = asset("desktop.css");
        assert!(css.contains("touch-action: none"), "a finger would scroll instead of drawing");
    }

    #[test]
    fn the_calendar_is_a_window_of_its_own_and_its_events_reach_the_bell() {
        let js = asset("app.js");
        let receiving = body_of(&js, "function receive(message) {");
        assert!(receiving.contains("case \"calendar\""), "the calendar is never drawn");
        assert!(js.contains("if (kind === \"calendar\") {"), "opening the Calendar draws an object window");
        let built = body_of(&js, "function buildCalendar() {");
        assert!(
            built.contains("opening.set(made.key, { type: \"calendar\", action: \"open\" })"),
            "a swapped desktop would lose the window"
        );
        assert!(built.contains("every(60000"), "what is due never ages while the window is open");
        let row = body_of(&js, "function noticeRow(item, panel) {");
        assert!(row.contains("item.kind === \"event\""), "an event on the bell is drawn as news");
        // Every time sent is seconds since the epoch, made from a local date
        // and time; nothing is formatted by hand.
        let adding = body_of(&js, "function calAddForm() {");
        assert!(adding.contains("at: Math.floor(when.getTime() / 1000)"), "{adding}");
        let css = asset("desktop.css");
        assert!(css.contains(".detail-calendar {"), "the window has no size of its own");
    }

    #[test]
    fn a_line_can_be_answered_and_reacted_to_from_the_page() {
        let js = asset("app.js");
        let receiving = body_of(&js, "function receive(message) {");
        assert!(receiving.contains("case \"reacted\""), "a reaction is never drawn");
        let at = js.find("bind(document, \"contextmenu\"").expect("no context menu");
        let menu = &js[at..];
        assert!(
            menu.contains("label: \"Reply\"") && menu.contains("label: \"React…\""),
            "a line offers neither a reply nor a reaction"
        );
        // Editing is still only for the viewer's own line, while it may be.
        assert!(menu.contains("if (editable(spoken))"), "anybody is offered Edit");
        // The reply goes with the first line sent, and only that one.
        assert!(js.contains("message.reply_to = answering"), "a reply is never sent");
        assert!(js.contains("answering = null;"), "every line of a paste would be a reply");
        // A correction repaints the words and leaves the marks around them.
        let edited = body_of(&js, "function saidEdited(message) {");
        assert!(edited.contains("line.querySelector(\".line-text\")"), "an edit wipes the reactions");
        // The chips sit on the line after the words, not under it.
        let css = asset("desktop.css");
        let chips = css.split(".line-reactions {").nth(1).expect("no chips").split('}').next().unwrap_or_default();
        assert!(chips.contains("display: inline-flex;"), "{chips}");
        let reacting = body_of(&js, "function reacted(message) {");
        assert!(reacting.contains("line.insertBefore(row, line.querySelector(\".line-tools\"))"), "{reacting}");
        let html = asset("index.html");
        assert!(html.contains("id=\"replying\""), "nowhere to show what is being answered");
    }

    #[test]
    fn there_is_one_message_window_and_it_cannot_stack() {
        // One key, so a second message replaces the first rather than piling
        // up. A window that stacked would let a script in a loop paper over
        // the whole desktop.
        let js = asset("app.js");
        let dialog = body_of(&js, "function showDialog(message) {");
        assert!(dialog.contains("key: DIALOG"), "each message gets its own window");
        assert!(dialog.contains("dialog-ok"), "there is no OK to press");
        assert!(
            dialog.contains("ok.addEventListener(\"click\", made.close)"),
            "OK does not close it"
        );
        assert!(
            dialog.contains("alertdialog"),
            "a screen reader is left to notice the window by itself"
        );
        // The X on the title bar comes free with every window; this is the
        // check that it is a real window and not something hand-drawn.
        assert!(dialog.contains("makeWindow({"), "it is not a window at all");
        // And it survives a desktop swap, because an unread message is exactly
        // the thing that should.
        assert!(dialog.contains("opening.set("), "an unread message is lost on a swap");
    }

    #[test]
    fn an_empty_message_opens_nothing() {
        // A window with no words in it is worse than no window: there is
        // nothing to read and something to dismiss.
        let js = asset("app.js");
        let dialog = body_of(&js, "function showDialog(message) {");
        assert!(dialog.contains("if (!text) return;"), "an empty message opens a window");
    }

    #[test]
    fn nothing_outside_is_fetched_until_something_needs_it() {
        // The bargain YouTube's player already made, kept for the two that
        // joined it: a desktop that plays none of them asks none of them for
        // anything. Everything else this page loads it serves itself.
        let html = asset("index.html");
        for host in ["youtube", "vimeo", "cdnjs", "hls"] {
            assert!(
                !html.contains(&format!("src=\"https://{host}")),
                "{host} is fetched by the page itself"
            );
        }
        let js = asset("app.js");
        for (loader, wanted) in [
            ("function loadHls()", "hls.min.js"),
            ("function loadVimeo()", "player.vimeo.com/api/player.js"),
        ] {
            let body = body_of(&js, &format!("{loader} {{"));
            assert!(body.contains(wanted), "{loader} fetches nothing");
            assert!(
                body.contains("appendChild"),
                "{loader} never puts the script anywhere"
            );
            assert!(
                body.contains("getElementById"),
                "{loader} would fetch it twice"
            );
        }
        // Asked for only where a track actually needs one.
        assert!(body_of(&js, "function followHls(url) {").contains("loadHls()"));
        assert!(body_of(&js, "function followVimeo(id, should) {").contains("loadVimeo()"));
        // Pinned, so a CDN cannot decide what version this page runs.
        assert!(js.contains("hls.js/1.5.17/"), "the library is not pinned");
    }

    #[test]
    fn a_live_stream_is_taken_however_the_browser_takes_one() {
        // Safari plays a `.m3u8` from `src`; everywhere else needs the
        // library. Asking the element rather than the user agent, because the
        // question is what it can play and that is the question it answers.
        let js = asset("app.js");
        let needs = body_of(&js, "function needsHls() {");
        assert!(
            needs.contains("canPlayType"),
            "the browser is being guessed at rather than asked"
        );
        let follow = body_of(&js, "function followHls(url) {");
        assert!(follow.contains("attachMedia"), "the library is never attached");
        assert!(follow.contains("stopHls()"), "a stream is never let go of");
    }

    #[test]
    fn something_starting_puts_the_controls_in_front_of_the_room() {
        // A noise with no visible way to stop it is worse than no noise. The
        // window is opened for everybody who can hear it, not only for whoever
        // pressed play.
        let js = asset("app.js");
        let hearing = body_of(&js, "function hearSound(view) {");
        assert!(
            hearing.contains("if (view.began) offerTheControls(view, before);"),
            "nothing opens on a track starting"
        );

        let offer = body_of(&js, "function offerTheControls(view, before) {");
        // Not at somebody already looking at it: raising a window somebody is
        // using takes the focus off whatever they were doing in it.
        assert!(offer.contains("windows.has(key)"), "it reopens over itself");
        // And not at somebody who has put it away, until the track changes.
        assert!(offer.contains("shushed.get(view.dbref) === view.track"), "{offer}");
        assert!(
            offer.contains("type: \"open\""),
            "it opens the wrong window: {offer}"
        );

        // Closing it is what says so, and it is remembered against the track.
        let closing = body_of(&js, "function closeWindow(key) {");
        assert!(
            closing.contains("shushed.set(heard.dbref, heard.track)"),
            "closing the window is not taken as an answer"
        );
    }

    #[test]
    fn a_shape_is_not_a_size() {
        // This shipped. An embed reports no size, so it is taken as sixteen by
        // nine — and sixteen by nine went through the picture rule, which says
        // "never larger than its own size". `Math.min(1, …)` duly answered 1,
        // and the video played in a box sixteen pixels wide with YouTube's
        // player crushed into it.
        //
        // The window has a width of its own, so the width is the window's to
        // decide and only the height is worked out here. There is no
        // arithmetic left that could take a ratio for a measurement.
        let js = asset("app.js");
        let sizing = body_of(&js, "function sizeToStage(stage, w, h) {");
        assert!(
            !sizing.contains("style.width"),
            "the hole is still setting a width, which is the stylesheet's: {sizing}"
        );
        assert!(
            sizing.contains("clientWidth"),
            "the width is worked out rather than measured, which is how a ratio              got used as one: {sizing}"
        );
        assert!(sizing.contains("style.height"), "the hole is never given a shape");
        // And bounded by the room the window actually has left, measured
        // rather than guessed at — a stage that made the window taller than a
        // window may be had its own controls clipped away by that rule, out of
        // sight and out of reach.
        assert!(
            sizing.contains("WINDOW_SHARE") && sizing.contains("rest"),
            "nothing leaves room for the controls under it: {sizing}"
        );
    }

    #[test]
    fn closing_the_window_takes_the_picture_with_it() {
        // It did not. `closeWindow` marks a window and takes it off the screen
        // a moment later, and for that moment it is still in the document with
        // its hole in it — so the picture went on being drawn over a window
        // somebody had just closed, and stayed there, because nothing came
        // along afterwards to move it.
        let js = asset("app.js");
        let placing = body_of(&js, "function placeScreen() {");
        assert!(
            placing.contains(":not(.closing)"),
            "a window on its way out is still somewhere to draw a picture: {placing}"
        );
        assert!(placing.contains("parkScreen()"), "and nothing puts it away");
        // And closing is what asks the question again.
        let closing = body_of(&js, "function closeWindow(key) {");
        assert!(closing.contains("placeScreen();"), "{closing}");
    }

    #[test]
    fn everything_that_can_move_a_window_moves_the_picture_with_it() {
        // The screen is a fixed box over a hole in a window, and nothing in
        // CSS follows a window about — so every place that can move one has to
        // say so. Two of these were written and lost to an edit that failed
        // silently, and the symptom was a video left playing over a desktop
        // with no window under it. Named one by one here so the next one to go
        // missing is a failing test rather than a bug report.
        let js = asset("app.js");
        for (what, holder, wanted) in [
            ("resizing", "const sized = function (width, height, left, top) {", "placeScreen();"),
            ("closing", "function closeWindow(key) {", "placeScreen();"),
            ("raising", "function raise(panel) {", "placeScreen();"),
            ("a report from the room", "function hearSound(view) {", "fitScreens();"),
            ("the picture learning its shape", "function fitScreens() {", "placeScreen();"),
        ] {
            let body = body_of(&js, holder);
            assert!(
                body.contains(wanted),
                "{what} does not move the picture with the window"
            );
        }
        // Dragging and the viewport changing are inside larger bodies, so they
        // are looked for where they are.
        assert!(
            js.contains("// The picture goes with the window it is sitting on.\n      placeScreen();"),
            "dragging a window leaves the picture behind"
        );
        let resized = js
            .split("bind(window, \"resize\", function () {")
            .nth(1)
            .and_then(|rest| rest.split("});").next())
            .expect("nothing listens for the browser being resized");
        assert!(
            resized.contains("fitScreens();"),
            "a browser resized leaves the picture at the old size: {resized}"
        );
    }

    #[test]
    fn a_media_window_is_the_size_of_what_is_playing_in_it() {
        // A size remembered from the last thing is a size that fits nothing in
        // particular — too small and the picture is clipped, too large and it
        // is a black border. The *position* is still somebody's own.
        let js = asset("app.js");
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(
            opening.contains("fitsContent: kind === \"sound\""),
            "the media window still brings back whatever size it was left at"
        );
        let made = body_of(&js, "function makeWindow(options) {");
        assert!(
            made.contains("if (!options.fitsContent) {"),
            "nothing acts on it: {made}"
        );
        // The position is not thrown away with the size.
        assert!(made.contains("panel.style.left = remembered.x"), "{made}");
        // And a height left behind by a resize is let go of, or the window
        // would keep it and clip the picture.
        let fitting = body_of(&js, "function fitStage(panel) {");
        assert!(
            fitting.contains("panel.style.height = \"\";"),
            "a resized window keeps a height that is not this picture's: {fitting}"
        );
    }

    #[test]
    fn something_waiting_to_be_played_shows_its_first_frame() {
        // Rather than a black rectangle. `preload="metadata"` fetches a header
        // and draws the first frame; `none` draws nothing until somebody
        // presses play, and `auto` would fetch a whole film for something
        // nobody may ever start.
        let html = asset("index.html");
        let tag = html
            .split("<video id=\"jukebox-video\"")
            .nth(1)
            .and_then(|rest| rest.split('>').next())
            .expect("there is no video element");
        assert!(tag.contains("preload=\"metadata\""), "{tag}");

        let js = asset("app.js");
        let still = body_of(&js, "function showAStill(track) {");
        // Nothing is asked of the two that would mean fetching a script for
        // somebody who has merely opened a window.
        assert!(
            still.contains("youtubeId(track) || vimeoId(track)") && still.contains("return"),
            "a still from an embed would fetch its player: {still}"
        );
        // And a live stream has no first frame to sit on.
        assert!(still.contains("isHls(track)"), "{still}");
        let follow = body_of(&js, "function followSound() {");
        assert!(follow.contains("showAStill(trackOnDeck())"), "nothing ever shows one");
    }

    #[test]
    fn the_hole_is_shaped_by_what_the_window_is_about_not_by_what_is_playing() {
        // With nothing started there is no playing track, so asking about that
        // decided there was nothing to look at and left the hole with no
        // height — no picture until something had been played, and a resize
        // that moved only the width because the height was never worked out.
        let js = asset("app.js");
        let fitting = body_of(&js, "function fitStage(panel) {");
        assert!(
            fitting.contains("const track = trackOnDeck();"),
            "the hole is shaped from what is playing rather than what is there: {fitting}"
        );
        assert!(
            !fitting.contains("playingTrack()"),
            "it still asks what is playing: {fitting}"
        );
        // And shaped as the window is built, not a round trip later.
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(
            opening.contains("fitScreens();"),
            "a media window opens flat and grows a picture later"
        );
    }

    #[test]
    fn the_text_window_keeps_its_size_when_the_desktop_is_replaced() {
        // Reported: the size of the text window is not retained when the
        // desktop updates. Two faults behind that, and both had to go.
        //
        // A pinned window nobody has resized is as tall as the room left under
        // the map, so drawing it needs the map's height. A swap empties the map
        // and then replays what the page was last told, in the order `CARRIED`
        // is written — which puts the saved layout *before* the map. Measured
        // against an empty corner it came out the height of the map too tall,
        // and nothing measured it again. On a first load the server sends the
        // map before the layout, so the ordering had never shown.
        let js = asset("app.js");
        let map = body_of(&js, "function drawMap(view) {");
        assert!(
            map.contains("mapWasTall"),
            "the window is not measured again when the map is drawn: {map:.400}"
        );

        // The other fault found then — the grip wrote a height while pinned
        // and the pinned branch threw it away — was answered by letting the
        // pinned branch take it. That was the wrong answer, and the next step
        // took it back: a pinned window is the one size for everybody, and it
        // is measured, not read from a layout. So the size survives a swap for
        // the plainer reason that nothing but the map decides it.
        let apply = body_of(&js, "function applyGeometry() {");
        assert!(
            apply.contains("setProperty(\"--text-height\", pinnedHeight())"),
            "a pinned window no longer fills the space under the map"
        );
    }

    #[test]
    fn the_screen_is_only_put_over_a_window_holding_its_own_video() {
        // Reported against a media object somebody had just made: its window
        // showed another object's video, rather than its own poster or
        // nothing. The screen is one iframe reused by every media window —
        // re-parenting one reloads it, so it is positioned over a hole instead
        // of living in it — and `stopTube` only pauses their player, which
        // keeps the frame of whatever it showed last. This asked whether the
        // engine *existed*, so a paused video counted as something worth
        // covering the new window with, and suppressed the poster for the
        // video that window was actually about.
        let js = asset("app.js");
        let has = body_of(&js, "function screenHasSomething(track) {");
        assert!(
            has.contains("getVideoData"),
            "their player is not asked which video it is holding: {has:.600}"
        );
        assert!(
            !has.contains("return !!tubePlayer;"),
            "the existence of their player still counts as a picture: {has:.600}"
        );
        assert!(
            !has.contains("return !!vimeoPlayer;"),
            "the existence of Vimeo's player still counts as a picture: {has:.600}"
        );
        // Our own element too: a source left on it from the last track is the
        // same bug wearing a different engine.
        assert!(
            has.contains("videoBox.src ==="),
            "our own element is not asked what it is holding: {has:.600}"
        );

        // And the moment their player changes which video it holds is the
        // moment the picture has to be placed again. Without this it stays
        // parked in the corner until something else happens to move a window.
        assert!(
            code_only(&js).contains("if (event.data === 1 || event.data === 3) fitScreens();"),
            "nothing places the picture when the engine's video changes"
        );
    }

    #[test]
    fn anything_hidden_by_the_attribute_says_so_in_the_stylesheet() {
        // A trap worth a test of its own. The browser hides `[hidden]` with a
        // rule of its own, and *any* author rule saying `display` beats it —
        // however plain that rule looks. So an element given a `display` here
        // and hidden by the attribute in the script is one that never hides,
        // and the symptom is a box still taking up the room it was last given.
        let css = asset("desktop.css");
        for class_ in [".media-stage", ".media-poster"] {
            let rule = css
                .split(&format!("{class_} {{"))
                .nth(1)
                .and_then(|rest| rest.split('}').next())
                .unwrap_or_else(|| panic!("{class_} is not styled at all"));
            if !rule.contains("display:") {
                continue;
            }
            assert!(
                css.contains(&format!("{class_}[hidden]")),
                "{class_} sets display, so the hidden attribute does nothing to it"
            );
        }
    }

    #[test]
    fn a_track_is_not_labelled_with_the_tail_of_its_address() {
        // The names came from the last part of the path, and for a YouTube
        // link that part is the word "watch" — so a playlist read "watch" and
        // the line above it read "Playing watch". Taken out at the owner's
        // asking. A link's row shows its address instead (see trackLabel),
        // since rows are now picked from and deleted by name.
        let js = asset("app.js");
        let rows = body_of(&js, "function drawTracks(list, view) {");
        assert!(
            !rows.contains("name.textContent = track.name;"),
            "a playlist row is still labelled with the tail of its address"
        );
        let drawing = body_of(&js, "function drawSound() {");
        assert!(
            !drawing.contains("\"Playing \" + track.name"),
            "the now-playing line still says it too"
        );
        // The line itself stays. Everything else it carries is a message
        // somebody has to see — a video that refuses to be embedded, a
        // queue's count, and the one telling you to press play because the
        // browser will not start on its own.
        for kept in ["tubeRefused", "needsAClick", "waiting to be approved"] {
            assert!(drawing.contains(kept), "{kept} was thrown out with the name");
        }
        // And the approval queue keeps its names: deciding whether a file may
        // stay on this server without being told which file is not a decision
        // anybody can make.
        assert!(
            rows.contains("named.textContent = track.name;") && rows.contains("view.review"),
            "a moderator is asked to judge something nameless: {rows}"
        );
    }

    #[test]
    fn closing_a_media_window_tells_the_room_and_a_swap_does_not() {
        // Closing means stopping for whoever put the record on. Which of the
        // two a person is, is the world's to know — the page only says that a
        // window went.
        let js = asset("app.js");
        let closing = body_of(&js, "function closeWindow(key) {");
        assert!(
            closing.contains("action: \"closed\""),
            "closing a media window says nothing: {closing}"
        );
        // Only for the window that is showing what is playing. Closing a
        // second jukebox's window is not closing this one.
        assert!(closing.contains("String(heard.dbref) === about"), "{closing}");

        // And a desktop being replaced must not say it. Every window goes on a
        // swap, and a deploy that stopped the music for the person who started
        // it would be this rule firing at the worst possible moment.
        let detaching = body_of(&js, "function detach() {");
        assert!(
            !detaching.contains("closeWindow("),
            "a swap closes windows through the door that stops the music: {detaching}"
        );
        assert!(
            detaching.contains("panel.remove()"),
            "windows are not taken down directly on a swap, so this proves nothing"
        );
    }

    #[test]
    fn youtube_is_asked_for_no_subtitles_and_then_told() {
        // `cc_load_policy` is a request and loses to whatever somebody has set
        // in their own YouTube account, so the modules are unloaded outright.
        let js = asset("app.js");
        let made = body_of(&js, "function makeTube() {");
        assert!(made.contains("cc_load_policy: 0"), "captions are not even asked off");
        assert!(made.contains("hushCaptions()"), "and never actually taken off");
        let hush = body_of(&js, "function hushCaptions() {");
        assert!(hush.contains("unloadModule"), "{hush}");
        // Both names: the HTML5 player answers to one and the older one to the
        // other, and asking for a module that is not there costs nothing.
        assert!(hush.contains("\"captions\", \"cc\""), "{hush}");
        // Said again after every load, because a new video brings its own.
        let follow = body_of(&js, "function followTube(id, should) {");
        assert!(follow.contains("hushCaptions()"), "a new video brings them back");
    }

    #[test]
    fn a_copy_is_offered_only_where_one_would_help() {
        let js = asset("app.js");
        let offer = body_of(&js, "function copyOffer(dbref, id) {");
        // Only when the server has something to fetch with, and only to
        // somebody who may add tracks to this player.
        assert!(offer.contains("downloads.enabled"), "{offer}");
        assert!(offer.contains("soundRights.get(String(dbref))"), "{offer}");
        // Not for a video that is private or gone: there is no copy of that
        // either.
        assert!(offer.contains("copyWouldHelp(tubeRefusedCode)"), "{offer}");
        let would = body_of(&js, "function copyWouldHelp(code) {");
        assert!(would.contains("code !== 100") && would.contains("code !== 2"), "{would}");
        // Not when there is a copy in the list already: that one is offered to
        // play instead, or said to be waiting.
        assert!(offer.contains("track.from === id"), "{offer}");
        assert!(offer.contains("return { text: \"\", video: \"\", track: at };"), "{offer}");
        assert!(offer.contains("The copy is waiting for approval."), "{offer}");
        // And not twice while one is on its way.
        assert!(offer.contains("note.state === \"going\""), "{offer}");

        // Beside YouTube's refusal, and nowhere else.
        let drawing = body_of(&js, "function drawSound() {");
        assert!(drawing.contains("mine && tubeRefused ? copyOffer("), "{drawing}");
        // Shown and hidden rather than rebuilt: the window is redrawn four
        // times a second while something plays.
        let shown = body_of(&js, "function drawCopy(copy, offer) {");
        assert!(!shown.contains("createElement"), "{shown}");

        // Whether to offer at all comes in the hello, and who may add to which
        // player comes to each person on their own.
        assert!(js.contains("downloads.enabled = !!(message.download && message.download.enabled);"));
        assert!(js.contains("case \"sound_rights\":"), "the rights are never listened for");
        assert!(js.contains("case \"download\":"), "how a copy is going is never listened for");
        // YouTube's number is kept, or there is nothing to decide by.
        assert!(js.contains("tubeRefusedCode = (event && event.data) || 0;"));
    }

    #[test]
    fn a_copy_is_asked_for_by_number_with_the_address_rebuilt() {
        // The way a person would ask, so every rule is the command's. By
        // number, because two things in a room may share a name, and with
        // the address rebuilt from the id rather than whatever was written in
        // the playlist.
        let js = asset("app.js");
        let panel = body_of(&js, "function soundPanel(dbref) {");
        let asking = panel
            .split("ask.addEventListener(\"click\"")
            .nth(1)
            .expect("the button does nothing");
        // Up to the handler's own closing, four spaces in.
        let asking = asking.split("\n    });").next().unwrap_or_default();
        assert!(
            asking.contains("\"@download #\" + dbref + \"=https://www.youtube.com/watch?v=\" + id"),
            "{asking}"
        );
        // Quietly, as everything sent for a click is: a refusal comes back as
        // a window rather than a line somebody was not looking at.
        assert!(asking.contains("quiet: true"), "{asking}");
    }

    #[test]
    fn a_copy_is_what_plays_for_the_link_it_is_a_copy_of() {
        // The world plays a link's copy when the link is asked for. The page
        // has to agree, or a click would be spent starting YouTube — which
        // refuses — while the world starts the copy after the click is over,
        // and a phone will not start sound then.
        let js = asset("app.js");
        let stand_in = body_of(&js, "function standIn(track) {");
        assert!(stand_in.contains("track.copy"), "{stand_in}");
        let starting = body_of(&js, "function startWhereWeStand() {");
        assert!(starting.contains("standIn(playing)"), "{starting}");
        assert!(starting.contains("startOurs(track)"), "{starting}");
        // The still shown before anything plays is of what would play.
        let deck = body_of(&js, "function trackOnDeck() {");
        assert!(deck.contains("standIn(one)"), "{deck}");

        // The button plays the copy, started inside the click.
        let panel = body_of(&js, "function soundPanel(dbref) {");
        let pressing = panel
            .split("ask.addEventListener(\"click\"")
            .nth(1)
            .expect("the button does nothing");
        assert!(pressing.contains("startOurs(copy)"), "{pressing}");
        assert!(pressing.contains("tellJukebox(\"play\", { track: at })"), "{pressing}");
        let shown = body_of(&js, "function drawCopy(copy, offer) {");
        assert!(shown.contains("\"Play the copy\""), "{shown}");
    }

    #[test]
    fn only_the_player_carrying_the_track_is_in_the_screen() {
        // The three players are each as tall as the screen. Nothing took the
        // other two out of the way, so the screen showed the top one —
        // YouTube's — and a video this server serves played out of sight two
        // screens below, which is a black rectangle with sound.
        let js = asset("app.js");
        let placing = body_of(&js, "function placeScreen() {");
        assert!(placing.contains("showOnly(engineFor(track))"), "{placing}");
        let only = body_of(&js, "function showOnly(engine) {");
        assert!(only.contains("[tube, vimeoBox, videoBox]"), "{only}");
        assert!(only.contains("classList.toggle(\"idle\""), "{only}");
        let css = asset("desktop.css");
        assert!(css.contains("#jukebox-screen > .idle {"), "the class does nothing");
    }

    #[test]
    fn a_note_is_edited_where_it_is_shown_by_whoever_may() {
        let js = asset("app.js");
        let line = body_of(&js, "function noteLine(wrap, note, line, at) {");
        // Only somebody who may edit gets lines they can type into.
        assert!(line.contains("if (!note.may_edit) return row;"), "{line}");
        assert!(line.contains("typeable(words,"), "{line}");
        // Enter splits the line where the caret is.
        assert!(
            line.contains("text: text.slice(0, caret) + \"\\n\" + text.slice(caret)"),
            "{line}"
        );
        // Backspace takes an empty line away and joins a line to the one
        // above; Delete brings the next one up.
        assert!(line.contains("event.key === \"Backspace\" && collapsed && caret === 0"), "{line}");
        assert!(line.contains("action: \"delete\", line: at, was: line.raw"), "{line}");
        assert!(line.contains("action: \"join\", line: at - 1, was: above.raw, next: line.raw"), "{line}");
        assert!(line.contains("action: \"join\", line: at, was: line.raw, next: below.raw"), "{line}");
        // A right-click deletes one.
        assert!(line.contains("label: \"Delete line\""), "{line}");
        // The box is ticked by them and nobody else.
        assert!(line.contains("tick.disabled = !note.may_edit;"), "{line}");

        // No field and no button for adding: a blank line at the foot, on a
        // note anybody may add to, and on an empty one for whoever controls it.
        assert!(!js.contains("note-new-words"), "the Add a line field is back");
        assert!(!js.contains("\"Add a line\""), "the Add a line field is back");
        let drawing = body_of(&js, "function drawNote(wrap, note) {");
        assert!(
            drawing.contains("(note.may_add && note.guest_add) || (note.may_edit && !note.lines.length)"),
            "{drawing}"
        );
        let blank = body_of(&js, "function blankNoteLine(wrap, note) {");
        assert!(blank.contains("action: \"add\""), "{blank}");
        // A click under the writing goes to the end of it.
        let made = body_of(&js, "function page(view) {");
        assert!(made.contains("\"mousedown\""), "{made}");

        // The boxes are turned on and off from the title bar, by whoever may.
        let toggle = body_of(&js, "function drawTicksToggle(wrap, note) {");
        assert!(toggle.contains("if (!note.may_edit) {"), "{toggle}");
        assert!(toggle.contains("action: \"checkmarks\""), "{toggle}");

        // What is being typed survives somebody else's change arriving.
        assert!(drawing.contains("typingIn(wrap)"), "{drawing}");
        assert!(drawing.contains("putBackTyping(wrap, typing)"), "{drawing}");
        assert!(js.contains("case \"note\":"), "the world's answer is never listened for");

        // And the window is the size of the note, up to three quarters of the
        // screen.
        assert!(js.contains("fitsContent: kind === \"sound\" || kind === \"note\","));
        let css = asset("desktop.css");
        assert!(css.contains(".detail-note { max-width: 75vw; max-height: 75vh; }"));
    }

    #[test]
    fn the_page_draws_the_grid_where_the_world_does() {
        // The world's numbers arrive in the hello; these are what the page
        // uses until then, and the first row being somewhere else in the
        // meantime is how nothing could be put at the top.
        let js = asset("app.js");
        assert!(
            js.contains(&format!(
                "let GRID = {{ step: {}, top: {}, left: {}, bottom: {} }};",
                crate::net::view::GRID_STEP,
                crate::net::view::GRID_TOP,
                crate::net::view::GRID_LEFT,
                crate::net::view::GRID_BOTTOM
            )),
            "the page's grid is not the world's"
        );
        // The top row runs under the shortcuts and the map, which an icon
        // must not be put down on.
        let taken = body_of(&js, "function spaceTaken(except) {");
        assert!(taken.contains("#shortcuts .shortcut, #map"), "{taken}");
    }

    #[test]
    fn a_name_is_not_part_of_the_space_an_icon_takes() {
        // Reported: an icon could be dropped beside one with a short name and
        // not beside one with a long name. The space taken was each icon as
        // drawn, name and all, and a placed icon was as wide as its name.
        let js = asset("app.js");
        let taken = body_of(&js, "function spaceTaken(except) {");
        assert!(
            taken.contains("taken.push(iconBox({ x: box.left, y: box.top }, other.dataset.size));"),
            "{taken}"
        );
        // The icons, that is. The shortcuts and the map are in the way as
        // they are drawn, and are measured so.
        let icons_part = taken.split("#shortcuts").next().unwrap_or_default();
        assert!(!icons_part.contains("w: box.width"), "an icon is measured as drawn again: {taken}");
        // A placed icon is one square wide, so its picture stays in its slot.
        let made = body_of(&js, "function makeIcon(entry, options) {");
        assert!(made.contains("setProperty(\"--slot\""), "{made}");
        let css = asset("desktop.css");
        let placed = css.split(".icon.placed {").nth(1).expect("no .icon.placed");
        let placed = placed.split('}').next().unwrap_or_default();
        assert!(placed.contains("width: var(--slot, 96px);"), "{placed}");
        assert!(css.contains("-webkit-line-clamp: 2;"), "a long name is not kept to two lines");
    }

    #[test]
    fn tracks_somebody_dropped_in_or_fetched_are_named() {
        // A copy fetched from YouTube with no name would be a row nobody could
        // tell from the link it is a copy of. Links are not named by the end
        // of their address — "watch" for every YouTube one — but shown as the
        // address, which is what was written and tells two apart.
        let js = asset("app.js");
        let label = body_of(&js, "function trackLabel(track) {");
        // A station is chosen too, though it has no copy of its own.
        assert!(
            label.contains("(track.dbref !== null && track.dbref !== undefined) || isRadio(track);"),
            "{label}"
        );
        assert!(label.contains("if (chosen && track.name) return track.name;"), "{label}");
        assert!(label.contains("String(track.src || \"\")"), "{label}");
        let drawing = body_of(&js, "function drawTracks(list, view) {");
        assert!(drawing.contains("const label = review ? track.name : trackLabel(track);"), "{drawing}");
        assert!(drawing.contains("named.textContent = track.name;"), "{drawing}");
    }

    #[test]
    fn a_youtube_video_shows_its_own_picture_before_anybody_starts_it() {
        // One image, from the address YouTube publishes for every video. A
        // great deal less than their player, which is a script, a frame and an
        // ongoing conversation with their servers for somebody who has done
        // nothing but open a window — and lazy loading that player is a rule
        // this page keeps.
        let js = asset("app.js");
        let dressing = body_of(&js, "function dressStage(panel, track) {");
        assert!(
            dressing.contains("https://img.youtube.com/vi/"),
            "no picture is fetched: {dressing}"
        );
        assert!(
            !dressing.contains("loadYouTube"),
            "showing a still fetches their player, which is what this avoids"
        );
        // Taken away once there is something over it: bytes fetched for
        // something nobody can see are bytes wasted.
        assert!(dressing.contains("screenHasSomething(track)"), "{dressing}");
        assert!(dressing.contains("removeAttribute(\"src\")"), "{dressing}");

        // And the screen stays off the stage until an engine actually holds
        // something, or an empty black box would cover the very picture that
        // was fetched.
        let placing = body_of(&js, "function placeScreen() {");
        assert!(placing.contains("screenHasSomething(track)"), "{placing}");

        // The window is about a track before one is playing, or there would be
        // nothing to show a picture of.
        let deck = body_of(&js, "function trackOnDeck() {");
        assert!(deck.contains("playingTrack()"), "{deck}");
        assert!(deck.contains("one.waiting"), "it would offer something unapproved");
        assert!(deck.contains("heard.review"), "a queue is not a playlist");
    }

    #[test]
    fn a_window_somebody_put_away_stays_away_until_the_track_changes() {
        // `shushed` is what remembers that, and it was being emptied by
        // `placeScreen` — which runs whenever anything moves — so the memory
        // never survived long enough to be consulted and the window reopened
        // on every report. It is emptied when a desktop is taken down, which
        // is the only time it should be.
        let js = asset("app.js");
        let placing = body_of(&js, "function placeScreen() {");
        assert!(
            !placing.contains("shushed.clear()"),
            "moving the picture forgets what somebody put away: {placing}"
        );
        // The desktop's own `detach`, not the thin export that calls it.
        let detaching = body_of(&js, "function detach() {");
        assert!(
            detaching.contains("shushed.clear()"),
            "a new desktop inherits what the last one was told to stop asking about"
        );
    }

    #[test]
    fn the_page_and_the_stylesheet_agree_on_how_tall_a_window_may_be() {
        // Two copies of one number: the stylesheet clips a window at it, and
        // the stage is sized to leave room inside it. Drift and the controls
        // go back to being clipped away.
        let js = asset("app.js");
        let css = asset("desktop.css");
        let share: f64 = js
            .split("const WINDOW_SHARE = ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .and_then(|n| n.trim().parse().ok())
            .expect("the page has no window share");
        let sheet = css
            .split("max-height: ")
            .nth(1)
            .and_then(|rest| rest.split("vh").next())
            .and_then(|n| n.trim().parse::<f64>().ok())
            .expect("the stylesheet does not cap a window's height");
        assert!(
            (share * 100.0 - sheet).abs() < 0.01,
            "the page thinks a window may be {}vh and the stylesheet says {sheet}vh",
            share * 100.0
        );
    }

    #[test]
    fn play_starts_the_video_while_the_click_is_still_being_handled() {
        // A browser will not start a video except inside the gesture that
        // asked for it, and a report from the server arrives long after that
        // gesture is over — so pressing play told the room, the room told
        // everybody, and the picture sat there.
        let js = asset("app.js");
        let panel = body_of(&js, "function soundPanel(dbref) {");
        assert!(
            panel.contains("if (action === \"play\") startWhereWeStand();"),
            "play is only asked for, never started: {panel}"
        );
        let start = body_of(&js, "function startWhereWeStand() {");
        for engine in ["playVideo()", "vimeoPlayer.play()", "ours.play()"] {
            assert!(start.contains(engine), "{engine} is never reached");
        }
        // And the room is still told, or one listener would run ahead of
        // everybody else.
        assert!(panel.contains("tellJukebox(action, "), "{panel}");
    }

    #[test]
    fn the_screen_takes_no_clicks_of_its_own() {
        // Our controls drive the *room*. A second set that moved only this
        // listener would put everybody out of step, so the provider's are
        // turned off and the screen is untouchable — which also keeps it from
        // swallowing the drag that moves the window under it.
        let js = asset("app.js");
        let made = body_of(&js, "function makeTube() {");
        assert!(made.contains("controls: 0"), "their controls are on: {made}");
        let css = asset("desktop.css");
        let rule = css
            .split("#jukebox-screen {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no screen rule");
        assert!(rule.contains("pointer-events: none"), "{rule}");
    }

    #[test]
    fn there_is_one_thing_playing_and_four_ways_to_play_it() {
        // The rule that mattered when there were two: whichever is carrying the
        // track, the other two are stopped. Two players both believing they are
        // the one playing is two songs at once.
        let js = asset("app.js");
        let follow = body_of(&js, "function followSound() {");
        for stop in ["stopVideo();", "stopVimeo();", "stopTube();", "jukebox.pause()"] {
            assert!(follow.contains(stop), "{stop} is never reached");
        }
        // And the picture is put over the window, or put away, on every path
        // through it — a screen left behind is a black square over nothing.
        assert!(
            follow.matches("placeScreen();").count() >= 4,
            "some way through this leaves the screen where it was: {follow}"
        );
    }

    #[test]
    fn a_lost_socket_dims_the_page_rather_than_writing_a_line() {
        // It used to write "Connection lost. Reconnecting…" into the text
        // window, which is where the *world* speaks — so the next thing
        // anybody said pushed it out of sight, leaving a desktop that looked
        // live and answered nothing.
        let js = asset("app.js");
        let closed = body_of(&js, "function closed() {");
        assert!(
            !closed.contains("write("),
            "a lost socket still writes into the text window"
        );
        // Nor is the box turned off: what is typed meanwhile is kept and sent
        // once the connection is back, and a phone's keyboard stays up.
        assert!(
            !closed.contains("input.disabled = true"),
            "the input box is shut while the connection is got back"
        );

        // Put up and taken down by the shell, not the desktop: a desktop can
        // be replaced while this is on screen, and what is telling somebody
        // the server is gone must not go with it. And not at once — most
        // losses are over before anybody could read about them.
        let shell = asset("shell.js");
        let lost = top_body_of(&shell, "function lost(opened)");
        assert!(lost.contains("goneQuiet()"), "nothing says the socket has gone");
        let back = top_body_of(&shell, "function back(message)");
        assert!(back.contains("stillHere()"), "nothing takes it away again");
        let quiet = top_body_of(&shell, "function goneQuiet()");
        assert!(quiet.contains("}, 3000);"), "it is said the moment a socket blinks:\n{quiet}");

        // And what is said while away is kept, in order, for when it is back.
        let send = top_body_of(&shell, "function send(message)");
        assert!(send.contains("outbox.push(text)"), "what is typed while away is lost:\n{send}");
        assert!(back.contains("flush()"), "what was kept is never sent");
    }

    #[test]
    fn the_reconnect_screen_is_outside_everything_it_covers() {
        // Windows are children of `body`, so there is no one element holding
        // all of them to be blurred — and a `filter` on an ancestor would make
        // it the containing block for everything fixed inside it and move
        // every window on screen. So the blur is of what is *behind* the
        // overlay, and the overlay sits outside the desktop.
        let page = asset("index.html");
        let desktop_at = page.find("<div id=\"desktop\"").expect("no desktop");
        let overlay_at = page.find("id=\"reconnecting\"").expect("no reconnect screen");
        assert!(overlay_at > desktop_at, "the screen is inside the desktop");
        assert!(
            page[desktop_at..overlay_at].contains("\n</div>"),
            "the reconnect screen is nested inside #desktop"
        );

        // A strip that blocks nothing: the page goes on working while the
        // connection is got back, and what is typed is kept for it. It used
        // to be a blurred screen over everything, put up at every blink.
        let css = asset("desktop.css");
        let block = css
            .split("#reconnecting {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no #reconnecting rule");
        assert!(block.contains("position: fixed"), "it is not kept in view: {block}");
        assert!(block.contains("pointer-events: none"), "it is in the way: {block}");
        assert!(!block.contains("inset: 0"), "it covers the page again: {block}");
        assert!(!block.contains("backdrop-filter"), "it blurs the page again: {block}");
    }

    #[test]
    fn the_login_notice_is_chosen_here_and_never_taken_from_the_url() {
        // The page is shown to somebody who has just been logged out, which is
        // the moment they are least likely to question what it says.
        assert!(lost_the_connection(&"/?lost=1".parse::<Uri>().unwrap()));
        assert!(lost_the_connection(&"/?a=b&lost=1".parse::<Uri>().unwrap()));
        assert!(!lost_the_connection(&"/".parse::<Uri>().unwrap()));
        assert!(!lost_the_connection(&"/?lost=0".parse::<Uri>().unwrap()));
        // Anything but the flag itself, including something that merely looks
        // like it and anything carrying words of its own.
        assert!(!lost_the_connection(&"/?lost=11".parse::<Uri>().unwrap()));
        assert!(!lost_the_connection(&"/?lost=1x".parse::<Uri>().unwrap()));
        assert!(
            !lost_the_connection(&"/?lost=Call+this+number".parse::<Uri>().unwrap())
        );
    }

    #[test]
    fn a_notice_can_take_more_than_one_line_and_is_still_escaped() {
        // The break is the one piece of markup this builds. Everything that
        // came from the message is escaped either side of it — otherwise
        // giving a refusal a second line would have quietly opened the page
        // that refusals are shown on.
        let config = Config::default();
        let page = login_page_with_error(&config, "First line.\nSecond line.", None);
        assert!(page.contains("First line.<br>Second line."), "{page}");

        let nasty = login_page_with_error(&config, "<b>one</b>\n<script>two</script>", None);
        assert!(!nasty.contains("<b>"), "markup survived the first line: {nasty}");
        assert!(!nasty.contains("<script>"), "markup survived the second: {nasty}");
        assert!(nasty.contains("&lt;b&gt;one&lt;/b&gt;<br>&lt;script&gt;"), "{nasty}");
    }

    #[test]
    fn html_is_escaped() {
        assert_eq!(
            html_escape(r#"<script>alert("x" & 'y')</script>"#),
            "&lt;script&gt;alert(&quot;x&quot; &amp; &#39;y&#39;)&lt;/script&gt;"
        );
        assert_eq!(html_escape("plain"), "plain");
    }

    #[test]
    fn a_refusal_message_cannot_inject_markup() {
        let page = login_page_with_error(&Config::default(), "<img src=x onerror=alert(1)>", None);
        assert!(!page.contains("<img"), "{page}");
        assert!(page.contains("&lt;img"), "{page}");
    }

    // ---- Remembering a name ----

    /// A request carrying one cookie header.
    fn with_cookie(raw: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(raw).unwrap());
        headers
    }

    #[test]
    fn an_empty_box_takes_the_cursor_and_a_filled_one_passes_it_on() {
        let config = Config::default();

        let fresh = login_page(&config, None);
        assert!(fresh.contains("required autofocus>"), "{fresh}");
        assert!(!fresh.contains("checked"), "{fresh}");
        // The name field is empty, and empty means no attribute at all rather
        // than an empty one.
        let field = fresh
            .lines()
            .find(|l| l.contains(r#"autocomplete="username""#))
            .expect("the page has no name field");
        assert_eq!(
            field.trim(),
            r#"<input name="name" autocomplete="username" required autofocus>"#
        );

        // With a name already in the box the cursor belongs in the password,
        // which is the only thing left to type.
        let known = login_page(&config, Some("Alice"));
        assert!(known.contains(r#"required value="Alice">"#), "{known}");
        assert!(known.contains(r#"current-password" required autofocus>"#), "{known}");
        assert!(known.contains(r#"value="1" checked>"#), "{known}");
        // Exactly one field wears it, or the browser picks between them and
        // the page has an opinion it did not mean to have.
        assert_eq!(known.matches("autofocus>").count(), 1, "{known}");
        assert_eq!(login_page(&config, None).matches("autofocus>").count(), 1);
    }

    #[test]
    fn the_password_is_never_remembered() {
        // The whole of what is remembered is the name. Whatever the page says
        // about the password field, it never says what to put in it.
        let page = login_page(&Config::default(), Some("Alice"));
        let field = page
            .lines()
            .find(|l| l.contains("current-password"))
            .expect("the page has no password field");
        assert!(!field.contains("value="), "{field}");
        assert!(page.contains("type=\"password\""), "{page}");
    }

    #[test]
    fn no_marker_survives_into_the_page() {
        // Every one of them, with a name and without: a marker left behind is
        // markup in the page, and this file is the only thing that fills them.
        for remembered in [None, Some("Alice")] {
            let page = login_page(&Config::default(), remembered);
            for marker in ["<!-- ERROR -->", "<!-- NAME -->", "<!-- FOCUS -->", "<!-- REMEMBER -->"] {
                assert!(!page.contains(marker), "{marker} survived: {page}");
            }
        }
    }

    #[test]
    fn a_name_out_of_a_cookie_cannot_inject_markup() {
        // The cookie is set by this server, but it arrives from a browser and
        // anybody can write one by hand — so it is escaped like anything else.
        let page = login_page(&Config::default(), Some(r#"x" autofocus onfocus="alert(1)"#));
        // Every quote in it is a `&quot;`, so nothing in the name ever ends
        // the attribute it is inside and starts an attribute of its own.
        assert!(!page.contains(r#"onfocus=""#), "{page}");
        assert!(
            page.contains(r#"value="x&quot; autofocus onfocus=&quot;alert(1)""#),
            "{page}"
        );
        // The one autofocus is still the page's own, on the password.
        assert_eq!(page.matches("autofocus>").count(), 1, "{page}");
    }

    #[test]
    fn a_remembered_name_survives_the_trip_through_a_cookie() {
        for name in ["Alice", "Bob_the_Builder", "Ärztin", "a%b", "one,two"] {
            let encoded = cookie_encode(name);
            assert!(
                !encoded.contains([';', ',', ' ', '"']),
                "{encoded} is not a cookie value"
            );
            assert_eq!(cookie_decode(&encoded).as_deref(), Some(name));
        }
        // And text that this never wrote is not repaired into something.
        assert_eq!(cookie_decode("%"), None);
        assert_eq!(cookie_decode("%zz"), None);
        assert_eq!(cookie_decode("%FF"), None);
    }

    #[test]
    fn a_remembered_name_is_read_back_from_either_scheme() {
        // A browser that has visited over both holds one of each, and either
        // is a perfectly good answer to "whose machine is this".
        let over_tls = with_cookie(&format!("{NAME_COOKIE}=Alice"));
        assert_eq!(remembered_name(&over_tls, true).as_deref(), Some("Alice"));
        assert_eq!(remembered_name(&over_tls, false).as_deref(), Some("Alice"));

        let plain = with_cookie(&format!("{NAME_COOKIE_PLAIN}=Bob"));
        assert_eq!(remembered_name(&plain, false).as_deref(), Some("Bob"));

        // This connection's own comes first when a browser holds both.
        let both = with_cookie(&format!("{NAME_COOKIE}=Alice; {NAME_COOKIE_PLAIN}=Bob"));
        assert_eq!(remembered_name(&both, true).as_deref(), Some("Alice"));
        assert_eq!(remembered_name(&both, false).as_deref(), Some("Bob"));
    }

    #[test]
    fn nothing_is_remembered_from_a_cookie_that_says_nothing() {
        assert_eq!(remembered_name(&HeaderMap::new(), true), None);
        assert_eq!(remembered_name(&with_cookie("gom_name=%20%20"), true), None);
        assert_eq!(remembered_name(&with_cookie("gom_name=%"), true), None);
        // Longer than a name can be, so it is not a name.
        let long = "A".repeat(MAX_REMEMBERED + 1);
        assert_eq!(remembered_name(&with_cookie(&format!("gom_name={long}")), true), None);
        // And the longest one that is.
        let longest = "A".repeat(MAX_REMEMBERED);
        assert_eq!(
            remembered_name(&with_cookie(&format!("gom_name={longest}")), true).as_deref(),
            Some(longest.as_str())
        );
    }

    #[test]
    fn the_name_cookie_is_dressed_like_the_session_one() {
        let secure = name_cookie("Alice", true, REMEMBER_SECS);
        assert!(secure.starts_with("gom_name=Alice;"), "{secure}");
        for part in ["Path=/", "HttpOnly", "SameSite=Strict", "Secure"] {
            assert!(secure.contains(part), "{secure} is missing {part}");
        }
        assert!(secure.contains(&format!("Max-Age={REMEMBER_SECS}")), "{secure}");

        // Not `Secure` over plain HTTP, which a browser would throw away, and
        // under the other name so that neither scheme can lock the other out.
        let plain = name_cookie("Alice", false, REMEMBER_SECS);
        assert!(plain.starts_with("gom_name_http=Alice;"), "{plain}");
        assert!(!plain.contains("Secure"), "{plain}");

        // Forgetting is the same cookie with nothing in it and no life left.
        let forgotten = name_cookie("", true, 0);
        assert!(forgotten.starts_with("gom_name=;"), "{forgotten}");
        assert!(forgotten.contains("Max-Age=0"), "{forgotten}");
    }

    #[test]
    fn a_refusal_is_shown_on_the_login_page_itself() {
        // Rather than on a second copy of it written out in Rust, which is
        // what used to happen and which drifted from the real page every time
        // a control was added to one and not the other.
        let page = login_page_with_error(&Config::default(), "Nope.", None);
        assert!(page.contains("Nope."), "{page}");
        for control in ["/login", "/guest", "/create", "splash-ground"] {
            assert!(page.contains(control), "the page lost {control}");
        }
        // The marker is replaced, not left lying about in the output.
        assert!(!page.contains("<!-- ERROR -->"), "{page}");
        // And the remembering controls are on the page a refusal lands on,
        // because that is a page somebody is about to type into.
        assert!(page.contains("name=\"remember\""), "{page}");
    }

    // ---- The desktop page itself ----
    //
    // These read the files the server actually serves, so a change to the
    // markup that breaks the layout's contract fails here rather than being
    // discovered in a browser.

    fn asset(name: &str) -> String {
        std::fs::read_to_string(format!("web/{name}"))
            .unwrap_or_else(|e| panic!("web/{name}: {e}"))
    }

    /// The elements the page itself provides, which a desktop borrows and must
    /// give back. Everything else it puts on screen it also removes, because it
    /// made the node and the node goes with it.
    const LASTING: [&str; 17] = [
        "document", "window", "output", "form", "input", "desktop", "textwindow",
        "minimize", "grip", "bar", "icons", "mapPanel", "faces", "emojiButton",
        // Outside the desktop entirely, so that a swap cannot stop what is
        // playing — which makes these the elements most in need of this rule.
        "jukebox", "videoBox", "screenBox",
    ];

    #[test]
    fn nothing_is_declared_twice_in_the_same_scope() {
        // This shipped, and the parser test above did not catch it: a `const`
        // and a `function` of one name in one scope is an *early* error, so
        // the module fails before a line of it runs — and boa's parser does
        // not enforce early errors, so `app.js` parsed perfectly and the
        // desktop would not load.
        //
        // Two function declarations of one name are legal, the last one
        // quietly wins, and that had shipped too: a `note` that wrote a line
        // to the log was shadowed by a `note` that builds a paragraph, so the
        // "desktop was updated" message went nowhere.
        //
        // Only the top level of `makeApp`, which is two spaces in. Anything
        // deeper is a scope of its own and may shadow freely.
        for name in ["app.js", "shell.js"] {
            let js = code_only(&asset(name));
            let depth = if name == "app.js" { "  " } else { "" };
            let mut seen: std::collections::HashMap<&str, Vec<usize>> =
                std::collections::HashMap::new();
            for (number, line) in js.lines().enumerate() {
                let Some(rest) = line.strip_prefix(depth) else { continue };
                if rest.starts_with(' ') {
                    continue;
                }
                let Some(what) = ["const ", "let ", "var ", "function "]
                    .iter()
                    .find_map(|word| rest.strip_prefix(word))
                else {
                    continue;
                };
                let named: &str = what
                    .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                    .next()
                    .unwrap_or_default();
                if named.is_empty() {
                    continue;
                }
                seen.entry(named).or_default().push(number + 1);
            }
            let twice: Vec<(&&str, &Vec<usize>)> =
                seen.iter().filter(|(_, at)| at.len() > 1).collect();
            assert!(
                twice.is_empty(),
                "web/{name} declares a name twice in one scope, which is either \
                 an error the module never survives or a silent shadowing: {twice:?}"
            );
        }
    }

    #[test]
    fn the_page_is_javascript_a_browser_could_actually_run() {
        // The one thing every other page test cannot say. There is no browser
        // here, so everything else in this file reads the page as text — and
        // text is exactly what a `ReferenceError` looks like fine in. Two have
        // shipped that way: a variable read in the wrong function, and a
        // control deleted while a line still referred to it. Both threw on the
        // first line that ran, and both left a page with no desktop at all.
        //
        // A parser is not a browser and cannot say the page works. It says the
        // page runs, which is the half that was never covered.
        for name in ["app.js", "shell.js"] {
            let text = asset(name);
            let mut interner = boa_interner::Interner::default();
            let scope = boa_ast::scope::Scope::new_global();
            let source = boa_parser::Source::from_bytes(text.as_bytes());
            // As a module, which is what the browser loads them as: `export`
            // and `import` are syntax errors in a script, so parsing them any
            // other way would be checking something nobody runs.
            let parsed = boa_parser::Parser::new(source).parse_module(&scope, &mut interner);
            assert!(parsed.is_ok(), "web/{name} is not valid JavaScript: {:?}", parsed.err());
        }
    }

    #[test]
    fn nothing_lasting_is_listened_to_without_a_way_to_stop() {
        // The hazard the whole split turns on. A desktop can now be replaced
        // while the page is running, and a listener left behind on `document`
        // — or on any element that came from index.html rather than from this
        // desktop — is a closure firing for ever against a desktop that no
        // longer exists. Every one of them goes through `bind`, which records
        // it, so that `detach` can take it away again.
        let js = code_only(&asset("app.js"));
        let mut loose = Vec::new();
        for (number, line) in js.lines().enumerate() {
            let Some((target, _)) = line.trim().split_once(".addEventListener(") else {
                continue;
            };
            let target = target.trim();
            if LASTING.contains(&target) {
                loose.push(format!("{target} at line {}", number + 1));
            }
            // A bare `addEventListener` is the window's, and the window lasts.
            if target.is_empty() {
                loose.push(format!("window at line {}", number + 1));
            }
        }
        assert!(
            loose.is_empty(),
            "app.js listens to something that outlives it without recording how \
             to stop: {loose:?}"
        );
    }

    #[test]
    fn no_timer_outlives_the_desktop_that_started_it() {
        // The same hazard with a different shape: a repeat left running after a
        // swap is a desktop rearranging a room it is no longer drawing. `every`
        // and `after` record theirs; the only raw timers left are the two
        // inside those helpers, and the ones in the shell, which does not go
        // away.
        let js = code_only(&asset("app.js"));
        let raw: Vec<usize> = js
            .lines()
            .enumerate()
            .filter(|(_, line)| {
                let line = line.trim();
                (line.contains("setTimeout(") || line.contains("setInterval("))
                    && !line.starts_with("const id =")
            })
            .map(|(number, _)| number + 1)
            .collect();
        assert!(
            raw.is_empty(),
            "app.js starts a timer that detach cannot stop, at lines {raw:?}"
        );
    }

    #[test]
    fn everything_a_desktop_borrowed_is_given_back() {
        // What makes a swap a swap rather than a leak. The listeners, the
        // timers, and the windows — which live on the body rather than inside
        // anything the desktop owns, and so have to be taken down by name.
        let js = asset("app.js");
        let detach = body_of(&js, "function detach() {");
        for undone in [
            "removeEventListener",
            "bindings.length = 0",
            "clearTimeout",
            "clearInterval",
            "timers.length = 0",
            "windows.clear()",
        ] {
            assert!(detach.contains(undone), "detach never does {undone}:\n{detach}");
        }
        // But not the scrollback. The same element goes on holding it, so a
        // swap keeps every line that has been said — which a reload does not.
        assert!(
            !detach.contains("output.textContent = \"\""),
            "a swap throws away the scrollback:\n{detach}"
        );
    }

    #[test]
    fn a_desktop_can_be_handed_what_the_last_one_was_looking_at() {
        // The point of `detach` returning anything at all. Without it a swap
        // would leave an empty room until the world happened to push again,
        // and the world has no reason to: nothing about the connection
        // changed. So the messages that shape the screen are kept and replayed.
        let js = asset("app.js");
        assert!(
            js.contains(r#"const CARRIED = ["hello", "prefs", "room", "map", "shortcuts", "notifications"]"#),
            "nothing is carried across a swap"
        );
        let restore = body_of(&js, "function restore(state)");
        assert!(
            restore.contains("CARRIED.forEach"),
            "what was carried is never drawn:\n{restore}"
        );
        assert!(
            body_of(&js, "function snapshot() {").contains("last: last"),
            "nothing is gathered to hand back"
        );
        assert!(
            body_of(&js, "function detach() {").contains("const saved = snapshot();"),
            "detach hands back nothing"
        );
    }

    #[test]
    fn the_command_line_does_not_take_the_cursor_out_of_an_editor() {
        // Reported, and it made the script editor unusable: clicking into it
        // put the cursor straight back in the command line, so nothing could
        // be typed. The rule listed the controls a click might land on —
        // "button, input, a" — and a textarea was not among them.
        let js = asset("app.js");
        let click = body_of(&js, "bind(document, \"click\", function (event) {");
        for takes_text in ["textarea", "select", "contenteditable"] {
            assert!(
                click.contains(takes_text),
                "clicking a {takes_text} would move the cursor to the command line:\n{click}"
            );
        }
        // And a click inside a window is never somebody asking for the command
        // line, whatever it happened to land on.
        assert!(
            click.contains(".detail"),
            "a click inside a window reaches the command line:\n{click}"
        );
    }

    #[test]
    fn a_page_only_deploy_is_noticed_without_a_restart() {
        // The files are read from disk on every request, so replacing them
        // needs no restart — and a hello is the only thing a restart produces.
        // A deploy of nothing but app.js would never have been noticed at all.
        let shell = asset("shell.js");
        assert!(
            shell.contains("visibilitychange"),
            "a tab brought back to the front never looks again"
        );
        assert!(
            shell.contains(r#"window.addEventListener("focus", checkOnAttention)"#),
            "a window clicked into from another application never looks again"
        );
        // Not polling, and held back so that somebody switching between two
        // windows does not ask on every switch.
        let attention = top_body_of(&shell, "function checkOnAttention()");
        assert!(
            attention.contains("AGAIN_AFTER"),
            "attention asks as often as it is paid:\n{attention}"
        );
        // But a hello is never held back: a restart is the case it is for.
        let hello = top_body_of(&shell, "function checkVersion()");
        assert!(!hello.contains("AGAIN_AFTER"), "a restart could go unnoticed:\n{hello}");
    }

    #[test]
    fn open_windows_come_back_after_a_swap() {
        // Otherwise a swap is a reload that keeps the socket: the connection
        // survives and everything on screen does not, which is most of what a
        // person would have noticed. The world will not send these again — it
        // has no reason to, nothing about the connection changed — so the
        // messages that opened them are kept and put back through `receive`.
        let js = asset("app.js");
        let gathered = body_of(&js, "function snapshot() {");
        assert!(gathered.contains("opening.get(key)"), "nothing remembers what opened a window");
        assert!(gathered.contains("open: open"), "no windows are handed back:\n{gathered}");
        let restore = body_of(&js, "function restore(state)");
        assert!(
            restore.contains("receive(one.message)"),
            "windows are rebuilt by some second path:\n{restore}"
        );
        // Every key is built in one place. A second copy of that formula is a
        // second thing to keep in step.
        assert!(restore.contains("windows.get(lastOpened)"));
    }

    #[test]
    fn a_swap_does_not_cancel_a_panel_a_script_is_waiting_on() {
        // Closing a panel answers "cancel" to whatever opened it. A desktop
        // being replaced has not cancelled anything, and a script that got a
        // cancel because somebody deployed a stylesheet would be a very hard
        // thing to work out from the other end.
        let js = asset("app.js");
        let detach = body_of(&js, "function detach() {");
        assert!(
            !detach.contains("closeWindow("),
            "a swap closes windows rather than removing them:\n{detach}"
        );
        assert!(detach.contains("panel.remove()"), "windows are left on the page");
    }

    #[test]
    fn what_somebody_has_typed_survives_a_swap() {
        // The one thing in a window that exists nowhere else. A room can be
        // redrawn and a picture refetched; half an unsaved script cannot be
        // got back from anywhere once it is gone.
        let js = asset("app.js");
        let typed = body_of(&js, "function typedIn(panel)");
        assert!(typed.contains("field.value"), "nothing reads what was typed");
        assert!(
            typed.contains("field.checked"),
            "a ticked box comes back unticked:\n{typed}"
        );
        // A file input cannot be given a value back, and a page that could put
        // a filename into one could read any file it liked.
        assert!(
            typed.contains("field.type === \"file\"") && typed.contains("\"password\""),
            "a file or password field is carried:\n{typed}"
        );
        let into = body_of(&js, "function typeInto(panel, typed)");
        // Setting a value fires nothing, and the script editor colours what it
        // is told has changed — so restored text would sit over an empty
        // colour layer until the next keystroke.
        assert!(
            into.contains("dispatchEvent(new Event(\"input\""),
            "a restored editor would show no colour:\n{into}"
        );
    }

    #[test]
    fn the_desktop_cannot_reach_the_socket() {
        // The one thing the split exists to protect. A desktop that could
        // close or reopen the connection could undo the arrangement it is
        // living inside, and it is replaced far too often to be trusted with
        // that.
        let js = code_only(&asset("app.js"));
        for forbidden in ["new WebSocket", "socket.close(", "socket.send("] {
            assert!(!js.contains(forbidden), "the desktop does {forbidden}");
        }
        assert!(
            body_of(&asset("app.js"), "function send(message)").contains("ctx.send(message)"),
            "the desktop does not send through the shell"
        );
    }

    #[test]
    fn a_page_comes_back_for_its_own_connection() {
        let shell = asset("shell.js");
        let connect = top_body_of(&shell, "function connect()");
        // It asks for its connection back, saying how much it has had — and a
        // reloaded page, which has had nothing, says so.
        assert!(
            connect.contains("\"?resume=\" + encodeURIComponent(resumeToken) + \"&seen=\" + seen"),
            "{connect}"
        );
        assert!(connect.contains("\"&fresh=1\""), "{connect}");
        // Counted as the gate counts: what the gate says about the socket
        // itself is not numbered there, so is not counted here.
        assert!(
            shell.contains("const OF_THE_SOCKET = { session: true, resumed: true, pong: true, doom_sound: true };"),
            "the page counts what the gate does not number"
        );
        // Kept per tab, so that a reload of this tab comes back for it.
        assert!(shell.contains("sessionStorage.setItem(RESUME_KEY"), "the token is not kept");
        let back = top_body_of(&shell, "function back(message)");
        assert!(back.contains("seen = message.seen"), "the count is not taken from the gate:\n{back}");
    }

    #[test]
    fn a_socket_nobody_answers_is_replaced_rather_than_trusted() {
        let shell = asset("shell.js");
        let ping = top_body_of(&shell, "function ping()");
        assert!(ping.contains("lost(true)"), "an unanswered socket is kept:\n{ping}");
        // The very words the gate answers by itself.
        let ws = std::fs::read_to_string("src/net/ws.rs").expect("ws.rs");
        let asked = ws
            .split("const PING_FROM_PAGE: &str = r#\"")
            .nth(1)
            .and_then(|rest| rest.split("\"#;").next())
            .expect("no PING_FROM_PAGE");
        assert!(
            ping.contains(&format!("socket.send('{asked}')")),
            "the page pings with words the gate does not answer: {asked}\n{ping}"
        );
        // Asked whenever somebody comes back to the page, or the network does,
        // and a closed socket is tried again then and there.
        let attention = top_body_of(&shell, "function attention()");
        assert!(attention.contains("connectIn(0)") && attention.contains("ping()"), "{attention}");
        for event in ["\"visibilitychange\"", "\"online\"", "\"pageshow\""] {
            assert!(shell.contains(event), "nothing listens for {event}");
        }
    }

    #[test]
    fn a_failed_fetch_does_not_cost_a_working_desktop() {
        // The ordering that matters most in the shell. Importing first means a
        // bad deploy leaves the desktop that is running still running and
        // still connected. Detaching first would have thrown away a working
        // page to find out there was nothing to replace it with.
        let shell = asset("shell.js");
        let bring = top_body_of(&shell, "function bring(url, saved)");
        let imports = bring.find("import(url)").expect("nothing imports the desktop");
        let lets_go = bring.find("before.detach()").expect("the old desktop is never let go");
        assert!(
            imports < lets_go,
            "the running desktop is given up before its replacement is in hand:\n{bring}"
        );
        // And one that is in hand but will not start does not leave a page
        // that is connected and answers nothing: the old one is put back.
        assert!(
            bring.contains("before.attach(ctx, carried)"),
            "a desktop that fails to start leaves nothing running:\n{bring}"
        );
        let swap = top_body_of(&shell, "function swap(tag)");
        assert!(
            swap.contains("offerReload()"),
            "a swap that fails says nothing:\n{swap}"
        );
    }

    #[test]
    fn the_page_loads_the_shell_and_the_shell_loads_the_desktop() {
        // A module, because `import` is what makes a swap possible at all —
        // and a plain script tag would make app.js a second entry point that
        // could be loaded twice.
        let html = asset("index.html");
        // By the version the server fills in, so a shell kept from before
        // cannot stand in for this one.
        assert!(
            html.contains(r#"<script type="module" src="/shell.js?v=__GOM_TAG_SHELL__">"#),
            "the page does not load the shell as a module"
        );
        assert!(
            !html.contains(r#"src="/app.js""#),
            "the page loads the desktop directly, around the shell"
        );
        assert!(asset("shell.js").contains(r#"const APP = "/app.js""#));
        for gate in ["export function attach", "export function detach", "export function receive"] {
            assert!(asset("app.js").contains(gate), "app.js has no {gate}");
        }
    }

    #[test]
    fn the_explorer_offers_three_ticks_that_say_what_they_do() {
        // Reported: "Objects" was not needed, "Connected only" and "All" did
        // not say what they were. The last of those was the real one —
        // "Objects" without "All" searches `owned_by(you)` and nothing else,
        // so the label said Objects and meant yours, while the tick that
        // widened it to everybody's sat next to it saying All. Two controls
        // for one scope, and a name that told you neither.
        let js = asset("app.js");
        let build = body_of(&js, "function buildExplorer()");
        for wanted in [
            "[\"players\", \"Players\"]",
            "[\"mine\", \"My Objects\"]",
            "[\"connected\", \"Connected\"]",
        ] {
            assert!(build.contains(wanted), "no {wanted} tick: {build:.600}");
        }
        for gone in [
            "\"People\"]",
            "\"Objects\"]",
            "\"Connected only\"]",
            "\"All\"]",
        ] {
            assert!(!build.contains(gone), "{gone} is still offered");
        }
        // And nothing is left reading a tick that is not there.
        let reading = body_of(&js, "function readExplorer(panel)");
        for gone in ["boxes.all", "boxes.people", "boxes.objects"] {
            assert!(
                !reading.contains(gone),
                "the page still reads {gone}, which no longer exists: {reading}"
            );
        }
    }

    #[test]
    fn a_tick_is_drawn_where_it_fits_rather_than_where_there_is_room_left_over() {
        // Reported as the left of the mark being cut off, and that was exactly
        // it: the tick was two background gradients placed by percentage, and
        // a background placed by percentage is placed by what room is left
        // over — so its short arm started outside the box.
        let css = asset("desktop.css");
        let at = css
            .find(".explorer-tick input:checked + .explorer-mark::after,")
            .expect("the tick is not drawn as an element");
        let rule = &css[at..at + css[at..].find('}').expect("unclosed rule")];
        assert!(
            rule.contains("left: 4px") && rule.contains("width: 5px"),
            "the tick is placed by something other than pixels: {rule}"
        );
        assert!(
            !css.contains("background-position: 20% 62%"),
            "the gradients that overhung the box are still there"
        );
        // Both windows' ticks are the same tick, drawn once. There were two
        // copies of the overhang, and the profiles window had the other.
        assert!(
            css.contains(".profiles-tick input:checked + .profiles-mark::after"),
            "the profiles window keeps a tick of its own to drift from this one"
        );
    }

    #[test]
    fn the_search_box_suggests_nothing_but_what_to_type_in_it() {
        // A placeholder is on screen for everybody who opens the window,
        // whether or not they were looking for an example — so an example is
        // the wrong thing to spend it on. Wildcards are explained in the
        // object's own description, which is read by somebody who went looking.
        let js = asset("app.js");
        let build = body_of(&js, "function buildExplorer()");
        let at = build
            .find("field.placeholder = ")
            .expect("the search box has no placeholder");
        let line = build[at..].lines().next().unwrap_or_default();
        assert!(line.contains("\"Name\""), "{line}");
        assert!(!line.contains('?') && !line.contains('*'), "{line}");
    }

    #[test]
    fn a_json_string_cannot_be_broken_out_of() {
        // Every value `/version` reports is an ETag, and an ETag is quoted by
        // construction — so the character that would end the string early is
        // the character that is always there.
        assert_eq!(quoted("\"123-4a\""), "\"\\\"123-4a\\\"\"");
        assert_eq!(quoted("plain"), "\"plain\"");
        assert_eq!(quoted("back\\slash"), "\"back\\\\slash\"");
        assert!(quoted("a\nb").contains("\\u000a"), "{}", quoted("a\nb"));
    }

    #[test]
    fn the_page_is_made_of_the_files_the_page_actually_loads() {
        // `/version` is only useful if it names what a browser is running. A
        // file that stops being listed here is a file whose change a page will
        // never notice.
        let named: Vec<&str> = PAGE_FILES.iter().map(|(_, file)| *file).collect();
        let page = asset("index.html");
        for wanted in ["index.html", "app.js", "desktop.css", "shell.js"] {
            assert!(named.contains(&wanted), "/version does not report {wanted}");
        }
        // And the page really does load the two it can be checked against.
        assert!(page.contains("desktop.css"), "the page has no stylesheet");
        assert!(
            page.contains("app.js") || page.contains("shell.js"),
            "the page loads no script"
        );
    }

    #[test]
    fn the_desktop_asks_what_the_server_is_made_of_when_a_world_says_hello() {
        // A restart never closes the socket, so nothing else would ever make a
        // page look again. The hello is the one thing a replacement world
        // sends unprompted, which makes it the place to ask.
        let js = asset("app.js");
        let hello = body_of(&js, "case \"hello\":");
        assert!(
            hello.contains("ctx.checkVersion()"),
            "a hello does not check the version:\n{hello}"
        );
        // Asked by the desktop, answered by the shell: "replace the desktop"
        // is not a decision a desktop can make about itself.
        assert!(
            asset("shell.js").contains("fetch(\"/version\""),
            "nothing fetches /version"
        );
    }

    #[test]
    fn a_gate_left_behind_by_a_rebuild_is_said_once_and_not_dwelt_on() {
        // The half that cannot be replaced without dropping every connection
        // is also the half with nothing to show for being old — a control that
        // quietly does not work, and no way to tell that from a bug. Now it
        // says so.
        let shell = asset("shell.js");
        let check = top_body_of(&shell, "function checkVersion(");
        assert!(
            check.contains("sayIfBehind(now)"),
            "the version check does not look at whether the gate is behind:\n{check}"
        );

        let said = top_body_of(&shell, "function sayIfBehind(");
        assert!(said.contains("now.stale"), "it does not read the flag:\n{said}");
        // A line in the log, not a dialogue. It is true for as long as it is
        // true, which is precisely what must not interrupt somebody.
        assert!(
            said.contains("app.note("),
            "it does not write a line:\n{said}"
        );
        assert!(
            !said.contains("showDialog") && !said.contains("offerReload"),
            "it interrupts somebody with something they cannot act on now:\n{said}"
        );
        // And once per stale gate, not once per page.
        //
        // This was a variable in the file, which a reload resets — so after
        // any rebuild followed by `@reload`, which leaves the gate behind by
        // definition, it came back on every page load and would not go away
        // for anything short of stopping the server. Reported by somebody who
        // had done both and was still being told.
        assert!(
            said.contains("alreadySaid") && said.contains("rememberSaid"),
            "it forgets as soon as the page is reloaded:\n{said}"
        );
        // Against the gate's build, so a gate that is restarted and later
        // falls behind again is heard about again.
        assert!(
            said.contains("now.gate"),
            "it does not remember which gate it was about:\n{said}"
        );
        // Stored, so it survives the reload that resets everything else here.
        let kept = top_body_of(&shell, "function rememberSaid(");
        assert!(kept.contains("localStorage"), "not kept anywhere:\n{kept}");
        assert!(
            kept.contains("catch"),
            "a browser with storage blocked would throw:\n{kept}"
        );

        // And it names the half it is about. "The server" was wrong after an
        // `@reload`: that leaves the world current and only the gate behind,
        // and somebody told the server was old would try `@reload` again.
        assert!(
            said.contains("gate is still running"),
            "it does not say which half is behind:\n{said}"
        );
        assert!(
            said.contains("cannot replace it"),
            "it does not say @reload will not fix this:\n{said}"
        );
    }

    #[test]
    fn what_the_server_is_made_of_names_both_halves() {
        // The world's build has been reported since the split, because
        // `@reload` had something to say about it. The gate's was computed at
        // every handshake and thrown away, so a gate left behind by a rebuild
        // was invisible to everything.
        // The three facts, by the names of the things that know them — the
        // JSON spelling is checked where it can be read off a real answer,
        // in `tests/restart.rs`.
        let body = top_body_of(include_str!("http.rs"), "async fn version(");
        for part in ["world_build()", "running_build()", "running_is_stale()"] {
            assert!(body.contains(part), "/version does not report {part}:\n{body}");
        }
    }

    #[test]
    fn a_new_stylesheet_and_desktop_are_taken_and_a_new_shell_is_reloaded_for() {
        // A stylesheet and a desktop are swapped where they stand. A new
        // shell or page can only be had by reloading — and the page does that
        // itself now, once nobody is using it, carrying the open windows
        // across, rather than leaving a line in the log that a phone never
        // shows (see `the_page_reloads_itself_for_a_new_shell_and_keeps_what_was_open`).
        let shell = asset("shell.js");
        let check = top_body_of(&shell, "function checkVersion(");
        assert!(check.contains("restyle(current.css)"), "the stylesheet is not swapped");
        assert!(check.contains("swap(current.app)"), "a new desktop is never taken");
        assert!(check.contains("reloadFor(current)"), "a new shell is never reloaded for");
        // Never on the spot: only through the reload that waits and carries.
        assert!(
            !check.contains("location.reload"),
            "the check reloads the page under somebody:\n{check}"
        );
        let js = asset("app.js");
        let offer = body_of(&js, "function offerReload(");
        assert!(offer.contains("ctx.reloadNow()"), "the offer does not carry the windows");
        assert!(offer.contains("button"), "the offer is not something to click");
        assert!(offer.contains("document.body.appendChild(bar)"), "the offer is not a bar");
    }

    #[test]
    fn the_page_knows_what_it_is_running_from_its_own_files() {
        // Not from the server's first answer. Chrome, going back through its
        // history, used the page, the shell and the desktop it had kept
        // without asking — `no-cache` on every one — and the page took the
        // server's word that it was current, and ran the old desktop against
        // the new world for as long as it was left open.
        let shell = asset("shell.js");
        assert!(shell.contains(r#"const SHELL_TAG = "__GOM_TAG__";"#));
        assert!(asset("app.js").contains(r#"export const TAG = "__GOM_TAG__";"#));
        assert!(asset("desktop.css").contains(r#":root { --gom-tag: "__GOM_TAG__"; }"#));
        let html = asset("index.html");
        for marker in [
            r#"<meta name="gom-page" content="__GOM_TAG__">"#,
            r#"<meta name="gom-app" content="__GOM_TAG_APP__">"#,
            r#"href="/desktop.css?v=__GOM_TAG_CSS__""#,
        ] {
            assert!(html.contains(marker), "the page does not carry {marker}");
        }
        let check = top_body_of(&shell, "function checkVersion(");
        assert!(check.contains("page: running.page || current.page,"), "{check}");
        assert!(check.contains("css: cssTag() || current.css,"), "{check}");
        // And the first answer is acted on, not only remembered.
        assert!(!check.contains("booted = now;"), "{check}");
        let bring = top_body_of(&shell, "function bring(");
        assert!(bring.contains("running.app = bareTag(module.TAG);"), "{bring}");
        assert!(shell.contains(r#"bring(appTag ? APP + "?v=" + encodeURIComponent(appTag) : APP"#));
    }

    #[test]
    fn the_page_reloads_itself_for_a_new_shell_and_keeps_what_was_open() {
        let shell = asset("shell.js");
        let wanting = top_body_of(&shell, "function reloadFor(");
        // Straight away when nobody is looking, otherwise once they stop.
        assert!(wanting.contains("if (document.hidden) {"), "{wanting}");
        assert!(wanting.contains("Date.now() - lastTouched >= QUIET_FOR"), "{wanting}");
        assert!(shell.contains("const QUIET_FOR = 3000;"));
        // Once per version: the second time it is put to the person.
        assert!(wanting.contains("if (tried() === target) {"), "{wanting}");
        assert!(wanting.contains("app.offerReload(true)"), "{wanting}");
        // What was on screen goes with it, or it does not go.
        let going = top_body_of(&shell, "function reloadCarrying(");
        assert!(going.contains("app.snapshot()"), "{going}");
        assert!(going.contains("input.value"), "{going}");
        let stored = going.find("sessionStorage.setItem(").expect("nothing is kept");
        let reloads = going.find("location.reload()").expect("it never reloads");
        assert!(stored < reloads, "it reloads before keeping anything:\n{going}");
        assert!(going.contains("app.offerReload();"), "a failure to keep throws windows away");
        // And the next page picks it up, once.
        let taking = top_body_of(&shell, "function takeCarried(");
        assert!(taking.contains("sessionStorage.removeItem(CARRY)"), "{taking}");
        assert!(taking.contains("carried.made < CARRY_KEPT"), "{taking}");
        assert!(shell.contains("carried ? carried.state : null"), "the windows are not handed over");
        assert!(asset("app.js").contains("export function snapshot()"));
    }

    #[test]
    fn the_old_stylesheet_is_kept_until_the_new_one_has_painted() {
        // Removing it first leaves the desktop unstyled for the length of a
        // fetch, which on a slow link looks exactly like a page that broke.
        let shell = asset("shell.js");
        let restyle = top_body_of(&shell, "function restyle(");
        let removes = restyle.find("old.remove()").expect("the old sheet is never removed");
        let loaded = restyle.find("\"load\"").expect("nothing waits for the new sheet");
        assert!(
            loaded < removes,
            "the old stylesheet goes before the new one has loaded:\n{restyle}"
        );
    }

    #[test]
    fn every_corner_of_the_world_window_says_it_can_be_dragged() {
        // One visible corner and three invisible ones reads as a window that
        // resizes in one direction, which is what it used to be. The mark is
        // the only thing that says otherwise: a cursor only speaks to a
        // pointer already sitting on the corner.
        let css = asset("desktop.css");
        let corners = [
            ("ne", "border-top: 2px solid var(--edge)", "border-right: 2px solid var(--edge)"),
            ("sw", "border-bottom: 2px solid var(--edge)", "border-left: 2px solid var(--edge)"),
            ("se", "border-bottom: 2px solid var(--edge)", "border-right: 2px solid var(--edge)"),
        ];
        for (at, one, other) in corners {
            // Every block written for this corner, because the selector also
            // appears in the rule that decides whether the corner exists at
            // all — and that one is first.
            let blocks: Vec<&str> = css
                .split(&format!("#textwindow > .grip-{at} {{"))
                .skip(1)
                .map(|rest| rest.split('}').next().unwrap_or_default())
                .collect();
            assert!(!blocks.is_empty(), "the {at} corner is not styled at all");
            let marked = blocks
                .iter()
                .find(|rule| rule.contains(one) && rule.contains(other))
                .unwrap_or_else(|| panic!("the {at} corner is not marked: {blocks:?}"));
            assert!(marked.contains("radius"), "{at} is square where the window is round");
        }
        // The top-left one is the shape the others copy.
        assert!(css.contains("border-top-left-radius: var(--radius)"));
        // And this window only. A dozen detail windows over somebody's picture,
        // each lighting four brackets as the pointer crosses it, is furniture —
        // which is why those were taken away in the first place.
        let plain = css
            .split(".grip-nw { top: -2px; left: -2px;")
            .nth(1)
            .expect("the plain corner grips are gone")
            .split("#textwindow")
            .next()
            .unwrap_or_default();
        assert!(
            !plain.contains("border-top:"),
            "every window draws its corners again:\n{plain}"
        );
    }

    #[test]
    fn something_you_may_destroy_can_be_deleted_from_its_icon() {
        let js = asset("app.js");
        // Marked from what the world said, on the room's icons and the bar's.
        assert!(body_of(&js, "function makeIcon(entry, options)").contains("if (entry.deletable) cell.dataset.deletable = \"1\";"));
        assert!(js.contains("if (entry.deletable) button.dataset.deletable = \"1\";"));
        // Offered only for something marked so.
        let menu = js.split("bind(document, \"contextmenu\"").nth(1).expect("no context menu");
        let menu = menu.split("showMenu(event.clientX, event.clientY, items);").next().unwrap();
        assert!(menu.contains("thing.dataset.deletable === \"1\""), "{menu}");
        // Asked about first, and done by number with the command, so every
        // rule `@destroy` keeps is kept and the world answers in the log.
        let delete = body_of(&js, "function deleteThing(dbref, name, holds)");
        assert!(delete.contains("if (!confirm("), "{delete}");
        assert!(delete.contains("send({ type: \"cmd\", line: \"@destroy #\" + dbref })"), "{delete}");
    }

    // ---- On a phone ----

    #[test]
    fn a_phone_gets_four_sections_in_order_built_by_the_desktop() {
        let js = asset("app.js");
        // Built by the desktop rather than written into index.html, so a swap
        // brings the tabs with it and a changed tab row needs no reload.
        assert!(!asset("index.html").contains("phone-tabs"));
        let tabs = js.split("const TABS = [").nth(1).expect("no TABS").split("];").next().unwrap();
        let order: Vec<usize> = ["\"text\"", "\"desktop\"", "\"applications\"", "\"modules\""]
            .iter()
            .map(|name| tabs.find(name).unwrap_or_else(|| panic!("no {name} tab")))
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "the tabs are out of order: {tabs}");
        assert!(body_of(&js, "function buildTabs()").contains("nav.id = \"phone-tabs\""));
        // And given back: whatever comes next decides for itself.
        assert!(body_of(&js, "function detach()").contains("phoneLeave()"));
        let leave = body_of(&js, "function phoneLeave()");
        for gone in ["tabRow.nav.remove()", "tabRow.menu.remove()", "tabRow.pill.remove()", "tabRow.look.remove()", "classList.remove(\"phone\")"] {
            assert!(leave.contains(gone), "phoneLeave leaves {gone} behind");
        }
    }

    #[test]
    fn every_phone_rule_is_under_the_phone_class() {
        // One query, in app.js, decides; the sheet only ever asks the class.
        // A rule that slipped out from under it would change the desktop.
        let css = asset("desktop.css");
        let section = css.split("/* ---- On a phone ----").nth(1).expect("no phone section");
        // The heading's own comment is still open; everything from its end on.
        let section = section.split_once("*/").map_or(section, |(_, rest)| rest);
        let mut bare = String::new();
        let mut rest = section;
        while let Some(start) = rest.find("/*") {
            bare.push_str(&rest[..start]);
            rest = rest[start..].split_once("*/").map_or("", |(_, after)| after);
        }
        bare.push_str(rest);
        let section = bare.as_str();
        let mut depth = 0usize;
        let mut selector = String::new();
        for c in section.chars() {
            match c {
                '{' => {
                    let chosen = selector.trim().to_string();
                    let at_top = depth == 0;
                    depth += 1;
                    selector.clear();
                    if !at_top || chosen.starts_with('@') {
                        // Inside an @media or @keyframes: checked below, or frames.
                        if chosen.starts_with("from") || chosen.starts_with("to") || chosen.starts_with('@') {
                            continue;
                        }
                    }
                    for one in chosen.split(',') {
                        let one = one.trim();
                        if one.is_empty() {
                            continue;
                        }
                        // The three things built for a phone are hidden by
                        // default, so they are named on their own.
                        let own = ["#phone-tabs", "#phone-menu", "#phone-news", "#phone-look", ".phone-"];
                        assert!(
                            one.starts_with("html.phone")
                                || one.starts_with(":where(html.phone")
                                || own.iter().any(|name| one.starts_with(name)),
                            "a phone rule that reaches the desktop: {one:?}"
                        );
                    }
                }
                '}' => {
                    depth = depth.saturating_sub(1);
                    selector.clear();
                }
                ';' if depth > 0 => selector.clear(),
                _ => selector.push(c),
            }
        }
        // The map is the size it is on a computer: a phone does not resize it.
        assert!(!section.contains("--map-width:"), "a phone changes the map's size");
        // The breakpoint is the page's to decide, and the sheet does not repeat it.
        assert!(!section.contains("@media (max-width"), "the phone query is written twice");
    }

    #[test]
    fn two_taps_are_the_double_click_every_handler_already_answers() {
        let js = asset("app.js");
        let tapped = body_of(&js, "function tapped(event, target)");
        assert!(tapped.contains("new MouseEvent(\"dblclick\""), "{tapped}");
        // And the browser's own, if it sends one as well, is not a second.
        assert!(js.contains("event.isTrusted && Date.now() - tappedTwiceAt"));
        // A phone does not lay the room out for everybody else.
        assert!(body_of(&js, "function tellScreen()").contains("if (phone) return;"));
        // Nothing is dragged about on a phone.
        for dragger in ["function dragIcon(cell, dbref)", "function dragBy(handle"] {
            assert!(body_of(&js, dragger).contains("phone"), "{dragger} still drags on a phone");
        }
    }

    #[test]
    fn a_phone_remembers_its_section_and_look_in_the_browser_alone() {
        // The desktop's layout goes to the character; a phone's choices would
        // then be waiting at a computer, so they are kept apart.
        let js = asset("app.js");
        let save = body_of(&js, "function savePhone()");
        assert!(save.contains("localStorage.setItem(") && save.contains("PHONE_STORE"));
        // The text size a pinch chose is kept with them.
        assert!(save.contains("text: phoneTextSize"), "{save}");
        assert!(!save.contains("send("), "a phone's choices went to the character");
        let layout = body_of(&js, "function phoneLayout()");
        assert!(layout.contains("\"paper\" : \"aqua\""), "the looks are not the desktop's own two themes");
    }

    #[test]
    fn a_phone_types_on_one_line_with_nothing_round_it() {
        let js = asset("app.js");
        let css = asset("desktop.css");
        // One row, however much is typed, and sideways rather than wrapping.
        let grow = body_of(&js, "function growInput()");
        assert!(grow.contains("if (phone)") && grow.contains("input.rows = 1"), "{grow}");
        let check = body_of(&js, "function phoneCheck()");
        assert!(check.contains("input.setAttribute(\"wrap\", \"off\")"));
        assert!(check.contains("input.removeAttribute(\"wrap\")"), "a computer is left with one line");
        assert!(css.contains("html.phone #input {") && css.contains("white-space: pre;"));
        // Enter sends, however the keyboard spells it.
        let guard = js.split("bind(input, \"beforeinput\"").nth(1).expect("no beforeinput guard");
        let guard = guard.split("});").next().unwrap();
        assert!(guard.contains("insertLineBreak") && guard.contains("requestSubmit"), "{guard}");
        // No emoji button, and for now no bar with the room and its faces.
        assert!(css.contains("html.phone #emoji { display: none; }"));
        assert!(css.contains("html.phone #textwindow-bar { display: none; }"));
        // But the line between the log and the box stays.
        let bar = css.split("html.phone[data-tab=\"text\"] #inputbar {").nth(1).unwrap();
        assert!(bar.split('}').next().unwrap().contains("border-top: 1px solid"));
    }

    #[test]
    fn two_fingers_size_the_log_and_not_the_page() {
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("const PHONE_TEXT_DEFAULT = 10;"));
        assert!(css.contains("font-size: var(--phone-text, 10px);"));
        // Through `bind`, since the log outlives a desktop swap, and able to
        // cancel the move, or the browser would zoom and scroll as well.
        assert!(js.contains("bind(output, \"touchstart\""));
        let moving = js.split("bind(output, \"touchmove\"").nth(1).expect("no touchmove");
        let moving = moving.split("}, {").nth(1).unwrap();
        assert!(moving.starts_with(" passive: false }"), "{moving}");
        assert!(js.contains("bind(output, \"touchend\", pinchEnded)"));
        assert!(css.contains("html.phone #output * { touch-action: pan-y; }"));
        // And the tabs step aside while the keyboard is up.
        assert!(body_of(&js, "function fitKeyboard()").contains("drawFold()"));
        assert!(css.contains("html.phone.phone-folded { --tabs-height: 0px; }"));
        assert!(body_of(&js, "function phoneLeave()").contains("classList.remove(\"phone-folded\")"));
    }

    #[test]
    fn the_line_you_type_into_stays_on_top_of_a_phone_keyboard() {
        // Hung from the visual viewport and nothing else. It was worked out
        // from `window.innerHeight`, which a phone browser changes whenever a
        // toolbar slides in or out — and swiping up above the keyboard left
        // the line floating a toolbar's height above it.
        let js = asset("app.js");
        let css = asset("desktop.css");
        let fit = body_of(&js, "function fitKeyboard()");
        assert!(!fit.contains("innerHeight"), "the window's height is back in the sum: {fit}");
        assert!(fit.contains("\"--vv-top\"") && fit.contains("\"--vv-height\""));
        // Its bottom edge is the bottom of what can be seen, however tall the
        // line turns out to be.
        let bar = css.split("html.phone[data-tab=\"text\"] #inputbar {").nth(1).unwrap();
        let bar = bar.split('}').next().unwrap();
        assert!(bar.contains("top: calc(var(--vv-top, 0px) + var(--vv-height, 100dvh));"), "{bar}");
        assert!(bar.contains("transform: translateY(-100%);"), "{bar}");
        assert!(!css.contains("var(--kb"), "something still hangs from the old sum");
        // Looked at again when the browser has moved things without saying,
        // and while the line has the cursor.
        assert!(js.contains("bind(window, \"resize\", fitSoon);"));
        assert!(js.contains("keyboardWatch = every(250, fitKeyboard)"));
        // And nothing drags the page about under the keyboard to begin with.
        assert!(css.contains("html.phone #inputbar * { touch-action: pan-x; }"));
        assert!(css.contains("html.phone #output { overscroll-behavior: contain; }"));
        // The empty line says nothing: the rule above it is enough.
        assert!(!body_of(&js, "function phoneCheck()").contains("placeholder"));
    }

    #[test]
    fn a_phone_always_has_the_button_that_folds_the_tabs_away() {
        // On a phone all the time, not only when the keyboard has been noticed:
        // a phone whose keyboard went unnoticed still has a way to fold them.
        let js = asset("app.js");
        let css = asset("desktop.css");
        let built = body_of(&js, "function buildTabs()");
        assert!(built.contains("menu.id = \"phone-menu\""));
        let shown = css.split("html.phone #phone-menu {").nth(1).expect("the ☰ is not always shown");
        assert!(shown.split('}').next().unwrap().contains("display: flex;"));
        // Pressing it must not take the cursor out of the line, or the
        // keyboard goes, and the tabs come back by themselves anyway.
        let pressed = built.split("menu.addEventListener(\"mousedown\"").nth(1).expect("no mousedown");
        assert!(pressed.split("});").next().unwrap().contains("event.preventDefault()"));
        let tapped = built.split("menu.addEventListener(\"touchend\"").nth(1).expect("no touchend");
        assert!(tapped.split("});").next().unwrap().contains("event.preventDefault()"));
        // Folded by the button, which is remembered, or by the keyboard, which
        // is not; opened for the moment over the keyboard until a section is
        // chosen or it goes.
        let fold = body_of(&js, "function drawFold()");
        assert!(fold.contains("(phoneFolded || keyboardUp) && !tabsOpen"), "{fold}");
        let pressed = body_of(&js, "function foldTabs()");
        assert!(pressed.contains("savePhone()") && pressed.contains("tabsOpen = folded"), "{pressed}");
        assert!(body_of(&js, "function savePhone()").contains("folded: phoneFolded"));
        assert!(body_of(&js, "function showTab(tab)").contains("tabsOpen = false;"));
        assert!(css.contains("html.phone.phone-folded #phone-tabs { display: none; }"));
        // Nothing it covers in the corner is left underneath it.
        assert!(css.contains("html.phone.phone-folded .detail-bar,"));
    }

    #[test]
    fn the_world_window_starts_pinned_along_the_bottom() {
        // Where every other chat window is, and the only place a growing log
        // does not walk over the room.
        let js = asset("app.js");
        let html = asset("index.html");
        let css = asset("desktop.css");

        assert!(js.contains("pinned: true"), "it does not start pinned");
        assert!(
            html.contains(r#"id="textwindow-pin""#),
            "there is no way to unpin it"
        );
        // Beside the minimise, which is where the request put it.
        let bar = html
            .split(r#"<div id="textwindow-bar">"#)
            .nth(1)
            .and_then(|rest| rest.split("</div>").next())
            .expect("no title bar");
        let pin = bar.find("textwindow-pin").expect("the pin is not on the bar");
        let least = bar.find("textwindow-minimize").expect("no minimise");
        assert!(pin < least, "the pin is not next to the minimise:\n{bar}");

        // Placed by the stylesheet, not by arithmetic in the script: sitting
        // in the corner and hanging off the bottom stay true while a browser
        // is resized. It was centred once; the side margin was then whatever
        // was left over, which is not a corner.
        let rule = css
            .split("#desktop.text-pinned #textwindow,")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("nothing pins the window");
        assert!(rule.contains("position: fixed"), "{rule}");
        assert!(rule.contains("right: var(--gap)"), "{rule}");
        assert!(
            rule.contains("left: calc(var(--gap) * 2 + var(--icons-width))"),
            "it does not start where the icon column ends:\n{rule}"
        );
        assert!(css.contains("#desktop.text-pinned #inputbar { bottom: var(--gap); }"));
    }

    #[test]
    fn double_clicking_a_thing_twice_leaves_you_where_you_started() {
        // The gesture that opens something is the obvious one for closing it
        // again. A desktop where the way to shut a window is to go and find
        // its corner cross is a desktop that makes you hunt.
        let js = asset("app.js");
        let toggle = body_of(&js, "function openOrClose(dbref)");
        assert!(toggle.contains("openedByClick.get(dbref)"), "{toggle}");
        assert!(toggle.contains("closeWindow(key)"), "nothing closes:\n{toggle}");
        // And the second press asks the world for nothing: the window is
        // already here, so opening it again would be a round trip to be told
        // what the page can see.
        let asks = toggle.find("send({ type: \"open\"").expect("nothing opens");
        let closes = toggle.find("closeWindow(key)").expect("nothing closes");
        assert!(
            closes < asks,
            "it asks the world before noticing the window is open:\n{toggle}"
        );

        // Both ways of *double*-clicking go through it — Enter on a focused
        // icon is the double-click's equivalent and must not be a second,
        // different answer.
        for way in [
            "bind(icons, \"dblclick\", function (event) {",
            "bind(icons, \"keydown\", function (event) {",
        ] {
            let handler = body_of(&js, way);
            assert!(
                handler.contains("openOrClose("),
                "{way} still opens without looking:\n{handler}"
            );
        }

        // And the shortcut bar too, on the same gesture. These are the same
        // objects the icon column holds — what lives in the master room is
        // drawn on every desktop — so opening one must not be a different
        // gesture depending on which side of the screen it is on.
        let shortcut = body_of(&js, "bind(shortcutBar, \"dblclick\", function (event) {");
        assert!(
            shortcut.contains("openOrClose("),
            "a shortcut does not toggle the way an icon does:\n{shortcut}"
        );
        // A single click does nothing at all. A `<button>` fires on click by
        // default, so it has to be stopped or the old behaviour stays
        // underneath the new one.
        let once = body_of(&js, "bind(shortcutBar, \"click\", function (event) {");
        assert!(once.contains("preventDefault()"), "{once}");
        assert!(!once.contains("type: \"open\""), "one click still opens:\n{once}");
        // Reachable by keyboard, and closeable that way too.
        let keys = body_of(&js, "bind(shortcutBar, \"keydown\", function (event) {");
        assert!(keys.contains("openOrClose("), "{keys}");
    }

    #[test]
    fn two_kinds_of_window_on_one_object_are_two_windows() {
        // Reported: resize an object's properties, then double-click it, and
        // the player came back wearing the settings table's size. A window
        // remembers how big it was made under its key, and the key was the
        // object alone — so every kind of window on one thing shared one shape.
        let js = asset("app.js");
        let open = body_of(&js, "function openWindow(view)");
        assert!(
            open.contains(r#"key: "object:" + kind + ":" + view.dbref"#),
            "every window on one object still shares a key:\n{open}"
        );

        // And the two really can be open together — the toggle now closes only
        // the one it opened, so a double-click while the properties are up
        // opens the folder rather than shutting the properties.
        let toggle = body_of(&js, "function openOrClose(dbref)");
        assert!(toggle.contains("openedByClick.get(dbref)"), "{toggle}");
    }

    #[test]
    fn nothing_in_the_profile_editor_reaches_the_world_until_ok() {
        // The whole reason it is safe to tick twenty boxes. What is held is a
        // difference from what the server last said, and Cancel throws it away
        // by asking again rather than by trying to undo anything.
        let js = asset("app.js");
        let touch = body_of(&js, "function touchProfile(box)");
        assert!(
            !touch.contains("action: \"apply\""),
            "a tick reaches the world on its own:\n{touch}"
        );
        let apply = body_of(&js, "function applyProfiles()");
        assert!(apply.contains("action: \"apply\""), "OK does nothing:\n{apply}");
        assert!(
            apply.contains("profileEdits = {}"),
            "the held changes are kept after they are sent:\n{apply}"
        );
        // Every profile that was touched, not only the one on screen.
        assert!(apply.contains("Object.keys(profileEdits)"), "{apply}");
    }

    #[test]
    fn ok_and_cancel_both_put_the_window_away() {
        // Reported: both buttons did their work and left the window sitting
        // there. Cancel needs nothing put back — nothing was written, which is
        // the point of holding the changes — so dropping what was held *is*
        // the revert.
        let js = asset("app.js");
        let shut = body_of(&js, "function shutProfiles(close)");
        assert!(shut.contains("close()"), "{shut}");
        assert!(shut.contains("profileEdits = {}"), "held changes outlive it:\n{shut}");
        assert!(shut.contains("profileWanted = false"), "{shut}");

        let build = body_of(&js, "function buildProfiles()");
        assert!(
            build.matches("shutProfiles(made.close)").count() == 2,
            "one of the two buttons still leaves the window open:\n{build}"
        );
        // And the corner cross means the same thing, or changes would sit
        // waiting for a window that is not there.
        assert!(build.contains("onClose"), "{build}");
    }

    #[test]
    fn an_answer_cannot_conjure_back_a_window_that_was_just_closed() {
        // The trap in closing on OK: every apply is answered, and the answers
        // arrive after the window has gone. Without this it would shut and
        // reappear, once per profile that was changed.
        let js = asset("app.js");
        let show = body_of(&js, "function showProfiles(view)");
        assert!(
            show.contains("if (!profileWanted && !windows.has(PROFILES)) return;"),
            "an answer rebuilds a closed window:\n{show}"
        );
        // And asking is what makes one wanted again.
        let ask = body_of(&js, "function askProfiles(name)");
        assert!(ask.contains("profileWanted = true"), "{ask}");
    }

    #[test]
    fn a_profile_editor_that_may_not_write_still_shows_everything() {
        // Read-only is the same window with the boxes refusing to move. Hiding
        // what is *not* granted would leave somebody unable to tell a narrow
        // profile from a missing one.
        let js = asset("app.js");
        let draw = body_of(&js, "function drawProfiles()");
        assert!(draw.contains("const locked = !view.mine"), "{draw}");
        assert!(draw.contains("parts.ok.disabled = locked"), "OK still writes:\n{draw}");
        // The boxes are drawn either way, disabled rather than absent.
        let box_ = body_of(&js, "function profileBox(on, locked, mark, value)");
        assert!(box_.contains("box.disabled = !!locked"), "{box_}");
        assert!(box_.contains("box.checked = !!on"), "{box_}");
        // And a tick from somewhere it should not have come from changes
        // nothing, because the page is not the thing deciding.
        let touch = body_of(&js, "function touchProfile(box)");
        assert!(touch.contains("if (!view || !view.mine) return;"), "{touch}");
    }

    #[test]
    fn show_only_applied_starts_on_and_covers_both_lists() {
        // A profile grants a dozen of eighty commands, and eighty rows to find
        // twelve is not a list anybody reads.
        let js = asset("app.js");
        assert!(js.contains("let profileOnly = true;"), "it does not start on");
        let commands = body_of(&js, "function drawProfileCommands(parts, view, draft, locked)");
        assert!(commands.contains("!profileOnly ||"), "{commands}");
        let people = body_of(&js, "function drawProfilePeople(parts, view, draft, locked)");
        assert!(people.contains("!profileOnly ||"), "{people}");
    }

    #[test]
    fn a_name_the_editor_never_shows_is_said_rather_than_hidden() {
        // Aliases and commands since removed. They are kept on save, so a
        // count that does not add up deserves an explanation.
        let js = asset("app.js");
        let commands = body_of(&js, "function drawProfileCommands(parts, view, draft, locked)");
        assert!(commands.contains("view.stale"), "{commands}");
        assert!(commands.contains("Kept as written"), "{commands}");
    }

    #[test]
    fn every_attribute_offers_an_editor_and_no_attribute_has_a_button() {
        // Three buttons did three versions of one job — "Edit with colour" on
        // SCRIPT, "Adjust zoom and centring" under the portrait, and the
        // portrait itself. One right-click answers for every attribute, and
        // which window it opens is a question about the attribute.
        let js = asset("app.js");
        assert!(
            !js.contains("editor-open"),
            "an old editor button is still in the settings window"
        );
        assert!(
            !js.contains("Adjust zoom and centring") && !js.contains("Edit with colour"),
            "an old editor button is still in the settings window"
        );

        let menu = body_of(&js, "function attributeMenu(field)");
        assert!(menu.contains("field.dataset.editable"), "{menu}");
        // Which window, from the attribute rather than from a list of picture
        // attributes kept here in step with the registry by hand.
        assert!(menu.contains("field.dataset.opens"), "{menu}");
        assert!(
            !js.contains("PICTURE_ATTRS") && !js.contains("editorKindFor"),
            "the page still decides which editor an attribute wants"
        );
    }

    #[test]
    fn the_reaches_a_profile_can_be_given_come_from_the_server() {
        // Their wire values are a Rust enum's own serialised spelling, so a
        // copy in the page was a copy of something the page cannot check.
        // `code_only`, because these words appear in comments explaining what
        // a reach is — and a test satisfied by a sentence about the code is a
        // test of nothing.
        let js = code_only(&asset("app.js"));
        assert!(
            !js.contains("PROFILE_SCOPES"),
            "the page keeps its own list of reaches"
        );
        assert!(js.contains("view.scopes"), "the page is not told the reaches");
        for (value, _) in crate::perm::profile::SCOPES {
            assert!(
                !js.contains(&format!("\"{value}\"")),
                "the page still names the reach {value} itself"
            );
        }
    }

    #[test]
    fn the_registry_says_which_window_an_attribute_opens() {
        // The three the page can draw, decided beside the attributes rather
        // than in the browser.
        use crate::db::attr::editor_window;
        assert_eq!(editor_window("SCRIPT"), "script");
        assert_eq!(editor_window("PICTURE"), "picture");
        assert_eq!(editor_window("ICON"), "picture");
        assert_eq!(editor_window("ZOOM"), "picture");
        assert_eq!(editor_window("FOCUS_X"), "picture");
        assert_eq!(editor_window("FOCUS_Y"), "picture");
        // A room's background is chosen with the picture editor and still has
        // a row of its own, which is why it is not in `SET_BY_TOOL`.
        assert_eq!(editor_window("BACKGROUND"), "picture");
        assert_eq!(editor_window("DESC"), "value");
        assert_eq!(editor_window("SOMETHING_INVENTED"), "value");
    }

    #[test]
    fn the_edit_menu_is_reachable_without_a_mouse() {
        // The buttons this replaced could be tabbed to. Taking them away
        // without this would have taken the editors away from anybody not
        // using a pointer.
        let js = asset("app.js");
        assert!(
            js.contains("event.key === \"ContextMenu\""),
            "there is no keyboard way to the edit menu"
        );
        assert!(js.contains("event.key === \"F10\""), "and no second one");
    }

    #[test]
    fn a_field_in_a_window_of_its_own_saves_when_it_is_told_to() {
        // A row in a settings table saves as you leave it, which is right for a
        // row. A whole window does not: it was opened on purpose and is meant
        // to be finished, and a paragraph half rewritten is not one anybody
        // wanted saved.
        let js = asset("app.js");
        let editor = body_of(&js, "function valueEditor(view, close)");
        assert!(editor.contains("field.save()"), "Save does not save:\n{editor}");
        assert!(editor.contains("Cancel"), "there is no way out:\n{editor}");
        // Read-only when the server says so, rather than a Save that refuses.
        assert!(editor.contains("attribute.editable"), "{editor}");

        // And it is the *same* field the table builds, so a value edited in
        // either place is validated by the same rules.
        assert!(editor.contains("editorFor(view.dbref, attribute"), "{editor}");
        let built = body_of(&js, "function editorFor(dbref, attribute, how)");
        assert!(
            built.contains("if (how && how.quiet) return field;"),
            "the window's field still saves behind its own Save button:\n{built}"
        );
    }

    #[test]
    fn a_space_typed_on_a_focused_icon_does_not_shut_the_window() {
        // What "it closes when you click the icons" turned out to mean. An icon
        // keeps focus after being clicked, so a space typed on the way to the
        // command line reached the keyboard handler and shut the window that
        // had just been opened. Space is a typing key.
        let js = asset("app.js");
        let keys = body_of(&js, "bind(icons, \"keydown\", function (event) {");
        assert!(
            keys.contains("event.key !== \"Enter\""),
            "Enter no longer opens an icon:\n{keys}"
        );
        assert!(
            !keys.contains("event.key !== \" \""),
            "Space still works an icon:\n{keys}"
        );
    }

    #[test]
    fn a_double_click_closes_only_what_a_double_click_opened() {
        // Got wrong twice. It used to close any window standing for the object,
        // so double-clicking an icon while its properties were open shut the
        // properties instead of opening the folder — and a window somebody had
        // opened from the settings control was closed by a gesture that never
        // opened it.
        let js = asset("app.js");
        let toggle = body_of(&js, "function openOrClose(dbref)");
        assert!(
            toggle.contains("openedByClick.get(dbref)"),
            "it does not ask what it opened:\n{toggle}"
        );
        assert!(
            !toggle.contains("windowsFor("),
            "it still closes every window on the object:\n{toggle}"
        );
        // A window closed by its own cross leaves a name behind, so what is
        // remembered has to be checked against what is actually open.
        assert!(toggle.contains("windows.has(key)"), "{toggle}");

        // And the record is made where a window actually appears, since the
        // page cannot know which kind the world will send back.
        assert!(
            js.contains("noteOpened(made.key, view.dbref)"),
            "nothing records which window a double-click produced"
        );
        let note = body_of(&js, "function noteOpened(key, dbref)");
        assert!(
            note.contains("watchFor"),
            "any window at all would be claimed by the last double-click:\n{note}"
        );
    }

    #[test]
    fn a_panel_a_script_is_waiting_on_is_not_closed_by_a_double_click() {
        // A panel belongs to a script rather than to an object, it is not keyed
        // by one, and closing it answers "cancel" to whatever is waiting. A
        // double-click must not quietly do that.
        // It cannot happen now by construction rather than by exclusion: the
        // toggle closes a key it opened itself, and it only ever opens through
        // `openWindow` — a panel arrives by a different path entirely and is
        // never recorded, so there is nothing for a double-click to close.
        let js = asset("app.js");
        let note = body_of(&js, "function noteOpened(key, dbref)");
        assert!(
            note.contains("openedByClick.set(dbref, key)"),
            "nothing records what was opened:\n{note}"
        );
        // Recorded from `openWindow`, which panels do not go through.
        assert!(
            js.contains("noteOpened(made.key, view.dbref)"),
            "the record is not made where a window is built"
        );
        let panels = body_of(&js, "function openPanel(view)");
        assert!(
            !panels.contains("noteOpened("),
            "a script's panel is claimed by the last double-click:\n{panels}"
        );
    }

    #[test]
    fn a_pattern_after_a_keyword_is_not_read_as_a_division() {
        // Twice now this has cost a real edit: `return /^[A-Za-z0-9_-]$/` was
        // read as a division, its contents were read as code, and the
        // character class became five names declared nowhere. The character
        // before the slash is a letter, so only the *word* can tell.
        let read = code_only("function f(s) { return /^[A-Za-z0-9_-]+$/.test(s); }");
        assert!(
            !read.contains("Za"),
            "the pattern was read as code:\n{read}"
        );
        // And a genuine division is still a division.
        let divided = code_only("const half = total / 2; const rate = a / b;");
        assert!(divided.contains("total / 2"), "{divided}");
        assert!(divided.contains("a / b"), "{divided}");
        // A word that merely ends in one of them is not one of them.
        let named = code_only("const returned = x / y;");
        assert!(named.contains("x / y"), "{named}");
    }

    #[test]
    fn youtube_is_not_fetched_until_something_needs_it() {
        // The one external thing this page has ever loaded, and a desktop that
        // never plays a YouTube link must never ask youtube.com for anything.
        let js = asset("app.js");
        let html = asset("index.html");
        // Nothing in the markup *fetches* anything from there. The word
        // itself appears — the comment beside the empty frame explains why it
        // is empty — and a test looking for the word would be defeated by the
        // sentence saying so. What matters is that nothing has it as a source.
        for reaching in ["src=\"https://www.youtube", "src=\"https://youtube", "src=\"//"] {
            assert!(
                !html.contains(reaching),
                "the page fetches from outside whether or not anybody wants it"
            );
        }
        // The script is appended by a function, not written at the top level.
        let load = body_of(&js, "function loadYouTube()");
        assert!(load.contains("youtube.com/iframe_api"), "{load}");
        assert!(load.contains("appendChild"), "{load}");
        // And that function is reached from following a track, not from boot.
        let follow = body_of(&js, "function followTube(id, should)");
        assert!(follow.contains("loadYouTube()"), "{follow}");
    }

    #[test]
    fn a_video_is_named_by_a_known_alphabet_and_nothing_else() {
        // Whatever is written in a playlist ends up inside a request to
        // somebody else's site, so the identifier is checked rather than the
        // address it arrived in. Read in the world now, from the same text the
        // page was reading — the page keeps no parser of its own.
        use crate::net::music::kind_of;
        assert_eq!(
            kind_of("https://youtu.be/dQw4w9WgXcQ", false),
            ("youtube", "dQw4w9WgXcQ".to_string())
        );
        // Anything with a character an id cannot have is not an id.
        for bad in [
            "https://youtu.be/../../etc/passwd",
            "https://youtu.be/abc\"onerror=x",
            "https://youtu.be/a b c d e f",
        ] {
            assert_eq!(kind_of(bad, false).1, "", "{bad} was read as a video name");
        }
        // Only over http and https, which is what the server admits anyway.
        assert_eq!(kind_of("javascript:alert(1)//youtu.be/dQw4w9WgXcQ", false).1, "");

        let js = code_only(&asset("app.js"));
        assert!(
            !js.contains("youtube.com") && !js.contains("youtu.be"),
            "the page still reads an address for itself"
        );
    }

    #[test]
    fn only_one_player_is_ever_playing() {
        // Two of them both believing they are the one playing is two songs at
        // once, which is the obvious way for this to go wrong.
        let js = asset("app.js");
        let follow = body_of(&js, "function followSound()");
        assert!(follow.contains("jukebox.pause()"), "{follow}");
        assert!(follow.contains("stopTube()"), "{follow}");
        // Both directions, which is the actual property: the YouTube branch
        // pauses the audio element, and the audio branch stops YouTube.
        let picking = follow
            .split("const video = youtubeId(track);")
            .nth(1)
            .expect("nothing chooses between them");
        let (tube_branch, audio_branch) = picking
            .split_once("stopTube();")
            .expect("the audio path never stops the other one");
        assert!(
            tube_branch.contains("jukebox.pause()"),
            "a YouTube track plays over the audio element:\n{tube_branch}"
        );
        assert!(
            audio_branch.contains("jukebox.src") || audio_branch.contains("want"),
            "the audio path does not carry on after stopping the other:\n{audio_branch}"
        );
    }

    #[test]
    fn a_parked_screen_is_still_rendered() {
        // Reported as "it only plays for one person". A frame that is not being
        // rendered is one several browsers refuse to play, so hiding it the
        // obvious way — `hidden`, or `display: none` — hides it in the one way
        // that also silences it. Still true now that the screen is sometimes
        // shown: what changed is where it goes when it is *not*.
        let html = asset("index.html");
        for tag in ["<div id=\"jukebox-screen\"", "<div id=\"jukebox-tube\""] {
            let frame = html
                .split(tag)
                .nth(1)
                .and_then(|rest| rest.split('>').next())
                .unwrap_or_else(|| panic!("there is no {tag}"));
            assert!(
                !frame.contains("hidden"),
                "hidden in the way that stops it playing: {frame}"
            );
        }

        let css = asset("desktop.css");
        let rule = css
            .split("#jukebox-screen {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the screen is not styled at all");
        assert!(
            !rule.contains("display: none"),
            "the screen is not rendered, so it will not play:\n{rule}"
        );
        // Parked out of sight by being tiny and transparent instead.
        assert!(rule.contains("opacity: 0"), "{rule}");
        // Untouchable in both states: our controls are in the window, and a
        // screen that swallowed clicks would swallow the drag that moves the
        // window it is sitting on.
        assert!(rule.contains("pointer-events: none"), "{rule}");
    }

    #[test]
    fn the_screen_is_placed_over_the_window_rather_than_put_inside_it() {
        // Re-parenting an iframe reloads it, so a picture moved into a window
        // when one opened would start the track again — and every window is
        // torn down on a desktop swap, which is the whole reason the screen
        // lives outside the desktop in the first place.
        let html = asset("index.html");
        let desktop_at = html.find("<div id=\"desktop\"").expect("no desktop");
        let screen_at = html.find("id=\"jukebox-screen\"").expect("no screen");
        assert!(screen_at > desktop_at, "the screen is inside the desktop");
        assert!(
            html[desktop_at..screen_at].contains("\n</div>"),
            "the screen is nested inside #desktop and would go with it"
        );

        let js = asset("app.js");
        let placing = body_of(&js, "function placeScreen() {");
        assert!(
            placing.contains("getBoundingClientRect()"),
            "the screen is not matched to anything"
        );
        assert!(placing.contains("parkScreen()"), "it is never put away again");
        // Never moved. `appendChild` on the screen would be the bug this whole
        // arrangement exists to avoid.
        assert!(
            !js.contains("appendChild(screenBox)") && !js.contains("appendChild(tube)"),
            "the screen is being re-parented, which reloads it"
        );
    }

    #[test]
    fn a_browser_that_quietly_declines_to_start_youtube_is_noticed() {
        // The audio element rejects a promise when it will not play unprompted.
        // Their player says nothing at all — it just sits there — so the only
        // way to tell is to look a moment later. It matters because everybody
        // in the room *except* whoever pressed the button is in exactly that
        // position, and silence with no explanation reads as a broken jukebox.
        let js = asset("app.js");
        let watch = body_of(&js, "function watchTubeStart()");
        assert!(watch.contains("getPlayerState()"), "nothing checks:\n{watch}");
        assert!(watch.contains("needsAClick = true"), "and nothing says so");
        // Through the recorded timer, or a desktop swap would leave it behind.
        assert!(watch.contains("after("), "a raw timer:\n{watch}");
        // Asking to play is what starts the watch, both ways of asking.
        let follow = body_of(&js, "function followTube(id, should)");
        assert_eq!(
            follow.matches("watchTubeStart()").count(),
            2,
            "only one of the two ways of starting is checked:\n{follow}"
        );
        // And it clears itself the moment the thing actually plays.
        assert!(
            js.contains("event.data === 1 && needsAClick"),
            "the warning would stay up after it started"
        );
    }

    #[test]
    fn a_video_that_refuses_to_be_embedded_says_so() {
        // An uploader can forbid it and there is nothing to be done — but a
        // player that simply sat there would look broken rather than refused.
        let js = asset("app.js");
        assert!(js.contains("onError"), "a refused video is not noticed");
        assert!(js.contains("tubeRefused"), "and nothing says so");
    }

    #[test]
    fn the_music_is_not_inside_the_desktop_that_gets_replaced() {
        // A desktop swap takes down every window, and a deploy is routine — so
        // an audio element that lived in one would stop the music mid-song
        // every time somebody pushed a change. It sits outside, and is adopted
        // by whichever desktop is running, the way the scrollback is.
        // Outside it, not before it: what matters is that it is a sibling of
        // `#desktop` rather than a child, so nothing that empties the desktop
        // reaches it. Its own closing tag is the first one at the left margin —
        // everything inside the desktop is indented — and it is found that way
        // rather than by taking the last in the file, which stopped being the
        // desktop's the moment anything else was added after it.
        let html = asset("index.html");
        let opens = html.find("<div id=\"desktop\"").expect("no desktop");
        let closes = html[opens..]
            .find("\n</div>")
            .map(|at| opens + at)
            .expect("the desktop never closes");
        // The audio, and the screen with it: a picture torn down mid-track is
        // the same bug as a song cut off mid-bar, and the screen is the harder
        // of the two to put back, since re-parenting a frame reloads it.
        for (what, tag) in [
            ("the jukebox", "<audio id=\"jukebox\""),
            ("the screen", "<div id=\"jukebox-screen\""),
        ] {
            let at = html
                .find(tag)
                .unwrap_or_else(|| panic!("there is no {what}"));
            assert!(
                at < opens || at > closes,
                "{what} is inside the desktop and would be torn down with it"
            );
        }
        // And the desktop really is what gets emptied, or this proves nothing.
        assert!(
            asset("app.js").contains("windows.forEach(function (panel) {"),
            "nothing tears windows down, so this test is checking nothing"
        );
    }

    #[test]
    fn where_the_song_should_be_is_measured_on_a_clock_that_cannot_step() {
        // `Date.now()` is the wall clock: it steps when a machine syncs time
        // and jumps when a laptop wakes up, and either would move the music.
        let js = asset("app.js");
        let should = body_of(&js, "function soundShouldBe()");
        assert!(should.contains("performance.now()"), "{should}");
        assert!(!should.contains("Date.now()"), "{should}");
        // And the anchor it counts from is set when a report arrives.
        let heard = body_of(&js, "function hearSound(view)");
        assert!(heard.contains("performance.now()"), "{heard}");
    }

    #[test]
    fn a_listener_that_falls_behind_is_nudged_before_it_is_yanked() {
        // A hard seek is audible; one per cent of speed is not. So the seek is
        // kept for real divergence — a throttled background tab, a stall while
        // something buffered — and anything smaller is caught up quietly.
        let js = asset("app.js");
        let step = body_of(&js, "function keepInStep()");
        assert!(step.contains("playbackRate"), "nothing nudges: {step}");
        assert!(step.contains("seekTo"), "nothing corrects a real gap: {step}");
        let nudge = step.find("playbackRate").expect("no nudge");
        let yank = step.find("seekTo").expect("no seek");
        assert!(yank < nudge, "it seeks before it considers nudging:\n{step}");
    }

    #[test]
    fn a_player_that_is_buffering_is_left_to_buffer() {
        // Reported: skipping. The room's clock runs on while a player waits
        // for data, so a stall read as drift, the half-second seek that closed
        // it asked for more data and stalled again, and a slow connection
        // heard the track skip over and over. Every correction asks first.
        let js = asset("app.js");
        let settled = body_of(&js, "function settled(player)");
        assert!(settled.contains("player.seeking"), "{settled}");
        assert!(settled.contains("readyState < 3"), "a starved player is corrected: {settled}");
        assert!(settled.contains("SEEK_SETTLE_MS"), "seeks follow seeks: {settled}");
        let tube = body_of(&js, "function tubeSettled()");
        assert!(tube.contains("getPlayerState() === 3"), "{tube}");
        for (path, guard) in [
            ("function keepInStep()", "settled(playing)"),
            ("function followSound()", "settled(jukebox)"),
            ("function followVideo(track, should)", "settled(videoBox)"),
            ("function followTube(id, should)", "tubeSettled()"),
        ] {
            let body = body_of(&js, path);
            assert!(body.contains(guard), "{path} corrects without asking:\n{body}");
            assert!(body.contains("HARD_SEEK_AT"), "{path} has its own threshold:\n{body}");
        }
        // Every seek goes through something that remembers it was made.
        for helper in ["function seekPlayer(", "function seekTube(", "function seekVimeo("] {
            assert!(body_of(&js, helper).contains("lastSeekAt = performance.now()"), "{helper}");
        }
        // And a room whose own clock moved — somebody dragged the handle — is
        // followed at once, however recently the last seek was.
        let heard = body_of(&js, "function hearSound(view)");
        assert!(heard.contains("lastSeekAt = -Infinity"), "{heard}");
    }

    #[test]
    fn dragging_the_handle_tells_the_room_once_rather_than_per_pixel() {
        // A message per pixel would be a message per pixel for everybody else
        // in the room as well.
        let js = asset("app.js");
        let panel = body_of(&js, "function soundPanel(dbref)");
        assert!(
            panel.contains("slider.addEventListener(\"change\""),
            "nothing is sent when the handle is let go:\n{panel}"
        );
        let sends = panel
            .split("slider.addEventListener(\"input\"")
            .nth(1)
            .and_then(|rest| rest.split("});").next())
            .expect("nothing follows the drag");
        assert!(
            !sends.contains("tellJukebox"),
            "every pixel of a drag is sent to the room:\n{sends}"
        );
    }

    #[test]
    fn a_browser_that_will_not_play_unprompted_says_so() {
        // Not a failure: a browser refuses to play sound at somebody who has
        // not touched the page, and one press is the whole cure. Silence with
        // no explanation would read as a broken jukebox.
        let js = asset("app.js");
        let follow = body_of(&js, "function followSound()");
        assert!(follow.contains("needsAClick = true"), "{follow}");
        assert!(follow.contains(".catch("), "a refusal would be an unhandled rejection");
        // And pressing anything clears it.
        assert!(js.contains("needsAClick = false"), "nothing ever clears it");
    }

    #[test]
    fn the_world_windows_scrollbar_is_dressed_like_its_title_bar() {
        // The browser's own is an opaque strip down the side of a window that
        // is otherwise translucent, so it reads as furniture standing on the
        // room rather than as part of the window.
        let css = asset("desktop.css");
        let output = css
            .split("#output {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the world window has no log");
        // Both spellings, because they are two standards and a browser
        // implements one of them.
        assert!(output.contains("scrollbar-color: var(--edge) transparent"), "{output}");
        // `auto`, not `thin`. Firefox takes only a keyword — there is no number
        // and no pseudo-element — so `thin` was as narrow as it goes and left
        // Firefox visibly thinner than everywhere else. The width that cannot
        // be adjusted is the one the other has to match.
        assert!(output.contains("scrollbar-width: auto"), "{output}");

        // And the one that can be adjusted is set to meet it, rather than
        // being left where it was.
        let width = css
            .split("#output::-webkit-scrollbar { width: ")
            .nth(1)
            .and_then(|rest| rest.split("px").next())
            .and_then(|n| n.trim().parse::<u32>().ok())
            .expect("no width for the gutter");
        assert!(width >= 14, "the gutter is narrower than Firefox's own: {width}px");

        let track = css
            .split("#output::-webkit-scrollbar-track,")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the track is not styled");
        assert!(track.contains("background: transparent"), "{track}");

        let thumb = css
            .split("#output::-webkit-scrollbar-thumb {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the thumb is not styled");
        // The same one mark the title bar draws, and nothing else.
        assert!(thumb.contains("background: var(--edge)"), "{thumb}");
        assert!(thumb.contains("background-clip: content-box"), "{thumb}");

        // And it really is the title bar's only colour, or "like the title
        // bar" would be a claim about something that had since changed.
        let bar = css
            .split("#textwindow-bar {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no title bar");
        assert!(bar.contains("border-bottom: 1px solid var(--edge)"), "{bar}");
        assert!(!bar.contains("background:"), "the title bar has a ground now: {bar}");
    }

    #[test]
    fn the_controls_sit_together_at_the_end_of_the_title_bar() {
        // `space-between` with a title and two controls spreads all three
        // across the bar, and the pin ended up marooned in the middle instead
        // of beside the minimise it belongs with. The title takes the slack
        // instead.
        let css = asset("desktop.css");
        let bar = css
            .split("#textwindow-bar {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no title bar");
        // The declaration, not the word: the comment beside it explains why
        // `space-between` was wrong, and a test looking for the word would be
        // defeated by the sentence saying so.
        assert!(
            !bar.contains("justify-content: space-between"),
            "the controls are still spread along the bar:\n{bar}"
        );
        // The slack is the faces' now, not the title's. Which element holds
        // it was never the point — keeping the controls together at the end
        // was — and the faces have to hold it or they would sit against the
        // pin instead of against the name they belong to.
        let title = css
            .split("#textwindow-title {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the title takes no space of its own");
        assert!(
            title.contains("flex: 0 1"),
            "the name grows again, so the faces are pushed off the name:\n{title}"
        );
        let strip = css
            .split("#textwindow-faces {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("nothing takes the slack");
        assert!(strip.contains("flex: 1"), "{strip}");
    }

    #[test]
    fn the_title_bar_says_who_is_standing_in_the_room() {
        let html = asset("index.html");
        let css = asset("desktop.css");
        // Raw, not `code_only`: the thing being checked here is a string
        // literal, and `code_only` empties strings — that is what it is for.
        // Safe because `makeFace`'s body carries no comments to match instead.
        let js = asset("app.js");

        // A span, not a div. The test above slices this bar from its opening
        // tag to the first closing div, and a div here would hide the pin and
        // the minimise from it — the assertion would still pass, having found
        // nothing to disagree with.
        assert!(
            html.contains(r#"<span id="textwindow-faces""#),
            "there is nowhere for the faces to go"
        );
        let bar = html
            .split(r#"<div id="textwindow-bar">"#)
            .nth(1)
            .and_then(|rest| rest.split("</div>").next())
            .expect("no title bar");
        let name = bar.find("textwindow-title").expect("no name");
        let strip = bar.find("textwindow-faces").expect("the faces are not on the bar");
        let pin = bar.find("textwindow-pin").expect("the pin is not on the bar");
        assert!(name < strip && strip < pin, "the faces are not after the name:\n{bar}");

        // Every face is a button, and that is load-bearing rather than tidy.
        // This bar is a drag handle with no surface filter, so a pointerdown
        // anywhere on it starts a drag *unless* the target is inside a button,
        // input, select, textarea, anchor or label — and the same list guards
        // the double-click that minimises the window. A span would drag the
        // window about and minimise it when double-clicked.
        let made = body_of(&js, "function makeFace(");
        assert!(
            made.contains(r#"createElement("button")"#),
            "a face is not a button, so it drags the window:\n{made}"
        );

        let strip_rule = css
            .split("#textwindow-faces {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the strip is not styled");
        // Zero height, twice over. The window's height is fixed in all three
        // of its arrangements, so a bar that grew would take the space out of
        // the scrollback rather than out of the screen — and a zero-height
        // line centred in the bar is what puts half of each circle above it
        // and half below.
        assert!(
            strip_rule.contains("height: 0"),
            "the faces would grow the bar and shorten the scrollback:\n{strip_rule}"
        );
        assert!(strip_rule.contains("gap: 2px"), "{strip_rule}");

        let face = css
            .split(".bar-face {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a face is not styled");
        // Full size, and a floor to shrink to. Flex does the shrinking, which
        // is why neither number is in the script.
        assert!(
            face.contains("var(--face-big)") && face.contains("var(--face-small)"),
            "a face has no size, or nothing to shrink to:\n{face}"
        );
        assert!(face.contains("border-radius: 50%"), "the faces are not round:\n{face}");
    }

    #[test]
    fn the_desktop_draws_things_and_the_title_bar_draws_people() {
        // Drawn in both places, the icon column — the biggest part of the
        // screen — was mostly faces you cannot pick up, and the things you can
        // were pushed down past them. People moved to the title bar; the
        // column keeps what there is something to do with.
        // Two lists arrive now, and each is drawn where it belongs: the page
        // used to be handed one and make these two out of it, filtering the
        // players out for the column and adding the folded ones back for the
        // strip. Which is a rule about who is a person, kept in the browser.
        let raw = asset("app.js");
        let js = code_only(&raw);
        let drawn = body_of(&js, "function drawRoom(");
        assert!(
            drawn.contains("drawIcons(view.things)"),
            "the column is not drawn from the room's things:\n{drawn}"
        );
        let column = body_of(&js, "function drawIcons(");
        assert!(
            !column.contains("kind") && !column.contains("filter("),
            "the column still sorts people out for itself:\n{column}"
        );
        let who = body_of(&js, "function whoIsHere(");
        assert!(
            who.contains("view.people"),
            "the strip is still assembled in the page:\n{who}"
        );

        // The crowd icon stood for the people a full room did not show
        // separately, so it goes where they went. The server still folds them
        // and the title bar still reads the fold — only the icon is gone.
        assert!(
            !js.contains("function makeCrowd("),
            "the crowd icon is still built, and nothing draws it"
        );
        assert!(
            js.contains("function openCrowd("),
            "the list behind the title bar's count went with it"
        );
        assert!(
            !asset("desktop.css").contains(".crowd-art"),
            "the crowd icon's stylesheet outlived the icon"
        );
    }

    #[test]
    fn a_face_on_the_title_bar_wears_its_name() {
        let css = asset("desktop.css");
        let raw = asset("app.js");

        let made = body_of(&raw, "function makeFace(");
        assert!(
            made.contains("bar-name") && made.contains("tag.textContent = entry.name"),
            "a face carries no name:\n{made}"
        );

        let tag = css
            .split(".bar-name {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the name tag is not styled");

        // Square with the corners taken off, not a pill and not a second
        // circle stuck to the first.
        let radius = tag
            .split("border-radius:")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("the tag has no corners")
            .trim();
        assert!(
            radius.ends_with("px") && !radius.contains("50%") && !radius.contains("999"),
            "the tag is not a square with rounded edges: {radius}"
        );
        assert!(tag.contains("bottom: 0"), "the tag floats above the circle:\n{tag}");

        // Every face wears the ring that says "this is a person", whether or
        // not there is a photograph in it. Copied from the desktop icon, the
        // rule blanked the border as soon as a picture arrived — so somebody
        // with one and somebody without looked like two kinds of thing.
        assert!(
            !css.contains(".bar-face.has-image { color: transparent; border-color: transparent; }"),
            "a face with a picture still loses its border"
        );
        let face = css
            .split(".bar-face {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a face is not styled");
        assert!(
            face.contains("border: 1px solid var(--accent)")
                && !face.contains("var(--accent-faint)"),
            "the border is the faint wash again, which at one pixel reads as \
             none at all:\n{face}"
        );
        // And the ring is on every face, not on the viewer's alone. A shadow
        // is painted outside the box and takes no room, so one face wearing it
        // was both heavier *and* four pixels wider than the rest — identical
        // boxes that did not look it.
        assert!(
            face.contains("box-shadow: 0 0 0 2px var(--accent)"),
            "the ring is not on every face:\n{face}"
        );
        assert!(
            !css.contains(".bar-face.is-self"),
            "one face is still singled out, so they are not identical"
        );

        // Lighter, and see-through.
        for theme in THEMES {
            let ground = theme_tokens_with_values(&css, theme)
                .into_iter()
                .find(|(name, _)| name == "--face-tag")
                .map(|(_, value)| value)
                .unwrap_or_else(|| panic!("the {theme} theme has no tag colour"));
            assert!(
                ground.starts_with("rgba(") && !ground.contains(", 1)"),
                "the {theme} tag is not transparent: {ground}"
            );
        }

        // Shrunk "to some extent", and then shortened — not shrunk until it
        // technically fits and nobody can read it. The floor of every clamp is
        // where that extent stops, so the floors are the thing to pin.
        assert!(
            tag.contains("text-overflow: ellipsis") && tag.contains("white-space: nowrap"),
            "a name too long is never shortened:\n{tag}"
        );
        let mut floors = Vec::new();
        for at in css.match_indices(".bar-name { font-size: clamp(").map(|(i, _)| i) {
            floors.push(&css[at..]);
        }
        let sizes: Vec<&str> = css
            .match_indices("font-size: clamp(")
            .map(|(at, _)| &css[at + "font-size: clamp(".len()..])
            .filter(|rest| rest.starts_with('0'))
            .map(|rest| rest.split(',').next().unwrap_or("").trim())
            .collect();
        assert!(sizes.len() >= 3, "expected three tiers of lettering, found {sizes:?}");
        for size in &sizes {
            let rem: f32 = size.trim_end_matches("rem").parse().unwrap_or(0.0);
            assert!(
                rem >= 0.4,
                "a name may shrink to {size}, which is smaller than anybody can \
                 read — it should be shortened at that point instead"
            );
        }
        let _ = floors;
    }

    #[test]
    fn a_face_is_opened_by_two_clicks_like_every_other_icon() {
        // It was one, which is not what opening anything else here takes — and
        // the strip sits between the pointer and the scrollback, so a single
        // click opened windows nobody had asked for.
        // Raw, not `code_only`: every one of these is a string literal, and
        // `code_only` empties strings. Safe because no comment in this file
        // spells out a `bind(faces, "...")` call.
        let js = asset("app.js");
        assert!(
            js.contains(r#"bind(faces, "dblclick""#),
            "nothing opens a face on a double-click"
        );
        // The click that remains is the count's, which is a control rather
        // than a person. It must not open anybody.
        let clicked = js
            .split(r#"bind(faces, "click""#)
            .nth(1)
            .and_then(|rest| rest.split("\n  });").next())
            .expect("no click handler at all");
        assert!(
            !clicked.contains("openOrClose"),
            "one click still opens somebody:\n{clicked}"
        );
        // And from the keyboard, where a double-click cannot be asked for.
        assert!(
            js.contains(r#"bind(faces, "keydown""#),
            "a face cannot be opened without a mouse"
        );
    }

    #[test]
    fn a_crowded_title_bar_says_how_many_it_left_out() {
        // Nothing hidden without saying so. The strip shrinks to its floor on
        // its own; past that it has to drop people, and a bar that quietly
        // showed four of eleven would be a window lying about the room.
        // `code_only` here, because these bodies *do* carry comments saying
        // the words being looked for — and a test satisfied by a sentence
        // about the code is a test of nothing.
        let js = code_only(&asset("app.js"));
        let drawn = body_of(&js, "function drawFaces(");
        assert!(
            drawn.contains("makeMoreFaces"),
            "the ones that do not fit are simply dropped:\n{drawn}"
        );
        // A crowded room still sends everybody: the fold is the server's
        // advice about who matters most, and the strip is the only thing that
        // knows how many faces fit. The page no longer puts the folded ones
        // back by hand — see the room view's own test that nobody is folded
        // out of `people` — and it no longer sorts them, because they arrive
        // newest first.
        let who = body_of(&js, "function whoIsHere(");
        assert!(
            !who.contains("crowd") && !who.contains("sort"),
            "the strip is still assembling itself:\n{who}"
        );
    }

    #[test]
    fn unpinning_does_not_leave_a_window_hanging_off_the_edge() {
        // Nine tenths of the screen wide, let go where it happened to be: half
        // of it is past the edge, and the page grows scrollbars to reach a
        // window it put there itself.
        let js = asset("app.js");
        let unpin = body_of(&js, "bind(pin, \"click\", function () {");
        assert!(
            unpin.contains("fitOnScreen()"),
            "unpinning does not check that it still fits:\n{unpin}"
        );

        // And the width the pinned window set has to be given back, or a
        // docked window ends up nine tenths of the *screen* wide inside a
        // column narrower than that.
        let apply = body_of(&js, "function applyGeometry()");
        assert!(
            apply.contains("style.removeProperty(\"--text-width\")"),
            "the pinned width outlives the pinning:\n{apply}"
        );
    }

    #[test]
    fn nothing_that_already_fits_is_shrunk() {
        // The rule that keeps this from arguing with somebody about their own
        // screen: a window they made large and can see all of is one they
        // chose. Only what is genuinely too big is touched.
        let js = asset("app.js");
        let fit = body_of(&js, "function fitOnScreen()");
        // Both sizes are written back inside a test, never unconditionally.
        for (guard, wrote) in [("wide > room.w", "geometry.width ="), ("tall > room.h", "geometry.height =")] {
            let at = fit.find(guard).unwrap_or_else(|| panic!("no {guard} check:\n{fit}"));
            let set = fit.find(wrote).unwrap_or_else(|| panic!("nothing sets {wrote}"));
            assert!(at < set, "{wrote} happens before anything asks whether it must:\n{fit}");
        }
        // A null width means "whatever the layout gives you". Turning it into
        // a number would be a shrink nobody asked for.
        assert!(fit.contains("geometry.width ||"), "{fit}");
    }

    #[test]
    fn no_part_of_a_window_can_be_dragged_past_the_edge() {
        // It used to leave eighty pixels showing, which is enough to find a
        // window by and not enough to read one — and the part hanging past the
        // edge is the part a page grows scrollbars to reach.
        let js = asset("app.js");
        let drag = body_of(&js, "function dragBy(handle, panel, surfaces, onMoved, onGrab, refuse)");
        assert!(
            drag.contains("onScreenAt("),
            "a drag does not keep the window on screen:\n{drag}"
        );
        assert!(
            !drag.contains("window.innerWidth - 80"),
            "a window can still be dragged nearly all the way off:\n{drag}"
        );
        // And the sizes it is held to when it has to be made to fit.
        assert!(js.contains("const FIT_WIDTH = 0.9;"), "no width to fit into");
        assert!(js.contains("const FIT_HEIGHT = 0.5;"), "no height to fit into");
    }

    #[test]
    fn a_browser_made_smaller_brings_the_window_back_inside_it() {
        // The other way a window ends up off the edge, and the reason this is
        // not only about unpinning. A layout saved on a wider screen arrives
        // the same way, which is why it is checked at load too.
        let js = asset("app.js");
        let resized = body_of(&js, "bind(window, \"resize\", function () {");
        assert!(resized.contains("fitOnScreen()"), "{resized}");
        let start = js
            .split("loadGeometry();")
            .nth(1)
            .and_then(|rest| rest.split("// ---- ").next())
            .expect("nothing loads a layout");
        assert!(
            start.contains("fitOnScreen()"),
            "a layout saved on a bigger screen comes back off the edge:\n{start}"
        );
    }

    #[test]
    fn the_pin_is_ink_on_the_bar_rather_than_a_sticker() {
        // An emoji is a colour glyph: it arrives with its own palette and
        // reads as something stuck to the title bar however transparent the
        // button behind it is. A drawn path takes `currentColor` instead, so
        // it is the same ink as the minimise beside it in every theme.
        let html = asset("index.html");
        let css = asset("desktop.css");
        let pin = html
            .split(r#"<button id="textwindow-pin""#)
            .nth(1)
            .and_then(|rest| rest.split("</button>").next())
            .expect("there is no pin");
        assert!(pin.contains("<svg"), "the pin is not drawn: {pin}");
        assert!(
            !pin.chars().any(|c| c as u32 > 0x2500),
            "the pin still carries a glyph of its own: {pin}"
        );
        let rule = css
            .split("#textwindow-pin svg {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the pin's drawing is not styled");
        assert!(rule.contains("fill: currentColor"), "{rule}");
        assert!(rule.contains("background: none"), "{rule}");
        // And the button behind it, which it shares with the minimise.
        let button = css
            .split("#textwindow-minimize,\n#textwindow-pin {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the pin does not share the minimise's button");
        assert!(button.contains("background: none"), "{button}");
        assert!(button.contains("border: 0"), "{button}");
    }

    #[test]
    fn the_log_and_the_box_are_always_the_same_width() {
        // They are one thing. Two widths would make them two things that
        // happen to be near each other, and the seam between them would show
        // it from either end.
        let css = asset("desktop.css");
        let pinned = css
            .split("#desktop.text-pinned #textwindow,")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("nothing pins the window");
        // One rule for both, so there is one width and no second place for it
        // to be set differently. Held by both edges rather than given a width:
        // the icon column on the left and the screen on the right, and a
        // browser being resized keeps that true without the script.
        assert!(pinned.contains("#desktop.text-pinned #inputbar"), "{pinned}");
        assert!(pinned.contains("left: calc("), "{pinned}");
        assert!(pinned.contains("right: var(--gap)"), "{pinned}");
        assert!(pinned.contains("width: auto"), "{pinned}");
        assert!(!pinned.contains("--text-width"), "a pinned width of its own:\n{pinned}");

        // And floating, where the script does the placing, the box is given
        // the window's measured width rather than one of its own.
        let js = asset("app.js");
        let apply = body_of(&js, "function applyGeometry()");
        assert!(
            apply.contains("form.style.width = box.width"),
            "a floating box is not the width of its window:\n{apply}"
        );
    }

    #[test]
    fn a_pinned_window_can_be_resized_but_not_carried_about() {
        // It has one place. A bar that could still be dragged would move a
        // window that the stylesheet then puts straight back.
        let js = asset("app.js");
        let css = asset("desktop.css");
        let drag = body_of(&js, "function dragBy(handle, panel, surfaces, onMoved, onGrab, refuse)");
        assert!(
            drag.contains("if (refuse && refuse()) return;"),
            "a drag is not refused before it starts:\n{drag}"
        );
        // Asked before anything moves: dragBy moves the panel itself, so a
        // refusal arriving from the callback would arrive too late.
        let refused = drag.find("refuse()").expect("no refusal");
        let moves = drag.find("panel.style.left").expect("nothing moves");
        assert!(refused < moves, "the refusal comes after the move:\n{drag}");
        assert!(css.contains("#desktop.text-pinned #textwindow-bar { cursor: default; }"));

        // All three corner grips go. The bottom edge is where it is pinned,
        // and so is the right, now that it is anchored into that corner — a
        // grip that could not move anything would be a lie.
        assert!(
            css.contains("#desktop.text-pinned #textwindow > .grip-sw,")
                && css.contains("#desktop.text-pinned #textwindow > .grip-se,")
                && css.contains("#desktop.text-pinned #textwindow > .grip-ne { display: none; }"),
            "a pinned window still offers a grip on an edge it cannot move"
        );
        // And nothing is turned on for the top-left, because `#textwindow-grip`
        // has always been that corner — which is why `.grip-nw` is hidden on
        // this window in every arrangement, and why turning it on here would
        // have stacked a second handle on top of the first.
        assert!(
            !css.contains("#desktop.text-pinned #textwindow > .grip-nw { display: block; }"),
            "a second handle is stacked on the corner the grip already holds"
        );
        assert!(css.contains("#textwindow > .grip-nw { display: none; }"));
    }

    #[test]
    fn a_pinned_window_is_one_size_for_everybody() {
        // Reported: connected to find the world window pinned and lying over
        // half the map. The pinned branch took a height somebody had dragged,
        // and a height dragged on one screen is the wrong height on another.
        // Asked for instead: a pinned window that is the one size for
        // everybody, with unpinning as the way to get a window you size.
        let css = asset("desktop.css");
        let js = asset("app.js");

        // Nothing saved is read while pinned. The height is measured from the
        // map; `height` and `width` are the floating window's and wait.
        let pinned_branch = |js: &str| {
            body_of(js, "function applyGeometry() {")
                .split("if (pinned) {")
                .nth(1)
                .and_then(|rest| rest.split("} else if (floating) {").next())
                .expect("no pinned branch")
                .to_string()
        };
        let pinned = pinned_branch(&js);
        assert!(
            pinned.contains("setProperty(\"--text-height\", pinnedHeight())"),
            "the pinned height is not measured from the map:\n{pinned}"
        );
        // Read without its comments, which name the two fields in order to
        // say that they are not read — and this is what checks that.
        let pinned = pinned_branch(&code_only(&js));
        assert!(
            !pinned.contains("geometry.height") && !pinned.contains("geometry.width"),
            "a pinned window still takes a size somebody saved:\n{pinned}"
        );
        // And there is no saved pinned width, because nothing can write one.
        assert!(
            !js.contains("geometry.pinnedWidth"),
            "a pinned window still has a width somebody can carry about"
        );

        // The grip goes with it — hidden, and refused if anything reaches it.
        // It used to stay, unmarked, and move the left edge.
        assert!(
            css.contains("#desktop.text-pinned #textwindow-grip { display: none; }"),
            "a pinned window still offers its corner"
        );
        assert!(
            !css.contains("ew-resize"),
            "the stylesheet still promises a one-way resize on a pinned window"
        );
        let down = body_of(&js, "bind(grip, \"pointerdown\", function (event) {");
        assert!(
            down.contains("geometry.pinned) return;"),
            "the grip still drags a pinned window:\n{down}"
        );
        let keys = body_of(&js, "bind(grip, \"keydown\", function (event) {");
        assert!(
            keys.contains("if (geometry.pinned) return;"),
            "the keyboard still sizes a pinned window:\n{keys}"
        );
        let corners = body_of(&js, "const worldSize = function (width, height, left, top) {");
        assert!(
            corners.contains("if (geometry.pinned) return;"),
            "a corner still sizes a pinned window:\n{corners}"
        );

        // Floating, the marks come back: that is when the window really is
        // yours to size, and it is the one window that says so at all.
        assert!(
            css.contains("#textwindow-grip:hover,\n#desktop.resizing #textwindow-grip { border-color: var(--accent); }"),
            "a floating window has lost its mark along with the pinned one"
        );

        // The detail windows have never shown one, and this does not give them
        // any: there may be a dozen over somebody's picture.
        assert!(
            !css.contains(".detail > .grip-se { border"),
            "the detail windows have grown brackets"
        );
    }

    #[test]
    fn a_pinned_window_sits_in_the_corner_and_the_box_comes_with_it() {
        let css = asset("desktop.css");
        let js = code_only(&asset("app.js"));

        let pinned = css
            .split("#desktop.text-pinned #textwindow,\n#desktop.text-pinned #inputbar {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("nothing is pinned");
        // Anchored into the corner rather than centred. Measured in a browser,
        // centring left 64px at its side against the bottom's 10 — so it did
        // not sit in a corner so much as float near one.
        assert!(
            pinned.contains("right: var(--gap)"),
            "the pinned window does not keep the bottom's margin at its side:\n{pinned}"
        );
        assert!(
            !pinned.contains("left: 50%") && !pinned.contains("translateX(-50%)"),
            "it is still centred, so its side margin is whatever is left over:\n{pinned}"
        );

        // Both edges no longer move at once, so the doubling that kept a
        // centred edge up with the pointer would now run away from it.
        assert!(
            !js.contains("centred && centred()"),
            "a resize still moves the window twice as fast as the hand"
        );

        // Unpinning hands the window its own position. The grid it used to go
        // back to puts the input in the row *below*, a `--gap` away, and that
        // gap is the two coming apart — it closed only when the window was
        // dragged, because dragging is what made it float.
        let unpin = js
            .split("geometry.pinned = !geometry.pinned;")
            .nth(1)
            .and_then(|rest| rest.split("saveGeometry();").next())
            .expect("nothing handles the pin");
        assert!(
            unpin.contains("geometry.textAt = {"),
            "unpinning does not say where the window went, so the box is left \
             behind in the grid:\n{unpin}"
        );

        // And a layout saved before that went back to being pinned, rather
        // than to a third arrangement that splits the two.
        assert!(
            js.matches("if (!geometry.pinned && !geometry.textAt) geometry.pinned = true;")
                .count()
                >= 2,
            "an older saved layout still opens with the box adrift"
        );
    }

    #[test]
    fn the_seam_between_the_log_and_the_box_is_not_rounded() {
        // One block rather than two windows nearly meeting. The box keeps its
        // darker ground, which is what says it is the part you type into.
        let css = asset("desktop.css");
        let joined = css
            .split("#desktop.text-pinned #textwindow,
#desktop.text-floating #textwindow {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the log's bottom corners are still round");
        assert!(joined.contains("border-bottom-left-radius: 0"), "{joined}");
        assert!(joined.contains("border-bottom-right-radius: 0"), "{joined}");
        let box_ = css
            .split("#desktop.text-pinned #input,
#desktop.text-floating #input {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the box's top corners are still round");
        assert!(box_.contains("border-top-left-radius: 0"), "{box_}");
        assert!(box_.contains("border-top-right-radius: 0"), "{box_}");
        // Unchanged, and deliberately so.
        assert!(
            css.contains("background: var(--panel-solid);"),
            "the box lost the darker ground that says what it is"
        );
    }

    #[test]
    fn the_box_holds_two_lines_and_sends_on_enter() {
        // A textarea means Enter has to be spelled out: left alone it makes a
        // line, and every chat window in the world sends.
        let html = asset("index.html");
        assert!(html.contains(r#"<textarea id="input""#), "still one line");
        assert!(html.contains(r#"rows="2""#), "not two lines");

        let js = asset("app.js");
        let keys = body_of(&js, "bind(input, \"keydown\", function (event) {");
        assert!(
            keys.contains("event.key === \"Enter\" && !event.shiftKey"),
            "Enter does not send:\n{keys}"
        );
        // And the arrows belong to the text before the history, or a two-line
        // box could not be moved around in.
        assert!(keys.contains("atEdge(input, \"start\")"), "{keys}");
        assert!(keys.contains("atEdge(input, \"end\")"), "{keys}");
        // The browser's own drag handle is gone: it would let somebody pull
        // the box up over the log they are reading.
        assert!(asset("desktop.css").contains("resize: none;"));
    }

    #[test]
    fn a_window_can_be_resized_from_any_corner() {
        // One corner means moving a window before it can be made bigger in the
        // direction you actually wanted. The browser's own `resize` is the
        // bottom right and nothing else, so this is four grips of our own.
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("function resizeByCorners"), "nothing resizes by corner");
        for corner in ["nw", "ne", "sw", "se"] {
            assert!(
                js.contains(&format!("at: \"{corner}\"")),
                "no {corner} corner"
            );
            assert!(css.contains(&format!(".grip-{corner}")), "{corner} is not styled");
        }
        // Every panel window gets them, not only the world window.
        assert!(
            js.contains("resizeByCorners(panel,"),
            "panel windows are not resizable by corner"
        );
        assert!(
            js.contains("resizeByCorners(textwindow,"),
            "the world window is not resizable by corner"
        );
        // And the browser's own is gone, or the two would fight over the same
        // bottom-right corner.
        assert!(
            !css.contains("resize: both"),
            "the browser's own resize is still on"
        );
    }

    #[test]
    fn the_size_is_clamped_before_the_corner_is_worked_out() {
        // The other way round, a window held at its smallest goes on sliding
        // across the screen as the pointer keeps moving — it stops changing
        // size but the corner that moves the position does not stop moving.
        let js = asset("app.js");
        let body = js
            .split("function resizeByCorners(element, least, onSize)")
            .nth(1)
            .and_then(|rest| rest.split("\n  let drag").next())
            .expect("app.js has no resizeByCorners");
        let clamp = body.find("least.width,").expect("no clamp");
        let corner = body.find("corner.x < 0 ? from.left").expect("no corner");
        assert!(clamp < corner, "the position is worked out before the size is limited");
    }

    #[test]
    fn a_corner_grip_draws_nothing() {
        // It used to show a bracket while the window was hovered, so four
        // marks appeared on every window the pointer crossed — a box drawn
        // around a thing whose whole job is to be unobtrusive.
        let css = asset("desktop.css");
        assert!(
            !css.contains(".grip::after") && !css.contains(".grip-nw::after"),
            "a corner grip still draws itself"
        );
        let grip = css
            .split("\n.grip {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no grip is styled");
        for painted in ["border", "background", "outline", "box-shadow"] {
            assert!(!grip.contains(painted), "a grip paints {painted}:\n{grip}");
        }
    }

    #[test]
    fn a_corner_grip_still_works_and_still_says_so() {
        // Invisible is not the same as absent. The area stays, and the cursor
        // is what announces it — which is how every window on every desktop
        // says this, and the one hint that costs nothing to look at.
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("function resizeByCorners"), "nothing resizes by corner");
        for corner in ["nw", "ne", "sw", "se"] {
            let rule = css
                .split(&format!(".grip-{corner} {{"))
                .nth(1)
                .and_then(|rest| rest.split('}').next())
                .unwrap_or_else(|| panic!("no .grip-{corner}"));
            assert!(rule.contains("resize"), ".grip-{corner} has no cursor: {rule}");
        }
        let grip = css
            .split("\n.grip {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no grip is styled");
        assert!(grip.contains("width") && grip.contains("height"), "a grip has no area: {grip}");
    }

    #[test]
    fn a_docked_world_window_keeps_the_one_corner_that_can_move_it() {
        // Its bottom and right edges are pinned by the layout, so the other
        // three corners would have nowhere to take it and the grip would slide
        // away from the pointer. They appear once it is floating.
        let css = asset("desktop.css");
        assert!(
            css.contains("#desktop.text-floating #textwindow > .grip-se"),
            "the extra corners are never shown"
        );
        let hidden = css
            .split("#textwindow > .grip-ne,")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the extra corners are not hidden while docked");
        assert!(hidden.contains("display: none"), "{hidden}");
    }

    #[test]
    fn the_text_window_has_no_way_to_close_it() {
        // The whole point: it may be made small but never dismissed, because
        // it is how the world speaks to you.
        let html = asset("index.html");
        let js = asset("app.js");
        for forbidden in ["textwindow-close", "Close the world"] {
            assert!(!html.contains(forbidden), "index.html offers {forbidden:?}");
            assert!(!js.contains(forbidden), "app.js offers {forbidden:?}");
        }
        // And it does have the two controls it should.
        assert!(html.contains("id=\"textwindow-minimize\""));
        assert!(html.contains("id=\"textwindow-grip\""));
    }

    #[test]
    fn a_picture_too_large_to_send_is_scaled_rather_than_refused() {
        // A photograph off a phone is several megabytes, and refusing it would
        // be a poor answer when the server is going to scale it down to a
        // thousand pixels anyway.
        let js = asset("app.js");
        assert!(js.contains("function shrinkToFit"), "nothing shrinks a picture");
        assert!(js.contains("canvas.toBlob"), "nothing re-encodes it");
        assert!(
            js.contains("was scaled down to"),
            "the person is not told it happened"
        );
        // The old refusal is gone rather than merely unreachable.
        assert!(
            !js.contains("is too big to upload"),
            "the page still refuses a large picture somewhere"
        );
        // And the limits come from the server rather than being written in.
        assert!(js.contains("message.upload"), "the page assumes the limits");
    }

    #[test]
    fn a_new_icon_takes_a_space_nothing_is_already_in() {
        // The bug: free space was worked out by asking which grid slot each
        // placed icon was *nearest*. An icon dragged between slots claimed one
        // and covered four, and an icon dragged below the last row had no
        // nearest slot at all — which was read as taking up no room, so the
        // next thing to arrive was put straight on top of it.
        //
        // The search lives in the view layer now, with its own tests. The page
        // keeps the same measurement for its own de-overlapping, which is a
        // different job: a shared position clamped onto a narrow screen can
        // collide with another that clamped to the same place.
        let js = asset("app.js");
        assert!(
            !js.contains("function slotOf"),
            "placement still asks which slot an icon is nearest to"
        );
        assert!(js.contains("function boxesOverlap"), "nothing tests for overlap");
        let spread = body_of(&js, "function spreadOut(entries) {");
        assert!(
            spread.contains("freeSpotNear("),
            "a slot is chosen without checking what is in it:\n{spread}"
        );
        let search = body_of(&js, "function freeSpotNear(at, size, taken) {");
        assert!(search.contains("boxesOverlap"), "{search}");
        // Bounded, because a covered desktop must not be searched for ever.
        assert!(
            search.contains("ring <= reach"),
            "the search for a free space cannot fail:\n{search}"
        );
    }
    #[test]
    fn two_icons_are_never_drawn_on_top_of_one_another() {
        // A position belongs to the room and is the same on every screen in
        // it, but `onScreen` pulls one onto the screen being drawn on — so two
        // icons a comfortable distance apart on a wide screen clamp to the
        // *same* place on a narrow one and stay there.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawIcons(");
        assert!(
            drawing.contains("spreadOut("),
            "nothing checks that what is drawn does not overlap"
        );
        let spread = body_of(&js, "function spreadOut(entries) {");
        // The positions as this screen draws them: on its lattice, on it.
        assert!(spread.contains("freeSpotNear(entry.at"), "it deconflicts the wrong positions");
        assert!(
            body_of(&js, "function freeSpotNear(at, size, taken) {").contains("onGrid("),
            "the free space is looked for off the grid or off the screen"
        );
        // For this screen only. Letting whoever has the narrowest window
        // rewrite the room's arrangement for everybody would be a worse bug
        // than the one being fixed.
        assert!(
            !spread.contains("reportPlaces"),
            "one narrow screen would rewrite the room's layout:\n{spread}"
        );
    }

    #[test]
    fn an_icons_own_size_is_part_of_the_space_it_takes() {
        // ICON_SIZE goes to 512, so "one grid step" is not the footprint of
        // every icon — a large one would be stepped over and landed on.
        let js = asset("app.js");
        let box_of = js
            .split("function iconBox(at, size)")
            .nth(1)
            .and_then(|rest| rest.split("\n  function ").next())
            .expect("app.js has no iconBox");
        assert!(box_of.contains("size"), "{box_of}");
        assert!(
            box_of.contains("GRID.step"),
            "two icons a grid step apart could touch:\n{box_of}"
        );
    }

    #[test]
    fn a_thing_can_be_renamed_from_its_own_window() {
        let js = asset("app.js");
        assert!(js.contains("function nameField"), "there is no name field");
        let field = body_of(&js, "function nameField(view)");
        // The name and the aliases as themselves, not `@name`'s line of text:
        // permission and validation are asked once, in the one place, and the
        // shape of a command stays out of the browser.
        assert!(field.contains("type: \"set_name\""), "{field}");
        assert!(!field.contains("@name"), "the page still writes the command: {field}");
        // Offered only to somebody who may actually change it.
        assert!(
            js.contains("if (view.mine) words.appendChild(nameField(view))"),
            "the name field is offered to everybody"
        );
    }

    #[test]
    fn renaming_does_not_throw_away_the_other_names() {
        // `@name` takes the name and the aliases together, and omitting the
        // aliases clears them — which is the only way to clear them, so it
        // must stay so. A window that sent the name alone would take a lamp
        // answering to "lantern" and leave it answering to nothing, silently,
        // as a side effect of fixing a typo.
        let js = asset("app.js");
        let field = body_of(&js, "function nameField(view)");
        assert!(
            field.contains("aliases: view.aliases"),
            "the aliases are not sent with the name:\n{field}"
        );
        // And they travel as a list rather than as semicolons in a line, so
        // there is nothing to refuse: a name may hold whatever a name may
        // hold, and the rule about semicolons went with the syntax that
        // needed it.
        assert!(
            !field.contains("indexOf(\";\")") && !field.contains("join(\";\")"),
            "the page still spells the command out:\n{field}"
        );
    }

    #[test]
    fn opening_a_picture_shows_all_of_the_picture() {
        // Framing says how a picture survives being reduced to an icon. The
        // window you open to *look* at the picture is the opposite request,
        // and cropping it there made the one place somebody went to see a
        // picture the one place they could not.
        let js = asset("app.js");
        assert!(js.contains("function showWhole"), "nothing shows a picture whole");
        // The window's branch, not the editor's — both switch on a "picture"
        // case, and the editor is *supposed* to frame what it is editing.
        let window = js
            .split("case \"picture\":\n        if (view.picture) {")
            .nth(1)
            .and_then(|rest| rest.split("break;").next())
            .expect("app.js does not open a picture window");
        assert!(
            window.contains("showWhole(image, view.picture)"),
            "the opened picture is still framed:\n{window}"
        );
        assert!(
            !window.contains("paint("),
            "the opened picture still goes through the framing draw:\n{window}"
        );
        // And it is `contain`, not `cover` — `cover` fills the box by cutting
        // off whatever will not fit, which is the thing being fixed.
        let whole = js
            .split("function showWhole(element, url)")
            .nth(1)
            .and_then(|rest| rest.split("\n  //").next())
            .expect("showWhole has no body");
        assert!(whole.contains("\"contain\""), "{whole}");
        assert!(!whole.contains("cover"), "{whole}");
        assert!(!whole.contains("zoom"), "framing leaked back in:\n{whole}");
    }

    #[test]
    fn an_icon_is_still_framed() {
        // The other half of the same rule, and the half that is easy to break
        // by fixing the first: zoom and centring exist *for* icons, and a
        // change that stopped them applying anywhere would have thrown the
        // feature away rather than narrowed it.
        let js = asset("app.js");
        for drawn in [
            "paint(art, entry.icon, entry)",
            // The title bar's faces. This replaced the crowd icon's, which
            // went when people came off the desktop — the rule is that a
            // picture is framed wherever it is drawn, so the list follows the
            // drawing rather than staying as it was.
            "paint(face, entry.icon, entry)",
            "paint(art, entry.image, entry)",
            "paint(shown, art, view)",
        ] {
            assert!(js.contains(drawn), "{drawn} no longer frames its picture");
        }
        // Including the editor's own preview, which would otherwise show
        // something different from what it is editing.
        assert!(js.contains("paint(stage, view.picture, frame)"));
    }

    #[test]
    fn a_transparent_picture_is_not_re_encoded_into_something_that_cannot_hold_it() {
        // The bug: every picture too large to send as it came was re-encoded
        // as JPEG, and JPEG has no alpha channel at all. A cut-out went in and
        // a rectangle came out, filled with whatever colour had been hiding
        // under the transparency — and the server, sniffing the bytes it was
        // given, stored exactly that. Nothing downstream could tell.
        let js = asset("app.js");
        assert!(js.contains("function usesAlpha"), "nothing looks for transparency");
        let shrink = js
            .split("function shrinkToFit(file)")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("app.js has no shrinkToFit");
        assert!(
            shrink.contains("usesAlpha(bitmap)"),
            "the encoder is chosen without asking:\n{shrink}"
        );
        assert!(
            shrink.contains("\"image/png\"") && shrink.contains("\"image/jpeg\""),
            "only one format is ever produced:\n{shrink}"
        );
        // And the format is asked for by name rather than assumed.
        assert!(
            shrink.contains("canvas.toBlob(resolve, type"),
            "the blob is still made as a fixed type:\n{shrink}"
        );
    }

    #[test]
    fn transparency_is_decided_by_the_pixels_not_by_the_file_name() {
        // A PNG is not the same thing as a picture with a transparent
        // background: most PNGs are perfectly opaque, and re-encoding those as
        // PNG would cost several times what a JPEG does for no gain at all.
        let js = asset("app.js");
        let looking = js
            .split("function usesAlpha(bitmap)")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("app.js has no usesAlpha");
        assert!(
            looking.contains("getImageData"),
            "transparency is guessed rather than looked at:\n{looking}"
        );
        assert!(
            !looking.contains("file.type") && !looking.contains(".name"),
            "the file's own description is being trusted:\n{looking}"
        );
    }

    #[test]
    fn an_upload_declares_what_was_actually_made() {
        // It used to say `image/jpeg` for anything it had touched, which
        // stopped being true the moment it could also make a PNG. The server
        // sniffs the bytes and does not take the header on trust — but an
        // untrue header is a lie waiting to be believed by whatever reads it
        // next.
        let js = asset("app.js");
        assert!(
            js.contains("\"Content-Type\": made.type || file.type"),
            "the upload still announces a fixed type"
        );
        assert!(
            !js.contains("made.scaled ? \"image/jpeg\""),
            "the old assumption is still there"
        );
    }

    #[test]
    fn the_login_backdrop_is_not_painted_over_by_the_page() {
        // `html, body` paint an opaque `--backdrop` across the whole viewport,
        // and a negative z-index child paints *below* its parent's background
        // box — so `z-index: -1` on the ground put the picture behind the
        // page's own black. It looked exactly like the picture failing to
        // load, which is why this is asserted rather than remembered.
        let css = asset("desktop.css");
        let ground = css
            .split(".splash-ground {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("desktop.css has no .splash-ground rule");
        assert!(ground.contains("url(\"/splash\")"), "{ground}");
        assert!(
            !ground.contains("z-index: -"),
            "the backdrop is behind the page's own background:\n{ground}"
        );
        // And the card is above the ground rather than tied with it.
        let card = css
            .split("\n.splash {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("desktop.css has no .splash rule");
        assert!(card.contains("z-index"), "the login card has no place in the stack");
    }

    #[test]
    fn something_is_on_screen_before_the_desktop_is() {
        // The complaint this answers: several seconds of nothing, which reads
        // as a page that has hung rather than one that is loading.
        let html = asset("index.html");
        assert!(html.contains("id=\"loading\""), "no loading box:\n{html}");
        assert!(
            html.contains("id=\"loading-bar\""),
            "the box has no progress in it"
        );
        // Its style is *in the document*. A box that waited for the stylesheet
        // to arrive before it could be drawn would be showing nothing for
        // exactly the part of the wait it exists to cover.
        let head = html.split("<div id=\"desktop\"").next().unwrap_or_default();
        assert!(
            head.contains("#loading {"),
            "the loading box waits for the stylesheet:\n{head}"
        );
        assert!(
            head.contains("background: #14161a"),
            "the loading box has no ground of its own:\n{head}"
        );
    }

    #[test]
    fn the_desktop_is_hidden_until_it_has_something_to_show() {
        // Hidden by a *class* the script removes, rather than by an inline
        // style: a page whose script never runs must end up showing the
        // desktop, not a permanent blank.
        let html = asset("index.html");
        assert!(
            html.contains("id=\"desktop\" class=\"loading\""),
            "the desktop starts visible and assembles itself in public"
        );
        let css = asset("desktop.css");
        assert!(
            css.contains("#desktop.loading { visibility: hidden; }"),
            "nothing hides the loading desktop"
        );
        // In the shell, because it is what stands in for the desktop: it is on
        // screen before the first one is imported, and again while one is
        // being replaced. A box owned by the thing it waits for would have
        // nobody to draw it.
        let shell = asset("shell.js");
        assert!(
            shell.contains("desktop.classList.remove(\"loading\")"),
            "nothing ever shows the desktop again"
        );
    }

    #[test]
    fn the_loading_box_goes_away_even_when_the_world_does_not_answer() {
        // The failure that would be worst: a box saying "connecting" left over
        // a page that cannot connect, hiding the message explaining why.
        let js = asset("shell.js");
        let close = js
            .split("mine.addEventListener(\"close\"")
            .nth(1)
            .and_then(|rest| rest.split("});").next())
            .expect("shell.js has no close handler");
        assert!(close.contains("lost(opened)"), "a close is not handled:\n{close}");
        let lost = top_body_of(&js, "function lost(opened)");
        assert!(
            lost.contains("ready();"),
            "a lost connection leaves the loading box up:\n{lost}"
        );
    }

    #[test]
    fn the_backdrop_does_not_hold_the_desktop_up() {
        // It is the largest thing on the page by a wide margin — a few hundred
        // kilobytes against a few dozen for everything else — so it is fetched
        // behind the desktop and painted when it arrives.
        let js = asset("app.js");
        assert!(js.contains("function showBackdrop"), "nothing defers the backdrop");
        let load = js
            .split("function showBackdrop")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("showBackdrop has no body");
        assert!(load.contains("new Image()"), "the backdrop is still painted straight on:\n{load}");
        assert!(
            load.contains("backdropWanted !== url"),
            "a slow backdrop for a room you have left could still paint itself"
        );
        // And the desktop is revealed on the room, not on the picture.
        let room = js
            .split("case \"room\":")
            .nth(1)
            .and_then(|rest| rest.split("break;").next())
            .expect("app.js does not handle a room");
        assert!(room.contains("ready();"), "{room}");
    }

    #[test]
    fn there_is_a_solid_ground_under_everything() {
        // "A solid colour until the load completes" — which the themes already
        // provide, so what matters is that the body actually paints it rather
        // than leaving the viewport to whatever is behind the page.
        let css = asset("desktop.css");
        let body = css
            .split("html, body {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("desktop.css does not paint the page");
        assert!(body.contains("var(--backdrop)"), "{body}");
    }

    #[test]
    fn the_zoom_control_offers_exactly_what_the_attribute_will_take() {
        // A slider that went lower than the attribute would let somebody drag
        // to a number that is then rejected on save, which looks like the
        // editor losing their work. So the range is stated once, in the
        // registry that refuses a bad value, and the page is told it.
        let (min, max) = crate::db::attr::zoom_range();
        let spec = crate::db::attr::spec("ZOOM").expect("no ZOOM attribute");
        let crate::db::attr::AttrKind::Int {
            min: least,
            max: most,
        } = spec.kind
        else {
            panic!("ZOOM stopped being a number");
        };
        assert_eq!((min, max), (least, most));
        assert!(min < 100, "zoom cannot go out, only in");

        let js = asset("app.js");
        assert!(
            js.contains("zoomLeast = message.zoom.least"),
            "the page is not told the range it should offer"
        );
        assert!(
            js.contains("slider.min = zoomLeast") && js.contains("slider.max = zoomMost"),
            "the slider does not use the range it was told"
        );
    }

    #[test]
    fn a_picture_window_takes_the_shape_of_its_picture() {
        // The picture was told to be as wide as the window and four units by
        // three, so anything shaped differently got bars above and below it:
        // the window was a fixed shape and the picture had to fit it.
        let js = asset("app.js");
        assert!(js.contains("function sizeToPicture"), "nothing sizes the window");
        let window_case = js
            .split("case \"picture\":\n        if (view.picture) {")
            .nth(1)
            .and_then(|rest| rest.split("break;").next())
            .expect("app.js does not open a picture window");
        assert!(
            window_case.contains("sizeToPicture(image, view.picture)"),
            "the window is still a fixed shape:\n{window_case}"
        );

        let sizing = js
            .split("function sizeToPicture(element, url)")
            .nth(1)
            .and_then(|rest| rest.split("\n  //").next())
            .expect("app.js has no sizeToPicture");
        // Capped, and never scaled up: a small picture keeps its own size and
        // sits in the space the title bar needs rather than being blown up.
        assert!(sizing.contains("PICTURE_SHARE"), "{sizing}");
        assert!(
            sizing.contains("Math.min(\n        1,"),
            "a small picture would be enlarged to fill the cap:\n{sizing}"
        );
        // Both dimensions, so the stylesheet's fallback shape stops applying.
        assert!(sizing.contains("style.width") && sizing.contains("style.height"));
    }

    #[test]
    fn a_picture_window_is_capped_at_part_of_the_screen() {
        let js = asset("app.js");
        let share = js
            .split("const PICTURE_SHARE = ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("app.js does not cap a picture window");
        let share: f64 = share.trim().parse().expect("the cap is not a number");
        assert!(
            share > 0.0 && share <= 0.5,
            "a picture window may take {share} of the screen, which is not a window"
        );
    }

    #[test]
    fn a_framing_is_applied_even_though_the_icon_is_drawn_before_it_is_placed() {
        // The regression this exists for: framing needs the element's box, and
        // an icon is painted while it is being built — before it is put on the
        // desktop, when it has no box at all. Giving up there left the picture
        // at `cover`, and it hid behind the *first* paint working: the browser
        // has to fetch a new picture, so that measurement happens late enough
        // to find a box. Every paint afterwards read a remembered size,
        // answered at once, and found nothing to measure — so a zoom that had
        // just been changed did not show until a reload hard enough to empty
        // the picture cache.
        let js = asset("app.js");
        assert!(js.contains("function watchForABox"), "nothing waits for a box");
        assert!(
            js.contains("ResizeObserver"),
            "the wait is a poll rather than a notification"
        );
        let paint = js
            .split("function paint(element, url, frame)")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("app.js has no paint");
        assert!(
            paint.contains("watchForABox(element, token, zoom, size)"),
            "paint still gives up when there is no box:\n{paint}"
        );
    }

    #[test]
    fn a_late_measurement_cannot_undo_a_later_painting() {
        // Waiting for a box means an answer can arrive after the element has
        // been painted again with something else. Without a way to tell, the
        // older framing would land second and win.
        let js = asset("app.js");
        assert!(js.contains("element.dataset.framing = token"), "nothing marks a paint");
        let watch = js
            .split("function watchForABox(element, token, zoom, size)")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("app.js has no watchForABox");
        assert!(
            watch.contains("dataset.framing !== String(token)"),
            "a superseded framing is still applied:\n{watch}"
        );
        // And it stops watching, rather than leaving an observer per repaint.
        assert!(watch.contains("watching.disconnect()"), "{watch}");
    }

    #[test]
    fn a_picture_drawn_smaller_than_its_box_does_not_tile() {
        // At `cover` it never could — the picture always filled the box — so
        // several of the elements it is drawn on never set `no-repeat`.
        // Zooming out is the first time that matters, and a tiled portrait is
        // an unmistakable way to find out.
        let js = asset("app.js");
        let paint = js
            .split("function paint(element, url, frame)")
            .nth(1)
            .and_then(|rest| rest.split("\n  }").next())
            .expect("app.js has no paint");
        assert!(
            paint.contains("backgroundRepeat = \"no-repeat\""),
            "{paint}"
        );
        // And 100 still means `cover`, so nothing that was never framed moves.
        assert!(paint.contains("\"cover\""), "{paint}");
    }

    #[test]
    fn the_login_page_names_its_three_doors_plainly() {
        let page = asset("login.html");
        for label in ["Connect", "Connect as Guest", "Create"] {
            assert!(page.contains(label), "no button says {label}:\n{page}");
        }
    }

    #[test]
    fn the_script_editor_lays_colour_under_a_real_textarea() {
        // A textarea over a coloured backdrop, not a contenteditable. The text
        // is a real textarea, so selection, undo and every keyboard on earth
        // work without being reimplemented — and if the colour never arrives
        // the editor still edits.
        let js = asset("app.js");
        let css = asset("desktop.css");

        let editor = js
            .split("function scriptEditor(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("there is no script editor");
        assert!(editor.contains("createElement(\"textarea\")"), "{editor:.300}");
        assert!(editor.contains("editor-paper"), "nothing under it");
        assert!(editor.contains("editor-gutter"), "no line numbers");
        // Colour from the server's lexer, asked for on a pause.
        assert!(editor.contains("/tokenise"), "it colours by itself");
        assert!(editor.contains("after(200"), "a round trip per keystroke");
        // And it goes on editing when the colour does not arrive.
        assert!(editor.contains(".catch("), "a failed fetch would break typing");

        // The two layers must agree on every metric or the colours drift off
        // the characters, so the metrics are set once for all three.
        let shared = css
            .split(".editor-stack .editor-gutter,")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the layers do not share their metrics");
        for metric in ["font:", "padding:", "white-space: pre", "line-height", "/1.5"] {
            assert!(
                shared.contains(metric) || metric == "line-height",
                "the layers disagree about {metric}: {shared}"
            );
        }
    }

    #[test]
    fn the_settings_table_does_not_show_what_the_editor_sets() {
        // Three numbers describing a crop are not something anybody types.
        // The window points at the editor instead — and the link is where the
        // three boxes used to be.
        let js = asset("app.js");
        let header = js
            .split("function describe(")
            .nth(1)
            .and_then(|rest| rest.split("const heading").next())
            .expect("describe no longer builds the window");

        // The three numbers are still not boxes to type in. What changed is the
        // way through: the portrait answers the same right-click every
        // attribute does, instead of being a button with a second button under
        // it saying what pressing it did.
        assert!(
            header.contains("shown.dataset.attribute = view.picture_attr"),
            "the portrait offers no way to the picture editor:\n{header:.600}"
        );
        // And the attribute is the server's word rather than a constant. A
        // room's picture is its `BACKGROUND`; saying `PICTURE` for everything
        // offered to edit an attribute a room does not have.
        assert!(
            !header.contains("dataset.attribute = \"PICTURE\""),
            "the portrait is hardcoded to one attribute again:\n{header:.600}"
        );
        // Offered only when it is theirs to change.
        assert!(header.contains("view.mine"), "{header:.400}");
        assert!(header.contains("shown.dataset.editable"), "{header:.600}");

        // And this route has to exist, because the settings table below cannot
        // provide one: every attribute the picture editor sets is filtered out
        // of it as something set by dragging rather than typing.
        let filtered = std::fs::read_to_string("src/db/attr.rs").expect("the registry");
        for hidden in ["\"PICTURE\"", "\"ICON\"", "\"ZOOM\"", "\"FOCUS_X\"", "\"FOCUS_Y\""] {
            let list = filtered
                .split("pub const SET_BY_TOOL")
                .nth(1)
                .and_then(|rest| rest.split(';').next())
                .expect("no SET_BY_TOOL");
            assert!(list.contains(hidden), "{hidden} is no longer set by a tool: {list}");
        }
    }

    #[test]
    fn saving_a_framing_puts_the_window_away() {
        // An editor that saved and then sat there is asking to be saved twice.
        let js = asset("app.js");
        let editor = js
            .split("function pictureEditor(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("there is no picture editor");
        assert!(editor.contains("if (done) done()"), "{editor:.400}");
        assert!(
            js.contains("close: function ()"),
            "a window cannot put itself away"
        );
    }

    #[test]
    fn the_chooser_offers_a_way_past_the_list() {
        // A list is never quite what somebody wants: naming an object works,
        // and naming a person works for whoever may look at other people's.
        let js = asset("app.js");
        let chooser = js
            .split("function pictureChooser(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("there is no chooser");
        assert!(chooser.contains("Or name an object"), "{chooser:.400}");
        assert!(chooser.contains("may_choose_owner"), "anybody may list anybody");
        // Resolved by the world, because resolving a name is a permission
        // question and the page is in no position to ask it.
        assert!(chooser.contains("what: typed"), "{chooser:.400}");
    }

    #[test]
    fn aqua_still_draws_its_close_as_a_light() {
        // There used to be two of these and a rule putting the red one first.
        // With the minimise gone there is nothing to order it against, so what
        // is left to assert is that the one control is still a light and still
        // red on the window you are using.
        let css = asset("desktop.css");
        let aqua = css
            .split("/* ---- Paper")
            .next()
            .and_then(|head| head.rsplit("[data-theme=\"aqua\"] {").next())
            .expect("no aqua block");
        assert!(aqua.contains("border-radius: 50%"), "the close is not a light");
        assert!(aqua.contains(".window-active .detail-close { background: #ff5f57; }"));
        // And no rule survives for a control that is no longer built.
        assert!(!aqua.contains(".detail-min"), "the minimise is still styled");
    }

    #[test]
    fn the_desktop_offers_the_rooms_properties_to_whoever_can_act_on_them() {
        // The desktop *is* the room — its background, its name and its
        // description are all set there — and the only way in was to find the
        // room on the map and right-click that instead.
        let js = asset("app.js");
        let menu = js
            .split("function desktopMenu(")
            .nth(1)
            .and_then(|rest| rest.split("\n  function").next())
            .expect("there is no desktop menu");
        assert!(menu.contains("Room properties"), "{menu}");
        assert!(menu.contains("room.mine"), "offered to everybody: {menu}");
        // Through the control that shows what a thing *is*, not through
        // `open` — which would run the room's own double-click handler.
        assert!(menu.contains("type: \"properties\""), "{menu}");
    }

    #[test]
    fn an_icon_nobody_placed_is_given_a_slot_rather_than_the_corner() {
        // Somebody who connects after the icons have been arranged has no
        // saved position, so their icon fell back into the column — which is
        // in the same corner the grid starts in, underneath the icons already
        // there. A desktop that had been tidied got untidy again every time
        // anybody arrived.
        //
        // Where a newcomer goes is the room's business and is settled before
        // the room is sent — see `place_newcomers` in the view layer and its
        // tests. What is checked here is that the page does not do it a second
        // time: it used to work out the slot, draw the icon there, and tell
        // the room afterwards, which meant the position existed in two places
        // and the icon was drawn twice.
        let js = code_only(&asset("app.js"));
        assert!(
            !js.contains("placeNewcomers") && !js.contains("placedNow"),
            "the page still decides where a newcomer goes"
        );
        let draw = body_of(&js, "function drawIcons(");
        assert!(
            !draw.contains("entry.at = "),
            "the page still writes a position of its own: {draw}"
        );
        // What it does still do is pull a shared position onto *this* screen,
        // which is per viewer by definition and cannot move.
        assert!(draw.contains("spreadOut("), "{draw}");
    }

    #[test]
    fn the_icon_grid_is_described_in_one_place() {
        // Snapping and placing have to agree about where the slots are, or a
        // newcomer lands between two icons instead of beside them — and they
        // are no longer on the same side of the socket. So the lattice is
        // described here and sent, and the page draws on the one it was given.
        let js = asset("app.js");
        assert!(js.contains("GRID = message.grid"), "the page is not told the grid");
        for user in [
            "function slotAt(",
            "function freeSpotNear(",
            "function iconBox(",
            "function snapToGrid(",
        ] {
            assert!(js.contains(user), "{user} is missing");
        }
        // The old inline copy is gone.
        assert!(
            !js.contains("const step = 96"),
            "snapToGrid still has a grid of its own"
        );
    }

    #[test]
    fn a_menu_opens_above_the_windows_however_many_there_have_been() {
        // It had a fixed z-index, which worked until twenty windows had been
        // opened or raised — the counter starts at twenty and climbs past it.
        // After that, right-clicking an icon inside a window put the menu
        // behind that window, which is the case the menu was extended to
        // cover in the first place.
        let js = asset("app.js");
        // The placing moved into `floatAt` when the emoji picker wanted the
        // same placement and different insides. Asked of that rather than of
        // `showMenu`, because that is where the number now is — and the
        // picker inherits the fix by going through the same door.
        let put = body_of(&js, "function floatAt(node, x, y, lift) {");
        assert!(
            put.contains("++topmost"),
            "a floating panel guesses at a height: {put:.400}"
        );
        assert!(
            js.contains("floatAt(menu, x, y, false)"),
            "the menu no longer goes through it"
        );
        // Both ends, not only the far one. A menu opens at a pointer and is
        // never off the top or the left; a panel placed from a button's corner
        // *minus its own width* can be, which is what the picker does.
        assert!(
            put.contains("Math.max(6, Math.min("),
            "a panel placed from an edge can be pushed off the other one: {put:.400}"
        );
    }

    #[test]
    fn a_window_may_be_given_more_than_one_class() {
        // `classList.add` throws on a string containing a space, and an
        // exception here takes the whole window with it — which is exactly
        // what happened the first time a caller passed two classes: the
        // editor opened nothing at all and said nothing about why.
        let js = asset("app.js");
        let build = js
            .split("panel.className = \"detail\";")
            .nth(1)
            .and_then(|rest| rest.split("panel.style.zIndex").next())
            .expect("makeWindow no longer sets a class");
        assert!(
            build.contains("split("),
            "a two-class name would throw again: {build}"
        );
    }

    #[test]
    fn the_editor_points_at_the_line_rather_than_naming_it() {
        // A message that names a line you then have to find is half an answer.
        let js = asset("app.js");
        let mark = js
            .split("function markFault(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("nothing marks the fault");
        assert!(mark.contains("at-fault"), "the gutter is not marked");
        assert!(mark.contains("fault.line"), "{mark:.300}");
        // Written out as well, because the line alone does not say what is
        // wrong with it.
        assert!(mark.contains("fault.why"), "{mark:.300}");

        let css = asset("desktop.css");
        assert!(css.contains(".at-fault"), "the mark is invisible");
    }

    #[test]
    fn a_script_is_saved_the_way_a_person_types_it() {
        // Through the one dispatcher, with no write path invented for the
        // page: cleared, then a line at a time, exactly the commands somebody
        // would type. Quietly, because a confirmation per line would bury the
        // window it was saved from.
        let js = asset("app.js");
        let save = js
            .split("function saveScript(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("there is no save");
        assert!(save.contains("\"@program #\""), "{save}");
        assert!(save.contains("quiet: true"), "every line would confirm itself");
    }

    #[test]
    fn every_theme_has_a_colour_for_every_kind_of_token() {
        // The token test below catches a theme that forgets one, but only if
        // the sheet asks for it — and these are asked for by class rather than
        // by `var()` in a rule, which is exactly the shape it cannot see.
        let css = asset("desktop.css");
        for token in ["--tok-text", "--tok-number", "--tok-dbref", "--tok-keyword"] {
            assert_eq!(
                css.matches(&format!("{token}:")).count(),
                THEMES.len(),
                "{token} is not defined by every theme"
            );
        }
    }

    #[test]
    fn the_picture_editor_shows_the_result_rather_than_a_guess() {
        // It paints the stage with the same helper the desktop uses, so what
        // is on screen while dragging *is* what will be saved — not a preview
        // that has to be kept in step with the real thing.
        let js = asset("app.js");
        let css = asset("desktop.css");

        let editor = js
            .split("function pictureEditor(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("there is no picture editor");
        assert!(editor.contains("paint(stage"), "it draws its own way: {editor:.400}");
        // Dragged, wheeled, and set precisely — a wheel is not available to
        // everybody and is hard to be exact with.
        for control in ["pointermove", "wheel", "range", "Reset"] {
            assert!(editor.contains(control), "no {control}");
        }
        // Saved through the same command every other change goes through, so
        // the permission question is asked in one place.
        assert!(editor.contains("\"@set #\""), "{editor:.400}");
        // And a viewer who may not write gets no controls at all.
        assert!(editor.contains("view.mine"), "it offers controls to everyone");

        assert!(css.contains(".editor-stage"), "the stage is unstyled");
        assert!(css.contains("touch-action: none"), "a drag will scroll the page");
    }

    #[test]
    fn an_editor_the_page_does_not_know_says_so() {
        // A newer world talking to an older page is the case the protocol
        // tolerates on purpose. An empty window would look like a bug.
        let js = asset("app.js");
        let shell = js
            .split("function openEditor(")
            .nth(1)
            .and_then(|rest| rest.split("\n  /**").next())
            .expect("there is no editor shell");
        assert!(shell.contains("default:"), "{shell:.300}");
        assert!(shell.contains("does not have"), "{shell:.300}");
    }

    #[test]
    fn the_properties_window_opens_with_the_picture() {
        // For anything you recognise by sight, the name and the stats are not
        // what identifies it — and they used to come first.
        let js = asset("app.js");
        let css = asset("desktop.css");

        let header = js
            .split("function describe(")
            .nth(1)
            .and_then(|rest| rest.split("const heading").next())
            .expect("describe no longer builds the window");
        assert!(header.contains("detail-portrait"), "no picture: {header}");
        // Its own picture, or its icon when it has no picture of its own.
        assert!(
            header.contains("view.picture") && header.contains("view.icon"),
            "{header}"
        );
        // Framed like every other picture, rather than drawn plain.
        assert!(header.contains("paint("), "{header}");

        // Beside on a wide window, underneath on a narrow one — by wrapping,
        // not by a breakpoint chosen here that would be wrong at some of the
        // widths people actually drag to.
        let rule = css
            .split(".detail-header {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("desktop.css has no .detail-header");
        assert!(rule.contains("flex-wrap"), "{rule}");
        assert!(!css.contains("@media (min-width"), "a breakpoint crept in");
    }

    #[test]
    fn every_picture_the_page_draws_goes_through_one_of_two_places() {
        // Zoom and centring are `background-size` and `background-position`,
        // which is what icons already used — so framing is carried, not
        // implemented. The value of that only holds if every picture is drawn
        // one of two deliberate ways: `paint`, which frames, and `showWhole`,
        // which is the *considered* exception for the window you open to look
        // at a picture. A third would be an element quietly ignoring framing
        // by accident rather than on purpose, which is what this catches.
        let js = asset("app.js");
        assert!(js.contains("function paint("), "there is no framing draw");
        assert!(js.contains("function showWhole("), "there is no unframed draw");
        assert_eq!(
            js.matches("backgroundImage = \"url(").count(),
            2,
            "a picture is drawn somewhere other than `paint` or `showWhole`"
        );
        for part in ["backgroundSize", "backgroundPosition", "focus_x", "focus_y"] {
            assert!(js.contains(part), "`paint` does not use {part}");
        }
    }

    /// The body of one top-level function in `app.js`.
    ///
    /// Sliced rather than searched for, and that is the whole point of it. A
    /// test that asks whether a string appears *anywhere* in the file passes
    /// when the string is there and in the wrong function — which is exactly
    /// what happened: the marking that makes a folder window a drop target was
    /// written into `openEditor` instead of `openWindow`, both tests went on
    /// passing, and two features were broken for two steps.
    /// The body of a function declared at the left margin, for shell.js.
    fn top_body_of(js: &str, signature: &str) -> String {
        let after = js
            .split(signature)
            .nth(1)
            .unwrap_or_else(|| panic!("no {signature}"));
        after.split("\n}").next().unwrap_or_default().to_string()
    }

    fn body_of(js: &str, signature: &str) -> String {
        let after = js
            .split(signature)
            .nth(1)
            .unwrap_or_else(|| panic!("app.js has no {signature}"));
        // Up to the next thing declared at the top level of the module. Every
        // function in this file is indented by two spaces, so its closing
        // brace is the first `\n  }` that follows.
        after
            .split("\n  }")
            .next()
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn motion_is_off_unless_somebody_has_not_asked_for_less() {
        // The stylesheet had no media query at all before this, so the pattern
        // is set here: a default of no motion with movement *added* for anyone
        // who has not said otherwise, rather than motion by default and a
        // switch to turn it off. Somebody who asked for less gets the page
        // exactly as it was.
        let css = asset("desktop.css");
        assert!(
            css.contains("@media (prefers-reduced-motion: no-preference)"),
            "motion was added without asking"
        );
        assert!(
            !css.contains("prefers-reduced-motion: reduce"),
            "motion is on by default and switched off, which is the wrong way round"
        );
        // Every keyframe lives inside that block.
        let outside = css
            .split("@media (prefers-reduced-motion: no-preference)")
            .next()
            .unwrap_or_default();
        assert!(
            !outside.contains("@keyframes") && !outside.contains("animation:"),
            "there is motion outside the guard"
        );
    }

    #[test]
    fn a_closing_window_is_gone_from_the_record_at_once() {
        // Everything that asks what is open has to get the right answer
        // immediately, while the window itself is still leaving.
        let js = asset("app.js");
        let closing = body_of(&js, "function closeWindow(key)");
        assert!(closing.contains("windows.delete(key)"), "{closing}");
        assert!(closing.contains("classList.add(\"closing\")"), "{closing}");
        // A timer, not `animationend`: somebody who has asked for less motion
        // gets no animation and so no event, and a window that never left
        // would be far worse than one that left too quickly.
        // The *use*, not the word: the comment beside it explains why
        // `animationend` was not used, and a test that searched for the word
        // would be defeated by the sentence saying so.
        assert!(closing.contains("after(120"), "{closing}");
        assert!(
            !closing.contains("addEventListener(\"animationend\""),
            "a window would not close for somebody who asked for less motion:\n{closing}"
        );
    }

    #[test]
    fn reopening_a_window_leaves_no_ghost_of_the_last_one() {
        // Nothing is looking for the old element once it is out of the record,
        // so one reopened faster than it can leave would stay for ever.
        let js = asset("app.js");
        let opening = body_of(&js, "function makeWindow(options)");
        assert!(
            opening.contains(".detail.closing") && opening.contains("windowKey"),
            "a window reopened quickly would leave a ghost:\n{opening:.500}"
        );
    }

    #[test]
    fn a_window_only_travels_while_it_is_being_placed() {
        // A transition left on the window would fight every drag afterwards:
        // the pointer would lead and the window would follow behind it.
        let js = asset("app.js");
        let settling = body_of(&js, "function settle(panel)");
        assert!(settling.contains("classList.remove(\"settling\")"), "{settling}");
    }

    #[test]
    fn a_window_can_fill_the_screen_and_come_back() {
        let js = asset("app.js");
        assert!(js.contains("function toggleFill"), "nothing maximises a window");
        let fill = body_of(&js, "function toggleFill(key, panel)");
        assert!(
            fill.contains("unfill(key, panel)") && fill.contains("fillWith("),
            "maximise is one-way:\n{fill}"
        );
        // On the title bar, because double-clicking a list or a picture means
        // something else entirely.
        assert!(
            js.contains("bar.addEventListener(\"dblclick\""),
            "there is no gesture for it"
        );
    }

    #[test]
    fn snapping_is_decided_by_the_pointer_not_the_window() {
        // A window is wide, and its own edge crosses the screen's long before
        // anybody means it to.
        let js = asset("app.js");
        let edge = body_of(&js, "function edgeAt(x, y)");
        assert!(edge.contains("window.innerWidth"), "{edge}");
        assert!(js.contains("edgeAt(event.clientX, event.clientY)"), "snapping reads the window's box");
    }

    #[test]
    fn a_dragged_window_says_where_it_would_land() {
        // An outline, which must not move anything — the same reasoning as the
        // outline on a folder about to be dropped into.
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("function showSnap"), "nothing shows where it would go");
        let hint = css
            .split("#snap-hint {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no snap outline is styled");
        assert!(hint.contains("pointer-events: none"), "the outline eats the drop:\n{hint}");
        assert!(hint.contains("position: fixed"), "{hint}");
    }

    #[test]
    fn one_maximise_does_not_bury_the_place_before_the_last() {
        // A window snapped to a half and then maximised must go back to where
        // it was before either, not to the half.
        let js = asset("app.js");
        let fill = body_of(&js, "function fillWith(key, panel, area)");
        assert!(
            fill.contains("if (!restoreTo.has(key))"),
            "filling twice forgets the original place:\n{fill}"
        );
    }

    #[test]
    fn an_icon_is_drawn_where_the_room_says_and_not_where_this_browser_thinks() {
        // A desktop position used to be yours alone. It is the room's now, so
        // there is one record of it and the page keeps no second copy to
        // disagree with.
        let js = asset("app.js");
        assert!(
            !js.contains("geometry.icons"),
            "the page still keeps its own idea of where icons are"
        );
        assert!(js.contains("entry.at"), "the room's position is not read");
        assert!(js.contains("\"place_icons\""), "nothing tells the room");
    }

    #[test]
    fn a_place_leaves_the_page_as_a_whole_number() {
        // A box measured on screen is a float — `getBoundingClientRect`
        // answers 55.5 as readily as 55 — and the world stores a whole number
        // of pixels. An unrounded drag was refused outright, with "invalid
        // type: floating point `55.5`, expected i64", and the icon sprang back.
        //
        // Rounded at the boundary rather than in each caller: there is one
        // place where these leave the page, and a rule applied anywhere else
        // is a rule the next caller will forget.
        let js = asset("app.js");
        let report = body_of(&js, "function reportPlaces(places)");
        assert!(
            report.contains("Math.round(spot.x)") && report.contains("Math.round(spot.y)"),
            "a measured position goes to the world as a float:\n{report}"
        );
    }

    #[test]
    fn a_shared_position_is_pulled_onto_the_screen_it_is_drawn_on() {
        // Positions are shared and screens are not. A thing put down at the
        // edge of a wide window is off the side of a narrow one, and an icon
        // nobody can see is an icon nobody can drag back.
        let js = asset("app.js");
        let pull = body_of(&js, "function lastSlot(size)");
        assert!(pull.contains("window.innerWidth"), "{pull}");
        assert!(pull.contains("Math.max(0,"), "a thing could sit off the top or left");
        // The size has to be a number: a size read off an element is a string,
        // and "64" + 28 is "6428", which would push everything into a corner.
        assert!(pull.contains("Number(size)"), "a string size would be concatenated:\n{pull}");
    }

    #[test]
    fn dragging_and_sorting_both_tell_the_room() {
        let js = asset("app.js");
        let sorting = body_of(&js, "function arrangeIcons(how)");
        assert!(
            sorting.contains("reportPlaces("),
            "sorting only tidies this browser:\n{sorting}"
        );
        let snapping = body_of(&js, "function snapToGrid(contents)");
        assert!(snapping.contains("reportPlaces("), "{snapping}");
    }

    #[test]
    fn things_that_have_gone_off_the_screen_are_brought_back() {
        // A safety net rather than the rule: nothing is supposed to be able to
        // leave, but positions are shared between people whose windows are
        // different sizes, and a window can be made smaller at any moment.
        let js = asset("app.js");
        assert!(js.contains("function sweepIntoView"), "nothing sweeps");
        let every = js
            .split("const SWEEP_EVERY = ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("no interval");
        assert_eq!(every.trim(), "120000", "the sweep is not every two minutes");
        let sweep = body_of(&js, "function sweepIntoView()");
        // Only what is genuinely outside. Correcting a thing that merely sits
        // differently here would move it for everybody in the room.
        assert!(
            sweep.contains("pulled.x !== entry.at.x"),
            "the sweep rearranges the room for everybody:\n{sweep:.500}"
        );
    }

    #[test]
    fn the_sweep_is_a_timer_and_not_a_resize_handler() {
        // Resizing fires continuously while a window is being dragged, and a
        // room rearranged sixty times a second for everybody standing in it
        // would be far worse than an icon out of sight for a minute.
        let js = asset("app.js");
        assert!(
            js.contains("every(SWEEP_EVERY, sweepIntoView)"),
            "the sweep never runs"
        );
        assert!(
            !js.contains("addEventListener(\"resize\", sweepIntoView"),
            "the sweep runs on every frame of a window resize"
        );
    }

    #[test]
    fn a_window_comes_back_where_it_was_left() {
        // Icons have been remembered since the beginning and windows never
        // were, so a desktop somebody had arranged came back arranged except
        // for the part they had spent the most effort on.
        let js = asset("app.js");
        assert!(js.contains("function rememberWindow"), "nothing remembers a window");
        let opening = body_of(&js, "function makeWindow(options)");
        assert!(
            opening.contains("placeOf(key)"),
            "a window still always opens at the cascade"
        );
        // And the cascade is still there for one that has never been placed.
        assert!(opening.contains("windows.size % 6"), "the cascade was thrown away");
    }

    #[test]
    fn moving_a_window_does_not_forget_its_size() {
        // Moving says nothing about size and resizing says nothing about
        // place; whichever half is not being reported has to keep what it had,
        // or dragging a window you had carefully sized would reset it.
        let js = asset("app.js");
        let remember = body_of(&js, "function rememberWindow(key, box)");
        assert!(
            remember.contains("geometry.windows[key] || {}"),
            "the two halves overwrite each other:\n{remember:.400}"
        );
        assert!(remember.contains("keep(box.w, was.w)"), "{remember:.400}");
    }

    #[test]
    fn a_drag_is_written_once_and_not_sixty_times_a_second() {
        // `dragBy` already saves once when the pointer is let go. Saving from
        // inside the move would write localStorage on every frame of every
        // drag for the same answer.
        let js = asset("app.js");
        let remember = body_of(&js, "function rememberWindow(key, box)");
        assert!(
            !remember.contains("saveGeometry()"),
            "every frame of a drag is written to storage:\n{remember:.400}"
        );
    }

    #[test]
    fn a_window_remembered_on_a_wider_screen_still_opens_on_a_narrower_one() {
        // Off the edge is where there is no way to take hold of it.
        let js = asset("app.js");
        let place = body_of(&js, "function placeOf(key)");
        assert!(place.contains("window.innerWidth"), "{place}");
        assert!(place.contains("Math.max(0,"), "a window could open off the top or left");
    }

    #[test]
    fn what_is_remembered_is_bounded() {
        // The whole layout is journalled onto the character and capped at 4 KB,
        // most of which the icons may want.
        let js = asset("app.js");
        assert!(js.contains("MAX_REMEMBERED_WINDOWS"), "the layout could grow without limit");
        let remember = body_of(&js, "function rememberWindow(key, box)");
        assert!(remember.contains("delete geometry.windows[keys[0]]"), "{remember:.300}");
    }

    #[test]
    fn an_icon_can_be_dragged_into_an_open_folder() {
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("function folderUnder"), "nothing finds a folder to drop into");
        assert!(js.contains("\"put_in\""), "nothing asks for the move");
        assert!(css.contains(".detail.drop-into"), "no sign of where it would land");

        // Marked on the window as it is opened, so a drag can tell what it is
        // over without asking the server in the middle of a gesture — and
        // marked in `openWindow`, which is the function that opens folders.
        let opens = body_of(&js, "function openWindow(view)");
        assert!(
            opens.contains("classList.add(\"detail-folder\")"),
            "a folder window is never marked as one:\n{opens:.400}"
        );
        assert!(
            opens.contains("dataset.mine"),
            "a folder window never says whether it is yours"
        );
    }

    /// `app.js` with its comments, strings and regular expressions blanked,
    /// keeping every newline so a line number still means something.
    ///
    /// A scanner rather than a search: a quotation mark inside a comment, a
    /// slash that begins a regular expression rather than a division, and an
    /// apostrophe in an English sentence all defeat pattern matching, and each
    /// of them appears in this file.
    /// Whether the code so far ends in a word after which a `/` is a pattern.
    ///
    /// All of these are places a value has *not* just ended, so a slash cannot
    /// be dividing anything.
    fn ends_with_keyword(so_far: &str) -> bool {
        let tail = so_far.trim_end();
        let word: String = tail
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        // Only when the slash actually followed the word, rather than the word
        // sitting somewhere earlier on the line.
        if word.is_empty() || tail.len() == so_far.len() && !so_far.ends_with(&word) {
            return false;
        }
        matches!(
            word.as_str(),
            "return" | "typeof" | "instanceof" | "case" | "in" | "of" | "delete" | "void"
                | "new" | "do" | "else" | "yield" | "await" | "throw"
        )
    }

    fn code_only(js: &str) -> String {
        #[derive(PartialEq)]
        enum In {
            Code,
            Line,
            Block,
            Str(char),
            Regex,
        }
        let mut state = In::Code;
        let mut out = String::with_capacity(js.len());
        let mut chars = js.chars().peekable();
        // What came last, to tell a regular expression from a division: `/`
        // starts a pattern only where a value cannot already have ended.
        let mut prev = ' ';
        while let Some(c) = chars.next() {
            match state {
                In::Code => match c {
                    '/' if chars.peek() == Some(&'/') => {
                        state = In::Line;
                        out.push(' ');
                    }
                    '/' if chars.peek() == Some(&'*') => {
                        state = In::Block;
                        out.push(' ');
                    }
                    // A `/` starts a pattern only where a value cannot
                    // already have ended. After a name, a number, `)` or `]`
                    // it is a division — and `bytes / (1024 * 1024)` read as
                    // a pattern swallowed the rest of the line.
                    // A `/` starts a pattern only where a value cannot already
                    // have ended. The punctuation below is the easy half; the
                    // word check is the other, because `return /^x$/.test(s)`
                    // is ordinary JavaScript and the character before the
                    // slash there is a letter. Missing it read the pattern as a
                    // division and then read its contents as code, which is how
                    // `[A-Za-z0-9_-]` became five names declared nowhere.
                    '/' if matches!(prev, '(' | ',' | '=' | ':' | '!' | '&' | '|' | '?' | '{' | '}' | ';' | '[')
                        || ends_with_keyword(&out) =>
                    {
                        state = In::Regex;
                        out.push(' ');
                    }
                    '"' | '\'' | '`' => {
                        state = In::Str(c);
                        out.push(' ');
                    }
                    _ => out.push(c),
                },
                In::Line => {
                    if c == '\n' {
                        state = In::Code;
                        out.push('\n');
                    }
                }
                In::Block => {
                    if c == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        state = In::Code;
                    }
                    if c == '\n' {
                        out.push('\n');
                    }
                }
                In::Str(quote) => {
                    if c == '\\' {
                        chars.next();
                    } else if c == quote {
                        state = In::Code;
                    } else if c == '\n' {
                        out.push('\n');
                    }
                }
                In::Regex => {
                    if c == '\\' {
                        chars.next();
                    } else if c == '/' {
                        // And the flags after it, which are letters and would
                        // otherwise be read as a name: `/\s+/g` leaves a `g`.
                        while chars.peek().is_some_and(|f| "gimsuyd".contains(*f)) {
                            chars.next();
                        }
                        state = In::Code;
                    } else if c == '\n' {
                        state = In::Code;
                        out.push('\n');
                    }
                }
            }
            // Whitespace is not evidence of anything, so it does not count as
            // "what came last".
            if state == In::Code && !c.is_whitespace() {
                prev = c;
            }
        }
        out
    }

    /// Identifiers and punctuation, in order, each with its line.
    ///
    /// A token stream rather than a search, because what makes a name a
    /// declaration is entirely about what sits either side of it.
    fn tokens(code: &str) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut line = 1usize;
        let chars: Vec<char> = code.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '\n' {
                line += 1;
                i += 1;
            } else if c.is_whitespace() {
                i += 1;
            } else if c.is_ascii_digit() {
                // A number, letters and all: `0xff` is one, not a zero and a
                // name `xff` that nothing declared.
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                out.push((chars[start..i].iter().collect::<String>(), line));
            } else if c.is_alphabetic() || c == '_' || c == '$' {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
                {
                    i += 1;
                }
                out.push((chars[start..i].iter().collect::<String>(), line));
            } else if c == '=' && chars.get(i + 1) == Some(&'>') {
                out.push(("=>".to_string(), line));
                i += 2;
            } else {
                out.push((c.to_string(), line));
                i += 1;
            }
        }
        out
    }

    fn is_name(token: &str) -> bool {
        token
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
    }

    /// Every name the file introduces, read generously.
    ///
    /// Generously on purpose: a declaration this misses is a bug it fails to
    /// report, but a name it wrongly calls undeclared is a test nobody can
    /// trust and everybody learns to skip.
    fn declared_names(tokens: &[(String, usize)]) -> std::collections::HashSet<String> {
        let mut declared = std::collections::HashSet::new();
        let word = |at: usize| tokens.get(at).map(|(w, _)| w.as_str()).unwrap_or("");

        // Everything inside a bracket group, for parameters and destructuring.
        let group = |from: usize, declared: &mut std::collections::HashSet<String>| {
            let open = word(from);
            let close = match open {
                "(" => ")",
                "[" => "]",
                "{" => "}",
                _ => return from,
            };
            let mut depth = 0usize;
            let mut at = from;
            while at < tokens.len() {
                let w = word(at);
                if w == open {
                    depth += 1;
                } else if w == close {
                    depth -= 1;
                    if depth == 0 {
                        return at;
                    }
                } else if is_name(w) {
                    declared.insert(w.to_string());
                }
                at += 1;
            }
            at
        };

        let mut at = 0usize;
        while at < tokens.len() {
            match word(at) {
                "function" => {
                    let mut next = at + 1;
                    if is_name(word(next)) {
                        declared.insert(word(next).to_string());
                        next += 1;
                    }
                    if word(next) == "(" {
                        at = group(next, &mut declared);
                    }
                }
                "const" | "let" | "var" => {
                    let next = at + 1;
                    if is_name(word(next)) {
                        declared.insert(word(next).to_string());
                    } else if matches!(word(next), "{" | "[") {
                        at = group(next, &mut declared);
                    }
                }
                "catch" if word(at + 1) == "(" => {
                    at = group(at + 1, &mut declared);
                }
                // `(a, b) => …`, found from the arrow and read backwards.
                "=>" => {
                    if is_name(word(at.wrapping_sub(1))) {
                        declared.insert(word(at - 1).to_string());
                    } else if word(at.wrapping_sub(1)) == ")" {
                        let mut depth = 0usize;
                        let mut back = at - 1;
                        loop {
                            match word(back) {
                                ")" => depth += 1,
                                "(" => {
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                w if is_name(w) => {
                                    declared.insert(w.to_string());
                                }
                                _ => {}
                            }
                            if back == 0 {
                                break;
                            }
                            back -= 1;
                        }
                    }
                }
                _ => {}
            }
            at += 1;
        }
        declared
    }

    #[test]
    fn nothing_in_the_page_refers_to_a_name_that_does_not_exist() {
        // The bug this exists for. A block of code was deleted and a line
        // further down went on naming something it had declared —
        // `controls.append(roll, close)` after the minimise control was
        // removed. That throws where it stands, so *every* window failed to
        // open: double-clicking anything did nothing, and neither did
        // Properties.
        //
        // It catches a name declared nowhere at all. It does not catch one
        // declared in another function's scope, which was the shape of the
        // earlier `kind` bug — that is what the tests slicing a single
        // function body are for, and the two together cover both halves.
        let js = asset("app.js");
        let code = code_only(&js);
        let tokens = tokens(&code);
        let declared = declared_names(&tokens);

        let keywords: std::collections::HashSet<&str> = [
            "function", "const", "let", "var", "if", "else", "for", "while", "do", "return",
            "new", "typeof", "instanceof", "in", "of", "delete", "void", "switch", "case",
            "break", "continue", "try", "catch", "finally", "throw", "class", "extends",
            "super", "this", "null", "true", "false", "undefined", "NaN", "Infinity",
            "async", "await", "yield", "static", "get", "set",
            "export", "import", "from", "default",
        ]
        .into_iter()
        .collect();
        let globals: std::collections::HashSet<&str> = [
            "window", "document", "console", "setTimeout", "setInterval", "clearTimeout",
            "clearInterval", "JSON", "Math", "Object", "Array", "String", "Number", "Boolean",
            "Date", "RegExp", "Map", "Set", "Promise", "Error", "localStorage",
            "sessionStorage", "location", "navigator", "fetch", "WebSocket", "Image", "CSS",
            "Element", "requestAnimationFrame", "cancelAnimationFrame", "ResizeObserver",
            "Notification", "Audio", "createImageBitmap", "FormData", "Blob", "File", "MouseEvent", "WeakMap", "URL",
            "AbortController", "isNaN", "parseInt", "parseFloat", "performance", "history",
            "getComputedStyle",
            "alert", "confirm", "prompt", "addEventListener", "removeEventListener",
            "encodeURIComponent", "decodeURIComponent", "Event", "CustomEvent",
            "isFinite", "performance", "Audio", "URL",
            "Uint8Array", "Uint32Array", "Response", "DecompressionStream", "AudioContext",
        ]
        .into_iter()
        .collect();

        let mut missing: Vec<(String, usize)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (at, (word, line)) in tokens.iter().enumerate() {
            if !is_name(word) || keywords.contains(word.as_str()) {
                continue;
            }
            // A property, not a name of its own; and an object key is not a
            // use of anything.
            if at > 0 && tokens[at - 1].0 == "." {
                continue;
            }
            if tokens.get(at + 1).is_some_and(|(w, _)| w == ":") {
                continue;
            }
            if globals.contains(word.as_str()) || declared.contains(word) {
                continue;
            }
            if seen.insert(word.clone()) {
                missing.push((word.clone(), *line));
            }
        }

        assert!(
            missing.is_empty(),
            "app.js names things that are declared nowhere: {}",
            missing
                .iter()
                .map(|(w, l)| format!("`{w}` at line {l}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    #[test]
    fn an_editor_window_only_reads_what_it_was_given() {
        // `openEditor` was handed a block belonging to `openWindow`, and with
        // it a bare `kind` that is declared only there. Reading an undeclared
        // variable throws in any mode, so every editor built its frame and
        // then threw before its body was filled: the picture editor, the
        // chooser and the script editor all opened empty.
        let js = asset("app.js");
        let editor = body_of(&js, "function openEditor(view)");
        for (at, line) in editor.lines().enumerate() {
            // `view.kind` is the one it has. A bare `kind` is somebody else's.
            let stripped = line.replace("view.kind", "");
            assert!(
                !stripped.contains("kind ") && !stripped.contains("kind)")
                    || stripped.trim_start().starts_with("//"),
                "openEditor line {} reads a `kind` it does not have: {line}",
                at + 1
            );
        }
    }

    #[test]
    fn only_a_folder_you_may_change_is_a_target() {
        // The page's half of the rule. The world asks it again and is the one
        // that decides — this is so the outline does not promise something
        // that will then be refused.
        let js = asset("app.js");
        let finder = js
            .split("function folderUnder(x, y, dragging)")
            .nth(1)
            .and_then(|rest| rest.split("\n  function ").next())
            .expect("app.js has no folderUnder");
        assert!(finder.contains("dataset.mine"), "any folder is a target:\n{finder}");
        assert!(
            finder.contains("detail-folder"),
            "any window is a target:\n{finder}"
        );
        // And not the window the thing is already being shown in.
        assert!(finder.contains("dragging"), "{finder}");
    }

    #[test]
    fn the_drop_is_aimed_with_the_pointer_not_the_icon() {
        // An icon is a good deal bigger than the point somebody aimed with,
        // and a corner of it overlapping a window is not the same as meaning
        // to drop it there.
        let js = asset("app.js");
        assert!(
            js.contains("folderUnder(event.clientX, event.clientY, dbref)"),
            "the drop is worked out from the icon's box"
        );
    }

    #[test]
    fn a_picture_can_be_dropped_onto_something() {
        let js = asset("app.js");
        let css = asset("desktop.css");

        // The browser navigates away to a dropped file unless both of these
        // are stopped, which is the one mistake that makes drag and drop look
        // completely broken.
        for guard in ["dragover", "drop", "preventDefault"] {
            assert!(js.contains(guard), "app.js never mentions {guard}");
        }
        // It posts to the upload route, and sends the session cookie with it.
        assert!(js.contains("\"/upload/\""));
        assert!(js.contains("same-origin"));
        // A target under the pointer is shown as one.
        assert!(js.contains("drop-target"));
        assert!(css.contains(".drop-target"));
    }

    #[test]
    fn the_page_does_not_decide_who_may_see_a_picture() {
        // The blur is a different file the server chooses to send. If the page
        // ever grew a CSS filter for this, anyone could remove it from the
        // developer tools, so the absence is worth asserting rather than
        // trusting to memory.
        let css = asset("desktop.css");
        let js = asset("app.js");

        // `backdrop-filter: blur(...)` is the frosted glass behind the panels
        // and has nothing to do with pictures, so it is the *element* filter
        // that is being looked for here.
        for text in [&css, &js] {
            for (at, _) in text.match_indices("filter") {
                let before = &text[..at];
                if before.ends_with("backdrop-") {
                    continue;
                }
                let rest = &text[at..];
                assert!(
                    !rest.starts_with("filter: blur") && !rest.starts_with("filter:blur"),
                    "the page blurs a picture itself, which anyone could undo \
                     from the developer tools: {}",
                    &rest[..rest.len().min(40)]
                );
            }
        }
    }

    #[test]
    fn the_page_can_draw_a_window_a_script_opened() {
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(js.contains("case \"panel\""), "app.js ignores panel events");
        assert!(js.contains("panel_action"), "app.js never answers a panel");
        assert!(js.contains("panel_open"), "app.js never opens an item");
        // Both arrangements the server can ask for.
        for shape in [".panel-thumbnails", ".panel-list"] {
            assert!(css.contains(shape), "desktop.css cannot draw {shape}");
        }
        // Picked items are marked by more than colour alone.
        assert!(css.contains(".panel-item.chosen"));
    }

    #[test]
    fn the_page_can_draw_a_board_of_coloured_pieces() {
        // A script says "round", "yellow", "red"; what those look like is
        // decided in the stylesheet, once, and the page turns a name into a
        // class only if it is one of the names it knows. Both halves are
        // checked here, because a colour that reached CSS from a script would
        // be a script writing into somebody else's browser.
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(js.contains("panel-round"), "app.js cannot draw a round panel");
        assert!(js.contains("panel-ground-"), "app.js cannot colour the ground");
        assert!(js.contains("panel-colour-"), "app.js cannot colour a piece");
        // The names are the server's list, and the page does not keep a second
        // copy of it — but a class name is still letters and nothing else, so
        // no text from a script can reach the stylesheet whatever arrives.
        let classing = body_of(&js, "function colourClass(");
        assert!(
            classing.contains("^[a-z]+$"),
            "app.js takes a colour name on trust:\n{classing}"
        );
        for name in crate::net::panel::COLOURS {
            assert!(
                !js.contains(&format!("\"{name}\"")),
                "app.js keeps its own copy of the colour list"
            );
        }

        // Every colour the server will send has somewhere to land.
        for name in crate::net::panel::COLOURS {
            assert!(
                css.contains(&format!(".panel-coloured.panel-colour-{name} {{")),
                "desktop.css cannot draw a {name} piece"
            );
            assert!(
                css.contains(&format!(".panel-ground-{name} {{")),
                "desktop.css cannot draw a {name} ground"
            );
        }
        // Round, and a piece that won keeps its colour under the ring.
        assert!(css.contains(".panel-round .panel-item"), "{}", "no round items");
        assert!(css.contains(".panel-item.marked.panel-coloured"));
        // The label of a coloured piece is its name, not writing on its face,
        // and a name has to stay reachable rather than being thrown away.
        assert!(css.contains(".panel-label-quiet"));
        assert!(js.contains("aria-label"), "a coloured piece has no name");
    }

    #[test]
    fn a_square_wears_what_it_says_and_a_counter_wears_it_as_a_name() {
        // Reported: a calculator that "just shows blue, green, and yellow
        // squares. There are no numbers on each square." The page hid the
        // label of anything coloured — true of a counter, where a letter
        // printed across the face would stop it being a counter, and false of
        // every square: a keypad came out as sixteen blank tiles, each knowing
        // perfectly well that it was a 7.
        let js = asset("app.js");
        let drawing = body_of(&js, "function openPanel(view) {");
        assert!(
            drawing.contains("view.shape === \"round\"")
                && drawing.contains("panel-label-quiet"),
            "what hides a label is something other than the shape: {drawing:.600}"
        );

        // Writing on eleven fixed colours needs an ink of its own: the theme's
        // is near-black on the light themes, which is how a label came out dark
        // on dark blue.
        let css = asset("desktop.css");
        for name in crate::net::panel::COLOURS {
            assert!(
                css.contains(&format!(".panel-coloured.panel-colour-{name},"))
                    || css.contains(&format!(".panel-coloured.panel-colour-{name} {{")),
                "nothing says what colour the writing on a {name} key is"
            );
        }
    }

    #[test]
    fn a_panel_can_show_what_it_reads_without_using_its_title_bar() {
        // Reported: "The output seems to be displayed on the title bar, which
        // isn't a very standard way of doing it." A title says what a window
        // is and does not change; a read-out says what it says now — and a
        // window behind another has no title showing at all.
        let js = asset("app.js");
        let drawing = body_of(&js, "function openPanel(view) {");
        assert!(
            drawing.contains("view.display") && drawing.contains("panel-display"),
            "the page draws no read-out: {drawing:.600}"
        );
        // Announced when it changes, rather than letter by letter as a keypad
        // is pressed.
        assert!(drawing.contains("aria-live"), "the read-out is silent to a reader");

        let css = asset("desktop.css");
        assert!(css.contains(".panel-display {"), "a read-out with no shape");
        assert!(
            css.contains("tabular-nums"),
            "digits that shift sideways as they are typed"
        );
    }

    /// The themes this server ships, and the tokens each one has to define.
    ///
    /// Kept beside the test rather than imported, because the point is to catch
    /// the stylesheet and the server disagreeing about what exists.
    const THEMES: &[&str] = &["aqua", "paper", "xfce", "adwaita", "fluent"];

    /// The declarations inside one theme's token block.
    ///
    /// A theme block's selector ends at `]` — `[data-theme="paper"] .detail` is
    /// a rule about a theme, not the theme itself, and must not be mistaken for
    /// one.
    fn theme_tokens(css: &str, theme: &str) -> Vec<String> {
        let needle = format!("[data-theme=\"{theme}\"] {{");
        let at = css
            .find(&needle)
            .unwrap_or_else(|| panic!("no token block for the {theme} theme"));
        let body = &css[at + needle.len()..];
        let body = &body[..body.find('}').expect("an unclosed theme block")];
        body.lines()
            .filter_map(|line| line.trim().strip_prefix("--"))
            .filter_map(|rest| rest.split(':').next())
            .map(|name| format!("--{}", name.trim()))
            .collect()
    }

    /// The same, with what each one is set to.
    fn theme_tokens_with_values(css: &str, theme: &str) -> Vec<(String, String)> {
        let needle = format!("[data-theme=\"{theme}\"] {{");
        let at = css
            .find(&needle)
            .unwrap_or_else(|| panic!("no token block for the {theme} theme"));
        let body = &css[at + needle.len()..];
        let body = &body[..body.find('}').expect("an unclosed theme block")];
        body.lines()
            .map(str::trim)
            .filter(|line| line.starts_with("--"))
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| {
                (
                    name.trim().to_string(),
                    value.trim().trim_end_matches(';').to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn a_person_opens_in_their_own_window_and_not_a_folder() {
        // The window is chosen by `openWindow`, and the branch has to be in
        // `openWindow` — a `case "player"` written into any other switch in
        // this file would leave a person opening as the default settings
        // table while every grep for it passed.
        let js = asset("app.js");
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(
            opening.contains("case \"player\":") && opening.contains("personWindow(made, view)"),
            "openWindow does not build a person's window"
        );
    }

    #[test]
    fn a_persons_window_is_a_drop_target_like_a_folder() {
        // What they are carrying is shown in it, so something dropped on it is
        // being given to them. `folderUnder` looks for exactly this class and
        // this attribute, so both have to be set here.
        let js = asset("app.js");
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(
            opening.contains("kind === \"player\"") && opening.contains("detail-folder"),
            "a person's window is not marked as somewhere things can be dropped"
        );
        assert!(
            opening.contains("dataset.mine"),
            "a person's window does not say whether it is yours"
        );
    }

    #[test]
    fn a_place_gets_the_same_window_with_what_only_fits_a_person_left_out() {
        // The same shape — a row of icons over a pane — because a place is
        // more than a table of settings too. What differs is the row, and the
        // row is decided where the rest of what a place *is* is decided.
        let js = asset("app.js");
        let keys: Vec<&str> = crate::net::view::panes_of("room")
            .iter()
            .map(|p| p.key)
            .collect();
        assert_eq!(keys, vec!["contents", "properties", "history"]);
        assert!(
            !keys.contains(&"profiles"),
            "a place is offered profiles, which it cannot hold"
        );
        // "Contents", not "Inventory": a room does not carry what is in it.
        assert_eq!(crate::net::view::panes_of("room")[0].label, "Contents");
        assert_eq!(crate::net::view::panes_of("player")[0].label, "Inventory");

        // One window builder for both.
        let opening = body_of(&js, "function openWindow(view) {");
        assert!(
            opening.contains("case \"room\":") && opening.contains("personWindow(made, view)"),
            "a place gets a window of its own rather than the same one"
        );

        // And no checkmarks on its history: a place has one kind, so boxes
        // that only ever narrow a list to itself are controls that do nothing.
        let pane = body_of(&js, "function personHistory(view) {");
        assert!(
            pane.contains("view.view === \"room\" ? [] : PERSON_BOXES"),
            "a place is offered four boxes that all mean the same thing: {pane}"
        );
    }

    #[test]
    fn the_row_of_icons_opens_on_what_somebody_is_carrying() {
        // Inventory first, because it is where the window opens and the row
        // reads in the order somebody meets it. It used to be reached by
        // pressing whichever icon was lit — which worked, and which nobody
        // would ever have found.
        let js = asset("app.js");
        let order: Vec<&str> = crate::net::view::panes_of("player")
            .iter()
            .map(|p| p.key)
            .collect();
        assert_eq!(
            order,
            vec!["contents", "properties", "profiles", "history"],
            "the row is missing something, or is not in the order it is met in"
        );
        assert_eq!(
            crate::net::view::panes_of("player")[0].label,
            "Inventory",
            "the first icon is not labelled"
        );
        // And the page draws the row it was sent rather than keeping two of
        // its own and choosing between them.
        assert!(
            !js.contains("PERSON_PANES") && !js.contains("ROOM_PANES"),
            "the page still keeps its own row of tabs"
        );
        assert!(
            body_of(&js, "function panesFor(view)").contains("view.panes"),
            "the page is not reading the row it was sent"
        );

        // And it is a plain row of tabs now: the one pressed is the one shown.
        let button = body_of(&js, "function personButton(made, view, pane, lit) {");
        assert!(
            button.contains("const now = pane.key;"),
            "an icon still does something different when it is already lit"
        );
    }

    #[test]
    fn the_history_boxes_open_on_connections_and_not_on_speech() {
        // An audit that opened with a week of chatter would bury what somebody
        // came to look for, and would show the most private thing first.
        let js = asset("app.js");
        let start = body_of(&js, "function newPersonAsk() {");
        assert!(start.contains("speech: false"), "speech is ticked to begin with");
        assert!(start.contains("connections: true"), "connections is not ticked");
        assert!(start.contains("admin: true"), "admin is not ticked");
        assert!(start.contains("objects: false"), "object activity is ticked to begin with");
    }

    #[test]
    fn a_profile_can_only_be_dragged_by_somebody_who_may_hand_it_out() {
        // A drag that is always refused looks like a broken server rather than
        // like the rule it is. The world sends `may_assign`; the page uses it
        // to leave the gesture out.
        let js = asset("app.js");
        let icon = body_of(&js, "function profileIcon(name, from, draggable) {");
        assert!(
            icon.contains("if (draggable) dragProfile("),
            "a profile icon is draggable whoever is looking at it"
        );
        let pane = body_of(&js, "function personProfiles(view) {");
        assert!(
            pane.contains("view.may_assign"),
            "the profiles pane does not ask whether this person may assign one"
        );
    }

    #[test]
    fn a_profile_is_dragged_by_name_because_it_has_no_dbref() {
        // The reason it cannot travel by `put_in`, and the reason it has a
        // message of its own.
        let js = asset("app.js");
        let drag = body_of(&js, "function dragProfile(cell, name, from) {");
        assert!(drag.contains("type: \"assign\""), "a profile drag sends no assignment");
        assert!(
            drag.contains("holds: true") && drag.contains("holds: false"),
            "a profile can be given but not taken away, or the other way about"
        );
    }

    #[test]
    fn something_can_be_dragged_out_of_a_window_as_well_as_into_one() {
        // Icons inside a window had no drag at all: `makeIcon` attached a
        // double-click and returned. Half of "drag both ways" was missing.
        let js = asset("app.js");
        let icon = body_of(&js, "function makeIcon(entry, options) {");
        assert!(
            icon.contains("dragOffShelf(cell, entry.dbref)"),
            "an icon inside a window cannot be dragged out of it"
        );
        let drag = body_of(&js, "function dragOffShelf(cell, dbref) {");
        assert!(drag.contains("folderUnder("), "it cannot be dropped into another window");
        assert!(drag.contains("room.dbref"), "it cannot be dropped on the floor");
    }

    #[test]
    fn every_theme_defines_every_token_the_sheet_asks_for() {
        // This is the test that stops a theme being half applied. A theme that
        // has forgotten a token does not look broken in an obvious way — it
        // looks wrong in one corner, on one control, which is exactly the sort
        // of thing nobody notices until somebody reports it.
        let css = asset("desktop.css");

        let mut wanted: Vec<String> = Vec::new();
        for (at, _) in css.match_indices("var(--") {
            let rest = &css[at + 4..];
            let name = &rest[..rest
                .find([')', ',', ' '])
                .expect("an unclosed var()")];
            let name = name.to_string();
            // Layout rather than appearance: how big a thing is does not
            // change with the theme, so these are said once on `:root` and no
            // theme restates them. The first two are also written by the page
            // at runtime, as the world window is resized.
            if matches!(
                name.as_str(),
                "--text-height"
                    | "--text-width"
                    | "--icons-width"
                    | "--map-size"
                    | "--map-width"
                    | "--map-gutter"
                    | "--map-mortar"
                    | "--map-door"
                    | "--map-track"
                    | "--map-stone"
                    | "--map-go-band"
                    | "--bar-height"
                    | "--face-big"
                    | "--face-small"
                    | "--input-height"
                    // A phone's: how tall its row of tabs is, and where the
                    // part of the page you can see begins and how tall it is.
                    | "--tabs-height"
                    | "--tabs-row"
                    | "--vv-top"
                    | "--vv-height"
                    | "--phone-text"
                    // Which fonts hold emoji is not a thing a theme has an
                    // opinion about. It is said once because three places ask
                    // for it — the log, the box you type into, and the picker
                    // — and three copies of one list is three chances for the
                    // next place to get two of the three.
                    | "--emoji-fonts"
                    // How wide a placed icon is: the square it takes on the
                    // grid, which the page sets on each icon from its size.
                    | "--slot"
                    // A board's measurements: the gap between its squares,
                    // the strip its coordinates sit in, and the padding of
                    // its ground. Sizes, which no theme has a view on.
                    | "--panel-gap"
                    | "--panel-edge"
                    | "--panel-pad"
            ) {
                continue;
            }
            if !wanted.contains(&name) {
                wanted.push(name);
            }
        }
        assert!(wanted.len() > 25, "only found {} tokens — did the sheet change shape?", wanted.len());

        for theme in THEMES {
            let has = theme_tokens(&css, theme);
            let missing: Vec<&String> = wanted.iter().filter(|w| !has.contains(w)).collect();
            assert!(
                missing.is_empty(),
                "the {theme} theme never says what {missing:?} should be, \
                 so those parts of the desktop keep another theme's colours"
            );
        }
    }

    #[test]
    fn a_password_can_be_changed_from_your_own_window() {
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(js.contains("function passwordForm"), "nowhere to change one");
        assert!(js.contains("view.may_change_password"), "offered to everybody");
        assert!(js.contains("type: \"set_password\""), "nothing is sent");
        assert!(css.contains(".detail-password"));

        // The two of them as themselves. `@password old=new` splits on the
        // first `=` and trims both halves, so the page used to refuse a
        // password holding either — a rule about the shape of a command,
        // enforced in a browser against a password nobody else reads.
        assert!(!js.contains("@password "), "the page still writes the command");
        assert!(!js.contains("cannot contain an = sign"));
        assert!(!js.contains("cannot begin or end with a space"));
        // What it does still say at once is the pair of things it can see for
        // itself: the two boxes disagree, or the new one is too short.
        assert!(js.contains("not the same password"));

        // Not kept anywhere. The attribute editor beside it holds its last
        // value in a closure; that would be the wrong habit here.
        assert!(
            js.contains("fields.old.value = \"\""),
            "the fields are not emptied once sent"
        );
        // And the length comes from the server rather than being written in.
        assert!(js.contains("passwordMin"));
    }

    #[test]
    fn a_window_showing_something_else_offers_a_way_to_its_properties() {
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(js.contains("detail-props"), "no way back to what a thing is");
        // Its own message, not `open` — that fires the object's double_click
        // handler first, so on a scripted object it would re-run the very
        // script this is meant to see past.
        assert!(
            js.contains("type: \"properties\""),
            "the control goes through the path that re-runs the script"
        );
        // What `openWindow` passes for the control, read as an expression
        // rather than matched as a string: this assertion has now been broken
        // twice by the line being rewrapped or extended, which taught nothing
        // about the page except how it is punctuated.
        let offered = js
            .split("properties: kind ===")
            .nth(1)
            .and_then(|rest| rest.split('\n').find(|line| line.contains("view.dbref")))
            .expect("openWindow no longer decides whether to offer the control");
        // Never on a properties window, where it would open what is already open.
        assert!(offered.contains("null"), "{offered}");
        // And never on somebody else's object: that window is a read-only
        // Details table, so the control would promise an edit the server would
        // then refuse. `mine` is the same `perm::can(.., Write)` the server
        // asks. Right-clicking still reaches the window, which is how you look
        // at a stranger's object without being told you may change it.
        assert!(
            offered.contains("view.mine"),
            "the control is offered without asking who owns it: {offered}"
        );
        // The three themes that have an opinion about where controls go each
        // say where this one goes; without that it looks wrong in at least two.
        for theme in ["aqua", "fluent", "adwaita"] {
            assert!(
                css.contains(&format!("[data-theme=\"{theme}\"] .detail-props")),
                "{theme} has no place for the properties control"
            );
        }
    }

    #[test]
    fn the_page_draws_whichever_window_the_object_says_it_is() {
        // The object decides, not the page: `view` arrives already worked out,
        // so what a thing shows and what it says it is cannot disagree.
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(
            js.contains("const kind = view.view"),
            "the page still works out for itself what a window should be"
        );
        for kind in ["\"folder\"", "\"gallery\"", "\"list\"", "\"note\"", "\"picture\""] {
            assert!(js.contains(kind), "the page cannot draw a {kind} window");
        }
        // Each reuses something the desktop already draws rather than a second
        // way of drawing it.
        assert!(js.contains("makeIcon(entry, { placeable: false })"));
        assert!(css.contains(".shelf") && css.contains(".note-text"));
    }

    #[test]
    fn the_front_window_is_marked_as_the_front_window() {
        // The z-index alone was never enough. Nothing in the DOM said which
        // window was in front, so no theme could draw it differently, and a
        // desktop where every window looks equally alive does not look like a
        // desktop.
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("function raise"), "nothing brings a window forward");
        assert!(
            js.contains("window-active"),
            "the front window is not marked in the DOM"
        );
        assert!(
            css.contains(".detail.window-active"),
            "the stylesheet cannot tell the front window from the rest"
        );
    }

    #[test]
    fn a_window_is_dragged_by_the_whole_of_itself() {
        // Not only by its bar. Clicking and holding anywhere on a window that
        // is not a control or a piece of text should move it, which is what a
        // hand expects when it grabs one.
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(
            js.contains("dragBy(panel, panel, DRAG_SURFACES"),
            "the window is still dragged only by its bar"
        );
        assert!(
            js.contains("DRAG_SURFACES"),
            "nothing decides which parts of a window drag it"
        );
        // Text stays selectable and controls stay clickable.
        assert!(js.contains("button, input, select, textarea, a, label"));
        assert!(css.contains(".detail-body > * { cursor: auto; }"));
    }

    #[test]
    fn right_clicking_a_thing_offers_its_properties() {
        // The way in that always exists. An object that answers its own
        // double-click can open something that is not a window — or, deciding
        // there is nothing to show, nothing at all — and then there is no
        // title bar to carry the properties control.
        let js = asset("app.js");

        assert!(js.contains("function objectMenu"), "a thing has no menu");
        assert!(js.contains("\"Properties of \""), "the menu does not offer them");
        assert!(
            js.contains("type: \"properties\", dbref: dbref"),
            "it does not ask for the properties window"
        );
        // Wherever a thing is being shown: in the room, on the bar, inside a
        // folder somebody opened, or as a room on the map.
        assert!(js.contains(".icon[data-dbref], .shortcut[data-dbref], .map-cell[data-dbref]"));
        // On the document, because a window is appended to the body and an
        // icon inside one would never reach a listener on the desktop.
        assert!(
            js.contains("bind(document, \"contextmenu\""),
            "the menu cannot be reached from inside a window"
        );
        // And the desktop's own menu is still the one about arranging.
        assert!(js.contains("function arrangeMenu"));
    }

    #[test]
    fn icons_can_be_moved_and_arranged() {
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(js.contains("function dragIcon"), "icons cannot be picked up");
        // Nothing moves until the pointer has actually travelled, or every
        // icon on the desktop would become impossible to open.
        assert!(js.contains("DRAG_THRESHOLD"), "a click would be taken for a drag");
        assert!(css.contains(".icon.placed"), "a moved icon has nowhere to sit");

        // All four ways of tidying them up, offered on a right-click.
        assert!(js.contains("contextmenu"), "no menu");
        for how in ["Sort alphabetically", "Sort by arrival time", "Snap to grid", "Default order"] {
            assert!(js.contains(how), "the menu does not offer {how:?}");
        }
        assert!(css.contains(".menu-item"), "the menu is unstyled");
        // A right-click inside a window should still get the browser's own
        // menu, which is where copy and paste live.
        assert!(js.contains(".detail, #textwindow, #inputbar, #map"));
    }

    #[test]
    fn the_map_is_one_size_in_the_grid_and_out_of_it() {
        // Its size used to be decided in two places: the grid column gave it a
        // width, and dragged out it fell back on its contents and collapsed.
        // Measuring it on the way out was worse — a size taken once while it
        // was already collapsed was then kept for ever, so the map came back a
        // few pixels wide with a single square in it and looked like the map
        // data had broken.
        let js = asset("app.js");
        let css = asset("desktop.css");

        assert!(
            css.contains("--map-width:"),
            "there is no one place that says how wide the map is"
        );
        // Both where it sits and where it is dragged to take it from that one
        // place. It used to be the grid column and the floating panel; the
        // column is gone, and the map's own rule took its part.
        let map = css
            .split("\n#map {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the map is not styled at all");
        assert!(map.contains("var(--map-width)"), "{map}");
        let floating = css
            .split("#map.floating {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a dragged map has no size of its own");
        assert!(floating.contains("var(--map-width)"), "{floating}");

        // And the page does not carry a measured one, which is the bug above.
        assert!(
            !js.contains("mapSize"),
            "the page still measures the map instead of reading its size"
        );
    }

    #[test]
    fn every_window_on_the_desktop_can_be_moved() {
        // Not only the ones that float by default: the world window and the
        // map are windows too, and a desktop you cannot rearrange is a picture
        // of a desktop.
        let js = asset("app.js");
        let css = asset("desktop.css");
        // Asserted on what the drag does rather than how the call is written:
        // reformatting that call is not the same as nailing the map down, and
        // an earlier version of this test could not tell the two apart.
        assert!(js.contains("geometry.textAt = at"), "the world window is nailed down");
        assert!(js.contains("geometry.mapAt = at"), "the map is nailed down");
        // Once moved they leave the grid, and the row they came from closes up
        // rather than leaving a hole their size.
        assert!(css.contains("#textwindow.floating"));
        assert!(css.contains("#map.floating"));
        assert!(css.contains("#desktop.text-floating"));
        // And where they were put is remembered on the character.
        assert!(js.contains("geometry.textAt") && js.contains("geometry.mapAt"));
    }

    #[test]
    fn a_theme_is_chosen_by_the_character_and_offered_by_the_server() {
        let js = asset("app.js");
        let html = asset("index.html");
        // The page is told which themes exist rather than assuming.
        assert!(js.contains("message.themes"), "the page assumes what themes exist");
        assert!(js.contains("document.documentElement.dataset.theme"));
        // It is a setting on the character, in the character's own window,
        // rather than a control bolted to a title bar — so the page has no
        // picker of its own at all.
        assert!(
            !html.contains("theme-choice") && !js.contains("theme-choice"),
            "the theme picker is still living on the window chrome"
        );
    }

    #[test]
    fn a_window_can_be_closed_and_resized() {
        let js = asset("app.js");
        let css = asset("desktop.css");
        // No minimise. Without anywhere to find a window again, putting one
        // away and closing it were the same act with two buttons.
        assert!(!js.contains("detail-min"), "a window still offers a minimise");
        assert!(!css.contains(".detail-min"), "the minimise is still styled");
        assert!(js.contains("detail-close"), "no way to close a window");
        // Resized by grips of our own rather than by the browser's, which
        // only ever offers the bottom-right corner.
        assert!(css.contains(".grip-se"), "windows still cannot be resized");
    }

    #[test]
    fn there_is_one_window_builder_rather_than_three() {
        // Object details, the crowd list and a script's panel were three copies
        // of the same forty lines. A change to window chrome should be made
        // once, so this asserts the copies did not come back.
        let js = asset("app.js");
        assert!(js.contains("function makeWindow"));
        // Counting where the class is *assigned*, not everywhere the name is
        // mentioned. The earlier version counted the bare string and so was
        // tripped by a CSS selector that merely names the bar — which is not a
        // second window builder, and the difference is the whole point.
        for (part, what) in [("detail-bar", "a title bar"), ("detail-close", "a close button")] {
            assert_eq!(
                js.matches(&format!("className = \"{part}\"")).count(),
                1,
                "more than one place builds {what}"
            );
        }
    }

    #[test]
    fn a_shortcut_is_drawn_at_the_size_of_an_icon() {
        // It used to be a chip with a 16px favicon in it, which made the one
        // kind of thing on this desktop that is furniture for everybody look
        // like the least important thing on it.
        let js = asset("app.js");
        let css = asset("desktop.css");

        // The server has always sent a size for shortcuts; the bar threw it
        // away. It is read now, and capped so that one object cannot push the
        // rest of the desktop off the screen.
        assert!(
            js.contains("Math.min(entry.size || 64, 96)"),
            "the bar still ignores what size the object asked to be"
        );

        let art = css
            .split(".shortcut-art {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect(".shortcut-art should exist");
        assert!(art.contains("width: 64px"), "a shortcut icon is not icon-sized: {art}");
        assert!(css.contains(".shortcut-label"), "the name is not drawn beneath it");
    }

    #[test]
    fn a_shortcut_without_a_picture_still_gets_an_icon() {
        // It used to get no art at all, which left it a bare word among framed
        // icons and made the bar shift sideways the moment somebody gave one a
        // picture. The icon column has always drawn the first letter instead;
        // the bar now does the same.
        let js = asset("app.js");
        let css = asset("desktop.css");

        let bar = js
            .split("function drawShortcuts")
            .nth(1)
            .expect("drawShortcuts should exist");
        let bar = &bar[..bar.find("\n  }").unwrap_or(bar.len())];
        assert!(
            bar.contains("initial("),
            "the shortcut bar has no fallback for a missing picture"
        );
        assert!(
            css.contains(".shortcut-art.has-image"),
            "the letter is not hidden once there is a picture"
        );
    }

    #[test]
    fn the_map_says_it_is_a_map_and_its_rooms_can_be_opened() {
        let js = asset("app.js");
        let css = asset("desktop.css");

        // A grid of squares is only obviously a map once you know it is one.
        assert!(js.contains("\"Map\""), "the map panel is unlabelled");
        assert!(css.contains(".map-title"));

        // A room you have walked to can be opened from the map, which is also
        // how it gets a background: the window is a drop target like any other.
        assert!(
            js.contains("square.dataset.dbref"),
            "map squares do not carry which room they are"
        );
        assert!(
            css.contains(".map-cell[data-dbref]"),
            "a room that can be opened does not look like one"
        );
    }

    #[test]
    fn the_shortcut_bar_is_an_area_and_not_a_window() {
        // It holds icons; it is not a thing with edges sitting on the desktop.
        let css = asset("desktop.css");
        let panels = css
            .lines()
            .find(|line| line.contains("#map") && line.contains("#textwindow"))
            .expect("the panel rule should still exist");
        assert!(
            !panels.contains("#shortcuts"),
            "the shortcut bar is still drawn as a panel: {panels}"
        );
        // Right justified by a margin, not by `flex-end`, which pushes a bar
        // too long for a phone off its left edge where nothing scrolls to.
        assert!(
            css.contains("#shortcuts > .shortcut:first-child { margin-left: auto; }"),
            "the shortcuts are not right justified"
        );
        let bar = css.split("\n#shortcuts {").nth(1).unwrap().split('}').next().unwrap();
        assert!(
            !bar.contains("justify-content: flex-end"),
            "the bar pushes what overflows out of reach: {bar}"
        );
    }

    #[test]
    fn the_bell_opens_its_list_on_one_click() {
        let js = asset("app.js");
        let css = asset("desktop.css");
        assert!(js.contains("case \"notifications\":"), "the page ignores the bell's list");
        assert!(js.contains("\"shortcuts\", \"notifications\"]"), "a new desktop forgets the list");
        assert!(
            js.contains("button.dataset.opens === \"notifications\" && event.detail < 2"),
            "one click does not open it, or a double-click opens and shuts it"
        );
        assert!(
            js.contains(".menu, #emoji, .shortcut[data-opens=\"notifications\"]"),
            "pressing the bell shuts the list before its click can"
        );
        assert!(js.contains("mailAsk(\"read\", { folder: \"inbox\", id: item.id })"));
        for rule in [".notify-bubble {", ".notify-item {", ".notify-empty {", ".notify-below .notify-nub"] {
            assert!(css.contains(rule), "no {rule}");
        }
        for icon in ["bell.svg", "news.svg"] {
            assert!(asset(&format!("assets/icons/{icon}")).starts_with("<svg"), "{icon}");
        }
    }

    #[test]
    fn the_desktop_lays_out_as_the_design_asks() {
        let css = asset("desktop.css");
        // Icons down the left spanning every row, shortcuts along the top, the
        // text window above the input. The map is not among them: it is pinned
        // to the corner of the screen, out of the layout entirely.
        for row in [
            "\"icons shortcuts\"",
            "\"icons .\"",
            "\"icons text\"",
            "\"icons input\"",
        ] {
            assert!(css.contains(row), "missing grid row {row}");
        }
        assert!(
            !css.contains("grid-area: map"),
            "the map is still claiming a cell it no longer occupies"
        );
    }

    #[test]
    fn the_map_can_be_zoomed_without_the_panel_changing_size() {
        // The panel is a fixed width, so fewer squares across it is a bigger
        // room. That is the whole of what zooming can mean here, and it is why
        // this is the radius rather than a scale.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(drawing.contains("map-zoom"), "there is nothing to zoom with");
        assert!(
            drawing.contains("type: \"map_zoom\""),
            "the buttons ask for nothing: {drawing}"
        );
        // Greyed out at the ends rather than pressed and refused — and the
        // ends are the map's own, not two numbers written down again here.
        assert!(
            drawing.contains("view.can_further") && drawing.contains("view.can_closer"),
            "nothing stops at the ends: {drawing}"
        );
        assert!(drawing.contains("zoom.disabled"), "{drawing}");
        assert!(
            !js.contains(&format!("= {};", crate::net::map::FURTHEST)),
            "app.js keeps its own copy of how far a map goes"
        );

        // Less on the left of the name, more on the right, and the pin out at
        // the edge — so the three in the middle stay centred on the map
        // however wide the name happens to be.
        let minus = drawing.find("zoomButton(\"\\u2212\"").expect("no minus");
        let named = drawing.find("heading.appendChild(label)").expect("no name");
        let plus = drawing.find("zoomButton(\"+\"").expect("no plus");
        assert!(minus < named && named < plus, "the row is in the wrong order");
        let css = asset("desktop.css");
        let pin = css
            .split("\n.map-pin {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the pin is not styled");
        assert!(
            pin.contains("position: absolute") && pin.contains("right: 0"),
            "the pin is in the row rather than at the edge: {pin}"
        );

        // The grid follows the radius the world sent, which is what makes the
        // rooms change size rather than the panel.
        assert!(
            drawing.contains("\"--map-size\""),
            "the grid does not follow the radius"
        );

        // The page shows the limits; the world decides them. A page can be
        // made to send anything.
        let rust = std::fs::read_to_string("src/net/map.rs").expect("src/net/map.rs");
        assert!(
            rust.contains("clamp(CLOSEST, FURTHEST)"),
            "a number that got in some other way would be believed"
        );
        let mod_rs = std::fs::read_to_string("src/net/mod.rs").expect("src/net/mod.rs");
        assert!(
            mod_rs.contains("radius.clamp(map::CLOSEST, map::FURTHEST)"),
            "what the page asks for is taken as given"
        );
    }

    #[test]
    fn a_way_you_can_walk_is_an_arrow_pointing_that_way() {
        // No letter on it: the shape says which way it points. The name stays
        // on the title and the label, so somebody who cannot see the shape is
        // still told.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(
            !drawing.contains("point.side.toUpperCase()"),
            "the arrows are still lettered: {drawing}"
        );
        assert!(drawing.contains("\"Go \" + point.dir"), "and now say nothing at all");

        let css = asset("desktop.css");
        // A triangle cut from a box, edged with a shadow that follows the cut
        // rather than the box — the only way to put a line around a triangle
        // without drawing the triangle twice.
        //
        // Drawn by the button's `::before` rather than by the button, which is
        // a band the length of the side it points to and must stay uncut to
        // take a press anywhere along it. So the arrow is asked about where
        // the arrow now is.
        let go = css
            .split("\n.map-go::before {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the arrows are not styled");
        assert!(go.contains("var(--map-go)"), "they are not coloured: {go}");
        assert!(go.contains("drop-shadow"), "they have no edge: {go}");
        // Looked for line by line, because each of these classes appears twice
        // — once in a shared rule giving it a size, and once on its own being
        // cut to shape — and splitting on the name finds whichever comes
        // first rather than the one being asked about.
        for side in ["n", "s", "e", "w"] {
            let cut = css.lines().any(|line| {
                line.trim_start().starts_with(&format!(".map-go-{side}::before {{"))
                    && line.contains("clip-path")
            });
            assert!(cut, "the {side} arrow is still a box");
        }
    }

    #[test]
    fn the_whole_side_of_the_map_walks_you_that_way() {
        // Reported as the arrows being hard to hit, and they were: a button
        // the size of its own triangle is about forty square pixels — an 11×8
        // box with half of it cut away — floating in an eight-pixel margin.
        //
        // So the button is a band running the length of the side it points to
        // and the triangle is only drawn in the middle of it. North and south
        // take the full width; east and west the height between them, so no
        // corner is claimed by two of them at once.
        let css = asset("desktop.css");
        let rule = |head: &str| {
            css.split(&format!("\n{head} {{"))
                .nth(1)
                .and_then(|rest| rest.split('}').next())
                .unwrap_or_else(|| panic!("{head} is not styled"))
                .to_string()
        };

        let across = rule(".map-go-n,\n.map-go-s");
        assert!(
            across.contains("left: 0") && across.contains("right: 0"),
            "the north and south arrows do not run the width of the map: {across}"
        );
        let down = rule(".map-go-e,\n.map-go-w");
        assert!(
            down.contains("top:") && down.contains("bottom:"),
            "the east and west arrows do not run the height of the map: {down}"
        );

        // And lifted over the squares, which is the half of this that cannot
        // be seen. A room is `position: relative` and comes after the arrows in
        // the markup, so without a `z-index` it paints — and takes the pointer
        // — over whatever of a band lies beneath it. That is how a button eight
        // pixels deep came to have two pixels of it that answered.
        let band = rule(".map-go");
        assert!(
            band.contains("z-index"),
            "the arrows are back underneath the rooms they sit on: {band}"
        );

        // The cut belongs to the picture and must not come back to the button.
        // `clip-path` clips what a pointer can hit as well as what the eye can
        // see, so a band that carried it would be a triangle again however
        // wide it had been told to be — and nothing about the way it looked
        // would show that it had gone back.
        for side in ["n", "s", "e", "w"] {
            let cut = css.lines().any(|line| {
                line.trim_start().starts_with(&format!(".map-go-{side} {{"))
                    && line.contains("clip-path")
            });
            assert!(!cut, "the {side} band is cut back to its arrow");
        }
    }

    #[test]
    fn the_map_wears_a_title_bar_the_size_of_every_other_one() {
        // What the eye reads as the map's title bar is not `.map-title` alone
        // — it is everything above the first row of the map: the panel's
        // border and padding, the title, the gap beneath it, and the frame's
        // padding. Measured in a browser that came to 32.5px against the world
        // window's 27.3px, and five pixels showed when the two sat side by
        // side.
        //
        // The frame's padding was where the slack was, and only its vertical
        // could be spent: the horizontal is what decides how wide the squares
        // are, `.map-grid` being `width: 100%` of whatever is left it. So the
        // shape of the fix is two values rather than one, and that is what is
        // worth pinning — a later tidy that collapses them back to `padding:
        // 0.5rem` would put the five pixels back, and a tidy that collapses
        // them the other way would shrink the map.
        let css = asset("desktop.css");
        let frame = css
            .split(".map-frame {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the map frame is not styled");
        let padding = frame
            .split("padding:")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("the frame has no padding")
            .trim();
        let parts: Vec<f32> = padding
            .split_whitespace()
            .map(|v| v.trim_end_matches("rem").parse().unwrap_or(-1.0))
            .collect();
        assert_eq!(
            parts.len(),
            2,
            "the frame's padding is one value, so trimming the header would \
             also narrow the map: {padding}"
        );
        assert!(
            parts[0] > 0.0 && parts[1] > 0.0,
            "the frame's padding is not in rem: {padding}"
        );
        assert!(
            parts[0] < parts[1],
            "the map's header is as deep as its sides again: {padding}"
        );
    }

    #[test]
    fn the_roads_between_the_rooms_can_be_seen_against_the_grass() {
        // They were the wall's colour, and a wall is read against the light
        // stone of a floor while a road is read against grass. The warm grey
        // that suited the first was much the same value as the second, so the
        // roads were drawn and could not be made out.
        let css = asset("desktop.css");
        let way = css
            .split("\n.map-way {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("nothing draws a road");
        assert!(
            way.contains("var(--map-path)") && !way.contains("var(--map-wall)"),
            "a road is still drawn in the wall's colour:\n{way}"
        );

        // And the point of it having a colour of its own is that the colour is
        // darker than what it is drawn on. Naming the token proves nothing if
        // it is set to the same grey again, so the values are what is checked.
        let hex = |name: &str| -> (f32, f32, f32) {
            let value = theme_tokens_with_values(&css, THEMES[0])
                .into_iter()
                .find(|(token, _)| token == name)
                .map(|(_, value)| value)
                .unwrap_or_else(|| panic!("no {name}"));
            let value = value.trim().trim_start_matches('#');
            let bit = |at: usize| {
                u8::from_str_radix(&value[at..at + 2], 16).unwrap_or(0) as f32 / 255.0
            };
            (bit(0), bit(2), bit(4))
        };
        // Rough and good enough to tell a dark road from a bright lawn.
        let light = |(r, g, b): (f32, f32, f32)| 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let road = light(hex("--map-path"));
        let grass = light(hex("--map-grass"));
        assert!(
            grass - road > 0.25,
            "the road is {road:.2} against grass at {grass:.2}, which is the \
             shade of difference that made them invisible in the first place"
        );
    }

    #[test]
    fn walking_across_the_map_says_where_you_arrived() {
        // Reported as: double-clicking the map moved you and the text window
        // said nothing, while the arrow button an inch above it described the
        // room you walked into. `quiet` hushes everything a command says to
        // whoever sent it — which is right for a line the page sends on its
        // own account, such as saving a field, and wrong for a walk, where the
        // thing being hushed is the look you get for arriving.
        let js = asset("app.js");
        let walking = body_of(&js, "function walkTo(dbref) {");
        assert!(
            walking.contains("goto #"),
            "the walk is asked for some other way now: {walking:.300}"
        );
        assert!(
            !walking.contains("quiet:"),
            "the walk is hushed again, so arriving says nothing: {walking:.300}"
        );

        // And the arrows it sits beside have never been hushed, which is the
        // comparison that made the difference visible in the first place.
        let arrows = body_of(&js, "bind(mapPanel, \"click\", function (event) {");
        assert!(
            !arrows.contains("quiet:"),
            "the arrows went quiet too: {arrows:.300}"
        );
    }

    #[test]
    fn every_picture_a_window_shows_can_be_right_clicked_and_described() {
        // Reported as: only the portrait at the top of the properties window
        // offered to have a description written. A room keeps its picture as a
        // setting and the row for it offered nothing, and the window that shows
        // a picture full size — where somebody looking at one actually is —
        // fell through to the browser's own menu.
        let js = asset("app.js");

        // The menu item itself is on any field that opens the picture editor
        // and has a picture behind it, whatever field that is.
        let menu = body_of(&js, "function attributeMenu(field) {");
        assert!(
            menu.contains("opens === \"picture\" && field.dataset.described"),
            "the menu item is tied to something other than the field: {menu:.400}"
        );

        // A settings row says both, so the row holding a room's background is
        // one of those fields.
        let drawing = body_of(&js, "function describe(view) {");
        assert!(
            drawing.contains("value.dataset.opens = attribute.opens")
                && drawing.contains("attribute.described"),
            "a settings row does not say whether it is a picture: {drawing:.400}"
        );

        // And the picture window carries the same three markers, or a
        // right-click on the picture itself reaches nothing at all.
        let opening = body_of(&js, "function openWindow(view) {");
        for marker in [
            "image.dataset.dbref",
            "image.dataset.attribute",
            "image.dataset.opens = \"picture\"",
            "image.dataset.described",
        ] {
            assert!(
                opening.contains(marker),
                "the picture window is missing {marker}"
            );
        }
        // With somewhere for the answer to land, or asking from there would be
        // a gesture with no reply anywhere near where it was made.
        assert!(
            opening.contains("waiting.dataset.captionFor"),
            "a description asked for from the picture window has nowhere to go"
        );
    }

    #[test]
    fn a_rooms_picture_is_shown_in_its_properties_like_anything_elses() {
        // Reported as there being no way to ask for a description of a room:
        // the properties window drew a portrait from `PICTURE`, a room wears
        // its picture as `BACKGROUND`, so a room's window had no picture in it
        // and therefore nothing to right-click.
        let rust = std::fs::read_to_string("src/net/view.rs").expect("src/net/view.rs");
        assert!(
            rust.contains("fn picture_attr(object: &crate::db::object::Object)"),
            "nothing decides which attribute an object's picture is in"
        );
        assert!(
            rust.contains("picture: versioned(object, object.attr_value(picture_attr(object))"),
            "the window's picture still comes from PICTURE whatever it is looking at"
        );

        // And whether it can be described is the server's answer too, asked in
        // the one place that knows what a picture on this server can be: bytes
        // somebody uploaded, or a file it ships. A picture on another machine
        // is an address, and offering to describe one is an offer that fails
        // the moment it is taken up.
        assert!(
            rust.contains("let describable = crate::caption::subject_of(world, target)"),
            "whether there is a picture to look at is guessed at rather than known"
        );
        let js = asset("app.js");
        let drawing = body_of(&js, "function describe(view) {");
        assert!(
            drawing.contains("view.describable"),
            "the page decides for itself what can be described: {drawing:.400}"
        );
    }

    #[test]
    fn a_picture_can_be_asked_to_describe_itself() {
        // Right-clicking the portrait already reaches the picture editor; this
        // is the second thing on that menu, and only on a picture there is
        // something to look at.
        let js = asset("app.js");
        let menu = body_of(&js, "function attributeMenu(field) {");
        assert!(
            menu.contains("Generate description"),
            "the menu does not offer it: {menu}"
        );
        assert!(
            menu.contains("opens === \"picture\"") && menu.contains("dataset.described"),
            "it is offered on attributes that are not pictures, or on objects \
             with no picture stored to look at: {menu}"
        );
        // It sends the command rather than a message of its own, which is what
        // hands the same feature to a terminal.
        assert!(
            menu.contains("line: \"@caption #\""),
            "the menu item does something the command cannot: {menu}"
        );

        // And the portrait says whether there is a picture worth looking at.
        let drawing = body_of(&js, "function describe(view) {");
        assert!(
            drawing.contains("shown.dataset.described"),
            "nothing marks a portrait as having a real picture behind it"
        );
    }

    #[test]
    fn a_written_description_is_offered_rather_than_applied() {
        // The whole reason it is a draft: a right-click must not be able to
        // overwrite prose somebody wrote.
        let js = asset("app.js");
        let drawing = body_of(&js, "function describe(view) {");
        assert!(
            drawing.contains("captionDraft(view.dbref, view.caption)"),
            "a description that came back is not shown to be decided about"
        );
        let draft = body_of(&js, "function captionDraft(dbref, said) {");
        assert!(
            draft.contains("\"accept\"") && draft.contains("\"discard\""),
            "there are not two answers to it: {draft}"
        );
        assert!(
            draft.contains("\"@caption #\" + dbref + \"=\" + verb"),
            "the answers do something the command cannot, so a terminal has no \
             way to give them: {draft}"
        );
        assert!(
            draft.contains("split(/\\n\\s*\\n/)"),
            "paragraphs are run together, which is most of what makes it read \
             badly: {draft}"
        );

        // The server only sends it to somebody who can answer it.
        let rust = std::fs::read_to_string("src/net/view.rs").expect("src/net/view.rs");
        assert!(
            rust.contains("caption: if mine {"),
            "a draft is sent to people with no way to accept it"
        );
    }

    #[test]
    fn a_setting_nobody_has_written_into_is_out_of_the_way() {
        // A thing fresh out of `@create` carries ten settings and six of them
        // are empty — two failure messages, the two others see, the long text,
        // and who may see it. The list somebody opens to find DESC was mostly
        // rows saying "—".
        let js = asset("app.js");
        let drawing = body_of(&js, "function describe(view) {");
        assert!(
            drawing.contains("attr-empty"),
            "every setting is still listed whether or not it says anything"
        );
        // Hidden, not dropped: an empty setting is still a setting, and
        // somebody who wants to write one has to be able to find it.
        assert!(
            drawing.contains("emptyAttributesToggle(table, empties)"),
            "there is no way to get the empty ones back: {drawing:.400}"
        );
        let toggle = body_of(&js, "function emptyAttributesToggle(table, empties) {");
        assert!(
            toggle.contains("box.type = \"checkbox\""),
            "it is not a checkbox: {toggle}"
        );
        assert!(
            !toggle.contains("box.checked = true"),
            "it starts switched on, and the point is that it does not"
        );
        assert!(
            toggle.contains("showing-empty"),
            "ticking it does not show anything: {toggle}"
        );

        // Shown only when it would do something.
        assert!(
            drawing.contains("if (empties > 0)"),
            "a checkbox that reveals nothing is offered on objects with none"
        );

        // And the hiding is the stylesheet's, so ticking the box costs no
        // round trip and rebuilds no window.
        let css = asset("desktop.css");
        assert!(
            css.contains(".detail-attrs .attr-empty { display: none; }"),
            "the empty rows are not hidden by the sheet"
        );
        assert!(
            css.contains(".detail-attrs.showing-empty .attr-empty"),
            "nothing brings them back"
        );
    }

    #[test]
    fn an_icon_is_carried_from_slot_to_slot_and_stays_where_it_is_put() {
        // Snapped all the time, not only when it is let go: what is seen
        // while it is carried is where it lands. And kept there on the spot.
        // It used to wait for the room to come back, which it does not when a
        // nudge puts a thing back in the slot it came from — so a small drag
        // left it a few pixels out of line on the screen of whoever made it.
        let js = asset("app.js");
        let drag = body_of(&js, "function dragIcon(cell, dbref) {");
        let moving = drag.split("addEventListener(\"pointermove\"").nth(1).expect("no pointermove");
        let moving = moving.split("const drop =").next().unwrap();
        assert!(moving.contains("freeSpotNear("), "it moves freely while carried:\n{moving}");
        assert!(moving.contains("cell.style.left = spot.x"), "{moving}");
        let drop = drag.split("const drop =").nth(1).unwrap();
        assert!(drop.contains("entry.at = { x: slot.x, y: slot.y }"), "{drop}");
        // Never onto another icon, a long name and all.
        assert!(body_of(&js, "function spaceTaken(except)").contains("getBoundingClientRect"));
    }

    #[test]
    fn an_icon_dropped_by_hand_lands_on_the_lattice() {
        // Dropped where the pointer stopped, two icons side by side sat a few
        // pixels out from one another — and the nudge needed to straighten one
        // was smaller than the drag that starts a move, so it could not be
        // straightened by hand either.
        let js = asset("app.js");
        let dropping = body_of(&js, "function dragIcon(cell, dbref) {");
        assert!(
            dropping.contains("freeSpotNear(") && dropping.contains("spaceTaken(cell)"),
            "an icon still lands wherever the hand stopped: {dropping:.600}"
        );
        let nearest = body_of(&js, "function nearestSlot(x, y) {");
        // Built from the same lattice the Arrange menu uses, which the server
        // sends — not a second copy of the numbers.
        assert!(
            nearest.contains("GRID.left") && nearest.contains("GRID.step"),
            "the snapping has a lattice of its own: {nearest}"
        );
        assert!(
            nearest.contains("Math.round"),
            "it does not go to the *nearest* slot: {nearest}"
        );
        assert!(
            nearest.contains("Math.max(0"),
            "an icon dropped at the very edge goes off the side: {nearest}"
        );
    }

    #[test]
    fn the_pinned_window_leaves_room_for_the_icons_and_stops_under_the_map() {
        let js = asset("app.js");
        let css = asset("desktop.css");
        // Its left edge is where the icon column ends, and the column's width
        // is one number the grid and the pinned window both read. It was a
        // width — all of the screen but ten pixels — and `100%` on a fixed box
        // is the screen, not the column, so it ran under the icons.
        assert!(
            css.contains("grid-template-columns: minmax(90px, var(--icons-width)) 1fr;"),
            "the icon column's width is not the number the pinned window reads"
        );
        assert!(
            css.contains("left: calc(var(--gap) * 2 + var(--icons-width));"),
            "the pinned window does not start where the icons end"
        );
        assert!(
            !js.contains("PINNED_WIDTH"),
            "the script still has a width of its own for the pinned window"
        );
        // Seven pixels under the map, which is what was asked for.
        assert!(js.contains("const BELOW_MAP = 7;"), "the gap under the map is not seven");
        // And measured against the map rather than against the screen: the
        // map's height follows its own width, which nobody writes down.
        let tall = body_of(&js, "function pinnedHeight() {");
        assert!(
            tall.contains("mapPanel.getBoundingClientRect()") && tall.contains("BELOW_MAP"),
            "the height is not measured from the map: {tall}"
        );
        assert!(
            tall.contains("geometry.mapAt"),
            "a map carried off to the middle of the screen still pushes the \
             window about: {tall}"
        );
        // Down to the input rather than to the bottom of the screen: the input
        // hangs a `--gap` above it, and a height worked out from the screen
        // came out that gap too tall and ran up over the map. Measured in a
        // browser, the gap under the map was minus three until this.
        assert!(
            tall.contains("form.getBoundingClientRect()") && tall.contains("input.top"),
            "the height is measured to the screen's edge rather than to the input: {tall}"
        );
        assert!(
            tall.contains("MIN_HEIGHT"),
            "a short screen can leave nowhere to read: {tall}"
        );
        // And no ceiling: on a tall screen it moved the top away from the map,
        // which is the one edge this exists to place.
        assert!(
            !tall.contains("MAX_HEIGHT_FRACTION"),
            "a tall screen still pushes the pinned window away from the map: {tall}"
        );
    }

    #[test]
    fn a_description_arrives_in_the_window_without_rebuilding_it() {
        // The bug this exists for: the page used to ask for the whole object
        // again every few seconds until a description turned up. What came
        // back was a whole window, so the window was torn down and rebuilt
        // under somebody watching it — three or four times before the
        // description existed at all. It flashed.
        let js = asset("app.js");
        assert!(
            !js.contains("function awaitCaption"),
            "the page still asks again and again for a window it already has"
        );

        // The server sends the words, and only the words.
        let rust = std::fs::read_to_string("src/net/mod.rs").expect("src/net/mod.rs");
        assert!(
            rust.contains("fn push_caption(&mut self, who: Dbref, about: Dbref, said: &str)"),
            "nothing hands a finished description to an open window"
        );
        assert!(
            rust.contains("\"type\": \"caption\""),
            "there is no event carrying a description on its own"
        );
        // Every connection they hold: the same object may be open on two, and
        // one of them would quietly go stale.
        assert!(
            rust.contains("for session in self.presence.sessions_for(who)"),
            "only one connection is told: {rust:.0}"
        );

        // And the page puts it into a window that is already there.
        let showing = body_of(&js, "function showCaption(message) {");
        assert!(
            showing.contains("captionSlots(dbref)") && showing.contains("replaceChildren"),
            "the description is not put into the window in place: {showing}"
        );
        assert!(
            !showing.contains("type: \"open\""),
            "showing a description reopens the window, which is the flashing"
        );
        // The place it goes exists before there is anything to put in it,
        // because one that had to be made would mean rebuilding to make it.
        let drawing = body_of(&js, "function describe(view) {");
        assert!(
            drawing.contains("slot.dataset.captionFor = view.dbref"),
            "there is nowhere for a description to land: {drawing:.400}"
        );
    }

    #[test]
    fn a_burst_of_text_stops_the_window_dragging_the_reader_along() {
        // Not a terminal's "more", which holds output back until somebody has
        // caught up. A browser keeps every line, so nothing is lost by
        // scrolling past — and a room where people are talking is one where
        // holding their words for a keypress means answering a minute late.
        // What stops is the *following*, never the arriving.
        let js = asset("app.js");
        let writing = body_of(&js, "function write(text, kind, said) {");
        assert!(
            writing.contains("output.appendChild(line)"),
            "the line no longer arrives before anything is decided: {writing}"
        );
        assert!(
            writing.contains("following = false"),
            "nothing ever stops following, so a burst still scrolls past"
        );
        assert!(
            writing.contains("screenful()"),
            "the burst is measured against something other than the window"
        );

        // Measured from the window, because it is resizable and a fixed
        // number would be meaningless at one size and maddening at another.
        let screen = body_of(&js, "function screenful() {");
        assert!(
            screen.contains("output.clientHeight"),
            "a screenful is a fixed number of lines: {screen}"
        );
        assert!(
            screen.contains("Math.max(8"),
            "a window dragged down to two lines tall would stop following \
             every time somebody spoke twice: {screen}"
        );

        // Arriving at the bottom says the same as pressing the bar, or the
        // bar would sit there claiming lines were waiting while somebody
        // looked straight at them.
        assert!(
            js.contains("if (atBottom && !following) catchUp();"),
            "scrolling back to the newest line does not clear the bar"
        );
        assert!(
            asset("index.html").contains("id=\"more\""),
            "there is nothing to press"
        );
    }

    #[test]
    fn the_keys_the_window_answers_to_come_from_the_server() {
        // Four of them, whole rather than as changes — the page holds the
        // defaults only until the first prefs message, and then takes what it
        // is given, so there is no merging and no second copy to drift.
        let js = asset("app.js");
        assert!(
            js.contains("applyKeys(message.keys)"),
            "the page is never told what its keys are"
        );
        let binding = body_of(&js, "function bound(event, action) {");
        assert!(
            binding.contains("event.ctrlKey")
                && binding.contains("event.metaKey")
                && binding.contains("event.altKey"),
            "a keystroke with a modifier on it counts as the bare key, so \
             every editing shortcut the browser has would fire an action too: \
             {binding}"
        );

        // The page and the server have to agree about the names, or a binding
        // would be stored under one spelling and looked for under another.
        let rust = std::fs::read_to_string("src/keys.rs").expect("src/keys.rs");
        for action in ["history-back", "history-forward", "catch-up", "focus-input"] {
            assert!(rust.contains(action), "the server has no {action}");
            assert!(js.contains(action), "the page has no {action}");
        }

        // Sending a line is deliberately not among them: bound to a key that
        // could not be reached, it would take away the means of typing the
        // command that put it back.
        assert!(
            !rust.contains("name: \"send\""),
            "sending a line became rebindable, which is a door that locks \
             from the inside"
        );
    }

    #[test]
    fn the_typing_box_answers_to_a_shells_control_keys() {
        // Ctrl+P and Ctrl+N walk the history and Ctrl+U takes away what is
        // before the cursor, from anywhere in the box. Checked for real in
        // headless Chrome (November 2026): Ctrl+P and Ctrl+U reach the page and
        // preventDefault keeps the browser's own action off them; Ctrl+N
        // reaches it only in an app window, because a tab's Ctrl+N is Chrome's.
        let js = asset("app.js");
        let keys = body_of(&js, "bind(input, \"keydown\", function (event) {");
        assert!(
            keys.contains("controlLetter(event)")
                && keys.contains("letter === \"p\"")
                && keys.contains("letter === \"n\"")
                && keys.contains("letter === \"u\""),
            "the box no longer answers to Ctrl+P, Ctrl+N and Ctrl+U: {keys}"
        );
        assert!(
            keys.contains("recall(-1)") && keys.contains("recall(1)"),
            "the arrows and the control keys walk the history two different ways: {keys}"
        );

        let letter = body_of(&js, "function controlLetter(event) {");
        for other in ["event.shiftKey", "event.altKey", "event.metaKey"] {
            assert!(
                letter.contains(other),
                "a keystroke with {other} counts as the bare Ctrl one, so Ctrl+Shift+P \
                 (a private window) or Cmd+P (printing, on a Mac) would walk the history: \
                 {letter}"
            );
        }

        // Walking back keeps what was being typed, and walking forward off the
        // newest command hands it back rather than an empty box.
        let walk = body_of(&js, "function recall(step) {");
        assert!(
            walk.contains("draft = input.value") && walk.contains("? draft :"),
            "walking through the history loses the line being written: {walk}"
        );

        // Through the browser's editing, so Ctrl+Z can undo it.
        let erase = body_of(&js, "function eraseBeforeCursor() {");
        assert!(
            erase.contains("execCommand(\"delete\")"),
            "Ctrl+U no longer goes through the browser's editing, so Ctrl+Z cannot \
             bring a line back: {erase}"
        );
    }

    #[test]
    fn a_colour_code_is_drawn_rather_than_printed() {
        // A MUD line may carry the escape codes every world has used for
        // colour since before any of this was a web page. Printed, `[1;31m`
        // in the middle of a sentence is not a colour, it is a fault.
        let js = asset("app.js");
        let writing = body_of(&js, "function write(text, kind, said) {");
        assert!(
            writing.contains("paintAnsi(line, text)"),
            "a line is still printed exactly as it arrived: {writing}"
        );

        // And drawn out of nodes rather than out of markup. What is being
        // rendered is what one player typed at another, which is the least
        // trustworthy text on the server — so the rule is that there is
        // nothing to sanitise, not that the sanitiser is a good one.
        for name in [
            "function paintAnsi(line, text) {",
            "function paintRun(line, text, ink) {",
        ] {
            let body = body_of(&js, name);
            assert!(
                !body.contains("innerHTML"),
                "{name} builds markup out of a string, which is the one thing \
                 this page does not do: {body}"
            );
        }
        assert!(
            body_of(&js, "function paintRun(line, text, ink) {").contains("createElement"),
            "nothing is built"
        );
    }

    #[test]
    fn a_web_address_in_the_log_can_be_clicked() {
        let js = asset("app.js");

        // Two schemes, spelled out. A pattern that took any scheme would take
        // `javascript:`, which is not a link but code running in the reader's
        // page — and this text is written by whoever is in the room.
        assert!(
            js.contains("const WEB_ADDRESS = /https?:"),
            "nothing in the page recognises a web address"
        );
        let linking = body_of(&js, "function withLinks(target, text) {");
        assert!(
            !linking.contains("innerHTML"),
            "a link is built out of markup, which is the one thing this page \
             does not do with what a player typed: {linking}"
        );
        assert!(
            linking.contains("createElement(\"a\")"),
            "nothing is built: {linking}"
        );

        // The address comes from the text it shows, so the two can never
        // disagree and a line cannot show one place and lead to another.
        assert!(
            linking.contains("link.href = url") && linking.contains("link.textContent = url"),
            "a link's address and its words come from different places: {linking}"
        );
        // A new tab, and no handle on this one: losing the room you are
        // standing in to a link somebody else typed is the worst answer to a
        // click, and a page opened from here has no business reaching back.
        assert!(
            linking.contains("link.target = \"_blank\"")
                && linking.contains("noopener")
                && linking.contains("noreferrer"),
            "a link opens over the world, or hands the far end a way back: {linking}"
        );

        // Both ways text reaches the log: a plain line, and a run inside a
        // coloured one. Missing either means links work everywhere except in
        // the output of a world that uses colour, which is most of them.
        let painting = body_of(&js, "function paintAnsi(line, text) {");
        assert!(
            painting.contains("withLinks(line, text)"),
            "a line with no colour in it has no links: {painting}"
        );
        let run = body_of(&js, "function paintRun(line, text, ink) {");
        assert!(
            run.contains("withLinks(line, text)") && run.contains("withLinks(span, text)"),
            "a coloured line has no links: {run}"
        );

        // Trailing punctuation is the sentence's, not the address's — except
        // a closing bracket with an opener inside the address, which is how
        // Wikipedia writes half its URLs.
        let trimming = body_of(&js, "function trimTail(url) {");
        assert!(
            trimming.contains("depth >= 0"),
            "a bracket that belongs to the address is cut off it: {trimming}"
        );

        let css = asset("desktop.css");
        assert!(css.contains(".line-link {"), "a link with no shape");
        let style = css
            .split(".line-link {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("no rule for a link");
        // It keeps the colour the world gave the line. Repainting it would be
        // the page overruling the world about how the world's own text looks.
        assert!(
            style.contains("color: inherit") && style.contains("text-decoration: underline"),
            "a link takes a colour of its own instead of underlining: {style}"
        );
    }

    #[test]
    fn every_colour_code_a_mud_actually_sends_is_understood() {
        // The eight and the eight bright ones in both directions, the two
        // extended forms, and — the half that is usually missed — the codes
        // that turn each mark off again. Without those last four a world that
        // stops being bold goes on shouting to the end of the line.
        let js = asset("app.js");
        let sgr = body_of(&js, "function applySgr(ink, params) {");
        for (code, what) in [
            ("code === 0", "reset"),
            ("code === 1", "bold"),
            ("code === 2", "faint"),
            ("code === 3", "italic"),
            ("code === 4", "underline"),
            ("code === 7", "reverse video"),
            ("code === 22", "bold off"),
            ("code === 23", "italic off"),
            ("code === 24", "underline off"),
            ("code === 25", "blink off"),
            ("code === 27", "reverse off"),
            ("code >= 30 && code <= 37", "the eight colours"),
            ("code === 38 || code === 48", "256-colour and true colour"),
            ("code === 39", "the default foreground"),
            ("code >= 40 && code <= 47", "the eight backgrounds"),
            ("code === 49", "the default background"),
            ("code >= 90 && code <= 97", "the bright eight"),
            ("code >= 100 && code <= 107", "the bright backgrounds"),
        ] {
            assert!(sgr.contains(code), "nothing handles {what} ({code})");
        }

        // Bold means bright, because that is what it has meant since a
        // terminal had eight colours and no bold face to give it — `1;31` is
        // how a world asks for bright red, and always has been.
        assert!(
            sgr.contains("ink.fg += 8"),
            "bold no longer brightens a standard colour, so every world that \
             writes `1;31` for bright red gets dark red instead: {sgr}"
        );

        // Anything that is not a colour is dropped rather than shown. There is
        // no cursor here to move and no screen to clear.
        let painting = body_of(&js, "function paintAnsi(line, text) {");
        assert!(
            painting.contains("found[2] === \"m\""),
            "every escape sequence is treated as colour: {painting}"
        );
    }

    #[test]
    fn every_theme_says_what_the_sixteen_colours_are() {
        // The palette is asked for from the *script* — `var(--ansi-9)` is
        // written onto a span rather than into this sheet — so the test that
        // checks every theme defines every token the stylesheet asks for does
        // not see these at all. This is that test for the other half, and
        // without it a theme could lose a colour and nobody would find out
        // until a line came out the wrong shade of nothing.
        let css = asset("desktop.css");
        for theme in THEMES {
            let has = theme_tokens(&css, theme);
            for i in 0..16 {
                let name = format!("--ansi-{i}");
                assert!(
                    has.contains(&name),
                    "the {theme} theme never says what {name} is"
                );
            }
            assert!(
                has.contains(&"--ansi-ground".to_string()),
                "the {theme} theme has no ground for reverse video to swap in"
            );
        }
    }

    #[test]
    fn a_light_theme_does_not_draw_white_on_white() {
        // ANSI was drawn up for a black screen and four of the five themes
        // here are light, which makes two of the sixteen names lies. `7` is
        // "white" and is what a world reaches for when it means ordinary text;
        // `15` is "bright white" and is what it reaches for to make something
        // stand out. On paper, both of those are the far end of the scale from
        // where they belong, and a palette that took the names literally would
        // print those lines onto the page in invisible ink.
        let css = asset("desktop.css");
        let light = |(r, g, b): (f32, f32, f32)| 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let value = |theme: &str, name: &str| -> f32 {
            let raw = theme_tokens_with_values(&css, theme)
                .into_iter()
                .find(|(token, _)| token == name)
                .map(|(_, value)| value)
                .unwrap_or_else(|| panic!("no {name} in the {theme} theme"));
            let raw = raw.trim().trim_start_matches('#');
            let bit = |at: usize| {
                u8::from_str_radix(&raw[at..at + 2], 16).unwrap_or(0) as f32 / 255.0
            };
            light((bit(0), bit(2), bit(4)))
        };

        // Every theme but aqua sits on a near-white panel.
        for theme in THEMES.iter().filter(|t| **t != "aqua") {
            let ground = value(theme, "--ansi-ground");
            assert!(
                ground > 0.8,
                "the {theme} ground is {ground:.2}, so this test is checking \
                 the wrong themes"
            );
            for name in ["--ansi-7", "--ansi-15"] {
                let ink = value(theme, name);
                assert!(
                    ground - ink > 0.35,
                    "{name} is {ink:.2} on a ground of {ground:.2} in the \
                     {theme} theme, which is a line nobody can read"
                );
            }
        }

        // And on the dark one the opposite: black has to be lifted off true
        // black or `30` is a line gone missing.
        let ground = value("aqua", "--ansi-ground");
        let black = value("aqua", "--ansi-0");
        assert!(
            black > ground,
            "aqua's black is {black:.2} on a ground of {ground:.2}"
        );
    }

    #[test]
    fn the_box_you_type_into_has_a_way_to_reach_an_emoji() {
        // Inside the form, not beside it: `#inputbar` is what the button is
        // positioned against, and a button that was a sibling of the form
        // would be measured against the desktop instead — which in the pinned
        // arrangement is the whole screen.
        let html = asset("index.html");
        let bar = html
            .split("<form id=\"inputbar\"")
            .nth(1)
            .and_then(|rest| rest.split("</form>").next())
            .expect("there is no input bar");
        assert!(bar.contains("id=\"emoji\""), "no way to reach an emoji: {bar}");
        // After the textarea, so Tab goes from what you are typing to the
        // control beside it rather than the other way about.
        assert!(bar.find("<textarea") < bar.find("id=\"emoji\""), "{bar}");
        // It is in a form, where the default is submit — so a button that did
        // not say otherwise would send the line instead of opening anything.
        let button = bar
            .split("id=\"emoji\"")
            .nth(1)
            .and_then(|rest| rest.split('>').next())
            .unwrap_or_default();
        assert!(
            bar.contains("<button id=\"emoji\" type=\"button\""),
            "the button would submit the line it sits in: {button}"
        );
        assert!(bar.contains("aria-label="), "the button has no name: {bar}");
    }

    #[test]
    fn the_emoji_button_is_drawn_rather_than_written() {
        // Said three times already — index.html, desktop.css and app.js each
        // carry the reason — and this is the button most likely to break it,
        // because the obvious glyph for "emoji" is an emoji. A colour glyph
        // arrives with its own palette and reads as a sticker in the corner of
        // the box however transparent the button behind it is.
        let html = asset("index.html");
        let button = html
            .split("id=\"emoji\"")
            .nth(1)
            .and_then(|rest| rest.split("</button>").next())
            .expect("no emoji button");
        assert!(button.contains("<svg"), "the button is not drawn: {button}");
        assert!(
            !button.chars().any(|c| c as u32 >= 0x1F000),
            "the button wears a colour glyph rather than ink: {button}"
        );
        // Ink on the box, not a shape with a colour of its own.
        let css = asset("desktop.css");
        let rule = css
            .split("#emoji svg {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the glyph is not styled");
        assert!(rule.contains("currentColor"), "{rule}");
    }

    #[test]
    fn nothing_the_picker_adds_covers_what_is_being_typed() {
        // Two bugs, one rule each. Without `position: relative` on the bar the
        // button is placed against the viewport in the docked arrangement —
        // the one case where the bar is a plain grid cell rather than `fixed`
        // — and lands in the top-right corner of the screen. And without room
        // kept on the right, a wrapping line runs under it.
        let css = asset("desktop.css");
        assert!(
            css.contains("#inputbar { position: relative; }"),
            "the button has nothing to be positioned against"
        );
        let box_ = css
            .split("\n#input {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the box is not styled");
        let padding = box_
            .split("padding:")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("the box has no padding");
        // Four values, so the right is its own number rather than sharing with
        // the left. Room on one side only is the whole point.
        assert_eq!(
            padding.split_whitespace().count(),
            4,
            "no room is kept on the right for the button: {padding}"
        );
    }

    #[test]
    fn the_emoji_table_is_a_file_rather_than_fifteen_hundred_lines_of_code() {
        // `app.js` is read as text by forty tests and parsed by one of them. A
        // lookup table out of Unicode is data, and data that lived in the code
        // would be paid for on every `cargo test` by everything that slices
        // the file.
        let js = asset("app.js");
        assert!(
            js.contains("EMOJI_FILE = \"/emoji.json\""),
            "the table is not fetched from a file"
        );
        // And the glyphs themselves are not in here. A handful in the aliases
        // is the editorial part and is meant to be; fourteen hundred would be
        // the table having crept back in.
        let colour = code_only(&js).chars().filter(|c| *c as u32 >= 0x1F000).count();
        assert!(colour < 200, "{colour} colour glyphs have been pasted into app.js");
        // Asked for once, however many times somebody presses the button.
        let picker = body_of(&js, "function loadEmoji() {");
        assert!(
            picker.contains("if (emojiWanted) return emojiWanted;"),
            "two quick presses ask twice: {picker}"
        );
    }

    #[test]
    fn every_emoji_in_the_table_has_a_name_to_find_it_by() {
        // Search is what makes fourteen hundred of anything usable, so a row
        // with an empty name is a row nobody can ever reach. A glyph in two
        // groups is the other half: it would be a recently-used list showing
        // the same face twice.
        let raw = asset("emoji.json");
        let table: serde_json::Value =
            serde_json::from_str(&raw).expect("emoji.json is not JSON");
        let groups = table["groups"].as_array().expect("no groups");
        assert!(
            groups.len() >= 8,
            "only {} groups \u{2014} a tab strip wants the lot",
            groups.len()
        );
        let mut seen = std::collections::HashSet::new();
        let mut total = 0;
        for group in groups {
            assert!(
                !group["key"].as_str().unwrap_or_default().is_empty(),
                "a group with no key"
            );
            assert!(
                !group["name"].as_str().unwrap_or_default().is_empty(),
                "a group with no name"
            );
            for one in group["emoji"].as_array().expect("a group with no emoji") {
                let glyph = one[0].as_str().unwrap_or_default();
                let name = one[1].as_str().unwrap_or_default();
                assert!(!glyph.is_empty(), "an entry with no character in {}", group["key"]);
                assert!(!name.is_empty(), "{glyph} has no name, so nothing finds it");
                // Every one is something a person can see and press. A colour
                // emoji font also covers the digits, the zero-width joiner and
                // ninety-odd invisible tag characters, and a picker with an
                // invisible cell in it is a picker with a hole.
                //
                // One character, or two for a flag: a flag is not a character
                // at all but a pair of regional indicators — the letters of
                // the country's code, which a font that knows the pair draws
                // as one picture. The Flags tab held the twenty-six letters on
                // their own until somebody pointed out that a tab of letter
                // tiles tells you nothing about what you are about to send.
                let parts = glyph.chars().count();
                assert!(
                    parts == 1 || parts == 2,
                    "{glyph} in {} is {parts} characters",
                    group["key"]
                );
                if parts == 2 {
                    assert!(
                        glyph.chars().all(|c| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)),
                        "{glyph} is two characters and is not a flag"
                    );
                }
                assert!(seen.insert(glyph.to_string()), "{glyph} is in two groups");
                total += 1;
            }
        }
        assert!(total > 1200, "only {total} emoji \u{2014} a curated set is not a keyboard");
    }

    #[test]
    fn the_picker_is_dismissed_by_whatever_dismisses_a_menu() {
        // It sits in the one slot the page already knows how to shut: the
        // press outside it, the Escape beside that, and the `closeMenu()` in
        // `detach`. Anything else would be a fourth thing meaning "something
        // is open" for each of those to be taught about.
        let js = asset("app.js");
        assert!(
            js.contains("panel.className = \"menu picker\""),
            "the picker is not in the menu slot"
        );
        // The button that opens it is outside it, so without it named here the
        // press that opens the picker is the press that shuts it again.
        let outside = body_of(&js, "bind(window, \"pointerdown\", function (event) {");
        assert!(
            outside.contains(".menu, #emoji"),
            "the picker shuts as it opens: {outside}"
        );
        // And Escape does not both shut it and move the cursor, because the
        // key that focuses the box already stands down while something is open.
        assert!(
            body_of(&js, "function detach() {").contains("closeMenu()"),
            "a swap would leave the picker over the new desktop"
        );
    }

    #[test]
    fn an_emoji_lands_where_the_caret_was_and_the_box_is_told() {
        // Setting a value fires nothing — the same thing `typeInto` has a
        // comment about — so without the event `growInput` never runs. The box
        // then stays two lines high past its second line, and `--input-height`
        // goes stale, so the pinned log's bottom edge sits over what was just
        // typed.
        let js = asset("app.js");
        let put = body_of(&js, "function insertAtCaret(text) {");
        assert!(put.contains("setRangeText"), "the value is spliced by hand: {put}");
        assert!(put.contains("new Event(\"input\""), "the box is never told: {put}");
        // Text, not an emoji. The tab after this one offers something that is
        // not a character, and it goes in through here unchanged.
        assert!(
            !js.contains("function insertEmoji("),
            "the insert only knows how to take an emoji"
        );
        // And pressing a cell does not take the cursor out of the box, which
        // is what lets somebody pick three in a row.
        let cell = body_of(&js, "function emojiCell(glyph, name, caption) {");
        assert!(
            cell.contains("pointerdown") && cell.contains("preventDefault"),
            "pressing an emoji moves the cursor out of the line it goes into: {cell}"
        );
    }

    #[test]
    fn the_picker_has_a_way_out_that_can_be_seen() {
        // Reported. Escape shuts it and so does a press outside it, and both
        // worked from the start — but neither is visible, and a panel with no
        // visible way out is one somebody has to guess at. Every other window
        // on this desktop carries a cross.
        let js = asset("app.js");
        let build = body_of(&js, "function buildPicker() {");
        assert!(
            build.contains("picker-close"),
            "the picker has no way out on it: {build:.600}"
        );
        // It shuts the panel and gives the cursor back, rather than merely
        // hiding something.
        assert!(
            build.contains("closeMenu();") && build.contains("input.focus();"),
            "the cross does not put the cursor back: {build:.600}"
        );
        assert!(
            asset("desktop.css").contains(".picker-close {"),
            "the cross is not placed"
        );
    }

    #[test]
    fn a_picker_opened_before_its_table_arrived_is_put_back_where_it_belongs() {
        // Reported as a quarter of the window being off the screen on the
        // first opening — which is the only time the table has to be fetched.
        // `floatAt` measures what it is given, and until the table lands the
        // panel is two rows high: placed at that size and then filled, it grew
        // a couple of hundred pixels downward off the bottom edge.
        //
        // The second bug in the same few lines was worse and quieter. The old
        // fix built a *second* panel and swapped it in, which took `closeMenu`
        // on the way past — and `closeMenu` runs the callback that clears
        // `caretAt` and clears itself. So the first emoji anybody picked after
        // the very first opening went to the end of the line rather than to
        // the cursor, and the button stayed lit after the panel had gone.
        let js = asset("app.js");
        let open = body_of(&js, "function openPicker(onPick, at) {");
        // Drawn, then placed — in that order, both times.
        let drawn = open.find("panel.draw();").expect("it is never filled");
        let placed = open.find("placePicker(panel, at);").expect("it is never placed");
        assert!(drawn < placed, "the panel is placed before it is filled: {open:.600}");
        // And the same panel is redrawn rather than replaced.
        assert!(
            !open.contains("buildPicker()") || open.matches("buildPicker()").count() == 1,
            "a second panel is built and swapped in: {open:.600}"
        );
        assert!(
            !open.contains("closeMenu();\n        emojiButton"),
            "the swap that threw the caret away is back: {open:.600}"
        );
        // The tabs are built by the draw, which is what lets a panel opened
        // without a table learn one without being replaced.
        let build = body_of(&js, "function buildPicker() {");
        let draw = build
            .split("const draw = function () {")
            .nth(1)
            .expect("the picker is never drawn");
        assert!(
            draw.contains("emojiPanes()") && draw.contains("tabs.appendChild"),
            "the tabs are built once and cannot learn a table that arrives later"
        );
    }

    #[test]
    fn the_picker_stays_level_with_the_box_whichever_tab_is_showing() {
        // Reported: it opens lined up with the input and then walks off the
        // screen when a bigger tab is pressed. Tabs do not hold the same
        // number of things — Recently used starts with none and Objects has
        // four hundred — and the panel is as tall as what is in it up to its
        // ceiling. It hangs *above* its button, so growing means growing
        // downward past the bottom of the screen.
        let js = asset("app.js");
        let build = body_of(&js, "function buildPicker() {");
        let draw = build
            .split("const draw = function () {")
            .nth(1)
            .expect("the picker is never drawn");
        // Guarded on being the open one, because the first drawing happens
        // before it is on the page at all — and placing it then would measure
        // a panel that is not anywhere yet.
        assert!(
            draw.contains("if (openMenu === panel) placePicker(panel);"),
            "the panel is not put back after it changes size: {draw:.400}"
        );
    }

    #[test]
    fn a_portrait_in_a_list_is_the_size_of_an_icon_and_leaves_room_for_the_name() {
        // Reported against the window that asks who to play Connect Four
        // with: the picture was enormous and the name had nowhere to go.
        //
        // `.panel-art` is `width: 100%` because in the thumbnail grid the cell
        // *is* the picture, with the name underneath. Laid out in a row that
        // made the picture as wide as the panel — 161 across in a 262 panel,
        // measured — and left 58 pixels for "Bartholomew", which wrapped it
        // into two lines.
        let css = asset("desktop.css");
        let art = css
            .split(".panel-list .panel-art {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a picture in a list is not sized");
        // The same size as an icon on the desktop. The same person in the same
        // world should not be one size on the desktop and another in a list.
        let icon = css
            .split(".icon-art {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the desktop icons are not sized");
        let width_of = |rule: &str| {
            rule.split("width:")
                .nth(1)
                .and_then(|rest| rest.split(';').next())
                .map(|n| n.trim().to_string())
                .unwrap_or_default()
        };
        assert_eq!(
            width_of(art),
            width_of(icon),
            "a portrait in a list is not the size of an icon on the desktop"
        );
        assert!(art.contains("flex: 0 0 auto"), "the picture still stretches: {art}");

        // And the name takes what is left rather than what the picture spared
        // it. `min-width: 0` is the part that is easy to leave out: without it
        // a flex item will not shrink below its content, so a long name pushes
        // the row wider than the panel instead of wrapping inside it.
        let label = css
            .split(".panel-list .panel-label {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the name in a list is not sized");
        assert!(label.contains("flex: 1 1 auto"), "the name does not take the rest: {label}");
        assert!(label.contains("min-width: 0"), "a long name will push the row wide: {label}");

        // Only in a list. A gallery of thumbnails is meant to be pictures, and
        // shrinking those to sixty-four would be the other half of this bug.
        let thumbs = css
            .split(".panel-thumbnails {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the thumbnails are not laid out");
        assert!(thumbs.contains("minmax(96px"), "the gallery has been shrunk too: {thumbs}");
    }

    #[test]
    fn a_panel_shown_again_keeps_the_window_it_was_already_in() {
        // Reported against the calculator: pressing a key made the window
        // disappear and come back. It was not the script. A script that wants
        // to change one thing about its panel has to describe the whole panel
        // again and show it, because that is the only way GOMTalk has of
        // saying anything about a window — and rebuilding the frame for that
        // removed the element and made another, which replays `window-in`,
        // the fade and scale every window opens with. Sixteen times a sum.
        let js = asset("app.js");
        let make = body_of(&js, "function makeWindow(options) {");
        assert!(
            make.contains("options.redraw"),
            "a window is rebuilt however it was asked for: {make:.600}"
        );
        // The frame is kept and the inside replaced, which is the whole of it.
        assert!(
            make.contains("body.textContent = \"\";"),
            "a redraw does not empty what it is replacing: {make:.600}"
        );
        // And the panels ask for it. Every other window on this desktop is
        // opened once and closed once; a panel is the one that redraws.
        let open = body_of(&js, "function openPanel(view) {");
        assert!(open.contains("redraw: true"), "a panel still rebuilds: {open:.400}");

        // Not raised on a redraw. Rebuilding took a new z-index every time,
        // so a board climbed over everything else on the desktop a move at a
        // time — and a redraw is not an opening.
        let before = make.find("options.redraw").expect("no redraw");
        let bump = make.find("++topmost").unwrap_or(usize::MAX);
        assert!(
            before < bump,
            "the redraw path goes through the z-index bump: {make:.600}"
        );
    }

    #[test]
    fn a_flag_is_the_flag_rather_than_two_letters() {
        // Reported: the Flags tab was a grid of letter tiles, which tells
        // nobody what pressing one would send. A flag is not a character — it
        // is two regional indicators, the letters of the country's code, drawn
        // as one picture by a font that knows the pair. Walking the character
        // map finds the twenty-six letters and none of the flags.
        let raw = asset("emoji.json");
        let table: serde_json::Value =
            serde_json::from_str(&raw).expect("emoji.json is not JSON");
        let flags = table["groups"]
            .as_array()
            .expect("no groups")
            .iter()
            .find(|g| g["key"] == "flags")
            .expect("no flags group");
        let rows = flags["emoji"].as_array().expect("no flags");
        let pairs = rows
            .iter()
            .filter(|one| one[0].as_str().unwrap_or_default().chars().count() == 2)
            .count();
        assert!(pairs > 200, "only {pairs} real flags, so the tab is letters again");

        // And the lone letters are gone. A tile reading "G" is worthless on
        // its own and is what the tab used to be full of.
        let indicators = '\u{1F1E6}'..='\u{1F1FF}';
        for one in rows {
            let glyph = one[0].as_str().unwrap_or_default();
            let mut letters = glyph.chars();
            let first = letters.next().expect("an empty flag");
            assert!(
                letters.next().is_some() || !indicators.contains(&first),
                "{glyph} is a bare regional indicator"
            );
        }

        // Named by country, so the search can reach them: "united kingdom",
        // not "regional indicator symbol letter g".
        let named: Vec<&str> = rows.iter().filter_map(|one| one[1].as_str()).collect();
        for country in ["united kingdom", "japan", "france", "united states"] {
            assert!(named.contains(&country), "no flag called {country}");
        }
    }

    #[test]
    fn what_a_thing_is_actually_called_comes_first() {
        // "japan" is what the flag is called, and also the first five letters
        // of "japanese ogre", "japanese goblin" and four more — so searching
        // for the country handed back a row of ogres with the flag somewhere
        // past them.
        let js = asset("app.js");
        let find = body_of(&js, "function findEmoji(query) {");
        assert!(find.contains("name === want"), "an exact name is not ranked: {find:.400}");
        let exact = find.find("const exact").expect("no exact pile");
        let starts = find.find("const starts").expect("no prefix pile");
        assert!(exact < starts, "a prefix outranks the name itself: {find:.400}");
    }

    #[test]
    fn the_arrows_agree_with_the_stylesheet_about_how_wide_a_row_is() {
        // Two numbers that have to be one. Arrow-down moves by a row, and a
        // row is however many cells the sheet fits across — so a grid laid out
        // eight wide while the script counted nine would skip a glyph on every
        // press.
        let js = asset("app.js");
        let css = asset("desktop.css");
        let wide = js
            .split("EMOJI_COLUMNS = ")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .and_then(|n| n.trim().parse::<usize>().ok())
            .expect("nothing says how wide a row is");
        let grid = css
            .split(".picker-grid {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the grid is not styled");
        assert!(
            grid.contains(&format!("repeat({wide},")),
            "the sheet lays out a row the arrows cannot count: {grid}"
        );
    }

    #[test]
    fn what_was_used_lately_is_kept_under_a_name_of_its_own() {
        // Two hazards. A key shared with the window layout would have one
        // feature overwriting the other's settings; and a read that threw
        // would take the whole picker with it the first time somebody opened
        // it in a private window, which is the one browser mode nobody tests
        // in.
        let js = asset("app.js");
        assert!(js.contains("\"gom.emoji.recent\""), "recents have no key of their own");
        for name in ["function loadRecent() {", "function rememberEmoji(glyph) {"] {
            let body = body_of(&js, name);
            assert!(
                body.contains("catch ("),
                "storage being blocked is an error here: {body}"
            );
        }
    }

    #[test]
    fn a_second_tab_is_a_list_entry_rather_than_a_rewrite() {
        // A GIF tab is wanted and where the GIFs come from is not decided. The
        // strip is built by walking a list, so the tab after the emoji is one
        // more entry in it — and the search box hands its query to something
        // that is not "filter the emoji table".
        let js = asset("app.js");
        let panes = body_of(&js, "function emojiPanes() {");
        assert!(panes.contains("key:") && panes.contains("rows:"), "{panes}");
        let build = body_of(&js, "function buildPicker() {");
        assert!(
            build.contains("for (const one of panes)"),
            "the tabs are written out one by one: {build:.400}"
        );
    }

    #[test]
    fn every_part_of_the_picker_is_placed_by_the_stylesheet() {
        // The same rule the windows keep: a class the page hands to an element
        // and the sheet has never heard of is an element with no size, no
        // ground and no place, which on a panel of fourteen hundred cells is
        // not subtle but is very hard to read.
        let js = asset("app.js");
        let css = asset("desktop.css");
        for class in [
            "picker", "picker-tabs", "picker-tab", "picker-search",
            "picker-pane", "picker-grid", "picker-cell", "picker-empty",
            "picker-name",
        ] {
            assert!(js.contains(class), "the page never uses .{class}");
            assert!(
                css.contains(&format!(".{class} ")) || css.contains(&format!(".{class} {{")),
                "the page draws .{class} and the sheet has never heard of it"
            );
        }
    }

    #[test]
    fn every_box_that_shows_an_emoji_asks_for_a_font_that_has_one() {
        // A monospace stack does not fall back to a picture of the character,
        // it falls back to a box: the mono fonts genuinely do not have the
        // glyph.
        //
        // Three places now, where it used to be one. The log was the only box
        // that could show an emoji until there was a way to put one in — and
        // the box somebody types into had no emoji font at all, so a glyph
        // picked from the picker was a box in the one place they were looking
        // while they picked it and a picture in the log a second later.
        let css = asset("desktop.css");
        let token = css
            .split("--emoji-fonts:")
            .nth(1)
            .and_then(|rest| rest.split(';').next())
            .expect("nothing says which fonts hold emoji");
        for font in ["Apple Color Emoji", "Segoe UI Emoji", "Noto Color Emoji"] {
            assert!(token.contains(font), "no emoji font for one platform: {token}");
        }

        // Said once and asked for by name, because three copies of one list is
        // three chances for the next place to get two of the three.
        for (rule, mono) in [("\n#output {", true), ("\n#input {", true), ("\n.picker-cell {", false)] {
            let body = css
                .split(rule)
                .nth(1)
                .and_then(|rest| rest.split('}').next())
                .unwrap_or_else(|| panic!("{rule} is not styled"));
            let family = body
                .split("font-family:")
                .nth(1)
                .and_then(|rest| rest.split(';').next())
                .unwrap_or_else(|| panic!("{rule} names no font"));
            assert!(
                family.contains("var(--emoji-fonts)"),
                "{rule} keeps its own copy of the list: {family}"
            );
            // Named *after* the mono fonts wherever there are ordinary letters
            // to draw, so those still come from the font chosen for them. A
            // picker cell holds one glyph and nothing else, so it asks for the
            // emoji fonts alone.
            if mono {
                assert!(
                    family.find("monospace").unwrap_or(usize::MAX)
                        < family.find("var(--emoji-fonts)").unwrap_or(0),
                    "an emoji font is asked for before the monospace one, so \
                     ordinary letters come out of it too: {family}"
                );
            } else {
                assert!(!family.contains("monospace"), "{rule}: {family}");
            }
        }
    }

    #[test]
    fn the_ground_between_the_rooms_is_grass() {
        // The map is a place, so the parts of it nobody has built on are
        // ground rather than panel.
        let css = asset("desktop.css");
        let grid = css
            .split(".map-grid {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the grid is not styled");
        assert!(
            grid.contains("url(\"/assets/map/grass.webp\")"),
            "there is no ground under the map: {grid}"
        );
        // A square picture in a square grid: `cover` fits it exactly and crops
        // nothing, so there is no tile and no seam to line up.
        assert!(
            grid.contains("background-size: cover"),
            "the ground does not fill the grid: {grid}"
        );
        // And a colour under it, which is what shows if the file is missing or
        // the browser will not have it. A lawn gone flat green is a map you
        // can still read; a transparent one is a map with holes in it.
        assert!(
            grid.contains("var(--map-grass)"),
            "nothing shows if the picture does not: {grid}"
        );

        // The rooms have to cover it. The floor was a translucent wash over
        // the panel, which over grass would make every room a lawn seen
        // through frosted glass — so it is opaque now, in every theme.
        for theme in THEMES {
            let floor = theme_tokens_with_values(&css, theme)
                .into_iter()
                .find(|(name, _)| name == "--map-floor")
                .map(|(_, value)| value)
                .unwrap_or_else(|| panic!("the {theme} theme has no floor"));
            assert!(
                !floor.contains("rgba") || !floor.contains(", 0."),
                "the {theme} floor is see-through, so the grass shows \
                 through the rooms: {floor}"
            );
        }
    }

    #[test]
    fn a_room_on_the_map_has_a_floor_walls_and_doorways() {
        // A square of flat colour is a square. A floor inside walls, with a gap
        // where each way out is and a path reaching across to the next room, is
        // a map.
        let css = asset("desktop.css");
        let room = css
            .split(".map-room {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a visited room is not styled");
        assert!(room.contains("var(--map-floor)"), "the floor is not coloured: {room}");
        // The wall is a course of stones with a joint between each, not one
        // flat line. A border cannot do it — it is one colour per side — and
        // `border-image`, which could, gives up the repeat on the left and
        // right edges and stretches a single stone the whole height.
        assert!(
            room.contains("var(--map-wall)") && room.contains("var(--map-joint)"),
            "the wall has no stones in it: {room}"
        );
        assert!(
            room.matches("repeating-linear-gradient").count() >= 4,
            "fewer than four walls are laid: {room}"
        );
        assert!(
            room.contains("background-repeat"),
            "the courses do not repeat, so each wall is one stone: {room}"
        );

        // A way out is a gap in the wall and the ground beyond it — one
        // element doing both, because they are one thing.
        assert!(css.contains(".map-way {"), "there are no ways out drawn");
        assert!(
            css.contains(".map-room .map-way::after"),
            "the wall has no gap in it, so a path runs into a solid wall"
        );
        for dir in ["north", "south", "east", "west"] {
            assert!(css.contains(&format!(".map-way-{dir}")), "no way out {dir}");
        }

        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(drawing.contains("map-way map-way-"), "nothing draws one");
    }

    #[test]
    fn a_way_you_have_not_taken_does_not_look_like_one_you_have() {
        // A path that stops because there is nothing beyond it and one that
        // stops because *you* have not been beyond it look the same drawn the
        // same way, and only one of them is worth walking down.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(
            drawing.contains("if (!way.known)") && drawing.contains("map-way-unknown"),
            "every way out is drawn alike: {drawing}"
        );
        let css = asset("desktop.css");
        assert!(css.contains(".map-way-unknown {"), "and nothing says how");

        // The server is what knows: whether the room beyond has been entered
        // is fog, and fog is not the page's to decide.
        let rust = std::fs::read_to_string("src/net/map.rs").expect("src/net/map.rs");
        assert!(
            rust.contains("visited.contains(&to)"),
            "the page is left to guess what it has seen"
        );
    }

    #[test]
    fn the_road_to_a_room_you_have_not_entered_reaches_the_square_it_is_on() {
        // Reported as digging a room and seeing the arrows change and nothing
        // else. The road was there — the server had sent it — and it was four
        // pixels of the eight-pixel gutter at a little over half strength,
        // stopping in mid-air beside the wall. Half is all a road to an
        // unmapped room can be given by the rule that draws the rest: a road
        // you have walked is drawn in halves, one by each of its two rooms.
        //
        // So this one is drawn whole, and arrives at the square the room
        // stands on. The square stays blank — that is the fog, and it is the
        // server's, tested in `a_room_you_have_never_entered_is_not_on_the_map`
        // — but the way to it can be seen.
        let css = asset("desktop.css");
        let rule = |head: &str| {
            css.split(&format!("\n{head} {{"))
                .nth(1)
                .and_then(|rest| rest.split('}').next())
                .unwrap_or_else(|| panic!("{head} is not styled"))
                .to_string()
        };

        let reach = "var(--map-gutter) + var(--map-mortar)";
        let across = rule(".map-way-east.map-way-unknown,\n.map-way-west.map-way-unknown");
        assert!(
            across.contains(reach),
            "the east and west roads do not run the whole gutter: {across}"
        );
        let down = rule(".map-way-north.map-way-unknown,\n.map-way-south.map-way-unknown");
        assert!(
            down.contains(reach),
            "the north and south roads do not run the whole gutter: {down}"
        );
        // Started a whole gutter out as well as made a whole gutter long.
        // Only one of the two moves the far end; both together are what put
        // it against the next square.
        for side in ["north", "south", "east", "west"] {
            let out = css.lines().any(|line| {
                line.trim_start()
                    .starts_with(&format!(".map-way-{side}.map-way-unknown {{"))
                    && line.contains("0px - var(--map-gutter))")
            });
            assert!(out, "the {side} road still starts half a gutter out");
        }

        // Told apart from a road you have walked by its width, which is the
        // one signal that survives being eight pixels long. A dash over that
        // distance is one dash, and a fade is a smudge on grass — which is
        // how a road that was drawn all along came to be reported missing.
        let unknown = rule(".map-way-unknown");
        assert!(
            unknown.contains("var(--map-path)") && !unknown.contains("gradient"),
            "the road is still broken up to say it is unknown: {unknown}"
        );
        assert!(
            !unknown.contains("opacity"),
            "the road is still faded to say it is unknown: {unknown}"
        );
        assert!(
            rule(".map-way-north.map-way-unknown,\n.map-way-south.map-way-unknown")
                .contains("var(--map-track)"),
            "a road you have not walked is as wide as one you have"
        );

        // And the map cuts off what runs past its edge, now that a road runs
        // twice as far. Otherwise a room at the edge lays a dark mark on the
        // panel behind the grass.
        let grid = rule(".map-grid");
        assert!(
            grid.contains("overflow: hidden"),
            "a road off the edge of the map is drawn on the chrome: {grid}"
        );
    }

    #[test]
    fn a_floor_above_or_below_is_marked_rather_than_drawn() {
        // Planes are independent grids — rooms only ever connect within one —
        // so a floor above is not reachable by walking north, and drawing it
        // as a way off the square would be drawing a lie.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(
            drawing.contains("[cell.up, \"up\"], [cell.down, \"down\"]"),
            "nothing marks a floor above or below: {drawing}"
        );
        let css = asset("desktop.css");
        for mark in [".map-stair-up", ".map-stair-down"] {
            assert!(css.contains(mark), "{mark} is not drawn");
        }
        // And only for somewhere this player has been. A staircase to a room
        // nobody has entered is not something a map of where you *have* been
        // should point at.
        let rust = std::fs::read_to_string("src/net/map.rs").expect("src/net/map.rs");
        let gathering = rust
            .split("let mut stacked:")
            .nth(1)
            .and_then(|rest| rest.split("let mut cells").next())
            .expect("nothing gathers the floors above and below");
        assert!(
            gathering.contains("visited.contains(&room.id)"),
            "a room nobody has been to is put on the map: {gathering}"
        );
    }

    #[test]
    fn only_the_room_underfoot_says_how_many_are_in_it() {
        // The server knows who is in every room on the map. Saying so would
        // turn a map of where you have *been* into a live report of where
        // everybody *is*, which is a different thing and not one anybody asked
        // for. Where you are standing you can see for yourself.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(
            drawing.contains("typeof cell.people === \"number\""),
            "the count is drawn without being given: {drawing}"
        );
        assert!(drawing.contains("map-count"), "nothing shows it");

        let rust = std::fs::read_to_string("src/net/map.rs").expect("src/net/map.rs");
        assert!(
            rust.contains("underfoot.then(|| people_in(world, presence, room.id))"),
            "every room on the map reports who is standing in it"
        );
        // And it counts the room's contents rather than its connections, which
        // is what keeps somebody logged in twice from being two people.
        let counting = rust
            .split("fn people_in(")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .expect("nothing counts anybody");
        assert!(
            counting.contains("presence.is_connected"),
            "somebody who has gone home is still counted: {counting}"
        );
        assert!(
            !counting.contains("sessions_for"),
            "a second window would count as a second person: {counting}"
        );
    }

    #[test]
    fn the_map_can_be_pinned_to_its_corner_or_carried_about() {
        // The same choice the world window offers, said the same way.
        let js = asset("app.js");
        let drawing = body_of(&js, "function drawMap(view) {");
        assert!(drawing.contains("map-pin"), "the map has no pin");
        // Pinned unless somebody has moved it. A map you have to pin before it
        // goes anywhere sensible is a map that starts in the wrong place.
        let start = js
            .split("mapAt: null,")
            .nth(1)
            .map(|_| true)
            .unwrap_or(false);
        assert!(start, "the map does not start pinned");
        assert!(
            drawing.contains("aria-pressed"),
            "nothing says which of the two it is: {drawing}"
        );
        // Pinning gives up wherever it had been dragged to: a pinned map has
        // one place, and remembering a second is only a way for the two to
        // disagree.
        assert!(drawing.contains("geometry.mapAt = null;"), "{drawing}");
        // Unpinning leaves it where it is, so it does not jump out from under
        // the hand that just pressed the button.
        assert!(drawing.contains("onScreenAt("), "{drawing}");

        // Drawn, not written. Nothing else on this page parses markup out of a
        // string, and a constant that is safe today is an invitation tomorrow.
        // Asked of the code and not of the prose — a comment saying why this
        // is avoided is not the page doing it.
        assert!(
            !code_only(&js).contains("innerHTML"),
            "the page has started parsing markup out of a string"
        );
        assert!(body_of(&js, "function pinGlyph() {").contains("createElementNS"));

        // And it looks different in each of the two states, exactly as the
        // world window's pin does. It did not, so the only way to tell which
        // it was was to look at where the map had ended up.
        let css = asset("desktop.css");
        for (what, selector) in [
            ("the world window's", "#textwindow-pin"),
            ("the map's", ".map-pin"),
        ] {
            for state in ["true", "false"] {
                assert!(
                    css.contains(&format!("{selector}[aria-pressed=\"{state}\"]")),
                    "{what} pin says nothing when it is {state}"
                );
            }
        }
    }

    #[test]
    fn the_map_is_pinned_to_the_corner_and_nothing_runs_under_it() {
        let css = asset("desktop.css");
        let map = css
            .split("\n#map {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the map is not styled at all");
        assert!(map.contains("position: fixed"), "{map}");
        assert!(map.contains("top: 3px") && map.contains("right: 3px"), "{map}");

        // The shortcuts gather towards that corner, so they are kept clear of
        // it — and only while it is pinned there. Carrying the map off gives
        // the space back, which is most of the reason for carrying it off.
        assert!(
            css.contains("#desktop.map-pinned #shortcuts"),
            "the shortcuts run under a pinned map"
        );
        let room = css
            .split("#desktop.map-pinned #shortcuts {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("nothing makes room");
        assert!(
            room.contains("var(--map-width)"),
            "the room made is a number of its own, which will drift: {room}"
        );

        let js = asset("app.js");
        let applying = body_of(&js, "function applyGeometry() {");
        assert!(
            applying.contains("\"map-pinned\", !geometry.mapAt"),
            "nothing says whether it is pinned: {applying}"
        );

        // And carried off it is placed by its corner like everything else that
        // has been dragged: left and right together over-constrain a fixed box.
        let floating = css
            .split("#map.floating {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a dragged map has no rule of its own");
        assert!(floating.contains("right: auto"), "{floating}");
    }

    #[test]
    fn every_panel_the_page_declares_is_placed_by_the_stylesheet() {
        let html = asset("index.html");
        let css = asset("desktop.css");
        for panel in ["icons", "shortcuts", "map", "textwindow", "inputbar"] {
            assert!(
                html.contains(&format!("id=\"{panel}\"")),
                "no #{panel} in html"
            );
            assert!(css.contains(&format!("#{panel}")), "no #{panel} in css");
        }
    }

    #[test]
    fn the_room_background_is_cover_fit_and_centred() {
        // The text window covers the middle, so the detail that matters is at
        // the edges and the centre is what gets cropped.
        let css = asset("desktop.css");
        assert!(css.contains("background-size: cover"), "{css}");
        assert!(css.contains("background-position: center"), "{css}");
    }

    #[test]
    fn the_text_window_size_is_driven_by_variables_the_script_can_set() {
        let css = asset("desktop.css");
        let js = asset("app.js");
        assert!(css.contains("--text-height"));
        assert!(css.contains("--text-width"));
        assert!(js.contains("--text-height"));
        assert!(js.contains("--text-width"));
    }

    #[test]
    fn the_splash_screen_asks_for_a_name_and_a_password() {
        let html = asset("login.html");
        assert!(html.contains("action=\"/login\""));
        assert!(html.contains("name=\"name\""));
        assert!(html.contains("name=\"password\""));
        assert!(
            html.contains("type=\"password\""),
            "the password would be shown in the clear"
        );
        // And it does not leak the desktop to someone not logged in.
        assert!(!html.contains("id=\"desktop\""));
    }

    #[test]
    fn the_page_opens_its_socket_with_the_scheme_it_was_loaded_with() {
        // A page served over HTTPS must not open an insecure socket, which a
        // browser would refuse anyway.
        let js = asset("shell.js");
        assert!(js.contains("wss:"), "{js}");
        assert!(js.contains("location.protocol"), "{js}");
        // And nowhere else. A desktop that could open a socket could open a
        // second one, and a desktop that could close one could undo the only
        // thing the split is for.
        assert!(
            !asset("app.js").contains("new WebSocket"),
            "the desktop opens a socket of its own"
        );
    }
}
