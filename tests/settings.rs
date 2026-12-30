//! Server Settings through the real binary: God changes one with `@config`,
//! it is kept in the database, it reaches the gate at once, and what is read at
//! startup arrives with `@reload` — without anybody being disconnected.

mod harness;

use std::time::{Duration, Instant};

use harness::{Server, does_not_say, says};

#[test]
fn god_changes_a_setting_in_the_game_and_the_server_follows() {
    let server = Server::start("settings");
    let mut god = server.as_god();

    // Listed, with what each is now.
    says(&god.send("@config server"), "server.name = Test GOM");

    // Changed, with a summary of exactly what changed and when it applies.
    let changed = god.send("@config server.name=Renamed Place");
    says(&changed, "Test GOM → Renamed Place");
    says(&changed, "@reload");

    // A bad value is refused, and says why.
    says(&god.send("@config db.snapshot_hour=99"), "from 0 to 23");
    // And what has to stay in the file is not offered.
    says(&god.send("@config server.port=80"), "gom.toml");

    // The login screen is drawn by the world, which reads the name when it
    // starts: @reload brings it in, and God stays connected throughout.
    god.send_slow("@reload");
    assert!(
        server.wait_for_log("the world went down on purpose", Duration::from_secs(45)),
        "no replacement world:\n{}",
        server.log()
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    let banner = loop {
        let mut fresh = server.telnet();
        let banner = fresh.banner();
        if banner.contains("Renamed Place") || Instant::now() > deadline {
            break banner;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    says(&banner, "Renamed Place");
    // Still the same connection, and the setting is still what God made it.
    says(&god.send("@config server.name"), "Renamed Place");
}

#[test]
fn nobody_but_god_may_use_config() {
    let server = Server::start("settings-refused");
    let mut god = server.as_god();
    let mut ada = server.telnet();
    ada.banner();
    says(&ada.send_slow("create Ada correct-horse-ada"), "Limbo");
    // An admin may run every command there is — and still not this one.
    says(&god.send("@assign Ada=admin"), "admin");
    let refused = ada.send("@config server.name=Ada's Place");
    says(&refused, "Only God");
    does_not_say(&refused, "→");
    says(&god.send("@config server.name"), "Test GOM");
}
