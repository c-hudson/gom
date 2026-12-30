//! The attribute schema.
//!
//! This table is the single answer to "every object, item, or attribute shall
//! have a default value". One [`AttrSpec`] drives four things at once:
//!
//! 1. the defaults applied when an object is created,
//! 2. validation when someone sets a value,
//! 3. the generated settings window in the GUI, and
//! 4. `help` text.
//!
//! Adding an attribute here makes it exist everywhere. Do not scatter defaults
//! through construction code.

use std::collections::BTreeMap;
use std::fmt;

use super::object::{Attr, AttrFlags, Dbref, ObjType, canon_attr_name, is_reserved_attr_name};
use super::world::World;

/// Which object types an attribute applies to, as a bitmask.
pub mod applies {
    pub const ROOM: u8 = 1 << 0;
    pub const PLAYER: u8 = 1 << 1;
    pub const THING: u8 = 1 << 2;
    pub const EXIT: u8 = 1 << 3;
    pub const ALL: u8 = ROOM | PLAYER | THING | EXIT;
    /// Things that occupy a room and can be looked at.
    pub const TANGIBLE: u8 = ROOM | PLAYER | THING;
}

/// The bit for one object type.
pub fn type_bit(otype: ObjType) -> u8 {
    match otype {
        ObjType::Room => applies::ROOM,
        ObjType::Player => applies::PLAYER,
        ObjType::Thing => applies::THING,
        ObjType::Exit => applies::EXIT,
    }
}

/// What sort of value an attribute holds.
///
/// Values are stored as strings throughout — this drives validation and tells
/// the settings window which editor to render.
/// Bool and Ref have no attribute using them yet; they are here because
/// the settings window in step 7.8 renders one editor per kind.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttrKind {
    /// Free text, may contain newlines. Rendered as a textarea.
    Text,
    /// Single-line text. Rendered as a text input.
    Line,
    /// Whole number, optionally bounded.
    Int { min: i64, max: i64 },
    /// `yes`/`no`. Rendered as a checkbox.
    Bool,
    /// An object reference, `#123`.
    Ref,
    /// One of a fixed set. Rendered as a dropdown.
    Enum(&'static [&'static str]),
}

/// One attribute's schema.
/// The desktop themes a character may wear.
///
/// Here rather than in the page or the view layer, because this is the list the
/// settings window offers, the list `@theme` accepts and the list the browser
/// is told about — and three copies of it would eventually be two.
pub const THEMES: &[&str] = &["aqua", "paper", "xfce", "adwaita", "fluent"];

/// The orders a desktop can lay its icons out in.
///
/// Here for the same reason [`THEMES`] is: the settings window offers this
/// list, the desktop's own Arrange menu offers it, and the server sorts by it.
/// Three copies of it would eventually be two — and the page used to hold the
/// only one, sorting a list the server had just built.
///
/// `default` is the order the server sends, which is by dbref: the order things
/// came into existence. That is not an order anybody chose, which is why the
/// others are on offer.
pub const ARRANGEMENTS: &[&str] = &["default", "name", "arrival"];

/// Whether a telnet connection draws a split screen: off, or on.
pub const VISUALS: &[&str] = &["off", "on"];

/// What a copy downloaded from YouTube into a media player keeps. `default`
/// is whatever the server's `[download] keep` says.
pub const DOWNLOADS: &[&str] = &["default", "audio", "video"];

/// What an object's window shows when it is opened.
///
/// `auto` is the default and has to be: every object in every world gets this
/// attribute at its default the moment the spec is added, so any concrete
/// default would make every picture in the world start showing its stats
/// instead of its picture.
pub const VIEWS: &[&str] = &[
    "auto",
    "properties",
    "folder",
    "list",
    "picture",
    "note",
    "gallery",
    "script",
    "sound",
    // The same window. `sound` is what every jukebox in every world already
    // says, and none of them should stop working because it plays films now.
    "media",
    "profiles",
    "calendar",
    "board",
    "profilefolder",
    // A game of Doom, played in the server; see `net::doom_table`.
    "doom",
    // A mailbox; see `net::mailroom`.
    "messages",
    // The bell: letters and news waiting; see `net::newsroom`.
    "notifications",
    // Server Settings, God's alone; see `crate::settings`.
    "settings",
    // The banned-addresses window, God's alone; see `crate::net::guard`.
    "bans",
];

#[derive(Debug, Clone, Copy)]
pub struct AttrSpec {
    /// Canonical (uppercase) name.
    pub name: &'static str,
    /// Bitmask of object types this applies to.
    pub applies_to: u8,
    pub kind: AttrKind,
    /// Applied at creation to every object of a matching type.
    pub default: &'static str,
    /// Server-maintained. Refused to every writer including God.
    pub internal: bool,
    /// Shown by `help` and in the settings window. Consumed by steps 7.8 and 8.1.
    #[allow(dead_code)]
    pub doc: &'static str,
}

impl AttrSpec {
    pub fn applies(&self, otype: ObjType) -> bool {
        self.applies_to & type_bit(otype) != 0
    }

    /// Attribute flags an object should carry for this spec.
    pub fn flags(&self) -> AttrFlags {
        if self.internal {
            AttrFlags::INTERNAL
        } else {
            AttrFlags::EMPTY
        }
    }

    /// True if a player may change this through normal commands, permissions
    /// permitting. Server-maintained attributes never are.
    #[allow(dead_code)]
    pub fn user_settable(&self) -> bool {
        !self.internal
    }
}

const YES_NO: &[&str] = &["yes", "no"];

/// The schema. Grouped by audience: player-facing first, then the reserved
/// server-maintained namespace.
pub const ATTR_SPECS: &[AttrSpec] = &[
    // ---- Descriptive, settable by whoever controls the object ----
    AttrSpec {
        name: "DESC",
        applies_to: applies::ALL,
        kind: AttrKind::Text,
        default: "You see nothing special.",
        internal: false,
        doc: "What is shown when someone looks at this.",
    },
    AttrSpec {
        name: "SUCC",
        applies_to: applies::ALL,
        kind: AttrKind::Text,
        default: "",
        internal: false,
        doc: "Shown to you when you successfully use this.",
    },
    AttrSpec {
        name: "OSUCC",
        applies_to: applies::ALL,
        kind: AttrKind::Text,
        default: "",
        internal: false,
        doc: "Shown to everyone else when you successfully use this.",
    },
    AttrSpec {
        name: "FAIL",
        applies_to: applies::ALL,
        kind: AttrKind::Text,
        default: "",
        internal: false,
        doc: "Shown to you when you fail to use this.",
    },
    AttrSpec {
        name: "OFAIL",
        applies_to: applies::ALL,
        kind: AttrKind::Text,
        default: "",
        internal: false,
        doc: "Shown to everyone else when you fail to use this.",
    },
    AttrSpec {
        name: "SEX",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "neuter",
        internal: false,
        doc: "Pronoun set used when the world refers to you.",
    },
    // ---- Graphical environment ----
    AttrSpec {
        name: "ICON",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: false,
        doc: "Image shown as this object's desktop icon. Leave it empty and the \
              first letter of the name is drawn instead. Drag a picture onto \
              the icon to set it.",
    },
    AttrSpec {
        name: "ZOOM",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Int { min: 25, max: 400 },
        default: "100",
        internal: false,
        doc: "How large this object's picture is drawn where it stands in for \
              the object \u{2014} its icon, its thumbnail, a room's background \
              \u{2014} as a percentage of the size that just fills that frame. \
              100 fills it; 200 shows half of it, twice as large; 50 draws it \
              at half size, so all of it shows with room around it. Opening \
              the picture itself ignores this and shows the whole thing: \
              nothing is cut from or added to the picture, so this can always \
              be changed back.",
    },
    AttrSpec {
        name: "FOCUS_X",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Int { min: 0, max: 100 },
        default: "50",
        internal: false,
        doc: "Where the picture sits in its icon or thumbnail, across: 0 is \
              the left edge, 100 the right. Above a ZOOM of 100 this chooses \
              which part stays in view; below it, where the smaller picture \
              sits. Opening the picture itself ignores this.",
    },
    AttrSpec {
        name: "FOCUS_Y",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Int { min: 0, max: 100 },
        default: "50",
        internal: false,
        doc: "The same, down: 0 is the top, 100 the bottom.",
    },
    AttrSpec {
        name: "ICON_SIZE",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Int { min: 16, max: 512 },
        default: "64",
        internal: false,
        doc: "Icon edge length in pixels. Picture objects use this to show \
              themselves larger or smaller on the desktop.",
    },
    AttrSpec {
        name: "PICTURE",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: false,
        doc: "Full-size image for a picture object. Double-clicking a picture \
              object shows this and nothing else.",
    },
    AttrSpec {
        name: "BACKGROUND",
        applies_to: applies::ROOM,
        kind: AttrKind::Line,
        default: "",
        internal: false,
        doc: "Background image for this room. Empty means one of the built-in \
              scenes was assigned at creation.",
    },
    AttrSpec {
        name: "SCRIPT",
        applies_to: applies::ALL,
        kind: AttrKind::Text,
        default: "",
        internal: false,
        doc: "GOMTalk that runs when things happen to this object. Set it with \
              @program.",
    },
    AttrSpec {
        name: "THEME",
        applies_to: applies::PLAYER,
        kind: AttrKind::Enum(THEMES),
        default: "aqua",
        internal: false,
        doc: "How this character's desktop looks. Yours to change, and nobody \
              else's business — pick it here or with @theme.",
    },
    AttrSpec {
        name: "ARRANGE",
        applies_to: applies::PLAYER,
        kind: AttrKind::Enum(ARRANGEMENTS),
        default: "default",
        internal: false,
        doc: "The order this character's desktop lays out the things in a room: \
              default, name or arrival. The desktop's own Arrange menu sets it.",
    },
    AttrSpec {
        name: "VISUAL",
        applies_to: applies::PLAYER,
        kind: AttrKind::Enum(VISUALS),
        default: "off",
        internal: false,
        doc: "For playing over telnet without a MUD client: on splits the \
              screen like clay's visual mode, with what is said above a bar \
              and what you type below it, lines wrapped at a word, and a pause \
              with More on the bar when a page has gone by — Tab lets the \
              next page through. It only draws the screen: there are no \
              /commands. No effect on the desktop.",
    },
    AttrSpec {
        name: "VIEW",
        // Things only. A player is a person and opening one shows who they
        // are; a room will want its own list of views one day, and inventing
        // it before anybody has decided what is on it would mean living with
        // the guess.
        applies_to: applies::THING,
        kind: AttrKind::Enum(VIEWS),
        default: "auto",
        internal: false,
        doc: "What opening this shows: a folder of what is inside, a picture, a \
              list, a page of text, or its settings. Auto works it out.",
    },
    AttrSpec {
        name: "DOWNLOAD",
        applies_to: applies::THING,
        kind: AttrKind::Enum(DOWNLOADS),
        default: "default",
        internal: false,
        doc: "What a copy downloaded from YouTube into this media player keeps: \
              its sound, or the video with its sound. Default follows the \
              server's setting.",
    },
    AttrSpec {
        name: "TEXT",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Text,
        default: "",
        internal: false,
        doc: "What is written on this, for something meant to be read — a \
              sign, a book, a letter. Shown when the view is a note. On the \
              master room it is also the screen a telnet connection is greeted \
              with, used exactly as written; leave it empty for the built-in \
              one.",
    },
    AttrSpec {
        name: "CHECKMARKS",
        applies_to: applies::THING,
        kind: AttrKind::Bool,
        default: "no",
        internal: false,
        doc: "For a note: a box beside each line, which whoever controls the note \
              can tick and untick. A tick is kept as [x] at the start of its line.",
    },
    AttrSpec {
        name: "GUEST_ADD",
        applies_to: applies::THING,
        kind: AttrKind::Bool,
        default: "no",
        internal: false,
        doc: "For a note: anybody, guests included, may add lines to the end of it. \
              Only somebody who controls the note may change or remove what is \
              already there.",
    },
    AttrSpec {
        name: "VISIBLE_TO",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: false,
        doc: "Names a command. When set, this object appears as a shortcut only \
              for people allowed to run that command. Empty means everyone sees \
              it.",
    },
    // ---- Reserved namespace: maintained by the server, refused to everyone ----
    // The picture attributes below are why the reserved namespace exists. If a
    // builder could write _PIC_STATE they could approve their own picture, and
    // the whole moderation queue would be decoration.
    AttrSpec {
        name: "_TOOL",
        applies_to: applies::THING,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Marks an object the server keeps up to date, such as the Admin \
              shortcut. Survives renaming, so it is not made twice.",
    },
    AttrSpec {
        name: "_PIC_FULL",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Stored full-size picture, by content hash.",
    },
    AttrSpec {
        name: "_PIC_THUMB",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Stored thumbnail, by content hash.",
    },
    AttrSpec {
        name: "_PIC_BLUR",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Stored blurred stand-in, shown until the picture is approved.",
    },
    AttrSpec {
        name: "_PIC_POSTER",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "For an animated picture, its first frame as a still, by content hash.",
    },
    AttrSpec {
        name: "_PIC_STATE",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Whether the uploaded picture is pending or approved.",
    },
    AttrSpec {
        name: "_PIC_TYPE",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Content type of the stored picture.",
    },
    AttrSpec {
        name: "_PIC_BY",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Who uploaded the picture, so their pending count can be told.",
    },
    AttrSpec {
        name: "_PIC_AT",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "When the picture was uploaded.",
    },
    // ---- Uploaded sound ----
    //
    // The picture attributes above with one deliberate absence: there is no
    // `_SND_BLUR`. A blurred picture still says "a picture is here and nobody
    // has looked at it yet"; a degraded few seconds of audio says less than the
    // filename does, and costs a transcoder to make. A sound that has not been
    // approved simply does not play.
    AttrSpec {
        name: "_CAPTION",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Text,
        default: "",
        internal: true,
        doc: "A description written by looking at the picture, waiting for \
              somebody to accept it into DESC or throw it away.",
    },
    AttrSpec {
        name: "_SND_FULL",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "The uploaded sound, by content hash.",
    },
    AttrSpec {
        name: "_SND_TYPE",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Content type of the stored sound.",
    },
    AttrSpec {
        name: "_SND_STATE",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Whether the uploaded sound is pending or approved. \
              Nothing plays until it is approved.",
    },
    AttrSpec {
        name: "_SND_BY",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Who uploaded the sound, so their pending count can be told.",
    },
    AttrSpec {
        name: "_SND_AT",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "When the sound was uploaded.",
    },
    AttrSpec {
        name: "_SND_NAME",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "What the file was called, for the playlist to show.",
    },
    AttrSpec {
        name: "_SND_FROM",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "The YouTube video a downloaded copy was made from, so the same \
              one is not downloaded into a player twice.",
    },
    AttrSpec {
        name: "_PASSWORD",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Password hash. Changed only through the password command.",
    },
    AttrSpec {
        name: "_PROFILES",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "player",
        internal: true,
        doc: "Permission profiles assigned to this character, space separated.",
    },
    AttrSpec {
        name: "_LAST_HOST",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Host this character last connected from.",
    },
    AttrSpec {
        name: "_LOGIN_HISTORY",
        applies_to: applies::PLAYER,
        kind: AttrKind::Text,
        default: "",
        internal: true,
        doc: "Recent connections, one per line: timestamp, host, outcome.",
    },
    AttrSpec {
        name: "_FAILED_LOGINS",
        applies_to: applies::PLAYER,
        kind: AttrKind::Int { min: 0, max: i64::MAX },
        default: "0",
        internal: true,
        doc: "Failed connection attempts since the last successful one.",
    },
    AttrSpec {
        name: "_LAST_ON",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "When this character last connected.",
    },
    AttrSpec {
        name: "_IDLE_SINCE",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "When this character was last active, written at disconnect. Live \
              idle time comes from the session registry, not from here.",
    },
    AttrSpec {
        name: "_ARRIVED",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "When this character entered its current room. Chooses which faces \
              appear on a crowded room's consolidated icon.",
    },
    AttrSpec {
        name: "_VISITED",
        applies_to: applies::PLAYER,
        kind: AttrKind::Text,
        default: "",
        internal: true,
        doc: "Rooms this character has entered. The map shows only these.",
    },
    AttrSpec {
        name: "_CHORES",
        applies_to: applies::ROOM,
        kind: AttrKind::Text,
        default: "",
        internal: true,
        doc: "Tidying the world owes itself, one chore to a line. Kept on the \
              master room, because it belongs to the world rather than to any \
              object in it.",
    },
    AttrSpec {
        name: "_KEYS",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "Keys this character has moved, as action=key pairs. Only the \
              ones they have changed; the rest are the defaults.",
    },
    AttrSpec {
        name: "_MAP_RADIUS",
        applies_to: applies::PLAYER,
        kind: AttrKind::Line,
        default: "",
        internal: true,
        doc: "How far this character's map reaches, if they have said. Empty \
              means whatever the server was configured with.",
    },
    AttrSpec {
        name: "_UI",
        applies_to: applies::PLAYER,
        kind: AttrKind::Text,
        default: "",
        internal: true,
        doc: "Saved desktop layout: text window size and minimized state.",
    },
    AttrSpec {
        name: "_DX",
        applies_to: applies::TANGIBLE,
        // -1 is not a place. It is how "nobody has put this anywhere" is
        // written, which is what sorting sets for a whole room at once.
        kind: AttrKind::Int { min: -1, max: 100_000 },
        default: "-1",
        internal: true,
        doc: "Where this sits on the desktop, across. Shared: everybody in the \
              room sees a thing in the same place, so arranging a room arranges \
              it for whoever is standing in it. -1 means nobody has placed it \
              and the page may put it where it likes.",
    },
    AttrSpec {
        name: "_DY",
        applies_to: applies::TANGIBLE,
        kind: AttrKind::Int { min: -1, max: 100_000 },
        default: "-1",
        internal: true,
        doc: "The same, down.",
    },
    AttrSpec {
        name: "_GX",
        applies_to: applies::ROOM,
        kind: AttrKind::Int { min: i64::MIN, max: i64::MAX },
        default: "0",
        internal: true,
        doc: "Grid column. Maintained by digging; the grid owns it, not you.",
    },
    AttrSpec {
        name: "_GY",
        applies_to: applies::ROOM,
        kind: AttrKind::Int { min: i64::MIN, max: i64::MAX },
        default: "0",
        internal: true,
        doc: "Grid row. Maintained by digging; the grid owns it, not you.",
    },
    AttrSpec {
        name: "_PLANE",
        applies_to: applies::ROOM,
        kind: AttrKind::Int { min: i64::MIN, max: i64::MAX },
        default: "0",
        internal: true,
        doc: "Which grid plane this room sits on. Rooms only connect within a plane.",
    },
];

/// Why an attribute write was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrError {
    /// Server-maintained. Refused to everyone, God included.
    Internal(String),
    /// Registered, but not for this kind of object.
    WrongType { name: String, otype: ObjType },
    /// Failed its kind's validation.
    BadValue { name: String, reason: String },
    /// A lock, which is set with `@lock` and read as a key, never by hand.
    Lock(String),
}

impl fmt::Display for AttrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttrError::Internal(name) => write!(
                f,
                "{name} is maintained by the server and cannot be set."
            ),
            AttrError::WrongType { name, otype } => {
                write!(f, "{name} does not apply to a {otype}.")
            }
            AttrError::BadValue { name, reason } => write!(f, "{name}: {reason}"),
            AttrError::Lock(name) => {
                write!(f, "{name} is a lock: it is set with @lock and cleared with @unlock.")
            }
        }
    }
}

impl std::error::Error for AttrError {}

/// Look up a spec by name, case-insensitively.
pub fn spec(name: &str) -> Option<&'static AttrSpec> {
    let canon = canon_attr_name(name);
    ATTR_SPECS.iter().find(|s| s.name == canon)
}

/// Every spec that applies to a given object type.
pub fn specs_for(otype: ObjType) -> impl Iterator<Item = &'static AttrSpec> {
    ATTR_SPECS.iter().filter(move |s| s.applies(otype))
}

/// Specs a player could reasonably be offered in a settings window.
/// Consumed by step 7.8.
#[allow(dead_code)]
pub fn settable_specs_for(otype: ObjType) -> impl Iterator<Item = &'static AttrSpec> {
    specs_for(otype).filter(|s| s.user_settable())
}

/// Is this name off limits to every writer?
///
/// True for anything the registry marks internal, and — importantly — for *any*
/// name in the reserved underscore namespace, registered or not. Without the
/// second half, inventing `_ANYTHING` would sidestep the rule.
pub fn is_internal(name: &str) -> bool {
    if is_reserved_attr_name(name) {
        return true;
    }
    spec(name).is_some_and(|s| s.internal)
}

/// The attributes a newly created object of this type starts with.
///
/// Every registered attribute is materialized, including empty ones, so that an
/// object's full surface is visible and editable from the moment it exists
/// rather than appearing only once someone sets it.
pub fn defaults_for(otype: ObjType, owner: Dbref) -> BTreeMap<String, Attr> {
    specs_for(otype)
        .map(|s| {
            (
                s.name.to_string(),
                Attr {
                    value: s.default.to_string(),
                    owner,
                    flags: s.flags(),
                },
            )
        })
        .collect()
}

/// Attributes a tool sets, which the settings window therefore does not show.
///
/// Nobody types these. A picture arrives by being dropped on the thing, and
/// three numbers describing a crop arrive by dragging until it looks right —
/// while the *value* of a picture attribute is an address the server chose
/// (`/picture/42` for an upload, `/assets/…` for art that shipped with it), so
/// a box inviting somebody to edit it by hand is an invitation to break the
/// picture and no way to fix one.
///
/// The window shows the picture and a way to change it instead. `@set` still
/// takes all of them from anybody who would rather type: this hides a row, it
/// does not close a door.
///
/// A list beside the specs rather than a field on each of the forty-one, which
/// would have been forty-one edits to say one thing about three of them.
pub const SET_BY_TOOL: &[&str] = &["ICON", "PICTURE", "ZOOM", "FOCUS_X", "FOCUS_Y"];

/// The attributes locks are kept in, by TinyMUSH's names; see `perm::lock`.
///
/// Registered in the sense that the server knows them, and deliberately not in
/// [`ATTR_SPECS`]: every spec there is given to every object, and nine empty
/// lock rows on everything in every world would be a settings window of
/// nothing. A lock exists on the things somebody has locked, and nowhere else.
///
/// Not writable through `@set`, `&attr`, the settings window or a script.
/// A key names things, and the names are turned into dbrefs from where the
/// person locking is standing — which only `@lock` knows. One way in also
/// means one set of messages about getting it wrong.
pub const LOCK_ATTRS: &[&str] = &[
    "LOCK",
    "ENTERLOCK",
    "LEAVELOCK",
    "PAGELOCK",
    "USELOCK",
    "GIVELOCK",
    "RECEIVELOCK",
    "DROPLOCK",
    "TPORTLOCK",
];

pub fn is_lock_attr(name: &str) -> bool {
    let canon = canon_attr_name(name);
    LOCK_ATTRS.contains(&canon.as_str())
}

/// Every attribute whose value is the name of a blob.
///
/// The one list, because two of them would eventually disagree and the cost of
/// disagreeing is asymmetric in the worst way: an attribute this forgets is an
/// attribute whose bytes a sweep will decide nothing points at and delete. A
/// picture somebody uploaded, gone, because a list in another file was not
/// added to.
///
/// So it lives beside the specs it names, and anything that adds a `_*_FULL`
/// adds it here. The compiler cannot check this — nothing about an
/// [`AttrSpec`] says "this is a hash" — but a test walks the registry and
/// fails on a name that looks like one and is not listed.
pub const HOLDS_BLOB: &[&str] = &["_PIC_FULL", "_PIC_THUMB", "_PIC_BLUR", "_PIC_POSTER", "_SND_FULL"];

/// Whether this attribute's value is the name of a blob.
///
/// Only the test that keeps [`HOLDS_BLOB`] honest asks this today; everything
/// else walks the list. It is here because the question is the list's, and a
/// caller that wanted to ask it about one name should not have to know that.
#[cfg(test)]
pub fn holds_blob(name: &str) -> bool {
    HOLDS_BLOB.contains(&name)
}

/// How far a picture may be zoomed, as the registry has it.
///
/// Asked of the spec rather than written down again: the settings table, the
/// picture editor's slider and its wheel all clamp to this, and the one place
/// that decides is the same place that refuses a number outside it.
pub fn zoom_range() -> (i64, i64) {
    match spec("ZOOM").map(|s| s.kind) {
        Some(AttrKind::Int { min, max }) => (min, max),
        // The spec is in this file and is an Int; this arm exists so that
        // changing it to something else is a wrong answer rather than a panic.
        _ => (0, 0),
    }
}

pub fn set_by_tool(name: &str) -> bool {
    SET_BY_TOOL.contains(&name)
}

/// Which window opens when somebody asks to change this attribute.
///
/// Three, and the page can draw all three: the script editor for a script, the
/// picture editor for anything that describes a picture, and the plain value
/// editor for everything else. Said here rather than in the page, where it was
/// a fourth list of picture attributes kept in step with this file by hand.
///
/// `BACKGROUND` belongs with the picture attributes here and not in
/// [`SET_BY_TOOL`]: a room's background is *chosen* with the picture editor,
/// and it still keeps a row in the settings table, which is what that list is
/// about.
pub fn editor_window(name: &str) -> &'static str {
    match name {
        "SCRIPT" => "script",
        "BACKGROUND" => "picture",
        other if set_by_tool(other) => "picture",
        _ => "value",
    }
}

/// Give every object the registry attributes it does not yet have.
///
/// `defaults_for` runs when an object is *created*, which is exactly right for
/// an object created after the attribute existed and no use at all to one
/// created before it. Every attribute added to the registry since a world was
/// made is therefore missing from everything in it — and the settings window
/// lists what an object *has*, so the attribute is not merely at its default,
/// it is invisible. That is how God ended up with no theme to pick.
///
/// Run on every start, like `profile::seed` and `seed_admin_tools`, and for the
/// same reason: a world made before a thing existed should gain it rather than
/// quietly lacking it.
///
/// Only ever **adds**. A value somebody has set is theirs, and an attribute
/// whose spec has since been removed is left alone rather than deleted —
/// forgetting a rule is not a reason to throw away what people wrote under it.
pub fn apply_missing_defaults(world: &mut World) -> usize {
    let missing: Vec<(Dbref, &'static AttrSpec)> = world
        .iter()
        .flat_map(|object| {
            specs_for(object.otype)
                .filter(|spec| !object.attrs.contains_key(spec.name))
                .map(move |spec| (object.id, spec))
        })
        .collect();

    let mut added = 0;
    for (id, spec) in missing {
        if world.set_attr_internal(id, spec.name, spec.default).is_ok() {
            added += 1;
        }
    }
    added
}

/// Check a proposed value against the schema.
///
/// This is the validation half only. It says nothing about whether the *actor*
/// is allowed to write here — that is `perm::can`, added in phase 5.
pub fn validate(name: &str, otype: ObjType, value: &str) -> Result<(), AttrError> {
    let canon = canon_attr_name(name);

    if is_internal(&canon) {
        return Err(AttrError::Internal(canon));
    }
    if is_lock_attr(&canon) {
        return Err(AttrError::Lock(canon));
    }

    // An unregistered name is a user-defined attribute: free-form text, no
    // schema to check it against. Scripts rely on being able to invent these.
    let Some(spec) = spec(&canon) else {
        return Ok(());
    };

    if !spec.applies(otype) {
        return Err(AttrError::WrongType { name: canon, otype });
    }

    check_kind(&canon, spec.kind, value)
}

fn check_kind(name: &str, kind: AttrKind, value: &str) -> Result<(), AttrError> {
    let bad = |reason: String| {
        Err(AttrError::BadValue {
            name: name.to_string(),
            reason,
        })
    };

    match kind {
        AttrKind::Text => Ok(()),
        AttrKind::Line => {
            if value.contains(['\n', '\r']) {
                bad("must be a single line".to_string())
            } else {
                Ok(())
            }
        }
        AttrKind::Int { min, max } => match value.trim().parse::<i64>() {
            Ok(n) if n < min || n > max => {
                bad(format!("must be between {min} and {max}, got {n}"))
            }
            Ok(_) => Ok(()),
            Err(_) => bad(format!("must be a whole number, got \"{value}\"")),
        },
        AttrKind::Bool => {
            if YES_NO.iter().any(|v| value.trim().eq_ignore_ascii_case(v)) {
                Ok(())
            } else {
                bad(format!("must be yes or no, got \"{value}\""))
            }
        }
        AttrKind::Ref => match value.trim().parse::<Dbref>() {
            Ok(_) => Ok(()),
            Err(_) => bad(format!("must be an object reference like #7, got \"{value}\"")),
        },
        AttrKind::Enum(options) => {
            if options.iter().any(|o| value.trim().eq_ignore_ascii_case(o)) {
                Ok(())
            } else {
                bad(format!(
                    "must be one of {}, got \"{value}\"",
                    options.join(", ")
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_picture_may_be_zoomed_out_as_well_as_in() {
        // 100 is "just fills the frame", so the interesting direction is the
        // one below it: the picture drawn smaller than its box, all of it
        // showing, with room around it. The range used to start at the neutral
        // point, which meant zoom only ever went one way.
        use super::validate;
        use crate::db::object::ObjType;
        for value in ["25", "50", "99", "100", "400"] {
            assert!(
                validate("ZOOM", ObjType::Player, value).is_ok(),
                "ZOOM refused {value}"
            );
        }
        for value in ["24", "0", "401"] {
            assert!(
                validate("ZOOM", ObjType::Player, value).is_err(),
                "ZOOM accepted {value}"
            );
        }
    }

    #[test]
    fn zoom_still_defaults_to_filling_the_frame() {
        // Widening the range must not move the neutral point: every object
        // that has never been framed looks exactly as it did.
        let spec = super::spec("ZOOM").expect("no ZOOM attribute");
        assert_eq!(spec.default, "100");
    }

    #[test]
    fn an_older_world_gains_attributes_it_predates() {
        // The bug this exists for: `THEME` was added long after God, so God
        // had no such attribute — and the settings window lists what an object
        // *has*, so there was no theme to pick. Not at its default: absent.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();

        // Put God back the way an older server left them.
        w.forget_attr(Dbref::GOD, "THEME");
        assert!(w.attr_value(Dbref::GOD, "THEME").is_none());

        let added = apply_missing_defaults(&mut w);
        assert!(added > 0, "nothing was filled in");
        assert_eq!(w.attr_value(Dbref::GOD, "THEME"), Some("aqua"));
    }

    #[test]
    fn filling_in_never_overwrites_what_somebody_chose() {
        // It runs on every start, so a theme picked once must survive every
        // start after it. An "upgrade" that reset everyone's settings would be
        // worse than one that never ran.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        w.set_attr(Dbref::GOD, "THEME", "fluent", Dbref::GOD).unwrap();

        assert_eq!(apply_missing_defaults(&mut w), 0, "there was nothing missing");
        assert_eq!(w.attr_value(Dbref::GOD, "THEME"), Some("fluent"));
    }

    #[test]
    fn a_fresh_world_needs_nothing_filled_in() {
        // Because `defaults_for` already did it at creation. If this ever
        // starts finding something, the two paths have drifted apart.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        assert_eq!(apply_missing_defaults(&mut w), 0);
    }

    #[test]
    fn every_object_gets_only_what_applies_to_its_kind() {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let exit = w
            .create(ObjType::Exit, "out", Dbref::GOD)
            .expect("an exit");
        w.forget_attr(exit, "THEME");
        apply_missing_defaults(&mut w);
        // An exit has no desktop, so it has no theme.
        assert_eq!(w.attr_value(exit, "THEME"), None);
        assert_eq!(w.attr_value(Dbref::GOD, "THEME"), Some("aqua"));
    }
    use super::*;

    const ALL_TYPES: [ObjType; 4] = [
        ObjType::Room,
        ObjType::Player,
        ObjType::Thing,
        ObjType::Exit,
    ];

    #[test]
    fn registry_is_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for s in ATTR_SPECS {
            assert_eq!(
                s.name,
                canon_attr_name(s.name),
                "{} is not in canonical form",
                s.name
            );
            assert!(seen.insert(s.name), "{} appears twice", s.name);
            assert!(s.applies_to != 0, "{} applies to nothing", s.name);
            assert!(!s.doc.is_empty(), "{} has no documentation", s.name);
        }
    }

    #[test]
    fn internal_flag_and_underscore_prefix_agree() {
        // The two markers must never disagree, or the reserved-namespace rule
        // and the registry would enforce different things.
        for s in ATTR_SPECS {
            assert_eq!(
                s.internal,
                is_reserved_attr_name(s.name),
                "{} disagrees about being server-maintained",
                s.name
            );
        }
    }

    #[test]
    fn every_default_satisfies_its_own_kind() {
        // If a default cannot pass validation, freshly created objects start
        // life invalid.
        for s in ATTR_SPECS {
            check_kind(s.name, s.kind, s.default)
                .unwrap_or_else(|e| panic!("default for {} is invalid: {e}", s.name));
        }
    }

    #[test]
    fn defaults_materialize_per_type() {
        for otype in ALL_TYPES {
            let defaults = defaults_for(otype, Dbref::GOD);
            assert!(!defaults.is_empty(), "{otype} got no attributes");

            for (name, attr) in &defaults {
                let s = spec(name).expect("materialized an unregistered attribute");
                assert!(s.applies(otype), "{name} does not apply to {otype}");
                assert_eq!(attr.value, s.default);
                assert_eq!(attr.owner, Dbref::GOD);
                assert_eq!(attr.flags.is_internal(), s.internal);
            }

            // Nothing applicable is left out.
            assert_eq!(defaults.len(), specs_for(otype).count());
        }
    }

    #[test]
    fn defaults_are_type_appropriate() {
        let room = defaults_for(ObjType::Room, Dbref::GOD);
        assert!(room.contains_key("BACKGROUND"));
        assert!(room.contains_key("_GX"));
        assert!(!room.contains_key("_PASSWORD"));

        let player = defaults_for(ObjType::Player, Dbref::GOD);
        assert!(player.contains_key("_PASSWORD"));
        assert!(player.contains_key("_VISITED"));
        assert!(!player.contains_key("BACKGROUND"));

        // An exit is a way between places; it has no icon and no background.
        let exit = defaults_for(ObjType::Exit, Dbref::GOD);
        assert!(exit.contains_key("DESC"));
        assert!(!exit.contains_key("ICON"));
        assert!(!exit.contains_key("BACKGROUND"));
    }

    #[test]
    fn every_object_gets_a_description() {
        for otype in ALL_TYPES {
            let d = defaults_for(otype, Dbref::GOD);
            assert_eq!(
                d.get("DESC").map(|a| a.value.as_str()),
                Some("You see nothing special.")
            );
        }
    }

    #[test]
    fn server_maintained_attributes_are_refused() {
        for name in ["_PASSWORD", "_profiles", "_Last_Host", "_GX"] {
            let err = validate(name, ObjType::Player, "x").unwrap_err();
            assert!(matches!(err, AttrError::Internal(_)), "{name} was allowed");
        }
    }

    #[test]
    fn unregistered_reserved_names_are_refused_too() {
        // Otherwise inventing a new underscore name would sidestep the rule.
        assert!(spec("_INVENTED").is_none());
        assert!(is_internal("_INVENTED"));
        assert!(matches!(
            validate("_invented", ObjType::Thing, "x"),
            Err(AttrError::Internal(_))
        ));
    }

    #[test]
    fn unregistered_ordinary_names_are_free_form() {
        // Scripts need to be able to invent their own attributes.
        assert!(validate("WEALTH", ObjType::Player, "40").is_ok());
        assert!(validate("anything at all", ObjType::Thing, "\nmultiline\n").is_ok());
    }

    #[test]
    fn wrong_type_is_reported() {
        let err = validate("BACKGROUND", ObjType::Player, "library").unwrap_err();
        assert!(matches!(err, AttrError::WrongType { .. }));
        assert!(err.to_string().contains("player"));
    }

    #[test]
    fn integer_bounds_are_enforced() {
        assert!(validate("ICON_SIZE", ObjType::Thing, "64").is_ok());
        assert!(validate("ICON_SIZE", ObjType::Thing, " 128 ").is_ok());
        assert!(validate("ICON_SIZE", ObjType::Thing, "8").is_err());
        assert!(validate("ICON_SIZE", ObjType::Thing, "9999").is_err());
        let err = validate("ICON_SIZE", ObjType::Thing, "big").unwrap_err();
        assert!(err.to_string().contains("whole number"), "{err}");
    }

    #[test]
    fn single_line_attributes_reject_newlines() {
        assert!(validate("ICON", ObjType::Thing, "lamp.png").is_ok());
        assert!(validate("ICON", ObjType::Thing, "lamp.png\nrock.png").is_err());
        // Text attributes are happy with them.
        assert!(validate("DESC", ObjType::Thing, "line one\nline two").is_ok());
    }

    #[test]
    fn kind_checks_cover_bool_ref_and_enum() {
        assert!(check_kind("B", AttrKind::Bool, "yes").is_ok());
        assert!(check_kind("B", AttrKind::Bool, "NO").is_ok());
        assert!(check_kind("B", AttrKind::Bool, "maybe").is_err());

        assert!(check_kind("R", AttrKind::Ref, "#7").is_ok());
        assert!(check_kind("R", AttrKind::Ref, "7").is_ok());
        assert!(check_kind("R", AttrKind::Ref, "north").is_err());

        const OPTS: &[&str] = &["north", "south"];
        assert!(check_kind("E", AttrKind::Enum(OPTS), "North").is_ok());
        let err = check_kind("E", AttrKind::Enum(OPTS), "up").unwrap_err();
        assert!(err.to_string().contains("north, south"), "{err}");
    }

    #[test]
    fn settings_window_never_offers_server_attributes() {
        for otype in ALL_TYPES {
            for s in settable_specs_for(otype) {
                assert!(!s.internal, "{} offered as settable", s.name);
                assert!(!is_reserved_attr_name(s.name));
            }
        }
    }

    #[test]
    fn a_character_can_choose_a_theme_from_the_settings_window() {
        // Enum is what makes the settings window draw a dropdown rather than a
        // text box, so a player cannot type a theme that does not exist. This
        // is the first attribute to use it.
        let theme = spec("THEME").expect("THEME should be in the registry");
        assert!(matches!(theme.kind, AttrKind::Enum(_)));
        assert!(!theme.internal, "a theme is the player's own to set");
        assert_eq!(theme.default, THEMES[0]);
        for name in THEMES {
            assert!(check_kind("THEME", theme.kind, name).is_ok(), "{name} refused");
        }
        assert!(check_kind("THEME", theme.kind, "chartreuse").is_err());
    }
}
