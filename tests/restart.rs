//! Replacing the world while people are connected.
//!
//! The claim this whole phase exists to make: `@restart` loads a new binary,
//! and the sockets that were open before it are the same sockets afterwards.
//! Nothing here can be checked in one process — the point is that there are
//! two, and that one of them is replaced — so every test starts the real
//! binary and drives it over real sockets.

mod harness;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use harness::{Server, Telnet, says};

/// One HTTP request, with headers.
fn request(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("setting a read timeout");
    stream.write_all(request.as_bytes()).expect("sending");
    stream.flush().expect("flushing");
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

fn cookie_for(server: &Server, name: &str, password: &str) -> String {
    let body = format!("name={name}&password={password}");
    let reply = request(
        server.port,
        &format!(
            "POST /login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        ),
    );
    reply
        .lines()
        .find(|l| l.to_lowercase().starts_with("set-cookie:"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().split(';').next().unwrap_or_default().to_string())
        .unwrap_or_else(|| panic!("no cookie for {name}:\n{reply}"))
}

/// Keep typing until the world answers, or give up.
///
/// A restart is a save, a process exit, a spawn, a world boot and a handshake.
/// Polling rather than sleeping a fixed time: the number that is long enough on
/// this machine is not the number that is long enough on a loaded one.
fn wait_for_world(telnet: &mut Telnet, wanted: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut last = String::new();
    while Instant::now() < deadline {
        last = telnet.send_slow("look");
        if last.contains(wanted) {
            return last;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    panic!("the world never came back; last saw:\n{last}");
}

#[test]
fn a_restart_keeps_the_connection_it_was_asked_on() {
    // The whole claim, on one socket: the same TCP connection that ran
    // `@restart` is still usable afterwards, and the world on the other end of
    // it is a different process that knows who is on it.
    let server = Server::start("restart");
    let mut god = server.as_god();

    // Something to remember. Dug before the restart, looked for after it.
    god.send("@dig Vault = north");
    says(&god.send("look"), "Limbo");

    let asked = god.send_slow("@restart");
    assert!(
        asked.contains("Saving") || asked.contains("replaced"),
        "@restart said nothing useful: {asked}"
    );

    // The same `god` — the same socket — after the world underneath it has
    // been thrown away and built again.
    let back = wait_for_world(&mut god, "Limbo");
    assert!(back.contains("Limbo"), "{back}");

    // It is not a fresh login prompt: this connection is still God's, and the
    // new world was told so rather than working it out.
    let who = god.send_slow("who");
    assert!(who.contains("God"), "the connection lost its character:\n{who}");

    // And the world that came back is the one that was saved.
    says(&god.send_slow("north"), "Vault");
    server.stop();
}

#[test]
fn a_browser_cookie_outlives_the_world() {
    // Sessions were only ever kept in memory. Had they stayed in the world,
    // every browser would have been logged out by every restart — which is the
    // one thing the split exists to prevent.
    let server = Server::start("restart-cookie");
    let cookie = cookie_for(&server, "God", harness::GOD_PASSWORD);

    let before = request(
        server.port,
        &format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(before.contains("id=\"desktop\""), "not the desktop:\n{before}");

    let mut god = server.as_god();
    god.send_slow("@restart");
    wait_for_world(&mut god, "Limbo");

    let after = request(
        server.port,
        &format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        after.contains("id=\"desktop\""),
        "the cookie did not survive the restart:\n{}",
        after.lines().take(12).collect::<Vec<_>>().join("\n")
    );
    server.stop();
}

#[test]
fn the_login_page_keeps_answering_while_the_world_is_away() {
    // The gate serves it alone, which is the reason only six things cross the
    // wire. A restart must not take the front door down with it.
    let server = Server::start("restart-frontdoor");
    let mut god = server.as_god();
    god.send_slow("@restart");

    // Immediately, without waiting for the world: the page still answers.
    let page = request(
        server.port,
        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(page.contains("200 OK"), "{}", page.lines().next().unwrap_or(""));
    assert!(page.contains("action=\"/login\""), "not the login page");

    wait_for_world(&mut god, "Limbo");
    server.stop();
}

#[test]
fn only_god_may_replace_the_world() {
    let server = Server::start("restart-permission");
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let refused = ada.send("@restart");
    // Two layers refuse, and the outer one answers first: `@restart` is on no
    // profile's command list, so a player is stopped before the command runs
    // at all. `only_god` inside it is the second lock on the same door.
    assert!(
        refused.contains("not allowed") || refused.contains("Only God"),
        "she was not refused: {refused}"
    );

    // And the world is still the one she was in.
    says(&ada.send("look"), "Limbo");
    server.stop();
}

#[test]
fn restart_takes_no_arguments() {
    // It replaces the whole world; there is nothing to point it at, and a
    // silently ignored argument would invite somebody to believe otherwise.
    let server = Server::start("restart-args");
    let mut god = server.as_god();
    let refused = god.send("@restart now");
    assert!(refused.contains("takes nothing"), "{refused}");
    says(&god.send("look"), "Limbo");
    server.stop();
}
