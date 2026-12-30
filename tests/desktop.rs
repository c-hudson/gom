//! The graphical side, driven the way a browser drives it: log in over HTTP,
//! upgrade to a WebSocket, and read the events a desktop would render.
//!
//! Manual checks 2 and 4 from the plan. The room view has plenty of unit tests,
//! but they all build a world in memory and call the view function directly.
//! Nothing until now has shown that a real browser's cookie gets it a real
//! socket carrying real events.

mod harness;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use harness::{Server, says};
use serde_json::Value;

/// The example key from RFC 6455. The reply's accept hash is not checked here —
/// that is the browser's job, and this test is exercising the server.
const WS_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

/// Just enough of a WebSocket client to read what the desktop would be sent.
struct Socket {
    stream: TcpStream,
    /// Bytes read past the end of the handshake, which are already frames.
    spare: Vec<u8>,
    /// The token that gets this page its connection back, once given one.
    token: Option<String>,
    /// How many frames from the world it has had, counted as the page counts
    /// them.
    seen: u64,
}

impl Socket {
    /// Log in the way the login page does, then upgrade with the cookie it set.
    fn open(server: &Server, name: &str, password: &str) -> Self {
        Socket::open_at(server, name, password, "/ws")
    }

    /// The same, asking at a particular address — to have a connection back.
    fn open_at(server: &Server, name: &str, password: &str, path: &str) -> Self {
        let cookie = log_in(server, name, password);
        Socket::on_cookie(server, &cookie, path)
    }

    /// Upgrade a WebSocket on a cookie already in hand — for a test that has to
    /// keep the cookie to see what a logout does to it.
    fn on_cookie(server: &Server, cookie: &str, path: &str) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
        stream
            .set_read_timeout(Some(Duration::from_millis(300)))
            .expect("setting a read timeout");
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {WS_KEY}\r\nCookie: {cookie}\r\n\r\n"
        )
        .expect("sending the upgrade request");
        stream.flush().expect("flushing");

        // Read exactly up to the end of the headers; anything after is a frame.
        let mut buffer = Vec::new();
        let mut byte = [0u8; 1];
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match stream.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    buffer.push(byte[0]);
                    if buffer.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        let head = String::from_utf8_lossy(&buffer).into_owned();
        assert!(
            head.contains("101"),
            "the server would not upgrade the connection:\n{head}"
        );

        Self {
            stream,
            spare: Vec::new(),
            token: None,
            seen: 0,
        }
    }

    /// Where to ask for this page's connection back.
    fn back_at(&self) -> String {
        format!(
            "/ws?resume={}&seen={}",
            self.token.as_deref().expect("never given a token"),
            self.seen
        )
    }

    /// Lose the socket the way a network loses one: no goodbye.
    fn cut(self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    fn fill(&mut self, wanted: usize, deadline: Instant) -> bool {
        let mut buffer = [0u8; 8192];
        while self.spare.len() < wanted {
            if Instant::now() >= deadline {
                return false;
            }
            match self.stream.read(&mut buffer) {
                Ok(0) => return false,
                Ok(n) => self.spare.extend_from_slice(&buffer[..n]),
                Err(_) => continue,
            }
        }
        true
    }

    /// The next text frame, decoded as JSON. Control frames are skipped.
    fn next(&mut self, patience: Duration) -> Option<Value> {
        let deadline = Instant::now() + patience;
        loop {
            if !self.fill(2, deadline) {
                return None;
            }
            let opcode = self.spare[0] & 0x0f;
            let short = (self.spare[1] & 0x7f) as usize;
            let (length, header) = match short {
                126 => {
                    if !self.fill(4, deadline) {
                        return None;
                    }
                    (
                        u16::from_be_bytes([self.spare[2], self.spare[3]]) as usize,
                        4,
                    )
                }
                127 => {
                    if !self.fill(10, deadline) {
                        return None;
                    }
                    let mut n = [0u8; 8];
                    n.copy_from_slice(&self.spare[2..10]);
                    (u64::from_be_bytes(n) as usize, 10)
                }
                n => (n, 2),
            };
            if !self.fill(header + length, deadline) {
                return None;
            }
            let payload: Vec<u8> = self.spare[header..header + length].to_vec();
            self.spare.drain(..header + length);
            match opcode {
                1 => {
                    if let Ok(value) = serde_json::from_slice::<Value>(&payload) {
                        // Counted as the page counts: everything but what the
                        // gate says about the socket itself.
                        match value["type"].as_str() {
                            Some("session") => {
                                self.token = value["resume"].as_str().map(str::to_string);
                                self.seen = 0;
                            }
                            Some("resumed") => self.seen = value["seen"].as_u64().unwrap_or(0),
                            Some("pong") | Some("doom_sound") => {}
                            _ => self.seen += 1,
                        }
                        return Some(value);
                    }
                }
                8 => return None, // closed
                // Answered, as every browser answers one by itself: a socket
                // that never did would be taken for a dead one.
                9 => self.send_frame(0x8a, &payload),
                _ => continue, // pong, binary: not the desktop's business
            }
        }
    }

    /// The next `room` event naming a particular room.
    ///
    /// A single command can produce several room events in a row — digging an
    /// exit changes the room you are standing in before you walk through it —
    /// so waiting for the first one would be waiting for the wrong one.
    fn room_named(&mut self, name: &str, patience: Duration) -> Value {
        let deadline = Instant::now() + patience;
        let mut last = Value::Null;
        while Instant::now() < deadline {
            let room = self.next_of("room", Duration::from_secs(3));
            if room["name"].as_str() == Some(name) {
                return room;
            }
            last = room;
        }
        panic!("never arrived in {name:?}; the last room seen was {last}");
    }

    /// The next event of a given type, ignoring whatever else arrives first.
    fn next_of(&mut self, kind: &str, patience: Duration) -> Value {
        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            let Some(event) = self.next(Duration::from_millis(600)) else {
                continue;
            };
            if event.get("type").and_then(Value::as_str) == Some(kind) {
                return event;
            }
        }
        panic!("no {kind:?} event arrived");
    }

    fn command(&mut self, line: &str) {
        self.send_raw(serde_json::json!({ "type": "cmd", "line": line }));
    }

    /// Send any message the page could send.
    fn send_raw(&mut self, message: serde_json::Value) {
        let body = message.to_string();
        self.send_frame(0x81, body.as_bytes());
    }

    /// One masked frame, as a client must send it.
    fn send_frame(&mut self, first: u8, payload: &[u8]) {
        let mut frame = vec![first];
        // A client frame must be masked, so the mask is not optional even here.
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.stream.write_all(&frame).expect("sending a frame");
        self.stream.flush().expect("flushing");
    }
}

/// Close the socket the way a tab closing or a page reloading does: a close
/// frame saying "going away".
impl Socket {
    fn going_away(mut self) {
        // 1001, masked like every frame a client sends.
        self.send_frame(0x88, &1001u16.to_be_bytes());
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    /// Read until nothing more arrives for a moment, so the count is current.
    fn settle(&mut self) -> Vec<Value> {
        let mut had = Vec::new();
        while let Some(frame) = self.next(Duration::from_millis(700)) {
            had.push(frame);
        }
        had
    }
}

/// Post the login form and return the session cookie it sets.
fn log_in(server: &Server, name: &str, password: &str) -> String {
    // Tried more than once. On a busy machine — a clean checkout compiling and
    // running everything at the same time — a connection is occasionally reset
    // before the reply comes back. That is the machine being loaded, not the
    // server being wrong, and a suite that fails for it is a suite nobody
    // trusts.
    let mut last = String::new();
    for attempt in 0..3 {
        match log_in_once(server, name, password) {
            Ok(cookie) => return cookie,
            Err(why) => {
                last = why;
                std::thread::sleep(Duration::from_millis(200 * (attempt + 1)));
            }
        }
    }
    panic!("could not log in as {name} after three tries: {last}");
}

fn log_in_once(server: &Server, name: &str, password: &str) -> Result<String, String> {
    let mut stream =
        TcpStream::connect(("127.0.0.1", server.port)).map_err(|e| e.to_string())?;
    // Generous, and it has to be. Verifying a password is argon2, which is slow
    // on purpose, and these tests run six servers side by side — a short
    // timeout here is a flaky suite that blames the server for the harness.
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    let body = format!("name={name}&password={password}");
    write!(
        stream,
        "POST /login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: {}\r\n\r\n{}",
        body.len(),
        body
    )
    .expect("posting the login form");
    stream.flush().expect("flushing");

    let mut reply = String::new();
    // Not swallowed: an empty reply and a read that timed out look identical
    // afterwards, and telling them apart is the difference between "the login
    // was refused" and "the machine was too busy to answer".
    if let Err(e) = stream.read_to_string(&mut reply)
        && reply.is_empty()
    {
        return Err(e.to_string());
    }
    let header = reply
        .lines()
        .find(|line| line.to_lowercase().starts_with("set-cookie:"))
        .ok_or_else(|| format!("no cookie was set:\n{reply}"))?;
    let value = header
        .split_once(':')
        .ok_or("a malformed cookie header")?
        .1
        .split(';')
        .next()
        .ok_or("an empty cookie")?;
    Ok(value.trim().to_string())
}

/// Post a picture the way the page does, and return the server's answer.
fn post_picture(server: &Server, name: &str, password: &str, dbref: i64, bytes: &[u8]) -> String {
    let cookie = log_in(server, name, password);
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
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

/// The body of a GET, as bytes.
fn fetch_bytes(server: &Server, cookie: &str, path: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("setting a read timeout");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nCookie: {cookie}\r\n\r\n"
    )
    .expect("sending the request");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    // Split the headers off; what follows is the picture.
    reply
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| reply[at + 4..].to_vec())
        .unwrap_or_default()
}

#[test]
fn a_browser_gets_a_desktop_and_can_drive_it() {
    let server = Server::start("desktop");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);

    // The first thing a desktop is sent is the room it is standing in.
    let room = desktop.next_of("room", Duration::from_secs(10));
    says(room["name"].as_str().unwrap_or_default(), "Limbo");
    assert!(
        !room["background"].as_str().unwrap_or_default().is_empty(),
        "the room arrived without a background picture: {room}"
    );

    // A command typed into the desktop goes through the same dispatcher as
    // telnet, and the resulting move comes back as a new room.
    desktop.command("@dig Gallery = north");
    desktop.command("north");
    let arrived = desktop.room_named("Gallery", Duration::from_secs(10));

    // The exit home is on the map edge as a direction, not merely as a name.
    let exits = arrived["exits"].as_array().cloned().unwrap_or_default();
    assert!(
        exits.iter().any(|e| e["dir"] == "south"),
        "the way back was not offered as a direction: {arrived}"
    );
}

#[test]
fn the_desktop_and_the_way_in_are_never_framed_and_frame_only_https() {
    let server = Server::start("sealed");
    let cookie = log_in(&server, "God", harness::GOD_PASSWORD);
    // The desktop, and the login page somebody without a cookie is given.
    for who in [cookie.as_str(), ""] {
        let (status, head, _) = get(&server, who, "/");
        assert!(status.contains("200"), "{status}");
        let head = head.to_lowercase();
        assert!(head.contains("x-frame-options: deny"), "{head}");
        assert!(
            head.contains("content-security-policy: frame-ancestors 'none'; frame-src https:; object-src 'none'"),
            "{head}"
        );
    }
    // What a page loads is not framed by being loaded.
    let (status, head, _) = get(&server, &cookie, "/assets/icons/whiteboard.svg");
    assert!(status.contains("200"), "{status}");
    assert!(!head.to_lowercase().contains("x-frame-options"), "{head}");
    server.stop();
}

#[test]
fn the_map_shows_only_where_you_have_been() {
    let server = Server::start("map");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));

    // Two rooms north of Limbo, dug from here without ever walking into them.
    desktop.command("@dig Gallery = north");
    desktop.command("north");
    desktop.room_named("Gallery", Duration::from_secs(10));
    desktop.command("@dig Attic = north");

    let map = desktop.next_of("map", Duration::from_secs(10));
    let cells = map["cells"].as_array().cloned().unwrap_or_default();
    let named: Vec<&str> = cells
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();

    assert!(
        named.contains(&"Gallery"),
        "the room underfoot is missing from the map: {map}"
    );
    assert!(
        named.contains(&"Limbo"),
        "a room already walked through was forgotten: {map}"
    );
    // Digging a room is not the same as having been in it.
    assert!(
        !named.contains(&"Attic"),
        "the map gave away a room nobody has entered: {map}"
    );

    // Exactly one cell is the one you are standing on.
    let here: Vec<&str> = cells
        .iter()
        .filter(|c| c["here"] == true)
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert_eq!(here, vec!["Gallery"], "the map lost track of you: {map}");

    // Walking into the Attic reveals it, and not before.
    desktop.command("north");
    desktop.room_named("Attic", Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut revealed = false;
    while !revealed && Instant::now() < deadline {
        let map = desktop.next_of("map", Duration::from_secs(5));
        revealed = map["cells"]
            .as_array()
            .is_some_and(|c| c.iter().any(|cell| cell["name"] == "Attic"));
    }
    assert!(revealed, "the Attic stayed hidden after walking into it");
}

#[test]
fn a_crowded_room_folds_the_latecomers_into_one_icon() {
    let server = Server::start("crowd");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));

    // Eight other people, all arriving in Limbo where God is standing. Held in
    // a vector so none of them disconnects before the count is taken.
    let mut crowd = Vec::new();
    for name in [
        "Ada", "Bram", "Cleo", "Dara", "Emil", "Fenn", "Gus", "Hana",
    ] {
        let mut person = server.telnet();
        person.banner();
        person.send_slow(&format!("create {name} swordfish99"));
        crowd.push(person);
    }

    // Wait for a view that has all nine people in it. Each arrival pushes a
    // new view, so sampling the first one that has a crowd in it would be
    // measuring the room half-full.
    let people = |room: &Value| {
        let here = room["people"].as_array().map(Vec::len).unwrap_or(0);
        let folded = room["crowd"]["count"].as_u64().unwrap_or(0) as usize;
        (here, folded)
    };
    desktop.command("look");
    let mut room = desktop.next_of("room", Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(20);
    while people(&room).0 < 9 && Instant::now() < deadline {
        desktop.command("look");
        room = desktop.next_of("room", Duration::from_secs(5));
    }

    let folded = room["crowd"].clone();
    assert!(
        !folded.is_null(),
        "nine people in a room and nobody was folded together: {room}"
    );

    let (here, folded_count) = people(&room);
    // Everybody is in the room's list of people whether they were folded or
    // not: the strip shows as many faces as fit and counts the rest, and how
    // many fit is a question about the width of a window.
    assert_eq!(here, 9, "somebody went missing from the room: {room}");
    // Four of the others are folded. The viewer never is — being folded into a
    // crowd you are looking at from the outside would be a strange thing to
    // see — so five are left standing on their own.
    assert_eq!(
        here - folded_count,
        5,
        "expected four others plus yourself: {room}"
    );
    assert!(
        room["people"]
            .as_array()
            .is_some_and(|c| c.iter().any(|o| o["is_self"] == true)),
        "the viewer is not in the room at all: {room}"
    );

    // The crowd icon carries four faces: the most recent arrivals within it.
    let faces = folded["faces"].as_array().cloned().unwrap_or_default();
    assert_eq!(faces.len(), 4, "the crowd icon should show four faces: {room}");
    let members: Vec<&str> = folded["members"]
        .as_array()
        .map(|m| m.iter().filter_map(|o| o["name"].as_str()).collect())
        .unwrap_or_default();
    for face in &faces {
        let name = face["name"].as_str().unwrap_or_default();
        assert!(
            members.contains(&name),
            "{name} is on the crowd icon but not in the crowd: {room}"
        );
    }
}

#[test]
fn a_script_can_open_a_window_and_hear_what_was_pressed() {
    // The claim phase 11 rests on: the Approval Gallery is not a feature the
    // server has, it is a script using a general mechanism. So this test opens
    // a window that has nothing to do with pictures.
    let server = Server::start("panels");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));

    desktop.command("@create Ledger");
    desktop.command("drop Ledger");
    for line in [
        "on double_click",
        "  new panel \"What shall we do?\"",
        "  arrange \"thumbnails\"",
        "  choose \"many\"",
        "  add \"one\" \"The first\" \"a subtitle\"",
        "  add \"two\" \"The second\"",
        "  button \"go\" \"Go ahead\"",
        "  danger \"burn\" \"Burn it\"",
        "  show panel to the actor",
        "end double_click",
        "on panel_action button selection",
        "  say \"pressed\" && button && \"with\" && selection",
        "end panel_action",
    ] {
        desktop.command(&format!("@program Ledger = {line}"));
    }

    // Find the Ledger in the room the desktop can see.
    let room = {
        desktop.command("look");
        desktop.next_of("room", Duration::from_secs(10))
    };
    let ledger = room["things"]
        .as_array()
        .and_then(|c| {
            c.iter()
                .find(|o| o["name"] == "Ledger")
                .and_then(|o| o["dbref"].as_i64())
        })
        .expect("the Ledger should be in the room");

    // Double-clicking it gets the script's window, not the stats window.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": ledger }));
    let panel = desktop.next_of("panel", Duration::from_secs(10));

    assert_eq!(panel["title"], "What shall we do?");
    assert_eq!(panel["layout"], "thumbnails");
    assert_eq!(panel["select"], "many");

    let items = panel["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["key"], "one");
    assert_eq!(items[0]["label"], "The first");
    assert_eq!(items[0]["sub"], "a subtitle");

    let buttons: Vec<&str> = panel["buttons"]
        .as_array()
        .map(|b| b.iter().filter_map(|x| x["label"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(
        buttons,
        ["Go ahead", "Burn it", "Cancel"],
        "every panel gets a way out whether or not the script asked"
    );
    assert_eq!(panel["buttons"][1]["danger"], true);

    // Press one, with two things picked, and the script hears about it.
    let id = panel["id"].as_str().expect("a panel is named").to_string();
    desktop.send_raw(serde_json::json!({
        "type": "panel_action",
        "id": id,
        "button": "go",
        "selection": ["one", "two"],
    }));

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut heard = String::new();
    while Instant::now() < deadline && !heard.contains("pressed") {
        if let Some(event) = desktop.next(Duration::from_millis(800))
            && event["type"] == "text"
        {
            heard = event["text"].as_str().unwrap_or_default().to_string();
        }
    }
    assert!(
        heard.contains("pressed go with one two"),
        "the script did not hear the button and the selection; it said {heard:?}"
    );
}

#[test]
fn an_object_with_no_script_still_opens_the_ordinary_window() {
    // Wiring up double_click must not have taken away what was there before.
    let server = Server::start("plain-open");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let room = desktop.next_of("room", Duration::from_secs(10));
    let me = room["dbref"].as_i64().unwrap_or(2);

    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": me }));
    let window = desktop.next_of("window", Duration::from_secs(10));
    says(window["name"].as_str().unwrap_or_default(), "Limbo");
}

#[test]
fn a_moderator_works_through_the_gallery_and_a_picture_becomes_visible() {
    // The whole feature, end to end, through the two objects a fresh world is
    // born with — both of which are GOMTalk scripts rather than anything the
    // server knows about.
    let server = Server::start("gallery");

    // Ada makes something and drops a picture on it.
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
    let uploaded = post_picture(&server, "Ada", "swordfish99", dbref, &picture);
    assert!(uploaded.contains("\"state\":\"pending\""), "{uploaded}");

    // While it waits, Ada is served the blur.
    let ada_web = log_in(&server, "Ada", "swordfish99");
    let blurred = fetch_bytes(&server, &ada_web, &format!("/picture/{dbref}"));

    // God opens the Admin shortcut. It is a script, so what comes back is a
    // panel it built, not the stats window.
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));
    let bar = desktop.next_of("shortcuts", Duration::from_secs(10));
    let admin = bar["shortcuts"]
        .as_array()
        .and_then(|s| {
            s.iter()
                .find(|i| i["name"] == "Admin")
                .and_then(|i| i["dbref"].as_i64())
        })
        .expect("the Admin shortcut should be on God's bar");

    // Admin is a folder, so it answers with a window showing what is inside.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": admin }));
    let listing = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(listing["view"], "folder");
    let gallery = listing["contents"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|i| i["name"] == "Approval Gallery")
                .and_then(|i| i["dbref"].as_i64())
        })
        .expect("the Approval Gallery should be inside Admin");

    // The Gallery keeps its script, so opening it the ordinary way builds the
    // thumbnails — the mechanism demonstrated by the object that needs it.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": gallery }));
    let queue = desktop.next_of("panel", Duration::from_secs(10));
    assert_eq!(queue["title"], "Approval Gallery");
    assert_eq!(queue["layout"], "thumbnails");
    assert_eq!(queue["select"], "many");

    let waiting = queue["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(waiting.len(), 1, "one picture should be waiting: {queue}");
    assert_eq!(waiting[0]["label"], "Portrait");
    // Which picture, not which spelling: the address carries a version so a
    // thumbnail that was the blur is fetched again once it is approved.
    assert!(
        waiting[0]["image"]
            .as_str()
            .is_some_and(|u| u.starts_with(&format!("/picture/{dbref}/thumb"))),
        "the gallery should show thumbnails: {}",
        waiting[0]["image"]
    );

    let buttons: Vec<&str> = queue["buttons"]
        .as_array()
        .map(|b| b.iter().filter_map(|x| x["label"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(buttons, ["Approve", "Delete", "Cancel"]);

    // Approve it.
    desktop.send_raw(serde_json::json!({
        "type": "panel_action",
        "id": queue["id"],
        "button": "approve",
        "selection": [waiting[0]["key"].as_str().unwrap_or_default()],
    }));

    // And now Ada is served the picture itself rather than the blur.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sharp = blurred.clone();
    while sharp == blurred && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(300));
        sharp = fetch_bytes(&server, &ada_web, &format!("/picture/{dbref}"));
    }
    assert_ne!(
        sharp, blurred,
        "approving in the gallery did not change what Ada is served"
    );
    assert!(
        sharp.len() > blurred.len() * 4,
        "the approved picture should be far larger than the blur: {} against {}",
        sharp.len(),
        blurred.len()
    );
}

#[test]
fn a_room_can_be_opened_from_the_map_and_given_a_background() {
    // Double-clicking a room on the map opens its window; that window is a
    // drop target, which is how a room gets a background picture.
    let server = Server::start("map-open");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let limbo = desktop.next_of("room", Duration::from_secs(10));
    let here = limbo["dbref"].as_i64().expect("a room to stand in");

    // Walk somewhere and back, so the map knows two rooms.
    desktop.command("@dig Gallery = north");
    desktop.command("north");
    desktop.room_named("Gallery", Duration::from_secs(10));
    desktop.command("south");
    desktop.room_named("Limbo", Duration::from_secs(10));

    let map = desktop.next_of("map", Duration::from_secs(10));
    let cells = map["cells"].as_array().cloned().unwrap_or_default();
    let gallery = cells
        .iter()
        .find(|c| c["name"] == "Gallery")
        .and_then(|c| c["dbref"].as_i64())
        .expect("the Gallery should be on the map");
    assert!(
        cells.iter().all(|c| c["dbref"].is_i64()),
        "every room on the map should say which room it is: {map}"
    );

    // Opening a room from the map is the same message an icon sends.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": gallery }));
    let window = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(window["name"], "Gallery");
    assert_eq!(window["what"], "room");

    // And a picture dropped on that window becomes the room's background.
    let picture = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("web/assets/backgrounds/campfire.jpg"),
    )
    .expect("the shipped art");
    let reply = post_picture(&server, "God", harness::GOD_PASSWORD, gallery, &picture);
    says(&reply, "\"ok\":true");

    desktop.command("north");
    let arrived = desktop.room_named("Gallery", Duration::from_secs(10));
    assert!(
        arrived["background"]
            .as_str()
            .is_some_and(|u| u.starts_with(&format!("/picture/{gallery}"))),
        "the room should be wearing the picture that was dropped on it: {}",
        arrived["background"]
    );
    assert_ne!(here, gallery);
}

#[test]
fn the_page_is_told_what_an_upload_may_be() {
    // The page shrinks a large picture to fit rather than refusing it, so it
    // has to know what "fit" means. A limit it believed and the server did not
    // would show up as uploads failing for no visible reason.
    let server = Server::start("upload-limits");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let hello = desktop.next_of("hello", Duration::from_secs(10));

    let upload = &hello["upload"];
    assert_eq!(upload["max_bytes"], 2 * 1024 * 1024);
    assert_eq!(upload["max_pixels"], 24_000_000);
    assert_eq!(
        upload["largest_edge"], 1440,
        "the page needs the size the server keeps, as the floor for shrinking"
    );
}

#[test]
fn a_theme_is_kept_on_the_character_and_follows_them_back() {
    // Kept on the character rather than the browser, so it follows a player to
    // another machine — which is the whole reason it is not just localStorage.
    let server = Server::start("themes");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);

    let hello = desktop.next_of("hello", Duration::from_secs(10));
    let offered: Vec<&str> = hello["themes"]
        .as_array()
        .map(|t| t.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(offered, ["aqua", "paper", "xfce", "adwaita", "fluent"]);

    let first = desktop.next_of("prefs", Duration::from_secs(10));
    assert_eq!(first["theme"], "aqua", "the default is what a new character wears");

    // Chosen the way the page's picker chooses it: through the command table.
    desktop.command("@theme fluent");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut now = first.clone();
    while now["theme"] != "fluent" && Instant::now() < deadline {
        now = desktop.next_of("prefs", Duration::from_secs(5));
    }
    assert_eq!(now["theme"], "fluent", "the choice never came back");

    // A fresh socket — a different browser, in effect — is told the same.
    let mut elsewhere = Socket::open(&server, "God", harness::GOD_PASSWORD);
    elsewhere.next_of("hello", Duration::from_secs(10));
    let carried = elsewhere.next_of("prefs", Duration::from_secs(10));
    assert_eq!(
        carried["theme"], "fluent",
        "the theme did not follow the character to another browser"
    );
}

#[test]
fn a_theme_that_does_not_exist_is_refused() {
    let server = Server::start("bad-theme");
    let mut god = server.as_god();
    let said = god.send("@theme chartreuse");
    says(&said, "no theme called");
    says(&said, "fluent");
    // And the list is there for the asking.
    let listed = god.send("@theme");
    says(&listed, "aqua");
    says(&listed, "(yours)");
}

#[test]
fn a_scripted_object_can_still_be_asked_what_it_is() {
    // Impossible before: an object with a double_click handler answered every
    // open with its own panel, so its settings could not be reached from the
    // desktop at all.
    let server = Server::start("properties");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));
    // Read now, while it is still being sent: the bar is only pushed when it
    // changes, so waiting until it is wanted is waiting for ever.
    let bar = desktop.next_of("shortcuts", Duration::from_secs(10));
    let admin = bar["shortcuts"]
        .as_array()
        .and_then(|all| all.iter().find(|s| s["name"] == "Admin"))
        .and_then(|s| s["dbref"].as_i64())
        .unwrap_or_else(|| panic!("no Admin on the shortcut bar: {bar}"));

    desktop.command("@create Bell");
    desktop.command("drop Bell");
    for line in [
        "on double_click",
        "  new panel \"Ding\"",
        "  show panel to the actor",
        "end double_click",
    ] {
        desktop.command(&format!("@program Bell = {line}"));
    }

    desktop.command("look");
    let room = desktop.next_of("room", Duration::from_secs(10));
    let bell = room["things"]
        .as_array()
        .and_then(|c| {
            c.iter()
                .find(|o| o["name"] == "Bell")
                .and_then(|o| o["dbref"].as_i64())
        })
        .expect("the Bell should be in the room");

    // Opening it still runs its script, as it always did.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": bell }));
    let panel = desktop.next_of("panel", Duration::from_secs(10));
    assert_eq!(panel["title"], "Ding");

    // Asking for its properties gets past the script.
    desktop.send_raw(serde_json::json!({ "type": "properties", "dbref": bell }));
    let window = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(window["name"], "Bell");
    assert_eq!(window["view"], "properties");
    assert!(
        window["attributes"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x["name"] == "VIEW")),
        "the settings should be there, VIEW among them: {window}"
    );

    // And an object that says outright what its window is — Admin is
    // `VIEW = folder` — rather than one that resolves `auto` to the settings
    // table anyway. This is the case that was broken: the control answered
    // with the object's *own* view, so pressing properties on Admin's folder
    // drew the folder again, and the one window it exists to reach was the one
    // window it could not.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": admin }));
    let folder = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(folder["view"], "folder", "Admin should open as a folder");

    desktop.send_raw(serde_json::json!({ "type": "properties", "dbref": admin }));
    let settings = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(settings["name"], "Admin");
    assert_eq!(
        settings["view"], "properties",
        "the properties control opened the folder again: {settings}"
    );
    assert!(
        settings["attributes"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x["name"] == "VIEW")),
        "no settings on the properties window: {settings}"
    );
}

#[test]
fn telling_an_object_to_be_a_folder_takes_the_click_from_its_script() {
    let server = Server::start("view-wins");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));

    desktop.command("@create Chest");
    desktop.command("drop Chest");
    for line in [
        "on double_click",
        "  new panel \"Ding\"",
        "  show panel to the actor",
        "end double_click",
    ] {
        desktop.command(&format!("@program Chest = {line}"));
    }

    desktop.command("look");
    let room = desktop.next_of("room", Duration::from_secs(10));
    let chest = room["things"]
        .as_array()
        .and_then(|c| {
            c.iter()
                .find(|o| o["name"] == "Chest")
                .and_then(|o| o["dbref"].as_i64())
        })
        .expect("the Chest should be in the room");

    desktop.command(&format!("@set #{chest}/VIEW=folder"));
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": chest }));

    let window = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(
        window["view"], "folder",
        "the script answered a click it had been told not to: {window}"
    );
}

#[test]
fn climbing_into_something_takes_the_desktop_with_you() {
    // The failure this guards against is not an empty desktop but a stale one:
    // push_views skips a view it cannot build, so before this the screen would
    // sit showing the room you had left, with your own icon still in it.
    let server = Server::start("enter");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let limbo = desktop.next_of("room", Duration::from_secs(10));
    assert_eq!(limbo["name"], "Limbo");

    desktop.command("@create Cart");
    desktop.command("drop Cart");
    desktop.command("@describe Cart = Straw and old sacking.");

    desktop.command("enter Cart");
    let inside = desktop.room_named("Cart", Duration::from_secs(10));
    assert_eq!(inside["desc"], "Straw and old sacking.");
    assert!(
        inside["exits"].as_array().is_none_or(|e| e.is_empty()),
        "a cart has no doors: {inside}"
    );

    // No map assertion here on purpose: the cart is in the room you were
    // already standing in, so the map is genuinely unchanged and not sending
    // one is right. A map that had gone missing would look identical from out
    // here, which is why that case is pinned by a unit test instead.

    desktop.command("leave");
    let back = desktop.room_named("Limbo", Duration::from_secs(10));
    assert_eq!(back["name"], "Limbo");
}

#[test]
fn you_are_still_inside_it_when_you_come_back() {
    // log_in used to send anyone whose location was not a room home, which
    // would have tipped you onto the floor for the crime of logging out.
    let server = Server::start("enter-persist");
    {
        let mut god = server.as_god();
        god.send("@create Cart");
        god.send("drop Cart");
        says(&god.send("enter Cart"), "Cart");
    }

    let mut again = server.as_god();
    let here = again.send("look");
    says(&here, "Cart");
}

/// One GET, headers and all, with a cookie.
fn fetch_with_cookie(server: &Server, cookie: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("setting a read timeout");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nCookie: {cookie}\r\n\r\n"
    )
    .expect("sending the request");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

#[test]
fn the_logout_shortcut_ends_the_window_that_pressed_it_and_no_other() {
    // Closing the socket is not logging out: the cookie is what gets a browser
    // a socket, and a page whose socket closes asks for another one at once, so
    // a logout that left the cookie alone would put somebody straight back on
    // the desktop they had just left. But it is *this* window the person is
    // finished with, not every window they have open — pressing Logout in one
    // tab used to log them out of all of them, which is the thing being fixed.
    let server = Server::start("logout");

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");

    // Two browsers for the one character. One presses Logout; the other is
    // here to show it is left alone.
    let acting = log_in(&server, "Ada", "swordfish99");
    let other = log_in(&server, "Ada", "swordfish99");
    assert!(fetch_with_cookie(&server, &acting, "/").contains("200"), "the acting cookie was not good to begin with");
    assert!(fetch_with_cookie(&server, &other, "/").contains("200"), "the other cookie was not good to begin with");

    let mut desktop = Socket::on_cookie(&server, &acting, "/ws");
    desktop.next_of("room", Duration::from_secs(10));

    // Everybody has a Logout, which is the point of it: a way out only some
    // people can see is not one.
    let bar = desktop.next_of("shortcuts", Duration::from_secs(10));
    let logout = bar["shortcuts"]
        .as_array()
        .and_then(|all| all.iter().find(|s| s["name"] == "Logout"))
        .and_then(|s| s["dbref"].as_i64())
        .unwrap_or_else(|| panic!("no Logout on the shortcut bar: {bar}"));

    // The same message an icon sends when it is double-clicked.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": logout }));

    // Told, before anything closes: without this the page cannot tell being
    // logged out from the server going away, and would sit there reconnecting.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut said_goodbye = false;
    while !said_goodbye && Instant::now() < deadline {
        match desktop.next(Duration::from_secs(2)) {
            Some(event) => said_goodbye = event["type"] == "goodbye",
            None => continue,
        }
    }
    assert!(said_goodbye, "the page was never told it was being logged out");

    // This window's cookie is dead — a reload lands on the login page rather
    // than back on the desktop.
    let after = fetch_with_cookie(&server, &acting, "/");
    assert!(
        after.contains("action=\"/login\""),
        "the window that pressed Logout kept its session:\n{}",
        after.lines().take(20).collect::<Vec<_>>().join("\n")
    );

    // The other window is untouched: its cookie still gets it the desktop.
    let elsewhere = fetch_with_cookie(&server, &other, "/");
    assert!(
        elsewhere.contains("200") && !elsewhere.contains("action=\"/login\""),
        "a logout in one window logged the other out too:\n{}",
        elsewhere.lines().take(20).collect::<Vec<_>>().join("\n")
    );

    server.stop();
}

#[test]
fn quit_is_one_command_rather_than_a_word_telnet_knows_about() {
    // It used to be spotted by the telnet loop, so a browser could not use it:
    // one command table exists precisely so a word does not work in one client
    // and not the other.
    let server = Server::start("quit");
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let bye = ada.send("quit");
    assert!(bye.contains("Goodbye"), "quit said nothing: {bye}");

    // God is still there to say she has gone, which is how we know the world
    // was told rather than the socket merely dropping.
    let mut god = server.as_god();
    let who = god.send("who");
    assert!(!who.contains("Ada"), "Ada is still connected:\n{who}");
    server.stop();
}


#[test]
fn a_character_can_pick_a_theme_from_their_own_window() {
    // The whole point of `THEME` being a registry attribute: the settings
    // window draws a pull-down for it without the page knowing what a theme is.
    // It only works if the character actually *has* the attribute — the window
    // lists what an object has, so one added to the registry after a world was
    // made is not at its default, it is missing, and there is nothing to pick.
    let server = Server::start("theme");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let room = desktop.next_of("room", Duration::from_secs(10));
    let god = room["dbref"].as_i64().map(|_| 1).expect("a room");
    let _ = god;

    desktop.send_raw(serde_json::json!({ "type": "properties", "dbref": 1 }));
    let window = desktop.next_of("window", Duration::from_secs(10));
    assert_eq!(window["name"], "God");

    let theme = window["attributes"]
        .as_array()
        .and_then(|all| all.iter().find(|a| a["name"] == "THEME"))
        .unwrap_or_else(|| panic!("no theme to pick:\n{window}"));

    // A pull-down, and one that offers every theme the server has rather than
    // a list the page keeps of its own.
    assert_eq!(theme["editor"], "choice", "{theme}");
    let choices: Vec<&str> = theme["choices"]
        .as_array()
        .map(|c| c.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    for wanted in ["aqua", "paper", "fluent", "adwaita"] {
        assert!(choices.contains(&wanted), "{wanted} is not offered: {choices:?}");
    }
    assert!(theme["editable"] == true, "God cannot change their own theme");
    server.stop();
}


#[test]
fn an_ordinary_player_may_upload_two_pictures_and_then_must_wait() {
    // The rule as stated: everybody but a guest may upload, two at a time
    // waiting to be approved, and a place frees when one is dealt with.
    let server = Server::start("player-upload");

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");

    // Two things of her own. `@create` is on the ordinary player's list; a
    // player owns what they make, and that is what lets them dress it.
    let mut made = Vec::new();
    for name in ["Portrait", "Lamp", "Kite"] {
        let said = ada.send(&format!("@create {name}"));
        made.push(
            said.split('#')
                .nth(1)
                .and_then(|rest| rest.split('.').next())
                .and_then(|n| n.trim().parse::<i64>().ok())
                .unwrap_or_else(|| panic!("no dbref for {name}: {said}")),
        );
    }

    let picture = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("web/assets/backgrounds/campfire.jpg"),
    )
    .expect("the shipped art");

    for (n, dbref) in made.iter().take(2).enumerate() {
        let reply = post_picture(&server, "Ada", "swordfish99", *dbref, &picture);
        assert!(
            reply.contains("\"state\":\"pending\""),
            "upload {} was refused: {reply}",
            n + 1
        );
    }

    // The third is refused, and the refusal says why and what to do about it.
    let refused = post_picture(&server, "Ada", "swordfish99", made[2], &picture);
    assert!(refused.contains("waiting to be approved"), "{refused}");
    assert!(refused.contains("limit"), "{refused}");

    // Approving one frees a place, which is the half that makes the limit a
    // queue rather than a wall.
    let mut god = server.as_god();
    god.send(&format!("@approve #{}", made[0]));
    let now = post_picture(&server, "Ada", "swordfish99", made[2], &picture);
    assert!(
        now.contains("\"state\":\"pending\""),
        "approving one did not free a place: {now}"
    );

    server.stop();
}

#[test]
fn a_player_may_dress_their_own_character() {
    // The one thing everybody has to upload onto: themselves. Their icon is in
    // the room, which is where a picture gets dropped.
    let server = Server::start("player-icon");
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let dbref: i64 = ada
        .send("examine me")
        .split('#')
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .expect("a dbref for Ada");

    let picture = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("web/assets/backgrounds/campfire.jpg"),
    )
    .expect("the shipped art");
    let reply = post_picture(&server, "Ada", "swordfish99", dbref, &picture);
    assert!(reply.contains("\"state\":\"pending\""), "{reply}");
    server.stop();
}

#[test]
fn a_guest_may_not_upload_anything() {
    // Not a rule written about guests anywhere: `@upload` is simply not on the
    // guest profile's command list, and the upload route asks the same
    // question every command does. Worth a test precisely *because* nothing
    // says "guest" — a refactor could take the check away without the word
    // ever appearing in the diff.
    let server = Server::start("guest-upload");

    // A guest cookie comes from the front door, not from a password.
    let reply = post_form(&server, "/guest", "");
    let cookie = reply
        .lines()
        .find(|l| l.to_lowercase().starts_with("set-cookie:"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().split(';').next().unwrap_or_default().to_string())
        .unwrap_or_else(|| panic!("no guest session:\n{reply}"));

    // God makes something for the guest to try it on. What the guest may not
    // do is upload at all, so it does not matter whose object it is.
    let mut god = server.as_god();
    let made = god.send("@create Vase");
    let dbref: i64 = made
        .split('#')
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|n| n.trim().parse().ok())
        .expect("a dbref for the Vase");

    let picture = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("web/assets/backgrounds/campfire.jpg"),
    )
    .expect("the shipped art");
    let refused = upload_with_cookie(&server, &cookie, dbref, &picture);
    assert!(
        !refused.contains("\"ok\":true"),
        "a guest uploaded a picture:\n{refused}"
    );
    assert!(
        refused.contains("not allowed") || refused.contains("do not control"),
        "the refusal says nothing useful:\n{refused}"
    );
    server.stop();
}

/// POST a form and hand back the whole reply, headers included.
fn post_form(server: &Server, path: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: {}\r\n\r\n{}",
        body.len(),
        body
    )
    .expect("posting");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

/// An upload on a session that was not opened with a password.
fn upload_with_cookie(server: &Server, cookie: &str, dbref: i64, bytes: &[u8]) -> String {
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


#[test]
fn god_sees_at_least_what_an_ordinary_player_sees() {
    // Reported the other way round: God saw no shortcuts at all while an
    // ordinary account saw Logout. Nothing in `shortcuts_view` can hide a
    // thing from God that it shows a player — `VISIBLE_TO` names a command,
    // and God may run every command — so this pins the direction down.
    let server = Server::start("shortcuts-both");

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");

    let mut hers = Socket::open(&server, "Ada", "swordfish99");
    hers.next_of("room", Duration::from_secs(10));
    let her_bar = hers.next_of("shortcuts", Duration::from_secs(10));
    let her_names = names_on(&her_bar);

    let mut his = Socket::open(&server, "God", harness::GOD_PASSWORD);
    his.next_of("room", Duration::from_secs(10));
    let his_bar = his.next_of("shortcuts", Duration::from_secs(10));
    let his_names = names_on(&his_bar);

    assert!(
        his_names.contains(&"Logout".to_string()),
        "God has no Logout: {his_names:?} (the player saw {her_names:?})"
    );
    assert!(
        his_names.contains(&"Admin".to_string()),
        "God has no Admin: {his_names:?}"
    );
    for name in &her_names {
        assert!(
            his_names.contains(name),
            "a player sees {name} and God does not: {his_names:?}"
        );
    }
    // And the one that is kept back is kept back from her, not from him.
    assert!(!her_names.contains(&"Admin".to_string()), "{her_names:?}");
    server.stop();
}

fn names_on(bar: &Value) -> Vec<String> {
    bar["shortcuts"]
        .as_array()
        .map(|all| {
            all.iter()
                .filter_map(|s| s["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}


#[test]
fn a_script_survives_the_way_the_editor_saves_it() {
    // The editor sends what a person types: `@program #N=` to clear, then one
    // line at a time. The line that worried me is the one with an `=` in it —
    // `split_eq` takes the *first*, which is the one separating the object
    // from the line, so the rest arrives whole. Worth proving rather than
    // reasoning about, since getting it wrong would silently truncate scripts.
    let server = Server::start("script-save");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));

    desktop.command("@create Bell");
    desktop.command("drop Bell");
    desktop.command("look");
    let room = desktop.room_named("Limbo", Duration::from_secs(10));
    let bell = room["things"]
        .as_array()
        .and_then(|c| {
            c.iter()
                .find(|o| o["name"] == "Bell")
                .and_then(|o| o["dbref"].as_i64())
        })
        .expect("the Bell should be in the room");

    // Exactly what the editor sends, including a line carrying an `=`.
    let source = [
        "on double_click",
        "  repeat with i = 1 to 3",
        "    tell the actor \"ding\"",
        "  end repeat",
        "end double_click",
    ];
    desktop.command(&format!("@program #{bell}="));
    for line in source {
        desktop.command(&format!("@program #{bell}={line}"));
    }

    // Read back through the editor, which is the same builder the properties
    // window uses.
    desktop.send_raw(serde_json::json!({
        "type": "edit", "dbref": bell, "kind": "script"
    }));
    let editor = desktop.next_of("editor", Duration::from_secs(10));
    assert_eq!(editor["kind"], "script");
    let back = editor["source"].as_str().unwrap_or_default();
    for line in source {
        assert!(back.contains(line.trim_start()), "lost {line:?}:\n{back}");
    }
    assert!(back.contains("i = 1 to 3"), "the = truncated a line:\n{back}");

    // And it still compiles, which is the only proof that matters. Asked over
    // telnet, where the answer is a line of text rather than an event.
    let mut god = server.as_god();
    let checked = god.send(&format!("@check #{bell}"));
    assert!(
        checked.to_lowercase().contains("no problems")
            || !checked.to_lowercase().contains("line"),
        "the saved script does not compile: {checked}"
    );
    server.stop();
}


#[test]
fn double_clicking_an_application_opens_its_editor() {
    // The thing that was asked for: an object you double-click that invokes
    // the program. The whole application is two lines of GOMTalk — the widget
    // is page code, because a script gets ten statements a tick and a drag
    // fires sixty events a second — so this proves the seam, not the widget.
    let server = Server::start("apps");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));

    let bar = desktop.next_of("shortcuts", Duration::from_secs(10));
    let find = |name: &str| {
        bar["shortcuts"]
            .as_array()
            .and_then(|all| all.iter().find(|s| s["name"] == name))
            .and_then(|s| s["dbref"].as_i64())
            .unwrap_or_else(|| panic!("no {name} on the bar: {bar}"))
    };

    // The picture editor asks which picture rather than guessing. Covered in
    // full by `the_picture_editor_opens_a_chooser_rather_than_assuming`; here
    // it is only the seam being proved — a double-click reached the script.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": find("Picture Editor") }));
    let opened = desktop.next_of("editor", Duration::from_secs(10));
    assert_eq!(opened["kind"], "pictures");
    assert_eq!(opened["owner"], "God", "it listed the wrong person's");

    // The script editor opens on itself, and the first thing it shows is the
    // script that opened it.
    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": find("Script Editor") }));
    let script = desktop.next_of("editor", Duration::from_secs(10));
    assert_eq!(script["kind"], "script");
    assert!(
        script["source"].as_str().unwrap_or_default().contains("edit \"script\""),
        "it did not open on itself: {script}"
    );
    server.stop();
}


#[test]
fn framing_somebody_elses_picture_is_refused_by_the_world() {
    // The editor hides its controls when the object is not yours, and that is
    // a courtesy rather than a boundary: the page is somebody else's computer.
    // What actually stops it is `perm::can`, on the same path every other
    // change takes — which is worth proving by sending the change anyway.
    let server = Server::start("frame-permission");

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");

    let mut god = server.as_god();
    let made = god.send("@create Statue");
    let statue: i64 = made
        .split('#')
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|n| n.trim().parse().ok())
        .expect("a dbref for the Statue");

    // Ada may look at it, and the editor says as much.
    let mut hers = Socket::open(&server, "Ada", "swordfish99");
    hers.next_of("room", Duration::from_secs(10));
    hers.send_raw(serde_json::json!({
        "type": "edit", "kind": "picture", "dbref": statue
    }));
    let editor = hers.next_of("editor", Duration::from_secs(10));
    assert_eq!(editor["mine"], false, "she was offered controls: {editor}");

    // She sends the change regardless. The world refuses it.
    hers.command(&format!("@set #{statue}/ZOOM=300"));
    std::thread::sleep(Duration::from_millis(400));
    let examined = god.send(&format!("@program #{statue}"));
    let _ = examined;

    hers.send_raw(serde_json::json!({
        "type": "edit", "kind": "picture", "dbref": statue
    }));
    let after = hers.next_of("editor", Duration::from_secs(10));
    assert_eq!(
        after["zoom"], 100,
        "she framed something that is not hers: {after}"
    );
    server.stop();
}

#[test]
fn the_picture_editor_opens_a_chooser_rather_than_assuming() {
    // It used to open on whoever double-clicked it, which is a guess. Now it
    // asks — listing what they own, with a way past the list.
    let server = Server::start("chooser");
    let mut desktop = Socket::open(&server, "God", harness::GOD_PASSWORD);
    desktop.next_of("room", Duration::from_secs(10));
    let bar = desktop.next_of("shortcuts", Duration::from_secs(10));
    let app = bar["shortcuts"]
        .as_array()
        .and_then(|all| all.iter().find(|s| s["name"] == "Picture Editor"))
        .and_then(|s| s["dbref"].as_i64())
        .expect("no Picture Editor");

    desktop.send_raw(serde_json::json!({ "type": "open", "dbref": app }));
    let chooser = desktop.next_of("editor", Duration::from_secs(10));
    assert_eq!(chooser["kind"], "pictures");
    assert!(chooser["pictures"].is_array(), "{chooser}");
    // God may look at anybody's.
    assert_eq!(chooser["may_choose_owner"], true);

    // And a name typed instead of a pick is resolved by the world.
    desktop.command("@create Portrait");
    desktop.send_raw(serde_json::json!({
        "type": "edit", "kind": "picture", "what": "Portrait"
    }));
    let opened = desktop.next_of("editor", Duration::from_secs(10));
    assert_eq!(opened["kind"], "picture");
    assert_eq!(opened["name"], "Portrait", "{opened}");
    server.stop();
}

// ---- Files dropped on a face ----

/// A stand-in for `clamdscan`: exits 1 on a file carrying the marker, 2 on one
/// carrying the other marker, and 0 otherwise — what the real one does, for
/// files that are not real viruses. A marker rather than the EICAR string, so
/// nothing on a developer's machine flags this repository.
fn fake_checker(server_dir: &std::path::Path) -> String {
    let script = server_dir.join("fake-clamdscan");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         if grep -q GOM-TEST-INFECTED \"$1\"; then echo \"$1: Gom.Test.Marker FOUND\"; exit 1; fi\n\
         if grep -q GOM-TEST-BROKEN \"$1\"; then echo 'ERROR: no daemon' >&2; exit 2; fi\n\
         echo \"$1: OK\"\n",
    )
    .expect("writing the fake checker");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("making the fake checker runnable");
    }
    format!(
        "[transfer]\ncommand = \"{}\"\nargs = [\"{{file}}\"]\n",
        script.display()
    )
}

/// A server that checks files with the stand-in above, and the directory it
/// lives in, which has to outlast it.
fn server_that_checks(label: &str) -> (Server, harness::Scratch) {
    server_that_checks_with(label, "")
}

/// The same, with more lines for the `[web]` section the harness writes last.
fn server_that_checks_with(label: &str, web: &str) -> (Server, harness::Scratch) {
    let scratch = harness::Scratch::new(label);
    let extra = format!("{web}{}", fake_checker(&scratch.path));
    let server = Server::start_with(
        label,
        harness::Options {
            data_dir: Some(scratch.path.clone()),
            extra_config: extra,
            ..harness::Options::default()
        },
    );
    (server, scratch)
}

/// One HTTP exchange: the status line, the headers, and the body.
fn exchange(server: &Server, request: &str, body: &[u8]) -> (String, String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("setting a read timeout");
    stream.write_all(request.as_bytes()).expect("sending the request");
    stream.write_all(body).expect("sending the body");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    let split = reply
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(reply.len());
    let head = String::from_utf8_lossy(&reply[..split]).into_owned();
    let body = reply.get(split + 4..).map(<[u8]>::to_vec).unwrap_or_default();
    let status = head.lines().next().unwrap_or_default().to_string();
    (status, head, body)
}

fn send_file(server: &Server, cookie: &str, to: i64, name: &str, bytes: &[u8]) -> (String, Value) {
    let (status, _, body) = exchange(
        server,
        &format!(
            "POST /transfer/to/{to}?name={name} HTTP/1.1\r\nHost: localhost\r\n\
             Connection: close\r\nCookie: {cookie}\r\n\
             Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
            bytes.len()
        ),
        bytes,
    );
    let json = serde_json::from_slice(&body).unwrap_or(Value::Null);
    (status, json)
}

fn get(server: &Server, cookie: &str, path: &str) -> (String, String, Vec<u8>) {
    exchange(
        server,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nCookie: {cookie}\r\n\r\n"),
        b"",
    )
}

/// The next transfer event in a given state, ignoring the rest.
fn transfer_in(socket: &mut Socket, state: &str, patience: Duration) -> Value {
    let deadline = Instant::now() + patience;
    while Instant::now() < deadline {
        let event = socket.next_of("transfer", deadline.saturating_duration_since(Instant::now()));
        if event["state"] == state {
            return event;
        }
    }
    panic!("no transfer reached {state:?}");
}

/// Ada, created by telnet, with a desktop; and God, with one too. Both stand
/// in Limbo, which is where God lives and where new characters start.
fn two_desktops(server: &Server) -> (Socket, i64, Socket, String) {
    let mut telnet = server.telnet();
    telnet.banner();
    telnet.send_slow("create Ada swordfish99");
    let mut ada = Socket::open(server, "Ada", "swordfish99");
    let hello = ada.next_of("hello", Duration::from_secs(10));
    let ada_ref = hello["dbref"].as_i64().expect("Ada has no dbref");
    let god_cookie = log_in(server, "God", harness::GOD_PASSWORD);
    let mut god = Socket::open(server, "God", harness::GOD_PASSWORD);
    let hello = god.next_of("hello", Duration::from_secs(10));
    assert_eq!(
        hello["transfer"]["enabled"], true,
        "the page was not told files can be sent: {hello}"
    );
    (ada, ada_ref, god, god_cookie)
}

#[test]
fn a_file_dropped_on_a_face_is_checked_offered_and_fetched_only_by_its_recipient() {
    let (server, _dir) = server_that_checks("transfer-clean");
    let (mut ada, ada_ref, mut god, god_cookie) = two_desktops(&server);
    let ada_cookie = log_in(&server, "Ada", "swordfish99");

    let (status, body) = send_file(&server, &god_cookie, ada_ref, "notes.txt", b"plain words");
    assert!(status.contains("200"), "{status} {body}\n{}", server.log());
    let id = body["id"].as_str().expect("no id came back").to_string();

    transfer_in(&mut god, "offered", Duration::from_secs(15));
    let offer = transfer_in(&mut ada, "offered", Duration::from_secs(15));
    assert_eq!(offer["id"], id.as_str());
    assert_eq!(offer["name"], "notes.txt");
    assert!(offer.get("view_url").is_none(), "a text file offered as something to view");

    // Not before it is accepted.
    let (status, head, _) = get(&server, &ada_cookie, &format!("/transfer/{id}/file"));
    assert!(status.contains("404"), "{status}|{head}\n{}", server.log());

    ada.send_raw(serde_json::json!({ "type": "transfer", "id": id, "action": "accept" }));
    let taken = transfer_in(&mut ada, "accepted", Duration::from_secs(10));
    let url = taken["url"].as_str().expect("no link to the file").to_string();

    let (status, head, bytes) = get(&server, &ada_cookie, &url);
    assert!(status.contains("200"), "{status}");
    assert_eq!(bytes, b"plain words");
    let head = head.to_lowercase();
    assert!(head.contains("content-disposition: attachment;"), "{head}");
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    assert!(head.contains("content-type: application/octet-stream"), "{head}");

    // Not to the sender, and not to anybody without a cookie.
    let (status, _, _) = get(&server, &god_cookie, &url);
    assert!(status.contains("404"), "{status}");
    let (status, _, _) = get(&server, "gom_session=nothing", &url);
    assert!(status.contains("401"), "{status}");
    server.stop();
}

#[test]
fn a_file_the_checker_refuses_is_never_offered() {
    let (server, _dir) = server_that_checks("transfer-infected");
    let (mut ada, ada_ref, mut god, god_cookie) = two_desktops(&server);

    let (status, _) = send_file(&server, &god_cookie, ada_ref, "x.exe", b"MZ GOM-TEST-INFECTED");
    assert!(status.contains("200"), "{status}");
    let refused = transfer_in(&mut god, "infected", Duration::from_secs(15));
    assert!(
        refused["reason"].as_str().unwrap_or_default().contains("Gom.Test.Marker"),
        "{refused}"
    );

    let (status, _) = send_file(&server, &god_cookie, ada_ref, "y.bin", b"GOM-TEST-BROKEN");
    assert!(status.contains("200"), "{status}");
    transfer_in(&mut god, "failed", Duration::from_secs(15));

    // Ada hears of neither.
    let deadline = Instant::now() + Duration::from_millis(1500);
    while let Some(event) = ada.next(deadline.saturating_duration_since(Instant::now())) {
        assert_ne!(event["type"], "transfer", "Ada was told: {event}");
        if Instant::now() >= deadline {
            break;
        }
    }
    server.stop();
}

#[test]
fn with_nothing_to_check_files_nothing_can_be_sent() {
    let server = Server::start("transfer-off");
    let mut god = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let hello = god.next_of("hello", Duration::from_secs(10));
    assert_eq!(hello["transfer"]["enabled"], false, "{hello}");
    let cookie = log_in(&server, "God", harness::GOD_PASSWORD);
    let (status, body) = send_file(&server, &cookie, 1, "a.txt", b"hello");
    assert!(status.contains("400"), "{status}");
    assert!(
        body["error"].as_str().unwrap_or_default().contains("not switched on"),
        "{body}"
    );
    server.stop();
}

/// A stand-in for yt-dlp.
///
/// Writes a few bytes that begin the way an M4A begins wherever `-o` said, and
/// prints a title and then the path, which is what the real one does when
/// asked for `--print "%(title)s" --print after_move:filepath`. One video id
/// is refused the way YouTube refuses a server it takes for a robot.
fn fake_downloader(server_dir: &std::path::Path) -> String {
    let script = server_dir.join("fake-yt-dlp");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         out=''; url=''\n\
         while [ $# -gt 0 ]; do\n\
           case \"$1\" in\n\
             -o) out=\"$2\"; shift 2 ;;\n\
             --) url=\"$2\"; shift 2 ;;\n\
             *) shift ;;\n\
           esac\n\
         done\n\
         case \"$url\" in\n\
           *v=REFUSEDxxxx) echo \"ERROR: [youtube] REFUSEDxxxx: Sign in to confirm you're not a bot\" >&2; exit 1 ;;\n\
         esac\n\
         file=$(printf '%s' \"$out\" | sed 's/%(ext)s/m4a/')\n\
         printf '\\000\\000\\000\\030ftypM4A \\000\\000\\000\\000GOM-TEST-COPY' > \"$file\"\n\
         echo 'A Song Called Test'\n\
         echo \"$file\"\n",
    )
    .expect("writing the fake downloader");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("making the fake downloader runnable");
    }
    format!("[download]\ncommand = \"{}\"\n", script.display())
}

/// The next `download` event that has got as far as `state`.
fn download_in(socket: &mut Socket, state: &str, patience: Duration) -> Value {
    let deadline = Instant::now() + patience;
    while Instant::now() < deadline {
        let event = socket.next_of("download", deadline.saturating_duration_since(Instant::now()));
        if event["state"] == state {
            return event;
        }
    }
    panic!("no download reached {state:?}");
}

#[test]
fn a_copy_of_a_youtube_video_becomes_a_track_waiting_for_approval() {
    let scratch = harness::Scratch::new("download");
    let server = Server::start_with(
        "download",
        harness::Options {
            data_dir: Some(scratch.path.clone()),
            extra_config: fake_downloader(&scratch.path),
            ..harness::Options::default()
        },
    );
    let mut telnet = server.telnet();
    telnet.banner();
    telnet.send_slow("create Ada swordfish99");
    let mut ada = Socket::open(&server, "Ada", "swordfish99");
    let hello = ada.next_of("hello", Duration::from_secs(10));
    assert_eq!(hello["download"]["enabled"], true, "the page was not told: {hello}");

    ada.command("@create Jukebox");
    ada.command("@set Jukebox/VIEW=media");
    ada.command("drop Jukebox");
    // The link as it is pasted from YouTube, with a playlist on the end.
    ada.command("@download Jukebox=https://www.youtube.com/watch?v=GWOIDN-akrY&list=RDGWOIDN-akrY");
    let going = download_in(&mut ada, "going", Duration::from_secs(10));
    assert_eq!(going["video"], "GWOIDN-akrY", "{going}");
    let jukebox = going["dbref"].as_i64().expect("which player it is for");
    let kept = download_in(&mut ada, "kept", Duration::from_secs(30));
    assert!(
        kept["text"].as_str().unwrap_or_default().contains("\"A Song Called Test\" is in Jukebox, waiting to be approved."),
        "{kept}\n{}",
        server.log()
    );

    // Opening the window: Ada may add to it, and the copy is in the list,
    // named, waiting, and marked with what it is a copy of.
    ada.send_raw(serde_json::json!({ "type": "sound", "dbref": jukebox, "action": "ask" }));
    let rights = ada.next_of("sound_rights", Duration::from_secs(10));
    assert_eq!(rights["may_add"], true, "{rights}");
    let shown = ada.next_of("sound", Duration::from_secs(10));
    let tracks = shown["tracks"].as_array().expect("no tracks");
    let copy = tracks
        .iter()
        .find(|t| t["from"] == "GWOIDN-akrY")
        .unwrap_or_else(|| panic!("the copy is not in the list: {shown}"));
    assert_eq!(copy["name"], "A Song Called Test");
    assert_eq!(copy["waiting"], true);

    // And a moderator hears it as what it is.
    let track = copy["dbref"].as_i64().expect("the copy has no number");
    let god_cookie = log_in(&server, "God", harness::GOD_PASSWORD);
    let (status, head, bytes) = get(&server, &god_cookie, &format!("/sound/{track}?review=1"));
    assert!(status.contains("200"), "{status}\n{head}");
    assert!(head.to_lowercase().contains("content-type: audio/mp4"), "{head}");
    assert!(bytes.ends_with(b"GOM-TEST-COPY"), "{bytes:?}");

    // A refusal from YouTube comes back as the reason, to the window.
    ada.command("@download Jukebox=https://youtu.be/REFUSEDxxxx");
    let failed = download_in(&mut ada, "failed", Duration::from_secs(30));
    assert!(
        failed["text"].as_str().unwrap_or_default().contains("Sign in to confirm you're not a bot"),
        "{failed}"
    );
    server.stop();
}

#[test]
fn with_nothing_to_download_with_no_copy_is_offered() {
    let server = Server::start("download-off");
    let mut god = Socket::open(&server, "God", harness::GOD_PASSWORD);
    let hello = god.next_of("hello", Duration::from_secs(10));
    assert_eq!(hello["download"]["enabled"], false, "{hello}");
    server.stop();
}

/// A server that waits for lost pages for a set while.
///
/// Silence is given a generous limit: these sockets answer a ping only when
/// the test reads them, which a browser does not wait to do, and a test busy
/// with one page must not have the other taken for dead meanwhile.
fn server_that_waits(label: &str, grace: u64, closed: u64) -> Server {
    server_that_waits_and_listens(label, grace, closed, 30)
}

/// The same, taking a socket for dead after `dead_after` seconds of silence.
fn server_that_waits_and_listens(label: &str, grace: u64, closed: u64, dead_after: u64) -> Server {
    Server::start_with(
        label,
        harness::Options {
            extra_config: format!(
                "reconnect_grace_secs = {grace}\nclosed_grace_secs = {closed}\n\
                 keepalive_secs = 1\ndead_after_secs = {dead_after}\n"
            ),
            ..harness::Options::default()
        },
    )
}

/// Ada, made at a terminal that she then leaves, and God, each with a desktop
/// open in Limbo.
fn ada_and_god(server: &Server) -> (Socket, Socket) {
    let mut telnet = server.telnet();
    telnet.banner();
    telnet.send_slow("create Ada swordfish99");
    telnet.send_slow("quit");
    let mut god = Socket::open(server, "God", harness::GOD_PASSWORD);
    god.next_of("hello", Duration::from_secs(10));
    let mut ada = Socket::open(server, "Ada", "swordfish99");
    ada.next_of("hello", Duration::from_secs(10));
    ada.settle();
    god.settle();
    (ada, god)
}

/// Every line a desktop is sent in its text window over a while.
fn lines_over(socket: &mut Socket, how_long: Duration) -> Vec<String> {
    let deadline = Instant::now() + how_long;
    let mut lines = Vec::new();
    while Instant::now() < deadline {
        if let Some(frame) = socket.next(Duration::from_millis(300))
            && frame["type"] == "text"
        {
            lines.push(frame["text"].as_str().unwrap_or_default().to_string());
        }
    }
    lines
}

#[test]
fn a_page_that_loses_its_socket_has_its_connection_and_what_it_missed_given_back() {
    let server = server_that_waits("resume-back", 30, 15);
    let (ada, mut god) = ada_and_god(&server);
    let back = ada.back_at();
    ada.cut();
    std::thread::sleep(Duration::from_millis(400));
    god.command("say Where did Ada go?");
    god.settle();

    // Back, with the token: her own connection, and what she missed.
    let mut ada = Socket::open_at(&server, "Ada", "swordfish99", &back);
    let resumed = ada.next_of("resumed", Duration::from_secs(10));
    assert_eq!(resumed["gap"], false, "{resumed}");
    let missed = lines_over(&mut ada, Duration::from_secs(2));
    assert!(
        missed.iter().any(|l| l.contains("Where did Ada go?")),
        "what was said while she was away was lost: {missed:?}\n{}",
        server.log()
    );

    // Nobody was told she had gone or come back.
    god.command("say Still here?");
    let heard = lines_over(&mut god, Duration::from_secs(2));
    assert!(heard.iter().any(|l| l.contains("Still here?")), "{heard:?}");
    assert!(!heard.iter().any(|l| l.contains("Ada has")), "{heard:?}");
    assert!(server.log().contains("browser resumed"), "{}", server.log());
    server.stop();
}

#[test]
fn a_page_that_does_not_come_back_is_said_to_have_gone_once_the_wait_is_over() {
    let server = server_that_waits("resume-gone", 2, 1);
    let (ada, mut god) = ada_and_god(&server);
    ada.cut();
    let heard = lines_over(&mut god, Duration::from_secs(6));
    assert!(
        heard.iter().any(|l| l.contains("Ada has disconnected.")),
        "a page that never came back was never said to have gone: {heard:?}\n{}",
        server.log()
    );
    server.stop();
}

#[test]
fn a_reloaded_page_has_its_chat_back_and_nobody_hears_a_thing() {
    let server = server_that_waits("resume-reload", 30, 15);
    let (mut ada, mut god) = ada_and_god(&server);
    god.command("say Before the reload.");
    ada.settle();
    god.settle();
    let token = ada.token.clone().expect("Ada was never given a token");
    ada.going_away();

    // A reloaded page has nothing on it: it asks to be drawn again.
    let mut ada = Socket::open_at(
        &server,
        "Ada",
        "swordfish99",
        &format!("/ws?resume={token}&seen=0&fresh=1"),
    );
    let resumed = ada.next_of("resumed", Duration::from_secs(10));
    assert_eq!(resumed["fresh"], true, "{resumed}");
    let had = ada.settle();
    assert!(
        had.iter()
            .any(|f| f["type"] == "text" && f["text"].as_str().unwrap_or_default().contains("Before the reload.")),
        "the chat was not given back: {had:?}"
    );
    assert!(had.iter().any(|f| f["type"] == "hello"), "the page was not drawn again: {had:?}");
    assert!(had.iter().any(|f| f["type"] == "room"), "the page was not drawn again: {had:?}");

    let heard = lines_over(&mut god, Duration::from_secs(2));
    assert!(!heard.iter().any(|l| l.contains("Ada has")), "{heard:?}");
    server.stop();
}

#[test]
fn a_socket_that_stops_answering_is_taken_for_dead() {
    // Nothing read from Ada's socket from here on, so her pings go unanswered
    // — which is what a socket into a sleeping laptop looks like from here.
    // God watches from a terminal, which has no pings to fall behind on.
    let server = server_that_waits_and_listens("resume-silent", 1, 1, 3);
    let mut telnet = server.telnet();
    telnet.banner();
    telnet.send_slow("create Ada swordfish99");
    telnet.send_slow("quit");
    let mut god = server.telnet();
    god.banner();
    god.send_slow(&format!("connect God {}", harness::GOD_PASSWORD));
    let mut ada = Socket::open(&server, "Ada", "swordfish99");
    ada.next_of("hello", Duration::from_secs(10));
    // Read on until it is said: a terminal read ends at the first pause, and
    // her arrival is said some seconds before her departure.
    let mut heard = String::new();
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline && !heard.contains("Ada has disconnected.") {
        heard.push_str(&god.read_for(Duration::from_secs(1)));
    }
    assert!(
        heard.contains("Ada has disconnected."),
        "a socket that had gone silent was never given up on: {heard}\n{}",
        server.log()
    );
    assert!(server.log().contains("\"silent\""), "it was not given up on for its silence: {}", server.log());
    server.stop();
}

#[test]
fn somebody_on_a_terminal_is_sent_a_link_or_not_sent_the_file() {
    // With no public address there is no link to send, so it is refused.
    let (server, _dir) = server_that_checks("transfer-terminal-refused");
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let god = log_in(&server, "God", harness::GOD_PASSWORD);
    let (status, body) = send_file(&server, &god, own_dbref(&mut ada), "notes.txt", b"words");
    assert!(status.contains("400"), "{status} {body}");
    assert!(body["error"].as_str().unwrap_or_default().contains("terminal"), "{body}");
    server.stop();

    // With one, the offer arrives as a line with a link in it, and following
    // the link — with no cookie at all — is taking the file.
    let (server, _dir) = server_that_checks_with(
        "transfer-terminal-link",
        "public_url = \"https://gom.example.org:4201\"\n",
    );
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let god = log_in(&server, "God", harness::GOD_PASSWORD);
    let (status, body) = send_file(&server, &god, own_dbref(&mut ada), "notes.txt", b"words");
    assert!(status.contains("200"), "{status} {body}");

    let mut said = String::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && !said.contains("key=") {
        said.push_str(&ada.read_for(Duration::from_millis(500)));
    }
    let link = said
        .split_whitespace()
        .find(|w| w.starts_with("https://gom.example.org:4201/transfer/"))
        .unwrap_or_else(|| panic!("no link was sent:\n{said}"));
    let path = link.trim_start_matches("https://gom.example.org:4201");
    let (status, head, bytes) = exchange(
        &server,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
        b"",
    );
    assert!(status.contains("200"), "{status}\n{head}");
    assert_eq!(bytes, b"words");
    assert!(head.to_lowercase().contains("content-disposition: attachment;"), "{head}");
    server.stop();
}

/// A character's own dbref, from examining themselves.
fn own_dbref(telnet: &mut harness::Telnet) -> i64 {
    let said = telnet.send_slow("examine me");
    said.split(|c: char| !c.is_ascii_digit() && c != '#')
        .filter_map(|w| w.strip_prefix('#'))
        .filter_map(|n| n.parse().ok())
        .next()
        .unwrap_or_else(|| panic!("no dbref in:\n{said}"))
}

/// The next line in the text window that was said, skipping the room's own.
fn said_line(socket: &mut Socket) -> serde_json::Value {
    loop {
        let line = socket.next_of("text", Duration::from_secs(5));
        if line.get("said").is_some() {
            return line;
        }
    }
}

#[test]
fn something_said_can_be_changed_and_everybody_who_heard_it_is_told() {
    let server = Server::start("edit-said");
    let mut telnet = server.telnet();
    telnet.banner();
    telnet.send_slow("create Ada swordfish99");
    let mut ada = Socket::open(&server, "Ada", "swordfish99");
    ada.next_of("hello", Duration::from_secs(10));
    let mut god = Socket::open(&server, "God", harness::GOD_PASSWORD);
    god.next_of("hello", Duration::from_secs(10));
    telnet.read_for(Duration::from_millis(300));

    ada.command("say helo");
    let own = said_line(&mut ada);
    assert_eq!(own["raw"], "helo", "{own}");
    let id = own["said"].as_u64().expect("the line has no id");
    let heard = said_line(&mut god);
    assert_eq!(heard["said"].as_u64(), Some(id), "{heard}");
    assert!(heard.get("raw").is_none(), "God was given Ada's words to change");
    // Ada's terminal is her other window, and hears it as the room did.
    harness::says(&telnet.read_for(Duration::from_secs(2)), "Ada says, \"helo\"");

    ada.send_raw(serde_json::json!({ "type": "edit_said", "said": id, "text": "hello" }));
    let changed = god.next_of("said_edited", Duration::from_secs(5));
    assert_eq!(changed["said"].as_u64(), Some(id));
    assert_eq!(changed["text"], "Ada says, \"hello\"");
    let mine = ada.next_of("said_edited", Duration::from_secs(5));
    assert_eq!(mine["text"], "You say, \"hello\"");
    harness::says(&telnet.read_for(Duration::from_secs(2)), "Ada says, \"hello\" (edited)");

    // God may not change what Ada said.
    god.send_raw(serde_json::json!({ "type": "edit_said", "said": id, "text": "mine" }));
    let refused = god.next_of("error", Duration::from_secs(5));
    assert_eq!(refused["text"], "It is too late to change that.");
}

fn attach(server: &Server, cookie: &str, name: &str, bytes: &[u8]) -> (String, Value) {
    let (status, _, body) = exchange(
        server,
        &format!(
            "POST /mail/attach?name={name} HTTP/1.1\r\nHost: localhost\r\n\
             Connection: close\r\nCookie: {cookie}\r\n\
             Content-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
            bytes.len()
        ),
        bytes,
    );
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[test]
fn a_letter_carries_a_checked_file_to_its_reader_and_an_infected_one_stops_it() {
    let (server, _dir) = server_that_checks("mail-attach");
    let (mut ada, _ada_ref, mut god, god_cookie) = two_desktops(&server);
    let ada_cookie = log_in(&server, "Ada", "swordfish99");

    let (status, body) = attach(&server, &ada_cookie, "notes.txt", b"plain words");
    assert!(status.contains("200"), "{status} {body}\n{}", server.log());
    let token = body["token"].as_str().expect("no token").to_string();
    let checked = ada.next_of("mail_attachment", Duration::from_secs(15));
    assert_eq!(checked["state"], "clean", "{checked}");

    ada.send_raw(serde_json::json!({
        "type": "mail", "act": "send", "to": "God", "subject": "Notes",
        "body": "see attached", "attachments": [token],
    }));
    let sent = ada.next_of("mail", Duration::from_secs(5));
    assert!(sent["sent"].as_str().unwrap_or_default().contains("was sent to God"), "{sent}");

    god.send_raw(serde_json::json!({ "type": "mail", "act": "list" }));
    let inbox = god.next_of("mail", Duration::from_secs(5));
    let letter = inbox["letters"][0].clone();
    assert_eq!(letter["subject"], "Notes");
    assert_eq!(letter["attachments"], 1);
    let id = letter["id"].as_str().unwrap().to_string();

    let (status, head, file) = get(&server, &god_cookie, &format!("/mail/{id}/file/0"));
    assert!(status.contains("200"), "{status}|{head}");
    assert_eq!(file, b"plain words");
    assert!(head.to_lowercase().contains("content-disposition: attachment"), "{head}");
    // Ada's cookie on God's copy is nobody's business.
    let (status, _, _) = get(&server, &ada_cookie, &format!("/mail/{id}/file/0"));
    assert!(status.contains("404"), "{status}");

    // An infected file: the letter does not go, and Ada is told.
    let (status, body) = attach(&server, &ada_cookie, "bad.txt", b"GOM-TEST-INFECTED");
    assert!(status.contains("200"), "{status} {body}");
    let token = body["token"].as_str().unwrap().to_string();
    ada.send_raw(serde_json::json!({
        "type": "mail", "act": "send", "to": "God", "subject": "Bad",
        "body": "x", "attachments": [token],
    }));
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut told = String::new();
    while Instant::now() < deadline && told.is_empty() {
        let Some(event) = ada.next(deadline.saturating_duration_since(Instant::now())) else {
            continue;
        };
        let text = event["text"].as_str().unwrap_or_default();
        if (event["type"] == "error" || event["type"] == "dialog")
            && (text.contains("not sent") || text.contains("cannot be sent"))
        {
            told = text.to_string();
        }
    }
    assert!(told.contains("bad.txt"), "Ada was not told why: {told:?}");
    god.send_raw(serde_json::json!({ "type": "mail", "act": "list" }));
    let inbox = god.next_of("mail", Duration::from_secs(5));
    assert_eq!(inbox["letters"].as_array().unwrap().len(), 1, "the infected letter arrived");
}
