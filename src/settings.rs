//! Server settings, kept in the database and changed from inside the game.
//!
//! `gom.toml` used to hold everything, which meant that changing how long a
//! login lasts was a matter of editing a file on a machine the owner may not
//! even be able to reach — the remote host gets the binary and nothing else.
//! Now the file holds only what has to be known before there is a world to ask
//! (where to listen, where the database is), and everything else lives on the
//! master room as `_SETTINGS`, journalled and snapshotted like any attribute,
//! and changed by God from Admin → Server Settings or with `@config`.
//!
//! This module is the list of what may be changed and how. It does not hold a
//! second copy of the values: [`Config`] is still the one shape every part of
//! the server reads, and a setting is a path into it. Values move between the
//! two by serde — the config is turned into a JSON tree, the stored values are
//! laid over it, and the tree is read back into a `Config` and validated — so a
//! setting changed in the game passes exactly the checks a line in the file
//! would, and there is no per-field code to forget to write.

use serde_json::{Map, Value};

use crate::config::Config;
use crate::db::object::Dbref;
use crate::db::world::World;

/// The attribute on the master room that holds them.
pub const ATTR: &str = "_SETTINGS";

/// What sort of value a setting takes, and what the editor draws for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// A whole number between `min` and `max`, counted in `unit`.
    Int {
        min: i64,
        max: i64,
        unit: &'static str,
    },
    /// Text no longer than this.
    Text { max: usize },
    /// One of these.
    Choice(&'static [&'static str]),
    /// A program's arguments: a list of words.
    Words,
    /// A path on the server's machine. Empty means the setting's own default.
    Path,
    /// A path that may be left unset.
    OptionalPath,
}

/// When a change is felt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applies {
    /// The world reads it every time it is needed.
    Now,
    /// The gate reads it, and is told at once.
    Gate,
    /// Read when the world starts, so at the next `@reload`.
    Reload,
    /// Both: the gate's part now, the world's at the next `@reload`.
    GateAndReload,
}

impl Applies {
    /// For the editor's badge and the summary.
    pub fn says(self) -> &'static str {
        match self {
            Applies::Now | Applies::Gate => "now",
            Applies::Reload => "at the next @reload",
            Applies::GateAndReload => "partly now, fully at the next @reload",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Applies::Now => "now",
            Applies::Gate => "gate",
            Applies::Reload => "reload",
            Applies::GateAndReload => "gate+reload",
        }
    }
}

/// One setting.
#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    /// Its path in [`Config`]: `section.field`.
    pub key: &'static str,
    pub label: &'static str,
    pub doc: &'static str,
    pub kind: Kind,
    pub applies: Applies,
}

impl SettingSpec {
    pub fn section(&self) -> &'static str {
        self.key.split('.').next().unwrap_or(self.key)
    }
}

/// What each section is called in the editor, in the order it shows them.
pub const SECTIONS: &[(&str, &str)] = &[
    ("server", "Server"),
    ("login", "Logins"),
    ("web", "Web desktop"),
    ("tls", "Encryption"),
    ("world", "World"),
    ("speech", "Speech"),
    ("mail", "Mail"),
    ("news", "News"),
    ("notes", "Notes"),
    ("history", "History"),
    ("script", "Scripts"),
    ("media", "Pictures"),
    ("terminal", "Terminal"),
    ("security", "Bans"),
    ("radio", "Radio"),
    ("caption", "Describing pictures"),
    ("transfer", "Sending files"),
    ("download", "YouTube copies"),
    ("doom", "Doom"),
    ("db", "Database"),
];

/// Settings that stay in `gom.toml`, because they are needed before there is a
/// database to read: where to listen, and where the database is. Shown in the
/// editor, and not changeable there.
pub const FILE_ONLY: &[(&str, &str)] = &[
    ("server.bind", "Address the server listens on."),
    ("server.port", "The port every protocol shares."),
    ("server.telnet_port", "The optional port for straight telnet."),
    ("db.dir", "Where the database is kept."),
];

/// Fields `gom.toml` still accepts, so that an old file still loads, and that
/// nothing reads.
#[cfg_attr(not(test), allow(dead_code))]
pub const RETIRED: &[&str] = &["web.root", "world.master_room", "world.start_room"];

const B: &str = "bytes";
const S: &str = "seconds";
const MS: &str = "ms";
const N: &str = "";

macro_rules! int {
    ($min:expr, $max:expr, $unit:expr) => {
        Kind::Int {
            min: $min,
            max: $max,
            unit: $unit,
        }
    };
}

/// Every setting that may be changed in the game.
pub const SPECS: &[SettingSpec] = &[
    // --- server
    SettingSpec {
        key: "server.name",
        label: "Server name",
        doc: "Shown on the login screen, the splash page and the telnet bar.",
        kind: Kind::Text { max: 64 },
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "server.protocol_detect_ms",
        label: "Protocol detection wait",
        doc: "How long a silent connection is given to say what it is.",
        kind: int!(1, 60_000, MS),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "server.greet_silent_telnet",
        label: "Greet silent connections",
        doc: "Send the login screen to a connection that says nothing. Breaks \
              browser logins on the shared port; the telnet-only port is the \
              safe way to greet at once.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "server.max_banner",
        label: "Longest login screen",
        doc: "The most of the master room's text used as the telnet login screen. It goes to every connection before anybody has logged in.",
        kind: int!(256, 1_048_576, B),
        applies: Applies::Now,
    },
    // --- tls
    SettingSpec {
        key: "tls.enabled",
        label: "Serve TLS",
        doc: "Accept https:// and TLS telnet on the shared port.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "tls.cert",
        label: "Certificate file",
        doc: "The full chain. Leave empty to look for cert.pem beside the server \
              and in the data folder. Goes with the key file.",
        kind: Kind::OptionalPath,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "tls.key",
        label: "Private key file",
        doc: "Leave empty to look for key.pem. Goes with the certificate file.",
        kind: Kind::OptionalPath,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "tls.self_signed",
        label: "Make a certificate if there is none",
        doc: "Without one, TLS is off until a certificate is found.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
    // --- db
    SettingSpec {
        key: "db.journal_flush_secs",
        label: "Journal write interval",
        doc: "How often changes are written to disk.",
        kind: int!(1, 86_400, S),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "db.snapshot_hour",
        label: "Daily snapshot hour",
        doc: "Hour of the day (0-23, UTC) the whole world is written out.",
        kind: int!(0, 23, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "db.sync_writes",
        label: "Force writes to disk",
        doc: "Wait for the disk after every journal and history write. Safer \
              through a power cut, slower.",
        kind: Kind::Bool,
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "db.keep_snapshots",
        label: "Snapshots kept",
        doc: "Daily snapshots kept; older ones are deleted after each new one is written. 0 keeps them all.",
        kind: int!(0, 3_650, N),
        applies: Applies::Now,
    },
    // --- script
    SettingSpec {
        key: "script.tick_ms",
        label: "Script tick",
        doc: "How often waiting scripts are given a turn.",
        kind: int!(1, 10_000, MS),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "script.max_ops_per_tick",
        label: "Steps per tick, all scripts",
        doc: "Work every script together may do in one tick.",
        kind: int!(1, 10_000_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.max_ops_per_process",
        label: "Steps per script run",
        doc: "Work one run of a script may do before it is stopped.",
        kind: int!(1, 1_000_000_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.max_recursion_depth",
        label: "Call depth",
        doc: "How deeply a script's functions may call one another.",
        kind: int!(1, 1024, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.max_ops_per_statement",
        label: "Steps per statement",
        doc: "Work one statement may do before it is stopped.",
        kind: int!(1, 100_000_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.max_queue_per_object",
        label: "Waiting runs per object",
        doc: "Runs one object may have queued at once.",
        kind: int!(1, 100_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.top_speed",
        label: "Script turn size",
        doc: "Statements a script of the best priority runs before the next \
              ready one gets a turn; slower priorities get their share. Not a \
              speed limit — turns go round until the steps-per-tick budget is \
              spent — only how finely a busy tick is shared out.",
        kind: int!(1, 100_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.max_output_lines",
        label: "Lines a script may say",
        doc: "Lines one object's scripts may say before they are stopped, so a loop cannot flood the room.",
        kind: int!(1, 1_000_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "script.max_size",
        label: "Largest script",
        doc: "The largest script, or attribute saved from the web editor.",
        kind: int!(1_024, 8 * 1_024 * 1_024, B),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "script.net_timeout_secs",
        label: "Network timeout",
        doc: "How long a script's request to another server may take.",
        kind: int!(1, 3_600, S),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "script.net_max_response_bytes",
        label: "Largest network reply",
        doc: "The most a script may read back from another server.",
        kind: int!(1, 1_073_741_824, B),
        applies: Applies::Reload,
    },
    // --- web
    SettingSpec {
        key: "web.dev_root",
        label: "Serve the page from a folder",
        doc: "For working on the page: serve web/ from this folder instead of \
              the copy built into the server. Leave empty normally.",
        kind: Kind::OptionalPath,
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "web.session_ttl_secs",
        label: "Login lifetime",
        doc: "How long a browser stays logged in.",
        kind: int!(60, 31_536_000, S),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "web.reconnect_grace_secs",
        label: "Dropped page grace",
        doc: "How long a page whose connection dropped is waited for before its \
              character leaves.",
        kind: int!(0, 86_400, S),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "web.closed_grace_secs",
        label: "Closed page grace",
        doc: "How long a page that was closed is waited for.",
        kind: int!(0, 86_400, S),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "web.keepalive_secs",
        label: "Keepalive interval",
        doc: "How often a quiet page is asked whether it is still there.",
        kind: int!(1, 3_600, S),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "web.dead_after_secs",
        label: "Silent page timeout",
        doc: "Silence after which a page counts as gone. Longer than the \
              keepalive interval.",
        kind: int!(2, 86_400, S),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "web.max_upload_bytes",
        label: "Largest picture upload",
        doc: "The most a picture may weigh when it is uploaded.",
        kind: int!(1_024, 1_073_741_824, B),
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "web.max_upload_pixels",
        label: "Largest picture, in pixels",
        doc: "Width times height, decoded.",
        kind: int!(1, 1_000_000_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "web.max_animation_bytes",
        label: "Largest animation",
        doc: "The most an animated picture may weigh once stored.",
        kind: int!(1_024, 1_073_741_824, B),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "web.animation_edge",
        label: "Animation size",
        doc: "Longest side an animation is kept at, in pixels.",
        kind: int!(16, 4_096, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "web.max_animation_frames",
        label: "Animation frames",
        doc: "The most frames an animation may keep.",
        kind: int!(1, 10_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "web.max_upload_audio_bytes",
        label: "Largest sound upload",
        doc: "The most a sound may weigh when it is uploaded.",
        kind: int!(1_024, 1_073_741_824, B),
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "web.max_upload_video_bytes",
        label: "Largest video upload",
        doc: "The most a video may weigh when it is uploaded.",
        kind: int!(1_024, 1_073_741_824, B),
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "web.public_url",
        label: "Public address",
        doc: "This server's address as people outside reach it, for links sent \
              as text. Empty to leave links out.",
        kind: Kind::Text { max: 512 },
        applies: Applies::Reload,
    },
    // --- world
    SettingSpec {
        key: "world.default_home",
        label: "Default home",
        doc: "The room (by number) where new characters appear and homeless \
              things land.",
        kind: int!(0, i32::MAX as i64, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "world.pending_pictures_per_player",
        label: "Pictures waiting per person",
        doc: "How many pictures one person may have waiting for approval.",
        kind: int!(0, 1_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "world.pending_sounds_per_player",
        label: "Sounds waiting per person",
        doc: "How many sounds one person may have waiting for approval.",
        kind: int!(0, 1_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "world.icons_before_crowd",
        label: "People before a crowd",
        doc: "Above this many people in a room, their icons fold into a crowd.",
        kind: int!(1, 1_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "world.crowd_individual",
        label: "People kept out of the crowd",
        doc: "How many of the least idle keep an icon of their own.",
        kind: int!(0, 1_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "world.crowd_thumbnails",
        label: "Faces on the crowd",
        doc: "Faces drawn on the crowd icon itself.",
        kind: int!(0, 16, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "world.map_radius",
        label: "Map radius",
        doc: "Rooms shown each way from the middle of the map, before anybody \
              zooms.",
        kind: int!(1, 5, N),
        applies: Applies::Now,
    },
    // --- caption
    SettingSpec {
        key: "caption.command",
        label: "Picture describer",
        doc: "A program on the server's machine that describes pictures. Empty \
              turns describing off.",
        kind: Kind::Text { max: 1_024 },
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.args",
        label: "Its arguments",
        doc: "Must mention {image}; may mention {prompt}.",
        kind: Kind::Words,
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.prompt",
        label: "What it is asked",
        doc: "The request handed to the describer as {prompt}.",
        kind: Kind::Text { max: 4_000 },
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.timeout_secs",
        label: "Describer timeout",
        doc: "How long one description may take.",
        kind: int!(1, 3_600, S),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.max_chars",
        label: "Longest description",
        doc: "Characters of a description that are kept.",
        kind: int!(1, 100_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.sound_command",
        label: "Sound describer",
        doc: "A program that describes recordings. Empty turns it off.",
        kind: Kind::Text { max: 1_024 },
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.sound_args",
        label: "Its arguments",
        doc: "Must mention {sound}; may mention {prompt}.",
        kind: Kind::Words,
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "caption.sound_prompt",
        label: "What it is asked",
        doc: "The request handed to the sound describer as {prompt}.",
        kind: Kind::Text { max: 4_000 },
        applies: Applies::Reload,
    },
    // --- transfer
    SettingSpec {
        key: "transfer.command",
        label: "File checker",
        doc: "A program that checks a file before it is offered to anybody, \
              such as clamdscan. Empty turns sending files off.",
        kind: Kind::Text { max: 1_024 },
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "transfer.args",
        label: "Its arguments",
        doc: "Must mention {file}.",
        kind: Kind::Words,
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "transfer.timeout_secs",
        label: "Checker timeout",
        doc: "How long checking one file may take.",
        kind: int!(1, 3_600, S),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "transfer.max_bytes",
        label: "Largest file",
        doc: "The most one file sent to somebody may weigh.",
        kind: int!(1_024, 80 * 1_024 * 1_024 - 64 * 1_024, B),
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "transfer.expire_secs",
        label: "Offer lifetime",
        doc: "How long a file waits to be accepted.",
        kind: int!(60, 31_536_000, S),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "transfer.outstanding_per_sender",
        label: "Offers per person",
        doc: "Files one person may have waiting to be accepted.",
        kind: int!(1, 1_000, N),
        applies: Applies::Reload,
    },
    // --- download
    SettingSpec {
        key: "download.command",
        label: "Downloader",
        doc: "A program such as yt-dlp that copies a video YouTube will not \
              play elsewhere. Empty turns copies off.",
        kind: Kind::Text { max: 1_024 },
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "download.keep",
        label: "Keep",
        doc: "What a copy keeps by default.",
        kind: Kind::Choice(&["audio", "video"]),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "download.max_height",
        label: "Tallest video",
        doc: "Video copies are kept no taller than this, in pixels.",
        kind: int!(144, 4_320, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "download.max_minutes",
        label: "Longest video",
        doc: "Longer videos are not copied.",
        kind: int!(1, 1_440, "minutes"),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "download.timeout_secs",
        label: "Download timeout",
        doc: "How long one copy may take.",
        kind: int!(1, 86_400, S),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "download.extra_args",
        label: "Extra arguments",
        doc: "Handed to the downloader as they are.",
        kind: Kind::Words,
        applies: Applies::Reload,
    },
    // --- doom
    SettingSpec {
        key: "doom.wad",
        label: "Game data",
        doc: "A Doom II IWAD. Empty uses Freedoom in the data folder, fetched \
              the first time somebody plays.",
        kind: Kind::OptionalPath,
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "doom.program",
        label: "Doom program",
        doc: "Empty uses gom-doom beside the server.",
        kind: Kind::Path,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "doom.fps",
        label: "Pictures a second",
        doc: "At most. Fewer is less to send.",
        kind: int!(1, 35, N),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "doom.skill",
        label: "Skill",
        doc: "1 to 5, as the game's menu counts them. 3 is Hurt me plenty.",
        kind: int!(1, 5, N),
        applies: Applies::Gate,
    },
    // --- mail
    SettingSpec {
        key: "mail.mailbox_cap",
        label: "Letters kept per person",
        doc: "The oldest are let go past this.",
        kind: int!(1, 100_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.attachment_days",
        label: "Attachment lifetime",
        doc: "Days a file sent with a letter is kept.",
        kind: int!(1, 3_650, "days"),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.max_attachment_bytes",
        label: "Largest attachment",
        doc: "The most one file sent with a letter may weigh.",
        kind: int!(1_024, 80 * 1_024 * 1_024 - 64 * 1_024, B),
        applies: Applies::GateAndReload,
    },
    SettingSpec {
        key: "mail.max_attachments",
        label: "Attachments per letter",
        doc: "",
        kind: int!(0, 100, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.max_letter_bytes",
        label: "Largest letter",
        doc: "A letter and everything sent with it.",
        kind: int!(1_024, 1_073_741_824, B),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.per_ten_minutes",
        label: "Letters per ten minutes",
        doc: "How many letters one person may send in ten minutes.",
        kind: int!(1, 10_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.max_subject",
        label: "Longest subject",
        doc: "Characters in a letter's subject.",
        kind: int!(1, 10_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.max_body",
        label: "Longest letter",
        doc: "Characters in a letter.",
        kind: int!(1, 1_000_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "mail.max_recipients",
        label: "People per letter",
        doc: "The most people one letter may go to.",
        kind: int!(1, 10_000, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "login.max_attempts",
        label: "Wrong passwords allowed",
        doc: "Wrong passwords on one connection before it is closed.",
        kind: int!(1, 100, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "login.min_password",
        label: "Shortest password",
        doc: "The shortest password a character may be given. Existing passwords are not affected.",
        kind: int!(1, 128, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "login.max_name",
        label: "Longest name",
        doc: "The longest name a new character may have.",
        kind: int!(3, 64, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "login.max_guests",
        label: "Guests at once",
        doc: "How many people may be a guest at the same time. 0 turns guests off.",
        kind: int!(0, 100, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "login.history_lines",
        label: "Logins remembered",
        doc: "Logins listed on each character's own sheet.",
        kind: int!(0, 1_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "login.new_profile",
        label: "New characters' profile",
        doc: "The profile a new character is given. Must be a profile that exists.",
        kind: Kind::Text { max: 32 },
        applies: Applies::Now,
    },
    SettingSpec {
        key: "login.remember_name_days",
        label: "Remember the last name for",
        doc: "How long a browser remembers the name last typed at the login page, when the box to remember it is ticked.",
        kind: int!(1, 3_650, "days"),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "speech.edit_window_secs",
        label: "Editing what was said",
        doc: "How long whoever said something may still change it.",
        kind: int!(0, 86_400, S),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "history.keep_days",
        label: "History kept",
        doc: "Days of speech, connections and admin actions kept for the History window.",
        kind: int!(1, 3_650, "days"),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "news.bell_items",
        label: "Items on the bell",
        doc: "The most the bell's list shows at once.",
        kind: int!(1, 1_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "notes.max_line",
        label: "Longest line added to a note",
        doc: "By somebody who does not own the note.",
        kind: int!(1, 100_000, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "notes.max_note",
        label: "Longest note, added to by others",
        doc: "A note stops taking lines from other people past this.",
        kind: int!(1_024, 16 * 1_024 * 1_024, B),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "media.quality",
        label: "Picture quality",
        doc: "JPEG quality pictures are stored at. Higher is sharper and larger. Pictures already stored are not changed.",
        kind: int!(1, 100, N),
        applies: Applies::Reload,
    },
    SettingSpec {
        key: "terminal.history",
        label: "Lines to walk back through",
        doc: "Lines the split telnet screen remembers for the arrow keys.",
        kind: int!(0, 10_000, N),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "terminal.max_waiting",
        label: "Rows held for More",
        doc: "Rows the split telnet screen holds while paused; past this the oldest are let go.",
        kind: int!(100, 1_000_000, N),
        applies: Applies::Gate,
    },
    // --- security
    SettingSpec {
        key: "security.bans",
        label: "Ban scanners",
        doc: "Ban an address that asks for a URL GOM never serves, such as \
              wp-login.php or cgi-bin. Off keeps the list of bans but \
              enforces nothing.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "security.ban_hours",
        label: "Ban length",
        doc: "How long a banned address stays out. Bans placed earlier keep \
              the length they were given.",
        kind: int!(1, 8_760, "hours"),
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "security.ban_patterns",
        label: "Banned URL text",
        doc: "A request whose path has any of these in it is banned on \
              sight, whatever the case. The server adds new ones it learns \
              when learning is on. @bans lists who they have caught.",
        kind: Kind::Words,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "security.never_ban",
        label: "Never ban",
        doc: "Addresses never banned, whatever they ask for. * matches \
              anything, so 192.168.2.* is a neighbourhood. Keep the loopback \
              here: it is the way back in if an admin bans their own address.",
        kind: Kind::Words,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "security.learn",
        label: "Learn new probes",
        doc: "When several different addresses ask for one new suspect URL \
              shape — an extension or dotfile GOM has no use for — add it to \
              the banned text by itself.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "security.learn_after",
        label: "Addresses before learning",
        doc: "How many different addresses must probe one new shape before \
              it is stored. The ones that taught it are banned when it is.",
        kind: int!(1, 100, N),
        applies: Applies::Gate,
    },
    // --- radio
    SettingSpec {
        key: "radio.enabled",
        label: "Radio",
        doc: "Internet radio in the Media Player: stations found in a public \
              directory, relayed by the server to everyone in the room.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
    SettingSpec {
        key: "radio.directory",
        label: "Station directory",
        doc: "Where stations are searched for. Radio Browser is free and \
              needs no key.",
        kind: Kind::Text { max: 256 },
        applies: Applies::Now,
    },
    SettingSpec {
        key: "radio.max_rooms",
        label: "Rooms on air at once",
        doc: "Each room relaying a station costs one upstream connection.",
        kind: int!(1, 64, N),
        applies: Applies::Now,
    },
    SettingSpec {
        key: "radio.allow_private",
        label: "Allow private addresses",
        doc: "Let stations live on private and loopback addresses, for an \
              Icecast of your own on the LAN. Off, every station must be on \
              the public internet — the safe setting, since station \
              addresses are picked by players.",
        kind: Kind::Bool,
        applies: Applies::Gate,
    },
];

/// The setting at this key.
pub fn spec(key: &str) -> Option<&'static SettingSpec> {
    SPECS.iter().find(|s| s.key == key)
}

/// A path into the config's JSON tree.
fn pointer(key: &str) -> String {
    format!("/{}", key.replace('.', "/"))
}

/// The config as a tree.
fn tree(config: &Config) -> Value {
    serde_json::to_value(config).expect("a config is always representable")
}

/// One setting's value. `null` for a path left unset.
pub fn get(config: &Config, key: &str) -> Value {
    tree(config).pointer(&pointer(key)).cloned().unwrap_or(Value::Null)
}

/// Every changeable setting's value, as stored.
pub fn values_of(config: &Config) -> Map<String, Value> {
    let tree = tree(config);
    SPECS
        .iter()
        .map(|s| {
            let value = tree.pointer(&pointer(s.key)).cloned().unwrap_or(Value::Null);
            (s.key.to_string(), value)
        })
        .collect()
}

/// Put `value` at `key` in a tree, making the section if it is missing.
fn place(tree: &mut Value, key: &str, value: Value) {
    let (section, field) = key.split_once('.').unwrap_or(("", key));
    let Some(root) = tree.as_object_mut() else { return };
    let section = root
        .entry(section.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(section) = section.as_object_mut() {
        section.insert(field.to_string(), value);
    }
}

/// `base`, with these values laid over it. Keys that are not settings are
/// ignored; a value of the wrong shape is an error naming its key.
pub fn overlay(base: &Config, values: &Map<String, Value>) -> Result<Config, String> {
    let mut tree = tree(base);
    for (key, value) in values {
        if spec(key).is_some() {
            place(&mut tree, key, value.clone());
        }
    }
    serde_json::from_value(tree).map_err(|e| format!("a setting has the wrong shape: {e}"))
}

/// What somebody typed or the page sent, as the value the config holds — or
/// why it cannot be.
///
/// Accepts the page's JSON and `@config`'s text alike, so the two cannot
/// disagree about what a setting will take.
pub fn parse(spec: &SettingSpec, input: &Value) -> Result<Value, String> {
    let text = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Null => Some(String::new()),
            _ => None,
        }
    };
    match spec.kind {
        Kind::Bool => match input {
            Value::Bool(b) => Ok(Value::Bool(*b)),
            other => match text(other).unwrap_or_default().trim().to_lowercase().as_str() {
                "on" | "yes" | "true" | "1" => Ok(Value::Bool(true)),
                "off" | "no" | "false" | "0" => Ok(Value::Bool(false)),
                _ => Err(format!("{} is on or off.", spec.key)),
            },
        },
        Kind::Int { min, max, unit } => {
            let n = match input {
                Value::Number(n) => n.as_i64(),
                other => text(other).and_then(|t| t.trim().replace('_', "").parse::<i64>().ok()),
            }
            .ok_or_else(|| format!("{} is a whole number.", spec.key))?;
            if n < min || n > max {
                let unit = if unit.is_empty() { String::new() } else { format!(" {unit}") };
                return Err(format!("{} must be from {min} to {max}{unit}.", spec.key));
            }
            Ok(Value::from(n))
        }
        Kind::Text { max } => {
            let t = text(input).ok_or_else(|| format!("{} is text.", spec.key))?;
            if t.chars().count() > max {
                return Err(format!("{} may be at most {max} characters.", spec.key));
            }
            if t.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
                return Err(format!("{} may not hold control characters.", spec.key));
            }
            Ok(Value::String(t))
        }
        Kind::Choice(choices) => {
            let t = text(input).unwrap_or_default().trim().to_lowercase();
            if choices.contains(&t.as_str()) {
                Ok(Value::String(t))
            } else {
                Err(format!("{} is one of: {}.", spec.key, choices.join(", ")))
            }
        }
        Kind::Words => {
            let words: Vec<String> = match input {
                Value::Array(items) => items
                    .iter()
                    .map(|v| v.as_str().map(str::to_string))
                    .collect::<Option<_>>()
                    .ok_or_else(|| format!("{} is a list of words.", spec.key))?,
                other => {
                    let t = text(other).unwrap_or_default();
                    let t = t.trim();
                    if t.starts_with('[') {
                        serde_json::from_str(t).map_err(|_| {
                            format!("{} is a list of words, or [\"one\", \"two\"].", spec.key)
                        })?
                    } else {
                        t.split_whitespace().map(str::to_string).collect()
                    }
                }
            };
            Ok(Value::from(words))
        }
        Kind::Path | Kind::OptionalPath => {
            let t = text(input).ok_or_else(|| format!("{} is a path.", spec.key))?;
            let t = t.trim().to_string();
            if t.chars().any(char::is_control) {
                return Err(format!("{} may not hold control characters.", spec.key));
            }
            if t.is_empty() && spec.kind == Kind::OptionalPath {
                Ok(Value::Null)
            } else {
                Ok(Value::String(t))
            }
        }
    }
}

/// A value as a person reads it.
pub fn show(value: &Value) -> String {
    match value {
        Value::Null => "(not set)".into(),
        Value::Bool(true) => "on".into(),
        Value::Bool(false) => "off".into(),
        Value::String(s) if s.is_empty() => "(empty)".into(),
        Value::String(s) => s.clone(),
        Value::Array(items) if items.is_empty() => "(none)".into(),
        Value::Array(items) => items
            .iter()
            .map(|v| {
                let w = v.as_str().unwrap_or_default();
                if w.is_empty() || w.contains(char::is_whitespace) {
                    format!("{w:?}")
                } else {
                    w.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

/// One line of a summary.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub key: &'static str,
    pub label: &'static str,
    pub old: Value,
    pub new: Value,
    pub applies: Applies,
}

impl Change {
    pub fn line(&self) -> String {
        format!(
            "{} ({}): {} → {}, {}",
            self.label,
            self.key,
            show(&self.old),
            show(&self.new),
            self.applies.says()
        )
    }
}

/// The outcome of asking for some changes: the new config and what differs.
pub struct Applied {
    pub config: Config,
    pub changes: Vec<Change>,
}

/// Check a set of requested changes against `current`, all or nothing.
///
/// Each value is parsed against its setting, then the whole result is passed
/// through [`Config::validate`], so a combination that is wrong together — a
/// keepalive longer than the timeout it is meant to beat — is refused as the
/// file would refuse it.
pub fn apply(current: &Config, requested: &Map<String, Value>) -> Result<Applied, String> {
    let mut parsed = Map::new();
    for (key, raw) in requested {
        if let Some((_, _)) = FILE_ONLY.iter().find(|(k, _)| k == key) {
            return Err(format!("{key} is set in gom.toml, not here."));
        }
        let spec = spec(key).ok_or_else(|| format!("There is no setting called {key}."))?;
        parsed.insert(key.clone(), parse(spec, raw)?);
    }
    let config = overlay(current, &parsed)?;
    config.validate().map_err(|e| format!("{e:#}"))?;
    let mut changes = Vec::new();
    for spec in SPECS {
        let old = get(current, spec.key);
        let new = get(&config, spec.key);
        if old != new {
            changes.push(Change {
                key: spec.key,
                label: spec.label,
                old,
                new,
                applies: spec.applies,
            });
        }
    }
    Ok(Applied { config, changes })
}

/// The settings the world runs with: the file's, with what the database holds
/// laid over them.
///
/// The first time a world is started without any, the file's values are
/// written into it, so a server that had been configured by file goes on
/// behaving exactly as it did — and from then on the database is what counts.
/// A value in the file that disagrees with the database is said once in the
/// log, so an operator who edits the file and sees nothing change is told why.
///
/// A stored set that will not validate — which nothing in the game can write,
/// but a hand-edited database could hold — is reported and the file's values
/// used instead, rather than a world that will not start.
pub fn effective(file: &Config, world: &mut World) -> Config {
    let stored = world
        .attr_value(Dbref::MASTER, ATTR)
        .map(str::to_string)
        .unwrap_or_default();
    if stored.trim().is_empty() {
        let seeded = Value::Object(values_of(file)).to_string();
        if let Err(e) = world.set_attr_internal(Dbref::MASTER, ATTR, &seeded) {
            tracing::error!(error = %e, "could not keep the server settings in the database");
        } else {
            tracing::info!(
                settings = SPECS.len(),
                "server settings moved from gom.toml into the database"
            );
        }
        return file.clone();
    }
    let values: Map<String, Value> = match serde_json::from_str(&stored) {
        Ok(Value::Object(map)) => map,
        _ => {
            tracing::error!("the stored server settings are unreadable; using gom.toml's");
            return file.clone();
        }
    };
    // One at a time, so a single bad value costs that value and not the rest.
    let mut good = Map::new();
    for (key, value) in &values {
        let Some(spec) = spec(key) else { continue };
        let mut trial = good.clone();
        trial.insert(key.clone(), value.clone());
        match overlay(file, &trial) {
            Ok(_) => {
                good.insert(key.clone(), value.clone());
            }
            Err(e) => tracing::error!(setting = spec.key, error = %e, "stored setting ignored"),
        }
    }
    let config = match overlay(file, &good) {
        Ok(config) => config,
        Err(e) => {
            tracing::error!(error = %e, "the stored server settings are unusable; using gom.toml's");
            return file.clone();
        }
    };
    if let Err(e) = config.validate() {
        tracing::error!(error = %format!("{e:#}"), "the stored server settings do not validate; using gom.toml's");
        return file.clone();
    }
    let defaults = Config::default();
    for spec in SPECS {
        let from_file = get(file, spec.key);
        if from_file != get(&defaults, spec.key) && from_file != get(&config, spec.key) {
            tracing::warn!(
                setting = spec.key,
                "gom.toml's value is ignored: this is set in the game now (Admin → Server Settings, or @config)"
            );
        }
    }
    config
}

/// Keep a set of settings in the database.
pub fn store(world: &mut World, config: &Config) -> Result<(), String> {
    let text = Value::Object(values_of(config)).to_string();
    world
        .set_attr_internal(Dbref::MASTER, ATTR, &text)
        .map_err(|e| format!("{e}"))
}

/// The editor's view of every setting.
pub fn event(config: &Config) -> Value {
    let defaults = Config::default();
    let sections: Vec<Value> = SECTIONS
        .iter()
        .filter_map(|(id, name)| {
            let mut rows: Vec<Value> = SPECS
                .iter()
                .filter(|s| s.section() == *id)
                .map(|s| {
                    let (kind, extra) = match s.kind {
                        Kind::Bool => ("bool", serde_json::json!({})),
                        Kind::Int { min, max, unit } => {
                            ("int", serde_json::json!({ "min": min, "max": max, "unit": unit }))
                        }
                        Kind::Text { max } => ("text", serde_json::json!({ "max": max })),
                        Kind::Choice(choices) => ("choice", serde_json::json!({ "choices": choices })),
                        Kind::Words => ("words", serde_json::json!({})),
                        Kind::Path => ("path", serde_json::json!({})),
                        Kind::OptionalPath => ("path", serde_json::json!({ "optional": true })),
                    };
                    let mut row = serde_json::json!({
                        "key": s.key,
                        "label": s.label,
                        "doc": s.doc,
                        "kind": kind,
                        "value": get(config, s.key),
                        "default": get(&defaults, s.key),
                        "applies": s.applies.word(),
                        "when": s.applies.says(),
                    });
                    if let (Some(row), Some(extra)) = (row.as_object_mut(), extra.as_object()) {
                        row.extend(extra.clone());
                    }
                    row
                })
                .collect();
            rows.extend(FILE_ONLY.iter().filter(|(k, _)| k.starts_with(&format!("{id}."))).map(
                |(key, doc)| {
                    serde_json::json!({
                        "key": key,
                        "label": key.split('.').nth(1).unwrap_or(key),
                        "doc": doc,
                        "kind": "file",
                        "value": get(config, key),
                    })
                },
            ));
            (!rows.is_empty()).then(|| serde_json::json!({ "id": id, "name": name, "rows": rows }))
        })
        .collect();
    serde_json::json!({ "type": "settings", "sections": sections })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every leaf of a JSON tree, as `section.field`.
    fn leaves(value: &Value, prefix: &str, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    leaves(v, &key, out);
                }
            }
            _ => out.push(prefix.to_string()),
        }
    }

    #[test]
    fn every_field_of_the_config_has_been_given_a_home() {
        // A field added to `Config` has to be decided about: changeable in
        // the game, or kept in the file for a reason. Neither is a default.
        let mut all = Vec::new();
        leaves(&tree(&Config::default()), "", &mut all);
        for key in all {
            let placed = spec(&key).is_some()
                || FILE_ONLY.iter().any(|(k, _)| *k == key)
                || RETIRED.contains(&key.as_str());
            assert!(placed, "{key} is neither a setting, kept in the file, nor retired");
        }
    }

    #[test]
    fn every_setting_is_a_real_field_and_survives_a_round_trip() {
        let config = Config::default();
        let tree = tree(&config);
        for spec in SPECS {
            let section = spec.section();
            assert!(
                SECTIONS.iter().any(|(id, _)| *id == section),
                "{} is in no section the editor shows",
                spec.key
            );
            assert!(
                tree.get(section).is_some(),
                "{} names a section the config does not have",
                spec.key
            );
            let mut one = Map::new();
            one.insert(spec.key.to_string(), get(&config, spec.key));
            assert!(overlay(&config, &one).is_ok(), "{} does not round-trip", spec.key);
        }
    }

    #[test]
    fn every_default_is_inside_its_own_limits() {
        // Otherwise the editor would refuse to save a value the server ships.
        let config = Config::default();
        for spec in SPECS {
            let value = get(&config, spec.key);
            assert!(
                parse(spec, &value).is_ok(),
                "{}'s default {value} is outside its own limits",
                spec.key
            );
        }
    }

    #[test]
    fn a_change_comes_back_with_what_it_was_and_when_it_applies() {
        let config = Config::default();
        let mut ask = Map::new();
        ask.insert("web.session_ttl_secs".into(), Value::from("3600"));
        ask.insert("server.name".into(), Value::from("Elsewhere"));
        let applied = apply(&config, &ask).unwrap();
        assert_eq!(applied.config.web.session_ttl_secs, 3600);
        assert_eq!(applied.config.server.name, "Elsewhere");
        assert_eq!(applied.changes.len(), 2);
        let ttl = applied.changes.iter().find(|c| c.key == "web.session_ttl_secs").unwrap();
        assert_eq!(ttl.old, Value::from(86_400));
        assert_eq!(ttl.applies, Applies::Gate);
        assert!(ttl.line().contains("86400 → 3600"), "{}", ttl.line());
    }

    #[test]
    fn a_value_outside_its_limits_is_refused_with_a_reason() {
        let config = Config::default();
        for (key, value, says) in [
            ("db.snapshot_hour", "24", "from 0 to 23"),
            ("server.greet_silent_telnet", "maybe", "on or off"),
            ("download.keep", "everything", "audio, video"),
            ("server.port", "80", "gom.toml"),
            ("server.nonsense", "1", "no setting"),
        ] {
            let mut ask = Map::new();
            ask.insert(key.into(), Value::from(value));
            let refused = apply(&config, &ask).err().unwrap_or_default();
            assert!(refused.contains(says), "{key}={value}: {refused:?}");
        }
    }

    #[test]
    fn values_that_are_wrong_together_are_refused_together() {
        // Each is fine alone. A keepalive no shorter than the timeout it is
        // meant to beat is what `validate` exists to catch.
        let config = Config::default();
        let mut ask = Map::new();
        ask.insert("web.keepalive_secs".into(), Value::from(60));
        ask.insert("web.dead_after_secs".into(), Value::from(30));
        assert!(apply(&config, &ask).is_err());
    }

    #[test]
    fn words_and_paths_are_read_the_way_they_are_written() {
        let args = spec("caption.args").unwrap();
        assert_eq!(
            parse(args, &Value::from("-m model {image}")).unwrap(),
            serde_json::json!(["-m", "model", "{image}"])
        );
        assert_eq!(
            parse(args, &Value::from(r#"["a b", "{image}"]"#)).unwrap(),
            serde_json::json!(["a b", "{image}"])
        );
        let wad = spec("doom.wad").unwrap();
        assert_eq!(parse(wad, &Value::from("  ")).unwrap(), Value::Null);
        assert_eq!(parse(wad, &Value::from("/x/doom2.wad")).unwrap(), Value::from("/x/doom2.wad"));
    }

    #[test]
    fn a_new_world_takes_the_files_settings_and_keeps_them() {
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("secret-secret")).unwrap();
        let mut file = Config::default();
        file.server.name = "From The File".into();

        let first = effective(&file, &mut world);
        assert_eq!(first.server.name, "From The File");
        assert!(world.attr_value(Dbref::MASTER, ATTR).is_some(), "nothing was kept");

        // The file changes; the database is what counts now.
        let mut later = Config::default();
        later.server.name = "Edited File".into();
        assert_eq!(effective(&later, &mut world).server.name, "From The File");

        // And a change kept in the database is what the next start sees.
        let mut ask = Map::new();
        ask.insert("server.name".into(), Value::from("In The Game"));
        let applied = apply(&first, &ask).unwrap();
        store(&mut world, &applied.config).unwrap();
        assert_eq!(effective(&later, &mut world).server.name, "In The Game");
    }

    #[test]
    fn what_stays_in_the_file_stays_the_files() {
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("secret-secret")).unwrap();
        let mut file = Config::default();
        effective(&file, &mut world);
        // A different port in the file is used: the database never holds it.
        file.server.port = 5000;
        assert_eq!(effective(&file, &mut world).server.port, 5000);
    }

    #[test]
    fn one_bad_stored_value_costs_that_value_and_not_the_rest() {
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("secret-secret")).unwrap();
        world
            .set_attr_internal(
                Dbref::MASTER,
                ATTR,
                r#"{"server.name":"Kept","db.snapshot_hour":"not a number"}"#,
            )
            .unwrap();
        let config = effective(&Config::default(), &mut world);
        assert_eq!(config.server.name, "Kept");
        assert_eq!(config.db.snapshot_hour, Config::default().db.snapshot_hour);
    }

    #[test]
    fn the_editor_is_shown_every_setting_and_what_stays_in_the_file() {
        let event = event(&Config::default());
        let rows: Vec<&Value> = event["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .collect();
        assert_eq!(rows.len(), SPECS.len() + FILE_ONLY.len());
        assert!(rows.iter().any(|r| r["key"] == "server.port" && r["kind"] == "file"));
    }
}
