//! Radio end to end: a station in a player's list, played to a room, relayed
//! by the gate at a same-origin address, and cut off for whoever leaves.
//! The station is a tiny local one this test runs itself, allowed by
//! `radio.allow_private`.

mod harness;

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use harness::{Options, Server, says};

/// A pretend station: answers any request with an endless audio body.
fn start_station() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("binding the station");
    let port = listener.local_addr().expect("the station's port").port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            thread::spawn(move || {
                let mut header = [0u8; 2048];
                let _ = stream.read(&mut header);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n",
                );
                // Steady chunks, as a stream sends them, until the far end goes.
                let beat = [7u8; 512];
                loop {
                    if stream.write_all(&beat).is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            });
        }
    });
    port
}

/// Log in over HTTP the way the login page does, and keep the cookie.
fn log_in(server: &Server, name: &str, password: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .expect("setting a read timeout");
    let body = format!("name={name}&password={password}");
    write!(
        stream,
        "POST /login HTTP/1.1\r\nHost: localhost\r\n\
         Content-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("writing the login");
    let answer = read_until_quiet(&mut stream);
    answer
        .lines()
        .find(|line| line.to_lowercase().starts_with("set-cookie:"))
        .and_then(|line| line.split_once(':'))
        .map(|(_, v)| v.split(';').next().unwrap_or_default().trim().to_string())
        .expect("no login cookie was set")
}

fn read_until_quiet(stream: &mut TcpStream) -> String {
    let mut text = String::new();
    let mut buffer = [0u8; 8192];
    let mut quiet = 0;
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                quiet = 0;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                quiet += 1;
                if quiet >= 4 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    text
}

/// The smallest WebSocket client the page's messages need.
struct Page {
    stream: TcpStream,
    /// Bytes read and not yet parsed, kept across calls: two events can
    /// arrive in one read.
    held: Vec<u8>,
}

impl Page {
    fn open(server: &Server, cookie: &str) -> Page {
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
        stream
            .set_read_timeout(Some(Duration::from_millis(300)))
            .expect("setting a read timeout");
        write!(
            stream,
            "GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nCookie: {cookie}\r\n\r\n"
        )
        .expect("asking to upgrade");
        // Read up to the blank line that ends the handshake.
        let mut seen = Vec::new();
        let mut byte = [0u8; 1];
        let deadline = Instant::now() + Duration::from_secs(10);
        while !seen.ends_with(b"\r\n\r\n") && Instant::now() < deadline {
            if let Ok(1) = stream.read(&mut byte) {
                seen.push(byte[0]);
            }
        }
        assert!(
            String::from_utf8_lossy(&seen).contains("101"),
            "the upgrade was refused: {}",
            String::from_utf8_lossy(&seen)
        );
        Page { stream, held: Vec::new() }
    }

    fn send(&mut self, message: serde_json::Value) {
        let body = message.to_string();
        let payload = body.as_bytes();
        let mut frame = vec![0x81u8];
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend((payload.len() as u16).to_be_bytes());
        }
        frame.extend(mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.stream.write_all(&frame).expect("sending a frame");
    }

    /// The next event of this kind, unmasked server frames assumed text.
    fn next_of(&mut self, kind: &str, patience: Duration) -> serde_json::Value {
        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            while let Some((frame, rest)) = take_frame(&self.held) {
                self.held = rest;
                if let Ok(event) = serde_json::from_slice::<serde_json::Value>(&frame)
                    && event["type"] == kind
                {
                    return event;
                }
            }
            let mut chunk = [0u8; 65536];
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => self.held.extend_from_slice(&chunk[..n]),
                Err(_) => {}
            }
        }
        panic!("no {kind} event arrived");
    }
}

/// One unmasked server frame's payload, and what follows it.
fn take_frame(held: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    if held.len() < 2 {
        return None;
    }
    let small = (held[1] & 0x7f) as usize;
    let (length, from) = match small {
        126 if held.len() >= 4 => (u16::from_be_bytes([held[2], held[3]]) as usize, 4),
        127 if held.len() >= 10 => {
            let mut eight = [0u8; 8];
            eight.copy_from_slice(&held[2..10]);
            (u64::from_be_bytes(eight) as usize, 10)
        }
        n if n < 126 => (n, 2),
        _ => return None,
    };
    if held.len() < from + length {
        return None;
    }
    Some((held[from..from + length].to_vec(), held[from + length..].to_vec()))
}

/// Some of a relay's body, read with this cookie.
fn tune_in(server: &Server, cookie: &str, room: i64) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .expect("setting a read timeout");
    write!(
        stream,
        "GET /radio/{room} HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"
    )
    .expect("asking for the relay");
    let mut text = String::new();
    let mut buffer = [0u8; 4096];
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline && text.len() < 2200 {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => text.push_str(&String::from_utf8_lossy(&buffer[..n])),
            Err(_) => {}
        }
    }
    text
}

/// How many bytes of a relay's body arrive in its first moments.
fn first_moments(server: &Server, cookie: &str, room: i64, window: Duration) -> usize {
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_millis(20)))
        .expect("setting a read timeout");
    write!(
        stream,
        "GET /radio/{room} HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"
    )
    .expect("asking for the relay");
    let mut held = Vec::new();
    let mut buffer = [0u8; 65536];
    // The clock starts when the answer does, not when the question was sent.
    let mut started: Option<Instant> = None;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        if let Some(at) = started
            && at.elapsed() >= window
        {
            break;
        }
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                held.extend_from_slice(&buffer[..n]);
                if started.is_none() {
                    started = Some(Instant::now());
                }
            }
            Err(_) => {}
        }
    }
    let head = held
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
        .unwrap_or(held.len());
    held.len() - head
}

#[test]
fn a_room_hears_its_station_and_a_leaver_does_not() {
    let station = start_station();
    let server = Server::start_with(
        "radio",
        Options {
            extra_config: "[radio]\nallow_private = true\n".to_string(),
            ..Options::default()
        },
    );
    let mut god = server.as_god();
    // Ada is the listener on the page; God drives from a terminal and can
    // move her with @teleport.
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow(&format!("create Ada {}", harness::GOD_PASSWORD));
    let made = god.send("@create Wireless");
    let juke: i64 = made
        .split('#')
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|digits| digits.trim().parse().ok())
        .unwrap_or_else(|| panic!("no dbref in {made:?}"));
    god.send("drop Wireless");
    god.send("@set Wireless/VIEW=sound");
    god.send(&format!(
        "@set Wireless/TEXT=radio http://127.0.0.1:{station}/stream Test FM"
    ));

    let cookie = log_in(&server, "Ada", harness::GOD_PASSWORD);
    let mut page = Page::open(&server, &cookie);

    // Play it, and the room's event names the relay, never the station.
    page.send(serde_json::json!({
        "type": "sound", "dbref": juke, "action": "play", "at": 0.0, "track": 0
    }));
    let playing = loop {
        let event = page.next_of("sound", Duration::from_secs(10));
        if event["dbref"].as_i64() == Some(juke) {
            break event;
        }
    };
    let src = playing["tracks"][0]["src"].as_str().unwrap_or_default().to_string();
    assert!(src.starts_with("/radio/2?s="), "{src}");
    assert!(!src.contains(&station.to_string()), "{src}");

    // The relay carries the station's own bytes, content type and all.
    let heard = tune_in(&server, &cookie, 2);
    says(&heard, "200");
    says(&heard, "audio/mpeg");
    assert!(heard.contains('\u{7}'), "no stream bytes arrived:\n{heard}");

    // Somebody tuning in to a station that has been playing a while is
    // handed the last few seconds at once, a cushion against jitter, rather
    // than starting from an empty buffer. The station sends 512 bytes every
    // 50 ms, so in the first 200 ms the live feed alone is about two
    // kilobytes; the burst after two seconds on the air is ten times that.
    std::thread::sleep(Duration::from_secs(2));
    let early = first_moments(&server, &cookie, 2, Duration::from_millis(200));
    assert!(early > 8 * 1024, "only {early} bytes arrived at first: no burst");

    // Somebody who leaves the room is not a listener any more. Ada walks
    // out herself, from her own page; her relay goes quiet.
    god.send("@dig Attic = north");
    page.send(serde_json::json!({ "type": "cmd", "line": "north" }));
    std::thread::sleep(Duration::from_millis(600));
    let away = tune_in(&server, &cookie, 2);
    let head = away.lines().next().unwrap_or_default().to_string();
    assert!(
        !away.contains('\u{7}'),
        "the music followed them out: {head}"
    );

    // Stopping takes the room off the air for everyone. Ada walks back,
    // then stops it from her window.
    page.send(serde_json::json!({ "type": "cmd", "line": "south" }));
    std::thread::sleep(Duration::from_millis(500));
    page.send(serde_json::json!({
        "type": "sound", "dbref": juke, "action": "stop", "at": 0.0
    }));
    std::thread::sleep(Duration::from_millis(600));
    let silent = tune_in(&server, &cookie, 2);
    assert!(!silent.contains('\u{7}'), "the station outlived the stop");
}
