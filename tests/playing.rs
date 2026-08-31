//! Manual check 1 from the plan, made automatic: connect by telnet, dig a room,
//! walk into it, look around, and speak.

mod harness;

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
