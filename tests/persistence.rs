//! Manual check 5 from the plan, made automatic.
//!
//! Three different ways of losing a server, and what should survive each:
//! a polite shutdown, a power cut, and an operator who wants a past moment back.

mod harness;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use harness::{Options, Scratch, Server, says};

/// Wait for the periodic flush to have written a change file.
fn wait_for_a_change_file(dir: &Path) -> bool {
    let journal = dir.join("journal");
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if std::fs::read_dir(&journal)
            .map(|entries| {
                entries
                    .flatten()
                    .any(|e| e.path().extension().is_some_and(|x| x == "gomj"))
            })
            .unwrap_or(false)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn a_polite_shutdown_loses_nothing() {
    let scratch = Scratch::new("clean-restart");

    let first = Server::start_with(
        "clean-restart",
        Options {
            data_dir: Some(scratch.path.clone()),
            ..Options::default()
        },
    );
    {
        let mut god = first.as_god();
        god.send("@dig Observatory = north");
        god.send("north");
        god.send("@describe here = A dome full of brass.");
        god.send("@create Telescope");
        god.send("@describe Telescope = Brass and very long.");
    }
    first.stop();

    // A new process, a new port, the same data.
    let second = Server::start_with(
        "clean-restart",
        Options {
            data_dir: Some(scratch.path.clone()),
            ..Options::default()
        },
    );
    let mut god = second.as_god();
    // Even where God was standing survived.
    let here = god.send("look");
    says(&here, "Observatory");
    says(&here, "A dome full of brass.");
    says(&god.send("look Telescope"), "Brass and very long.");
    says(&god.send("south"), "Limbo");
    second.stop();
}

#[test]
fn a_power_cut_loses_only_what_had_not_been_written_yet() {
    let scratch = Scratch::new("crash");

    let first = Server::start_with(
        "crash",
        Options {
            data_dir: Some(scratch.path.clone()),
            journal_flush_secs: 1,
            ..Options::default()
        },
    );
    {
        let mut god = first.as_god();
        god.send("@create Lantern");
        god.send("@describe Lantern = It is still lit.");
    }
    assert!(
        wait_for_a_change_file(&scratch.path),
        "no change file was ever written\n{}",
        first.log()
    );
    // One more flush interval. The first file to appear holds only whatever
    // had happened by then, so without this the test would be asserting that
    // changes survive before they were ever written down — which is not the
    // promise. The promise is that a flushed change survives a power cut.
    std::thread::sleep(Duration::from_millis(1600));
    // No SIGTERM, no snapshot, no final flush: the process simply stops.
    first.kill_hard();

    let second = Server::start_with(
        "crash",
        Options {
            data_dir: Some(scratch.path.clone()),
            ..Options::default()
        },
    );
    let mut god = second.as_god();
    says(&god.send("look Lantern"), "It is still lit.");
    second.stop();
}

#[test]
fn the_world_can_be_wound_back_to_a_past_moment() {
    use time::format_description::well_known::Rfc3339;

    let scratch = Scratch::new("rewind");

    let server = Server::start_with(
        "rewind",
        Options {
            data_dir: Some(scratch.path.clone()),
            journal_flush_secs: 1,
            ..Options::default()
        },
    );
    {
        let mut god = server.as_god();
        god.send("@create Lantern");

        // A moment that sits between the two objects. The gap either side is
        // wider than the timestamp's resolution, so there is no ambiguity
        // about which side of it each change falls.
        std::thread::sleep(Duration::from_millis(1500));
        let moment = time::OffsetDateTime::now_utc()
            .format(&Rfc3339)
            .expect("formatting the moment");
        std::thread::sleep(Duration::from_millis(1500));

        god.send("@create Kettle");
        std::thread::sleep(Duration::from_millis(300));

        // Stop cleanly so every change is on disk before winding back.
        drop(god);
        server.stop();

        let rewound = Scratch::new("rewound");
        let output = Command::new(env!("CARGO_BIN_EXE_gom"))
            .args(["restore", "-c"])
            .arg(scratch.path.join("gom.toml"))
            .args(["--to", &moment, "--out"])
            .arg(&rewound.path)
            .output()
            .expect("running gom restore");
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "restore failed: {said}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        says(&said, "Written to");

        // The proof is not in the report but in the world it wrote: boot it.
        let past = Server::start_with(
            "rewound",
            Options {
                data_dir: Some(rewound.path.clone()),
                ..Options::default()
            },
        );
        let mut god = past.as_god();
        says(&god.send("look Lantern"), "Lantern");
        // "You see no ..." names the thing it cannot find, so absence has to be
        // asserted on the refusal, not on the word.
        says(&god.send("look Kettle"), "You see no");
        past.stop();

        // And winding back did not touch the live database, which still has both.
        let live = Server::start_with(
            "rewind",
            Options {
                data_dir: Some(scratch.path.clone()),
                ..Options::default()
            },
        );
        let mut god = live.as_god();
        says(&god.send("look Kettle"), "Kettle");
        live.stop();
    }
}
