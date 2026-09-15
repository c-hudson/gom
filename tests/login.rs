//! The front door: the page a stranger meets before they have a character.
//!
//! Everything here runs against a real server over real sockets, because the
//! whole point of this page is what somebody who has *not* connected can reach.
//! A unit test asking the same functions in memory would be asking them with a
//! session already in hand, which is the case that does not matter.

mod harness;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use harness::{GOD_PASSWORD, Options, Server};

/// One HTTP request, and everything that comes back.
fn request(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    // Argon2 is slow on purpose and these servers run side by side; a short
    // timeout here blames the server for the machine being busy.
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    stream.write_all(request.as_bytes()).expect("sending");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

fn get(port: u16, path: &str) -> String {
    request(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
    )
}

fn post(port: u16, path: &str, body: &str) -> String {
    request(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        ),
    )
}

/// Put a picture on an object, the way the desktop's drag-and-drop does.
fn upload(server: &Server, name: &str, password: &str, dbref: i64, bytes: &[u8]) -> String {
    let cookie = web_login(server, name, password);
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    write!(
        stream,
        "POST /upload/{dbref} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Cookie: {cookie}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
        bytes.len()
    )
    .expect("sending the upload headers");
    stream.write_all(bytes).expect("sending the picture");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

fn web_login(server: &Server, name: &str, password: &str) -> String {
    let reply = post(
        server.port,
        "/login",
        &format!("name={name}&password={password}"),
    );
    cookie(&reply).unwrap_or_else(|| panic!("no cookie for {name}:\n{reply}"))
}

fn status(reply: &str) -> String {
    reply.lines().next().unwrap_or_default().to_string()
}

fn cookie(reply: &str) -> Option<String> {
    reply
        .lines()
        .find(|line| line.to_lowercase().starts_with("set-cookie:"))
        .map(|line| line.split_once(':').unwrap().1.trim().to_string())
}

/// One named cookie out of a reply that may be setting several.
fn cookie_named(reply: &str, name: &str) -> Option<String> {
    reply
        .lines()
        .filter(|line| line.to_lowercase().starts_with("set-cookie:"))
        .map(|line| line.split_once(':').unwrap().1.trim().to_string())
        .find(|value| value.starts_with(&format!("{name}=")))
}

/// A GET carrying cookies, which is how a browser comes back.
fn get_with(port: u16, path: &str, cookies: &str) -> String {
    request(
        port,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Cookie: {cookies}\r\n\r\n"
        ),
    )
}

/// A POST carrying cookies.
fn post_with(port: u16, path: &str, body: &str, cookies: &str) -> String {
    request(
        port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Cookie: {cookies}\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        ),
    )
}

// ---- Remember me -------------------------------------------------------------
//
// Over plain HTTP, which is what these sockets are, so the cookie is the one
// that carries no `Secure`. The name and the session are two cookies for a
// reason: one says who you were last time and one says who you are, and only
// the second is any use to anybody who steals it.

const REMEMBERED: &str = "gom_name_http";

#[test]
fn a_name_is_remembered_when_the_box_is_ticked() {
    let server = Server::start("remember-name");

    // Nothing is remembered before anybody asks for it.
    let first = get(server.port, "/");
    assert!(!first.contains("value=\"God\""), "{first}");
    assert!(!first.contains("checked"), "{first}");

    let in_ = post(
        server.port,
        "/login",
        &format!("name=God&password={GOD_PASSWORD}&remember=1"),
    );
    assert!(status(&in_).contains("303"), "{}", status(&in_));
    let remembered = cookie_named(&in_, REMEMBERED).unwrap_or_else(|| panic!("no name cookie:\n{in_}"));
    assert!(remembered.contains("God"), "{remembered}");
    // A year, and no browser is asked to keep it a moment longer.
    assert!(remembered.contains("Max-Age=31536000"), "{remembered}");
    // The session is still the first cookie on the reply, and still the one
    // that admits anybody.
    assert!(cookie(&in_).unwrap().starts_with("gom_session"), "{in_}");

    // Coming back: the name is in the box, the tick is set, and the cursor is
    // in the password because that is all there is left to type.
    let back = get_with(server.port, "/", "gom_name_http=God");
    assert!(back.contains(r#"value="God""#), "{back}");
    assert!(back.contains("checked"), "{back}");
    assert!(back.contains(r#"current-password" required autofocus>"#), "{back}");
    // And the password box is empty, which is the whole point of the feature
    // having a name in it and nothing else.
    let field = back
        .lines()
        .find(|l| l.contains("current-password"))
        .expect("no password field");
    assert!(!field.contains("value="), "{field}");
    server.stop();
}

#[test]
fn a_remembered_name_admits_nobody_on_its_own() {
    // The name is a convenience and never a credential: the password is asked
    // for every time, and a wrong one is refused however well the machine is
    // known.
    let server = Server::start("remember-not-a-key");

    let wrong = post_with(
        server.port,
        "/login",
        "name=God&password=notthepassword",
        "gom_name_http=God",
    );
    assert!(status(&wrong).contains("401"), "{}", status(&wrong));
    assert!(cookie_named(&wrong, "gom_session_http").is_none(), "{wrong}");
    // Refused, and the name is still in the box for the next try.
    assert!(wrong.contains(r#"value="God""#), "{wrong}");
    assert!(wrong.contains("class=\"error\""), "{wrong}");
    server.stop();
}

#[test]
fn unticking_the_box_forgets_the_name() {
    let server = Server::start("remember-forget");

    let out = post_with(
        server.port,
        "/login",
        &format!("name=God&password={GOD_PASSWORD}"),
        "gom_name_http=God",
    );
    assert!(status(&out).contains("303"), "{}", status(&out));
    let cleared = cookie_named(&out, REMEMBERED).unwrap_or_else(|| panic!("nothing forgot it:\n{out}"));
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(cleared.starts_with("gom_name_http=;"), "{cleared}");
    server.stop();
}

#[test]
fn a_login_that_remembers_nothing_says_nothing_about_it() {
    // A browser with no remembered name is not handed a cookie to clear.
    let server = Server::start("remember-quiet");
    let in_ = post(
        server.port,
        "/login",
        &format!("name=God&password={GOD_PASSWORD}"),
    );
    assert!(status(&in_).contains("303"), "{}", status(&in_));
    assert!(cookie_named(&in_, REMEMBERED).is_none(), "{in_}");
    server.stop();
}

#[test]
fn a_guest_is_nobodys_remembered_name() {
    let server = Server::start("remember-guest");
    let in_ = post(server.port, "/guest", "");
    assert!(status(&in_).contains("303"), "{}", status(&in_));
    assert!(cookie_named(&in_, REMEMBERED).is_none(), "{in_}");
    server.stop();
}

#[test]
fn the_page_never_shows_the_marks_it_is_rendered_from() {
    // The file on disk is a template. Both spellings of its address answer
    // with the rendered page, because there is only one page.
    let server = Server::start("remember-markers");
    for path in ["/", "/login.html", "/?lost=1"] {
        let page = get_with(server.port, path, "gom_name_http=God");
        assert!(status(&page).contains("200"), "{path}: {}", status(&page));
        assert!(page.contains(r#"value="God""#), "{path}: {page}");
        for marker in ["<!-- NAME -->", "<!-- FOCUS -->", "<!-- REMEMBER -->", "<!-- ERROR -->"] {
            assert!(!page.contains(marker), "{path} still carries {marker}:\n{page}");
        }
    }
    server.stop();
}

#[test]
fn a_name_in_a_hand_written_cookie_cannot_write_the_page() {
    // The cookie is this server's, but nothing stops somebody writing their
    // own — so what comes back out of one is escaped like any other text.
    let server = Server::start("remember-injection");
    let page = get_with(
        server.port,
        "/",
        "gom_name_http=x%22%20onfocus%3D%22alert(1)",
    );
    assert!(!page.contains(r#"onfocus=""#), "{page}");
    assert!(
        page.contains(r#"value="x&quot; onfocus=&quot;alert(1)""#),
        "{page}"
    );
    server.stop();
}

// ---- Coming back after the server has gone -----------------------------------
//
// A socket that will not open says nothing about why. The WebSocket API does
// not hand the handshake's status code to script, so "the server is down" and
// "the server is up and does not know you" reach the page as the same event.
// It used to retry against both for ever, which meant that after a restart
// every tab anybody had left open sat saying "Reconnecting…" until it was
// closed by hand.
//
// These run against real processes because the thing being tested is what
// survives one dying: a session lives in the gate's memory, and a gate that
// has died has forgotten every cookie it ever issued.

#[test]
fn a_cookie_is_good_until_the_server_that_issued_it_goes_away() {
    let scratch = harness::Scratch::new("lost-session");

    let cookie = {
        let first = Server::start_with(
            "lost-session",
            Options {
                data_dir: Some(scratch.path.clone()),
                ..Options::default()
            },
        );
        let cookie = web_login(&first, "God", GOD_PASSWORD);

        // While it is up, the page can ask whether it is still known and be
        // told yes. This is what makes a transient drop different from a
        // restart, and it is the whole of what the reconnect loop needs.
        let asked = request(
            first.port,
            &format!(
                "GET /whoami HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
                 Cookie: {cookie}\r\n\r\n"
            ),
        );
        assert!(status(&asked).contains("200"), "a live session was refused:\n{asked}");

        // And somebody with no cookie is told no, rather than being left to
        // guess from a socket that merely closed.
        let stranger = get(first.port, "/whoami");
        assert!(
            status(&stranger).contains("401"),
            "a stranger was not turned away:\n{stranger}"
        );
        cookie
    };

    // The same data, a new process. Everything about the world came back;
    // the sessions did not, because they were never anywhere but memory.
    let second = Server::start_with(
        "lost-session",
        Options {
            data_dir: Some(scratch.path.clone()),
            ..Options::default()
        },
    );
    let after = request(
        second.port,
        &format!(
            "GET /whoami HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Cookie: {cookie}\r\n\r\n"
        ),
    );
    assert!(
        status(&after).contains("401"),
        "a cookie from before the restart was still accepted:\n{after}"
    );
}

#[test]
fn somebody_sent_back_by_a_lost_socket_is_told_why() {
    // Without this they arrive at a login form for no reason they can see,
    // having done nothing but leave a tab open.
    let server = Server::start("lost-notice");

    let told = get(server.port, "/?lost=1");
    assert!(status(&told).contains("200"), "{told}");
    assert!(
        told.contains("Connection lost.<br>Reauthentication needed."),
        "no explanation on the page, or it is not on two lines:\n{told}"
    );
    // Still the real login page, not a stripped-down substitute: somebody who
    // has just been logged out wants to log back in.
    assert!(told.contains("action=\"/login\""), "{told}");

    // And an ordinary visit says nothing about it.
    let ordinary = get(server.port, "/");
    assert!(
        !ordinary.contains("Reauthentication needed"),
        "everybody is being told the connection was lost:\n{ordinary}"
    );
}

#[test]
fn the_login_page_cannot_be_made_to_say_something_it_was_handed() {
    // The parameter is a flag, and the sentence is chosen from it here. A page
    // that printed what a link told it to print is a page anybody can put
    // words in the mouth of — and this one is shown to people who have just
    // been logged out, which is exactly when somebody is least suspicious.
    let server = Server::start("lost-injection");

    let crafted = get(server.port, "/?lost=Your+account+was+closed.+Email+me.");
    assert!(!crafted.contains("Email me"), "the page repeated a link's words:\n{crafted}");
    assert!(
        !crafted.contains("Reauthentication needed"),
        "anything at all in the parameter turned the notice on:\n{crafted}"
    );
}

#[test]
fn the_login_page_offers_all_three_ways_in() {
    let server = Server::start("login-page");
    let page = get(server.port, "/");
    assert!(status(&page).contains("200"), "{}", status(&page));
    for control in [
        r#"action="/login""#,
        r#"action="/guest""#,
        r#"action="/create""#,
    ] {
        assert!(page.contains(control), "the page has no {control}:\n{page}");
    }
    // And the backdrop, which is the whole reason /splash exists.
    assert!(page.contains("splash-ground"), "{page}");
    server.stop();
}

#[test]
fn the_backdrop_is_the_master_rooms_own_picture() {
    let server = Server::start("login-splash");
    // Every world gets one at boot, so this is never a blank page.
    let reply = get(server.port, "/splash");
    assert!(status(&reply).contains("200"), "{}", status(&reply));
    assert!(
        reply.to_lowercase().contains("content-type: image/"),
        "the backdrop is not an image:\n{}",
        reply.lines().take(8).collect::<Vec<_>>().join("\n")
    );
    server.stop();
}

#[test]
fn an_unapproved_picture_is_never_the_first_thing_a_stranger_sees() {
    // The one rule this whole page has to keep: whatever the master room is
    // pointed at, nothing that is still waiting to be looked at goes out to
    // somebody who has not even connected.
    let server = Server::start("login-splash-pending");

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let made = ada.send("@create Portrait");
    let dbref: i64 = made
        .split('#')
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|n| n.trim().parse().ok())
        .expect("a dbref for the Portrait");

    let picture = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("web/assets/backgrounds/campfire.jpg"),
    )
    .expect("the shipped art");
    let uploaded = upload(&server, "Ada", "swordfish99", dbref, &picture);
    assert!(uploaded.contains("\"state\":\"pending\""), "{uploaded}");

    let mut god = server.as_god();
    god.send(&format!("@set #0/BACKGROUND=/picture/{dbref}"));

    let reply = get(server.port, "/splash");
    assert!(
        status(&reply).contains("404"),
        "a picture nobody has approved was served to a stranger:\n{}",
        status(&reply)
    );

    // Approved, it is exactly what the login page shows — so the refusal above
    // is about the moderation state and not about the route being broken.
    god.send(&format!("@approve #{dbref}"));
    let now = get(server.port, "/splash");
    assert!(status(&now).contains("200"), "{}", status(&now));
    assert!(
        now.to_lowercase().contains("content-type: image/"),
        "{now:.400}"
    );
    server.stop();
}

#[test]
fn a_guest_can_look_around_without_making_a_character() {
    let server = Server::start("login-guest");
    let reply = post(server.port, "/guest", "");
    assert!(status(&reply).contains("303"), "{}", status(&reply));
    assert!(cookie(&reply).is_some(), "no session was started:\n{reply}");

    // The character is real and standing in Limbo. `examine` rather than
    // `look`, and the difference is the point: a cookie is not a connection —
    // a web session becomes one when the browser opens its socket — and
    // looking around lists who is *present*. Examining a room lists what is
    // actually in it, which is what an owner needs and is exactly this case.
    let mut god = server.as_god();
    let holding = god.send("examine here");
    assert!(holding.contains("_Guest"), "no guest was made:\n{holding}");
    server.stop();
}

#[test]
fn the_sixth_guest_is_turned_away_with_a_reason() {
    let server = Server::start("login-guest-limit");
    // Held open, because a guest nobody is using is handed to the next person
    // rather than counting against the limit.
    let mut held = Vec::new();
    for _ in 0..5 {
        let mut telnet = server.telnet();
        telnet.banner();
        let reply = telnet.send_slow("guest");
        assert!(!reply.contains("Sorry"), "{reply}");
        held.push(telnet);
    }
    let refused = post(server.port, "/guest", "");
    assert!(status(&refused).contains("401"), "{}", status(&refused));
    assert!(
        refused.to_lowercase().contains("guest"),
        "the refusal does not say what was wrong:\n{refused}"
    );
    drop(held);
    server.stop();
}

#[test]
fn a_character_can_be_made_from_the_login_page() {
    let server = Server::start("login-create");
    let reply = post(
        server.port,
        "/create",
        "name=Wilhelmina&password=hunter2000",
    );
    assert!(status(&reply).contains("303"), "{}", status(&reply));
    assert!(cookie(&reply).is_some(), "no session was started:\n{reply}");

    // The character is real: it can be connected to from a terminal too.
    let mut telnet = server.telnet();
    telnet.banner();
    let connected = telnet.send_slow("connect Wilhelmina hunter2000");
    assert!(
        !connected.contains("did not"),
        "the new character cannot log in:\n{connected}"
    );
    server.stop();
}

#[test]
fn a_bad_new_character_comes_back_to_the_page_with_the_reason_on_it() {
    let server = Server::start("login-create-refused");
    let reply = post(server.port, "/create", "name=God&password=hunter2000");
    assert!(status(&reply).contains("401"), "{}", status(&reply));
    // The page, not a bare error: whoever this is still has to get in.
    assert!(reply.contains(r#"action="/login""#), "{reply}");
    assert!(reply.contains("class=\"error\""), "{reply}");
    server.stop();
}

#[test]
fn the_telnet_side_offers_the_same_door() {
    let server = Server::start("login-guest-telnet");
    let mut telnet = server.telnet();
    let banner = telnet.banner();
    assert!(banner.contains("guest"), "{banner}");
    // What a MUD player will actually type.
    let reply = telnet.send_slow("connect guest");
    assert!(
        reply.contains("_Guest") || reply.contains("Limbo"),
        "connect guest did not let anyone in:\n{reply}"
    );
    // God's password is not needed for any of this, and this line is here so
    // the constant stays used if the assertions above change.
    assert!(!GOD_PASSWORD.is_empty());
    server.stop();
}
