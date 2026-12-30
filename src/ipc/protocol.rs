//! Every frame the gate and the world can send each other.
//!
//! Named by direction — [`ToWorld`] and [`ToGate`] — rather than by which
//! process owns the type, because `World` already means the database and a
//! second meaning for it here would be a trap for the next reader.

use serde::{Deserialize, Serialize};

use crate::db::object::Dbref;
use crate::net::Wire;

/// What this build speaks.
///
/// Sent in the handshake and checked before anything else. The whole point of
/// the split is that the two halves are replaced separately, so at some point
/// somebody *will* run a new world against an old gate; the difference between
/// refusing that plainly and muddling through it is the difference between a
/// clear message in the log and a world that behaves strangely for a week.
///
/// Bumped whenever a frame changes shape — a new variant added to an enum
/// below, a field removed, a meaning altered.
///
/// It stayed at 1 for a long time, which made it look decorative. It is not.
/// A mismatch that gets past this check does not fail loudly: an unreadable
/// frame is dropped with a line in the log and the link stays up, so the
/// symptom is a button that does nothing and a question that times out thirty
/// seconds later. Refusing the handshake is the only place a mismatch can be
/// reported as what it is.
pub const VERSION: u32 = 10;

/// Which side of the world a connection is on.
///
/// The world needs this to know what a new connection expects: a telnet client
/// is sent a banner and put through the login prompt, while a browser has
/// already proved who it is with a cookie the gate checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Client {
    Telnet,
    Browser,
}

/// The opening frame, sent by both halves before anything else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    /// Which half is speaking, for the log.
    pub who: String,
    /// The build this half is running: a version and a short digest of the
    /// binary it was started from.
    ///
    /// Reported so that `@reload` can say something worth believing. "The
    /// world is restarting" is a promise; "the world is back, running a
    /// different binary from the one before" is an observation, and only the
    /// second tells you whether the thing you built is the thing now running.
    #[serde(default)]
    pub build: String,
}

impl Hello {
    pub fn gate() -> Hello {
        Hello {
            version: VERSION,
            who: "gate".to_string(),
            build: crate::exe::running_build(),
        }
    }

    pub fn world() -> Hello {
        Hello {
            version: VERSION,
            who: "world".to_string(),
            build: crate::exe::running_build(),
        }
    }

    /// Whether this is a peer we can talk to, and why not if it is not.
    pub fn check(&self) -> Result<(), String> {
        if self.version == VERSION {
            return Ok(());
        }
        Err(format!(
            "this is GOM protocol {VERSION} and the other half speaks {}. \
             The gate and the world come from one binary, so they have got out \
             of step — restart the gate to pick up the new one.",
            self.version
        ))
    }
}

/// Something that happened to one connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    /// A connection the gate has just accepted.
    ///
    /// `who` is filled in for a browser, whose cookie the gate has already
    /// checked, and empty for telnet, where nobody knows yet — the login
    /// prompt lives in the world, because that is where the passwords are.
    Opened {
        client: Client,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        who: Option<Dbref>,
    },
    /// A connection that was already here before the world was replaced.
    ///
    /// Deliberately not `Opened`: rebuilding presence must not announce that
    /// everybody has just connected, or a restart would fill every room with a
    /// storm of arrivals nobody made.
    Rejoined {
        client: Client,
        host: String,
        who: Dbref,
    },
    /// A line typed at a terminal.
    Input { line: String },
    /// A frame from a browser, exactly as it arrived.
    ///
    /// Text rather than a parsed message, and that is the whole point. While
    /// the gate decoded this, every new thing the page could say had to be
    /// known to the half that cannot be replaced without dropping every
    /// connection — so adding one meant restarting the server, and `@reload`
    /// was powerless however many times it was run. Carried as it was sent,
    /// what a frame *means* is the world's business, and the world is the half
    /// `@reload` replaces.
    Message { body: String },
    /// The far end went away.
    Closed,
    /// The page on this connection has been reloaded, or has missed more than
    /// the gate kept for it, and has to be drawn again from the beginning.
    ///
    /// Not `Rejoined`: the connection never went anywhere, so nobody's
    /// presence changes — only what this one page has on it.
    Refreshed,
}

/// The things HTTP cannot answer without the world.
///
/// Deliberately a short list. Everything else the gate serves alone, which is
/// what keeps a restart from taking the login page down with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub enum Call {
    Authenticate {
        name: String,
        password: String,
        host: String,
    },
    CreateCharacter {
        name: String,
        password: String,
        host: String,
    },
    GuestLogin {
        host: String,
    },
    /// An uploaded sound, or a part of one.
    ///
    /// The range crosses **unresolved**, and that is the point. `bytes=500-`
    /// and `bytes=-30000` both need the total length before they mean anything,
    /// and the total depends on which blob the world picks for this viewer — so
    /// the gate cannot work them out and must not try. It passes on what was
    /// asked for; the world clamps it against the file it decided to serve.
    Sound {
        viewer: Dbref,
        target: Dbref,
        #[serde(default)]
        span: Option<Span>,
        /// The same flag the pictures have: asked in order to judge it. A sound
        /// nobody has approved is silent to everyone else.
        #[serde(default)]
        review: bool,
    },
    /// The master room's background, for the login page.
    Splash,
    /// A file of the page, from the copy built into the world.
    ///
    /// The world's rather than the gate's own, because `@reload` replaces the
    /// world and never the gate: a page that came out of the gate would stay
    /// whatever it was when the server was started. Answered as `Bytes`, with
    /// the file's tag as the ETag; `tag_only` leaves the bytes out, for
    /// `/version`, which only wants to know whether anything has changed.
    Asset {
        path: String,
        #[serde(default)]
        tag_only: bool,
    },
    Picture {
        viewer: Dbref,
        target: Dbref,
        thumb: bool,
        /// Asked for in order to *judge* it, which is the only reason a
        /// picture nobody has approved is ever sent unblurred.
        ///
        /// Not a permission — the world still checks that separately, and
        /// nothing a browser sends can grant one. This says which of two
        /// questions is being asked: "show me this object" or "show me what I
        /// am being asked to approve".
        #[serde(default)]
        review: bool,
    },
    /// Who an object is, for somebody about to change it.
    ///
    /// Its own call rather than a corner of `Upload`, because looking is not
    /// changing: this is what makes it possible to check that `#18` is the
    /// object you meant *before* writing over its script.
    Describe { viewer: Dbref, target: Dbref },
    /// Replace an object's script wholesale.
    ///
    /// The same permission `@program` asks and the same attribute it writes.
    /// A separate call only because a file arriving in one piece is not the
    /// same shape as a line typed at a prompt.
    Program {
        who: Dbref,
        target: Dbref,
        source: String,
    },
    /// One attribute's value, for reading before writing over it.
    ReadAttr {
        viewer: Dbref,
        target: Dbref,
        name: String,
    },
    /// Set one attribute, with the rules `@set` applies.
    SetAttr {
        who: Dbref,
        target: Dbref,
        name: String,
        value: String,
    },
    /// A path the gate has no route for and no file to answer with.
    ///
    /// The generic one, and the reason it exists: every other call here had to
    /// be matched by a route compiled into the gate, so a new endpoint meant a
    /// new gate, and a new gate means dropping every connection on the server.
    /// Offered here instead, a new endpoint is world-side code and `@reload`
    /// loads it.
    ///
    /// Tried only after the web root has been looked in, so a file always wins
    /// and the cost of this falls on requests that were going to be a 404.
    ///
    /// `viewer` is filled in by the gate from the cookie, because the gate is
    /// the only half that ever sees one. Nothing a request says about who it
    /// is reaches here — which also means a route answering this decides its
    /// own permissions, since there is no longer a handler written for it that
    /// did so on the way past.
    Route {
        method: String,
        path: String,
        query: String,
        viewer: Option<Dbref>,
        #[serde(skip)]
        body: Vec<u8>,
    },
    Upload {
        who: Dbref,
        target: Dbref,
        which: String,
        /// What the file was called. A raw-body upload carries no filename, so
        /// the page sends one — and it is only ever a name to show.
        #[serde(default)]
        name: String,
        /// Carried in the frame's body rather than the header, so a photograph
        /// does not go through JSON one byte at a time.
        #[serde(skip)]
        bytes: Vec<u8>,
    },
    /// A file dropped on somebody, to be checked and offered to them.
    ///
    /// Not an `Upload`: nothing in the world is changed by it and nothing it
    /// carries is kept in the world's store. See [`crate::net::transfer`].
    Transfer {
        who: Dbref,
        to: Dbref,
        /// What the sender's machine called it. Only ever a name to show.
        #[serde(default)]
        name: String,
        #[serde(skip)]
        bytes: Vec<u8>,
    },
    /// A file to go with a letter, to be checked before it can.
    ///
    /// Kept aside until the letter is sent; see [`crate::mail`].
    MailAttach {
        who: Dbref,
        /// What the sender's machine called it. Only ever a name to show.
        #[serde(default)]
        name: String,
        #[serde(skip)]
        bytes: Vec<u8>,
    },
    /// A file that came with a letter, for the owner of that copy only.
    MailFile {
        viewer: Dbref,
        /// `letter` rather than `id`, for the reason `TransferGet` says.
        letter: String,
        n: usize,
        #[serde(default)]
        span: Option<Span>,
    },
    /// A file somebody has been sent, or the copy of it made for looking at.
    ///
    /// Named by the transfer's id, which is random and says nothing about
    /// the file; whether `viewer` may have it is the world's question alone.
    ///
    /// `transfer` rather than `id`, because a call is flattened into a frame
    /// that already has an `id` of its own — the question's — and two fields
    /// of one name make a frame nobody can read.
    TransferGet {
        /// Whoever the cookie says, if there was one. A link followed from a
        /// terminal has none, and is let in by `key` or not at all.
        #[serde(default)]
        viewer: Option<Dbref>,
        transfer: String,
        /// The secret a link sent as text carries in place of a cookie.
        #[serde(default)]
        key: Option<String>,
        /// The copy to look at in the page rather than the file itself.
        #[serde(default)]
        view: bool,
        #[serde(default)]
        span: Option<Span>,
    },
}

/// What a [`Call`] is answered with. Always answered, including when the
/// answer is that the world is not there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    /// A password checked, a character made, a guest handed out.
    LoggedIn { who: Dbref, name: String },
    /// Refused, with the reason to show. Never says which half was wrong.
    Refused { message: String },
    Bytes {
        content_type: String,
        etag: String,
        /// Where these bytes start in the whole thing, and how big the whole
        /// thing is. Both zero-and-length for an answer that is the whole file,
        /// which is every picture — it is only a range reply that needs to say
        /// which part of what it is.
        #[serde(default)]
        from: u64,
        #[serde(default)]
        total: u64,
        /// In the frame's body, as with `Call::Upload`.
        #[serde(skip)]
        bytes: Vec<u8>,
    },
    NotFound,
    /// A range that starts past the end of what there is.
    ///
    /// Its own reply rather than a `NotFound`, because the answer HTTP wants is
    /// `416` carrying the real length — and a `404` makes a browser give up on
    /// the element rather than ask again for something sensible.
    TooFar { total: u64 },
    /// A file sent from one person to another, with the name it goes by.
    ///
    /// `Bytes` with a name, and its own reply rather than a field on that one
    /// because nothing else served has a name worth putting in a download.
    File {
        name: String,
        content_type: String,
        #[serde(default)]
        from: u64,
        #[serde(default)]
        total: u64,
        #[serde(skip)]
        bytes: Vec<u8>,
    },
    /// An upload's JSON answer, ready to hand back as it stands.
    Uploaded { body: String },
    /// A route the world answered for itself.
    ///
    /// A status of its own rather than always 200: a world-side route that
    /// wants to refuse something has to be able to say so, and the gate is in
    /// no position to work out which refusal was meant.
    Served {
        status: u16,
        content_type: String,
        #[serde(skip)]
        body: Vec<u8>,
    },
    /// The world is being replaced. The gate turns this into a 503 and a
    /// message that says so, rather than a silence somebody has to guess at.
    Away,
}

/// Gate to world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "to_world", rename_all = "snake_case")]
pub enum ToWorld {
    Hello(Hello),
    Session {
        session: u64,
        #[serde(flatten)]
        event: SessionEvent,
    },
    Ask {
        id: u64,
        #[serde(flatten)]
        call: Call,
    },
    /// A connection asked for a URL that marks it as an attacker.
    ///
    /// From the gate, which saw the request and has already shut the door,
    /// to the world, which keeps the durable record: the ban that survives a
    /// restart, the audit line, and the tally that teaches new patterns.
    /// `matched` names the pattern that earned an instant ban; `None` is a
    /// suspicious shape reported for the tally only. See [`crate::net::guard`].
    Struck {
        host: String,
        url: String,
        matched: Option<String>,
    },
    /// The operator sent the gate SIGHUP: replace this world with the binary
    /// on disk, as `@reload` does. The world makes the same checks `@reload`
    /// makes and goes down the same way, so the gate starts the next one.
    Reload,
}

/// World to gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "to_gate", rename_all = "snake_case")]
pub enum ToGate {
    Hello(Hello),
    /// The server's settings, as the world has them: `gom.toml` with what God
    /// has set in the game laid over it. Sent when a world says hello and
    /// whenever God changes one, so the half that holds the sockets — which
    /// cannot read the database — runs with the same settings as the half that
    /// can. See [`crate::settings`].
    Settings { config: Box<crate::config::Config> },
    /// Output for one connection: a line, or the structured state a desktop
    /// draws. Exactly what a connection has always been sent.
    Send { session: u64, wire: Wire },
    /// Close a connection. What `closers` used to do inside one process.
    Close { session: u64 },
    /// This session belongs to this character now.
    ///
    /// The gate does not run the login prompt, so this is how it learns who is
    /// on the other end — which it needs, and only needs, so that it can say
    /// so again after the world has been replaced.
    Identified { session: u64, who: Dbref },
    Answer {
        id: u64,
        #[serde(flatten)]
        reply: Reply,
    },
    /// Forget every cookie this character holds.
    ///
    /// `Close` ends the sockets; this ends the right to open another. A page
    /// whose socket closes asks for a new one immediately, so a logout that
    /// left the cookie valid would put somebody straight back on the desktop
    /// they had just left.
    ForgetLogins { who: Dbref },
    /// Forget the cookie that opened this one connection.
    ///
    /// What somebody leaving under their own steam needs, as against being
    /// turned out: `ForgetLogins` ends every way that character has of getting
    /// back in, which is right for `@boot` and much too much for `quit`. A
    /// browser closing its own socket asks for a new one at once, so the one
    /// cookie behind it has to go — and only that one, or quitting in one tab
    /// would log out every other.
    ForgetLogin { session: u64 },
    /// Re-read the TLS certificate.
    ///
    /// The certificate lives in the gate, because the gate is the half that
    /// holds the sockets — so a command run in the world can only ask. The
    /// answer comes back on the asker's own connection, which the gate can
    /// write to directly: it owns the socket, and that is simpler than a
    /// second request-and-response channel running the other way for one
    /// message.
    ReloadCertificates { who: Dbref },
    /// Going down on purpose, so the gate spawns a new one rather than
    /// treating the closed socket as a crash.
    ///
    /// Carries whoever asked, because they are the one who will want to be
    /// told it worked — and the answer can only come from the *next* world,
    /// which will never have heard of them. The gate remembers across the gap.
    GoingDown {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        who: Option<Dbref>,
    },
    /// Who is playing Doom in one room, and who is watching whom.
    ///
    /// The whole of it every time, rather than "Ada joined": the gate makes
    /// what it has match what it is told, so an order lost or repeated puts
    /// nothing out of step. Nobody playing ends the game.
    Doom(DoomTable),
    /// Every address banned, and until when, RFC 3339.
    ///
    /// The whole table, replacing whatever the gate held — never merged.
    /// Replacement is what makes `@bans pardon` stick: a union would let a
    /// provisional entry the gate made for itself outlive every pardon. A
    /// provisional ban lost this way is re-made by the scanner's next probe.
    Bans { bans: Vec<Ban> },
    /// Every room with a radio station on, whole, replacing what the gate
    /// held — the Doom table's shape: absence is stop, and an order lost or
    /// repeated puts nothing out of step. `listeners` is who may fetch the
    /// room's relay, because the gate does not know who stands where.
    Radio { rooms: Vec<RadioRoom> },
}

/// One room's station.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadioRoom {
    pub room: Dbref,
    /// The station's real address. It never goes further than the gate.
    pub url: String,
    pub name: String,
    pub listeners: Vec<Dbref>,
}

/// One banned address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ban {
    pub host: String,
    /// When it ends, RFC 3339 UTC.
    pub until: String,
}

/// One room's game of Doom, as the world wants it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoomTable {
    pub room: Dbref,
    pub deathmatch: bool,
    /// Doom's four players, by slot. Green, indigo, brown, red.
    pub players: [Option<Dbref>; 4],
    /// Everybody else in the room, and which player they are looking through.
    pub watchers: Vec<(Dbref, u8)>,
}

/// A byte range, as HTTP means one, before anything has resolved it.
///
/// Both forms are inclusive at both ends, which is how `Range` is written and
/// is *not* how a Rust slice is — the one place this has to be converted is the
/// one place to get it wrong, so it is converted once, in the world, against a
/// length it has just measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "span", rename_all = "snake_case")]
pub enum Span {
    /// `bytes=first-last`, or `bytes=first-` when there is no last.
    Whence { first: u64, last: Option<u64> },
    /// `bytes=-len`: the last `len` bytes, however long the thing turns out.
    Suffix { len: u64 },
}

/// A message split into the part that is described and the part that is bulk.
///
/// Pictures go through here. Base64 in the header would have been simpler to
/// write and 33% more to carry, on a path that exists to move photographs.
#[derive(Debug, Clone, PartialEq)]
pub struct Parts {
    pub head: Vec<u8>,
    pub body: Vec<u8>,
}

impl ToWorld {
    pub fn encode(mut self) -> Result<Parts, serde_json::Error> {
        let body = match &mut self {
            ToWorld::Ask {
                call: Call::Upload { bytes, .. },
                ..
            } => std::mem::take(bytes),
            ToWorld::Ask {
                call: Call::Route { body, .. },
                ..
            } => std::mem::take(body),
            ToWorld::Ask {
                call: Call::Transfer { bytes, .. },
                ..
            } => std::mem::take(bytes),
            ToWorld::Ask {
                call: Call::MailAttach { bytes, .. },
                ..
            } => std::mem::take(bytes),
            _ => Vec::new(),
        };
        Ok(Parts {
            head: serde_json::to_vec(&self)?,
            body,
        })
    }

    pub fn decode(parts: Parts) -> Result<ToWorld, serde_json::Error> {
        let mut message: ToWorld = serde_json::from_slice(&parts.head)?;
        match &mut message {
            ToWorld::Ask {
                call: Call::Upload { bytes, .. },
                ..
            } => *bytes = parts.body,
            ToWorld::Ask {
                call: Call::Route { body, .. },
                ..
            } => *body = parts.body,
            ToWorld::Ask {
                call: Call::Transfer { bytes, .. },
                ..
            } => *bytes = parts.body,
            ToWorld::Ask {
                call: Call::MailAttach { bytes, .. },
                ..
            } => *bytes = parts.body,
            _ => {}
        }
        Ok(message)
    }
}

impl ToGate {
    pub fn encode(mut self) -> Result<Parts, serde_json::Error> {
        let body = match &mut self {
            ToGate::Answer {
                reply: Reply::Bytes { bytes, .. },
                ..
            } => std::mem::take(bytes),
            ToGate::Answer {
                reply: Reply::Served { body, .. },
                ..
            } => std::mem::take(body),
            ToGate::Answer {
                reply: Reply::File { bytes, .. },
                ..
            } => std::mem::take(bytes),
            _ => Vec::new(),
        };
        Ok(Parts {
            head: serde_json::to_vec(&self)?,
            body,
        })
    }

    pub fn decode(parts: Parts) -> Result<ToGate, serde_json::Error> {
        let mut message: ToGate = serde_json::from_slice(&parts.head)?;
        match &mut message {
            ToGate::Answer {
                reply: Reply::Bytes { bytes, .. },
                ..
            } => *bytes = parts.body,
            ToGate::Answer {
                reply: Reply::Served { body, .. },
                ..
            } => *body = parts.body,
            ToGate::Answer {
                reply: Reply::File { bytes, .. },
                ..
            } => *bytes = parts.body,
            _ => {}
        }
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn there_and_back_to_world(message: ToWorld) -> ToWorld {
        ToWorld::decode(message.encode().expect("encodes")).expect("decodes")
    }

    fn there_and_back_to_gate(message: ToGate) -> ToGate {
        ToGate::decode(message.encode().expect("encodes")).expect("decodes")
    }

    #[test]
    fn a_letters_file_crosses_in_the_body_and_its_fetch_by_name() {
        let bytes = vec![7u8; 5000];
        let there = ToWorld::Ask {
            id: 3,
            call: Call::MailAttach { who: Dbref::new(5), name: "a.pdf".into(), bytes: bytes.clone() },
        };
        let parts = there.clone().encode().unwrap();
        assert_eq!(parts.body, bytes);
        assert!(parts.head.len() < 200, "the file went in the head");
        assert_eq!(ToWorld::decode(parts).unwrap(), there);

        let fetch = ToWorld::Ask {
            id: 4,
            call: Call::MailFile { viewer: Dbref::new(5), letter: "abc".into(), n: 1, span: None },
        };
        assert_eq!(there_and_back_to_world(fetch.clone()), fetch);
    }

    #[test]
    fn a_game_of_doom_survives_the_trip() {
        let message = ToGate::Doom(DoomTable {
            room: Dbref::new(2),
            deathmatch: true,
            players: [Some(Dbref::new(1)), None, Some(Dbref::new(9)), None],
            watchers: vec![(Dbref::new(12), 2)],
        });
        assert_eq!(there_and_back_to_gate(message.clone()), message);
    }

    #[test]
    fn a_line_typed_survives_the_trip() {
        let message = ToWorld::Session {
            session: 7,
            event: SessionEvent::Input {
                line: "look".into(),
            },
        };
        assert_eq!(there_and_back_to_world(message.clone()), message);
    }

    #[test]
    fn a_browser_frame_survives_the_trip() {
        // Carried as the page sent it. What it means is settled at the far
        // end, where the code that knows is.
        let message = ToWorld::Session {
            session: 3,
            event: SessionEvent::Message {
                body: r#"{"type":"open","dbref":42}"#.to_string(),
            },
        };
        assert_eq!(there_and_back_to_world(message.clone()), message);
    }

    #[test]
    fn a_frame_this_build_has_never_heard_of_still_reaches_the_world() {
        // The one that started this. A new page asked for `map_zoom`, the gate
        // had never heard of it, and the frame died in the half that `@reload`
        // cannot replace — so a rebuild and three restarts changed nothing.
        //
        // Nothing here knows what `map_zoom` is, and nothing here needs to.
        // A frame naming anything at all crosses unexamined, which is what
        // makes the world the only half that has to learn a new message.
        let message = ToWorld::Session {
            session: 3,
            event: SessionEvent::Message {
                body: r#"{"type":"something_invented_next_year","radius":3}"#.to_string(),
            },
        };
        assert_eq!(there_and_back_to_world(message.clone()), message);
    }

    #[test]
    fn both_kinds_of_output_survive_the_trip() {
        let text = ToGate::Send {
            session: 1,
            wire: Wire::Text("You see nothing special.".into()),
        };
        assert_eq!(there_and_back_to_gate(text.clone()), text);

        let event = ToGate::Send {
            session: 1,
            wire: Wire::Event(json!({ "type": "room", "name": "Limbo" })),
        };
        assert_eq!(there_and_back_to_gate(event.clone()), event);
    }

    #[test]
    fn a_picture_travels_beside_the_message_rather_than_inside_it() {
        // The whole reason for the two-part frame. A megabyte of JPEG through
        // JSON would be a megabyte of decimal numbers separated by commas.
        let bytes: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
        let message = ToGate::Answer {
            id: 9,
            reply: Reply::Bytes {
                content_type: "image/jpeg".into(),
                etag: "abc".into(),
                from: 0,
                total: bytes.len() as u64,
                bytes: bytes.clone(),
            },
        };
        let parts = message.clone().encode().unwrap();
        assert_eq!(parts.body, bytes, "the picture is not in the body");
        assert!(
            parts.head.len() < 200,
            "the picture leaked into the header: {} bytes",
            parts.head.len()
        );
        assert_eq!(ToGate::decode(parts).unwrap(), message);
    }

    #[test]
    fn an_upload_travels_the_same_way() {
        let bytes: Vec<u8> = vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
        let message = ToWorld::Ask {
            id: 2,
            call: Call::Upload {
                who: Dbref::new(5),
                target: Dbref::new(6),
                which: "icon".into(),
                name: "a photograph.jpg".into(),
                bytes: bytes.clone(),
            },
        };
        let parts = message.clone().encode().unwrap();
        assert_eq!(parts.body, bytes);
        assert_eq!(ToWorld::decode(parts).unwrap(), message);
    }

    #[test]
    fn a_file_sent_to_somebody_travels_beside_the_message_both_ways() {
        let bytes: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        let there = ToWorld::Ask {
            id: 3,
            call: Call::Transfer {
                who: Dbref::new(5),
                to: Dbref::new(6),
                name: "notes.pdf".into(),
                bytes: bytes.clone(),
            },
        };
        let parts = there.clone().encode().unwrap();
        assert_eq!(parts.body, bytes);
        assert!(parts.head.len() < 200, "{} bytes of header", parts.head.len());
        assert_eq!(ToWorld::decode(parts).unwrap(), there);

        let back = ToGate::Answer {
            id: 3,
            reply: Reply::File {
                name: "notes.pdf".into(),
                content_type: "application/octet-stream".into(),
                from: 0,
                total: bytes.len() as u64,
                bytes: bytes.clone(),
            },
        };
        let parts = back.clone().encode().unwrap();
        assert_eq!(parts.body, bytes);
        assert_eq!(ToGate::decode(parts).unwrap(), back);
    }

    #[test]
    fn asking_for_a_sent_file_survives_the_trip() {
        // Its first shape had a field called `id`, which the frame it is
        // flattened into already has, and it arrived as something the world
        // could not read.
        let message = ToWorld::Ask {
            id: 4,
            call: Call::TransferGet {
                viewer: Some(Dbref::new(2)),
                transfer: "0123456789abcdef0123456789abcdef".into(),
                key: Some("fedcba9876543210fedcba9876543210".into()),
                view: true,
                span: Some(Span::Whence { first: 5, last: None }),
            },
        };
        assert_eq!(there_and_back_to_world(message.clone()), message);
    }

    #[test]
    fn a_message_with_no_bulk_carries_an_empty_body() {
        let parts = ToWorld::Ask {
            id: 1,
            call: Call::GuestLogin {
                host: "10.0.0.1".into(),
            },
        }
        .encode()
        .unwrap();
        assert!(parts.body.is_empty());
    }

    #[test]
    fn rejoining_is_a_different_frame_from_arriving() {
        // Not a flag on one frame: rebuilding presence after a restart must
        // never announce that everybody has just connected, and two names for
        // two meanings is how that stays true when somebody edits this later.
        let arrived = ToWorld::Session {
            session: 1,
            event: SessionEvent::Opened {
                client: Client::Telnet,
                host: "10.0.0.1".into(),
                who: None,
            },
        };
        let back = ToWorld::Session {
            session: 1,
            event: SessionEvent::Rejoined {
                client: Client::Telnet,
                host: "10.0.0.1".into(),
                who: Dbref::new(4),
            },
        };
        assert_ne!(arrived, back);
        assert_eq!(there_and_back_to_world(arrived.clone()), arrived);
        assert_eq!(there_and_back_to_world(back.clone()), back);
    }

    #[test]
    fn a_peer_speaking_another_version_is_refused_and_told_why() {
        assert!(Hello::gate().check().is_ok());
        let old = Hello {
            version: VERSION + 1,
            who: "world".to_string(),
            build: String::new(),
        };
        let refused = old.check().unwrap_err();
        assert!(refused.contains(&VERSION.to_string()), "{refused}");
        assert!(refused.contains(&(VERSION + 1).to_string()), "{refused}");
        // And says what to do about it, not merely that something is wrong.
        assert!(refused.contains("restart"), "{refused}");
    }

    #[test]
    fn every_frame_says_which_kind_it_is() {
        // Tagged rather than positional, so a frame read by a build that does
        // not know it fails to parse instead of being read as a different one.
        let head = ToGate::Close { session: 1 }.encode().unwrap().head;
        let value: serde_json::Value = serde_json::from_slice(&head).unwrap();
        assert_eq!(value["to_gate"], "close");

        let head = ToWorld::Hello(Hello::gate()).encode().unwrap().head;
        let value: serde_json::Value = serde_json::from_slice(&head).unwrap();
        assert_eq!(value["to_world"], "hello");
    }
}
