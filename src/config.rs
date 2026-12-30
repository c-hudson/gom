//! Runtime configuration.
//!
//! Every field has a default, so `gom.toml` may be partial or absent entirely.
//! This mirrors the world-level rule that every object and attribute has a
//! default value: nothing in GOM requires explicit configuration to start.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Top-level configuration, deserialized from `gom.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub tls: Tls,
    pub db: Db,
    pub script: Script,
    pub web: Web,
    pub world: World,
    pub caption: Caption,
    pub transfer: Transfer,
    pub download: Download,
    pub doom: Doom,
    pub mail: Mail,
    pub login: Login,
    pub speech: Speech,
    pub history: History,
    pub news: News,
    pub notes: Notes,
    pub media: Media,
    pub terminal: Terminal,
    pub security: Security,
    pub radio: Radio,
}

/// Internet radio in the Media Player.
///
/// Stations come from a public directory and are relayed by the server, so
/// the room hears one stream however many are listening, the station sees
/// one listener however big the room, and an `http://` stream still plays on
/// an `https://` page. See [`crate::net::radio`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Radio {
    /// Whether radio works at all.
    pub enabled: bool,
    /// The station directory the search asks. Radio Browser is free,
    /// community-run, and wants no key — only an honest user agent.
    pub directory: String,
    /// How many rooms may be relaying stations at once.
    pub max_rooms: usize,
    /// Allow stations on private and loopback addresses.
    ///
    /// Off, and off is the safe setting: the relay fetches addresses that
    /// players picked, and a private address would let a playlist probe the
    /// server's own neighbourhood. On is for an operator running their own
    /// Icecast on the LAN.
    pub allow_private: bool,
}

impl Default for Radio {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: "https://all.api.radio-browser.info".to_string(),
            max_rooms: 4,
            allow_private: false,
        }
    }
}

/// Keeping scanners out.
///
/// Anything on the open internet is probed for other people's holes —
/// `/wp-login.php`, `/cgi-bin/...`, `/.env` — and GOM serves none of that,
/// so a request for one is an attack by definition. The gate bans the
/// address on sight and quietly learns new probe shapes. See
/// [`crate::net::guard`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Security {
    /// Whether probes ban at all. Off keeps the stored table but enforces
    /// nothing.
    pub bans: bool,
    /// How long a ban lasts.
    pub ban_hours: u32,
    /// URL text that bans on sight: matched, ignoring case, against the
    /// decoded path of every request (and the query of one nothing answers).
    pub ban_patterns: Vec<String>,
    /// Hosts never banned, whatever they ask for. `*` matches anything, so
    /// `192.168.2.*` is a neighbourhood. The loopback default is the way
    /// back in if an admin manages to ban their own address.
    pub never_ban: Vec<String>,
    /// Learn new probe shapes and add them to `ban_patterns` by itself.
    pub learn: bool,
    /// How many different addresses must ask for one new suspect shape
    /// before it is believed to be an attack and stored.
    pub learn_after: usize,
}

impl Default for Security {
    fn default() -> Self {
        Self {
            bans: true,
            ban_hours: 24,
            ban_patterns: [
                ".php", ".asp", ".aspx", ".jsp", ".cgi", "cgi-bin", "wp-login",
                "wp-admin", "phpmyadmin", ".env", ".git", "wget", "boaform",
                "hnap1",
            ]
            .map(str::to_string)
            .to_vec(),
            never_ban: ["127.0.0.1", "::1"].map(str::to_string).to_vec(),
            learn: true,
            learn_after: 3,
        }
    }
}

/// Getting in: attempts, passwords, names, guests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Login {
    /// Wrong passwords on one connection before it is closed.
    pub max_attempts: u32,
    /// The shortest password a character may be given.
    pub min_password: usize,
    /// The longest name a character may have.
    pub max_name: usize,
    /// Guests at once.
    pub max_guests: usize,
    /// Logins remembered on each character's own sheet.
    pub history_lines: usize,
    /// The profile a new character is given.
    pub new_profile: String,
    /// How long a browser remembers the last name typed at the login page.
    pub remember_name_days: u32,
}

impl Default for Login {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            min_password: 6,
            max_name: 32,
            max_guests: crate::net::MAX_GUESTS,
            history_lines: 20,
            new_profile: "player".to_string(),
            remember_name_days: (crate::net::http::REMEMBER_SECS / (24 * 60 * 60)) as u32,
        }
    }
}

/// Things said aloud.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Speech {
    /// How long something said can still be changed by whoever said it.
    pub edit_window_secs: u64,
}

impl Default for Speech {
    fn default() -> Self {
        Self { edit_window_secs: crate::net::EDIT_WINDOW.as_secs() }
    }
}

/// The audit log of speech, connections and what admins do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct History {
    /// Days kept. See `crate::history::KEEP_DAYS`.
    pub keep_days: u32,
}

impl Default for History {
    fn default() -> Self {
        Self { keep_days: crate::history::KEEP_DAYS as u32 }
    }
}

/// News and the bell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct News {
    /// Items the bell's list shows.
    pub bell_items: usize,
}

impl Default for News {
    fn default() -> Self {
        Self { bell_items: 50 }
    }
}

/// What other people may write on a note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notes {
    /// The longest line somebody else may add.
    pub max_line: usize,
    /// The longest a note may grow by other people adding to it.
    pub max_note: usize,
}

impl Default for Notes {
    fn default() -> Self {
        Self {
            max_line: crate::net::notes::MAX_LINE,
            max_note: crate::net::notes::MAX_NOTE,
        }
    }
}

/// How uploaded pictures are kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Media {
    /// JPEG and WebP quality pictures are stored at, 1 to 100.
    pub quality: u8,
}

impl Default for Media {
    fn default() -> Self {
        Self { quality: 82 }
    }
}

/// The split screen a telnet player can turn on with `VISUAL`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    /// Lines remembered for the arrow keys.
    pub history: usize,
    /// Rows held while output is paused for More.
    pub max_waiting: usize,
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            history: crate::net::screen::MOST_HISTORY,
            max_waiting: crate::net::screen::MOST_WAITING,
        }
    }
}

/// The single listening socket. Telnet, TLS-telnet, HTTP and HTTPS all arrive here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// Address to bind. Defaults to all interfaces.
    pub bind: IpAddr,
    /// The one port that serves every protocol.
    ///
    /// 0 asks the machine for any free one; the server says which it got.
    pub port: u16,
    /// Shown on the login banner and splash screen.
    pub name: String,
    /// How long to wait for a new connection to reveal which protocol it
    /// speaks before assuming telnet.
    ///
    /// A TLS client announces itself immediately. A browser does *not*: it
    /// opens connections speculatively — when you begin typing an address,
    /// before you have finished — and sends nothing on them until it has a
    /// request to make. A person at a raw telnet prompt also sends nothing,
    /// and cannot know what to type until the banner arrives.
    ///
    /// So the two cases are indistinguishable and the only dial is patience,
    /// with a real cost on each side. Too short and the server sends a MUD
    /// banner down a browser's waiting connection, which the browser must then
    /// throw away and retry — and a page that looks slow to load is usually
    /// this, not bytes. Too long and every telnet user waits that long to be
    /// greeted.
    ///
    /// The default errs towards the browser, because a telnet user who types
    /// anything at all is served instantly — only the banner waits — while a
    /// browser that gets this wrong loses whole seconds to recovery.
    pub protocol_detect_ms: u64,

    /// Greet a connection that has said nothing, once the wait above is over.
    ///
    /// Off, and off is the safe setting. Speaking first on a connection that
    /// might be HTTP is not compatible with HTTP: a browser leaves spare
    /// connections idle in its pool, and one that had been sent a MUD banner
    /// swallowed the login form when it was finally used — with no error
    /// anywhere, because the request never reached the server.
    ///
    /// With this off, a connection that says nothing is left alone and the
    /// first byte it sends decides what it is. Somebody at a raw telnet prompt
    /// sees nothing until they press a key; pressing Enter greets them at
    /// once. Turn it on for a server that serves no browsers, where there is
    /// no HTTP to be incompatible with — or leave it off and open
    /// `telnet_port`, which greets at once without guessing at all.
    pub greet_silent_telnet: bool,

    /// A second port for straight telnet, greeted the moment it connects.
    ///
    /// Off unless set. The main port serves browsers too, so it never speaks
    /// first and somebody at a raw telnet prompt presses Enter to be greeted
    /// (see `greet_silent_telnet`). Nothing arrives here but telnet — no TLS,
    /// no HTTP, nothing to tell apart — so every connection is a person and is
    /// sent the login screen at once. An escape hatch for a client that cannot
    /// press a key first, not the usual way in: the main port still takes
    /// telnet exactly as before. 0 asks the machine for any free port.
    pub telnet_port: Option<u16>,
    /// The most of the master room's `TEXT` used as the telnet login screen.
    pub max_banner: usize,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            bind: IpAddr::from([0, 0, 0, 0]),
            port: 4201,
            name: "GOM".to_string(),
            protocol_detect_ms: 2_000,
            greet_silent_telnet: false,
            telnet_port: None,
            max_banner: crate::net::telnet::MOST_BANNER,
        }
    }
}

/// Where this process's configuration was read from.
///
/// Remembered at startup so that `@reload` can hand the same path to the
/// binary it is about to run. Nothing else needs it: everywhere else the
/// configuration itself is passed, which is better than a path anything could
/// re-read and disagree about.
static CONFIG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn remember_path(path: &std::path::Path) {
    let _ = CONFIG_PATH.set(path.to_path_buf());
}

pub fn path() -> PathBuf {
    CONFIG_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| PathBuf::from(crate::DEFAULT_CONFIG))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tls {
    pub enabled: bool,
    /// Where the certificate is, if you want to say.
    ///
    /// Left out — which is the default — the server looks for `cert.pem` and
    /// `key.pem` beside itself and then in the data directory, and uses the
    /// first pair it finds. Dropping a real certificate next to the server is
    /// then the whole of the work. Naming a path here turns the search off:
    /// an operator who has said where the certificate is should not have the
    /// server quietly use a different one because a file turned up in the
    /// working directory.
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    /// Generate a self-signed certificate when none is found. Convenient for
    /// development; turn it off in production, so a certificate that has gone
    /// missing stops the server rather than being silently replaced by one no
    /// browser will trust.
    pub self_signed: bool,
}

impl Default for Tls {
    fn default() -> Self {
        Self {
            enabled: true,
            cert: None,
            key: None,
            self_signed: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Db {
    /// Root directory holding `snapshot/` and `journal/`.
    pub dir: PathBuf,
    /// How often to write a change file, when there are changes to write.
    pub journal_flush_secs: u64,
    /// Local hour (0-23) at which the daily full dump runs.
    pub snapshot_hour: u8,
    /// fsync each journal write. Shrinks the crash window at a throughput cost.
    pub sync_writes: bool,
    /// Daily snapshots kept; older ones are deleted after each new one is
    /// written. 0 keeps them all.
    pub keep_snapshots: usize,
}

impl Default for Db {
    fn default() -> Self {
        Self {
            dir: PathBuf::from("data"),
            journal_flush_secs: 600,
            snapshot_hour: 4,
            sync_writes: false,
            keep_snapshots: 0,
        }
    }
}

/// Limits for the preemptively multitasked script VM.
///
/// A script's per-tick statement budget is `11 - priority`, so priority 1 runs
/// ten statements per tick and priority 10 runs one. These values bound the
/// aggregate so that scripts can never starve interactive play.
/// How to have a picture looked at and described.
///
/// Nothing here is a model. The server writes the picture somewhere and runs a
/// program; whatever that program prints is the description. Which program is
/// entirely the operator's business — a llama.cpp build with a vision model,
/// `ollama run`, a shell script — and an empty `command` means the feature is
/// switched off, which is how it ships.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Caption {
    /// The program to run. Empty turns the feature off.
    pub command: String,
    /// Its arguments. `{image}` becomes the path to the picture and `{prompt}`
    /// becomes the prompt below; anything else is passed as written.
    pub args: Vec<String>,
    /// What to ask for. A paragraph or two is what the window has room for.
    pub prompt: String,
    /// How long to let it think before giving up and killing it.
    pub timeout_secs: u64,
    /// The most of an answer to keep.
    pub max_chars: usize,
    /// The program that listens to a sound, if there is one.
    ///
    /// Its own command rather than the same one told what it is looking at.
    /// The two jobs want different models and different arguments — `--image`
    /// means nothing to something reading audio — and an operator who has one
    /// and not the other should be able to say so by leaving this empty, which
    /// is what it ships as.
    pub sound_command: String,
    /// Its arguments. `{sound}` becomes the path to the file and `{prompt}`
    /// the prompt below.
    pub sound_args: Vec<String>,
    /// What to ask for. Left to the operator entirely: what is worth saying
    /// about a recording depends on what the recordings are.
    pub sound_prompt: String,
}

impl Default for Caption {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: vec![
                "--image".into(),
                "{image}".into(),
                "-p".into(),
                "{prompt}".into(),
            ],
            // Every clause here was put in by watching a model answer without
            // it. "Only what is visible" is the one that matters most: asked
            // openly, a model will tell you what a place is *for*, which is
            // where the inventing starts. The other two stop it opening with
            // "This image depicts" or talking about itself.
            prompt: "Describe this scene in one or two short paragraphs, as a \
                     description somebody would read on entering the place. \
                     Describe only what is visible. Do not mention that this is \
                     a picture or a photograph, and do not use the first person."
                .into(),
            timeout_secs: 180,
            max_chars: 1200,
            // Off, and with an example in `gom.toml` rather than a default
            // that names a program nobody has. Unlike pictures, there is no
            // one obvious small model to point at.
            sound_command: String::new(),
            sound_args: vec!["-f".into(), "{sound}".into(), "-p".into(), "{prompt}".into()],
            sound_prompt: "Describe what can be heard in this recording, in one \
                           or two short sentences. Describe only what is \
                           audible, and do not use the first person."
                .into(),
        }
    }
}

impl Caption {
    /// The settings the runner wants, which are these with the seconds turned
    /// into a duration.
    pub fn settings(&self) -> crate::caption::Settings {
        crate::caption::Settings {
            command: self.command.clone(),
            args: self.args.clone(),
            prompt: self.prompt.clone(),
            timeout: std::time::Duration::from_secs(self.timeout_secs.max(1)),
            max_chars: self.max_chars,
            sound: crate::caption::Program {
                command: self.sound_command.clone(),
                args: self.sound_args.clone(),
                prompt: self.sound_prompt.clone(),
            },
        }
    }
}

/// Messages: letters kept for somebody until they come to read them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mail {
    /// Letters one person may hold, both folders together. Past it, the
    /// oldest ones already read go; unread ones never do.
    pub mailbox_cap: usize,
    /// Days an attached file is kept. The letter stays, and says so.
    pub attachment_days: u32,
    /// The most one attached file may weigh.
    pub max_attachment_bytes: usize,
    /// Files one letter may carry.
    pub max_attachments: usize,
    /// All of one letter's files together.
    pub max_letter_bytes: usize,
    /// Letters one person may send in ten minutes.
    pub per_ten_minutes: usize,
    /// The longest subject a letter may have, in characters.
    pub max_subject: usize,
    /// The longest letter, in characters.
    pub max_body: usize,
    /// The most people one letter may go to.
    pub max_recipients: usize,
}

impl Default for Mail {
    fn default() -> Self {
        Self {
            mailbox_cap: 500,
            attachment_days: 14,
            max_attachment_bytes: 25 * 1024 * 1024,
            max_attachments: 5,
            max_letter_bytes: 50 * 1024 * 1024,
            per_ten_minutes: 20,
            max_subject: 200,
            max_body: 20_000,
            max_recipients: 100,
        }
    }
}

/// Doom, played in a room.
///
/// On as it ships, and quiet about it: with no game data where `wad` says, the
/// Doom in a room says so when somebody tries it and nothing else happens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Doom {
    /// The game data. Unset, it is `doom/freedoom2.wad` in the data folder,
    /// and fetched there the first time somebody starts a game. Any Doom II
    /// IWAD works; one named here is never fetched over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wad: Option<PathBuf>,
    /// The program that plays it. Empty means `gom-doom` beside the server's
    /// own binary, which is where `cargo build` puts it.
    pub program: PathBuf,
    /// Pictures a second, at most. Doom thinks 35 times a second whatever this
    /// says; fewer pictures is less to send, and 20 still plays well.
    pub fps: u32,
    /// 1 to 5, as the game's own menu counts them. 3 is "Hurt me plenty".
    pub skill: u8,
}

impl Default for Doom {
    fn default() -> Self {
        Self {
            wad: None,
            program: PathBuf::new(),
            fps: 35,
            skill: 3,
        }
    }
}

impl Doom {
    /// Where `gom-doom` is.
    pub fn program(&self) -> PathBuf {
        if !self.program.as_os_str().is_empty() {
            return self.program.clone();
        }
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("gom-doom")))
            .unwrap_or_else(|| PathBuf::from("gom-doom"))
    }
}

/// How a file one person drops on another is checked before it is offered.
///
/// Off as it ships, and off means off: with no `command` nobody can send
/// anybody a file, rather than files going through unchecked. See
/// [`crate::scan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Transfer {
    /// The virus checker. Empty turns sending files off.
    pub command: String,
    /// Its arguments. `{file}` becomes the path to the file.
    pub args: Vec<String>,
    /// How long to let it read one file before giving up and refusing it.
    pub timeout_secs: u64,
    /// The most a file sent to somebody may weigh.
    ///
    /// The scanner has limits of its own, and past them `clamd` skips a file
    /// and calls it clean unless told otherwise — the README says which
    /// settings have to agree with this one.
    pub max_bytes: usize,
    /// How long an offer waits to be accepted, and how long an accepted file
    /// stays to be fetched again, before it is thrown away.
    pub expire_secs: u64,
    /// How many files one person may have being checked or waiting on an
    /// answer at once.
    pub outstanding_per_sender: usize,
}

impl Default for Transfer {
    fn default() -> Self {
        Self {
            command: String::new(),
            // `--fdpass` hands clamd the open file rather than its name, so
            // the daemon, running as its own user, need not be able to read
            // this server's data directory.
            args: vec!["--fdpass".into(), "--no-summary".into(), "{file}".into()],
            timeout_secs: 120,
            max_bytes: 64 * 1024 * 1024,
            expire_secs: 86_400,
            outstanding_per_sender: 3,
        }
    }
}

impl Transfer {
    pub fn settings(&self) -> crate::scan::Settings {
        crate::scan::Settings {
            command: self.command.clone(),
            args: self.args.clone(),
            timeout: std::time::Duration::from_secs(self.timeout_secs.max(1)),
        }
    }
}

/// Getting a copy of a YouTube video this server may not embed.
///
/// Off as it ships: with no `command` the media player never offers it and
/// `@download` says so. See [`crate::download`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Download {
    /// yt-dlp. Empty turns downloading off.
    pub command: String,
    /// What a copy keeps unless a player says otherwise: `audio` or `video`.
    pub keep: String,
    /// The tallest picture a video copy keeps.
    pub max_height: u32,
    /// The longest thing worth downloading, in minutes.
    pub max_minutes: u32,
    /// How long one download may take before it is given up on.
    pub timeout_secs: u64,
    /// Handed to yt-dlp as they are, before the address: a cookies file, a
    /// JavaScript runtime, whatever YouTube is asking for this month.
    pub extra_args: Vec<String>,
}

impl Default for Download {
    fn default() -> Self {
        Self {
            command: String::new(),
            keep: "audio".into(),
            max_height: 720,
            max_minutes: 20,
            timeout_secs: 600,
            extra_args: Vec::new(),
        }
    }
}

impl Download {
    /// What the downloader needs, with the size limits uploads are held to,
    /// since a copy becomes exactly what an upload becomes.
    pub fn settings(&self, web: &Web) -> crate::download::Settings {
        crate::download::Settings {
            command: self.command.trim().to_string(),
            max_height: self.max_height,
            max_seconds: u64::from(self.max_minutes) * 60,
            timeout: std::time::Duration::from_secs(self.timeout_secs.max(1)),
            extra_args: self.extra_args.clone(),
            max_audio_bytes: web.max_upload_audio_bytes,
            max_video_bytes: web.max_upload_video_bytes,
        }
    }

    /// What a copy keeps when a player has not said.
    pub fn keep(&self) -> crate::download::Keep {
        crate::download::Keep::parse(&self.keep).unwrap_or(crate::download::Keep::Audio)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Script {
    pub tick_ms: u64,
    /// Aggregate ceiling across all processes in one tick.
    pub max_ops_per_tick: u64,
    /// Lifetime ceiling for a single process, to catch runaways.
    pub max_ops_per_process: u64,
    pub max_recursion_depth: u32,
    /// Instruction ceiling within one statement, so a pathological expression
    /// cannot monopolize the statement budget.
    pub max_ops_per_statement: u64,
    pub net_timeout_secs: u64,
    pub net_max_response_bytes: u64,
    /// Queued events per object before further events are dropped.
    pub max_queue_per_object: usize,
    /// Statements per tick a script of the best priority may run; the others
    /// get their share of it. See `lang::sched::TOP_SPEED`.
    pub top_speed: u32,
    /// Lines one object's scripts may say before being stopped.
    pub max_output_lines: usize,
    /// The largest script, or attribute saved from the web editor, in bytes.
    pub max_size: usize,
}

impl Script {
    /// The scheduler's bounds, from these settings.
    pub fn tick_limits(&self) -> crate::lang::sched::TickLimits {
        crate::lang::sched::TickLimits {
            statements_per_tick: self.max_ops_per_tick.min(u64::from(u32::MAX)) as u32,
            per_object: self.max_queue_per_object,
            top_speed: self.top_speed,
            instructions_per_statement: self.max_ops_per_statement,
            instructions_total: self.max_ops_per_process,
            depth: self.max_recursion_depth as usize,
        }
    }
}

impl Default for Script {
    fn default() -> Self {
        Self {
            tick_ms: 100,
            max_ops_per_tick: 20_000,
            max_ops_per_process: 1_000_000,
            max_recursion_depth: 64,
            max_ops_per_statement: 10_000,
            net_timeout_secs: 30,
            net_max_response_bytes: 1_048_576,
            max_queue_per_object: 64,
            top_speed: crate::lang::sched::TOP_SPEED,
            max_output_lines: 500,
            max_size: 256 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    /// A folder to serve the page from **instead of** the copy built into the
    /// server, for working on the page without rebuilding. Unset, which is
    /// what every server that is not being developed on should leave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_root: Option<PathBuf>,
    /// Where the page used to be read from. Still accepted, so an old
    /// `gom.toml` does not stop a server starting, and deliberately ignored:
    /// the page is built in, and a folder left behind by an older version
    /// serving in its place is how a new server ends up with an old page.
    #[serde(default, skip_serializing)]
    pub root: Option<PathBuf>,
    /// How long a login lasts without being used. Using it — opening a page,
    /// or a page staying open — keeps it going.
    pub session_ttl_secs: u64,
    /// How long a page whose connection was lost is waited for before its
    /// owner is taken to have gone, in seconds: a phone locked, a laptop
    /// asleep, a network changed. Counted from when the page was last heard
    /// from. A page that comes back in time picks its connection up where it
    /// left it, with everything it missed, and nobody is told anything
    /// happened.
    pub reconnect_grace_secs: u64,
    /// The same, for a page that closed its own socket — a tab closed, or a
    /// page reloaded. Long enough for a reload to come back.
    pub closed_grace_secs: u64,
    /// How often a page's socket is pinged, in seconds: often enough that a
    /// router or a mobile carrier never sees the connection go quiet.
    pub keepalive_secs: u64,
    /// How long a page may say nothing at all — not even the answer to a ping,
    /// which its browser sends without asking it — before its socket is taken
    /// to be dead and the page is waited for instead.
    pub dead_after_secs: u64,
    /// The most an uploaded picture may weigh.
    pub max_upload_bytes: usize,
    /// The most pixels an uploaded picture may have.
    ///
    /// This is the limit that protects the server, not the one above: a picture
    /// can be small on the wire and enormous once decoded.
    pub max_upload_pixels: u64,
    /// The most an animated GIF may weigh. Its own number because an animation
    /// is many pictures, and the picture limit holds few of them.
    pub max_animation_bytes: usize,
    /// Longest edge an animation is kept at. Every frame is stored and sent,
    /// so this is smaller than a still's.
    pub animation_edge: u32,
    /// The most frames an animation may have.
    pub max_animation_frames: usize,
    /// The most an uploaded sound may weigh.
    ///
    /// Its own number because a song is not a photograph: three minutes of
    /// ordinary MP3 is four or five megabytes, where two is generous for a
    /// picture. There is no pixel-style second limit, because audio is not
    /// decompressed to anything the server has to hold — it is stored as it
    /// arrives and streamed straight out again.
    pub max_upload_audio_bytes: usize,
    /// The most a single uploaded video may weigh.
    ///
    /// Its own limit rather than the sound one, because the two are not the
    /// same size of thing: a song is a few megabytes and a minute of video is
    /// several times that. Like the sound limit and unlike the picture one,
    /// there is no second measure behind it — video is stored exactly as it
    /// arrived, so bytes are the only thing there is to count.
    pub max_upload_video_bytes: usize,
    /// Where people reach this server from outside, as a browser would be
    /// pointed at it: `https://gom.example.org:4201`.
    ///
    /// The server cannot work this out. It is listening on an address, not a
    /// name, and behind a router or a proxy the address is not the one anybody
    /// types. Needed only for a link sent as text — a file offered to somebody
    /// on a terminal — and empty means there is no such link to give, so files
    /// are not sent to anybody who could only get them that way.
    pub public_url: String,
}

impl Default for Web {
    fn default() -> Self {
        Self {
            dev_root: None,
            root: None,
            session_ttl_secs: 86_400,
            reconnect_grace_secs: 120,
            closed_grace_secs: 15,
            keepalive_secs: 20,
            dead_after_secs: 45,
            max_upload_bytes: 2 * 1024 * 1024,
            max_upload_pixels: 24_000_000,
            max_animation_bytes: 8 * 1024 * 1024,
            animation_edge: 480,
            max_animation_frames: 300,
            max_upload_audio_bytes: 12 * 1024 * 1024,
            max_upload_video_bytes: 64 * 1024 * 1024,
            public_url: String::new(),
        }
    }
}

/// World-shape constants. The dbrefs here are fixed by the bootstrap and are
/// exposed as configuration only so an operator can point at replacements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct World {
    /// Holds global shortcut objects, visible from every room.
    pub master_room: i64,
    /// Where new characters appear and where homeless objects land.
    pub default_home: i64,
    pub start_room: i64,
    /// Above this many players in a room, icons begin to consolidate.
    /// How many pictures one person may have waiting for approval at once.
    ///
    /// Getting one approved, or having one removed, frees a place. Anyone who
    /// may moderate has no limit.
    pub pending_pictures_per_player: usize,
    /// And how many sounds. Counted separately: they are a different queue,
    /// approved by looking at a different thing, and a person who has filled
    /// the picture queue has said nothing about music.
    pub pending_sounds_per_player: usize,
    pub icons_before_crowd: usize,
    /// How many least-idle players keep their own icon once consolidation kicks in.
    pub crowd_individual: usize,
    /// Mini-icons drawn on the crowd icon itself.
    pub crowd_thumbnails: usize,
    /// Map is a (2 * radius + 1) square centred on the player.
    ///
    /// Two, so the map is five squares across rather than seven. The panel is
    /// a fixed width and the rooms drawn in it have to be big enough to show a
    /// floor, walls with stones in them and a doorway on each side that has a
    /// way out — and seven of those across a hundred and eighty pixels leaves
    /// each one too small to read. Raising this shows more ground and makes
    /// every room on it smaller; there is no third option, because the panel
    /// does not grow.
    pub map_radius: i32,
}

impl Default for World {
    fn default() -> Self {
        Self {
            master_room: 0,
            default_home: 2,
            start_room: 2,
            pending_pictures_per_player: 2,
            pending_sounds_per_player: 2,
            icons_before_crowd: 6,
            crowd_individual: 4,
            crowd_thumbnails: 4,
            map_radius: 2,
        }
    }
}

impl Server {
    pub fn protocol_detect_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.protocol_detect_ms)
    }
}

impl Config {
    /// Load from `path`. A missing file is not an error: it yields the defaults,
    /// which are sufficient to run a server.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("parsing config file {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config file; using defaults");
                Ok(Self::default())
            }
            Err(e) => Err(e).with_context(|| format!("reading config file {}", path.display())),
        }
    }

    /// Directory for daily full dumps. Consumed by the snapshot writer in phase 4.
    #[allow(dead_code)]
    /// Where Doom's game data is: what `[doom] wad` says, or Freedoom in the
    /// data folder.
    pub fn doom_wad(&self) -> PathBuf {
        self.doom
            .wad
            .clone()
            .unwrap_or_else(|| self.db.dir.join("doom").join("freedoom2.wad"))
    }

    pub fn snapshot_dir(&self) -> PathBuf {
        self.db.dir.join("snapshot")
    }

    /// Directory for the 10-minute change files. Consumed by the journal writer in phase 4.
    #[allow(dead_code)]
    pub fn journal_dir(&self) -> PathBuf {
        self.db.dir.join("journal")
    }

    /// Directory holding picture bytes, named by their own hashes.
    pub fn blob_dir(&self) -> PathBuf {
        self.db.dir.join("blobs")
    }

    /// Directory holding files people are sending each other.
    ///
    /// Not under `blobs/`, and that is not tidiness. Everything there is swept
    /// away unless the world names it, and is kept in snapshots and backups
    /// when it does; a file nobody has checked yet should be neither.
    pub fn transfer_dir(&self) -> PathBuf {
        self.db.dir.join("transfers")
    }

    /// Where letters and the files sent with them are kept.
    pub fn mail_dir(&self) -> PathBuf {
        self.db.dir.join("mail")
    }

    /// Directory holding the audit log, one file per day.
    ///
    /// Beside the journal rather than inside it, because it is a different
    /// kind of thing: the journal is replayed to rebuild the world and is kept
    /// forever, and this is read to answer a question and is thrown away after
    /// a week. See [`crate::history`].
    pub fn history_dir(&self) -> PathBuf {
        self.db.dir.join("history")
    }

    /// What the image pipeline is allowed to accept.
    pub fn media_limits(&self) -> crate::media::Limits {
        crate::media::Limits {
            max_bytes: self.web.max_upload_bytes,
            max_pixels: self.web.max_upload_pixels,
            max_animation_bytes: self.web.max_animation_bytes,
            animation_edge: self.web.animation_edge,
            max_frames: self.web.max_animation_frames,
            quality: self.media.quality,
            ..crate::media::Limits::default()
        }
    }

    /// Reject values that would misbehave at runtime rather than failing later
    /// in a harder-to-diagnose place.
    pub fn validate(&self) -> Result<()> {
        // Port 0 is allowed: it asks the machine for any free port, and the
        // server says which one it got as it starts listening. It used to be
        // refused, from before there was anything to report the answer.
        if let Some(telnet) = self.server.telnet_port {
            anyhow::ensure!(
                telnet == 0 || telnet != self.server.port,
                "server.telnet_port must differ from server.port ({telnet}); the main \
                 port already takes telnet, and one port cannot be two listeners"
            );
        }
        anyhow::ensure!(
            self.server.protocol_detect_ms > 0,
            "server.protocol_detect_ms must be > 0, or telnet connections would be \
             classified before they could speak"
        );
        anyhow::ensure!(
            self.db.snapshot_hour < 24,
            "db.snapshot_hour must be 0-23, got {}",
            self.db.snapshot_hour
        );
        anyhow::ensure!(self.script.tick_ms > 0, "script.tick_ms must be > 0");
        anyhow::ensure!(
            self.web.keepalive_secs > 0 && self.web.dead_after_secs > self.web.keepalive_secs,
            "web.keepalive_secs must be > 0 and web.dead_after_secs longer than it, or a \
             socket would be given up on before it had been asked whether it was there"
        );
        if !self.caption.command.trim().is_empty() {
            anyhow::ensure!(
                self.caption.timeout_secs > 0,
                "caption.timeout_secs must be > 0"
            );
            anyhow::ensure!(
                self.caption.max_chars > 0,
                "caption.max_chars must be > 0"
            );
            // A program that is never told which picture to look at is a
            // misconfiguration worth finding at startup rather than at the
            // first right-click, when somebody is waiting on it.
            anyhow::ensure!(
                self.caption.args.iter().any(|a| a.contains("{image}")),
                "caption.args never mentions {{image}}, so the program would \
                 never be told which picture to describe"
            );
        }
        if !self.caption.sound_command.trim().is_empty() {
            // The same misconfiguration, one file type along. Caught here for
            // the same reason: the alternative is finding out when somebody is
            // already waiting on it.
            anyhow::ensure!(
                self.caption.sound_args.iter().any(|a| a.contains("{sound}")),
                "caption.sound_args never mentions {{sound}}, so the program \
                 would never be told which recording to describe"
            );
        }
        if !self.transfer.command.trim().is_empty() {
            anyhow::ensure!(
                self.transfer.args.iter().any(|a| a.contains("{file}")),
                "transfer.args never mentions {{file}}, so the checker would \
                 never be told which file to read"
            );
            anyhow::ensure!(self.transfer.max_bytes > 0, "transfer.max_bytes must be > 0");
            // The file crosses from the gate to the world in one frame, and a
            // limit the frame cannot carry would refuse at the wrong place
            // with the wrong message.
            anyhow::ensure!(
                self.transfer.max_bytes as u64 + 64 * 1024
                    <= u64::from(crate::ipc::frame::MAX_FRAME),
                "transfer.max_bytes is {}, and the most one frame between the \
                 gate and the world can carry is {}",
                self.transfer.max_bytes,
                crate::ipc::frame::MAX_FRAME
            );
            anyhow::ensure!(
                self.transfer.expire_secs >= 60,
                "transfer.expire_secs must be at least 60"
            );
        }
        if !self.download.command.trim().is_empty() {
            anyhow::ensure!(
                crate::download::Keep::parse(&self.download.keep).is_some(),
                "download.keep must be \"audio\" or \"video\", got {:?}",
                self.download.keep
            );
            anyhow::ensure!(
                self.download.max_height >= 144,
                "download.max_height must be at least 144"
            );
            anyhow::ensure!(self.download.max_minutes > 0, "download.max_minutes must be > 0");
            anyhow::ensure!(self.download.timeout_secs > 0, "download.timeout_secs must be > 0");
        }
        let public = self.web.public_url.trim();
        anyhow::ensure!(
            public.is_empty()
                || ((public.starts_with("https://") || public.starts_with("http://"))
                    && !public.contains(char::is_whitespace)),
            "web.public_url must be a web address starting https:// or http://, got {public:?}"
        );
        anyhow::ensure!(
            self.tls.cert.is_some() == self.tls.key.is_some(),
            "tls.cert and tls.key go together: name both, or neither and let \
             the server look for cert.pem and key.pem itself"
        );
        anyhow::ensure!(
            self.world.crowd_individual <= self.world.icons_before_crowd,
            "world.crowd_individual ({}) must not exceed world.icons_before_crowd ({})",
            self.world.crowd_individual,
            self.world.icons_before_crowd
        );
        anyhow::ensure!(self.world.map_radius >= 0, "world.map_radius must be >= 0");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn missing_file_yields_defaults() {
        let c = Config::load(Path::new("/nonexistent/gom.toml")).unwrap();
        assert_eq!(c.server.port, 4201);
    }

    #[test]
    fn partial_config_keeps_other_defaults() {
        let c: Config = toml::from_str("[server]\nport = 9999\n").unwrap();
        assert_eq!(c.server.port, 9999);
        assert_eq!(c.server.telnet_port, None, "the telnet-only port is off unless asked for");
        assert_eq!(c.server.name, "GOM");
        assert_eq!(c.db.journal_flush_secs, 600);
    }

    #[test]
    fn a_configuration_from_before_the_page_was_built_in_still_loads() {
        // `root` is accepted and ignored, and `wad` still says where the game
        // data is when somebody has said.
        let c: Config =
            toml::from_str("[web]\nroot = \"web\"\n[doom]\nwad = \"/games/doom2.wad\"\n").unwrap();
        assert!(c.web.dev_root.is_none());
        assert_eq!(c.doom_wad(), PathBuf::from("/games/doom2.wad"));

        // Unsaid, the game data is in the data folder, wherever that is.
        let mut c = Config::default();
        c.db.dir = PathBuf::from("/srv/gom");
        assert_eq!(c.doom_wad(), PathBuf::from("/srv/gom/doom/freedoom2.wad"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("[server]\nprot = 9999\n").is_err());
    }

    #[test]
    fn validate_catches_bad_values() {
        let mut c = Config::default();
        c.db.snapshot_hour = 24;
        assert!(c.validate().is_err());

        let mut c = Config::default();
        c.server.protocol_detect_ms = 0;
        assert!(c.validate().is_err());

        let mut c = Config::default();
        c.world.crowd_individual = 99;
        assert!(c.validate().is_err());
    }

    #[test]
    fn sending_files_is_off_until_a_checker_is_named() {
        let c = Config::default();
        assert!(!c.transfer.settings().configured());
        c.validate().unwrap();
    }

    #[test]
    fn downloading_is_off_until_a_program_is_named() {
        let c = Config::default();
        assert!(!c.download.settings(&c.web).configured());
        assert_eq!(c.download.keep(), crate::download::Keep::Audio);
        c.validate().unwrap();

        let c: Config = toml::from_str(
            "[download]\ncommand = \"/usr/local/bin/yt-dlp\"\nkeep = \"video\"\nmax_height = 480\n",
        )
        .unwrap();
        c.validate().unwrap();
        let settings = c.download.settings(&c.web);
        assert!(settings.configured());
        assert_eq!(settings.max_height, 480);
        assert_eq!(settings.max_video_bytes, c.web.max_upload_video_bytes);
        assert_eq!(c.download.keep(), crate::download::Keep::Video);
    }

    #[test]
    fn a_download_that_keeps_neither_sound_nor_picture_is_refused() {
        let mut c = Config::default();
        c.download.command = "yt-dlp".into();
        c.download.keep = "pictures".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn a_checker_that_is_never_told_the_file_is_refused() {
        let mut c = Config::default();
        c.transfer.command = "clamdscan".into();
        c.validate().unwrap();
        c.transfer.args = vec!["--fdpass".into()];
        assert!(c.validate().is_err());
    }

    #[test]
    fn a_limit_no_frame_can_carry_is_refused() {
        let mut c = Config::default();
        c.transfer.command = "clamdscan".into();
        c.transfer.max_bytes = crate::ipc::frame::MAX_FRAME as usize;
        assert!(c.validate().is_err());
        // And the video limit, which is the default, fits.
        c.transfer.max_bytes = c.web.max_upload_video_bytes;
        c.validate().unwrap();
    }

    #[test]
    fn a_public_address_is_a_web_address_or_nothing() {
        let mut c = Config::default();
        c.web.public_url = "https://gom.example.org:4201".into();
        c.validate().unwrap();
        c.web.public_url = "gom.example.org".into();
        assert!(c.validate().is_err());
        c.web.public_url = "https://a b".into();
        assert!(c.validate().is_err());
    }

    #[test]
    fn db_subdirectories_hang_off_dir() {
        let c = Config::default();
        assert!(c.snapshot_dir().ends_with("data/snapshot"));
        assert!(c.journal_dir().ends_with("data/journal"));
    }

    #[test]
    fn a_telnet_only_port_is_read_and_may_not_be_the_main_port() {
        let c: Config = toml::from_str("[server]\nport = 4201\ntelnet_port = 4202\n").unwrap();
        assert_eq!(c.server.telnet_port, Some(4202));
        assert!(c.validate().is_ok());

        let c: Config = toml::from_str("[server]\nport = 4201\ntelnet_port = 4201\n").unwrap();
        assert!(c.validate().is_err(), "one port cannot be both");

        // Any free port for each, as the tests ask.
        let c: Config = toml::from_str("[server]\nport = 0\ntelnet_port = 0\n").unwrap();
        assert!(c.validate().is_ok());
    }
}
