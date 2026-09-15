//! Manual check 1 from the plan, made automatic: connect by telnet, dig a room,
//! walk into it, look around, and speak.

mod harness;

use std::time::Duration;
use harness::{Server, says};

#[test]
fn a_person_can_connect_dig_walk_and_speak() {
    let server = Server::start("playing");
    let mut god = server.telnet();

    // The banner arrives on its own. A person cannot know what to type before
    // seeing it, which is why silence has to mean telnet.
    let banner = god.banner();
    says(&banner, "Test GOM");
    says(&banner, "connect");

    let arrival = god.send_slow(&format!("connect God {}", harness::GOD_PASSWORD));
    says(&arrival, "Limbo");

    says(&god.send("@dig Observatory = north"), "Observatory");
    says(&god.send("north"), "Observatory");
    says(&god.send("@describe here = A dome full of brass."), "Described.");

    let here = god.send("look");
    says(&here, "Observatory");
    says(&here, "A dome full of brass.");

    // The cardinal exit back was made by the same dig, unasked.
    says(&god.send("south"), "Limbo");
}

#[test]
fn two_people_in_one_room_hear_and_see_each_other() {
    let server = Server::start("two-people");

    let mut god = server.as_god();
    god.send("@dig Parlour = north");

    // A second character, made at the login screen the way a newcomer would.
    let mut ada = server.telnet();
    ada.banner();
    says(&ada.send_slow("create Ada swordfish99"), "Limbo");

    // God walks out; Ada should be told.
    let saw_leave = {
        god.send_only("north");
        ada.read()
    };
    says(&saw_leave, "God");

    // Ada follows, and God should be told.
    let saw_arrive = {
        ada.send_only("north");
        god.read()
    };
    says(&saw_arrive, "Ada");

    // Now both are in the Parlour and speech crosses between them.
    let heard = {
        god.send_only("say the kettle is on");
        ada.read()
    };
    says(&heard, "the kettle is on");
    says(&heard, "God");

    let heard_back = {
        ada.send_only("say I will fetch the cups");
        god.read()
    };
    says(&heard_back, "I will fetch the cups");
    says(&heard_back, "Ada");

    // And each sees the other listed in the room.
    says(&god.send("look"), "Ada");
    says(&ada.send("look"), "God");
}


#[test]
fn a_second_window_reconnects_and_who_lists_both() {
    // Two real connections for one character, over real sockets: the room is
    // told which of the four things happened, and `who` shows the character
    // twice because they are in two places.
    let server = Server::start("two-windows");
    let mut watcher = server.as_god();

    let mut first = server.telnet();
    first.banner();
    first.send_slow("create Ada swordfish99");
    says(&watcher.read(), "Ada has connected.");

    let mut second = server.telnet();
    second.banner();
    second.send_slow("connect Ada swordfish99");
    says(&watcher.read(), "Ada has reconnected.");

    // Both connections, and the character named once per connection. The
    // count on the last line is of connections too, the way TinyMUSH counts
    // descriptors: God and Ada's two windows are three.
    let listed = watcher.send("who");
    assert_eq!(listed.matches("Ada").count(), 2, "{listed}");
    assert!(
        listed.contains("3 Players logged in, 3 record, no maximum."),
        "{listed}"
    );
    // And God is asking, so it is the wizard's list: the room each connection
    // is standing in, how much it has typed, and where it came from.
    assert!(
        listed.contains("Player Name        On For Idle   Room    Cmds   Host"),
        "God was given the ordinary list:\n{listed}"
    );
    assert!(
        listed.lines().filter(|l| l.starts_with("Ada")).all(|l| l.contains('#')),
        "no room against a row:\n{listed}"
    );

    // Closing one is not leaving. Dropped rather than told to quit, because
    // that is what a window closing actually is — and because the world had
    // output queued to this connection, which makes the close a reset rather
    // than a polite goodbye. That is the ordinary case, not the exotic one.
    drop(first);
    let partial = watcher.read_for(Duration::from_secs(10));
    says(&partial, "Ada has partially disconnected.");

    // Closing the last one is.
    second.send_only("quit");
    let gone = watcher.read_for(Duration::from_secs(5));
    says(&gone, "Ada has disconnected.");
    assert!(!gone.contains("partially"), "{gone}");

    let after = watcher.send("who");
    assert!(!after.contains("Ada"), "she is still listed:\n{after}");
    server.stop();
}


#[test]
fn a_connection_reset_is_not_a_ghost_in_who() {
    // The sharp version of the test below. A client that goes away while the
    // world still has output queued to it produces a *reset*, not a polite
    // close — and the read used to propagate that error out of the connection
    // task, jumping clean over the cleanup. The world was never told, and the
    // character stayed in `who` for ever: a ghost that `@boot` could not shift,
    // because booting closes a connection and this one was already gone.
    let server = Server::start("reset-ghost");
    let mut watcher = server.as_god();

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    says(&watcher.read(), "Ada has connected.");

    // Give the world something to say to her that she will not read, so the
    // close is a reset rather than a clean end.
    watcher.send("say hello there");
    drop(ada);

    let heard = watcher.read_for(Duration::from_secs(10));
    assert!(
        heard.contains("Ada has disconnected."),
        "the world never noticed:\n{heard}"
    );
    let listed = watcher.send("who");
    assert!(!listed.contains("Ada"), "she is a ghost in who:\n{listed}");
    server.stop();
}

#[test]
fn a_closed_socket_is_noticed_by_the_server() {
    // Not about wording: does the world find out at all when a client simply
    // goes away without saying anything? That is what a browser tab closing
    // looks like, and it is the ordinary case rather than the exotic one.
    let server = Server::start("closed-socket");
    let mut watcher = server.as_god();

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    says(&watcher.read(), "Ada has connected.");
    assert!(watcher.send("who").contains("Ada"));

    drop(ada);
    let heard = watcher.read_for(Duration::from_secs(10));
    assert!(
        heard.contains("disconnected"),
        "the world never noticed the socket close:\n{heard}"
    );
    server.stop();
}


#[test]
fn a_sleeper_leaves_the_room_but_not_the_world() {
    // Somebody nobody is connected to is not in the room: `look` does not list
    // them. Their body is still there, though, and examining the room says so
    // — which is the exception that makes the rule safe, because whoever owns
    // a place has to be able to see what is actually in it.
    let server = Server::start("sleepers");
    let mut watcher = server.as_god();

    let mut ada = server.telnet();
    ada.banner();
    ada.send_slow("create Ada swordfish99");
    says(&watcher.read(), "Ada has connected.");
    says(&watcher.send("look"), "Ada");

    ada.send_only("quit");
    let gone = watcher.read_for(Duration::from_secs(10));
    says(&gone, "Ada has disconnected.");

    let looked = watcher.send("look");
    assert!(!looked.contains("Ada"), "a sleeper was listed:\n{looked}");

    // But she has not left the world, and the room can be asked what it holds.
    let held = watcher.send("examine here");
    assert!(
        held.contains("Ada"),
        "examine hid a body that is really there:\n{held}"
    );
    server.stop();
}
