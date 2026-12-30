//! The split telnet screen, through a real socket: a player turns it on, the
//! terminal is asked for its size and drawn on, keys typed one at a time make
//! a command, output pauses for More, and turning it off gives the terminal
//! back.

mod harness;

use std::time::Duration;
use harness::{Server, says};

const IAC: u8 = 255;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const SB: u8 = 250;
const SE: u8 = 240;

fn has(bytes: &[u8], wanted: &[u8]) -> bool {
    bytes.windows(wanted.len()).any(|w| w == wanted)
}

/// The text in some output, with the escapes and negotiation taken out.
fn text(bytes: &[u8]) -> String {
    let mut out = String::new();
    let s = String::from_utf8_lossy(bytes);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if c != '\u{fffd}' {
            out.push(c);
        }
    }
    out
}

fn window(width: u16, height: u16) -> Vec<u8> {
    let [w1, w0] = width.to_be_bytes();
    let [h1, h0] = height.to_be_bytes();
    vec![IAC, SB, 31, w1, w0, h1, h0, IAC, SE]
}

#[test]
fn a_telnet_player_can_split_their_screen_and_put_it_back() {
    let server = Server::start("visual");
    let mut god = server.telnet();
    god.banner();
    says(&god.send_slow(&format!("connect God {}", harness::GOD_PASSWORD)), "Limbo");

    // Nobody gets a split screen they did not ask for.
    let plain = god.send_bytes(b"look\r\n");
    assert!(!has(&plain, &[IAC, WILL, 1]), "echo was taken without asking");
    assert!(!has(&plain, b"\x1b[1;"), "a scrolling region was set without asking");

    // On: the client is asked to stop echoing and say its size, and a screen
    // for 80 by 24 is drawn until it does.
    let on = god.send_bytes(b"&VISUAL me=on\r\n");
    assert!(has(&on, &[IAC, WILL, 1]), "{on:?}");
    assert!(has(&on, &[IAC, WILL, 3]), "{on:?}");
    assert!(has(&on, &[IAC, DO, 31]), "{on:?}");
    assert!(has(&on, b"\x1b[1;20r"), "{:?}", String::from_utf8_lossy(&on));

    // The window is 100 by 30: drawn again to fit.
    let resized = god.send_bytes(&window(100, 30));
    assert!(has(&resized, b"\x1b[1;26r"), "{:?}", String::from_utf8_lossy(&resized));

    // Keys a character at a time, as a telnet client in this mode sends them,
    // a mistake rubbed out, and Enter as CR NUL.
    for b in b"say hj" {
        god.send_bytes(&[*b]);
    }
    let said = god.send_bytes(b"\x7fi\r\0");
    says(&text(&said), "You say, \"hi\"");

    // A short window and a long reply: it stops at a page, says More on the
    // bar, and Tab lets the next page through.
    god.send_bytes(&window(80, 8));
    let first = god.send_bytes(b"help\r\0");
    says(&text(&first), "More");
    let next = god.send_bytes(b"\t");
    assert!(!text(&next).trim().is_empty(), "Tab let nothing through");

    // Off: echo handed back, and the scrolling region with it.
    let off = god.send_bytes(b"&VISUAL me=off\r\0");
    assert!(has(&off, &[IAC, WONT, 1]), "{off:?}");
    assert!(has(&off, b"\x1b[r"), "{off:?}");

    // And it is an ordinary terminal again.
    let back = god.read_for(Duration::from_millis(300)) + &god.send("say back again");
    says(&back, "You say, \"back again\"");
    assert!(!back.contains("\x1b[1;"), "{back:?}");
}
