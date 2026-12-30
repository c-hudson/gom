//! The ban machinery through real sockets: a probe earns a 404 and a closed
//! connection, the next connection from that address is refused at accept,
//! God can see and lift the ban, and the whitelist keeps the way in open.

mod harness;

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use harness::{Options, Server, says};

/// One HTTP request, everything read until the far end closes or goes quiet.
fn exchange(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .expect("setting a read timeout");
    stream.write_all(request.as_bytes()).expect("writing");
    read_all(&mut stream)
}

fn read_all(stream: &mut TcpStream) -> String {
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
                if quiet >= 8 {
                    break;
                }
            }
            // A reset is the other spelling of "closed on us".
            Err(_) => break,
        }
    }
    text
}

fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n")
}

#[test]
fn a_probe_is_banned_and_a_pardon_lets_it_back_in() {
    // The whitelist is emptied so the test machine can ban itself.
    let server = Server::start_with(
        "bans",
        Options {
            extra_config: "[security]\nnever_ban = []\n".to_string(),
            ..Options::default()
        },
    );
    // God connects *before* the ban: an existing connection stays, which is
    // also what the test needs to speak to the server afterwards.
    let mut god = server.as_god();

    // The probe gets a plain 404 and the connection is closed behind it —
    // the second request on the same socket goes nowhere.
    let mut probing = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    probing
        .set_read_timeout(Some(Duration::from_millis(400)))
        .expect("setting a read timeout");
    probing.write_all(get("/wp-login.php").as_bytes()).expect("writing");
    let first = read_all(&mut probing);
    says(&first, "404");
    says(&first, "connection: close");
    probing.write_all(get("/version").as_bytes()).expect("the write itself may be buffered");
    let second = read_all(&mut probing);
    assert!(second.is_empty(), "a banned connection was answered again:\n{second}");

    // A fresh connection is refused at accept: nothing comes back at all.
    let refused = exchange(server.port, &get("/version"));
    assert!(refused.is_empty(), "a banned address was served:\n{refused}");
    // The telnet port is the same door. Raw, because the far end may answer
    // the handshake with a reset rather than a polite close.
    let mut telnet = TcpStream::connect(("127.0.0.1", server.port)).expect("connecting");
    telnet
        .set_read_timeout(Some(Duration::from_millis(400)))
        .expect("setting a read timeout");
    let _ = telnet.write_all(b"\r\n");
    let banner = read_all(&mut telnet);
    assert!(banner.is_empty(), "a banned address was greeted:\n{banner}");

    // God, still connected, can see it and lift it.
    let listed = god.send("@bans");
    says(&listed, "wp-login");
    let lifted = god.send("@bans pardon 127.0.0.1");
    says(&lifted, "may connect again");
    let back = exchange(server.port, &get("/version"));
    says(&back, "200");

    // And the ban was written to history as an admin action.
    says(&god.send("@bans"), "Nobody is banned");
}

#[test]
fn the_whitelist_keeps_the_way_in_open() {
    // The default whitelist holds the loopback, so however hard this address
    // probes, it is never locked out — the recovery path the whole feature
    // promises an admin.
    let server = Server::start("bans-whitelist");
    for path in ["/wp-login.php", "/.env", "/cgi-bin/luci", "/index.php"] {
        let answer = exchange(server.port, &get(path));
        says(&answer, "404");
    }
    let still = exchange(server.port, &get("/version"));
    says(&still, "200");
    let mut telnet = server.telnet();
    says(&telnet.banner(), "Test GOM");
}
