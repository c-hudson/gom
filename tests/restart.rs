//! Replacing the world while people are connected.
//!
//! The claim this whole phase exists to make: `@reload` loads a new binary,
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

/// Wait for a *replacement* world, then keep typing until it answers.
///
/// The log check is not decoration. Without it this waited only for `look` to
/// say "Limbo" — which the world being replaced answers perfectly well, for the
/// moment between `@reload` and its own exit. Every test here passed that way
/// while the restart was in fact deadlocked and no second world ever started.
/// A test that a restart happened has to look at something only a second world
/// could have produced.
fn wait_for_world(server: &Server, telnet: &mut Telnet, wanted: &str) -> String {
    assert!(
        server.wait_for_log("the world went down on purpose", Duration::from_secs(45)),
        "no replacement world was ever started:\n{}",
        server.log()
    );

    // A save, a process exit, a spawn, a world boot and a handshake. Polling
    // rather than sleeping a fixed time: the number that is long enough on this
    // machine is not the number that is long enough on a loaded one.
    // Everything read along the way, not only the last of it: a caller may be
    // looking for something the world said while this was polling, and each
    // `look` consumes whatever had arrived.
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut seen = String::new();
    while Instant::now() < deadline {
        seen.push_str(&telnet.send_slow("look"));
        if seen.contains(wanted) {
            return seen;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    panic!("the world never came back; saw:\n{seen}");
}

#[test]
fn a_restart_keeps_the_connection_it_was_asked_on() {
    // The whole claim, on one socket: the same TCP connection that ran
    // `@reload` is still usable afterwards, and the world on the other end of
    // it is a different process that knows who is on it.
    let server = Server::start("restart");
    let mut god = server.as_god();

    // Something to remember. Dug before the restart, looked for after it.
    god.send("@dig Vault = north");
    says(&god.send("look"), "Limbo");

    let asked = god.send_slow("@reload");
    assert!(
        asked.contains("Saving") || asked.contains("replaced"),
        "@reload said nothing useful: {asked}"
    );

    // The same `god` — the same socket — after the world underneath it has
    // been thrown away and built again.
    let back = wait_for_world(&server, &mut god, "Limbo");
    assert!(back.contains("Limbo"), "{back}");

    // It is not a fresh login prompt: this connection is still God's, and the
    // new world was told so rather than working it out.
    let who = god.send_slow("who");
    assert!(who.contains("God"), "the connection lost its character:\n{who}");

    // And the world that came back is the one that was saved.
    says(&god.send_slow("north"), "Vault");
    server.stop();
}

/// `kill -<signal> <pid>`, from the test.
fn signal(pid: u32, which: &str) {
    let status = std::process::Command::new("kill")
        .args([which, &pid.to_string()])
        .status()
        .expect("running kill");
    assert!(status.success(), "kill {which} {pid} failed");
}

/// The world's process id: the gate's one child called gom.
fn world_pid(server: &Server) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let listed = std::process::Command::new("pgrep")
            .args(["-P", &server.pid().to_string()])
            .output()
            .expect("running pgrep");
        if let Some(pid) = String::from_utf8_lossy(&listed.stdout)
            .lines()
            .find_map(|l| l.trim().parse::<u32>().ok())
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!("the gate has no world process");
}

#[test]
fn a_hangup_to_the_gate_replaces_the_world_without_dropping_anybody() {
    // `kill -HUP` is `@reload` from outside: the same socket is still God's
    // afterwards, and the world on the other end is a new process.
    let server = Server::start("hangup-gate");
    let mut god = server.as_god();
    god.send("@dig Vault = north");
    says(&god.send("look"), "Limbo");

    signal(server.pid(), "-HUP");
    assert!(
        server.wait_for_log("asked the world to replace itself", Duration::from_secs(20)),
        "the gate did not pass the signal on:\n{}",
        server.log()
    );
    let back = wait_for_world(&server, &mut god, "Limbo");
    assert!(back.contains("Limbo"), "{back}");
    assert!(
        server.log().contains("re-read the certificate on SIGHUP")
            || server.log().contains("could not re-read the certificate"),
        "the certificate was not looked at:\n{}",
        server.log()
    );
    let who = god.send_slow("who");
    assert!(who.contains("God"), "the connection lost its character:\n{who}");
    says(&god.send_slow("north"), "Vault");
    server.stop();
}

#[test]
fn a_hangup_to_the_world_itself_is_a_reload_and_not_a_death() {
    // `pkill -HUP gom` reaches the world as well as the gate. Without a
    // handler the default action would end the world mid-journal and the gate
    // would count a crash; with one it is the same orderly replacement.
    let server = Server::start("hangup-world");
    let mut god = server.as_god();
    god.send("@dig Vault = north");
    let world = world_pid(&server);
    assert_ne!(world, server.pid());

    signal(world, "-HUP");
    let back = wait_for_world(&server, &mut god, "Limbo");
    assert!(back.contains("Limbo"), "{back}");
    assert!(
        !server.log().contains("the world stopped unexpectedly"),
        "the signal was taken for a crash:\n{}",
        server.log()
    );
    assert_ne!(world_pid(&server), world, "the same world is still running");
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
    god.send_slow("@reload");
    wait_for_world(&server, &mut god, "Limbo");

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
    god.send_slow("@reload");

    // Immediately, without waiting for the world: the page still answers.
    let page = request(
        server.port,
        "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(page.contains("200 OK"), "{}", page.lines().next().unwrap_or(""));
    assert!(page.contains("action=\"/login\""), "not the login page");

    wait_for_world(&server, &mut god, "Limbo");
    server.stop();
}

#[test]
fn what_the_server_is_made_of_is_answered_even_while_the_world_is_away() {
    // The whole use of `/version` is the moment after a restart, when a page
    // wants to know whether the code it is running is still the code on disk.
    // That is precisely the moment the world may not be there — so the gate
    // answers it alone, and a route that needed the world would be silent at
    // exactly the moment it is asked.
    let server = Server::start("restart-version");
    let mut god = server.as_god();

    let ask = |port| {
        request(
            port,
            "GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
    };

    let before = ask(server.port);
    assert!(before.contains("200 OK"), "{}", before.lines().next().unwrap_or(""));
    for part in ["\"world\"", "\"page\"", "\"app\"", "\"css\""] {
        assert!(before.contains(part), "no {part} in:\n{before}");
    }
    // A cached answer to "what is running now" is a wrong answer.
    assert!(
        before.to_lowercase().contains("no-store"),
        "the answer may be cached:\n{before}"
    );

    god.send_slow("@reload");
    let during = ask(server.port);
    assert!(
        during.contains("200 OK"),
        "the version went away with the world: {}",
        during.lines().next().unwrap_or("")
    );

    wait_for_world(&server, &mut god, "Limbo");

    // The files did not change, so the page half must not have either: a
    // version that moved on its own would prompt every open tab to reload
    // after every restart, which is the thing this exists to avoid.
    let after = ask(server.port);
    // Everything from `"page"` on: the files, without the world's own build,
    // which is expected to change and is not what a browser reloads for.
    let files = |reply: &str| {
        reply
            .split("\"page\"")
            .nth(1)
            .unwrap_or_else(|| panic!("no page version in:\n{reply}"))
            .to_string()
    };
    assert_eq!(
        files(&before),
        files(&after),
        "the page reported a new version after a restart that changed no file"
    );
    server.stop();
}

#[test]
fn what_the_server_is_made_of_names_the_gate_as_well_as_the_world() {
    // The gate's build crossed in the handshake from the very first version of
    // the split, and was dropped on arrival. So the half that cannot be
    // replaced without disconnecting everybody was also the half nothing could
    // report — and a gate left behind by a rebuild showed up only as a control
    // that quietly did not work.
    let server = Server::start("restart-bothbuilds");
    let reply = request(
        server.port,
        "GET /version HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    );
    assert!(reply.contains("200 OK"), "{}", reply.lines().next().unwrap_or(""));
    for part in ["\"gate\"", "\"stale\""] {
        assert!(reply.contains(part), "no {part} in:\n{reply}");
    }

    // Both halves come out of one binary, so a server nobody has rebuilt under
    // reports the same build twice — and reports itself current. The false
    // alarm is the failure that matters here: a notice that is always showing
    // is one nobody reads on the day it is true.
    assert!(
        reply.contains("\"stale\":false"),
        "a freshly started server says it is out of date:\n{reply}"
    );
    let build = |key: &str| {
        reply
            .split(&format!("\"{key}\":\""))
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("no {key} in:\n{reply}"))
            .to_string()
    };
    assert_eq!(
        build("gate"),
        build("world"),
        "two halves of one binary reported different builds"
    );
    server.stop();
}

#[test]
fn a_restart_says_which_half_it_is_not_replacing() {
    // Somebody who rebuilds and types `@reload` has done the whole of what
    // they can do from inside, and there is no way to tell from in here that
    // half the server is still the old one. It used to take three goes and an
    // error message that named the wrong cure. Now it is said up front — but
    // only when it is true, which on a server nobody has rebuilt under it is
    // not.
    let server = Server::start("restart-whichhalf");
    let mut god = server.as_god();
    let said = god.send_slow("@reload");
    assert!(
        !said.contains("does not replace it"),
        "it warned about a gate that is running the same binary:\n{said}"
    );
    wait_for_world(&server, &mut god, "Limbo");
    server.stop();
}

#[test]
fn a_path_the_gate_never_heard_of_is_answered_by_the_world() {
    // The other half of what this phase is for. Every route on this server is
    // compiled into the gate, which holds every open socket and therefore
    // cannot be replaced while anybody is connected — so each one cost a full
    // restart to add. A path that matches no route and no file is now offered
    // to the world first, which puts a new endpoint in the half `@reload`
    // replaces.
    let server = Server::start("restart-worldroute");
    let cookie = cookie_for(&server, "God", harness::GOD_PASSWORD);

    let ask = |extra: &str| {
        request(
            server.port,
            &format!(
                "GET /api/world HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{extra}\r\n"
            ),
        )
    };

    let reply = ask(&format!("Cookie: {cookie}\r\n"));
    assert!(reply.contains("200 OK"), "{}", reply.lines().next().unwrap_or(""));
    assert!(reply.contains("\"build\""), "no build in:\n{reply}");
    assert!(reply.contains("\"players\""), "no headcount in:\n{reply}");

    // Who is asking comes from the cookie the gate alone can see. A request
    // cannot claim to be somebody — and a stranger is told nothing is there
    // rather than that something is and they may not have it.
    let stranger = ask("");
    assert!(
        stranger.contains("404"),
        "a stranger was served it: {}",
        stranger.lines().next().unwrap_or("")
    );

    // And a path nobody claims still reads exactly as it always did, so a
    // mistyped URL does not start looking like a route that exists.
    let missing = request(
        server.port,
        &format!(
            "GET /no/such/thing HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Cookie: {cookie}\r\n\r\n"
        ),
    );
    assert!(
        missing.contains("404"),
        "{}",
        missing.lines().next().unwrap_or("")
    );
    server.stop();
}

#[test]
fn only_god_may_reload() {
    let server = Server::start("restart-permission");
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    let refused = ada.send("@reload");
    // Two layers refuse, and the outer one answers first: `@reload` is on no
    // profile's command list, so a player is stopped before the command runs
    // at all. `only_god` inside it is the second lock on the same door.
    assert!(
        refused.contains("not allowed") || refused.contains("Only God"),
        "she was not refused: {refused}"
    );
    // Refused, and told so — not "I do not understand", which is what a word
    // that is not a command gets and would send somebody hunting for a typo.
    assert!(
        !refused.contains("not something") && !refused.contains("understand"),
        "a real command was reported as nonsense: {refused}"
    );

    // And the world is still the one she was in.
    says(&ada.send("look"), "Limbo");
    server.stop();
}

#[test]
fn reloading_takes_no_arguments() {
    // It replaces the whole world; there is nothing to point it at, and a
    // silently ignored argument would invite somebody to believe otherwise.
    let server = Server::start("restart-args");
    let mut god = server.as_god();
    let refused = god.send("@reload now");
    assert!(refused.contains("takes nothing"), "{refused}");
    says(&god.send("look"), "Limbo");
    server.stop();
}


#[test]
fn reloading_re_reads_the_certificate_and_replaces_the_world() {
    // One command, where there were two. `@reload` took the certificate and
    // `@restart` took the world — but replacing the world already re-read the
    // certificate on its way past, so one was a strict subset of the other and
    // anybody who wanted both had to know which order to type them in.
    //
    // The interesting part of the certificate half is that it is not in the
    // process the command runs in — it belongs to the gate — so that answer
    // comes back from somewhere else, a moment later, on this same connection.
    let server = Server::start_with(
        "reload",
        harness::Options {
            tls: true,
            ..harness::Options::default()
        },
    );
    let mut god = server.as_god();
    let heard = ask_to_reload(&mut god);
    assert!(
        heard.contains("Re-read the certificate"),
        "the certificate was not re-read:\n{heard}"
    );

    // And the world went too, which is the half that used to need a second
    // command. Waited for rather than assumed: `look` answers perfectly well
    // from a world that is on its way out, which is how a whole suite of these
    // once passed while no replacement was starting at all.
    let back = wait_for_world(&server, &mut god, "Limbo");
    says(&back, "Limbo");
    server.stop();
}

#[test]
fn re_reading_says_so_when_there_is_no_certificate_to_re_read() {
    // TLS off. An operator who has just renewed something and typed this wants
    // to be told it did nothing, rather than left believing it worked.
    let server = Server::start("reload-no-tls");
    let mut god = server.as_god();
    let heard = ask_to_reload(&mut god);
    assert!(
        heard.contains("Could not") && heard.contains("turned off"),
        "it claimed to have done something:\n{heard}"
    );
    // The other half of the command still happened. Waited for, so this does
    // not leave a world being started as the server is being torn down.
    wait_for_world(&server, &mut god, "Limbo");
    server.stop();
}

#[test]
fn a_build_that_will_not_start_still_gets_the_certificate_re_read() {
    // The awkward corner of putting two commands together. Replacing the world
    // is refused when the binary that would replace it does not start — which
    // is right, and used to be the end of it, because re-reading a certificate
    // was a different command.
    //
    // Now it is not, and somebody whose build is broken and whose certificate
    // has expired needs the half that still works. So the refusal is of the
    // world half only, and it says which half it did.
    let server = Server::start_with(
        "reload-broken",
        harness::Options {
            tls: true,
            ..harness::Options::default()
        },
    );
    let mut god = server.as_god();

    // The running world holds its configuration in memory; `--check` re-reads
    // it from disk. So breaking the file makes the replacement refuse to start
    // without touching the server that is already up — which is exactly the
    // shape of a bad deploy, and far easier to arrange than a bad binary.
    std::fs::write(server.data_dir.join("gom.toml"), "this is not toml [[[\n")
        .expect("breaking the configuration");

    let heard = ask_to_reload(&mut god);
    assert!(
        heard.contains("Not replacing the world"),
        "it tried to load a world that will not start:\n{heard}"
    );
    assert!(
        heard.contains("Re-read the certificate"),
        "the half that still works did not happen:\n{heard}"
    );
    // And the world nobody could replace is still the one answering.
    says(&god.send("look"), "Limbo");
    server.stop();
}

/// Ask, and wait for the answer that comes back from the other process.
fn ask_to_reload(god: &mut Telnet) -> String {
    let mut heard = god.send_slow("@reload");
    assert!(heard.contains("Asking"), "{heard}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && !heard.contains("certificate:") && !heard.contains("Re-read")
    {
        heard.push_str(&god.read_for(Duration::from_millis(400)));
    }
    heard
}


#[test]
fn a_restart_re_reads_the_certificate_too() {
    // A restart re-reads everything else that comes off disk, because the
    // world is a new process reading it afresh. The certificate is not — it
    // lives in the gate, and the gate is the half that is *not* replaced — so
    // it would be the one exception unless the gate re-reads it on purpose.
    //
    // Proved through the log rather than through TLS itself: what matters is
    // that the file is read again at that moment, and a test that negotiated
    // two handshakes to compare certificates would be testing rustls.
    let server = Server::start_with(
        "restart-certs",
        harness::Options {
            tls: true,
            ..harness::Options::default()
        },
    );
    let mut god = server.as_god();
    says(&god.send("look"), "Limbo");

    god.send_slow("@reload");
    wait_for_world(&server, &mut god, "Limbo");

    assert!(
        server.wait_for_log("re-read the certificate", Duration::from_secs(20)),
        "the certificate was not re-read on restart:\n{}",
        server.log()
    );
    server.stop();
}


#[test]
fn an_old_worlds_player_gains_the_commands_the_server_has_added() {
    // The bug reported from a live world: an ordinary player was told "You are
    // not allowed to upload pictures" because their `player` profile predated
    // uploads existing. Seeding only ever *creates* a profile, so an older copy
    // kept the command list it was written with for ever.
    //
    // Driven through a real restart, because the upgrade runs when a world is
    // loaded — and loading is the path a live database takes and a fresh test
    // world never does.
    let server = Server::start("profile-upgrade");
    let mut god = server.as_god();

    // Put the player profile back the way an older server left it: everything
    // it has now, minus the command that was added later.
    let shown = god.send("@profile player");
    assert!(shown.contains("@upload"), "the profile has no @upload to remove:\n{shown}");
    god.send("@profile player/commands=look say @create @set");
    assert!(
        !god.send("@profile player").contains("@upload"),
        "the profile was not put back"
    );

    god.send_slow("@reload");
    wait_for_world(&server, &mut god, "Limbo");

    let after = god.send_slow("@profile player");
    assert!(
        after.contains("@upload"),
        "an old world's player still cannot upload:\n{after}"
    );
    // And what was there before the upgrade is still there: it adds, it does
    // not prune back to the shipped list.
    assert!(after.contains("look") && after.contains("say"), "{after}");

    server.stop();
}


#[test]
fn a_restart_says_when_it_has_finished_and_what_it_loaded() {
    // "The world is restarting" is a promise; "the world is back, running
    // this" is an observation, and only the second tells somebody whether the
    // thing they built is the thing now running. The answer can only come from
    // the world that replaced the one they asked — which has never heard of
    // them — so the gate remembers across the gap.
    let server = Server::start("restart-feedback");
    let mut god = server.as_god();

    // Everything from the command onwards. `send_slow` reads for ten seconds
    // and a restart takes about one, so the answer usually arrives inside this
    // very reply — which is the point, but it means a test that started
    // listening afterwards would miss it.
    let mut heard = god.send_slow("@reload");
    assert!(heard.contains("Running"), "it did not say what is running: {heard}");
    assert!(heard.contains("built"), "{heard}");

    heard.push_str(&wait_for_world(&server, &mut god, "Limbo"));

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline && !heard.contains("The world is back") {
        heard.push_str(&god.read_for(Duration::from_millis(400)));
    }
    assert!(
        heard.contains("The world is back"),
        "nobody said it had finished:\n{heard}"
    );
    // Nothing was rebuilt between the two, so it should say so rather than
    // implying something new was loaded.
    assert!(
        heard.contains("the same build as before"),
        "it claimed to have loaded something new:\n{heard}"
    );
    server.stop();
}

#[test]
fn a_browser_is_redrawn_by_the_world_that_replaces_the_one_it_was_talking_to() {
    // Everything a reconnected page is looking at came from a world that no
    // longer exists. Without a redraw it keeps showing it — people who were
    // connected to the old world stay on screen for ever.
    let server = Server::start("restart-redraw");
    let mut god = server.as_god();
    god.send("@dig Cellar = down");
    god.send_slow("@reload");
    wait_for_world(&server, &mut god, "Limbo");

    // A telnet client is not a browser, but the same path carries both: what
    // matters is that the new world pushed rather than waiting to be asked.
    assert!(
        server.wait_for_log("handing the connections over", Duration::from_secs(30)),
        "the connections were never handed over:\n{}",
        server.log()
    );
    server.stop();
}


#[test]
fn colour_keeps_working_while_the_world_is_away() {
    // The reason the lexer is served by the gate. It is pure — text in,
    // tokens out — so it needs no world, and an editor that stopped colouring
    // every time somebody restarted would be an editor you could not trust to
    // stay still.
    let server = Server::start("tokenise");

    let coloured = |port| {
        let source = "put 1 into count";
        request(
            port,
            &format!(
                "POST /tokenise HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
                 Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
                source.len(),
                source
            ),
        )
    };

    let before = coloured(server.port);
    assert!(before.contains("200 OK"), "{}", before.lines().next().unwrap_or(""));
    assert!(before.contains("\"spans\""), "{before}");
    assert!(before.contains("\"word\""), "no words were found:\n{before}");

    // Take the world away and ask again.
    let mut god = server.as_god();
    god.send_slow("@reload");

    let during = coloured(server.port);
    assert!(
        during.contains("200 OK") && during.contains("\"spans\""),
        "colour stopped when the world did:\n{during}"
    );

    wait_for_world(&server, &mut god, "Limbo");
    server.stop();
}

#[test]
fn half_written_source_is_coloured_rather_than_refused() {
    // The ordinary state of a script somebody is typing. Refusing to answer
    // would make the colours flicker away on every unclosed quote.
    let server = Server::start("tokenise-partial");
    let source = "tell the actor \"unfinished";
    let reply = request(
        server.port,
        &format!(
            "POST /tokenise HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
            source.len(),
            source
        ),
    );
    assert!(reply.contains("200 OK"), "{}", reply.lines().next().unwrap_or(""));
    assert!(reply.contains("\"stopped\""), "it did not say where: {reply}");
    server.stop();
}


#[test]
fn a_broken_script_is_told_which_line_broke() {
    // The compiler already knew; the editor used to make you count. Answered
    // by the gate along with the colours, so it costs no extra round trip and
    // keeps working while the world is away.
    let server = Server::start("tokenise-fault");
    let source = "on double_click\n  repeat with i = 1 to\nend double_click\n";
    let reply = request(
        server.port,
        &format!(
            "POST /tokenise HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
            source.len(),
            source
        ),
    );
    assert!(reply.contains("200 OK"), "{}", reply.lines().next().unwrap_or(""));
    assert!(reply.contains("\"fault\""), "no fault reported:\n{reply}");
    assert!(reply.contains("\"line\":2"), "the wrong line:\n{reply}");
    server.stop();
}

#[test]
fn a_script_that_compiles_is_not_marked_as_broken() {
    let server = Server::start("tokenise-clean");
    let source = "on double_click\n  tell the actor \"hello\"\nend double_click\n";
    let reply = request(
        server.port,
        &format!(
            "POST /tokenise HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
            source.len(),
            source
        ),
    );
    assert!(reply.contains("\"spans\""), "{reply}");
    assert!(!reply.contains("\"fault\""), "a good script was marked bad:\n{reply}");
    server.stop();
}
