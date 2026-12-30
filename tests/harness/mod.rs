//! Starting, driving and stopping a real `gom` server.
//!
//! The unit tests reach into the modules directly, which is the right way to
//! test a rule but the wrong way to test a claim like "one port serves four
//! protocols" — that claim is only true of the assembled binary listening on a
//! real socket. So everything here goes through the process boundary: the tests
//! spawn `gom`, talk to it the way a person or a browser would, and never link
//! against its internals.

#![allow(dead_code)] // each test file uses a different part of the harness

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// God's password for every test server. Passed by environment, never on the
/// command line, exactly as an operator would.
pub const GOD_PASSWORD: &str = "correct-horse-battery";

/// A directory that deletes itself, so a full run leaves no debris behind.
/// Kept when `GOM_KEEP_TEST_DIRS` is set, which is how you read the server log
/// after a failure.
pub struct Scratch {
    pub path: PathBuf,
    keep: bool,
}

impl Scratch {
    pub fn new(label: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = format!(
            "gom-test-{}-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        );
        let path = std::env::temp_dir().join(unique);
        fs::create_dir_all(&path).expect("creating a scratch directory");
        Self {
            path,
            keep: std::env::var_os("GOM_KEEP_TEST_DIRS").is_some(),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if self.keep {
            eprintln!("kept: {}", self.path.display());
        } else {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Wait for the server to say which port it actually bound.
///
/// It is told to bind port 0 and report back, rather than being handed a port
/// found by binding and releasing one here. That older way had a gap between
/// the release and the server's bind, and with a dozen suites starting servers
/// at once the gap is contended: two would be handed the same port, one would
/// fail to bind and exit, and the other's tests would fail later with a
/// connection refused that had nothing to do with them.
fn bound_port(log: &Path, deadline: Instant) -> Option<u16> {
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(log) {
            let plain = without_colour(&text);
            if let Some(port) = plain
                .lines()
                .find(|line| line.contains("listening"))
                .and_then(|line| line.split("addr=").nth(1))
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|addr| addr.rsplit(':').next())
                .and_then(|port| port.parse().ok())
            {
                return Some(port);
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    None
}

/// The log with its colour escapes taken out.
///
/// The server writes `addr` and `=` in different colours, so the two are not
/// next to each other in the bytes even though they are on the screen — which
/// is exactly the sort of thing that makes a log a poor thing to parse, and
/// why this is the only place that does it.
fn without_colour(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        // An escape runs to the letter that ends it.
        for c in chars.by_ref() {
            if c.is_ascii_alphabetic() {
                break;
            }
        }
    }
    out
}

/// How a test server should be set up before it starts.
pub struct Options {
    pub tls: bool,
    /// Seconds between change files. Short, so persistence tests need not wait.
    pub journal_flush_secs: u64,
    /// An existing data directory to reuse, for testing restarts.
    pub data_dir: Option<PathBuf>,
    /// More configuration, appended as written. For sections the harness
    /// has no opinion about, like `[transfer]`.
    pub extra_config: String,
    /// Open the telnet-only port as well, on any free port.
    pub telnet_port: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tls: false,
            journal_flush_secs: 2,
            data_dir: None,
            extra_config: String::new(),
            telnet_port: false,
        }
    }
}

/// A running `gom` process.
pub struct Server {
    child: Option<Child>,
    pub port: u16,
    pub data_dir: PathBuf,
    log: PathBuf,
    _scratch: Option<Scratch>,
}

impl Server {
    pub fn start(label: &str) -> Self {
        Self::start_with(label, Options::default())
    }

    /// The gate's process id — the one an operator would signal.
    pub fn pid(&self) -> u32 {
        self.child.as_ref().map_or(0, Child::id)
    }

    pub fn start_with(label: &str, options: Options) -> Self {
        let (data_dir, scratch) = match options.data_dir {
            Some(dir) => (dir, None),
            None => {
                let scratch = Scratch::new(label);
                (scratch.path.clone(), Some(scratch))
            }
        };
        fs::create_dir_all(&data_dir).expect("creating the data directory");

        // 0 means "any free port"; the server says which it got.
        let port = 0;
        let config = data_dir.join("gom.toml");
        fs::write(
            &config,
            format!(
                "[server]\n\
                 bind = \"127.0.0.1\"\n\
                 port = {port}\n\
                 name = \"Test GOM\"\n\
                 protocol_detect_ms = 120\n\
                 {telnet_port}\
                 [tls]\n\
                 enabled = {tls}\n\
                 cert = \"{dir}/cert.pem\"\n\
                 key = \"{dir}/key.pem\"\n\
                 self_signed = true\n\
                 [db]\n\
                 dir = \"{dir}\"\n\
                 journal_flush_secs = {flush}\n\
                 [web]\n\
                 {extra}",
                port = port,
                tls = options.tls,
                dir = data_dir.display(),
                flush = options.journal_flush_secs,
                extra = options.extra_config,
                telnet_port = if options.telnet_port { "telnet_port = 0\n" } else { "" },
            ),
        )
        .expect("writing the test configuration");

        // The log is a file rather than inherited output, so a failing test can
        // print the server's own account of what happened.
        let log = data_dir.join("server.log");
        let out = fs::File::create(&log).expect("creating the server log");
        let errors = out.try_clone().expect("cloning the log handle");

        let mut command = Command::new(env!("CARGO_BIN_EXE_gom"));
        command
            .arg("-c")
            .arg(&config)
            // Started in its own data directory, with no `web` folder anywhere
            // near it: the page is built in, and every test here proves it.
            .current_dir(&data_dir)
            .env("GOM_GOD_PASSWORD", GOD_PASSWORD)
            .env("RUST_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(errors));
        // Its own process group, so that a hard kill can take the world with
        // the gate. GOM is two processes now, and a test that killed only the
        // one holding the sockets would leave the one holding the database
        // running against a directory the next test is about to open.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command.spawn().expect("starting gom");

        let deadline = Instant::now() + Duration::from_secs(30);
        let port = bound_port(&log, deadline).unwrap_or_else(|| {
            panic!(
                "the server never said which port it bound\n--- server log ---\n{}",
                fs::read_to_string(&log).unwrap_or_default()
            )
        });

        let server = Self {
            child: Some(child),
            port,
            data_dir,
            log,
            _scratch: scratch,
        };
        server.wait_until_listening();
        server
    }

    fn wait_until_listening(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "the server never accepted a connection on port {}\n--- server log ---\n{}",
            self.port,
            self.log()
        );
    }

    /// The server's own log, for explaining a failure.
    pub fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_else(|e| format!("(unreadable: {e})"))
    }

    /// Wait for a line to appear in the log, so a test can synchronise on
    /// something the server did rather than on the clock.
    pub fn wait_for_log(&self, needle: &str, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if self.log().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    pub fn telnet(&self) -> Telnet {
        Telnet::connect(self.port)
    }

    /// The telnet-only port, for a server started with one.
    pub fn telnet_port(&self) -> u16 {
        let plain = without_colour(&fs::read_to_string(&self.log).unwrap_or_default());
        plain
            .lines()
            .find(|line| line.contains("telnet-only port open"))
            .and_then(|line| line.split("addr=").nth(1))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|addr| addr.rsplit(':').next())
            .and_then(|port| port.parse().ok())
            .expect("the server never said which telnet-only port it opened")
    }

    /// A logged-in session, which is what most tests actually want.
    pub fn as_god(&self) -> Telnet {
        let mut session = self.telnet();
        session.banner();
        let reply = session.send_slow(&format!("connect God {GOD_PASSWORD}"));
        assert!(
            !reply.to_lowercase().contains("that is not"),
            "could not connect as God: {reply}"
        );
        session
    }

    /// Stop politely and wait for the process to finish its shutdown work —
    /// the final journal flush and snapshot happen on the way out, so a test
    /// about persistence would otherwise race them.
    pub fn stop(mut self) {
        self.terminate(true);
    }

    fn terminate(&mut self, gracefully: bool) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if gracefully {
            // SIGTERM to the gate alone, so its shutdown path runs and it asks
            // the world to stop rather than the world being signalled behind
            // its back. Child::kill would be SIGKILL, which is what the crash
            // test wants and this one does not.
            let _ = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status();
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(_) => break,
                }
            }
        }
        // The whole group, because GOM is two processes: the gate holds the
        // sockets and the world holds the database. Killing only the gate
        // would leave a world running against the same data directory, which
        // the next test in this file then starts a second server on.
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .status();
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Stop the way a power cut would, leaving the shutdown work undone.
    pub fn kill_hard(mut self) {
        self.terminate(false);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.terminate(false);
    }
}

/// A telnet session, driven the way a person at a terminal would drive one.
pub struct Telnet {
    stream: TcpStream,
}

impl Telnet {
    pub fn connect(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting to the server");
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .expect("setting a read timeout");
        Self { stream }
    }

    /// Read whatever the server has to say, stopping once it has fallen quiet.
    ///
    /// There is no prompt to synchronise on — a MUD may say nothing at all in
    /// reply to a command, and may speak without being spoken to — so silence
    /// is the only end marker available.
    pub fn read(&mut self) -> String {
        self.read_for(Duration::from_millis(1200))
    }

    /// Say something that will take a while to answer, and wait for it.
    ///
    /// Connecting and making a character both verify or write an argon2 hash,
    /// which is slow on purpose, and these suites run several servers side by
    /// side. The ordinary `send` cannot simply wait this long for everything:
    /// a command that answers with nothing at all waits out the whole window,
    /// and most commands here answer with nothing.
    pub fn send_slow(&mut self, line: &str) -> String {
        self.send_only(line);
        self.read_for(Duration::from_secs(10))
    }

    pub fn read_for(&mut self, patience: Duration) -> String {
        String::from_utf8_lossy(&self.read_bytes_for(patience)).into_owned()
    }

    /// What the server sent, as bytes: telnet negotiation is not text, and
    /// reading it as text turns it into replacement characters.
    pub fn read_bytes_for(&mut self, patience: Duration) -> Vec<u8> {
        let mut text = Vec::new();
        let mut buffer = [0u8; 8192];
        let deadline = Instant::now() + patience;
        let mut quiet_since = Instant::now();
        while Instant::now() < deadline {
            match self.stream.read(&mut buffer) {
                Ok(0) => break, // the far end closed
                Ok(n) => {
                    text.extend_from_slice(&buffer[..n]);
                    quiet_since = Instant::now();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                    // Something arrived and then stopped: that is the whole reply.
                    if !text.is_empty() && quiet_since.elapsed() >= Duration::from_millis(280) {
                        break;
                    }
                }
                Err(e) => panic!("reading from the server: {e}"),
            }
        }
        text
    }

    /// The login screen, which arrives only after the server has decided this
    /// connection is not a browser.
    /// The greeting, after saying hello.
    ///
    /// The server does not speak first: a connection that has said nothing
    /// might be one a browser opened and left in its pool, and a banner sent
    /// down one of those swallows the request that eventually comes. Pressing
    /// Enter is what says there is a person here, and is what a person does.
    pub fn banner(&mut self) -> String {
        self.send_only("");
        self.read_for(Duration::from_secs(6))
    }

    pub fn send(&mut self, line: &str) -> String {
        self.send_only(line);
        self.read()
    }

    /// Bytes exactly as given: keys pressed one at a time, or telnet
    /// negotiation, rather than a line.
    pub fn send_bytes(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.stream.write_all(bytes).expect("writing to the server");
        self.stream.flush().expect("flushing");
        self.read_bytes_for(Duration::from_millis(1500))
    }

    pub fn send_only(&mut self, line: &str) {
        self.stream
            .write_all(format!("{line}\r\n").as_bytes())
            .expect("writing to the server");
        self.stream.flush().expect("flushing");
    }
}

/// Assert that a reply contains a phrase, printing the whole reply when it does
/// not — a bare `assert!(reply.contains(..))` tells you nothing about what the
/// server actually said.
#[track_caller]
pub fn says(reply: &str, wanted: &str) {
    assert!(
        reply.to_lowercase().contains(&wanted.to_lowercase()),
        "expected to see {wanted:?}, but the server said:\n{reply}"
    );
}

#[track_caller]
pub fn does_not_say(reply: &str, unwanted: &str) {
    assert!(
        !reply.to_lowercase().contains(&unwanted.to_lowercase()),
        "did not expect to see {unwanted:?}, but the server said:\n{reply}"
    );
}
