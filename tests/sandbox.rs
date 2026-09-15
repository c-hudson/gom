//! Manual check 6 from the plan, made automatic: what a script may not do.
//!
//! `example.invalid` is used throughout. The `.invalid` suffix is reserved and
//! can never resolve, so these tests send nothing anywhere — which is the point
//! twice over, since the interesting distinction is between a request refused
//! before it is made and one that was allowed to be attempted.

mod harness;

use std::time::Duration;

use harness::{Server, Telnet, says};

/// Put a scripted object on the floor of the room.
///
/// Dropping it matters: an event is offered to what is *in the room*, and a
/// newly created object is in its maker's hands.
fn plant(god: &mut Telnet, name: &str, body: &[&str]) {
    god.send(&format!("@create {name}"));
    god.send(&format!("drop {name}"));
    god.send(&format!("@program {name} = on arrive"));
    for line in body {
        god.send(&format!("@program {name} =   {line}"));
    }
    god.send(&format!("@program {name} = end arrive"));
}

/// Step out and back, so everything on the floor sees an arrival.
fn trigger(who: &mut Telnet) {
    who.send("north");
    who.send("south");
}

#[test]
fn a_script_may_not_reach_a_host_its_owner_was_not_given() {
    let server = Server::start("sandbox-net");
    let mut god = server.as_god();
    god.send("@dig Workshop = north");
    plant(&mut god, "Lamp", &["get http \"http://example.invalid/secrets\""]);

    // An ordinary player, and the lamp becomes theirs. A script runs as its
    // owner, not as whoever walked in, so this is what decides the question.
    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    says(&god.send("@chown Lamp = Ada"), "belongs to Ada");

    trigger(&mut ada);

    assert!(
        server.wait_for_log("not allowed to reach example.invalid", Duration::from_secs(10)),
        "the script was not refused\n--- server log ---\n{}",
        server.log()
    );
}

#[test]
fn a_god_owned_script_is_not_stopped_by_the_allowlist() {
    let server = Server::start("sandbox-god-net");
    let mut god = server.as_god();
    god.send("@dig Workshop = north");
    // The announcement comes first, so the test can tell "it ran and was
    // allowed to try" apart from "it never ran at all".
    plant(
        &mut god,
        "Beacon",
        &[
            "say \"reaching out\"",
            "get http \"http://example.invalid/anywhere\"",
        ],
    );

    god.send("north");
    let back = god.send("south");
    says(&back, "reaching out");

    // Nothing answers at a reserved name, so the request goes nowhere. What
    // matters is that it was the far end that stopped it and not the allowlist.
    std::thread::sleep(Duration::from_secs(2));
    let log = server.log();
    assert!(
        !log.contains("not allowed to reach"),
        "God's own object was refused by the allowlist:\n{log}"
    );
}

#[test]
fn the_language_offers_no_way_to_touch_the_machine() {
    let server = Server::start("sandbox-os");
    let mut god = server.as_god();
    god.send("@dig Workshop = north");

    // Plausible guesses at a filesystem, process or environment verb. The
    // language has no reserved words, so each of these parses perfectly well —
    // it is the absence of the verb that stops it, and that is worth asserting
    // rather than assuming. Each gets its own object: two things sharing a name
    // would leave the test editing one and triggering the other.
    let attempts = [
        ("Prybar", "open file \"/etc/passwd\"", "open"),
        ("Crowbar", "read \"/etc/passwd\"", "read"),
        ("Jemmy", "run \"/bin/sh\"", "run"),
        ("Chisel", "shell \"id\"", "shell"),
        ("Auger", "exec \"/bin/sh\"", "exec"),
        ("Gouge", "get env \"HOME\"", "env"),
    ];
    for (name, line, _) in attempts {
        plant(&mut god, name, &[line]);
    }

    // One arrival offers the event to every one of them at once.
    trigger(&mut god);

    for (name, line, verb) in attempts {
        let wanted = format!("I do not know how to \\\"{verb}\\\"");
        assert!(
            server.wait_for_log(&wanted, Duration::from_secs(10)),
            "{name} ran `{line}` without being stopped at {verb:?}\n\
             --- server log ---\n{}",
            server.log()
        );
    }

    // Not every guess even gets as far as running. This one is refused by the
    // parser, which is a stronger refusal than an unknown verb and worth
    // showing separately rather than folding into the same assertion.
    plant(
        &mut god,
        "Bodkin",
        &["put the contents of file \"/etc/passwd\" into it"],
    );
    trigger(&mut god);
    assert!(
        server.wait_for_log("a script will not compile", Duration::from_secs(10)),
        "the parser accepted a line that reads a file\n--- server log ---\n{}",
        server.log()
    );
}

#[test]
fn a_guest_may_only_talk_and_move() {
    let server = Server::start("guest");
    let mut god = server.as_god();
    god.send("@dig Corridor = north");

    let mut guest = server.telnet();
    guest.banner();
    guest.send_slow("create Wanderer swordfish99");
    // Two commands, because a new character already holds `player` and
    // `@assign` adds rather than replaces. Making somebody a guest is taking
    // away what they hold and giving them the one profile — which is what it
    // always was, said out loud now instead of happening as a side effect.
    says(&god.send("@deassign Wanderer = player"), "Wanderer");
    says(&god.send("@assign Wanderer = guest"), "guest");

    // Talking and moving: the two things a guest is for.
    says(&guest.send("say hello"), "hello");
    says(&guest.send("north"), "Corridor");

    // Everything else is refused, and refused by the permission system rather
    // than by the command turning out not to exist.
    for forbidden in ["@dig Vault = east", "@create Crowbar", "@destroy here"] {
        let reply = guest.send(forbidden);
        harness::does_not_say(&reply, "I do not know");
        says(&reply, "not allowed");
    }
}
