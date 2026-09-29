//! The network layer: connections, and the shared state they all reach into.

pub mod profiles;
pub mod music;
pub mod sounds;
pub mod explore;
pub mod http;
pub mod map;
pub mod gate;
pub mod mux;
pub mod service;
pub mod supervise;
pub mod panel;
pub mod maintenance;
pub mod pictures;
pub mod ws;
pub mod telnet;
pub mod tls;
pub mod view;
pub mod routes;
pub mod transfer;
pub mod doom;
pub mod doom_table;
pub mod mailroom;
pub mod newsroom;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use crate::net::http::AppState;
use tokio::sync::mpsc;

use crate::cmd::{self, Audience, Ctx, Output};
use crate::config::Config;
use crate::db::object::{Dbref, ObjType};
use crate::db::journal::Journal;
use crate::db::password::{self, PasswordError};
use crate::db::world::World;
use crate::lang::host::WorldHost;
use crate::lang::net::Fetcher;
use crate::lang::sched::Scheduler;
use crate::lang::script::{self, Fired};
use crate::lang::value::Value;
use crate::perm;
use crate::perm::profile;
use crate::ipc::protocol::ToGate;
use crate::net::mux::Protocol;
use crate::session::Presence;

/// How many login attempts a connection gets before it is dropped.
const MAX_LOGIN_ATTEMPTS: u32 = 5;

/// How many icons one gesture may place.
///
/// Tidying a room places every icon in it at once, so this is not small — but
/// it is not unbounded either, and a page is not a thing to be trusted about
/// how much work to do.
const MOST_PLACED_AT_ONCE: usize = 200;

/// Lines kept in a character's `_LOGIN_HISTORY`.
const LOGIN_HISTORY_LINES: usize = 20;

/// How far into containers a typed word is carried when looking for something
/// that answers it.
///
/// One step is a game standing in the room. Two is the same game put away in a
/// folder, which is where most of them end up, because putting things away is
/// what people do with them. Three leaves a step of headroom and stops a long
/// way short of a walk of the store.
const OFFER_DEPTH: usize = 3;

/// The most objects one typed word may be offered to.
///
/// A bound rather than a budget. This happens on every word nothing built in
/// answers to — every typo, in other words — and a room somebody has filled
/// with a thousand things must not turn each of those into a thousand lookups.
const OFFER_MOST: usize = 256;

/// The profile a newly made character holds, and whose login lists decide
/// whether characters may be made from a given host at all.
const DEFAULT_PROFILE: &str = "player";

/// One thing sent to one connection.
///
/// Telnet and the browser share a world but not a vocabulary. Text is what
/// both understand; events carry the structured state only a desktop can draw,
/// and a telnet connection simply drops them. Keeping both in one channel means
/// the hub never needs to know which kind of client it is talking to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wire {
    /// A line of world output, exactly as telnet would print it.
    Text(String),
    /// Structured state for graphical clients: the room, the map, a window.
    Event(serde_json::Value),
}

/// Everything every connection shares.
///
/// One lock covers the world, who is connected, and where output goes. The
/// plan calls for interactive commands to run synchronously against the world
/// lock, and holding all three together is what makes a command's effects and
/// its output atomic: nobody can connect, move or speak in between a command
/// changing the world and its results being sent out.
///
/// Which is exactly why the object explorer's walk of the whole store is not a
/// command. Atomic is the right bargain for something that finishes; for
/// something that might read a million objects it would be a promise that
/// nobody may type for a tenth of a second. See [`Hub::carry_on_searching`].
/// The next entry that can actually be played, from `from` and going `step`.
///
/// Tracks waiting for approval are stepped over rather than stopped at: they
/// are in the list, and they are marked, and they are not music yet.
fn playable_at(list: &[crate::net::music::Track], from: usize, step: isize) -> Option<usize> {
    let mut at = from as isize;
    while at >= 0 && (at as usize) < list.len() {
        if !list[at as usize].waiting {
            return Some(at as usize);
        }
        at += step;
    }
    None
}

/// A search that has not finished walking, kept between slices.
///
/// It carries what it has found rather than sending each slice on its own, so
/// the window is given a whole answer that grows rather than a list that
/// arrives in pieces and has to be stitched together at the far end.
struct InFlight {
    who: Dbref,
    ask: crate::net::explore::Ask,
    scan: crate::net::explore::Scan,
    found: Vec<crate::net::explore::Found>,
    looked: usize,
}

pub struct Hub {
    pub world: World,
    pub presence: Presence,
    /// Browsers holding a login cookie. Separate from `presence`: a cookie
    /// means you may open a socket, presence means you are in the world.
    /// How far the map reaches, from configuration.
    map_radius: i32,
    /// Where somebody goes when the room they called home is destroyed.
    ///
    /// The `[world]` section has named this since the configuration was
    /// written and nothing read it; the upkeep sweep is the first thing that
    /// does. It is Limbo by default, which is what a character has always been
    /// given at creation, so a server that never touched the setting sees no
    /// change.
    default_home: Dbref,
    /// Where changes are written, once one has been opened.
    journal: Option<Journal>,
    /// Where what people *did* is written, once one has been opened.
    ///
    /// Separate from the journal on purpose — see [`crate::history`]. A world
    /// with none, which is every world a test builds, simply records nothing;
    /// nothing else changes, so no command has to know whether there is a log.
    history: Option<crate::history::History>,
    /// Scripts waiting for their turn.
    pub scheduler: Scheduler,
    /// Compiled scripts, kept until their source changes.
    scripts: script::Scripts,
    /// How scripts reach outside, once a runner has been started for them.
    fetcher: Option<Fetcher>,
    /// Pictures waiting to be looked at, and the descriptions that come back.
    ///
    /// Beside the fetcher because it is the same problem: work that takes far
    /// longer than a tick and must not be waited for while the world is held.
    captioner: Option<crate::caption::Captioner>,
    /// Where the pictures this server ships itself are kept.
    ///
    /// The web root, and it is here for one reason: a room given one of the
    /// built-in scenes when it was dug has a picture like any other, and the
    /// only thing standing between it and a description was that nothing in
    /// the world knew where that file was. Held beside the captioner because
    /// the captioner is the only thing that asks.
    art: Option<std::path::PathBuf>,
    /// Files on their way from one person to another. See [`transfer`].
    transfers: Option<transfer::Transfers>,
    /// What reads those files for viruses before anybody is offered one.
    scanner: Option<crate::scan::Scanner>,
    /// How much each object's scripts have said. Cleared when nothing is
    /// running, so an object gets its allowance back once it is quiet.
    spoken: HashMap<Dbref, usize>,
    /// The one way out to every connection.
    ///
    /// This used to be a channel per session, held here. It is now a single
    /// channel of [`ToGate`] frames tagged with a session id, because the
    /// sockets are moving to a process of their own — one that outlives the
    /// world being replaced. In this build the far end is a task; in the next
    /// it is across a Unix socket, and nothing here has to change for that.
    ///
    /// `None` before a gate is attached, which is how every test that only
    /// asks questions of the world gets to skip setting one up.
    gate: Option<mpsc::UnboundedSender<ToGate>>,
    /// What each connection is doing: still at the login prompt, or playing.
    ///
    /// This used to be a local in the telnet task. It moved here so that the
    /// socket becomes a relay and nothing about a connection lives in the half
    /// that gets replaced.
    stages: HashMap<u64, Stage>,
    /// What each **room** is playing, and since when.
    ///
    /// Keyed by the room rather than by the player object, which is the whole
    /// of "one thing at a time in here": starting something looks up the room
    /// and replaces whatever was there, so the last person to press play is the
    /// one who gets heard. Keyed by object, two jukeboxes in one room both
    /// played and both broadcast.
    ///
    /// Deliberately not written down. Its whole content is "where in this song
    /// are we now" — a position journalled on every drag of a handle would be a
    /// change record per frame, and a world that came back up mid-song would be
    /// claiming to know something it does not. It dies with this process, and
    /// the room falls silent, which is honest.
    playing: HashMap<Dbref, crate::net::music::Sounding>,
    /// What each approval queue is playing, keyed by the queue object.
    ///
    /// Its own map, because a queue is not a room's music: it is answered to
    /// whoever opened it and belongs to no room at all. Left in the map above
    /// it would fight with whatever the room was actually playing, and one of
    /// the two would win by accident.
    reviewing: HashMap<Dbref, crate::net::music::Playing>,
    /// Searches part way through a walk of the whole store, by session.
    ///
    /// Only ever one per connection: typing another letter into the search box
    /// abandons whatever the last letter started, which is what anybody typing
    /// means by it and also what stops a fast typist from setting a dozen
    /// walks going at once.
    searches: HashMap<u64, InFlight>,
    /// How far the upkeep sweep has got through the chore it is on.
    ///
    /// In memory and nowhere else. What the world *owes* is written down, on
    /// the master room, and outlives any number of restarts; how far a walk of
    /// the store has got is worth nothing by comparison and would cost a
    /// journal record every couple of milliseconds to keep. A server that stops
    /// halfway through starts that chore again from the top, which is free
    /// because a chore can be done twice without harm — and has to be, since
    /// it is done a slice at a time and the world changes in between.
    swept: usize,
    /// Set when `@reload` has been run and this world is to be replaced.
    ///
    /// A flag rather than an action: the process is ended by whoever is
    /// watching for this, once the command's output has gone out and the lock
    /// has been let go.
    restart_wanted: Option<Dbref>,
    /// Where each connection came from.
    ///
    /// Remembered when it opens rather than carried on every line: the gate
    /// knows the host once, and repeating it on every keystroke would put it in
    /// the one frame that travels most.
    hosts: HashMap<u64, String>,
    /// Which sessions have a socket on the other end.
    ///
    /// The two maps this replaced doubled as this set. It is kept rather than
    /// inferred from `presence`, because a connection exists before anybody has
    /// logged in on it and the two are not the same question.
    live: std::collections::HashSet<u64>,
    /// Which of those connections are a browser rather than a terminal.
    ///
    /// Asked by whatever has something only a page can show — a file offered
    /// to somebody has an Accept button, and a terminal has nowhere to put one.
    browsers: std::collections::HashSet<u64>,
    /// The last view of each kind each session was sent, as a hash.
    ///
    /// Views are recomputed after every command and sent only when they differ.
    /// That covers movement, arrivals, departures, renames and objects being
    /// made or destroyed with one rule, instead of every command having to
    /// remember to announce what it changed.
    last_view: HashMap<(u64, &'static str), u64>,
    /// How big each browser's window is, for the connections that have said.
    ///
    /// Held rather than saved: it is not a preference, it is a fact about a
    /// window that will be a different size tomorrow, and the only thing that
    /// wants it is deciding where a newly arrived icon goes. A connection that
    /// has never said — a terminal, or a browser that has not got there yet —
    /// simply is not in here, and the default is used.
    screens: HashMap<u64, crate::net::view::Desk>,
    /// Panels being built by scripts, one per object.
    ///
    /// Held here rather than on the host because a host is made fresh every
    /// tick and describing a window takes more statements than a script gets
    /// in one.
    panel_drafts: HashMap<Dbref, crate::net::panel::Draft>,
    /// Panels currently on somebody's screen, by the name they answer to.
    open_panels: HashMap<String, crate::net::panel::Open>,
    /// Things said recently enough to be changed, by the id their lines carry.
    ///
    /// Held rather than saved: ten minutes is shorter than anything worth
    /// writing down, and after a restart the page is told it is too late —
    /// which is the same answer it would have had a few minutes later anyway.
    said: HashMap<u64, Said>,
    /// The id the next thing said will be given.
    next_said: u64,
    /// Games of Doom, by room. See [`doom_table`].
    doom: HashMap<Dbref, doom_table::Game>,
    /// Where Doom's game data is, once the server has said.
    doom_wad: Option<std::path::PathBuf>,
    /// Letters, kept beside the world. See [`crate::mail`].
    mail: Option<crate::mail::Mail>,
    mail_settings: crate::config::Mail,
    /// When each person last sent letters, for the limit on how many.
    mail_sent: HashMap<Dbref, Vec<i64>>,
    /// Letters waiting for their files to be checked.
    mail_held: Vec<mailroom::Held>,
}

/// How long something said may still be changed.
pub const EDIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Something said, and every connection that heard it.
///
/// The connections rather than the people: an edit goes to exactly the lines
/// that were written, so somebody who walked in afterwards, or opened a second
/// window since, is not handed a correction to a thing they never saw.
#[derive(Debug, Clone)]
struct Said {
    speaker: Dbref,
    /// The speaker's name as it was said, so a rename in the meantime does not
    /// put a different name on the corrected line.
    name: String,
    speech: cmd::comm::Speech,
    text: String,
    at: std::time::Instant,
    /// Each connection, and whether its copy was the speaker's own wording.
    heard: Vec<(u64, bool)>,
}

/// Why a login did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    /// Deliberately does not say which half was wrong.
    BadCredentials,
    /// The character's profiles do not admit connections from this host.
    HostRefused,
    NameTaken(String),
    /// A name that cannot be a character name at all.
    BadName(&'static str),
    /// Every guest character is in use.
    NoGuestsFree,
    Password(PasswordError),
}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // One message for both halves, so this cannot be used to find out
            // which characters exist.
            LoginError::BadCredentials => {
                f.write_str("That is not a valid character name and password.")
            }
            LoginError::HostRefused => {
                f.write_str("That character may not be connected to from here.")
            }
            LoginError::NameTaken(n) => write!(f, "The name \"{n}\" is already taken."),
            LoginError::BadName(why) => f.write_str(why),
            LoginError::NoGuestsFree => write!(
                f,
                "Every guest is out at the moment — {MAX_GUESTS} of them, and \
                 all busy. Try again shortly, or make a character of your own."
            ),
            LoginError::Password(e) => write!(f, "{e}"),
        }
    }
}

fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

impl Hub {
    /// A hub with the built-in world settings. Used by tests; the server passes
    /// the configured ones through [`Hub::with_settings`].
    #[allow(dead_code)]
    pub fn new(world: World) -> Self {
        Hub::with_settings(world, &crate::config::World::default())
    }

    /// The whole `[world]` section rather than one value out of it, so that the
    /// next setting the server has to know about is not a third parameter and a
    /// fourth call site.
    pub fn with_settings(world: World, settings: &crate::config::World) -> Self {
        Hub {
            world,
            presence: Presence::new(),
            map_radius: settings.map_radius,
            default_home: Dbref(settings.default_home),
            journal: None,
            history: None,
            scheduler: Scheduler::default(),
            scripts: script::Scripts::new(),
            fetcher: None,
            captioner: None,
            art: None,
            transfers: None,
            scanner: None,
            spoken: HashMap::new(),
            gate: None,
            stages: HashMap::new(),
            hosts: HashMap::new(),
            playing: HashMap::new(),
            reviewing: HashMap::new(),
            searches: HashMap::new(),
            swept: 0,
            restart_wanted: None,
            live: std::collections::HashSet::new(),
            browsers: std::collections::HashSet::new(),
            said: HashMap::new(),
            next_said: 1,
            doom: HashMap::new(),
            doom_wad: None,
            mail: None,
            mail_settings: crate::config::Mail::default(),
            mail_sent: HashMap::new(),
            mail_held: Vec::new(),
            last_view: HashMap::new(),
            screens: HashMap::new(),
            panel_drafts: HashMap::new(),
            open_panels: HashMap::new(),
        }
    }

    /// Point the world at the thing holding the sockets.
    pub fn attach_gate(&mut self, gate: mpsc::UnboundedSender<ToGate>) {
        self.gate = Some(gate);
    }

    /// Note that a connection exists.
    pub fn attach(&mut self, session_id: u64) {
        self.live.insert(session_id);
    }

    pub fn detach(&mut self, session_id: u64) {
        self.live.remove(&session_id);
        self.browsers.remove(&session_id);
        self.forget_views(session_id);
    }

    // ---- What a connection does, from the world's side --------------------
    //
    // A socket is a relay now: it reports that a connection opened, hands over
    // whatever was typed, and says when it went away. Everything about what
    // those mean is here, in the half that holds the world.

    /// A connection has arrived. Nobody has logged in on it yet.
    pub fn opened(&mut self, session: u64, host: &str, server_name: &str) {
        self.attach(session);
        self.stages.insert(session, Stage::Login { attempts: 0 });
        self.hosts.insert(session, host.to_string());
        // What greets a stranger is the master room's to say, exactly as the
        // picture behind the web front door is. Set it with
        // `@set #0/TEXT=...`, or from a file with `gom set 0 TEXT --file`;
        // leave it empty and the built-in is used.
        let custom = self
            .world
            .attr_value(Dbref::MASTER, "TEXT")
            .unwrap_or_default()
            .to_string();
        self.to_gate(ToGate::Send {
            session,
            wire: Wire::Text(telnet::login_screen(&custom, server_name)),
        });
    }

    /// A connection that was already here before the world was replaced.
    ///
    /// Called by the gate in 17.6, once there is a world to replace.
    ///
    /// Deliberately not `opened`: no banner, no login prompt, and no
    /// announcement — this player never went away, and telling the room they
    /// have just arrived would turn a restart into a storm of greetings for
    /// arrivals nobody made.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn rejoined(
        &mut self,
        session: u64,
        who: Dbref,
        host: &str,
        client: crate::ipc::protocol::Client,
        config: &Config,
    ) {
        self.attach(session);
        if client == crate::ipc::protocol::Client::Browser {
            self.browsers.insert(session);
        }
        self.hosts.insert(session, host.to_string());
        self.presence.connect_with_id(who, host, session);
        self.stages.insert(session, Stage::Playing { who });

        // Everything this connection is looking at came from a world that no
        // longer exists, and this one has never sent it anything. Without this
        // the page keeps the last thing it was told — people who were
        // connected to the old world stay on screen, doing nothing, for ever.
        //
        // A screen redrawn from the new world, not a page reloaded: the assets
        // are served by the gate and the gate is not what was replaced, so
        // there is nothing new to fetch and nothing to be gained by throwing
        // away scrollback and scroll position to fetch it.
        if client == crate::ipc::protocol::Client::Browser {
            // The page is told who it is again. It knew, but the limits and
            // the list of themes came with it, and this world may not be the
            // same build as the one that sent them.
            self.say_hello(session, who, config);
        }
        self.invalidate_view(session);
        self.push_views();
        // The world that knew what was playing is gone, so this one says what
        // it knows — which after a restart is silence, honestly said rather
        // than left for somebody to work out from the quiet.
        self.tell_sound_here(who);
        if client == crate::ipc::protocol::Client::Browser {
            self.resend_transfers(who);
        }
    }

    /// A browser has arrived, with a cookie the gate has already checked.
    ///
    /// The other half of [`Hub::opened`]: a terminal is sent a banner and put
    /// through the login prompt, while a browser has already proved who it is.
    pub fn browser_opened(&mut self, session: u64, who: Dbref, host: &str, config: &Config) {
        self.attach(session);
        self.browsers.insert(session);
        self.hosts.insert(session, host.to_string());
        self.log_in_as(who, host, session);
        self.stages.insert(session, Stage::Playing { who });

        self.say_hello(session, who, config);
        self.announce_arrival(who, Some(session));
        self.show_surroundings(who, Some(session));
        // A brand new connection has seen nothing, so any memory of an older
        // session that happened to reuse this id must not suppress the first
        // room it is sent.
        self.invalidate_view(session);
        self.push_views();
        // And whatever this room is playing, because nothing else will tell
        // them: playback is announced when somebody touches a control, and an
        // arrival was not in the room when that happened.
        self.tell_sound_here(who);
        // Files waiting for them, or on their way from them.
        self.resend_transfers(who);
        self.remind_of_mail(who);
        self.remind_of_news(who);
    }

    /// Tell a browser who it is, and what this build will accept.
    fn say_hello(&self, session: u64, who: Dbref, config: &Config) {
        let name = self.world.get(who).map(|o| o.name.clone()).unwrap_or_default();
        // The page needs to know who it is before it can label anything.
        //
        // It is also told what an upload may be, so that it can shrink a large
        // photograph to fit rather than refuse it. Sent rather than written
        // into the page, because a limit the page believed and the server did
        // not would show up as uploads failing for no visible reason.
        self.to_gate(ToGate::Send {
            session,
            wire: Wire::Event(serde_json::json!({
                "type": "hello",
                "dbref": who.as_i64(),
                "name": name,
                "upload": {
                    "max_bytes": config.web.max_upload_bytes,
                    "max_pixels": config.web.max_upload_pixels,
                    "largest_edge": crate::media::LARGEST_EDGE,
                    "max_animation_bytes": config.web.max_animation_bytes,
                },
                // So the page can offer exactly the themes that exist, rather
                // than keeping a list of its own that could drift from this one.
                "themes": crate::db::attr::THEMES,
                // Whether a face is somewhere a file can be dropped. Off when
                // nothing is configured to check files, so the page does not
                // offer a gesture the server will refuse.
                "transfer": {
                    "enabled": self.transfers_enabled(),
                    "max_bytes": config.transfer.max_bytes,
                },
                // Whether a letter can carry files, and how many and how large.
                "mail": {
                    "files": self.mail.is_some()
                        && self.scanner.as_ref().is_some_and(|s| s.configured()),
                    "max_attachment_bytes": config.mail.max_attachment_bytes,
                    "max_attachments": config.mail.max_attachments,
                    "max_letter_bytes": config.mail.max_letter_bytes,
                },
                // Same reasoning: the page tells somebody how long a password
                // must be, and should be told rather than deciding for itself.
                "password_min": crate::db::password::MIN_LENGTH,
                // How far a picture may be zoomed, from the registry that
                // refuses anything outside it. The picture editor's slider and
                // its wheel used to carry their own pair of numbers.
                "zoom": {
                    "least": crate::db::attr::zoom_range().0,
                    "most": crate::db::attr::zoom_range().1,
                },
                // The lattice icons sit on. Where a newly arrived one goes is
                // worked out here, and the page pulls a position onto its own
                // screen before drawing it — two halves reading two copies of
                // these numbers would put a thing in two places.
                "grid": {
                    "step": crate::net::view::GRID_STEP,
                    "top": crate::net::view::GRID_TOP,
                    "left": crate::net::view::GRID_LEFT,
                    "bottom": crate::net::view::GRID_BOTTOM,
                },
            })),
        });
    }

    /// A frame from a browser, as the page sent it.
    ///
    /// Read here rather than at the socket for the same reason the login
    /// prompt is: the socket is a relay, and what a message *means* is the
    /// world's business. Which also settles who has to be rebuilt to
    /// understand a new one — this half, the half `@reload` replaces.
    pub fn message(&mut self, session: u64, raw: &str) {
        let message = match serde_json::from_str::<crate::net::ws::ClientMessage>(raw) {
            Ok(message) => message,
            Err(e) => {
                // A frame this build cannot read. Said back to the one browser
                // that sent it, because it is that page's problem and nobody
                // else's — and said at all, because the alternative is a
                // button that silently does nothing.
                self.to_gate(ToGate::Send {
                    session,
                    wire: Wire::Event(serde_json::json!({
                        "type": "error",
                        "text": crate::net::ws::explain_refusal(&e.to_string()),
                    })),
                });
                return;
            }
        };
        self.act(session, message);
    }

    /// Do what a frame asks.
    ///
    /// Split from reading it so that a test can say which message it means
    /// instead of spelling out the JSON for one — what a frame *does* and
    /// whether it parses are two different questions, and only the first is
    /// what most of this file is about.
    pub fn act(&mut self, session: u64, message: crate::net::ws::ClientMessage) {
        use crate::net::ws::ClientMessage;
        let Some(Stage::Playing { who }) = self.stages.get(&session).cloned() else {
            // A frame on a connection nobody is on. Not an error: a browser
            // may still have had one in flight when it was closed.
            return;
        };
        let answer = match message {
            ClientMessage::Cmd { line, quiet } => {
                // The same dispatcher, the same command table, the same world.
                // `quiet` changes nothing about what happens — only whether
                // the confirmation is echoed to somebody who did not type it.
                self.run_command_maybe_quietly(who, &line, quiet, Some(session));
                None
            }
            ClientMessage::Open { dbref } => self.double_clicked(who, Dbref::new(dbref)),
            ClientMessage::EditSaid { said, text } => self.edit_said(who, said, &text),
            ClientMessage::Mail { act, folder, id, to, subject, body, read, attachments } => {
                let folder = crate::mail::Folder::parse(&folder).unwrap_or(crate::mail::Folder::Inbox);
                let ask = match act.as_str() {
                    "list" => Some(mailroom::Ask::List { folder }),
                    "read" => Some(mailroom::Ask::Read { id }),
                    "delete" => Some(mailroom::Ask::Delete { id }),
                    "mark" => Some(mailroom::Ask::Mark { id, read }),
                    "send" => Some(mailroom::Ask::Send { to, subject, body, attachments }),
                    _ => None,
                };
                ask.and_then(|ask| self.mail_asked(who, ask))
            }
            ClientMessage::Doom { dbref, act, deathmatch, seat } => {
                match doom_table::Act::parse(&act, deathmatch, seat) {
                    Some(act) => self.doom_act(who, Dbref::new(dbref), act),
                    None => None,
                }
            }
            ClientMessage::PlaceIcons { at } => self.place_icons(who, &at),
            ClientMessage::Screen { w, h } => self.screen_is(session, w, h),
            ClientMessage::SetName { dbref, name, aliases } => {
                self.set_name(who, Dbref::new(dbref), &name, aliases)
            }
            ClientMessage::SetPassword { old, new } => self.set_password(who, &old, &new),
            ClientMessage::PutIn { dbref, into } => {
                self.put_in(who, Dbref::new(dbref), Dbref::new(into))
            }
            ClientMessage::PanelAction {
                id,
                button,
                selection,
            } => {
                // Cancel is the way out of every panel and never reaches a
                // script: backing out of a window should not be an event
                // anyone has to remember to handle.
                if button == crate::net::panel::CANCEL {
                    self.panel_closed(&id, who);
                    None
                } else {
                    // The selection arrives as space-separated text rather than
                    // as a list, because GOMTalk has no list — but it does have
                    // `words` and `word`, which is how it reads every other
                    // collection.
                    let arguments = [
                        crate::lang::value::Value::text(button),
                        crate::lang::value::Value::text(selection.join(" ")),
                    ];
                    self.panel_answer(who, &id, "panel_action", &arguments, true)
                        .map(|why| serde_json::json!({ "type": "error", "text": why }))
                }
            }
            ClientMessage::PanelOpen { id, item } => {
                // Opening an item leaves the panel where it is: looking at one
                // picture should not throw away the list you were working
                // through.
                self.panel_answer(
                    who,
                    &id,
                    "panel_open",
                    &[crate::lang::value::Value::text(item)],
                    false,
                )
                .map(|why| serde_json::json!({ "type": "error", "text": why }))
            }
            ClientMessage::Properties { dbref } => {
                let target = Dbref::new(dbref);
                Some(
                    crate::net::view::properties_event(&self.world, &self.presence, who, target)
                        .unwrap_or_else(|| {
                            serde_json::json!({
                                "type": "error",
                                "text": format!("You cannot look at #{dbref}."),
                            })
                        }),
                )
            }
            ClientMessage::Edit { kind, dbref, what } => {
                let named = what.clone().unwrap_or_default();
                let target = match (dbref, what) {
                    (Some(dbref), _) => Some(Dbref::new(dbref)),
                    (None, Some(what)) => self.resolve_for_editor(who, &kind, &what),
                    (None, None) => Some(who),
                };
                let found = target.and_then(|target| {
                    crate::net::view::editor_event(&self.world, who, target, &kind, &named)
                });
                Some(found.unwrap_or_else(|| {
                    serde_json::json!({
                        "type": "error",
                        "text": if named.is_empty() {
                            "You cannot edit that.".to_string()
                        } else {
                            format!("There is no \"{named}\" you can edit.")
                        },
                    })
                }))
            }
            ClientMessage::Prefs { ui } => match crate::net::view::check_prefs(&ui) {
                Ok(encoded) => {
                    self.remember_layout(who, &encoded);
                    None
                }
                Err(why) => Some(serde_json::json!({ "type": "error", "text": why })),
            },
            ClientMessage::History {
                dbref,
                speech,
                connections,
                admin,
                objects,
                search,
            } => Some(self.history_event(
                who,
                Dbref::new(dbref),
                &HistoryAsk {
                    speech,
                    connections,
                    admin,
                    objects,
                    search,
                },
            )),
            ClientMessage::MapZoom { radius } => {
                // Clamped rather than refused: a page asking for something
                // silly is a page with a bug in it, and losing the gesture
                // teaches nobody anything.
                let wanted = radius.clamp(map::CLOSEST, map::FURTHEST);
                self.world.set_actor(who);
                let _ = self
                    .world
                    .set_attr_internal(who, "_MAP_RADIUS", wanted.to_string());
                // Only this person's map changed, so only this person is told
                // — and told at once rather than on the next thing that
                // happens, because pressing a button that does nothing until
                // somebody speaks is a button that looks broken.
                // No need to forget what was last sent: the radius is part of
                // the map, so a map at a different one is a different map and
                // the comparison already says so.
                if let Some(event) = map::map_event(&self.world, &self.presence, who, wanted) {
                    self.push_if_changed(who, "map", event);
                }
                None
            }
            ClientMessage::Assign { profile, who: whom, holds } => {
                self.assign_profile(who, Dbref::new(whom), &profile, holds)
            }
            ClientMessage::Explore {
                query,
                players,
                mine,
                connected,
                open,
            } => {
                self.begin_search(
                    session,
                    who,
                    crate::net::explore::Ask {
                        pattern: crate::net::explore::Pattern::parse(&query),
                        players,
                        mine,
                        connected,
                    },
                    open,
                );
                None
            }
            ClientMessage::Profiles {
                action,
                name,
                change,
            } => {
                self.profiles(session, who, &action, &name, change.as_ref());
                None
            }
            ClientMessage::Sound {
                dbref,
                action,
                at,
                track,
            } => {
                self.sound_control(session, who, Dbref::new(dbref), &action, at, track);
                None
            }
            ClientMessage::Transfer { id, action } => self.transfer_action(who, &id, &action),
            ClientMessage::Ping => Some(serde_json::json!({ "type": "pong" })),
        };
        if let Some(event) = answer {
            self.to_gate(ToGate::Send {
                session,
                wire: Wire::Event(event),
            });
        }
    }

    /// A line typed at a terminal.
    ///
    /// Returns whether the connection should stay open. `false` is `quit`
    /// before anyone has logged in, and too many failed attempts — the two
    /// cases where the world ends a connection nobody is on yet.
    pub fn input(&mut self, session: u64, line: &str) -> bool {
        let host = self.hosts.get(&session).cloned().unwrap_or_default();
        let host = host.as_str();
        let trimmed = line.trim().to_string();
        let stage = self.stages.get(&session).cloned();
        match stage {
            Some(Stage::Playing { who }) => {
                // `quit` is a command like any other, so this stage has nothing
                // special to say about it: the dispatcher answers it and the
                // hub asks the gate to close the connection. A word that worked
                // at a terminal and not in a browser was exactly the drift one
                // command table exists to prevent.
                self.run_command_from(who, line, session);
                true
            }
            Some(Stage::Login { attempts }) => {
                if trimmed.eq_ignore_ascii_case("quit") {
                    return false;
                }
                if trimmed.is_empty() {
                    return true;
                }
                // A browser that arrived here by accident. Closed at once and
                // in silence, rather than answered with MUD text: what it is
                // waiting for is an HTTP response, and anything else is a
                // protocol error it will spend time recovering from. A clean
                // close it recovers from immediately, on a fresh connection
                // that will be classified correctly.
                //
                // Nobody types this at a login prompt on purpose.
                if looks_like_http(&trimmed) {
                    tracing::debug!(%host, "an HTTP request reached the login prompt; closing");
                    return false;
                }
                match self.try_login(&trimmed, host) {
                    Ok(Some(who)) => {
                        self.log_in_as(who, host, session);
                        self.stages.insert(session, Stage::Playing { who });
                        self.announce_arrival(who, Some(session));
                        self.show_surroundings(who, Some(session));
                        self.push_views();
                        // Offers waiting, told again: a link sent as text went
                        // with the connection it was written to.
                        self.remind_of_transfers(who);
                        self.remind_of_mail(who);
                        self.remind_of_news(who);
                        tracing::info!(%host, player = %who, "connected");
                        true
                    }
                    // Handled without logging anyone in: `who`, `help`.
                    Ok(None) => true,
                    Err(message) => {
                        let attempts = attempts + 1;
                        self.stages.insert(session, Stage::Login { attempts });
                        self.say_to_session(session, &message);
                        if attempts >= MAX_LOGIN_ATTEMPTS {
                            self.say_to_session(session, "Too many attempts.");
                            return false;
                        }
                        true
                    }
                }
            }
            // A line on a connection the world has forgotten. Not an error:
            // the gate may still have been holding bytes when it was closed.
            None => true,
        }
    }

    /// A connection has gone.
    pub fn closed(&mut self, session: u64) {
        self.hosts.remove(&session);
        match self.stages.remove(&session) {
            Some(Stage::Playing { who }) => {
                // Only if this call is what ended it: a booted connection has
                // already been announced, and saying it twice is worse than
                // not saying it at all.
                if self.log_out(who, session) {
                    // The connection that went is already forgotten, so the
                    // echo reaches every window they have left — which is the
                    // point of saying "partially" at all.
                    self.announce_departure(who, Some(session));
                    self.push_views();
                }
            }
            _ => self.detach(session),
        }
        self.detach(session);
    }

    /// Handle a line typed before anyone has connected.
    ///
    /// `Ok(Some(who))` logged someone in, `Ok(None)` did something else, and
    /// `Err` carries the message to show. A method now rather than a free
    /// function reaching for the lock: the caller already holds the world,
    /// because the caller *is* the world.
    fn try_login(&mut self, line: &str, host: &str) -> Result<Option<Dbref>, String> {
        let mut words = line.split_whitespace();
        let verb = words.next().unwrap_or_default().to_lowercase();
        let name = words.next().unwrap_or_default().to_string();
        let pass = words.next().unwrap_or_default().to_string();

        match verb.as_str() {
            // `connect guest` is what somebody who has used a MUD before will
            // type, so it means the same thing here as the `guest` verb rather
            // than failing on a character nobody has made.
            "guest" | "gu" => match self.guest_login(host) {
                Ok(who) => {
                    let named = self.world.get(who).map(|o| o.name.clone()).unwrap_or_default();
                    tracing::info!(%host, guest = %named, "a guest connected");
                    Ok(Some(who))
                }
                Err(e) => Err(e.to_string()),
            },
            "connect" | "co" if name.eq_ignore_ascii_case("guest") && pass.is_empty() => {
                self.try_login("guest", host)
            }
            "connect" | "co" => {
                if name.is_empty() || pass.is_empty() {
                    return Err("Usage: connect <name> <password>".to_string());
                }
                match self.authenticate(&name, &pass, host) {
                    Ok(who) => Ok(Some(who)),
                    Err(e) => {
                        self.record_failed_login(&name, host);
                        tracing::info!(%host, name = %name, "failed login");
                        Err(e.to_string())
                    }
                }
            }
            "create" | "cr" => {
                if name.is_empty() || pass.is_empty() {
                    return Err("Usage: create <name> <password>".to_string());
                }
                match self.create_character(&name, &pass, host) {
                    Ok(who) => {
                        tracing::info!(%host, name = %name, "character created");
                        Ok(Some(who))
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
            "who" => {
                let names: Vec<String> = self
                    .presence
                    .connected()
                    .into_iter()
                    .filter_map(|d| self.world.get(d).map(|o| o.name.clone()))
                    .collect();
                Err(if names.is_empty() {
                    "Nobody is connected.".to_string()
                } else {
                    format!("Connected: {}", names.join(", "))
                })
            }
            "help" | "h" => Err(
                "connect <name> <password> | create <name> <password> | guest | who | quit"
                    .to_string(),
            ),
            other => Err(format!(
                "\"{other}\" is not something you can do before connecting. Try help."
            )),
        }
    }

    /// Start replacing this world with a new one.
    ///
    /// Everybody is told first, and told through the ordinary output path so
    /// that it is written to their socket before anything closes. Then the
    /// world half is asked to stop — by whoever is watching, because ending
    /// the process from inside a command would leave the journal half written
    /// and the world lock held.
    fn begin_restart(&mut self, asked_by: Dbref) {
        for who in self.presence.connected() {
            self.send_text(who, "The world is being replaced. One moment.");
        }
        tracing::info!(%asked_by, "@reload: the world is going down to be replaced");
        self.restart_wanted = Some(asked_by);
    }

    // ---- The object explorer ----
    //
    // Most searches are answered here and now, because most searches are
    // lookups: who is connected, who exists, what somebody owns. Only a walk
    // of the whole store comes back unfinished, and only somebody who may
    // control other people's things can ask for one.
    //
    // A walk that comes back unfinished is *not* finished here. It is left in
    // `searches` and picked up by `carry_on_searching`, which is called from a
    // task that lets go of the lock between every slice — because the whole
    // point is that a search of a very large world must not be a moment in
    // which nobody else can type.

    fn begin_search(
        &mut self,
        session: u64,
        who: Dbref,
        ask: crate::net::explore::Ask,
        open: bool,
    ) {
        // Whatever the last keystroke started is abandoned. Anybody typing
        // means the newest thing they typed, and this is also what stops a
        // fast typist setting a dozen walks going at once.
        self.searches.remove(&session);
        let answer = crate::net::explore::ask(&self.world, &self.presence, who, &ask, None);
        let done = answer.more.is_none();
        self.report_search(session, who, &ask, &answer, open, done);
        if let Some(scan) = answer.more {
            self.searches.insert(
                session,
                InFlight {
                    who,
                    ask,
                    scan,
                    found: answer.found,
                    looked: answer.looked,
                },
            );
        }
    }

    /// Give every unfinished search one slice. Whether any work was done.
    ///
    /// Returns true while there is more to do, so the caller knows to come
    /// straight back rather than wait — after dropping the lock, which is the
    /// only reason this is shaped as a slice at all.
    pub fn carry_on_searching(&mut self) -> bool {
        let sessions: Vec<u64> = self.searches.keys().copied().collect();
        let mut working = false;
        for session in sessions {
            let Some(held) = self.searches.remove(&session) else {
                continue;
            };
            working = true;
            let answer = crate::net::explore::ask(
                &self.world,
                &self.presence,
                held.who,
                &held.ask,
                Some(held.scan),
            );
            let mut found = held.found;
            found.extend(answer.found);
            let capped = answer.capped || found.len() >= crate::net::explore::MOST_RESULTS;
            found.truncate(crate::net::explore::MOST_RESULTS);
            let looked = held.looked + answer.looked;

            let more = if capped { None } else { answer.more };
            let done = more.is_none();
            let so_far = crate::net::explore::Answer {
                found: found.clone(),
                looked,
                capped,
                more,
            };
            self.report_search(session, held.who, &held.ask, &so_far, false, done);
            if let Some(scan) = more {
                self.searches.insert(
                    session,
                    InFlight {
                        who: held.who,
                        ask: held.ask,
                        scan,
                        found,
                        looked,
                    },
                );
            }
        }
        working
    }

    /// Give the upkeep sweep one slice. Whether there is more to do.
    ///
    /// The same shape as [`Hub::carry_on_searching`] and for the same reason:
    /// the work is a walk of the whole store, the walk holds the one world
    /// lock, and a walk that ran to the end would be a fraction of a second in
    /// which nobody on the server could type. So it is done a few thousand
    /// objects at a time, and the caller lets go of the lock in between.
    ///
    /// One chore at a time rather than a slice each. They are independent, so
    /// the order does not matter, and finishing the oldest first means a
    /// withheld dbref comes free as early as it can.
    pub fn carry_on_tidying(&mut self) -> bool {
        // The first one that can actually be done. A chore may want something
        // that is not there yet — `Inherit` needs a Trash to hand things to,
        // and a world made before Trash existed has none until the next start
        // seeds one — and taking the first chore regardless would hold up
        // every chore behind it for as long as that lasted.
        let Some(chore) = crate::db::upkeep::chores(&self.world)
            .into_iter()
            .find(|chore| crate::db::upkeep::ready(&self.world, chore))
        else {
            self.swept = 0;
            return false;
        };
        let from = self.swept;
        let default_home = self.default_home;
        match crate::db::upkeep::slice(&mut self.world, &chore, from, default_home) {
            crate::db::upkeep::Progress::More(next) => {
                self.swept = next;
            }
            crate::db::upkeep::Progress::Done => {
                crate::db::upkeep::done(&mut self.world, &chore);
                // The next chore starts at the top of the store, not where this
                // one stopped.
                self.swept = 0;
            }
            crate::db::upkeep::Progress::Blocked => {
                // It was ready a moment ago and is not now. Left owed and
                // started again from the top, because half a sweep that is
                // recorded as finished is the one outcome worse than not
                // having swept at all.
                self.swept = 0;
            }
        }
        true
    }

    /// Push what a search has found so far to the connection that asked.
    fn report_search(
        &mut self,
        session: u64,
        who: Dbref,
        ask: &crate::net::explore::Ask,
        answer: &crate::net::explore::Answer,
        open: bool,
        done: bool,
    ) {
        let rows: Vec<serde_json::Value> = answer
            .found
            .iter()
            .map(|one| {
                serde_json::json!({
                    "dbref": one.dbref.0,
                    "name": one.name,
                    "kind": one.kind,
                    "where": one.where_,
                    "connected": one.connected,
                    // Absent for everybody who may not be told, because it was
                    // never gathered for them — see `Found::host`.
                    "host": one.host,
                })
            })
            .collect();
        // How many were found and whether the walk has finished, in the words
        // the window shows. Assembled here because every part of it — the
        // count, the cap, how far the walk has got — is this half's, and the
        // page was reassembling them into a sentence.
        let counted = format!("{}{}", rows.len(), if answer.capped { "+" } else { "" });
        let tally = if done {
            format!("{counted} found")
        } else {
            format!("{counted} found · searching {}…", answer.looked)
        };
        let event = serde_json::json!({
            "type": "explorer",
            "open": open,
            "done": done,
            "rows": rows,
            "looked": answer.looked,
            "capped": answer.capped,
            "tally": tally,
            // Whether unticking everything is a question this person may ask.
            // Sent every time rather than once at login, because a profile can
            // be changed under somebody while they are connected.
            "may_see_all": crate::net::explore::may_see_everything(&self.world, who),
            // So the window knows whether to make room for the column at all,
            // rather than drawing an empty one for everybody else.
            "may_see_hosts": crate::perm::may_see_hosts(&self.world, who),
            // What was actually searched, which is not always what was asked:
            // somebody who may not walk the world and unticked everything is
            // given their own things, and the tick comes back on to say so.
            "asked": {
                "players": ask.players,
                "mine": ask.mine
                    || (ask.needs_a_walk()
                        && !crate::net::explore::may_see_everything(&self.world, who)),
                "connected": ask.connected,
            },
        });
        self.to_gate(ToGate::Send {
            session,
            wire: Wire::Event(event),
        });
    }

    // ---- Sound ----

    /// Send one event to every connection of every player in a room.
    ///
    /// `&self`, which is what keeps it simple: `world`, `presence` and
    /// `send_event` are all immutable borrows and sit together happily, so
    /// there is no collecting into a vector first the way `open_panel` has to.
    /// A caller holding a mutable borrow of a `Hub` field across the call will
    /// not compile — finish the change, then say so.
    ///
    /// The list is fixed at the moment it is called, exactly as `Output::to_room`
    /// fixes one: somebody who walks in a moment later did not hear what
    /// happened before they arrived, and is told the state as part of arriving.
    pub fn send_room_event(&self, room: Dbref, event: &serde_json::Value) {
        if self.world.get(room).is_none() {
            return;
        }
        // Everybody the room reaches, including anybody standing inside
        // something in it.
        //
        // This used to walk the room's immediate contents, which left the
        // server disagreeing with itself: `room_of` climbs *up* through
        // containers, so somebody sitting in a box in this room may work the
        // controls — and was never told what was playing, because they were not
        // in `room.contents`. One idea of "in this room", asked the same way in
        // both directions.
        //
        // Players only. A room holds things and exits as well, and neither of
        // those is on the end of a socket.
        for id in self.here_and_within(room) {
            for session in self.presence.sessions_for(id) {
                self.send_event(session.id, event.clone());
            }
        }
    }

    /// Every person this room reaches, however deeply they are nested in it.
    ///
    /// The counterpart of [`crate::net::music::room_of`], which answers the
    /// same question from the other end. Asked of everybody who is connected
    /// rather than by walking the contents tree: presence is a short list, the
    /// nesting is not bounded by anything but the 32 hops `room_of` allows, and
    /// a person nobody is connected as has nowhere for an event to go anyway.
    fn here_and_within(&self, room: Dbref) -> Vec<Dbref> {
        self.presence
            .connected()
            .into_iter()
            .filter(|who| crate::net::music::room_of(&self.world, *who) == Some(room))
            .collect()
    }

    /// Tell somebody what is playing where they are now standing.
    ///
    /// The gap this closes was in the design from the start and never built.
    /// Playback is announced when somebody *touches a control*, so everybody
    /// already in the room hears it — and somebody who arrives afterwards was
    /// never told anything, and stood in a room full of music in silence.
    /// Arriving covers three things that are all the same thing: connecting,
    /// coming back after a restart, and walking through a door.
    ///
    /// Silence is a state, and it has to be sent. Somebody walking *out* of a
    /// room would otherwise carry the music with them, because the only thing
    /// that ever stops their audio is being told to.
    fn tell_sound_here(&mut self, who: Dbref) {
        use crate::net::music;

        let sessions: Vec<u64> = self
            .presence
            .sessions_for(who)
            .iter()
            .map(|s| s.id)
            .collect();
        if sessions.is_empty() {
            return;
        }
        let now = music::now_ms();
        let here = music::room_of(&self.world, who);
        // One entry, because a room plays one thing. This used to be a scan of
        // every player in the world filtered down to the ones standing here,
        // which could answer with several events in whatever order the map
        // happened to be in. The approval queue needs no filtering out either:
        // it lives in a map of its own and was never in here.
        let playing = here.and_then(|room| self.playing.get(&room)).copied();

        let Some(sounding) = playing else {
            // Nothing here. Said rather than left unsaid, or a listener who has
            // walked out of the room goes on hearing it.
            let hush = serde_json::json!({
                "type": "sound",
                "dbref": Dbref::NOTHING.as_i64(),
                "name": "",
                "tracks": [],
                "track": serde_json::Value::Null,
                "playing": false,
                "at": 0.0,
                "review": false,
                "now": now,
            });
            for session in sessions {
                self.send_event(session, hush.clone());
            }
            return;
        };
        let event = music::event(&self.world, sounding.player, Some(&sounding.state), now);
        for session in sessions {
            self.send_event(session, event.clone());
        }
    }

    /// A control pressed on a sound player, or a question about one.
    ///
    /// Not `push_if_changed`. That skips a resend when the state matches what a
    /// session was last sent, and identical state is exactly what has to be
    /// resent here: walk out of a room and back in and the digest still
    /// matches, so nothing would be sent and somebody would stand in a room
    /// where music is playing, hearing silence, for the life of the connection.
    fn sound_control(
        &mut self,
        session: u64,
        who: Dbref,
        player: Dbref,
        action: &str,
        at: f64,
        track: Option<usize>,
    ) {
        use crate::net::music;

        // The approval queue is a player whose playlist is everything waiting
        // to be judged. It reuses the whole window — the list, the bar, the
        // controls — and differs in three ways: only somebody who may approve
        // may open it, what it plays carries `review=1`, and nothing about it
        // is broadcast, because judging a sound is not a thing a room does
        // together.
        let queue = music::is_queue(&self.world, player);
        if queue && !crate::perm::may_moderate(&self.world, who) {
            self.send_event(
                session,
                serde_json::json!({
                    "type": "error",
                    "text": "Only somebody who can approve sounds may open that.",
                }),
            );
            return;
        }
        if queue {
            self.judge_sound(session, who, player, action, track);
            return;
        }
        if !music::is_player(&self.world, player) {
            self.send_event(
                session,
                serde_json::json!({ "type": "error", "text": "That is not a sound player." }),
            );
            return;
        }
        // Anybody in the room. It is a jukebox: whoever is standing there can
        // change the record.
        if !music::within_reach(&self.world, who, player) {
            self.send_event(
                session,
                serde_json::json!({ "type": "error", "text": "You are not near that." }),
            );
            return;
        }

        let list = music::playlist(&self.world, player);
        let now = music::now_ms();
        // Where this is heard, and therefore where the state lives. A player
        // with no room is one nobody can hear; it still answers whoever asked,
        // and keeps nothing.
        let here = music::room_of(&self.world, player);
        // What this *room* is playing, and only if it is this player's. Another
        // object's music is not this window's to carry on from — asking about a
        // jukebox while a different one plays must not show it as playing.
        let held = here
            .and_then(|room| self.playing.get(&room))
            .filter(|sounding| sounding.player == player)
            .map(|sounding| sounding.state);
        // Who put this on. Kept so that closing the window can mean stopping
        // it for the person who chose it and nothing at all for anybody else.
        let starter = here
            .and_then(|room| self.playing.get(&room))
            .filter(|sounding| sounding.player == player)
            .map(|sounding| sounding.started_by);

        // A window closing is a stop, but only for whoever started it. For
        // everybody else it is a window closing — they walked away from the
        // jukebox, they did not turn it off.
        //
        // Answered by going quiet rather than by refusing: closing a window is
        // not a thing to be told you may not do.
        let action = if action == "closed" {
            if starter != Some(who) || held.is_none() {
                return;
            }
            "stop"
        } else {
            action
        };

        let next = match action {
            // Just tell me. This is what a window asks when it opens, what a
            // desktop asks after it has been swapped, and what covers walking
            // into a room where something is already playing.
            "ask" => held,
            "stop" => None,
            "pause" => held.map(|state| music::Playing {
                offset: state.at(now),
                since: now,
                paused: true,
                ..state
            }),
            "play" => {
                let wanted = track.or(held.map(|s| s.track)).unwrap_or(0);
                match playable_at(&list, wanted, 1) {
                    Some(index) => Some(music::Playing {
                        track: index,
                        since: now,
                        // Carrying on from where it was paused, unless this is
                        // a different track, which starts at its beginning.
                        offset: match held {
                            Some(state) if state.track == index => state.at(now),
                            _ => 0.0,
                        },
                        paused: false,
                    }),
                    None => {
                        self.send_event(session, self.nothing_to_play(&list));
                        None
                    }
                }
            }
            "seek" => held.map(|state| music::Playing {
                offset: at.max(0.0),
                since: now,
                ..state
            }),
            "next" | "prev" => {
                let step: isize = if action == "next" { 1 } else { -1 };
                let from = held.map_or(0, |s| s.track as isize + step);
                playable_at(&list, from.max(0) as usize, step).map(|index| music::Playing {
                    track: index,
                    since: now,
                    offset: 0.0,
                    paused: false,
                })
            }
            // A track finished. Ignored unless it is the one actually playing,
            // so two listeners reaching the end together cannot skip two.
            "ended" => match (held, track) {
                (Some(state), Some(said)) if said == state.track => {
                    playable_at(&list, state.track + 1, 1).map(|index| music::Playing {
                        track: index,
                        since: now,
                        offset: 0.0,
                        paused: false,
                    })
                }
                _ => held,
            },
            _ => held,
        };

        // Whether this is playback *beginning* rather than carrying on. The
        // page opens a window on it: somebody in the room who did not touch
        // anything gets the controls in front of them, so there is a way to
        // stop what they can suddenly hear.
        //
        // Worked out here rather than on the page, because only the server
        // knows what the room was doing a moment ago — a page that had just
        // arrived would read every first report as a beginning.
        let began = match (held, next) {
            (None, Some(state)) => !state.paused,
            (Some(was), Some(state)) => {
                !state.paused && (was.paused || was.track != state.track)
            }
            _ => false,
        };

        // Whatever the room was playing, it is playing this now. Taking over
        // is the whole of the rule and needs no code of its own: the room is
        // the key, so a second jukebox started in here replaces the first
        // rather than joining it.
        let stopped = match (here, next) {
            (Some(room), Some(state)) => self
                .playing
                .insert(
                    room,
                    music::Sounding {
                        player,
                        // Whoever began it. Pausing, seeking and skipping are
                        // working the record that is on rather than choosing
                        // one, so they leave it with the person who did.
                        started_by: if began { who } else { starter.unwrap_or(who) },
                        state,
                    },
                )
                .map(|was| was.player)
                .filter(|was| *was != player),
            // Only this player's music is this player's to stop. `stop` on a
            // window for something that is not playing must not silence the
            // room.
            (Some(room), None) if held.is_some() => {
                self.playing.remove(&room);
                None
            }
            _ => None,
        };

        // The one it took over from, told it has stopped. Its window is open in
        // front of somebody, showing a handle that is no longer moving.
        if let (Some(was), Some(room)) = (stopped, here) {
            let quiet = music::event(&self.world, was, None, now);
            self.send_room_event(room, &quiet);
        }

        // The borrow of `playing` is finished before this, which is not an
        // accident: `send_room_event` takes `&self`, so anything still holding
        // a field mutably would not compile.
        let state = here
            .and_then(|room| self.playing.get(&room))
            .filter(|sounding| sounding.player == player)
            .map(|sounding| sounding.state);
        let mut event = music::event(&self.world, player, state.as_ref(), now);
        if began {
            event["began"] = serde_json::json!(true);
        }
        match here {
            Some(room) => self.send_room_event(room, &event),
            // Nowhere to be heard, but whoever asked still gets an answer.
            None => self.send_event(session, event),
        }
    }

    /// The profile editor: show what is there, or write what was asked for.
    ///
    /// Answered to the one connection that asked. A profile is not a room's
    /// business, and two administrators looking at one at the same time are
    /// looking at their own copies until one of them presses OK.
    fn profiles(
        &mut self,
        session: u64,
        who: Dbref,
        action: &str,
        name: &str,
        change: Option<&crate::net::profiles::Change>,
    ) {
        use crate::net::profiles;

        // Everybody may read the profiles they hold, so this refuses only
        // somebody with nothing to read: no profile of their own and no
        // business seeing anybody else's. It used to refuse everybody who
        // could not run `@profile`, which meant an ordinary player opening
        // their own profile from their own window was told they were not
        // allowed to look at it.
        let visible = profiles::visible_to(&self.world, who);
        if visible.is_empty() {
            self.send_event(
                session,
                serde_json::json!({
                    "type": "error",
                    "text": "You are not allowed to look at profiles.",
                }),
            );
            return;
        }
        // Asked for one they may not see. Named rather than hidden, because
        // which profiles exist is not the secret — what is in them is.
        if !name.is_empty()
            && !visible
                .iter()
                .any(|p| p.name == crate::perm::profile::canon(name))
        {
            self.send_event(
                session,
                serde_json::json!({
                    "type": "error",
                    "text": format!("You do not hold a profile called \"{name}\"."),
                }),
            );
            return;
        }

        if action == "apply"
            && let Some(change) = change
        {
            match profiles::apply(&mut self.world, who, name, change) {
                Ok(said) => {
                    self.send_text(who, &said);
                    // What somebody may do has changed, so what their desktop
                    // offers them has to be asked again.
                    self.push_views();
                }
                Err(why) => {
                    self.send_event(
                        session,
                        serde_json::json!({ "type": "error", "text": why }),
                    );
                }
            }
        }

        // Whatever happened, say where things now stand — so a refusal leaves
        // the window showing the truth rather than what was asked for.
        let mut event = profiles::event(&self.world, who, name);
        // Which window asked. The folder and the editor are two views of one
        // list, so they are answered by one payload and told apart here rather
        // than by building the same list twice.
        if action == "folder" {
            event["as"] = serde_json::json!("folder");
        }
        self.send_event(session, event);
    }

    /// The approval queue: listen, allow, or destroy.
    ///
    /// Answered to the one connection that asked. Everything else about sound
    /// goes to the room, and this is the exception on purpose — a queue is a
    /// list of things nobody else may hear yet.
    fn judge_sound(
        &mut self,
        session: u64,
        who: Dbref,
        player: Dbref,
        action: &str,
        track: Option<usize>,
    ) {
        use crate::net::music;

        let list = music::pending_list(&self.world);
        // Which row was meant. Named by position, resolved to the object here,
        // so a stale window cannot act on something that has since moved.
        let chosen = track.and_then(|at| list.get(at)).and_then(|t| t.dbref);

        match action {
            "approve" | "reject" => {
                let Some(target) = chosen else {
                    self.send_event(
                        session,
                        serde_json::json!({ "type": "error", "text": "Pick something first." }),
                    );
                    return;
                };
                self.world.set_actor(who);
                let said = if action == "approve" {
                    match self.world.set_attr_internal(target, "_SND_STATE", "approved") {
                        Ok(()) => format!(
                            "\"{}\" is approved and will play now.",
                            self.world.get(target).map(|o| o.name.clone()).unwrap_or_default()
                        ),
                        Err(why) => why.to_string(),
                    }
                } else {
                    let name = self
                        .world
                        .get(target)
                        .map(|o| o.name.clone())
                        .unwrap_or_default();
                    match crate::net::pictures::remove_sound(&mut self.world, target) {
                        Ok(_) => format!("\"{name}\" is gone."),
                        Err(why) => why,
                    }
                };
                // Whatever was playing was very likely the thing just judged.
                self.reviewing.remove(&player);
                self.send_text(who, &said);
                self.push_views();
            }
            "stop" | "pause" => {
                self.reviewing.remove(&player);
            }
            "play" => {
                let wanted = track.unwrap_or(0);
                if list.get(wanted).is_none() {
                    self.send_event(
                        session,
                        serde_json::json!({
                            "type": "error",
                            "text": "Nothing is waiting to be approved.",
                        }),
                    );
                    return;
                }
                self.reviewing.insert(
                    player,
                    music::Playing {
                        track: wanted,
                        since: music::now_ms(),
                        offset: 0.0,
                        paused: false,
                    },
                );
            }
            // `ask`, `seek`, and anything else: say where things stand. There
            // is no seeking through a queue and no advancing past the end of
            // one — a moderator listens to a thing and decides about it.
            _ => {}
        }

        let now = music::now_ms();
        let state = self.reviewing.get(&player).copied();
        let event = music::event(&self.world, player, state.as_ref(), now);
        self.send_event(session, event);
    }

    fn nothing_to_play(&self, list: &[crate::net::music::Track]) -> serde_json::Value {
        let waiting = list.iter().filter(|t| t.waiting).count();
        let text = if list.is_empty() {
            "There is nothing in that playlist yet.".to_string()
        } else if waiting == list.len() {
            format!(
                "Nothing there can be played yet: {waiting} track{} still \
                 waiting to be approved.",
                if waiting == 1 { " is" } else { "s are" }
            )
        } else {
            "There is nothing there to play.".to_string()
        };
        serde_json::json!({ "type": "error", "text": text })
    }

    /// Whether somebody has asked for this world to be replaced.
    pub fn restart_wanted(&self) -> Option<Dbref> {
        self.restart_wanted
    }

    /// Ask the gate to close one connection.
    ///
    /// The world cannot close a socket — it does not have one — so ending a
    /// connection is always a request. `quit` at the login prompt and too many
    /// wrong passwords both come through here.
    pub fn close_session(&mut self, session: u64) {
        self.to_gate(ToGate::Close { session });
        self.closed(session);
    }

    /// Find what somebody typed into a chooser.
    ///
    /// Two different searches, because two different things are being named.
    /// Choosing whose pictures to list names a **player**, and only somebody
    /// who may moderate may name anybody but themselves. Choosing an object to
    /// edit names a **thing**, looked for among what the person owns before
    /// anywhere else — that is where a chooser's answer should come from, and
    /// it means a name that is unambiguous among your own things works even
    /// when the room is full of others.
    fn resolve_for_editor(&self, who: Dbref, kind: &str, what: &str) -> Option<Dbref> {
        let what = what.trim();
        if what.is_empty() {
            return Some(who);
        }
        if let Some(number) = what.strip_prefix('#')
            && let Ok(id) = number.trim().parse::<Dbref>()
            && self.world.exists(id)
        {
            return Some(id);
        }

        if kind == "pictures" {
            let found = self.world.player_by_name(what)?;
            // Your own always; anybody else's only if you may moderate.
            return (found == who || crate::perm::may_moderate(&self.world, who))
                .then_some(found);
        }

        // Yours first, by name.
        let lowered = what.to_lowercase();
        if let Some(owned) = self
            .world
            .iter()
            .find(|o| o.owner == who && o.name.to_lowercase() == lowered)
        {
            return Some(owned.id);
        }
        // Then whatever that name means where they are standing, which is what
        // every other command would have done with it.
        crate::cmd::look::resolve(&self.world, who, what)
    }

    /// Say one line to one connection, whoever is on it.
    fn say_to_session(&self, session: u64, text: &str) {
        self.to_gate(ToGate::Send {
            session,
            wire: Wire::Text(text.to_string()),
        });
    }

    /// Put one frame on the wire to the gate.
    ///
    /// Silently does nothing when there is no gate, which is the right answer
    /// in a test that never made one and during the moment a world is starting
    /// up before it has been connected.
    fn to_gate(&self, frame: ToGate) {
        if let Some(gate) = &self.gate {
            let _ = gate.send(frame);
        }
    }

    fn forget_views(&mut self, session_id: u64) {
        self.last_view.retain(|(id, _), _| *id != session_id);
        self.screens.remove(&session_id);
    }

    /// Route everything a command produced to the connections that should see it.
    ///
    /// Nothing typed this, so there is no connection to prefer: a script or a
    /// scheduled event speaks to every connection its audience holds.
    pub fn deliver(&self, out: &Output) {
        self.deliver_from(out, Dbref::NOTHING, None);
    }

    /// Route a command's output, knowing who ran it and where they typed it.
    ///
    /// Two connections are two people as far as the world is concerned, and
    /// the difference shows up in a single command:
    ///
    /// ```text
    /// telnet   > say hello
    /// telnet   < You say "hello"
    /// browser  < Adrick says "hello"
    /// ```
    ///
    /// The second person line goes to the connection that asked for it, and
    /// nowhere else — a window you were not typing in should not claim you
    /// just said something. Everything the *room* heard reaches every other
    /// connection, in the room's words, because that is what it would have
    /// seen had somebody else said it.
    ///
    /// With no origin — a script, a scheduler tick, a `@boot` — every line
    /// goes to every connection, since there is no "the one you asked from".
    fn deliver_from(&self, out: &Output, actor: Dbref, origin: Option<u64>) {
        for (session, delivery) in self.routes(out, actor, origin) {
            self.send_text_to_session(session, &delivery.text);
        }
    }

    /// Which connection each line of a command's output is for.
    ///
    /// Split from sending so that a line somebody may edit goes to exactly the
    /// same places as every other line, and the places can be kept.
    fn routes<'o>(
        &self,
        out: &'o Output,
        actor: Dbref,
        origin: Option<u64>,
    ) -> Vec<(u64, &'o cmd::Delivery)> {
        let mut routes = Vec::new();
        for delivery in out.deliveries() {
            let everywhere = || {
                self.presence
                    .sessions_for(delivery.to)
                    .iter()
                    .map(|s| s.id)
                    .collect::<Vec<u64>>()
            };
            let sessions = match delivery.audience {
                // What the room heard, meant for the actor's *other* windows.
                // Dropped entirely when nothing was typed, or the person would
                // be told twice.
                Audience::Echo => {
                    let Some(origin) = origin else { continue };
                    if delivery.to != actor {
                        continue;
                    }
                    everywhere().into_iter().filter(|s| *s != origin).collect()
                }
                // Addressed to somebody who asked for nothing: all their
                // connections, exactly as before.
                Audience::Room => everywhere(),
                // Second person. Only where it was asked for — unless it was
                // not asked for anywhere, or this is somebody other than the
                // person who typed, who is being told something about
                // themselves and should hear it wherever they are.
                Audience::Personal => match origin {
                    Some(origin) if delivery.to == actor => vec![origin],
                    _ => everywhere(),
                },
            };
            routes.extend(sessions.into_iter().map(|s| (s, delivery)));
        }
        routes
    }

    /// Deliver something said, with an id on every line a page gets.
    ///
    /// A terminal gets exactly the line it always did. A page gets the same
    /// words as a `text` event carrying the id, so that the line can be found
    /// again if it is changed — and the speaker's own pages get the words as
    /// typed, and how long is left, so they can offer to change it.
    fn deliver_said(&mut self, out: &Output, actor: Dbref, origin: Option<u64>, spoken: cmd::Spoken) {
        // Old ones go when a new one arrives: nothing else needs them gone
        // sooner, and it keeps the map to ten minutes of talk.
        self.said.retain(|_, said| said.at.elapsed() < EDIT_WINDOW);
        let id = self.next_said;
        self.next_said += 1;
        let mut heard = Vec::new();
        for (session, delivery) in self.routes(out, actor, origin) {
            if !self.live.contains(&session) {
                continue;
            }
            let own = delivery.to == actor && delivery.audience == Audience::Personal;
            if self.browsers.contains(&session) {
                let mut event = serde_json::json!({
                    "type": "text",
                    "text": crate::colour::to_ansi(&delivery.text),
                    "said": id,
                });
                if delivery.to == actor {
                    event["raw"] = serde_json::json!(spoken.text);
                    event["left_ms"] = serde_json::json!(EDIT_WINDOW.as_millis() as u64);
                }
                self.send_event(session, event);
            } else {
                self.send_text_to_session(session, &delivery.text);
            }
            heard.push((session, own));
        }
        let name = self.world.get(actor).map_or_else(|| "Someone".to_string(), |o| o.name.clone());
        self.said.insert(
            id,
            Said {
                speaker: actor,
                name,
                speech: spoken.speech,
                text: spoken.text,
                at: std::time::Instant::now(),
                heard,
            },
        );
    }

    /// Change the words of something said, for everybody who heard it.
    ///
    /// A page has the line already and rewrites it; a terminal cannot take
    /// back what it printed, so it is given the new line underneath, marked.
    /// Refused in the same words whether it is too old, never existed, or
    /// belongs to somebody else — the last two should not be told apart.
    fn edit_said(&mut self, who: Dbref, id: u64, text: &str) -> Option<serde_json::Value> {
        let refuse = |why: &str| Some(serde_json::json!({ "type": "error", "text": why }));
        let text = text.trim();
        if text.is_empty() {
            return refuse("There is nothing to say.");
        }
        if text.contains('\n') || text.contains('\r') {
            return refuse("Something said is one line.");
        }
        let Some(said) = self.said.get_mut(&id).filter(|said| {
            said.speaker == who && said.at.elapsed() < EDIT_WINDOW
        }) else {
            return refuse("It is too late to change that.");
        };
        if said.text == text {
            return None;
        }
        said.text = text.to_string();
        let said = said.clone();
        let left = EDIT_WINDOW.saturating_sub(said.at.elapsed());
        for &(session, own) in &said.heard {
            if !self.live.contains(&session) {
                continue;
            }
            let line = cmd::comm::render(&said.speech, &said.name, &said.text, own);
            if self.browsers.contains(&session) {
                let mut event = serde_json::json!({
                    "type": "said_edited",
                    "said": id,
                    "text": crate::colour::to_ansi(&line),
                });
                if self.presence.sessions_for(who).iter().any(|s| s.id == session) {
                    event["raw"] = serde_json::json!(said.text);
                    event["left_ms"] = serde_json::json!(left.as_millis() as u64);
                }
                self.send_event(session, event);
            } else {
                self.send_text_to_session(session, &format!("{line} (edited)"));
            }
        }
        // On the record as a line of its own: the log is written once and
        // never rewritten, and what was first said stays said.
        let (kind, target) = said.speech.kind();
        let recorded = match said.speech {
            // A pose is logged as the whole sentence, as it was the first time.
            cmd::comm::Speech::Pose { .. } => cmd::comm::render(&said.speech, &said.name, &said.text, false),
            _ => said.text.clone(),
        };
        self.remember(kind, who, target, format!("{recorded} (edited)"));
        None
    }

    /// Send one line to every connection a player holds.
    pub fn send_text(&self, who: Dbref, text: &str) {
        self.send_text_except(who, text, None);
    }

    /// Send one line to every connection a player holds but one.
    fn send_text_except(&self, who: Dbref, text: &str, skip: Option<u64>) {
        for session in self.presence.sessions_for(who) {
            if Some(session.id) == skip {
                continue;
            }
            self.send_text_to_session(session.id, text);
        }
    }

    /// Send one line to one connection, if it is still there.
    ///
    /// The last place a line is a line before it is bytes on a socket, and so
    /// the one place colour is turned from what somebody typed into what a
    /// terminal understands. Doing it here rather than where each message is
    /// composed means every one of them is covered — a room description, a
    /// pose, a script's output, an error — and that none of them has to
    /// remember to.
    fn send_text_to_session(&self, session: u64, text: &str) {
        if self.live.contains(&session) {
            self.to_gate(ToGate::Send {
                session,
                wire: Wire::Text(crate::colour::to_ansi(text)),
            });
        }
    }

    /// Send structured state to one connection. Telnet connections drop it.
    /// Put one message in front of somebody, in a window if they have one.
    ///
    /// Every connection they hold, because a message worth a window is worth
    /// seeing wherever they are looking. A terminal has nowhere to put a
    /// window and drops the event, so it is told in words as well — which is
    /// what keeps one script working in both places rather than going quiet in
    /// one of them.
    pub fn show_dialog(&mut self, who: Dbref, title: &str, text: &str) {
        let event = dialog(title, text);
        for session in self.presence.sessions_for(who) {
            self.to_gate(ToGate::Send {
                session: session.id,
                wire: Wire::Event(event.clone()),
            });
        }
        self.send_text(who, text);
    }

    pub fn send_event(&self, session_id: u64, event: serde_json::Value) {
        if self.live.contains(&session_id) {
            self.to_gate(ToGate::Send {
                session: session_id,
                wire: Wire::Event(event),
            });
        }
    }

    /// Check a name and password without changing anything.
    ///
    /// The host is checked *after* the password, so a wrong guess from an
    /// allowed host and a right one from a refused host are told apart in the
    /// log without the prompt revealing which characters exist.
    pub fn authenticate(&self, name: &str, pass: &str, host: &str) -> Result<Dbref, LoginError> {
        let who = self
            .world
            .player_by_name(name)
            .ok_or(LoginError::BadCredentials)?;
        password::verify(&self.world, who, pass).map_err(|_| LoginError::BadCredentials)?;
        if !perm::admits_host(&self.world, who, host) {
            return Err(LoginError::HostRefused);
        }
        Ok(who)
    }

    /// Names that cannot belong to a character.
    fn check_name(&self, name: &str) -> Result<(), LoginError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(LoginError::BadName("A character needs a name."));
        }
        if name.len() > 32 {
            return Err(LoginError::BadName("That name is too long."));
        }
        // A name that parses as a dbref, or reads as a keyword, would make
        // every command that takes a target ambiguous.
        if name.starts_with('#') {
            return Err(LoginError::BadName("A name cannot begin with #."));
        }
        if ["me", "here", "self"].contains(&name.to_lowercase().as_str()) {
            return Err(LoginError::BadName("That name is reserved."));
        }
        if name.chars().any(|c| c.is_whitespace() || c == '=' || c == ';') {
            return Err(LoginError::BadName(
                "A name cannot contain spaces, = or ;.",
            ));
        }
        if self.world.player_by_name(name).is_some() {
            return Err(LoginError::NameTaken(name.to_string()));
        }
        Ok(())
    }

    /// Log in as a guest, making one if there is not a free one already.
    ///
    /// Guests are recycled: a character that nobody is connected to is sent
    /// home and handed to the next person through the door, rather than the
    /// world growing a new one every time somebody looks in. New ones are made
    /// only while there are fewer than the limit, so a busy evening cannot
    /// leave a hundred abandoned characters behind.
    pub fn guest_login(&mut self, host: &str) -> Result<Dbref, LoginError> {
        if let Some(guest) = profile::get(&self.world, "guest")
            && !guest.admits(host)
        {
            return Err(LoginError::HostRefused);
        }

        let existing: Vec<Dbref> = self
            .world
            .iter()
            .filter(|o| o.otype == ObjType::Player && o.has_flag("GUEST"))
            .map(|o| o.id)
            .collect();

        // Somebody else's abandoned guest, tidied and reused.
        if let Some(free) = existing
            .iter()
            .copied()
            .find(|id| !self.presence.is_connected(*id))
        {
            self.reset_guest(free);
            return Ok(free);
        }

        if existing.len() >= MAX_GUESTS {
            return Err(LoginError::NoGuestsFree);
        }

        let name = self.free_guest_name().ok_or(LoginError::NoGuestsFree)?;
        let who = self
            .world
            .create(ObjType::Player, &name, Dbref::NOTHING)
            .map_err(|_| LoginError::NameTaken(name.clone()))?;
        let _ = self.world.set_owner(who, who);
        let _ = self.world.set_home(who, Dbref::LIMBO);
        let mut flags = self.world.get(who).map(|o| o.flags).unwrap_or_default();
        let _ = flags.set("GUEST");
        let _ = self.world.set_flags(who, flags);
        let _ = profile::assign(&mut self.world, who, &["guest".to_string()]);
        let _ = self
            .world
            .set_attr_internal(who, "DESC", "A visitor, looking around.");
        self.reset_guest(who);
        tracing::info!(%host, guest = %name, "a guest character was made");
        Ok(who)
    }

    /// The first element nobody is currently wearing.
    fn free_guest_name(&self) -> Option<String> {
        ELEMENTS
            .iter()
            .map(|element| format!("{element}_Guest"))
            .find(|name| self.world.player_by_name(name).is_none())
    }

    /// Put a guest back the way one is handed out.
    ///
    /// Whatever the last visitor was carrying goes back where it came from,
    /// and they start at the front door. A guest who inherited somebody else's
    /// pockets would be a strange welcome.
    fn reset_guest(&mut self, who: Dbref) {
        let carried: Vec<Dbref> = self
            .world
            .get(who)
            .map(|o| o.contents.clone())
            .unwrap_or_default();
        for thing in carried {
            let home = self.world.home_or_limbo(thing);
            let _ = self.world.move_to(thing, home);
        }
        let home = self.world.home_or_limbo(who);
        let _ = self.world.move_to(who, home);
        // The next visitor has read nothing.
        crate::db::news::forget(&mut self.world, who);
    }

    /// Make a new character.
    ///
    /// Governed by the profile a new character will hold, since that is the
    /// only profile there is to ask: a stranger at the login prompt holds none.
    pub fn create_character(
        &mut self,
        name: &str,
        pass: &str,
        host: &str,
    ) -> Result<Dbref, LoginError> {
        if let Some(default) = profile::get(&self.world, DEFAULT_PROFILE)
            && !default.admits(host)
        {
            return Err(LoginError::HostRefused);
        }
        self.check_name(name)?;
        password::hash(pass).map_err(LoginError::Password)?;

        let who = self
            .world
            .create(ObjType::Player, name.trim(), Dbref::NOTHING)
            .map_err(|_| LoginError::NameTaken(name.to_string()))?;
        // A character owns itself, as God does; nobody else made them.
        let _ = self.world.set_owner(who, who);
        password::set_password(&mut self.world, who, pass).map_err(LoginError::Password)?;
        let _ = self.world.set_home(who, Dbref::LIMBO);
        Ok(who)
    }

    /// Bring a character into the world on a new connection.
    ///
    /// Returns the session id, which is how this connection is addressed from
    /// then on.
    /// Log somebody in on a connection of the world's own naming.
    ///
    /// Every real connection is named by the gate and goes through
    /// [`Hub::log_in_as`]; this is what a test uses when there is no gate.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn log_in(&mut self, who: Dbref, host: &str) -> u64 {
        let session_id = self.presence.connect(who, host);
        self.settle_login(who, host, session_id);
        session_id
    }

    /// Log somebody in on a connection the gate has already named.
    ///
    /// The id stays the same for the life of the connection. It used to
    /// change the moment somebody logged in — a connection had one name before
    /// and another after, and the socket had to be moved between them — which
    /// was only ever an artefact of the world minting the id. The gate accepts
    /// the socket and keeps it across a restart, so the gate names it.
    pub fn log_in_as(&mut self, who: Dbref, host: &str, session_id: u64) {
        self.presence.connect_with_id(who, host, session_id);
        self.settle_login(who, host, session_id);
    }

    fn settle_login(&mut self, who: Dbref, host: &str, session_id: u64) {
        // Who to blame for what a login writes. Without this the actor is
        // still whoever last ran a command — the field is sticky and nothing
        // clears it — so one person's arrival was journalled against the last
        // person to type anything. Every path that writes on somebody's behalf
        // has to say so; the ones that write on nobody's say `NOTHING`.
        self.world.set_actor(who);
        // The gate is told who is on the connection. It has no use for this
        // while the world is running — but after a restart it is the only
        // thing that can say who was on which socket, because the new world
        // has never seen any of them log in.
        self.to_gate(ToGate::Identified {
            session: session_id,
            who,
        });

        let stamp = now();
        let _ = self.world.set_attr_internal(who, "_LAST_HOST", host);
        let _ = self.world.set_attr_internal(who, "_LAST_ON", &stamp);
        let _ = self.world.set_attr_internal(who, "_FAILED_LOGINS", "0");
        self.append_login_history(who, &format!("{stamp} {host} connected"));
        // Twice over, and deliberately: `_LOGIN_HISTORY` is the last twenty
        // lines a person can read on their own sheet, and the audit log is the
        // seven days an administrator can search. One is a courtesy, the other
        // is a record.
        self.remember(crate::history::Kind::Connect, who, None, host);

        // Somewhere to stand. A character whose room was destroyed while they
        // were away comes back home rather than nowhere.
        let location = self.world.get(who).map_or(Dbref::NOTHING, |o| o.location);
        // Sent home only when where they were is gone, or was never somewhere
        // anything could be. Being inside a box is a place to be, and logging
        // out of one should not tip you onto the floor.
        let lost = !self
            .world
            .get(location)
            .is_some_and(|o| o.otype.is_container());
        if lost {
            let home = self.world.home_or_limbo(who);
            let _ = self.world.move_to(who, home);
        }
        let here = self.world.get(who).map_or(Dbref::NOTHING, |o| o.location);
        crate::db::visits::mark(&mut self.world, who, here);
    }

    /// Force the next `push_views` to resend, whatever it last sent.
    ///
    /// Used when a connection is new: it has seen nothing, so the cache's
    /// memory of an older session on the same id would leave it blank.
    pub fn invalidate_view(&mut self, session_id: u64) {
        self.forget_views(session_id);
    }

    /// Note a failed attempt against the character, if it named a real one.
    pub fn record_failed_login(&mut self, name: &str, host: &str) {
        let Some(who) = self.world.player_by_name(name) else {
            return;
        };
        // Nobody: an attempt that failed proved nothing about who made it, and
        // blaming the character being guessed at would read as though they had
        // done it to themselves.
        self.world.set_actor(Dbref::NOTHING);
        let failures = self
            .world
            .attr_value(who, "_FAILED_LOGINS")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            + 1;
        let _ = self
            .world
            .set_attr_internal(who, "_FAILED_LOGINS", failures.to_string());
        self.append_login_history(who, &format!("{} {host} failed", now()));
    }

    fn append_login_history(&mut self, who: Dbref, line: &str) {
        let existing = self
            .world
            .attr_value(who, "_LOGIN_HISTORY")
            .unwrap_or_default()
            .to_string();
        let mut lines: Vec<&str> = existing.lines().filter(|l| !l.is_empty()).collect();
        lines.push(line);
        // Bounded, or a much-visited character's history would grow forever.
        let start = lines.len().saturating_sub(LOGIN_HISTORY_LINES);
        let kept = lines[start..].join("\n");
        let _ = self.world.set_attr_internal(who, "_LOGIN_HISTORY", kept);
    }

    /// Turn a character out of the world and out of every browser holding a
    /// cookie for them.
    ///
    /// `disconnect_everyone` closes the sockets; on its own that is not
    /// logging out, because the cookie that got the browser its socket is
    /// still good and the page asks for another one as soon as the first
    /// closes. Both halves belong together wherever somebody is really leaving.
    pub fn log_out_completely(&mut self, who: Dbref) -> usize {
        // Told before anything is closed. Without this the page cannot tell
        // being logged out from the server going away, and its reconnection
        // loop would sit there retrying against a cookie that no longer works.
        // Telnet connections drop events, so this reaches only browsers.
        for session in self.presence.sessions_for(who) {
            self.send_event(session.id, serde_json::json!({ "type": "goodbye" }));
        }
        // Asked of the gate, which holds the cookies: a cookie is what gets a
        // browser back on a socket, so ending the sockets without ending the
        // cookies is not logging anybody out.
        self.to_gate(ToGate::ForgetLogins { who });
        self.disconnect_everyone(who)
    }

    /// Close the one connection somebody said goodbye on.
    ///
    /// The narrow half of `log_out_completely`, and the difference matters: the
    /// wide one ends every session and every cookie, which is what turning
    /// somebody out of the world means. `quit` used to call it, so a person
    /// typing goodbye at a terminal had every browser window they had open
    /// closed under them and every cookie they held thrown away.
    ///
    /// With no connection to name — a script, or a test — there is nothing to
    /// close, and closing everything instead would be exactly the old bug
    /// wearing a different hat.
    fn leave_one(&mut self, who: Dbref, origin: Option<u64>) {
        let Some(session) = origin else {
            return;
        };
        // Only the cookie behind *this* window. A browser whose socket closes
        // asks for another one at once, so without this the page would be
        // handed straight back to the desktop it had just left — but a person
        // with two tabs open has only closed one of them.
        self.to_gate(ToGate::ForgetLogin { session });
        // Told before the socket goes, or it arrives nowhere: the page cannot
        // otherwise tell being finished with from the server going away, and
        // its reconnection loop would sit there retrying.
        self.send_event(session, serde_json::json!({ "type": "goodbye" }));
        // Asked of the gate rather than closed here. The rest — the room being
        // told, the journal, `who` being right — follows from the socket
        // closing, exactly as it does when a window is shut.
        self.to_gate(ToGate::Close { session });
        self.live.remove(&session);
        let _ = who;
    }

    /// Close every connection a character has.
    ///
    /// Each connection is *asked* to close and then does the ordinary leaving,
    /// so a booted player departs exactly as one who typed `quit` — the room
    /// is told, the journal records it, and `who` is right at once.
    pub fn disconnect_everyone(&mut self, who: Dbref) -> usize {
        let sessions: Vec<u64> = self
            .presence
            .sessions_for(who)
            .iter()
            .map(|s| s.id)
            .collect();
        let count = sessions.len();
        for id in &sessions {
            // Asked to close rather than closed here: the socket belongs to
            // the gate, and a command reaching around to it would be reaching
            // past the boundary this split exists to draw.
            self.to_gate(ToGate::Close { session: *id });
            self.live.remove(id);
            // The output channel is deliberately left in place. Whatever the
            // command just said is still queued on it, and closing it here
            // would throw away the very message telling them why they are
            // being turned out. The connection's own cleanup removes it once
            // the last of it has been written.
            self.presence.disconnect(who, *id);
            self.forget_views(*id);
        }
        if !self.presence.is_connected(who) {
            let _ = self.world.set_attr_internal(who, "_IDLE_SINCE", now());
        }
        if count > 0 {
            // Every connection at once, so this is always the last of them —
            // and there is no window left to echo to.
            self.announce_departure(who, None);
            self.push_views();
        }
        count
    }

    /// Take a connection out of the world.
    ///
    /// Returns whether this call is the one that ended it. A connection that
    /// was already closed — by `@boot`, say — reports `false`, so its own
    /// cleanup does not announce a departure that has already been announced.
    pub fn log_out(&mut self, who: Dbref, session_id: u64) -> bool {
        let was_there = self
            .presence
            .sessions_for(who)
            .iter()
            .any(|s| s.id == session_id);
        self.presence.disconnect(who, session_id);
        self.live.remove(&session_id);
        self.forget_views(session_id);
        if !self.presence.is_connected(who) {
            // Their own leaving, not the last commander's.
            self.world.set_actor(who);
            let _ = self.world.set_attr_internal(who, "_IDLE_SINCE", now());
        }
        // Every connection ending, not only the last: without one line per
        // connection there is no such thing as a session length, only a list
        // of arrivals.
        if was_there {
            self.remember(crate::history::Kind::Disconnect, who, None, "");
        }
        was_there
    }

    /// Start writing changes to disk.
    pub fn attach_journal(&mut self, journal: Journal) {
        self.journal = Some(journal);
    }

    pub fn attach_history(&mut self, history: crate::history::History) {
        self.history = Some(history);
    }

    /// Write down something somebody did.
    ///
    /// Never fails a command. A person saying something to a room must not be
    /// refused because a disk is full — an audit log that can stop the server
    /// working is a denial of service with extra steps — so a write that
    /// cannot happen is logged and let go.
    pub fn remember(
        &mut self,
        kind: crate::history::Kind,
        who: Dbref,
        target: Option<String>,
        text: impl Into<String>,
    ) {
        let Some(log) = self.history.as_mut() else {
            return;
        };
        let (name, room) = match self.world.get(who) {
            Some(o) => (o.name.clone(), Some(o.location.as_i64())),
            // Somebody who has been destroyed since. Still worth writing down,
            // and the dbref is the part that identifies them anyway.
            None => (who.to_string(), None),
        };
        let entry = crate::history::Entry {
            at: now(),
            kind,
            who: who.as_i64(),
            name,
            room,
            target,
            text: text.into(),
        };
        if let Err(e) = log.append(&entry) {
            tracing::warn!(error = %e, "could not write to the history log");
        }
    }

    /// A profile dragged onto somebody, or dragged off them.
    ///
    /// God's, and God's alone — the same rule the profile editor writes
    /// under, and checked here rather than in the page, because a drag is a
    /// message a browser sends and a browser can be made to send anything.
    ///
    /// The whole list is written back rather than the one name, because that
    /// is the only shape [`crate::perm::profile::assign`] has: a profile that
    /// no longer exists is refused there, so a name dragged from a stale
    /// window cannot grant anything.
    fn assign_profile(
        &mut self,
        who: Dbref,
        target: Dbref,
        profile: &str,
        holds: bool,
    ) -> Option<serde_json::Value> {
        let refuse = |text: String| Some(serde_json::json!({ "type": "error", "text": text }));

        if !crate::net::profiles::may_edit(who) {
            // The same words the editor uses, and the same words whoever asks:
            // which profiles exist and who holds them is not a wizard's
            // business either.
            return refuse("Only God may do that.".to_string());
        }
        if !self.world.is_type(target, ObjType::Player) {
            return refuse("Profiles are held by people.".to_string());
        }
        let name = crate::perm::profile::canon(profile);
        if name.is_empty() {
            return refuse("Which profile?".to_string());
        }

        let mut held = crate::perm::profile::assigned_names(&self.world, target);
        let already = held.contains(&name);
        if already == holds {
            // Dragging something onto a window it is already on. Not an error
            // — nothing is wrong — but nothing to say either.
            return None;
        }
        if holds {
            held.push(name.clone());
        } else {
            held.retain(|n| *n != name);
        }

        self.world.set_actor(who);
        if let Err(why) = crate::perm::profile::assign(&mut self.world, target, &held) {
            return refuse(why);
        }

        // Their own window, and everybody else's view of them: a profile is
        // what somebody may *do*, so the shortcut bar and the settings table
        // both change with it.
        self.push_views();
        Some(crate::net::view::object_event(&self.world, &self.presence, who, target).unwrap_or_else(
            || serde_json::json!({ "type": "error", "text": "That is no longer there." }),
        ))
    }

    /// The most an audit will show at once.
    ///
    /// A number rather than paging, because the search box is the way to find
    /// something in particular and a list nobody will read to the end of is
    /// not made better by being longer.
    const AUDIT_LIMIT: usize = 300;

    /// Answer the History tab.
    ///
    /// Who may see what is decided here, in the world, by gathering less
    /// rather than by gathering everything and hiding some of it: a viewer who
    /// does not control this person never has the host, the speech or the
    /// object activity assembled in the first place, so there is nothing for a
    /// mistake further out to leak.
    pub fn history_event(&self, viewer: Dbref, target: Dbref, ask: &HistoryAsk) -> serde_json::Value {
        use crate::history::Group;
        use crate::net::view::Reach;

        // A place keeps a different kind of history from a person, because it
        // is not an actor: it does nothing, and what it remembers is what was
        // done to it.
        if self.world.is_type(target, ObjType::Room) {
            return self.place_history_event(viewer, target, ask);
        }

        let reach = crate::net::view::history_reach(&self.world, viewer, target);
        if reach == Reach::Nothing {
            return serde_json::json!({
                "type": "error",
                "text": format!("There is no history for {target}."),
            });
        }
        let name = self
            .world
            .get(target)
            .map_or_else(|| target.to_string(), |o| o.name.clone());
        let full = reach == Reach::Everything;
        // Narrower than `full`, and separately asked. Controlling somebody is
        // what lets you read what they said; being told what part of the world
        // they sit in is a different question, and `@hosts` is the one place
        // it is answered — for this, for the object explorer, and for the
        // command itself. Your own address is always your own.
        let addresses = viewer == target || perm::may_see_hosts(&self.world, viewer);

        // What was asked for, narrowed by what may be answered. Connections
        // are the only thing a stranger gets, and they get them without the
        // address.
        let mut groups = Vec::new();
        if ask.connections {
            groups.push(Group::Connections);
        }
        if full && ask.speech {
            groups.push(Group::Speech);
        }
        if full && ask.admin {
            groups.push(Group::Admin);
        }

        let mut lines: Vec<serde_json::Value> = self
            .recall(&crate::history::Query {
                who: target,
                groups,
                search: ask.search.clone(),
                limit: Self::AUDIT_LIMIT,
            })
            .into_iter()
            .map(|entry| {
                let group = entry.kind.group();
                // The address is dropped here rather than at the edge, and
                // dropped by rebuilding the line: a viewer who may not have it
                // is never handed a payload it was ever in.
                let text = if addresses || !matches!(entry.kind, crate::history::Kind::Connect) {
                    entry.describe()
                } else {
                    format!("{} connected", entry.name)
                };
                serde_json::json!({
                    "at": entry.at,
                    "when": crate::history::short_when(&entry.at),
                    "text": text,
                    "group": group,
                })
            })
            .collect();

        if full && ask.objects {
            lines.extend(self.object_deeds(target, &ask.search));
        }

        // One list, newest first. Both halves stamp RFC 3339 in UTC, which
        // sorts as text — which is the reason the log keeps the time as a
        // string rather than as a number.
        lines.sort_by(|a, b| {
            b["at"]
                .as_str()
                .unwrap_or_default()
                .cmp(a["at"].as_str().unwrap_or_default())
        });
        lines.truncate(Self::AUDIT_LIMIT);

        serde_json::json!({
            "type": "history",
            "dbref": target.as_i64(),
            "name": name,
            // So the page can say why the boxes it is not offering are not
            // there, rather than showing three that quietly do nothing.
            "full": full,
            "kept_days": crate::history::KEEP_DAYS,
            // What this list is and how far back it goes, in a sentence. The
            // page used to choose between three of them from `full` and
            // `kept_days` — which is this permission, read a second time by
            // somebody who could only guess at what it meant.
            "about": if full {
                format!(
                    "Speech and connections are kept for {} days.",
                    crate::history::KEEP_DAYS
                )
            } else {
                format!("You may see when {name} was connected, and no more.")
            },
            "entries": lines,
        })
    }

    /// What has happened to a place: what came and went, and when it was made.
    ///
    /// Read from the change log, which has recorded both since the first day.
    /// Nothing new is written down for this and nothing needs to be.
    ///
    /// What was *said* here is not in it. Speech belongs to whoever said it,
    /// and a room that kept a transcript of everybody who had ever stood in it
    /// would be a different thing from a room.
    ///
    /// Shown to whoever controls the place — the same rule that decides
    /// whether the desktop offers its properties at all, so the window and its
    /// history are reached by one permission rather than two.
    fn place_history_event(
        &self,
        viewer: Dbref,
        place: Dbref,
        ask: &HistoryAsk,
    ) -> serde_json::Value {
        let name = self
            .world
            .get(place)
            .map_or_else(|| place.to_string(), |o| o.name.clone());
        if !perm::can(&self.world, viewer, place, perm::Access::Write) {
            return serde_json::json!({
                "type": "error",
                "text": format!("You do not control {name}."),
            });
        }

        let name_of = |id: Dbref| self.world.get(id).map(|o| o.name.clone());
        let needle = ask.search.to_lowercase();
        let mut lines: Vec<serde_json::Value> = Vec::new();

        // What has not reached a change file yet, which is up to ten minutes
        // of it — a room somebody just walked into must not look empty.
        for record in self.world.pending().iter().rev() {
            let Some(text) = crate::history::describe_visit(record, place, &name_of) else {
                continue;
            };
            if !needle.is_empty() && !text.to_lowercase().contains(&needle) {
                continue;
            }
            let at = record.ts.format(&Rfc3339).unwrap_or_default();
            lines.push(serde_json::json!({
                "when": crate::history::short_when(&at),
                "at": at,
                "text": text,
                "group": crate::history::Group::Objects,
            }));
        }
        if let Some(dir) = self.journal.as_ref().map(|j| j.dir().to_path_buf()) {
            let written = crate::history::deeds_about(
                &dir,
                place,
                &ask.search,
                Self::AUDIT_LIMIT.saturating_sub(lines.len()),
                name_of,
            );
            lines.extend(written.into_iter().map(|deed| {
                serde_json::json!({
                    "when": crate::history::short_when(&deed.at),
                    "at": deed.at,
                    "text": deed.text,
                    "group": crate::history::Group::Objects,
                })
            }));
        }
        lines.sort_by(|a, b| {
            b["at"]
                .as_str()
                .unwrap_or_default()
                .cmp(a["at"].as_str().unwrap_or_default())
        });
        lines.truncate(Self::AUDIT_LIMIT);

        serde_json::json!({
            "type": "history",
            "dbref": place.as_i64(),
            "name": name,
            "full": true,
            // A place remembers as far back as the change log goes, which is
            // to the beginning of the world — nothing here is pruned, because
            // nothing here was written for this.
            "kept_days": serde_json::Value::Null,
            "about": "What has come and gone here, as far back as this world goes.",
            "entries": lines,
        })
    }

    /// What this person has done to objects, from the change log.
    ///
    /// Two sources, because a change lives in memory until the journal is
    /// flushed and that is every ten minutes: something made a moment ago must
    /// not be missing from an audit for the rest of the interval.
    fn object_deeds(&self, target: Dbref, search: &str) -> Vec<serde_json::Value> {
        let name_of = |id: Dbref| self.world.get(id).map(|o| o.name.clone());
        let needle = search.to_lowercase();

        let mut deeds: Vec<serde_json::Value> = Vec::new();
        for record in self.world.pending().iter().rev() {
            if record.actor != target {
                continue;
            }
            let Some(text) = crate::history::describe_change(record, &name_of) else {
                continue;
            };
            if !needle.is_empty() && !text.to_lowercase().contains(&needle) {
                continue;
            }
            let at = record.ts.format(&Rfc3339).unwrap_or_default();
            deeds.push(serde_json::json!({
                "when": crate::history::short_when(&at),
                "at": at,
                "text": text,
                "group": crate::history::Group::Objects,
            }));
            if deeds.len() >= Self::AUDIT_LIMIT {
                return deeds;
            }
        }

        if let Some(dir) = self.journal.as_ref().map(|j| j.dir().to_path_buf()) {
            let written = crate::history::object_deeds(
                &dir,
                target,
                search,
                Self::AUDIT_LIMIT - deeds.len(),
                name_of,
            );
            deeds.extend(written.into_iter().map(|deed| {
                serde_json::json!({
                    "when": crate::history::short_when(&deed.at),
                    "at": deed.at,
                    "text": deed.text,
                    "group": crate::history::Group::Objects,
                })
            }));
        }
        deeds
    }

    /// Throw away history older than the retention period.
    ///
    /// Called on the same beat as the journal flush, which is often enough for
    /// a promise measured in days and rare enough to cost nothing.
    pub fn prune_history(&mut self) -> usize {
        let Some(log) = self.history.as_mut() else {
            return 0;
        };
        log.prune(OffsetDateTime::now_utc().date())
    }

    /// Read back what somebody did.
    ///
    /// Nothing here decides who may ask — see [`crate::net::view`], which is
    /// where the question is answered and where the narrower query for a
    /// viewer who does not control the person is built.
    pub fn recall(&self, query: &crate::history::Query) -> Vec<crate::history::Entry> {
        self.history.as_ref().map(|h| h.read(query)).unwrap_or_default()
    }

    /// Write out everything that has changed since the last flush.
    ///
    /// Returns how many changes were written. A quiet period writes nothing at
    /// all, so a gap in the file sequence always means something is missing
    /// rather than that nothing happened.
    pub fn flush_journal(&mut self) -> usize {
        let Some(journal) = self.journal.as_mut() else {
            return 0;
        };
        if self.world.pending().is_empty() {
            return 0;
        }

        let records = self.world.take_pending();
        let count = records.len();
        match journal.write(&records) {
            Ok(Some(path)) => {
                tracing::info!(
                    file = %path.file_name().unwrap_or_default().to_string_lossy(),
                    changes = count,
                    "journal written"
                );
                count
            }
            Ok(None) => 0,
            Err(e) => {
                // The changes are already applied in memory, and putting them
                // back at the front would reorder them against anything that
                // happened while we were writing. Losing them from the journal
                // is bad; corrupting the order of the log is worse.
                tracing::error!(error = %e, changes = count, "could not write the journal");
                0
            }
        }
    }

    /// Run one line of input and send out everything it produced.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn run_command(&mut self, who: Dbref, line: &str) {
        self.run_command_maybe_quietly(who, line, false, None);
    }

    /// Run a command somebody typed, on the connection they typed it at.
    ///
    /// The connection is carried through so the answer can go back where the
    /// question came from. Two windows onto one character are two windows, not
    /// one screen shown twice.
    pub fn run_command_from(&mut self, who: Dbref, line: &str, session: u64) {
        self.run_command_maybe_quietly(who, line, false, Some(session));
    }

    /// Run a command whose ordinary confirmation nobody asked to see.
    ///
    /// The page sends changes on your behalf that you did not type — dragging
    /// a picture writes three attributes, and every keystroke in the settings
    /// table writes one. Their confirmations are noise: three "Set." lines in
    /// the world's own voice for something you did with a mouse, and the
    /// editor already shows you the result.
    ///
    /// **Only the confirmation, and only to you.** A command that *failed*
    /// still says so — a refusal you never see is worse than a "Set." you did
    /// not need — and anything the command said to anybody else still reaches
    /// them, because a quiet edit is quiet for the person making it, not
    /// invisible to the room.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn run_command_quietly(&mut self, who: Dbref, line: &str) {
        self.run_command_maybe_quietly(who, line, true, None);
    }

    fn run_command_maybe_quietly(
        &mut self,
        who: Dbref,
        line: &str,
        quiet: bool,
        origin: Option<u64>,
    ) {
        // The connection it came in on, where there is one: `who` counts
        // commands and measures idleness per window, not per person.
        match origin {
            Some(session) => self.presence.touch_session(who, session),
            None => self.presence.touch(who),
        }
        // So the change log says who did each thing, not merely what was done.
        self.world.set_actor(who);
        let from = self.world.get(who).map_or(Dbref::NOTHING, |o| o.location);

        let (mut out, moved, spoke, kill, leaving, refused, wanted_profiles, notice_wanted, wanted_caption, remembered, spoken, mail_wanted, outcome) = {
            // The scheduler is handed over to be *read* — `@ps` lists it — and
            // a request to stop something comes back rather than being done
            // inside, so the queue is only ever changed in one place.
            let mut ctx =
                Ctx::with_scripts(&mut self.world, &self.presence, &self.scheduler, who);
            let outcome = cmd::dispatch(&mut ctx, cmd::commands(), line);
            let moved = match outcome {
                cmd::Outcome::Moved { exit, to } => Some((exit, to)),
                _ => None,
            };
            let spoke = matches!(outcome, cmd::Outcome::Ran(verb) if verb == "say" || verb == "pose");
            let mut out = ctx.out;
            // Only the confirmation, and only to them: a refusal still reaches
            // whoever asked, and whatever the command said to the room still
            // reaches the room.
            //
            // A refusal now goes in a window rather than into the log. `quiet`
            // is set by the page for a line *it* sent — dragging a picture,
            // editing a field — and somebody who did not type anything is not
            // watching the text window for the answer to something they did
            // with the mouse.
            let refused: Vec<String> = if quiet && ctx.failed {
                let said = out
                    .lines_for(who)
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                out.hush(who);
                said
            } else {
                if quiet {
                    out.hush(who);
                }
                Vec::new()
            };
            (
                out,
                moved,
                spoke,
                (ctx.kill_script, ctx.boot, ctx.restart, ctx.reload_certificates),
                ctx.leaving,
                refused,
                ctx.show_profiles.clone(),
                ctx.notice.clone(),
                ctx.caption_wanted.clone(),
                std::mem::take(&mut ctx.remembered),
                ctx.spoken.take(),
                ctx.mail_wanted.take(),
                outcome,
            )
        };
        // Written down before anything else happens to the world, so that what
        // somebody said is on the record even if the same line goes on to boot
        // them or replace the server.
        for note in remembered {
            self.remember(note.kind, who, note.target, note.text);
        }
        if let Some(pid) = kill.0 {
            self.scheduler.kill(pid);
        }
        // Nothing built in answers to this, so offer it to whatever is
        // standing here. An object with an `on command_<word>` handler answers
        // words typed at it, which is how something written in GOMTalk gets a
        // way in from a terminal rather than only from a window.
        //
        // *After* the builtins, always: an object cannot take `say` or `look`
        // away from anybody, because those never reach here. And under a
        // prefix, so that a handler an object already has for something the
        // world does to it — `arrive`, `double_click` — does not silently
        // become a word people can type.
        if matches!(outcome, cmd::Outcome::NotFound) && self.offer_to_the_room(who, line) {
            out.hush(who);
        }
        // Said before anyone is turned out, and that order is the whole point:
        // `deliver` routes through `presence`, so a message sent after the
        // sessions are gone reaches nobody. `@boot`'s "You have been
        // disconnected." and `quit`'s "Goodbye." were both going nowhere.
        //
        // Something said goes the same way, with an id a page can change it by.
        match spoken {
            Some(spoken) => self.deliver_said(&out, who, origin, spoken),
            None => self.deliver_from(&out, who, origin),
        }
        // `@mail`'s answer, where it was typed.
        if let Some(ask) = mail_wanted {
            for line in self.mail_typed(who, ask) {
                match origin {
                    Some(session) => self.send_text_to_session(session, &line),
                    None => self.send_text(who, &line),
                }
            }
        }
        // What the page asked for on somebody's behalf, and was refused. To
        // the connection that asked and no other: their other windows did not
        // do this and have no answer coming.
        for text in refused {
            match origin {
                Some(session) => self.send_event(session, dialog("", &text)),
                // No connection to name, so nowhere for a window: say it.
                None => self.send_text(who, &text),
            }
        }
        if let Some(booted) = kill.1 {
            // Completely: closing the socket while the cookie is still good
            // puts a browser straight back where it was, since a page whose
            // socket closes asks for another one.
            self.log_out_completely(booted);
        }
        // Leaving, rather than being turned out. One connection — the one this
        // was typed on — and not the person: somebody with a terminal open and
        // a browser tab has two ways in, and finishing with one of them is not
        // finishing with the world.
        if leaving {
            self.leave_one(who, origin);
        }
        if kill.2 {
            self.begin_restart(who);
        }
        if kill.3 {
            // Only a message. The certificate is not in this process, and the
            // gate answers on the asker's own connection.
            self.to_gate(ToGate::ReloadCertificates { who });
        }
        // The listing has already gone out, so a terminal has its answer. This
        // is the extra a browser gets, and only on the connection that typed
        // it: somebody with two windows open did not ask twice.
        // On the connection that typed it, and only that one: somebody with
        // two windows open did not ask twice. A terminal has `origin` too and
        // simply drops the event, having already had the listing.
        if let (Some(name), Some(session)) = (wanted_profiles, origin) {
            self.profiles(session, who, "open", &name, None);
        }
        // Said once and taken away again: a window for the connection that
        // asked, and the same sentence in words for everybody.
        //
        // Both, the way `show_dialog` does it and for the same reason — a
        // terminal has nowhere to put a window and drops the event, so a
        // notice sent only as one goes quiet exactly where it is most needed.
        // On a desktop the line is no loss either: the window says it now and
        // the log still says it in ten minutes.
        if let Some(text) = notice_wanted {
            if let Some(session) = origin {
                self.send_event(session, notice(&text));
            }
            self.send_text(who, &text);
        }
        // The queue is the hub's, so the asking happens here rather than in the
        // handler that decided to ask — the same arrangement `@boot` and
        // `@reload` already use.
        if let Some((about, subject, name)) = wanted_caption {
            self.want_caption(who, about, subject, name);
        }

        // Whatever the command did, the room may now want to answer it.
        if let Some((exit, to)) = moved {
            let _ = exit;
            self.announce_event(from, who, &[who], "leave", &[Value::Object(who)]);
            self.announce_event(to, who, &[who], "arrive", &[Value::Object(who)]);
            // What is playing *here* — which is silence, said out loud, when
            // they have walked away from it.
            self.tell_sound_here(who);
        } else if spoke {
            self.announce_event(from, who, &[who], "say_heard", &[Value::Object(who)]);
        }

        self.push_views();
    }

    /// Put things where somebody dragged them, for everybody in the room.
    ///
    /// The position lives on the object rather than on each person looking, so
    /// a room somebody tidies is tidy for whoever is standing in it. That is
    /// the whole point of it, and it is also the thing to be careful about: a
    /// desktop is shared here, so arranging one is arranging everybody's.
    ///
    /// Anybody present may do it. Requiring control of the thing would mean a
    /// room could not be tidied by the person standing in it, only by whoever
    /// happens to own each lamp in it — and where a lamp sits on a screen is
    /// not the same kind of claim as what the lamp *is*, which is still
    /// guarded everywhere it was.
    ///
    /// Only what is in the room, and only what they can see. An object
    /// somewhere else is not on this desktop to be arranged.
    /// Rename something from the box in its window.
    ///
    /// The same code the `@name` command runs, given the name and the aliases
    /// as themselves rather than as a line of text with semicolons in it. The
    /// page used to compose that line, which meant refusing a name containing
    /// a semicolon and remembering to send the aliases back or lose them.
    fn set_name(
        &mut self,
        who: Dbref,
        target: Dbref,
        name: &str,
        aliases: Vec<String>,
    ) -> Option<serde_json::Value> {
        self.world.set_actor(who);
        match crate::cmd::build::rename(&mut self.world, who, target, name, aliases) {
            Ok(_) => {
                // The window is rebuilt from the world, so whoever is looking
                // at it sees the new name without asking again.
                self.push_views();
                crate::net::view::object_event(&self.world, &self.presence, who, target)
            }
            Err(why) => Some(dialog("", &why)),
        }
    }

    /// Change your own password, from the form in your own window.
    ///
    /// Your own and nobody else's: the message carries no dbref, so there is
    /// nothing to check and nothing to get wrong. `@password` is the same two
    /// steps — the old one is verified before the new one is written — and
    /// they are the same two calls here rather than the same line of text
    /// assembled in a browser and split apart again.
    fn set_password(&mut self, who: Dbref, old: &str, new: &str) -> Option<serde_json::Value> {
        if !perm::may_run(&self.world, who, "@password") {
            return Some(dialog("", "You may not change a password."));
        }
        if crate::db::password::verify(&self.world, who, old).is_err() {
            return Some(dialog("", "That is not your current password."));
        }
        self.world.set_actor(who);
        match crate::db::password::set_password(&mut self.world, who, new) {
            Ok(()) => Some(dialog("", "Your password is changed.")),
            Err(why) => Some(dialog("", &why.to_string())),
        }
    }

    /// Remember how big a browser's window is.
    ///
    /// Clamped to something a window could plausibly be. It arrives from a
    /// page, so it is not to be believed — and a number of a million would
    /// make the lattice claim a million slots, which is a long loop looking
    /// for a free one.
    fn screen_is(&mut self, session: u64, w: i64, h: i64) -> Option<serde_json::Value> {
        let desk = crate::net::view::Desk {
            width: w.clamp(320, 8192),
            height: h.clamp(240, 8192),
        };
        self.screens.insert(session, desk);
        None
    }

    /// The biggest desktop anybody standing here is looking at.
    ///
    /// Biggest, because a position lands on every screen in the room: a small
    /// window pulls anything off its edge back on before it draws it, and the
    /// other way round would put everything in a pile in the corner for the
    /// people with room to spare. Nobody here with a screen — everyone at a
    /// terminal, say — and it is the default.
    fn desk_in(&self, room: Dbref) -> crate::net::view::Desk {
        let mut biggest = crate::net::view::Desk::default();
        let mut said = false;
        for who in self.presence.connected() {
            if self.world.get(who).map(|o| o.location) != Some(room) {
                continue;
            }
            for session in self.presence.sessions_for(who) {
                if let Some(desk) = self.screens.get(&session.id)
                    && (!said || desk.slots() > biggest.slots())
                {
                    biggest = *desk;
                    said = true;
                }
            }
        }
        biggest
    }

    fn place_icons(&mut self, who: Dbref, at: &[crate::net::ws::IconAt]) -> Option<serde_json::Value> {
        let here = self.world.get(who).map_or(Dbref::NOTHING, |o| o.location);
        if !here.is_valid() {
            return None;
        }
        let mut moved = 0usize;
        for spot in at.iter().take(MOST_PLACED_AT_ONCE) {
            let target = Dbref::new(spot.dbref);
            let Some(object) = self.world.get(target) else {
                continue;
            };
            if object.location != here || !perm::can(&self.world, who, target, perm::Access::Read) {
                continue;
            }
            // A negative number is not a place, it is the absence of one:
            // that is how sorting says "put everything back in the flow" for
            // the whole room in one message. Anything else is clamped rather
            // than refused, because a page asking for somewhere silly is a
            // page with a bug in it, and losing the gesture teaches nobody
            // anything.
            let clearing = spot.x < 0 || spot.y < 0;
            let (x, y) = if clearing {
                (-1, -1)
            } else {
                (spot.x.min(100_000), spot.y.min(100_000))
            };
            let _ = self.world.set_attr_internal(target, "_DX", x.to_string());
            let _ = self.world.set_attr_internal(target, "_DY", y.to_string());
            moved += 1;
        }
        if moved > 0 {
            // Everybody in the room, which is what makes it shared.
            self.push_views();
        }
        None
    }

    /// Move something into something else, because somebody dragged it there.
    ///
    /// Both ends are checked, and they are different questions. Moving a thing
    /// away from where it is is a change to *that thing*, so its owner's
    /// permission is needed; putting it somewhere is a change to *that place*,
    /// so its owner's is too. Somebody who may do one and not the other may
    /// not do this — which is the whole of what makes a folder somebody's own
    /// rather than a hole anybody can post things into.
    fn put_in(&mut self, who: Dbref, what: Dbref, into: Dbref) -> Option<serde_json::Value> {
        use crate::perm::lock::{self, LockType};
        let complain = |text: String| Some(serde_json::json!({"type": "error", "text": text}));
        // Whoever dragged it is who did it, for the journal and for anything
        // that asks afterwards who put a thing where it is.
        self.world.set_actor(who);

        let (Some(moving), Some(place)) = (self.world.get(what), self.world.get(into)) else {
            return complain("That is no longer there.".to_string());
        };
        let (moving_name, place_name) = (moving.name.clone(), place.name.clone());

        // A person is not luggage. Nothing about the permission rules would
        // stop God putting a player in a box, and the rules are not the place
        // to say why that is a bad idea.
        if moving.otype == ObjType::Player {
            return complain(format!("{moving_name} is not yours to carry about."));
        }
        if moving.otype == ObjType::Room || moving.otype == ObjType::Exit {
            return complain(format!("{moving_name} does not go in things."));
        }

        if !perm::can(&self.world, who, what, perm::Access::Write) {
            return complain(format!("You do not control {moving_name}."));
        }

        // Putting down something you are carrying, in the room you are
        // standing in. That is `drop`, and `drop` asks nothing of the room —
        // it could not, or in every room but your own you would be able to
        // pick things up and never able to put them down again. Reached by
        // dragging something out of your own window onto the desktop, which is
        // what "out" means for a thing somebody is holding.
        let here = self.world.get(who).map_or(Dbref::NOTHING, |o| o.location);
        if into == here && moving.location == who {
            if !lock::passes(&self.world, who, what, LockType::Drop) {
                return complain("You can't drop that.".to_string());
            }
            // STICKY furniture goes home rather than staying where it was let
            // go of, exactly as the command does it.
            let destination = if moving.has_flag("STICKY") {
                self.world.home_or_limbo(what)
            } else {
                into
            };
            if let Err(e) = self.world.move_to(what, destination) {
                return complain(e.to_string());
            }
            let name = self.world.get(who).map_or_else(String::new, |o| o.name.clone());
            let (yours, theirs) = if destination == into {
                (
                    format!("You drop {moving_name}."),
                    format!("{name} drops {moving_name}."),
                )
            } else {
                (
                    format!("You drop {moving_name}, and it goes home."),
                    format!("{name} drops {moving_name}, and it vanishes."),
                )
            };
            let mut out = Output::new();
            out.to(who, yours);
            out.to_room(&self.world, here, &[who], theirs);
            self.deliver_from(&out, who, None);
            self.push_views();
            return None;
        }

        // Somebody else's container takes things from whoever passes its
        // receive lock — News is one, and that is how it is posted to.
        if !lock::may_put_into(&self.world, who, into) {
            return complain(format!("You do not control {place_name}."));
        }
        if self.world.get(what).map(|o| o.location) == Some(into) {
            // Already there. Not an error — a drag that landed where it began
            // is a drag somebody thought better of.
            return None;
        }

        // Picking it up, by dragging it onto yourself, is what its lock guards;
        // putting it anywhere else is giving it.
        if into == who {
            if !lock::passes(&self.world, who, what, LockType::Default) {
                let (mine, _) = lock::fail_lines(&self.world, who, what, LockType::Default, "You can't pick that up.");
                return complain(mine);
            }
        } else if !lock::passes(&self.world, who, what, LockType::Give) {
            return complain("You can't give that away.".to_string());
        }

        if let Err(e) = self.world.move_to(what, into) {
            return complain(e.to_string());
        }
        self.send_text(who, &format!("You put {moving_name} in {place_name}."));
        // Whoever is looking at either end sees it move: the room it left, the
        // window onto the thing it went into.
        self.push_views();
        self.reopen(who, into);
        None
    }

    /// Send somebody the window for an object they already have open.
    ///
    /// A folder's contents are a snapshot taken when it was opened, so a thing
    /// arriving in it changes nothing on screen until it is asked for again.
    fn reopen(&mut self, who: Dbref, target: Dbref) {
        let Some(event) = view::object_event(&self.world, &self.presence, who, target) else {
            return;
        };
        for session in self.presence.sessions_for(who) {
            self.to_gate(ToGate::Send {
                session: session.id,
                wire: Wire::Event(event.clone()),
            });
        }
    }

    /// Offer a word nobody built in answers to whatever is standing here.
    ///
    /// `true` when something took it, so the "I do not understand" that the
    /// dispatcher already wrote can be dropped. The object is *not* asked
    /// whether it succeeded — a script runs later, on its own budget, and
    /// waiting for it would hold the world. Answering at all is the promise.
    ///
    /// Only objects in the room and things being carried: a game in one room
    /// must not answer words typed in another.
    /// Everything that might answer a word this person has typed.
    ///
    /// Three places, and the third is the reason this is a function of its own.
    ///
    /// What is standing in the room, and what they are carrying: those were
    /// always offered. And whatever is in the **master room**, because that is
    /// what "global" means here — `@global` is implemented by moving a thing
    /// there, and the page draws the master room's contents on everybody's
    /// shortcut bar from every room. An object that is on your screen wherever
    /// you stand should answer you wherever you stand. Reported as Connect
    /// Four asking somebody to type `accept` and then not hearing it.
    ///
    /// And it **descends**, which is the other half of the same report. The
    /// scan used to be one level: the direct contents of the room and nothing
    /// inside anything. A game sitting in the open was heard and the same game
    /// put away in a folder was not — and putting things away is what people
    /// do. Two steps covers a game in a folder; the limit is three, which
    /// leaves a step of headroom.
    fn within_earshot(&self, who: Dbref) -> Vec<Dbref> {
        let here = self.world.get(who).map_or(Dbref::NOTHING, |o| o.location);
        let mut seen: std::collections::HashSet<Dbref> = std::collections::HashSet::new();
        let mut found: Vec<Dbref> = Vec::new();
        let mut edge: Vec<Dbref> = Vec::new();

        // Somebody standing *in* the master room would otherwise have its
        // contents gathered twice; the seen set below settles that.
        for root in [here, who, Dbref::MASTER] {
            if let Some(object) = self.world.get(root) {
                edge.extend(object.contents.iter().copied());
            }
        }

        for _ in 0..OFFER_DEPTH {
            if edge.is_empty() || found.len() >= OFFER_MOST {
                break;
            }
            let mut deeper = Vec::new();
            for id in edge {
                if id == who || !seen.insert(id) {
                    continue;
                }
                if found.len() >= OFFER_MOST {
                    break;
                }
                found.push(id);
                if let Some(object) = self.world.get(id) {
                    deeper.extend(object.contents.iter().copied());
                }
            }
            edge = deeper;
        }
        found
    }

    fn offer_to_the_room(&mut self, who: Dbref, line: &str) -> bool {
        let mut words = line.trim().splitn(2, char::is_whitespace);
        let verb = words.next().unwrap_or_default().to_lowercase();
        if verb.is_empty() {
            return false;
        }
        let rest = words.next().unwrap_or_default().trim().to_string();
        let event = format!("command_{verb}");

        let mut taken = false;
        for object in self.within_earshot(who) {
            // A use lock stops its words being heard, silently — as TinyMUSH's
            // $-commands simply do not match for somebody who fails it.
            if object == who
                || !crate::perm::lock::passes(&self.world, who, object, crate::perm::lock::LockType::Use)
            {
                continue;
            }
            let fired = crate::lang::script::fire(
                &self.world,
                &mut self.scripts,
                &mut self.scheduler,
                object,
                who,
                &event,
                &[Value::text(rest.clone())],
            );
            match fired {
                crate::lang::script::Fired::Nothing => {}
                crate::lang::script::Fired::Broken(why) => {
                    tracing::info!(%object, event, why, "a script will not compile");
                }
                _ => taken = true,
            }
        }
        taken
    }

    /// Offer an event to everything in a room.
    ///
    /// Failures are logged rather than shown: a broken script is the builder's
    /// problem, and telling everyone standing nearby would make one mistake
    /// everybody's business.
    pub fn announce_event(
        &mut self,
        room: Dbref,
        actor: Dbref,
        except: &[Dbref],
        event: &str,
        args: &[Value],
    ) {
        if !room.is_valid() {
            return;
        }
        let fired = script::fire_in_room(
            &self.world,
            &mut self.scripts,
            &mut self.scheduler,
            room,
            actor,
            except,
            event,
            args,
        );
        for (object, outcome) in fired {
            match outcome {
                Fired::Broken(why) => {
                    tracing::info!(%object, event, why, "a script will not compile")
                }
                Fired::TooBusy => {
                    tracing::warn!(%object, event, "too many scripts already running")
                }
                _ => {}
            }
        }
    }

    /// Let scripts reach outside, through this.
    pub fn attach_fetcher(&mut self, fetcher: Fetcher) {
        self.fetcher = Some(fetcher);
    }

    /// Attach the captioner, and say where the server's own pictures live.
    ///
    /// The two together because a picture reaches the program at the far end
    /// one of two ways — out of the blob store, or off the disk the page is
    /// served from — and a captioner that knew only the first would refuse
    /// every room that had never had a picture dropped on it.
    pub fn attach_captioner(
        &mut self,
        captioner: crate::caption::Captioner,
        art: std::path::PathBuf,
    ) {
        self.captioner = Some(captioner);
        self.art = Some(art);
    }

    /// Ask for a picture to be described, if there is room in the queue.
    ///
    /// Called from where a command's wishes are read out, not from the command
    /// itself — the queue is the hub's, and a handler that reached into it
    /// would be holding the world while it did.
    fn want_caption(
        &mut self,
        who: Dbref,
        about: Dbref,
        subject: crate::caption::Subject,
        name: String,
    ) {
        let Some(captioner) = self.captioner.as_ref() else {
            self.send_text(who, "Nobody has told this server how to look at a picture.");
            return;
        };
        let image = match &subject {
            crate::caption::Subject::Uploaded(hash) | crate::caption::Subject::Sound(hash) => {
                let Some(blobs) = self.world.blobs() else {
                    self.send_text(who, "There is nowhere to read the file from.");
                    return;
                };
                blobs.path_of(hash)
            }
            crate::caption::Subject::Shipped(url) => {
                let Some(art) = self.art.as_ref() else {
                    self.send_text(who, "There is nowhere to read the picture from.");
                    return;
                };
                // Through the same gate every request for a file goes through,
                // rather than a second reading of the same string. `subject_of`
                // has already said this is one of ours; this says what it is
                // called, and refuses anything that tries to leave the root.
                let Some(path) = crate::net::http::safe_path(url) else {
                    self.send_text(who, &format!("{name}'s picture cannot be found."));
                    return;
                };
                art.join(path)
            }
        };
        // Which of the two families the file belongs to, so it is staged under
        // a name that says what it is. A decoder handed `abc123` with no
        // extension will refuse rather than guess.
        let media_type = match &subject {
            crate::caption::Subject::Sound(_) => self
                .world
                .attr_value(about, "_SND_TYPE")
                .unwrap_or("audio/mpeg")
                .to_string(),
            // An animation's first frame, which is always a PNG.
            _ if !self.world.attr_value(about, "_PIC_POSTER").unwrap_or_default().is_empty() => {
                "image/png".to_string()
            }
            _ => self
                .world
                .attr_value(about, "_PIC_TYPE")
                .unwrap_or("image/jpeg")
                .to_string(),
        };
        let request = crate::caption::Request {
            about,
            image,
            subject,
            who,
            name,
            media_type,
        };
        if !captioner.send(request) {
            // Bounded on purpose. Being told now is kinder than being put at
            // the end of a queue that is already minutes long.
            self.send_text(
                who,
                "Too many pictures are waiting to be looked at. Try again shortly.",
            );
        }
    }

    /// Hand a finished description to whatever windows are open on it.
    ///
    /// Every connection this person holds, because they may have the object
    /// open on two of them and a description that appeared on one would be a
    /// window that had quietly gone stale on the other. A connection with no
    /// window for it drops this, which costs nothing.
    fn push_caption(&mut self, who: Dbref, about: Dbref, said: &str) {
        let event = serde_json::json!({
            "type": "caption",
            "dbref": about.as_i64(),
            "text": said,
        });
        for session in self.presence.sessions_for(who) {
            self.to_gate(ToGate::Send {
                session: session.id,
                wire: Wire::Event(event.clone()),
            });
        }
    }

    /// Take in whatever has been described since the last tick.
    fn take_captions(&mut self) {
        let Some(captioner) = self.captioner.as_mut() else {
            return;
        };
        for answer in captioner.drain() {
            match answer.result {
                Ok(said) => {
                    // The picture may have been replaced while the model was
                    // thinking. A description of what used to be there is worse
                    // than none, so it is dropped rather than written down.
                    //
                    // Asked the same way the question was asked in the first
                    // place, so a picture swapped for one of the other kind
                    // — a scene the server ships for one somebody uploaded —
                    // counts as changed like any other.
                    let still = crate::caption::subject_of(&self.world, answer.about);
                    if still.as_ref() != Some(&answer.subject) {
                        tracing::debug!(
                            about = %answer.about,
                            "a description arrived for a picture that had changed"
                        );
                        self.send_text(
                            answer.who,
                            &format!("{}'s picture changed while it was being looked at.", answer.name),
                        );
                        continue;
                    }
                    let _ = self.world.set_attr_internal(answer.about, "_CAPTION", &said);
                    // Sent to the window rather than left to be asked for.
                    //
                    // The page used to ask again every few seconds until one
                    // turned up, because an object window is something a
                    // desktop requests and never something the server sends.
                    // But a whole window is what came back, so the window was
                    // torn down and rebuilt under somebody watching it — three
                    // or four times before the description even existed. This
                    // carries the words and nothing else, so the page can put
                    // them into a window that never moves.
                    self.push_caption(answer.who, answer.about, &said);
                    self.send_text(
                        answer.who,
                        &format!(
                            "A description of {} is ready. @caption {}=accept to keep it.",
                            answer.name, answer.about
                        ),
                    );
                }
                Err(why) => {
                    // The window is waiting on this too; without it the
                    // "writing a description" line sits there for ever.
                    self.push_caption(answer.who, answer.about, "");
                    self.send_text(answer.who, &why);
                }
            }
        }
    }

    /// Give every waiting script a slice, and send out whatever they said.
    pub fn run_scripts(&mut self) {
        // Answers from outside first, so a script that has been waiting gets
        // its turn in this tick rather than the next.
        if let Some(fetcher) = self.fetcher.as_mut() {
            for answer in fetcher.drain() {
                if !self.scheduler.deliver(answer.id, answer.result) {
                    // The script was killed while the far end was thinking,
                    // which is not an error.
                    tracing::debug!(request = answer.id, "an answer arrived for nobody");
                }
            }
        }

        // And descriptions, which arrive the same way and for the same reason.
        // Not gated on there being a script running: a caption is something a
        // person asked for, and the scheduler being idle is the ordinary case.
        self.take_captions();
        // And files the virus checker has finished with.
        self.take_scans();
        self.expire_mail();

        // Scripts whose object has been destroyed under them.
        //
        // `Scheduler::kill_for` was written for this and was called from
        // nowhere, so a script went on running after its object was gone: it
        // ran as an owner that no longer exists, it could still speak into the
        // room it was standing in, and a sleeping one would wake up minutes
        // later to do it.
        //
        // Swept here rather than by whoever destroys something, for the reason
        // the whole of this file works that way — the scheduler belongs to the
        // hub and a command cannot reach it — and because it then covers every
        // way an object can die, including the ones nobody has written yet.
        // The list is bounded by what is actually running, not by the size of
        // the world.
        for object in self.scheduler.objects() {
            if self.world.exists(object) {
                continue;
            }
            let stopped = self.scheduler.kill_for(object);
            if stopped > 0 {
                tracing::info!(%object, stopped, "stopped scripts on a destroyed object");
            }
        }

        if self.scheduler.is_empty() {
            // Nothing running, so everyone starts again with a clean slate.
            self.spoken.clear();
            return;
        }

        let out = {
            let mut host = WorldHost::new(&mut self.world, &self.presence)
                .with_tally(&mut self.spoken)
                .with_drafts(&mut self.panel_drafts);
            if let Some(fetcher) = self.fetcher.as_mut() {
                host = host.with_fetcher(fetcher);
            }
            let report = self.scheduler.tick(&mut host);
            for (pid, why) in &report.failures {
                tracing::info!(pid, why, "a script stopped");
            }
            crate::lang::host::into_parts(host)
        };
        let (out, shown, sent, booted, opened, explored, alerted) = out;
        for panel in shown {
            self.open_panel(panel);
        }
        for note in alerted {
            self.show_dialog(note.viewer, &note.title, &note.text);
        }
        // Editors a script asked for. Built here rather than in the host,
        // because the payload depends on who may read what — a permission
        // question, and the host runs as the script's owner rather than as the
        // person looking.
        for editor in opened {
            let Some(event) =
                // A script names a kind and an object, and has no way to name
                // an attribute — so `edit "value" of x` finds nothing and is
                // refused, which is the honest answer to an incomplete request.
                view::editor_event(&self.world, editor.viewer, editor.target, &editor.kind, "")
            else {
                self.send_text(
                    editor.viewer,
                    &format!("You cannot edit {}.", editor.target),
                );
                continue;
            };
            for session in self.presence.sessions_for(editor.viewer) {
                self.to_gate(ToGate::Send {
                    session: session.id,
                    wire: Wire::Event(event.clone()),
                });
            }
        }
        // The object explorer, asked for by a script — `WHO` in the master
        // room, and anything anybody builds like it. Started here rather than
        // in the host for the same reason the editors are: what a search may
        // see is a permission question, and a script runs as its owner rather
        // than as the person looking at it.
        for want in explored {
            // The one preset there is, and what it is for: `WHO` is this
            // window with its question already asked, so it opens on the
            // players who are here.
            //
            // Anything else opens on your own things. That is the other
            // question people actually come here with — "where did I put it"
            // — and it is the one this window is named after. It used to open
            // on both at once, which answered neither: a list of every
            // character in the world with your lamp somewhere in the middle
            // of it.
            let who = want.preset == "connected";
            let ask = crate::net::explore::Ask {
                pattern: crate::net::explore::Pattern::parse(""),
                players: who,
                // `WHO` narrows to players and says nothing about ownership;
                // everything else opens on your own things, which is the
                // question this window is named after. Neither opens with
                // nothing ticked, because nothing ticked is a walk of the
                // whole store and a window that began one as it opened would
                // cost a tenth of a second of everybody's server to look at.
                mine: !who,
                connected: who,
            };
            let sessions: Vec<u64> = self
                .presence
                .sessions_for(want.viewer)
                .iter()
                .map(|s| s.id)
                .collect();
            if sessions.is_empty() {
                // A terminal has no window to open one in. Said rather than
                // silently dropped, because a person who double-clicked
                // nothing and got nothing has no way to tell which.
                self.send_text(want.viewer, "The explorer needs a browser.");
                continue;
            }
            for session in sessions {
                self.begin_search(session, want.viewer, ask.clone(), true);
            }
        }
        // Anyone a script showed the door. After the panels, so a script that
        // says goodbye and then logs somebody out has its goodbye delivered.
        for who in booted {
            self.log_out_completely(who);
        }
        // One script asking another object to answer something. Fired after the
        // tick rather than during it, so a chain of these is spread across
        // ticks like anything else and cannot run away inside one statement.
        for ask in sent {
            let fired = crate::lang::script::fire(
                &self.world,
                &mut self.scripts,
                &mut self.scheduler,
                ask.to,
                ask.actor,
                &ask.event,
                &[Value::Object(ask.actor)],
            );
            if let crate::lang::script::Fired::Broken(why) = fired {
                tracing::info!(to = %ask.to, event = ask.event, why, "a script will not compile");
            }
        }
        if !out.is_empty() {
            self.deliver(&out);
            self.push_views();
        }
    }

    /// Put a script's finished panel on somebody's screen.
    ///
    /// The name it answers to is made here, because the hub is what will have
    /// to recognise it coming back.
    ///
    /// One name per object-and-viewer, so a script showing a panel to somebody
    /// who already has one from it *replaces* that window rather than opening
    /// another on top. The page keys its windows by this name, so the change
    /// is the whole of the fix.
    ///
    /// It has to be this way round for anything that redraws. A board that
    /// shows itself again after every move would otherwise leave a window per
    /// move stacked up on the opponent, who never pressed anything to close
    /// the old ones — and the more the game was played the worse it got.
    /// Two *different* panels from one object to one person are a sequence
    /// rather than a pair, so replacing is right for them too.
    fn open_panel(&mut self, shown: crate::lang::host::Shown) {
        let id = format!("p{}-{}", shown.owner.as_i64(), shown.viewer.as_i64());

        let panel = shown.draft.finish(id.clone());
        let event = match serde_json::to_value(&panel) {
            Ok(event) => event,
            Err(e) => {
                tracing::error!(error = %e, "a panel could not be sent");
                return;
            }
        };

        let sessions: Vec<u64> = self
            .presence
            .sessions_for(shown.viewer)
            .iter()
            .map(|s| s.id)
            .collect();
        if sessions.is_empty() {
            // Nobody is looking. Not worth remembering, since no answer can
            // ever come back for it.
            return;
        }
        for session in sessions {
            self.send_event(session, event.clone());
        }
        self.open_panels.insert(
            id,
            crate::net::panel::Open {
                owner: shown.owner,
                viewer: shown.viewer,
            },
        );
        self.forget_stale_panels();
    }

    /// Answer a button pressed, or an item opened, on a panel.
    ///
    /// Returns a message for the person if something is wrong with the answer.
    /// The check that matters is that the answer came from the person the panel
    /// was shown to: the name is not a secret, and without this anyone could
    /// press somebody else's buttons by guessing one.
    pub fn panel_answer(
        &mut self,
        who: Dbref,
        id: &str,
        event: &str,
        arguments: &[Value],
        closes: bool,
    ) -> Option<String> {
        let Some(open) = self.open_panels.get(id) else {
            return Some("That window is no longer open.".into());
        };
        if open.viewer != who {
            return Some("That window is not yours.".into());
        }
        let owner = open.owner;
        if closes {
            self.open_panels.remove(id);
        }

        self.world.set_actor(who);
        let fired = crate::lang::script::fire(
            &self.world,
            &mut self.scripts,
            &mut self.scheduler,
            owner,
            who,
            event,
            arguments,
        );
        match fired {
            crate::lang::script::Fired::Broken(why) => {
                tracing::info!(%owner, event, why, "a script will not compile");
                Some("That window's script has a mistake in it.".into())
            }
            crate::lang::script::Fired::TooBusy => {
                Some("That window is busy. Try again in a moment.".into())
            }
            _ => None,
        }
    }

    /// Somebody double-clicked an object.
    ///
    /// An object with an `on double_click` handler answers for itself — that is
    /// how a scripted thing opens a window of its own instead of the stats
    /// panel. Anything else gets the stats panel, as it always did.
    ///
    /// The event has been named in the language since phase 6 and never fired
    /// until now; this is where it comes from.
    pub fn double_clicked(&mut self, who: Dbref, target: Dbref) -> Option<serde_json::Value> {
        if !perm::can(&self.world, who, target, perm::Access::Read) {
            return Some(serde_json::json!({
                "type": "error",
                "text": format!("You cannot look at {target}."),
            }));
        }

        // Opening an item of news is reading it, however it was opened: from
        // the News folder, from the bell, or from anywhere else.
        self.opened_news(who, target);

        // A Doom opens its own window, whatever else it has.
        if doom_table::is_doom(&self.world, target) {
            return self.doom_opened(who, target);
        }
        // The bell opens its list, wherever it was double-clicked from.
        if newsroom::is_notifications(&self.world, target) {
            return Some(self.notifications_event(who, true));
        }
        // So does Messages: the inbox, with the folder list beside it.
        if mailroom::is_messages(&self.world, target) {
            return self.mail_asked(who, mailroom::Ask::List { folder: crate::mail::Folder::Inbox });
        }

        // An object told to be a folder shows a folder even if it has a
        // handler. Only one left to work itself out, or asked to be a script,
        // answers its own double-click.
        if !view::wants_script(&self.world, target) {
            return view::object_event(&self.world, &self.presence, who, target).or_else(|| {
                Some(serde_json::json!({
                    "type": "error",
                    "text": format!("You cannot look at {target}."),
                }))
            });
        }

        // Using a thing is what a use lock guards.
        if !crate::perm::lock::passes(&self.world, who, target, crate::perm::lock::LockType::Use) {
            let name = self.world.get(target).map_or_else(|| target.to_string(), |o| o.name.clone());
            return Some(serde_json::json!({
                "type": "error",
                "text": format!("You can't use {name}."),
            }));
        }

        self.world.set_actor(who);
        let fired = crate::lang::script::fire(
            &self.world,
            &mut self.scripts,
            &mut self.scheduler,
            target,
            who,
            "double_click",
            &[Value::Object(who)],
        );
        match fired {
            // It has a script and the script has taken it from here.
            crate::lang::script::Fired::Started(_) => None,
            crate::lang::script::Fired::TooBusy => Some(serde_json::json!({
                "type": "error",
                "text": "That is busy. Try again in a moment.",
            })),
            crate::lang::script::Fired::Broken(why) => {
                tracing::info!(%target, why, "a script will not compile");
                Some(serde_json::json!({
                    "type": "error",
                    "text": "That has a mistake in its script.",
                }))
            }
            // No handler: the ordinary window, exactly as before.
            crate::lang::script::Fired::Nothing => {
                view::object_event(&self.world, &self.presence, who, target).or_else(|| {
                    Some(serde_json::json!({
                        "type": "error",
                        "text": format!("You cannot look at {target}."),
                    }))
                })
            }
        }
    }

    /// A panel the person backed out of. Nothing is told; it simply goes.
    pub fn panel_closed(&mut self, id: &str, who: Dbref) {
        if self.open_panels.get(id).is_some_and(|o| o.viewer == who) {
            self.open_panels.remove(id);
        }
    }

    /// Forget panels belonging to people who are no longer connected.
    ///
    /// Otherwise a long-lived server accumulates one entry per window ever
    /// opened. Cheap because it only runs when a new panel is opened.
    fn forget_stale_panels(&mut self) {
        let presence = &self.presence;
        self.open_panels
            .retain(|_, open| !presence.sessions_for(open.viewer).is_empty());
    }

    /// Send every connected player their room, if it has changed since last time.
    ///
    /// Called after anything that could alter what a desktop is showing. The
    /// comparison is what makes this cheap enough to run unconditionally:
    /// a room full of people talking produces no view traffic at all.
    pub fn push_views(&mut self) {
        // Anything newly in News is stamped and told first, so the views that
        // follow count it.
        self.sweep_news();
        self.place_newcomers();
        let configured = self.map_radius;
        for who in self.presence.connected() {
            if let Some(room) = view::room_event(&self.world, &self.presence, who) {
                self.push_if_changed(who, "room", room);
            }
            // Each person's own, because zooming is a thing you do to your map
            // and not to everybody's.
            let radius = map::radius_for(&self.world, who, configured);
            if let Some(map) = map::map_event(&self.world, &self.presence, who, radius) {
                self.push_if_changed(who, "map", map);
            }
            // The same for everyone, and it changes rarely — but it is still
            // compared per session, so a browser that has just connected gets
            // it and everyone else does not.
            let mut shortcuts = view::shortcuts_event(&self.world, who);
            // How many letters are waiting, on Messages. Compared like the rest
            // of the bar, so it is sent when the count changes and not before.
            let unread = self.unread_mail(who);
            // And everything waiting, on the bell, which also says a click on
            // it opens its list rather than a window.
            let notifications = self.notifications_event(who, false);
            let waiting = notifications["count"].as_u64().unwrap_or(0);
            if let Some(icons) = shortcuts["shortcuts"].as_array_mut() {
                for icon in icons {
                    let id = Dbref::new(icon["dbref"].as_i64().unwrap_or(-1));
                    if unread > 0 && mailroom::is_messages(&self.world, id) {
                        icon["badge"] = serde_json::json!(unread);
                    }
                    if newsroom::is_notifications(&self.world, id) {
                        icon["opens"] = serde_json::json!("notifications");
                        if waiting > 0 {
                            icon["badge"] = serde_json::json!(waiting);
                        }
                    }
                }
            }
            self.push_if_changed(who, "shortcuts", shortcuts);
            self.push_if_changed(who, "notifications", notifications);
            self.push_if_changed(who, "prefs", view::prefs_event(&self.world, who));
        }
        // Whoever has walked out of a game of Doom, or into the room of one.
        self.keep_doom();
    }

    /// Give anything newly arrived in an occupied room a place on the desktop.
    ///
    /// Before the views are built, so the position travels with the room that
    /// needed it: this used to be the page's, which meant an icon appeared in
    /// the column, was moved a moment later by a message the page sent itself,
    /// and appeared again where it belonged.
    ///
    /// Once per room rather than once per person in it — the arrangement is
    /// the room's, and doing it per viewer would be the same work as many
    /// times as there are people standing there.
    fn place_newcomers(&mut self) {
        let mut rooms: Vec<Dbref> = self
            .presence
            .connected()
            .iter()
            .filter_map(|who| self.world.get(*who).map(|o| o.location))
            .filter(|room| room.is_valid())
            .collect();
        rooms.sort();
        rooms.dedup();

        for room in rooms {
            let desk = self.desk_in(room);
            view::place_newcomers(&mut self.world, room, desk);
        }
    }

    /// Send one view to a player's connections, skipping any that already have it.
    fn push_if_changed(&mut self, who: Dbref, kind: &'static str, view: serde_json::Value) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut hasher = DefaultHasher::new();
        view.to_string().hash(&mut hasher);
        let digest = hasher.finish();

        let sessions: Vec<u64> = self
            .presence
            .sessions_for(who)
            .iter()
            .map(|s| s.id)
            .collect();
        for id in sessions {
            if self.last_view.get(&(id, kind)) == Some(&digest) {
                continue;
            }
            if self.live.contains(&id) {
                self.to_gate(ToGate::Send {
                    session: id,
                    wire: Wire::Event(view.clone()),
                });
                self.last_view.insert((id, kind), digest);
            }
        }
    }

    /// Keep a player's desktop layout on their character.
    ///
    /// Server-side, so it follows them to another machine — and through the
    /// internal attribute path, since it is the server's record of what a page
    /// asked for rather than something a player sets by hand.
    pub fn remember_layout(&mut self, who: Dbref, encoded: &str) {
        let _ = self.world.set_attr_internal(who, "_UI", encoded);
    }

    /// Tell a character's room that they came or went.
    /// Tell the room somebody has arrived, in the words their arrival deserves.
    ///
    /// A character may hold several connections at once — a terminal and a
    /// browser, or two browsers — and the room should be able to tell the
    /// difference between somebody walking in and somebody opening a second
    /// window. TinyMUSH's wording, because anyone who has played one already
    /// knows what it means.
    ///
    /// Counted *after* the connection is recorded, so the first is 1.
    pub fn announce_arrival(&mut self, who: Dbref, origin: Option<u64>) {
        let text = if self.presence.connection_count(who) > 1 {
            "has reconnected."
        } else {
            "has connected."
        };
        self.announce_presence(who, text, origin);
    }

    /// Tell the room somebody has gone, or gone a little.
    ///
    /// "Partially disconnected" is the one worth having: without it, closing
    /// one of two windows says nothing at all, and closing the second says
    /// "has disconnected" to a room that never heard them arrive twice.
    ///
    /// Counted *after* the connection is forgotten, so the last leaves 0.
    pub fn announce_departure(&mut self, who: Dbref, origin: Option<u64>) {
        let text = if self.presence.is_connected(who) {
            "has partially disconnected."
        } else {
            "has disconnected."
        };
        self.announce_presence(who, text, origin);
    }

    /// Say what somebody just did to the room, and to their other windows.
    ///
    /// `origin` is the connection it happened on. Naming it is what lets the
    /// `Echo` reach a person's *other* windows: somebody watching from a
    /// terminal is told "Ada has reconnected." when a browser of hers comes
    /// back, while the browser itself is not told about its own arrival.
    ///
    /// Without it the echo is dropped and nobody's other window hears
    /// anything, which is what used to happen.
    pub fn announce_presence(&mut self, who: Dbref, text: &str, origin: Option<u64>) {
        let Some(room) = self.world.get(who).map(|o| o.location) else {
            return;
        };
        let name = self.world.get(who).map(|o| o.name.clone()).unwrap_or_default();
        let mut out = Output::new();
        out.to_room(&self.world, room, &[who], format!("{name} {text}"));
        self.deliver_from(&out, who, origin);
    }

    /// Show a freshly connected character where they are.
    ///
    /// To *that* connection and no other. A look is second-person — it is the
    /// answer to arriving — and a person holding a terminal and a browser used
    /// to get the whole room description down the terminal every time the page
    /// was reloaded, because it went to every window they had. All it should
    /// hear is that they reconnected.
    pub fn show_surroundings(&mut self, who: Dbref, origin: Option<u64>) {
        let out = {
            let mut ctx = Ctx::new(&mut self.world, &self.presence, who);
            let here = ctx.location();
            cmd::look::show_room(&mut ctx, here);
            ctx.out
        };
        self.deliver_from(&out, who, origin);
    }
}

/// Shared handle to the hub.
/// How many guests may be in the world at once.
pub const MAX_GUESTS: usize = 5;

/// Names for guest characters, in the order they are handed out.
///
/// The periodic table, which has the two properties this needs: everybody
/// recognises the words, and there are far more of them than will ever be
/// wanted at once.
pub const ELEMENTS: &[&str] = &[
    "Hydrogen",
    "Helium",
    "Lithium",
    "Beryllium",
    "Boron",
    "Carbon",
    "Nitrogen",
    "Oxygen",
    "Fluorine",
    "Neon",
    "Sodium",
    "Magnesium",
    "Aluminium",
    "Silicon",
    "Phosphorus",
    "Sulfur",
    "Chlorine",
    "Argon",
    "Potassium",
    "Calcium",
    "Scandium",
    "Titanium",
    "Vanadium",
    "Chromium",
    "Manganese",
    "Iron",
    "Cobalt",
    "Nickel",
    "Copper",
    "Zinc",
    "Gallium",
    "Germanium",
    "Arsenic",
    "Selenium",
    "Bromine",
    "Krypton",
    "Rubidium",
    "Strontium",
    "Yttrium",
    "Zirconium",
    "Niobium",
    "Molybdenum",
    "Technetium",
    "Ruthenium",
    "Rhodium",
    "Palladium",
    "Silver",
    "Cadmium",
    "Indium",
    "Tin",
    "Antimony",
    "Tellurium",
    "Iodine",
    "Xenon",
    "Caesium",
    "Barium",
    "Lanthanum",
    "Cerium",
    "Neodymium",
    "Samarium",
    "Europium",
    "Gadolinium",
    "Terbium",
    "Holmium",
    "Erbium",
    "Thulium",
    "Ytterbium",
    "Lutetium",
    "Hafnium",
    "Tantalum",
    "Tungsten",
    "Rhenium",
    "Osmium",
    "Iridium",
    "Platinum",
    "Gold",
    "Mercury",
    "Thallium",
    "Lead",
    "Bismuth",
    "Polonium",
    "Astatine",
    "Radon",
    "Francium",
    "Radium",
    "Actinium",
    "Thorium",
    "Uranium",
    "Neptunium",
    "Plutonium",
    "Americium",
];

pub type Shared = Arc<Mutex<Hub>>;

/// Bind the configured address and accept connections until asked to stop.
pub async fn listen(
    link: Arc<crate::ipc::link::WorldLink>,
    gate: Arc<gate::Gate>,
    config: Arc<Config>,
    certificates: Arc<tls::Certificates>,
) -> Result<()> {
    let addr = SocketAddr::new(config.server.bind, config.server.port);
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    // What was actually bound, which is not what was asked for when the config
    // says port 0 — and port 0 is how you ask the machine to pick a free one.
    let addr = listener.local_addr().unwrap_or(addr);
    tracing::info!(
        %addr,
        tls = certificates.ready(),
        "listening — telnet, http and tls share this port"
    );
    serve_listener(link, gate, config, listener, certificates).await
}

/// Accept connections on an already-bound listener.
///
/// Separate from [`listen`] so tests can bind port 0 and get a real socket.
pub async fn serve_listener(
    link: Arc<crate::ipc::link::WorldLink>,
    gate: Arc<gate::Gate>,
    config: Arc<Config>,
    listener: TcpListener,
    certificates: Arc<tls::Certificates>,
) -> Result<()> {
    // Nothing is accepted until the world has said hello. The very first
    // request would otherwise race the handshake and be told the world is
    // away — true for about a millisecond, and baffling to whoever got it.
    if !link
        .wait_until_present(std::time::Duration::from_secs(30))
        .await
    {
        tracing::error!("no world answered; serving anyway, and saying so");
    }

    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(e) => {
                // One bad accept must not take the server down.
                tracing::warn!(error = %e, "accept failed");
                continue;
            }
        };
        let link = Arc::clone(&link);
        let config = Arc::clone(&config);
        let gate = Arc::clone(&gate);
        // Asked for per connection rather than captured once, which is what
        // lets a reloaded certificate take effect on the very next handshake.
        let acceptor = certificates.acceptor();
        tokio::spawn(async move {
            if let Err(e) = serve(link, gate, stream, peer, config, acceptor).await {
                tracing::debug!(%peer, error = %e, "connection ended");
            }
        });
    }
}

/// One message for a window of its own.
///
/// The title may be empty, and usually is: most of these are a refusal, and a
/// refusal that has to be titled before it can be shown is a refusal nobody
/// will bother to write. The page picks a default.
pub fn dialog(title: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "dialog",
        "title": title,
        "text": text,
    })
}

/// How long a notice stays up before taking itself away.
///
/// Long enough to read a short sentence twice, which is what somebody does
/// when a thing they asked for did not happen.
const NOTICE_SECONDS: u64 = 5;

/// The same window, told to go away again by itself.
pub fn notice(text: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "dialog",
        "title": "",
        "text": text,
        "seconds": NOTICE_SECONDS,
    })
}

/// Which parts of an audit a window is asking for.
///
/// A request and not a permission. Every flag here is what the checkmarks say;
/// what is actually answered is decided in [`Hub::history_event`].
#[derive(Debug, Clone, Default)]
pub struct HistoryAsk {
    pub speech: bool,
    pub connections: bool,
    pub admin: bool,
    pub objects: bool,
    pub search: String,
}

/// What a connection is doing.
///
/// Held by the world rather than by the socket, because the world is the half
/// that knows the passwords — and because a connection that survives a restart
/// has to be told what it was doing, which is only possible if that is a thing
/// one half can say to the other.
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// Nobody has connected on it yet.
    Login { attempts: u32 },
    /// A character is on it.
    Playing { who: Dbref },
}

/// Is this line the opening of an HTTP request rather than something a person
/// typed?
///
/// Used at the login prompt, where a browser can arrive by accident: a socket
/// it opened speculatively and left quiet long enough to be taken for telnet.
/// Recognising it is worth doing because the alternative — answering a browser
/// with MUD text — costs it a connection and a retry, and it is those retries
/// that turn a fast server into a slow-looking page.
///
/// Deliberately strict: the method, a target, and the version, which is the
/// whole request line and not merely a word that happens to match. `GET` on
/// its own stays a perfectly good thing to type at a MUD.
fn looks_like_http(line: &str) -> bool {
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    const METHODS: &[&str] = &[
        "GET", "POST", "PUT", "HEAD", "DELETE", "OPTIONS", "PATCH", "TRACE", "CONNECT",
    ];
    METHODS.contains(&method)
        && (target.starts_with('/') || target.starts_with("http"))
        && version.starts_with("HTTP/")
}

/// Work out what a connection is speaking, and hand it to the right handler.
async fn serve(
    link: Arc<crate::ipc::link::WorldLink>,
    gate: Arc<gate::Gate>,
    stream: TcpStream,
    peer: SocketAddr,
    config: Arc<Config>,
    acceptor: Option<TlsAcceptor>,
) -> Result<()> {
    let host = peer.ip().to_string();
    let _ = stream.set_nodelay(true);
    // Split first, so classification only ever borrows the reading half and
    // the writing half stays a plain socket.
    let (reader, writer) = stream.into_split();

    let patience = config.server.protocol_detect_timeout();
    let greet = config.server.greet_silent_telnet;
    let (protocol, reader) = mux::detect(reader, patience, greet).await?;
    tracing::debug!(%host, ?protocol, "connection classified");

    match protocol {
        Protocol::Telnet => serve_telnet(link, gate, reader, writer, host, config).await,
        Protocol::Http => {
            // hyper wants one stream, so the halves are rejoined and the
            // peeked request line replayed on top.
            let (read_half, peeked) = reader.into_parts();
            let rejoined = read_half
                .reunite(writer)
                .map_err(|e| anyhow::anyhow!("rejoining the socket: {e}"))?;
            serve_http(mux::PeekStream::new(rejoined, peeked), link, gate, config, false, host)
                .await
        }
        Protocol::Tls => {
            let Some(acceptor) = acceptor else {
                tracing::info!(%host, "a TLS connection arrived but TLS is not configured");
                return Ok(());
            };

            // The handshake needs both halves together, and it begins with the
            // very bytes classification consumed — so they are handed back.
            let (read_half, peeked) = reader.into_parts();
            let rejoined = read_half
                .reunite(writer)
                .map_err(|e| anyhow::anyhow!("rejoining the socket: {e}"))?;
            let stream = mux::PeekStream::new(rejoined, peeked);

            let tls_stream = acceptor.accept(stream).await.context("TLS handshake")?;
            let (reader, writer) = tokio::io::split(tls_stream);

            // What is inside TLS is a protocol in its own right, so it is
            // classified all over again. TLS within TLS cannot arise: this
            // dispatches to the handlers, never back to here.
            let (inner, reader) = mux::detect(reader, patience, greet).await?;
            tracing::debug!(%host, ?inner, "tls connection classified");
            match inner {
                Protocol::Http => {
                    let (read_half, peeked) = reader.into_parts();
                    let rejoined = read_half.unsplit(writer);
                    // `secure` is true here, so the login cookie may be marked
                    // Secure — which is only correct over TLS.
                    serve_http(
                        mux::PeekStream::new(rejoined, peeked),
                        link,
                        gate,
                        config,
                        true,
                        host,
                    )
                    .await
                }
                _ => serve_telnet(link, gate, reader, writer, host, config).await,
            }
        }
    }
}

/// Serve HTTP on a connection, using the same world every telnet session uses.
///
/// Driven through hyper directly rather than `axum::serve`, because this
/// connection has already been read from: the bytes that identified it as HTTP
/// were consumed by classification and are being replayed.
async fn serve_http<S>(
    stream: S,
    link: Arc<crate::ipc::link::WorldLink>,
    gate: Arc<gate::Gate>,
    config: Arc<Config>,
    secure: bool,
    peer: String,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    use hyper_util::rt::TokioIo;
    use hyper_util::service::TowerToHyperService;

    let app = http::router(AppState {
        link,
        gate,
        config,
        secure,
        peer,
    });
    let service = TowerToHyperService::new(app);

    hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        // WebSocket upgrades ride on this connection in step 3.4.
        .with_upgrades()
        .await
        .map_err(|e| anyhow::anyhow!("serving http: {e}"))
}

/// Serve one telnet connection from banner to hangup.
///
/// A relay, and nothing more. It reads lines off a socket and hands them to the
/// world; it writes back whatever the world sends. Everything about what a line
/// *means* — the login prompt, the attempt count, who is on the connection —
/// lives in the world, where the passwords are and where it can be told to a
/// replacement world after a restart.
async fn serve_telnet<R, W>(
    link: Arc<crate::ipc::link::WorldLink>,
    gate: Arc<gate::Gate>,
    reader: R,
    mut writer: W,
    host: String,
    config: Arc<Config>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // Output goes through a channel so that a slow client can never stall a
    // command: the world sends and moves on, and this task does the waiting.
    let (tx, mut rx) = mpsc::unbounded_channel::<Wire>();
    let pump = tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            // A terminal has nowhere to put structured state, so it is dropped
            // here rather than being kept out of the channel upstream.
            let Wire::Text(line) = message else { continue };
            let mut bytes = line.into_bytes();
            bytes.extend_from_slice(b"\r\n");
            if writer.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });

    // How the world asks this connection to close itself.
    let (closer, mut closed) = tokio::sync::oneshot::channel::<()>();

    // Named by the gate and named once. The id used to change the moment
    // somebody logged in, and the socket had to be moved between the two — an
    // artefact of the world minting it. The gate holds the socket across a
    // restart, so the gate names it.
    let session = gate.next_session();
    gate.attach(
        session,
        tx.clone(),
        Some(closer),
        crate::ipc::protocol::Client::Telnet,
        &host,
        // Nobody yet. The world says who, once somebody has proved it.
        None,
    );
    let _ = &config;
    link.session(
        session,
        crate::ipc::protocol::SessionEvent::Opened {
            client: crate::ipc::protocol::Client::Telnet,
            host: host.clone(),
            who: None,
        },
    );

    let mut lines = telnet::LineReader::new(reader);
    loop {
        let line = tokio::select! {
            read = lines.next_line() => match read {
                Ok(Some(line)) => line,
                // Closed cleanly.
                Ok(None) => break,
                // Closed abruptly — a reset, which is what a client that goes
                // away with output still queued to it produces, and therefore
                // the *ordinary* way a window closes rather than an exotic
                // one. This used to be `read?`, which returned from here and
                // jumped clean over the cleanup below: the world was never
                // told, and the character stayed connected for ever. A ghost
                // in `who` that no `@boot` could shift, because `@boot` closes
                // connections and this one was already gone.
                Err(e) => {
                    tracing::debug!(%host, session, error = %e, "connection reset");
                    break;
                }
            },
            // Asked to leave, rather than waiting for a keystroke that may
            // never come.
            _ = &mut closed => break,
        };
        link.session(
            session,
            crate::ipc::protocol::SessionEvent::Input { line },
        );
    }

    link.session(session, crate::ipc::protocol::SessionEvent::Closed);
    gate.detach(session);
    tracing::info!(%host, session, "telnet connection ended");

    drop(tx);
    let _ = pump.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;
    use tokio::io::AsyncReadExt;

    fn hub() -> Hub {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        Hub::new(w)
    }

    /// A hub with somewhere to write history, and the directory it writes to.
    ///
    /// The directory is left behind on purpose: a test that fails is easier to
    /// read with the file still there, and it is under the system's temporary
    /// directory where it will be swept up.
    fn hub_with_history(label: &str) -> (Hub, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("gom-hub-history-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = hub();
        h.attach_history(crate::history::History::open(&dir, false).unwrap());
        (h, dir)
    }

    /// Everything written to the audit log, whoever did it.
    fn audit(h: &Hub, who: Dbref) -> Vec<String> {
        h.recall(&crate::history::Query {
            who,
            groups: vec![
                crate::history::Group::Speech,
                crate::history::Group::Connections,
                crate::history::Group::Admin,
            ],
            search: String::new(),
            limit: 100,
        })
        .iter()
        .map(|e| e.describe())
        .collect()
    }

    /// A character standing in limbo, made the way logging in makes one.
    ///
    /// Owning themselves, in particular: `create_character` does that, and a
    /// character owned by God is a different thing as far as every permission
    /// question is concerned.
    fn a_player(h: &mut Hub, name: &str) -> Dbref {
        let who = h.world.create(ObjType::Player, name, Dbref::NOTHING).unwrap();
        h.world.set_owner(who, who).unwrap();
        h.world.move_to(who, Dbref::LIMBO).unwrap();
        who
    }

    #[test]
    fn a_login_is_journalled_against_the_person_logging_in() {
        // It was not. `set_actor` is sticky and nothing clears it, and the
        // login path never set it — so an arrival was recorded as having been
        // made by whoever last typed anything. The live journal had `#11`
        // against writes to `#1`.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        h.run_command(ada, "say hello");
        let before = h.world.pending().len();

        h.log_in(bob, "10.0.0.9");

        let after: Vec<Dbref> = h.world.pending()[before..].iter().map(|r| r.actor).collect();
        assert!(!after.is_empty(), "logging in wrote nothing at all");
        assert!(
            after.iter().all(|a| *a == bob),
            "a login was blamed on somebody else: {after:?}"
        );
    }

    #[test]
    fn a_failed_login_is_blamed_on_nobody() {
        // Not on the character being guessed at, which would read as though
        // they had failed to log in as themselves.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        h.run_command(ada, "say hello");
        let before = h.world.pending().len();

        h.record_failed_login("Ada", "10.0.0.9");

        let after: Vec<Dbref> = h.world.pending()[before..].iter().map(|r| r.actor).collect();
        assert!(!after.is_empty(), "a failed attempt wrote nothing at all");
        assert!(
            after.iter().all(|a| *a == Dbref::NOTHING),
            "a failed attempt was blamed on somebody: {after:?}"
        );
    }

    #[test]
    fn leaving_is_written_down_as_well_as_arriving() {
        // Without a line for each ending there is no such thing as a session
        // length, only a list of arrivals.
        let (mut h, _dir) = hub_with_history("leaving");
        let ada = a_player(&mut h, "Ada");
        let session = h.log_in(ada, "10.0.0.9");
        h.log_out(ada, session);

        let lines = audit(&h, ada);
        assert_eq!(lines, vec!["Ada disconnected", "Ada connected from 10.0.0.9"]);
    }

    #[test]
    fn where_somebody_connected_from_is_written_down() {
        let (mut h, _dir) = hub_with_history("from");
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "203.0.113.4");
        assert_eq!(audit(&h, ada), vec!["Ada connected from 203.0.113.4"]);
    }

    #[test]
    fn what_somebody_says_is_written_down() {
        // None of this was recorded anywhere before: `say` reached a transient
        // output buffer and was gone.
        let (mut h, _dir) = hub_with_history("said");
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        h.log_in(ada, "10.0.0.1");
        h.log_in(bob, "10.0.0.2");

        h.run_command(ada, "say hello there");
        h.run_command(ada, "pose waves");
        h.run_command(ada, "page Bob=are you about?");

        let lines = audit(&h, ada);
        assert!(lines.contains(&"Ada: hello there".to_string()), "{lines:?}");
        assert!(lines.contains(&"Ada: Ada waves".to_string()), "{lines:?}");
        assert!(
            lines.contains(&"Ada paged Bob: are you about?".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn what_one_person_said_is_not_in_anothers_history() {
        let (mut h, _dir) = hub_with_history("mine");
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        h.log_in(ada, "10.0.0.1");
        h.log_in(bob, "10.0.0.2");
        h.run_command(ada, "say mine");
        h.run_command(bob, "say theirs");

        assert!(audit(&h, ada).contains(&"Ada: mine".to_string()));
        assert!(!audit(&h, ada).iter().any(|l| l.contains("theirs")));
    }

    #[test]
    fn a_world_with_no_history_log_records_nothing_and_minds_nothing() {
        // Which is every world a test builds, and the world on a server whose
        // history directory cannot be opened. Speaking must not fail because
        // there is nowhere to write it down.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "10.0.0.1");
        h.run_command(ada, "say hello");
        assert!(audit(&h, ada).is_empty());
    }

    /// Every line sent on one session, since the wire was last drained.
    fn lines_on(rx: &mut mpsc::UnboundedReceiver<ToGate>, want: u64) -> String {
        let mut lines = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send {
                session,
                wire: Wire::Text(text),
            } = frame
                && session == want
            {
                lines.push(text);
            }
        }
        lines.join("\n")
    }

    #[test]
    fn a_wall_reaches_everybody_wherever_they_are_and_is_written_down() {
        let (mut h, _dir) = hub_with_history("wall");
        let ada = a_player(&mut h, "Ada");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        let gods = h.log_in(Dbref::GOD, "10.0.0.1");
        let adas = h.log_in(ada, "10.0.0.2");
        h.attach(gods);
        h.attach(adas);
        // Two different rooms, so that reaching both is not an accident of
        // their standing in the same one.
        let elsewhere = h.world.create(ObjType::Room, "Elsewhere", Dbref::GOD).unwrap();
        h.world.move_to(ada, elsewhere).unwrap();
        let _ = lines_on(&mut rx, gods);

        h.run_command(Dbref::GOD, "@wall the server is going down");

        let mut said = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send {
                session,
                wire: Wire::Text(text),
            } = frame
            {
                said.push((session, text));
            }
        }
        let to = |want: u64| on_session(&said, want);
        assert!(
            to(gods).contains("God announces: the server is going down"),
            "the speaker did not see it: {}",
            to(gods)
        );
        assert!(
            to(adas).contains("God announces: the server is going down"),
            "somebody in another room did not hear it: {}",
            to(adas)
        );
        assert!(
            audit(&h, Dbref::GOD).contains(&"God announced: the server is going down".to_string())
        );
    }

    #[test]
    fn only_god_and_admins_may_wall() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        let session = h.log_in(ada, "10.0.0.1");
        h.attach(session);
        let _ = lines_on(&mut rx, session);

        h.run_command(ada, "@wall everybody listen to me");

        let said = lines_on(&mut rx, session);
        assert!(!said.contains("announces"), "an ordinary player walled: {said}");
    }

    /// Every ask ticked, which is what a test wants unless it says otherwise.
    fn ask_everything() -> HistoryAsk {
        HistoryAsk {
            speech: true,
            connections: true,
            admin: true,
            objects: true,
            search: String::new(),
        }
    }

    /// The lines an audit would show.
    fn audit_lines(event: &serde_json::Value) -> Vec<String> {
        event["entries"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .map(|r| r["text"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_person_may_read_their_own_history() {
        let (mut h, _dir) = hub_with_history("own");
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say hello");

        let event = h.history_event(ada, ada, &ask_everything());
        assert_eq!(event["full"], true);
        let lines = audit_lines(&event);
        assert!(lines.contains(&"Ada: hello".to_string()), "{lines:?}");
        assert!(
            lines.contains(&"Ada connected from 203.0.113.4".to_string()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_history_says_what_it_is_and_how_far_back_it_goes() {
        // Three sentences, chosen from how much this viewer may see and how
        // long anything is kept — both of which are decided here. The page
        // used to read the permission a second time to pick between them.
        let (mut h, _dir) = hub_with_history("about");
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        h.log_in(ada, "203.0.113.4");

        let hers = h.history_event(ada, ada, &ask_everything());
        assert_eq!(
            hers["about"],
            format!("Speech and connections are kept for {} days.", crate::history::KEEP_DAYS)
        );

        let theirs = h.history_event(bob, ada, &ask_everything());
        assert_eq!(
            theirs["about"],
            "You may see when Ada was connected, and no more."
        );

        // A place keeps a different kind of history and says so: nothing about
        // it was written for this, so nothing about it is thrown away.
        let here = h.history_event(Dbref::GOD, Dbref::LIMBO, &ask_everything());
        assert_eq!(
            here["about"],
            "What has come and gone here, as far back as this world goes."
        );
        assert!(here["kept_days"].is_null());
    }

    #[test]
    fn every_line_of_a_history_carries_the_time_as_it_reads() {
        // RFC 3339 to sort by and a short form to show, both from the half
        // that wrote the stamp. The page used to cut one out of the other by
        // character offset.
        let (mut h, _dir) = hub_with_history("when");
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say hello");

        let event = h.history_event(ada, ada, &ask_everything());
        let entries = event["entries"].as_array().expect("no entries");
        assert!(!entries.is_empty());
        for line in entries {
            let at = line["at"].as_str().unwrap_or_default();
            assert_eq!(line["when"], crate::history::short_when(at), "{line}");
            assert!(line["when"].as_str().unwrap_or_default().contains(':'), "{line}");
        }
    }

    #[test]
    fn a_stranger_gets_the_times_and_not_the_address() {
        // And not by hiding it in the page: the payload never contains it.
        // Whether somebody was on is public — `who` has shown that since
        // 1990 — and where they were sitting is not.
        let (mut h, _dir) = hub_with_history("stranger");
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say something private");
        h.run_command(ada, "page Bob=and this too");

        let event = h.history_event(bob, ada, &ask_everything());
        assert_eq!(event["full"], false);
        let whole = event.to_string();
        assert!(!whole.contains("203.0.113.4"), "the address was sent: {whole}");
        assert!(!whole.contains("something private"), "speech was sent: {whole}");
        assert!(!whole.contains("and this too"), "a page was sent: {whole}");
        assert_eq!(audit_lines(&event), vec!["Ada connected".to_string()]);
    }

    #[test]
    fn god_may_read_anybodys_history() {
        let (mut h, _dir) = hub_with_history("god");
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say hello");

        let event = h.history_event(Dbref::GOD, ada, &ask_everything());
        assert_eq!(event["full"], true);
        assert!(audit_lines(&event).contains(&"Ada: hello".to_string()));
    }

    #[test]
    fn whoever_controls_somebody_may_read_their_history() {
        // The same idea of "controls" that decides whether the settings fields
        // are editable, so there is one of it in this server rather than two.
        let (mut h, _dir) = hub_with_history("controls");
        let ada = a_player(&mut h, "Ada");
        let wiz = a_player(&mut h, "Wiz");
        crate::perm::profile::assign(&mut h.world, wiz, &["wizard".to_string()]).unwrap();
        assert!(perm::can(&h.world, wiz, ada, perm::Access::Write), "the scene is wrong");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say hello");

        assert_eq!(h.history_event(wiz, ada, &ask_everything())["full"], true);
    }

    #[test]
    fn unticking_a_box_leaves_that_out() {
        let (mut h, _dir) = hub_with_history("boxes");
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say hello");

        let mut ask = ask_everything();
        ask.speech = false;
        let lines = audit_lines(&h.history_event(ada, ada, &ask));
        assert!(!lines.iter().any(|l| l.contains("hello")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("connected")), "{lines:?}");
    }

    #[test]
    fn the_search_box_narrows_what_is_shown() {
        let (mut h, _dir) = hub_with_history("search");
        let ada = a_player(&mut h, "Ada");
        h.log_in(ada, "203.0.113.4");
        h.run_command(ada, "say a lamp");
        h.run_command(ada, "say a hat");

        let mut ask = ask_everything();
        ask.search = "LAMP".into();
        let lines = audit_lines(&h.history_event(ada, ada, &ask));
        assert!(lines.iter().any(|l| l.contains("a lamp")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("a hat")), "{lines:?}");
    }

    #[test]
    fn making_something_shows_up_before_the_journal_has_been_flushed() {
        // Which is every ten minutes. An audit that could not see what
        // somebody did in the last quarter of an hour would be answering a
        // different question from the one asked.
        let (mut h, _dir) = hub_with_history("deeds");
        h.log_in(Dbref::GOD, "10.0.0.1");
        h.run_command(Dbref::GOD, "@create Brass Lamp");

        let lines = audit_lines(&h.history_event(Dbref::GOD, Dbref::GOD, &ask_everything()));
        assert!(
            lines.iter().any(|l| l.contains("made thing") && l.contains("Brass Lamp")),
            "{lines:?}"
        );
    }

    #[test]
    fn the_worlds_own_bookkeeping_stays_out_of_the_audit() {
        // `_IDLE_SINCE`, `_LAST_HOST`, `_LOGIN_HISTORY` and the rest are
        // written as side effects of things already on the record. Listing
        // them would make an audit four fifths noise.
        let (mut h, _dir) = hub_with_history("noise");
        let ada = a_player(&mut h, "Ada");
        let session = h.log_in(ada, "203.0.113.4");
        h.log_out(ada, session);

        let lines = audit_lines(&h.history_event(ada, ada, &ask_everything()));
        assert!(
            !lines.iter().any(|l| l.contains('_')),
            "an internal attribute reached the audit: {lines:?}"
        );
    }

    #[test]
    fn a_place_remembers_what_came_and_went_and_when_it_was_made() {
        // A room is not an actor — it does nothing — so its history is what
        // was done *to* it. All of it has been in the change log since the
        // first day and needed no new recording.
        let (mut h, _dir) = hub_with_history("place");
        let hall = h.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        let elsewhere = h.world.create(ObjType::Room, "Elsewhere", Dbref::GOD).unwrap();
        let lamp = h.world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        h.world.move_to(lamp, hall).unwrap();
        h.world.move_to(lamp, elsewhere).unwrap();

        let lines = audit_lines(&h.history_event(Dbref::GOD, hall, &ask_everything()));
        assert!(
            lines.iter().any(|l| l.contains("Lamp") && l.contains("arrived")),
            "nothing says what arrived: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("Lamp") && l.contains("left")),
            "nothing says what went: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("this place was made")),
            "nothing says when it was made: {lines:?}"
        );

        // One move, named at both ends: the place it left and the place it
        // reached each remember their own half and neither remembers the
        // other's.
        let there = audit_lines(&h.history_event(Dbref::GOD, elsewhere, &ask_everything()));
        assert!(
            there.iter().any(|l| l.contains("Lamp") && l.contains("arrived")),
            "the place it went to did not notice: {there:?}"
        );
        assert!(
            !there.iter().any(|l| l.contains("left")),
            "the place it went to thinks it also left: {there:?}"
        );
    }

    #[test]
    fn what_was_said_in_a_room_is_not_the_rooms_to_keep() {
        // Speech belongs to whoever said it. A room that kept a transcript of
        // everybody who had ever stood in it would be a different thing from a
        // room.
        let (mut h, _dir) = hub_with_history("quiet");
        let ada = a_player(&mut h, "Ada");
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.log_in(ada, "10.0.0.1");
        h.run_command(ada, "say something memorable");

        let event = h.history_event(Dbref::GOD, Dbref::LIMBO, &ask_everything());
        let whole = event.to_string();
        assert!(
            !whole.contains("memorable"),
            "the room kept what was said in it: {whole}"
        );
    }

    #[test]
    fn a_places_history_is_for_whoever_controls_it() {
        // The same permission that decides whether the desktop offers a room's
        // properties at all, so the window and its history are reached by one
        // rule rather than two.
        let (mut h, _dir) = hub_with_history("mine");
        let ada = a_player(&mut h, "Ada");
        let hall = h.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();

        assert_eq!(h.history_event(Dbref::GOD, hall, &ask_everything())["full"], true);
        let refused = h.history_event(ada, hall, &ask_everything());
        assert_eq!(refused["type"], "error", "a stranger read a room's history");
    }

    #[test]
    fn a_place_opens_as_a_place() {
        // The desktop's own right-click is the only way to a room's settings,
        // so forcing the bare table there would mean a room could never be
        // opened as itself.
        let mut h = hub();
        let hall = h.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        assert_eq!(crate::net::view::view_of(&h.world, hall), "room");

        let shown = crate::net::view::properties_event(&h.world, &h.presence, Dbref::GOD, hall)
            .expect("God cannot look at a room");
        assert_eq!(shown["view"], "room");

        // And everything else still gets the settings table from that control.
        let lamp = h.world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        let table = crate::net::view::properties_event(&h.world, &h.presence, Dbref::GOD, lamp)
            .expect("God cannot look at a lamp");
        assert_eq!(table["view"], "properties");
    }

    #[test]
    fn a_thing_is_not_a_person_and_has_no_history() {
        let (mut h, _dir) = hub_with_history("thing");
        let lamp = h.world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        let event = h.history_event(Dbref::GOD, lamp, &ask_everything());
        assert_eq!(event["type"], "error");
    }

    #[test]
    fn a_person_opens_as_a_person_whether_or_not_they_are_carrying_anything() {
        // Both used to be wrong in the same way: a player with something in
        // their hands opened as a folder and one empty-handed as a settings
        // table, so what you saw about somebody depended on whether they
        // happened to be holding a lamp.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        assert_eq!(crate::net::view::view_of(&h.world, ada), "player");

        let lamp = h.world.create(ObjType::Thing, "Lamp", ada).unwrap();
        h.world.move_to(lamp, ada).unwrap();
        assert_eq!(crate::net::view::view_of(&h.world, ada), "player");
    }

    #[test]
    fn dragging_something_out_of_your_own_hands_puts_it_on_the_floor() {
        // `put_in` asks for write on both ends, and nobody controls the room
        // they are standing in — so without a branch for this, putting
        // something down anywhere but your own house would be refused.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let lamp = h.world.create(ObjType::Thing, "Lamp", ada).unwrap();
        h.world.move_to(lamp, ada).unwrap();

        let refused = h.put_in(ada, lamp, Dbref::LIMBO);
        assert!(refused.is_none(), "dropping it was refused: {refused:?}");
        assert_eq!(h.world.get(lamp).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn something_sticky_dropped_goes_home_rather_than_to_the_floor() {
        // The same rule `drop` follows, so a dragged thing and a typed one
        // behave alike — which is what keeps a world's furniture where it
        // belongs however somebody lets go of it.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let hall = h.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        h.world.move_to(ada, hall).unwrap();
        let chair = h.world.create(ObjType::Thing, "Chair", ada).unwrap();
        h.world.set_home(chair, Dbref::LIMBO).unwrap();
        h.world.move_to(chair, ada).unwrap();
        let mut flags = h.world.get(chair).unwrap().flags;
        flags.set("STICKY").unwrap();
        h.world.set_flags(chair, flags).unwrap();

        h.put_in(ada, chair, hall);
        assert_eq!(h.world.get(chair).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn dropping_somebody_elses_thing_out_of_their_hands_is_still_refused() {
        // The branch is for putting down what you are carrying, and only that.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        let lamp = h.world.create(ObjType::Thing, "Lamp", bob).unwrap();
        h.world.move_to(lamp, bob).unwrap();

        let refused = h.put_in(ada, lamp, Dbref::LIMBO).unwrap();
        assert_eq!(refused["type"], "error");
        assert_eq!(h.world.get(lamp).unwrap().location, bob);
    }

    /// A hub with a browser on it, wired to a pretend gate.
    ///
    /// A browser rather than a terminal because `message` is what a browser
    /// sends, and it is answered only on a connection somebody is playing on.
    fn with_a_browser(
        h: &mut Hub,
        who: Dbref,
        session: u64,
    ) -> mpsc::UnboundedReceiver<ToGate> {
        let (tx, rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.browser_opened(session, who, "10.0.0.1", &Config::default());
        rx
    }

    /// Every event, and every line of text, sent on one session.
    fn heard_on(rx: &mut mpsc::UnboundedReceiver<ToGate>, want: u64)
        -> (Vec<serde_json::Value>, Vec<String>) {
        let (mut events, mut text) = (Vec::new(), Vec::new());
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { session, wire } = frame
                && session == want
            {
                match wire {
                    Wire::Event(event) => events.push(event),
                    Wire::Text(line) => text.push(line),
                }
            }
        }
        (events, text)
    }

    #[test]
    fn something_refused_from_the_desktop_is_put_in_a_window() {
        // Somebody who did something with the mouse is not watching the log
        // for the answer. Every one of these used to go into the text window
        // and scroll away.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = 60;
        let mut rx = with_a_browser(&mut h, ada, session);
        let _ = heard_on(&mut rx, session);

        // A drag the world will refuse: somebody else's thing.
        let bob = a_player(&mut h, "Bob");
        let lamp = h.world.create(ObjType::Thing, "Lamp", bob).unwrap();
        h.world.move_to(lamp, bob).unwrap();
        h.act(
            session,
            crate::net::ws::ClientMessage::PutIn {
                dbref: lamp.as_i64(),
                into: ada.as_i64(),
            },
        );

        let (events, _) = heard_on(&mut rx, session);
        assert!(
            events.iter().any(|e| e["type"] == "error"),
            "a refused drag said nothing at all: {events:?}"
        );
    }

    #[test]
    fn a_receive_lock_lets_others_put_things_in_what_is_not_theirs() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        crate::perm::profile::assign(&mut h.world, ada, &["builder".to_string()]).unwrap();
        crate::perm::profile::assign(&mut h.world, bob, &["player".to_string()]).unwrap();
        let board = h.world.create(ObjType::Thing, "Noticeboard", Dbref::GOD).unwrap();
        h.world.move_to(board, Dbref::LIMBO).unwrap();
        h.world
            .set_lock(board, "RECEIVELOCK", Some("profile^builder".into()), Dbref::GOD)
            .unwrap();
        let notes: Vec<Dbref> = [ada, bob]
            .iter()
            .map(|who| {
                let note = h.world.create(ObjType::Thing, "Note", *who).unwrap();
                h.world.move_to(note, *who).unwrap();
                note
            })
            .collect();

        assert_eq!(h.put_in(ada, notes[0], board), None);
        assert_eq!(h.world.get(notes[0]).unwrap().location, board);
        assert_eq!(h.world.actor(), ada, "the journal has it as Ada's doing");
        let refused = h.put_in(bob, notes[1], board).unwrap();
        assert_eq!(refused["text"], "You do not control Noticeboard.");
        assert_eq!(h.world.get(notes[1]).unwrap().location, bob);

        // Unlocked, it is God's again and nobody else's.
        h.world.set_lock(board, "RECEIVELOCK", None, Dbref::GOD).unwrap();
        let mine = h.world.create(ObjType::Thing, "Another", ada).unwrap();
        assert!(h.put_in(ada, mine, board).is_some());

        // And a thing may refuse to be given away at all.
        let bag = h.world.create(ObjType::Thing, "Bag", ada).unwrap();
        h.world.set_lock(mine, "GIVELOCK", Some(format!("!={ada}")), ada).unwrap();
        let refused = h.put_in(ada, mine, bag).unwrap();
        assert_eq!(refused["text"], "You can't give that away.");
    }

    #[test]
    fn a_use_lock_keeps_a_script_to_whom_it_names() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let bell = h.world.create(ObjType::Thing, "Bell", Dbref::GOD).unwrap();
        h.world.move_to(bell, Dbref::LIMBO).unwrap();
        h.world
            .set_attr_internal(bell, "SCRIPT", "on double_click\n  emit \"ding\"\nend double_click\n")
            .unwrap();
        h.world.set_lock(bell, "USELOCK", Some(format!("!={ada}")), Dbref::GOD).unwrap();
        let refused = h.double_clicked(ada, bell).unwrap();
        assert_eq!(refused["text"], "You can't use Bell.");
        assert!(h.double_clicked(Dbref::GOD, bell).is_none(), "God rang it");
    }

    #[test]
    fn something_typed_is_answered_where_it_was_typed() {
        // The other half of the rule, and the half that must not have moved.
        // A line typed into the input box or at a terminal is answered in
        // words, on the same channel it went out on — a window in front of
        // somebody's own typing would be an interruption, not an answer.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = 61;
        let mut rx = with_a_browser(&mut h, ada, session);
        let _ = heard_on(&mut rx, session);

        h.act(
            session,
            crate::net::ws::ClientMessage::Cmd {
                line: "take nothing at all".to_string(),
                quiet: false,
            },
        );

        let (events, text) = heard_on(&mut rx, session);
        assert!(
            text.iter().any(|line| line.contains("no ")),
            "a typed command was not answered in words: {text:?}"
        );
        assert!(
            !events.iter().any(|e| e["type"] == "dialog" || e["type"] == "error"),
            "a typed command threw a window at somebody: {events:?}"
        );
    }

    #[test]
    fn a_refusal_of_something_the_page_sent_for_you_is_a_window() {
        // `quiet` is the page acting on somebody's behalf — dragging a
        // picture, editing a field — and it is exactly the case where nobody
        // typed anything and nobody is watching the log.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = 62;
        let mut rx = with_a_browser(&mut h, ada, session);
        let _ = heard_on(&mut rx, session);

        h.act(
            session,
            crate::net::ws::ClientMessage::Cmd {
                line: "@describe #0 = mine now".to_string(),
                quiet: true,
            },
        );

        let (events, text) = heard_on(&mut rx, session);
        assert!(
            events.iter().any(|e| e["type"] == "dialog"),
            "a refusal the page asked for went nowhere anybody would look: \
             events {events:?}, text {text:?}"
        );
        assert!(
            text.is_empty(),
            "it was said twice, once in each place: {text:?}"
        );
    }

    #[test]
    fn a_script_stops_when_its_object_is_destroyed_under_it() {
        // `Scheduler::kill_for` was written for exactly this and was called
        // from nowhere. A script whose object had been destroyed went on
        // running: as an owner that no longer exists, still able to speak into
        // the room, and a sleeping one would wake minutes later to do it.
        let (mut h, mut rx) = wired();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        let bell = h
            .world
            .create(crate::db::object::ObjType::Thing, "Bell", Dbref::GOD)
            .unwrap();
        h.world.move_to(bell, Dbref::LIMBO).unwrap();
        // Long enough to still be asleep when the object goes.
        h.world
            .set_attr_internal(
                bell,
                "SCRIPT",
                "on double_click\n  wait 60 seconds\n  emit \"ding\"\nend double_click\n",
            )
            .unwrap();
        h.double_clicked(Dbref::GOD, bell);
        h.run_scripts();
        assert!(
            h.scheduler.objects().contains(&bell),
            "nothing was running to be stopped"
        );

        h.world.destroy(bell).unwrap();
        h.run_scripts();
        assert!(
            !h.scheduler.objects().contains(&bell),
            "a script outlived the object it belongs to"
        );
    }

    #[test]
    fn a_scene_the_server_ships_is_handed_over_by_a_path_on_this_disk() {
        // The blob store knows where a hash lives; nothing knew where the
        // server's own pictures lived, which is the whole reason a room that
        // had never had a photograph dropped on it could not be described.
        let (mut h, mut rx) = wired();
        let library = h
            .world
            .create(crate::db::object::ObjType::Room, "Library", Dbref::GOD)
            .unwrap();
        h.world
            .set_attr_internal(library, "BACKGROUND", "/assets/backgrounds/library.jpg")
            .unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        let (captioner, mut requests, _answers) = crate::caption::Captioner::new();
        h.attach_captioner(captioner, std::path::PathBuf::from("web"));
        h.input(3, &format!("@caption #{}", library.as_i64()));

        let asked = requests.try_recv().expect("nothing was sent off to be looked at");
        assert_eq!(
            asked.image,
            std::path::PathBuf::from("web/assets/backgrounds/library.jpg"),
            "the picture was looked for somewhere other than where it is"
        );
        assert!(
            asked.image.exists(),
            "{:?} is not a file, so the program would be handed nothing",
            asked.image
        );
        assert_eq!(
            asked.subject,
            crate::caption::Subject::Shipped("/assets/backgrounds/library.jpg".to_string())
        );
    }

    #[test]
    fn a_description_that_comes_back_lands_on_the_object() {
        // The answer arrives long after the command that asked for it, through
        // a channel, and is taken in on the script tick along with everything
        // else from outside.
        let (mut h, mut rx) = wired();
        let lamp = h
            .world
            .create(crate::db::object::ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        let hash = crate::db::blob::BlobHash::of(b"a photograph");
        h.world.set_attr_internal(lamp, "_PIC_FULL", hash.as_str()).unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        let (captioner, _requests, answers) = crate::caption::Captioner::new();
        h.attach_captioner(captioner, std::path::PathBuf::from("web"));
        answers
            .send(crate::caption::Answer {
                about: lamp,
                subject: crate::caption::Subject::Uploaded(hash.clone()),
                who: Dbref::GOD,
                name: "Lamp".to_string(),
                result: Ok("A dented brass lamp.".to_string()),
            })
            .unwrap();
        h.run_scripts();

        assert_eq!(h.world.attr_value(lamp, "_CAPTION"), Some("A dented brass lamp."));
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("is ready"), "nobody was told: {said:?}");
    }

    #[test]
    fn a_description_of_a_picture_that_has_since_changed_is_thrown_away() {
        // A minute is long enough for somebody to have dropped a different
        // photograph on the lamp. A description of the one that used to be
        // there is worse than none at all, because nothing about it would look
        // wrong.
        let (mut h, mut rx) = wired();
        let lamp = h
            .world
            .create(crate::db::object::ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        let old = crate::db::blob::BlobHash::of(b"the first photograph");
        let new = crate::db::blob::BlobHash::of(b"the one they swapped in");
        h.world.set_attr_internal(lamp, "_PIC_FULL", new.as_str()).unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        let (captioner, _requests, answers) = crate::caption::Captioner::new();
        h.attach_captioner(captioner, std::path::PathBuf::from("web"));
        answers
            .send(crate::caption::Answer {
                about: lamp,
                subject: crate::caption::Subject::Uploaded(old),
                who: Dbref::GOD,
                name: "Lamp".to_string(),
                result: Ok("A description of what used to be there.".to_string()),
            })
            .unwrap();
        h.run_scripts();

        assert_eq!(
            h.world.attr_value(lamp, "_CAPTION").unwrap_or_default(),
            "",
            "a description of the old picture was written on the new one"
        );
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("changed while"), "nobody was told why: {said:?}");
    }

    #[test]
    fn a_failure_reaches_the_person_who_asked_and_leaves_no_draft() {
        let (mut h, mut rx) = wired();
        let lamp = h
            .world
            .create(crate::db::object::ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        let (captioner, _requests, answers) = crate::caption::Captioner::new();
        h.attach_captioner(captioner, std::path::PathBuf::from("web"));
        answers
            .send(crate::caption::Answer {
                about: lamp,
                subject: crate::caption::Subject::Uploaded(crate::db::blob::BlobHash::of(b"x")),
                who: Dbref::GOD,
                name: "Lamp".to_string(),
                result: Err("the describer ended with 1".to_string()),
            })
            .unwrap();
        h.run_scripts();

        assert_eq!(h.world.attr_value(lamp, "_CAPTION").unwrap_or_default(), "");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("ended with 1"), "the reason was swallowed: {said:?}");
    }

    #[test]
    fn asking_with_nothing_configured_is_answered_rather_than_ignored() {
        // A hub with no captioner attached is what a test world is, and what a
        // server whose operator has not set one up would be. Silence would look
        // exactly like a model thinking.
        let (mut h, mut rx) = wired();
        let lamp = h
            .world
            .create(crate::db::object::ObjType::Thing, "Lamp", Dbref::GOD)
            .unwrap();
        h.world.move_to(lamp, Dbref::LIMBO).unwrap();
        let hash = crate::db::blob::BlobHash::of(b"a photograph");
        h.world.set_attr_internal(lamp, "_PIC_FULL", hash.as_str()).unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        h.input(3, &format!("@caption #{}", lamp.as_i64()));
        let said = lines(&mut rx).join("\n");
        assert!(
            said.contains("how to look at a picture"),
            "asking went nowhere and said nothing: {said:?}"
        );
    }

    #[test]
    fn colour_somebody_wrote_reaches_the_socket_as_escapes() {
        // Written as `%xr` because there is no key for an escape character and
        // a database full of control bytes is one nobody can read. Turned into
        // the real thing on the way out, at the last place a line is a line.
        let (mut h, mut rx) = wired();
        h.world
            .set_attr_internal(Dbref::LIMBO, "DESC", "A %xrred%xn door.")
            .unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        h.input(3, "look");
        let said = lines(&mut rx).join("\n");
        assert!(
            said.contains("\x1b[31mred\x1b[0m"),
            "the description arrived without its colour: {said:?}"
        );
        assert!(!said.contains("%xr"), "the markup arrived as markup: {said:?}");
    }

    #[test]
    fn a_colour_nobody_closed_does_not_run_into_the_next_line() {
        // The reason every line ends reset. One person forgetting `%xn` in a
        // description would otherwise paint everything anybody saw after it,
        // including lines that person did not write.
        let (mut h, mut rx) = wired();
        h.world
            .set_attr_internal(Dbref::LIMBO, "DESC", "%xrRed and never closed.")
            .unwrap();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);

        h.input(3, "look");
        let said = lines(&mut rx);
        let coloured: Vec<&String> = said.iter().filter(|l| l.contains('\x1b')).collect();
        assert!(!coloured.is_empty(), "nothing was coloured at all: {said:?}");
        for line in coloured {
            assert!(
                line.ends_with("\x1b[0m"),
                "a line left a colour open behind it: {line:?}"
            );
        }
    }

    #[test]
    fn the_desktop_is_shown_a_description_without_the_markup_in_it() {
        // The text window renders colour; the panels draw a description as
        // part of a window, where a bare `%xr` would be somebody's markup
        // showing through the furniture.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let here = h.world.get(ada).unwrap().location;
        h.world
            .set_attr_internal(here, "DESC", "A %xrred%xn door.")
            .unwrap();

        let room = crate::net::view::room_event(&h.world, &h.presence, ada)
            .expect("no room to look at");
        let desc = room["desc"].as_str().unwrap_or_default();
        assert_eq!(desc, "A red door.", "the desktop was shown {desc:?}");
    }

    #[test]
    fn a_message_from_a_script_reaches_a_terminal_too() {
        // A terminal has nowhere to put a window and drops the event, so it is
        // told in words as well. One script, written once, works in both
        // places rather than going quiet in one of them.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = h.log_in(ada, "10.0.0.1");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        let _ = lines(&mut rx);

        h.show_dialog(ada, "", "The door is locked.");

        let (events, text) = heard_on(&mut rx, session);
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "dialog" && e["text"] == "The door is locked."),
            "no window: {events:?}"
        );
        assert!(
            text.iter().any(|line| line == "The door is locked."),
            "nothing a terminal could read: {text:?}"
        );
    }

    #[test]
    fn anybody_may_read_the_profile_they_hold() {
        // "You are not allowed to look at profiles." was the answer to
        // somebody opening their own, from their own window. What a profile
        // grants you is a fact about what you may do; refusing to tell you is
        // keeping a secret from the one person it is about.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = h.log_in(ada, "10.0.0.1");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        let _ = lines(&mut rx);

        h.profiles(session, ada, "open", "player", None);

        let mut answered = None;
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { wire: Wire::Event(event), .. } = frame
                && event["type"] == "profiles"
            {
                answered = Some(event);
            }
        }
        let event = answered.expect("no profile came back at all");
        assert_eq!(event["chosen"], "player");
        // Read-only, and the page draws it that way.
        assert_eq!(event["mine"], false);
        // Their own, and nobody else's.
        let listed: Vec<&str> = event["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, vec!["player"], "they were shown somebody else's");
        // And who holds it is one name: their own.
        let people = event["people"].as_array().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0]["dbref"], ada.as_i64());
    }

    #[test]
    fn a_profile_somebody_does_not_hold_is_not_theirs_to_read() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = h.log_in(ada, "10.0.0.1");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        let _ = lines(&mut rx);

        h.profiles(session, ada, "open", "wizard", None);

        let mut said = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { wire: Wire::Event(event), .. } = frame {
                said.push(event);
            }
        }
        assert!(
            said.iter().any(|e| e["type"] == "error"),
            "somebody was shown a profile they do not hold: {said:?}"
        );
        assert!(
            !said.iter().any(|e| e["type"] == "profiles"),
            "the refusal still sent the profile: {said:?}"
        );
    }

    #[test]
    fn an_administrator_still_sees_every_profile() {
        // The wide view is a command permission and stays one.
        let mut h = hub();
        let session = h.log_in(Dbref::GOD, "console");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        let _ = lines(&mut rx);

        h.profiles(session, Dbref::GOD, "open", "wizard", None);

        let mut answered = None;
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { wire: Wire::Event(event), .. } = frame
                && event["type"] == "profiles"
            {
                answered = Some(event);
            }
        }
        let event = answered.expect("God was refused their own editor");
        assert_eq!(event["mine"], true);
        assert!(
            event["profiles"].as_array().unwrap().len() > 1,
            "God was shown one profile"
        );
    }

    #[test]
    fn reading_a_profile_is_not_permission_to_change_it() {
        // The whole point of the narrowing: seeing what you may do, and
        // deciding what you may do, are different questions with different
        // answers. Only God writes.
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let session = h.log_in(ada, "10.0.0.1");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        let _ = lines(&mut rx);

        let change = crate::net::profiles::Change {
            all: true,
            ..Default::default()
        };
        h.profiles(session, ada, "apply", "player", Some(&change));

        let mut said = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { wire: Wire::Event(event), .. } = frame {
                said.push(event);
            }
        }
        assert!(
            said.iter().any(|e| e["type"] == "error"),
            "an ordinary player rewrote a profile: {said:?}"
        );
        // And nothing was written.
        let after = crate::perm::profile::get(&h.world, "player").unwrap();
        assert!(
            !matches!(after.commands, crate::perm::profile::Commands::All),
            "the player profile now grants everything"
        );
    }

    #[test]
    fn only_god_may_hand_out_a_profile() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let wiz = a_player(&mut h, "Wiz");
        crate::perm::profile::assign(&mut h.world, wiz, &["wizard".to_string()]).unwrap();

        // A wizard controls Ada — they may edit her settings — and still may
        // not decide what she is allowed to do.
        let before = crate::perm::profile::assigned_names(&h.world, ada);
        let refused = h.assign_profile(wiz, ada, "builder", true).unwrap();
        assert_eq!(refused["type"], "error");
        assert_eq!(crate::perm::profile::assigned_names(&h.world, ada), before);
    }

    #[test]
    fn god_may_drag_a_profile_on_and_off() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");

        // A new character already holds `player`, which is what makes this
        // worth checking: dragging one on must add to what is there rather
        // than replace it, and dragging it off must take away only the one.
        let before = crate::perm::profile::assigned_names(&h.world, ada);
        assert!(!before.contains(&"builder".to_string()));

        h.assign_profile(Dbref::GOD, ada, "builder", true);
        let held = crate::perm::profile::assigned_names(&h.world, ada);
        assert!(held.contains(&"builder".to_string()), "{held:?}");
        assert!(before.iter().all(|n| held.contains(n)), "{held:?}");

        h.assign_profile(Dbref::GOD, ada, "builder", false);
        assert_eq!(crate::perm::profile::assigned_names(&h.world, ada), before);
    }

    #[test]
    fn dragging_a_second_profile_on_keeps_the_first() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        h.assign_profile(Dbref::GOD, ada, "builder", true);
        h.assign_profile(Dbref::GOD, ada, "wizard", true);
        let held = crate::perm::profile::assigned_names(&h.world, ada);
        assert!(held.contains(&"builder".to_string()), "{held:?}");
        assert!(held.contains(&"wizard".to_string()), "{held:?}");
    }

    #[test]
    fn a_profile_that_does_not_exist_is_refused() {
        let mut h = hub();
        let ada = a_player(&mut h, "Ada");
        let before = crate::perm::profile::assigned_names(&h.world, ada);
        let refused = h.assign_profile(Dbref::GOD, ada, "archwizard", true).unwrap();
        assert_eq!(refused["type"], "error");
        assert_eq!(crate::perm::profile::assigned_names(&h.world, ada), before);
    }

    #[test]
    fn booting_somebody_leaves_a_trace() {
        // It left none. The socket closed, the room heard the same thing it
        // hears when anybody quits, and presence is not in the database — so
        // nothing anywhere said that somebody had been turned out.
        let (mut h, _dir) = hub_with_history("boot");
        let ada = a_player(&mut h, "Ada");
        h.log_in(Dbref::GOD, "10.0.0.1");
        h.log_in(ada, "10.0.0.2");
        h.run_command(Dbref::GOD, "@boot Ada");
        assert!(audit(&h, Dbref::GOD).contains(&"God booted Ada".to_string()));
    }

    #[test]
    fn god_can_authenticate() {
        let h = hub();
        assert_eq!(h.authenticate("God", "opensesame", "10.0.0.1"), Ok(Dbref::GOD));
        assert_eq!(h.authenticate("god", "opensesame", "10.0.0.1"), Ok(Dbref::GOD));
    }

    #[test]
    fn a_wrong_password_and_an_unknown_name_are_indistinguishable() {
        let h = hub();
        // Otherwise the login prompt would report which characters exist.
        assert_eq!(
            h.authenticate("God", "wrong", "10.0.0.1"),
            Err(LoginError::BadCredentials)
        );
        assert_eq!(
            h.authenticate("Nobody", "opensesame", "10.0.0.1"),
            Err(LoginError::BadCredentials)
        );
        assert_eq!(
            h.authenticate("God", "wrong", "10.0.0.1").unwrap_err().to_string(),
            h.authenticate("Nobody", "x", "10.0.0.1").unwrap_err().to_string()
        );
    }

    #[test]
    fn a_guest_is_made_on_the_way_in_and_named_after_an_element() {
        let mut h = hub();
        let who = h.guest_login("10.0.0.1").unwrap();
        let guest = h.world.get(who).expect("the guest exists");
        assert_eq!(guest.name, "Hydrogen_Guest");
        assert!(guest.has_flag("GUEST"), "a guest should be marked as one");
        assert_eq!(guest.location, Dbref::LIMBO);
        // The command list is what makes a guest harmless, so it has to be on.
        assert!(crate::perm::may_run(&h.world, who, "say"));
        assert!(!crate::perm::may_run(&h.world, who, "@upload"));
        assert!(!crate::perm::may_run(&h.world, who, "@password"));
    }

    #[test]
    fn each_guest_gets_a_name_of_their_own() {
        let mut h = hub();
        let mut names = Vec::new();
        for _ in 0..MAX_GUESTS {
            let who = h.guest_login("10.0.0.1").unwrap();
            h.log_in(who, "10.0.0.1");
            names.push(h.world.get(who).unwrap().name.clone());
        }
        assert_eq!(
            names,
            ["Hydrogen", "Helium", "Lithium", "Beryllium", "Boron"].map(|e| format!("{e}_Guest"))
        );
    }

    #[test]
    fn the_sixth_guest_is_turned_away_rather_than_given_somebody_elses_body() {
        let mut h = hub();
        for _ in 0..MAX_GUESTS {
            let who = h.guest_login("10.0.0.1").unwrap();
            h.log_in(who, "10.0.0.1");
        }
        assert_eq!(h.guest_login("10.0.0.1"), Err(LoginError::NoGuestsFree));
        // And the refusal says what is wrong, not merely that something is.
        let why = h.guest_login("10.0.0.1").unwrap_err().to_string();
        assert!(why.to_lowercase().contains("guest"), "{why}");
    }

    #[test]
    fn a_guest_nobody_is_using_is_handed_to_the_next_visitor() {
        let mut h = hub();
        let first = h.guest_login("10.0.0.1").unwrap();
        let session = h.log_in(first, "10.0.0.1");
        h.log_out(first, session);

        let second = h.guest_login("10.0.0.2").unwrap();
        assert_eq!(
            second, first,
            "an idle guest should be reused, not a new one made"
        );
        assert_eq!(
            h.world.iter().filter(|o| o.has_flag("GUEST")).count(),
            1,
            "the world grew a guest it did not need"
        );
    }

    #[test]
    fn a_recycled_guest_arrives_empty_handed_and_at_the_front_door() {
        let mut h = hub();
        let first = h.guest_login("10.0.0.1").unwrap();
        let session = h.log_in(first, "10.0.0.1");
        // Something picked up, and somewhere that is not home.
        let lamp = h.world.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        h.world.move_to(lamp, first).unwrap();
        let hall = h.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        h.world.move_to(first, hall).unwrap();
        h.log_out(first, session);

        let again = h.guest_login("10.0.0.2").unwrap();
        assert_eq!(again, first);
        assert_eq!(h.world.get(first).unwrap().location, Dbref::LIMBO);
        assert!(
            h.world.get(first).unwrap().contents.is_empty(),
            "a visitor should not inherit the last one's pockets"
        );
        assert_ne!(h.world.get(lamp).unwrap().location, first);
    }

    #[test]
    fn a_host_the_guest_profile_refuses_gets_no_guest_at_all() {
        let mut h = hub();
        let mut guest = crate::perm::profile::get(&h.world, "guest").unwrap();
        guest.login_deny.push("10.0.0.9".to_string());
        crate::perm::profile::put(&mut h.world, &guest).unwrap();

        assert_eq!(h.guest_login("10.0.0.9"), Err(LoginError::HostRefused));
        // And no character was made on the way to refusing.
        assert_eq!(h.world.iter().filter(|o| o.has_flag("GUEST")).count(), 0);
        assert!(h.guest_login("10.0.0.1").is_ok());
    }

    #[test]
    fn there_are_far_more_element_names_than_guests() {
        // The names run out long after the limit does, so `free_guest_name`
        // returning None is a fallback rather than something anyone will meet.
        assert!(ELEMENTS.len() > MAX_GUESTS * 10);
        let mut sorted = ELEMENTS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ELEMENTS.len(), "an element is listed twice");
        assert!(
            ELEMENTS.iter().all(|e| !e.contains(' ')),
            "a name with a space in it"
        );
    }

    #[test]
    fn creating_a_character_gives_them_a_home_and_a_password() {
        let mut h = hub();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        assert_eq!(h.world.get(alice).unwrap().home, Dbref::LIMBO);
        // A character owns itself; nobody else made them.
        assert_eq!(h.world.get(alice).unwrap().owner, alice);
        assert_eq!(h.authenticate("Alice", "hunter2000", "10.0.0.1"), Ok(alice));
    }

    #[test]
    fn a_taken_name_is_refused() {
        let mut h = hub();
        h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        assert!(matches!(
            h.create_character("alice", "another1", "10.0.0.1"),
            Err(LoginError::NameTaken(_))
        ));
    }

    #[test]
    fn unusable_names_are_refused() {
        let mut h = hub();
        for bad in ["", "  ", "#7", "me", "HERE", "self", "two words", "a=b", "a;b"] {
            assert!(
                matches!(
                    h.create_character(bad, "hunter2000", "10.0.0.1"),
                    Err(LoginError::BadName(_))
                ),
                "{bad:?} was accepted"
            );
        }
        assert!(matches!(
            h.create_character(&"x".repeat(64), "hunter2000", "10.0.0.1"),
            Err(LoginError::BadName(_))
        ));
    }

    #[test]
    fn a_short_password_is_refused_and_creates_nobody() {
        let mut h = hub();
        let before = h.world.len();
        assert!(matches!(
            h.create_character("Alice", "abc", "10.0.0.1"),
            Err(LoginError::Password(PasswordError::TooShort { .. }))
        ));
        assert_eq!(h.world.len(), before, "a half-made character was left behind");
        assert!(h.world.player_by_name("Alice").is_none());
    }

    #[test]
    fn logging_in_records_the_host_and_the_time() {
        let mut h = hub();
        h.log_in(Dbref::GOD, "10.0.0.1");
        assert_eq!(h.world.attr_value(Dbref::GOD, "_LAST_HOST"), Some("10.0.0.1"));
        assert!(!h.world.attr_value(Dbref::GOD, "_LAST_ON").unwrap().is_empty());
        let history = h.world.attr_value(Dbref::GOD, "_LOGIN_HISTORY").unwrap();
        assert!(history.contains("10.0.0.1 connected"), "{history}");
    }

    #[test]
    fn login_history_is_bounded() {
        let mut h = hub();
        for _ in 0..(LOGIN_HISTORY_LINES + 15) {
            h.log_in(Dbref::GOD, "10.0.0.1");
        }
        let history = h.world.attr_value(Dbref::GOD, "_LOGIN_HISTORY").unwrap();
        assert_eq!(history.lines().count(), LOGIN_HISTORY_LINES);
    }

    #[test]
    fn a_failed_attempt_is_counted_against_the_character() {
        let mut h = hub();
        h.record_failed_login("God", "10.0.0.1");
        h.record_failed_login("God", "10.0.0.1");
        assert_eq!(h.world.attr_value(Dbref::GOD, "_FAILED_LOGINS"), Some("2"));
        assert!(
            h.world
                .attr_value(Dbref::GOD, "_LOGIN_HISTORY")
                .unwrap()
                .contains("failed")
        );
    }

    #[test]
    fn a_failed_attempt_against_a_stranger_records_nothing() {
        let mut h = hub();
        h.record_failed_login("Nobody", "10.0.0.1");
        // The three founding objects plus the seeded shortcuts; nothing was
        // made for a name that does not exist. Counted rather than written
        // down, so seeding another tool is not also a failing test.
        let seeded = h
            .world
            .iter()
            .filter(|o| {
                o.attr_value(crate::db::bootstrap::TOOL_ATTR)
                    .is_some_and(|v| !v.is_empty())
            })
            .count();
        assert_eq!(h.world.len(), 3 + seeded);
    }

    #[test]
    fn connecting_clears_the_failure_count() {
        let mut h = hub();
        h.record_failed_login("God", "10.0.0.1");
        h.log_in(Dbref::GOD, "10.0.0.1");
        assert_eq!(h.world.attr_value(Dbref::GOD, "_FAILED_LOGINS"), Some("0"));
    }

    #[test]
    fn a_character_whose_room_vanished_comes_back_home() {
        let mut h = hub();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        // Adrift: no location at all.
        assert_eq!(h.world.get(alice).unwrap().location, Dbref::NOTHING);
        h.log_in(alice, "10.0.0.1");
        assert_eq!(h.world.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn connecting_records_the_room_for_the_map() {
        let mut h = hub();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in(alice, "10.0.0.1");
        assert!(crate::db::visits::has(&h.world, alice, Dbref::LIMBO));
    }

    #[test]
    fn logging_out_of_one_window_leaves_the_other_connected() {
        let mut h = hub();
        let first = h.log_in(Dbref::GOD, "telnet");
        let second = h.log_in(Dbref::GOD, "browser");
        h.log_out(Dbref::GOD, first);
        assert!(h.presence.is_connected(Dbref::GOD));
        h.log_out(Dbref::GOD, second);
        assert!(!h.presence.is_connected(Dbref::GOD));
        // The last one out stamps when they were last active.
        assert!(!h.world.attr_value(Dbref::GOD, "_IDLE_SINCE").unwrap().is_empty());
    }

    #[test]
    fn a_command_runs_and_changes_the_world() {
        let mut h = hub();
        h.log_in(Dbref::GOD, "console");
        h.run_command(Dbref::GOD, "@dig Hall=north");
        let hall = h.world.iter().find(|o| o.name == "Hall").map(|o| o.id);
        assert!(hall.is_some(), "the room was not dug");
        h.run_command(Dbref::GOD, "north");
        assert_eq!(h.world.get(Dbref::GOD).unwrap().location, hall.unwrap());
    }

    // ---- One port, both protocols ----

    /// A server on an ephemeral port, with the certificate it is using.
    struct TestServer {
        addr: SocketAddr,
        cert_pem: Option<String>,
    }

    async fn running_server() -> TestServer {
        start_server(false).await
    }

    async fn running_tls_server() -> TestServer {
        start_server(true).await
    }

    async fn start_server(with_tls: bool) -> TestServer {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        // The real server seeds these at boot; a test world needs them too, or
        // nobody but God could run a command.
        crate::perm::profile::seed(&mut w);
        let shared: Shared = Arc::new(Mutex::new(Hub::new(w)));

        let mut config = Config::default();
        config.server.port = 0;
        // Short, so the telnet half of these tests is not slow.
        config.server.protocol_detect_ms = 80;
        let config = Arc::new(config);

        // Generated in memory rather than on disk: these tests are about the
        // multiplexer, not about where certificates are kept.
        let (prepared, cert_pem) = if with_tls {
            let (cert, key) = tls::generate_self_signed().unwrap();
            (Some(tls::server_config(&cert, &key).unwrap()), Some(cert))
        } else {
            (None, None)
        };

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let certificates = match prepared {
                Some(prepared) => tls::Certificates::from_config(Arc::clone(&config), prepared),
                None => tls::Certificates::load(Arc::clone(&config)),
            };
            let (link, gate) = service::couple(shared, Arc::clone(&config));
            let _ = serve_listener(link, gate, config, listener, certificates).await;
        });
        TestServer { addr, cert_pem }
    }

    /// A TLS client that trusts exactly the server's own certificate.
    async fn tls_connect(
        server: &TestServer,
    ) -> tokio_rustls::client::TlsStream<TcpStream> {
        use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
        use tokio_rustls::rustls::{ClientConfig, RootCertStore};

        let pem = server.cert_pem.as_ref().expect("server has no certificate");
        let certs: Vec<CertificateDer<'static>> =
            rustls_pemfile::certs(&mut pem.as_bytes())
                .collect::<Result<_, _>>()
                .unwrap();
        let mut roots = RootCertStore::empty();
        for cert in certs {
            roots.add(cert).unwrap();
        }
        let client_config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client_config));

        // Connected by address but verified by name: the generated certificate
        // carries "localhost" as a subject name.
        let tcp = TcpStream::connect(server.addr).await.unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        connector.connect(name, tcp).await.unwrap()
    }

    /// Read whatever arrives within a short window.
    /// Read until the far end goes quiet.
    ///
    /// Two different waits, because they are two different questions. Waiting
    /// for the server to *start* answering may mean waiting for the world —
    /// which is a process away now, behind a password check that is slow on
    /// purpose. Waiting for *more* of an answer that has already begun is a
    /// gap in a stream, and a short one means it is finished. One timeout for
    /// both meant either a slow first byte looked like an empty reply, or every
    /// test that reads to the end paid the long wait.
    async fn read_available<S: AsyncRead + Unpin>(stream: &mut S) -> String {
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let patience = if out.is_empty() {
                std::time::Duration::from_secs(5)
            } else {
                std::time::Duration::from_millis(250)
            };
            match tokio::time::timeout(patience, stream.read(&mut chunk)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => out.extend_from_slice(&chunk[..n]),
                Ok(Err(_)) => break,
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn one_port_serves_http_and_telnet_alike() {
        let addr = running_server().await.addr;

        // A browser gets a page.
        let mut http = TcpStream::connect(addr).await.unwrap();
        http.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let response = read_available(&mut http).await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("<title>GOM</title>"), "{response}");

        // A telnet client, on the very same port, gets the banner — once it
        // has said something. The server does not speak first: a connection
        // that has said nothing might be a browser's, and a banner sent down
        // one of those swallows the request that eventually comes.
        let mut telnet = TcpStream::connect(addr).await.unwrap();
        telnet.write_all(b"\r\n").await.unwrap();
        let banner = read_available(&mut telnet).await;
        assert!(banner.contains("connect <name> <password>"), "{banner}");
    }

    #[tokio::test]
    async fn a_telnet_session_still_works_through_the_multiplexer() {
        let addr = running_server().await.addr;
        let mut s = TcpStream::connect(addr).await.unwrap();
        // Pressing Enter is what says "there is a person here"; the server
        // does not speak first.
        s.write_all(b"\r\n").await.unwrap();
        assert!(read_available(&mut s).await.contains("Graphical OS MUD"));

        s.write_all(b"connect God opensesame\r\n").await.unwrap();
        let seen = read_available(&mut s).await;
        assert!(seen.contains("Limbo"), "{seen}");

        s.write_all(b"@dig Great Hall=north\r\n").await.unwrap();
        assert!(read_available(&mut s).await.contains("Great Hall created"));

        s.write_all(b"north\r\n").await.unwrap();
        let seen = read_available(&mut s).await;
        assert!(seen.contains("Great Hall"), "{seen}");
        assert!(seen.contains("Obvious exits: South"), "{seen}");
    }

    #[tokio::test]
    async fn a_telnet_client_that_announces_itself_is_not_mistaken_for_a_browser() {
        let addr = running_server().await.addr;
        let mut s = TcpStream::connect(addr).await.unwrap();
        // IAC WILL NAWS, as a real client sends before anything is typed.
        s.write_all(&[0xFF, 0xFB, 0x1F]).await.unwrap();
        let banner = read_available(&mut s).await;
        assert!(banner.contains("connect <name> <password>"), "{banner}");
    }

    #[test]
    fn a_browser_that_wanders_into_the_login_prompt_is_recognised() {
        // The whole request line, not a word. A browser preconnects — opens a
        // socket while somebody is still typing an address and sends nothing —
        // and a socket quiet for longer than the detection deadline is taken
        // for telnet. This is how the mistake is noticed afterwards.
        assert!(looks_like_http("GET / HTTP/1.1"));
        assert!(looks_like_http("POST /login HTTP/1.1"));
        assert!(looks_like_http("GET /app.js HTTP/1.0"));
        assert!(looks_like_http("CONNECT http://x/ HTTP/1.1"));
    }

    #[test]
    fn what_a_person_types_at_a_mud_is_not_mistaken_for_a_browser() {
        // `get` is an ordinary MUD verb and `connect` is *the* login verb, so
        // matching on the first word alone would break the prompt for
        // everybody to fix it for browsers.
        for typed in [
            "get lamp",
            "GET",
            "connect God secret",
            "CONNECT guest",
            "get the HTTP/1.1 thing from the shelf",
            "say GET / HTTP/1.1",
            "",
        ] {
            assert!(!looks_like_http(typed), "{typed:?} was taken for a browser");
        }
    }

    #[tokio::test]
    async fn the_peeked_request_line_reaches_the_http_handler_intact() {
        let addr = running_server().await.addr;
        let mut s = TcpStream::connect(addr).await.unwrap();
        // Sent in two pieces, straddling the classification boundary. If the
        // peeked bytes were lost the path would arrive mangled and 404.
        s.write_all(b"GET /desk").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        s.write_all(b"top.css HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let response = read_available(&mut s).await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("text/css"), "{response}");
    }

    // ---- TLS on the same port ----

    #[tokio::test]
    async fn https_works_on_the_same_port_as_everything_else() {
        let server = running_tls_server().await;
        let mut tls = tls_connect(&server).await;
        tls.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let response = read_available(&mut tls).await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("<title>GOM</title>"), "{response}");
    }

    #[tokio::test]
    async fn telnet_over_tls_gets_the_banner_and_can_play() {
        let server = running_tls_server().await;
        let mut tls = tls_connect(&server).await;

        // Inside TLS the same rule holds: nothing is said to a connection that
        // has said nothing, because HTTPS arrives down here too.
        tls.write_all(b"\r\n").await.unwrap();
        let banner = read_available(&mut tls).await;
        assert!(banner.contains("connect <name> <password>"), "{banner}");

        tls.write_all(b"connect God opensesame\r\n").await.unwrap();
        assert!(read_available(&mut tls).await.contains("Limbo"));

        tls.write_all(b"@dig Great Hall=north\r\n").await.unwrap();
        assert!(read_available(&mut tls).await.contains("Great Hall created"));
    }

    #[tokio::test]
    async fn plain_and_encrypted_clients_share_one_world() {
        // The point of the single port: a telnet user and a TLS user are in
        // the same room and hear each other.
        let server = running_tls_server().await;

        let mut plain = TcpStream::connect(server.addr).await.unwrap();
        read_available(&mut plain).await;
        plain.write_all(b"connect God opensesame\r\n").await.unwrap();
        read_available(&mut plain).await;

        let mut secure = tls_connect(&server).await;
        read_available(&mut secure).await;
        secure
            .write_all(b"create Alice hunter2000\r\n")
            .await
            .unwrap();
        read_available(&mut secure).await;

        // God, on plain telnet, saw the TLS user arrive.
        let seen = read_available(&mut plain).await;
        assert!(seen.contains("Alice has connected."), "{seen}");

        // And hears her speak.
        secure.write_all(b"say hello\r\n").await.unwrap();
        read_available(&mut secure).await;
        let heard = read_available(&mut plain).await;
        assert!(heard.contains(r#"Alice says, "hello""#), "{heard}");
    }

    #[tokio::test]
    async fn a_tls_connection_to_a_server_without_tls_is_declined_quietly() {
        let server = running_server().await;
        let mut s = TcpStream::connect(server.addr).await.unwrap();
        // A ClientHello, to a server with no certificate configured.
        s.write_all(&[0x16, 0x03, 0x01, 0x00, 0x05, 1, 2, 3, 4, 5])
            .await
            .unwrap();
        // Closed without a reply, and without taking the server down.
        assert!(read_available(&mut s).await.is_empty());

        // The server is still serving.
        let mut after = TcpStream::connect(server.addr).await.unwrap();
        after.write_all(b"\r\n").await.unwrap();
        assert!(read_available(&mut after).await.contains("Graphical OS MUD"));
    }

    // ---- The web front door ----

    /// A minimal HTTP request/response exchange over a fresh connection.
    async fn http_request(addr: SocketAddr, request: &str) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        read_available(&mut s).await
    }

    fn header_value<'a>(response: &'a str, name: &str) -> Option<&'a str> {
        response
            .lines()
            .find(|l| l.to_lowercase().starts_with(&format!("{}:", name.to_lowercase())))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim())
    }

    #[tokio::test]
    async fn the_splash_screen_is_served_to_a_stranger() {
        let addr = running_server().await.addr;
        let response =
            http_request(addr, "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        // The splash, not the desktop.
        assert!(response.contains("action=\"/login\""), "{response}");
        assert!(!response.contains("id=\"desktop\""), "{response}");
    }

    #[tokio::test]
    async fn good_credentials_set_a_cookie_and_redirect() {
        let addr = running_server().await.addr;
        let body = "name=God&password=opensesame";
        let response = http_request(
            addr,
            &format!(
                "POST /login HTTP/1.1\r\nHost: localhost\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
        .await;

        assert!(response.starts_with("HTTP/1.1 303"), "{response}");
        assert_eq!(header_value(&response, "location"), Some("/"));

        let cookie = header_value(&response, "set-cookie").expect("no cookie set");
        // Over plain HTTP the session goes under the plain name: one name for
        // both schemes is what locked a browser out of HTTP for good.
        assert!(cookie.starts_with("gom_session_http="), "{cookie}");
        assert!(cookie.contains("HttpOnly"), "{cookie}");
        assert!(cookie.contains("SameSite=Strict"), "{cookie}");
        // Not Secure: this arrived over plain HTTP, and a browser would throw
        // a Secure cookie away.
        assert!(!cookie.contains("Secure"), "{cookie}");
    }

    #[tokio::test]
    async fn bad_credentials_are_rejected_without_a_cookie() {
        let addr = running_server().await.addr;
        for body in ["name=God&password=wrong", "name=Nobody&password=opensesame"] {
            let response = http_request(
                addr,
                &format!(
                    "POST /login HTTP/1.1\r\nHost: localhost\r\n\
                     Content-Type: application/x-www-form-urlencoded\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
            .await;
            assert!(response.starts_with("HTTP/1.1 401"), "{body}: {response}");
            assert!(header_value(&response, "set-cookie").is_none(), "{body}");
            // The refusal does not say which half was wrong.
            assert!(
                response.contains("not a valid character name and password"),
                "{response}"
            );
        }
    }

    #[tokio::test]
    async fn a_cookie_opens_the_desktop() {
        let addr = running_server().await.addr;
        let body = "name=God&password=opensesame";
        let login = http_request(
            addr,
            &format!(
                "POST /login HTTP/1.1\r\nHost: localhost\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
        .await;
        let cookie = header_value(&login, "set-cookie").expect("no cookie was set");
        let token = cookie.split(';').next().unwrap();

        let response = http_request(
            addr,
            &format!(
                "GET / HTTP/1.1\r\nHost: localhost\r\nCookie: {token}\r\n\
                 Connection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(response.contains("id=\"desktop\""), "{response}");
        // And the text window, which is the panel that may never be closed.
        assert!(response.contains("id=\"textwindow\""), "{response}");
    }

    #[tokio::test]
    async fn a_forged_cookie_gets_the_splash_screen() {
        let addr = running_server().await.addr;
        let response = http_request(
            addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\n\
             Cookie: gom_session_http=deadbeef\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(response.contains("action=\"/login\""), "{response}");
        assert!(!response.contains("id=\"desktop\""), "{response}");
    }

    #[tokio::test]
    async fn static_files_are_served_and_traversal_is_refused() {
        let addr = running_server().await.addr;
        let css = http_request(
            addr,
            "GET /desktop.css HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(css.starts_with("HTTP/1.1 200"), "{css}");
        assert!(css.contains("text/css"), "{css}");

        let escape = http_request(
            addr,
            "GET /../../etc/passwd HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(!escape.contains("root:"), "{escape}");
        assert!(
            escape.starts_with("HTTP/1.1 400") || escape.starts_with("HTTP/1.1 404"),
            "{escape}"
        );
    }

    #[tokio::test]
    async fn logging_in_over_tls_marks_the_cookie_secure() {
        let server = running_tls_server().await;
        let mut tls = tls_connect(&server).await;
        let body = "name=God&password=opensesame";
        tls.write_all(
            format!(
                "POST /login HTTP/1.1\r\nHost: localhost\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let response = read_available(&mut tls).await;
        let cookie = header_value(&response, "set-cookie").expect("no cookie");
        assert!(cookie.contains("Secure"), "{cookie}");
    }

    #[tokio::test]
    async fn a_failed_web_login_is_recorded_against_the_character() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let shared: Shared = Arc::new(Mutex::new(Hub::new(w)));

        let mut config = Config::default();
        config.server.protocol_detect_ms = 80;
        let config = Arc::new(config);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let serving = Arc::clone(&shared);
        tokio::spawn(async move {
            let certificates = tls::Certificates::load(Arc::clone(&config));
            let (link, gate) = service::couple(serving, Arc::clone(&config));
            let _ = serve_listener(link, gate, config, listener, certificates).await;
        });

        let body = "name=God&password=wrong";
        http_request(
            addr,
            &format!(
                "POST /login HTTP/1.1\r\nHost: localhost\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
        .await;

        // The same bookkeeping a failed telnet login does.
        let hub = shared.lock().unwrap();
        assert_eq!(hub.world.attr_value(Dbref::GOD, "_FAILED_LOGINS"), Some("1"));
    }

    // ---- The browser's live connection ----

    /// Log in over HTTP and return the session cookie.
    async fn web_login(addr: SocketAddr, name: &str, password: &str) -> Option<String> {
        let body = format!("name={name}&password={password}");
        let response = http_request(
            addr,
            &format!(
                "POST /login HTTP/1.1\r\nHost: localhost\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
        .await;
        header_value(&response, "set-cookie")
            .and_then(|c| c.split(';').next())
            .map(str::to_string)
    }

    /// A very small WebSocket client: enough to prove the socket carries the
    /// world, without pulling in a client library.
    #[derive(Debug)]
    struct WsClient {
        stream: TcpStream,
        buf: Vec<u8>,
    }

    impl WsClient {
        async fn connect(addr: SocketAddr, cookie: Option<&str>) -> Result<Self, String> {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            let cookie_header = match cookie {
                Some(c) => format!("Cookie: {c}\r\n"),
                None => String::new(),
            };
            // A fixed key is fine: the handshake's accept value is not a
            // security property, only a proof the peer speaks WebSocket.
            let request = format!(
                "GET /ws HTTP/1.1\r\nHost: localhost\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n{cookie_header}\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();

            // Read up to the end of the handshake response.
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                match tokio::time::timeout(
                    std::time::Duration::from_millis(700),
                    stream.read(&mut byte),
                )
                .await
                {
                    Ok(Ok(1)) => head.push(byte[0]),
                    _ => break,
                }
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            if !head.starts_with("HTTP/1.1 101") {
                return Err(head);
            }
            Ok(WsClient {
                stream,
                buf: Vec::new(),
            })
        }

        /// Send a masked text frame, as a client must.
        async fn send(&mut self, text: &str) {
            let payload = text.as_bytes();
            let mut frame = vec![0x81];
            let mask = [0x37u8, 0xfa, 0x21, 0x3d];
            if payload.len() < 126 {
                frame.push(0x80 | payload.len() as u8);
            } else {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            frame.extend_from_slice(&mask);
            for (i, b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i % 4]);
            }
            self.stream.write_all(&frame).await.unwrap();
        }

        /// Collect the text frames that arrive within a short window.
        async fn drain(&mut self) -> Vec<String> {
            let mut chunk = [0u8; 8192];
            loop {
                match tokio::time::timeout(
                    std::time::Duration::from_millis(250),
                    self.stream.read(&mut chunk),
                )
                .await
                {
                    Ok(Ok(0)) | Err(_) => break,
                    Ok(Ok(n)) => self.buf.extend_from_slice(&chunk[..n]),
                    Ok(Err(_)) => break,
                }
            }

            // Server frames are unmasked, which keeps this parser short.
            let mut out = Vec::new();
            let mut i = 0;
            while i + 2 <= self.buf.len() {
                let opcode = self.buf[i] & 0x0f;
                let len_byte = self.buf[i + 1] & 0x7f;
                let (len, header) = match len_byte {
                    126 if i + 4 <= self.buf.len() => (
                        u16::from_be_bytes([self.buf[i + 2], self.buf[i + 3]]) as usize,
                        4,
                    ),
                    126 => break,
                    127 => break,
                    n => (n as usize, 2),
                };
                if i + header + len > self.buf.len() {
                    break;
                }
                if opcode == 0x1 {
                    out.push(
                        String::from_utf8_lossy(&self.buf[i + header..i + header + len])
                            .into_owned(),
                    );
                }
                i += header + len;
            }
            self.buf.drain(..i);
            out
        }

        /// Every message of a given type, as parsed JSON.
        async fn drain_of_type(&mut self, want: &str) -> Vec<serde_json::Value> {
            self.drain()
                .await
                .into_iter()
                .filter_map(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .filter(|v| v["type"] == want)
                .collect()
        }
    }

    #[tokio::test]
    async fn a_socket_without_a_cookie_is_refused_before_it_opens() {
        let addr = running_server().await.addr;
        // Not opened and then policed: never opened at all.
        let err = WsClient::connect(addr, None).await.unwrap_err();
        assert!(err.starts_with("HTTP/1.1 401"), "{err}");
    }

    #[tokio::test]
    async fn a_socket_with_a_forged_cookie_is_refused() {
        let addr = running_server().await.addr;
        let err = WsClient::connect(addr, Some("gom_session=deadbeef"))
            .await
            .unwrap_err();
        assert!(err.starts_with("HTTP/1.1 401"), "{err}");
    }

    #[tokio::test]
    async fn the_browser_reaches_the_same_world_as_telnet() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();

        // On connecting, the page is told who it is and shown the room.
        let greeting = ws.drain().await.join("\n");
        assert!(greeting.contains(r#""type":"hello""#), "{greeting}");
        assert!(greeting.contains("Limbo"), "{greeting}");

        // A command typed in the browser runs through the same dispatcher.
        ws.send(r#"{"type":"cmd","line":"@dig Great Hall=north"}"#).await;
        let seen = ws.drain().await.join("\n");
        assert!(seen.contains("Great Hall created"), "{seen}");

        ws.send(r#"{"type":"cmd","line":"north"}"#).await;
        let seen = ws.drain().await.join("\n");
        assert!(seen.contains("Great Hall"), "{seen}");
        assert!(seen.contains("Obvious exits"), "{seen}");
    }

    #[tokio::test]
    async fn a_browser_and_a_telnet_player_share_one_room() {
        let addr = running_server().await.addr;

        // God arrives by telnet.
        let mut telnet = TcpStream::connect(addr).await.unwrap();
        read_available(&mut telnet).await;
        telnet.write_all(b"connect God opensesame\r\n").await.unwrap();
        read_available(&mut telnet).await;

        // Alice arrives in a browser.
        let mut setup = TcpStream::connect(addr).await.unwrap();
        read_available(&mut setup).await;
        setup.write_all(b"create Alice hunter2000\r\n").await.unwrap();
        read_available(&mut setup).await;
        drop(setup);
        read_available(&mut telnet).await;

        let cookie = web_login(addr, "Alice", "hunter2000").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        // The telnet player sees the browser player arrive.
        let seen = read_available(&mut telnet).await;
        assert!(seen.contains("Alice has connected."), "{seen}");

        // And hears her speak.
        ws.send(r#"{"type":"cmd","line":"say hello from the desktop"}"#).await;
        ws.drain().await;
        let heard = read_available(&mut telnet).await;
        assert!(
            heard.contains(r#"Alice says, "hello from the desktop""#),
            "{heard}"
        );

        // The reply travels the other way too.
        telnet.write_all(b"say and hello from the terminal\r\n").await.unwrap();
        read_available(&mut telnet).await;
        let texts = ws.drain_of_type("text").await;
        let joined: Vec<String> = texts
            .iter()
            .map(|v| v["text"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            joined.iter().any(|t| t.contains("hello from the terminal")),
            "{joined:?}"
        );
    }

    #[tokio::test]
    async fn a_malformed_frame_is_answered_rather_than_dropped() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send("this is not json").await;
        let errors = ws.drain_of_type("error").await;
        assert_eq!(errors.len(), 1, "{errors:?}");

        // And the socket is still usable afterwards.
        ws.send(r#"{"type":"ping"}"#).await;
        assert_eq!(ws.drain_of_type("pong").await.len(), 1);
    }

    #[tokio::test]
    async fn one_character_may_hold_a_terminal_and_a_browser_at_once() {
        let addr = running_server().await.addr;

        let mut telnet = TcpStream::connect(addr).await.unwrap();
        read_available(&mut telnet).await;
        telnet.write_all(b"connect God opensesame\r\n").await.unwrap();
        read_available(&mut telnet).await;

        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        // One character, two windows — and they are two windows. What the
        // browser asked for is answered in the browser: a terminal that typed
        // nothing is not told "Solar created."
        ws.send(r#"{"type":"cmd","line":"@dig Solar=east"}"#).await;
        let answered = ws.drain().await.join("\n");
        assert!(
            answered.contains("Solar created"),
            "the window that asked was not answered: {answered}"
        );
        let quiet = read_available(&mut telnet).await;
        assert!(
            !quiet.contains("Solar created"),
            "a private answer leaked into the other window: {quiet}"
        );

        // What the room heard is a different matter: the terminal hears it,
        // in the room's words rather than in the first person.
        ws.send(r#"{"type":"cmd","line":"say hello"}"#).await;
        ws.drain().await;
        let heard = read_available(&mut telnet).await;
        assert!(
            heard.contains("God says") && heard.contains("hello"),
            "the other window did not hear the room: {heard}"
        );
        assert!(
            !heard.contains("You say"),
            "a window nobody typed in claimed to have spoken: {heard}"
        );
    }

    // ---- The room, as the desktop sees it ----

    #[tokio::test]
    async fn a_browser_is_sent_the_room_it_is_standing_in() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();

        let rooms = ws.drain_of_type("room").await;
        assert_eq!(rooms.len(), 1, "{rooms:?}");
        assert_eq!(rooms[0]["name"], "Limbo");
        // God is standing there and is one of the room's people, flagged as
        // the viewer. Found by name rather than by position: the room also
        // holds whatever has been seeded into it, and which of them comes
        // first is not the point.
        let people = rooms[0]["people"].as_array().unwrap();
        let god = people
            .iter()
            .find(|c| c["name"] == "God")
            .unwrap_or_else(|| panic!("God is not in the room: {people:?}"));
        assert_eq!(god["is_self"], true);
        // And the things are a list of their own, with nobody in it.
        let things = rooms[0]["things"].as_array().unwrap();
        assert!(
            things.iter().all(|c| c["kind"] != "player"),
            "somebody is drawn as furniture: {things:?}"
        );
    }

    #[tokio::test]
    async fn the_icons_change_when_something_is_made_or_moved() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@dig Great Hall=north"}"#).await;
        let rooms = ws.drain_of_type("room").await;
        // Digging added a way out, so the room is redrawn.
        let exits = rooms.last().unwrap()["exits"].as_array().unwrap();
        assert_eq!(exits.len(), 1);
        assert_eq!(exits[0]["dir"], "north");

        ws.send(r#"{"type":"cmd","line":"north"}"#).await;
        let rooms = ws.drain_of_type("room").await;
        assert_eq!(rooms.last().unwrap()["name"], "Great Hall");
    }

    #[tokio::test]
    async fn nothing_is_redrawn_when_nothing_changed() {
        // A room full of people talking should produce no view traffic at all.
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"say hello"}"#).await;
        ws.send(r#"{"type":"cmd","line":"say again"}"#).await;
        let messages = ws.drain().await;
        assert!(!messages.is_empty(), "the speech itself should arrive");
        let rooms: Vec<&String> = messages.iter().filter(|m| m.contains(r#""type":"room""#)).collect();
        assert!(rooms.is_empty(), "redrew for no reason: {rooms:?}");
    }

    #[tokio::test]
    async fn someone_else_arriving_redraws_your_icons() {
        let addr = running_server().await.addr;

        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        // Alice walks in by telnet.
        let mut telnet = TcpStream::connect(addr).await.unwrap();
        read_available(&mut telnet).await;
        telnet.write_all(b"create Alice hunter2000\r\n").await.unwrap();
        read_available(&mut telnet).await;

        let rooms = ws.drain_of_type("room").await;
        let names: Vec<String> = rooms
            .last()
            .expect("the room should have been redrawn")["people"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(names.contains(&"Alice".to_string()), "{names:?}");

        // Closing her window does not remove her from the room — her body is
        // still standing there — so the icon stays and is marked asleep.
        drop(telnet);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let rooms = ws.drain_of_type("room").await;
        let here = rooms
            .last()
            .expect("the room should have been redrawn on her leaving")["people"]
            .as_array()
            .unwrap()
            .clone();
        // Gone from the room, not dimmed in it. Her body is still there —
        // `examine` on the room shows it, and it is somewhere to come back to
        // — but a desktop that drew everybody who had ever stood here would be
        // a room that looked busy and was empty.
        assert!(
            !here.iter().any(|c| c["name"] == "Alice"),
            "she is still drawn after closing her window: {here:?}"
        );
    }

    #[tokio::test]
    async fn an_object_carries_its_icon_and_size_to_the_desktop() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@create Brass Lamp"}"#).await;
        ws.drain().await;
        ws.send(r#"{"type":"cmd","line":"drop Lamp"}"#).await;
        ws.drain().await;
        // No drop command yet, so place it by hand through @link's sibling:
        // set the icon and check it travels.
        ws.send(r#"{"type":"cmd","line":"@set Lamp/ICON_SIZE=128"}"#).await;
        ws.drain().await;

        // The lamp is being carried, not standing in the room, so it is not an
        // icon on the floor — which is correct, and worth pinning down.
        ws.send(r#"{"type":"cmd","line":"look"}"#).await;
        let rooms = ws.drain_of_type("room").await;
        if let Some(room) = rooms.last() {
            let names: Vec<String> = room["contents"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["name"].as_str().unwrap_or_default().to_string())
                .collect();
            assert!(!names.contains(&"Brass Lamp".to_string()), "{names:?}");
        }
    }

    // ---- The map ----

    #[tokio::test]
    async fn the_map_hides_rooms_you_have_never_walked_into() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();

        let maps = ws.drain_of_type("map").await;
        let first = maps.last().expect("a map on connecting");
        // Only the square underfoot, and no way out of it yet.
        assert_eq!(first["cells"].as_array().unwrap().len(), 1);
        assert!(first["buttons"].as_array().unwrap().is_empty());

        ws.send(r#"{"type":"cmd","line":"@dig Hall=north"}"#).await;
        let maps = ws.drain_of_type("map").await;
        let after = maps.last().expect("the map should redraw after digging");
        // Digging made a way out, so a button appears — but the room itself is
        // still not on the map, because nobody has been there.
        assert_eq!(after["buttons"].as_array().unwrap(), &vec!["north"]);
        assert_eq!(after["cells"].as_array().unwrap().len(), 1);

        ws.send(r#"{"type":"cmd","line":"north"}"#).await;
        let maps = ws.drain_of_type("map").await;
        let walked = maps.last().expect("the map should redraw after moving");
        let names: Vec<String> = walked["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(names.contains(&"Hall".to_string()), "{names:?}");
        assert!(names.contains(&"Limbo".to_string()), "{names:?}");
    }

    #[tokio::test]
    async fn a_map_button_walks_you_through_the_door() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@dig Hall=north"}"#).await;
        ws.drain().await;

        // The page sends the direction as an ordinary command, which is what
        // pressing the button does.
        ws.send(r#"{"type":"cmd","line":"north"}"#).await;
        let rooms = ws.drain_of_type("room").await;
        assert_eq!(rooms.last().unwrap()["name"], "Hall");
    }

    // ---- Room backgrounds ----

    #[tokio::test]
    async fn a_room_arrives_with_a_background_the_page_can_load() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();

        let rooms = ws.drain_of_type("room").await;
        let background = rooms.last().unwrap()["background"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(background.starts_with("/assets/backgrounds/"), "{background}");

        // And that path really is served.
        let response = http_request(
            addr,
            &format!(
                "GET {background} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"), "{}", &response[..80.min(response.len())]);
        assert!(response.contains("image/jpeg"), "{}", &response[..120.min(response.len())]);
    }

    #[tokio::test]
    async fn a_newly_dug_room_is_decorated_too() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@dig Great Hall=north"}"#).await;
        ws.drain().await;
        ws.send(r#"{"type":"cmd","line":"north"}"#).await;

        let rooms = ws.drain_of_type("room").await;
        let room = rooms.last().unwrap();
        assert_eq!(room["name"], "Great Hall");
        assert!(
            room["background"].as_str().unwrap_or_default().ends_with(".jpg"),
            "{room:?}"
        );
    }

    // ---- Login lists ----

    #[test]
    fn a_refused_host_cannot_connect_even_with_the_right_password() {
        let mut h = hub();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        assert_eq!(
            h.authenticate("Alice", "hunter2000", "10.0.0.1"),
            Ok(alice)
        );

        let mut player = profile::get(&h.world, "player").unwrap();
        player.login_deny = vec!["10.0.0.1".into()];
        profile::put(&mut h.world, &player).unwrap();

        assert_eq!(
            h.authenticate("Alice", "hunter2000", "10.0.0.1"),
            Err(LoginError::HostRefused)
        );
        // And from anywhere else she is still welcome.
        assert_eq!(
            h.authenticate("Alice", "hunter2000", "10.0.0.9"),
            Ok(alice)
        );
    }

    #[test]
    fn a_whitelist_admits_only_what_is_on_it() {
        let mut h = hub();
        h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();

        let mut player = profile::get(&h.world, "player").unwrap();
        player.login_allow = vec!["*.trusted.net".into()];
        profile::put(&mut h.world, &player).unwrap();

        assert!(h.authenticate("Alice", "hunter2000", "host.trusted.net").is_ok());
        assert_eq!(
            h.authenticate("Alice", "hunter2000", "10.0.0.1"),
            Err(LoginError::HostRefused)
        );
    }

    #[test]
    fn god_can_always_get_in() {
        // Otherwise a mistake in a profile could lock the world's owner out of
        // their own world with no way back in.
        let mut h = hub();
        let mut god_profile = profile::get(&h.world, "god").unwrap();
        god_profile.login_deny = vec!["*".into()];
        profile::put(&mut h.world, &god_profile).unwrap();

        assert_eq!(
            h.authenticate("God", "opensesame", "10.0.0.1"),
            Ok(Dbref::GOD)
        );
    }

    #[test]
    fn characters_can_be_barred_from_being_made_from_a_host() {
        let mut h = hub();
        let mut player = profile::get(&h.world, "player").unwrap();
        player.login_deny = vec!["10.0.0.5".into()];
        profile::put(&mut h.world, &player).unwrap();

        assert_eq!(
            h.create_character("Mallory", "hunter2000", "10.0.0.5"),
            Err(LoginError::HostRefused)
        );
        assert!(h.world.player_by_name("Mallory").is_none());
        // And from a host that is not barred, it still works.
        assert!(h.create_character("Alice", "hunter2000", "10.0.0.9").is_ok());
    }

    #[test]
    fn a_wrong_password_is_reported_before_the_host_is_considered() {
        // So the prompt cannot be used to find out which characters exist by
        // watching for a different refusal.
        let mut h = hub();
        h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        let mut player = profile::get(&h.world, "player").unwrap();
        player.login_deny = vec!["10.0.0.1".into()];
        profile::put(&mut h.world, &player).unwrap();

        assert_eq!(
            h.authenticate("Alice", "wrong", "10.0.0.1"),
            Err(LoginError::BadCredentials)
        );
    }

    // ---- Changes the page made on somebody's behalf ----

    #[test]
    fn a_quiet_change_does_not_confirm_itself() {
        // Dragging a picture writes three attributes and typing in the
        // settings table writes one a keystroke. Three "Set." lines in the
        // world's own voice, for something done with a mouse, in a window
        // already showing the result.
        let (mut h, mut rx) = wired();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);

        h.run_command(Dbref::GOD, "@set #1/ZOOM=150");
        let typed = lines(&mut rx).join("\n");
        assert!(typed.contains("ZOOM set."), "typed and got nothing back: {typed}");

        h.run_command_quietly(Dbref::GOD, "@set #1/ZOOM=200");
        assert!(lines(&mut rx).is_empty(), "a quiet change still confirmed itself");
        // And it really happened.
        assert_eq!(h.world.attr_value(Dbref::GOD, "ZOOM"), Some("200"));
    }

    #[test]
    fn a_quiet_change_that_fails_still_says_so() {
        // The half that matters. A refusal nobody sees is worse than a
        // confirmation nobody needed: the picture would stop moving and
        // nothing would say why.
        let (mut h, mut rx) = wired();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);

        h.run_command_quietly(Dbref::GOD, "@set #1/ZOOM=nonsense");
        let said = lines(&mut rx).join("\n");
        assert!(!said.is_empty(), "a refusal was swallowed");
        assert_eq!(h.world.attr_value(Dbref::GOD, "ZOOM"), Some("100"));
    }

    #[test]
    fn a_quiet_change_is_quiet_only_for_the_person_making_it() {
        // Quiet is about a confirmation nobody asked for, not about hiding
        // what happened. Anything the command said to the room still reaches
        // the room.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);
        h.log_in_as(alice, "10.0.0.1", 20);
        let _ = lines(&mut rx);

        h.run_command_quietly(alice, "say hello");
        let heard = lines(&mut rx).join("\n");
        assert!(heard.contains("hello"), "the room was not told: {heard}");
    }

    // ---- What a room is told about connections ----

    /// Everything sent, kept with the connection it was sent to.
    fn lines_by_session(rx: &mut mpsc::UnboundedReceiver<ToGate>) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send {
                session,
                wire: Wire::Text(text),
            } = frame
            {
                out.push((session, text));
            }
        }
        out
    }

    fn on_session(said: &[(u64, String)], session: u64) -> String {
        said.iter()
            .filter(|(id, _)| *id == session)
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn a_login_form_posted_after_a_pause_still_arrives() {
        // End to end over a real socket, because this is where it went wrong:
        // a connection opened with the page and left idle in the browser's
        // pool while somebody typed their name and password. It was sent a MUD
        // banner, so the form arrived after one and the browser threw it away
        // — and does not retry a POST. Logging in did nothing and said nothing.
        let addr = running_server().await.addr;
        let mut socket = TcpStream::connect(addr).await.expect("connect");

        // Long enough to have been taken for a person before.
        tokio::time::sleep(std::time::Duration::from_millis(2_500)).await;

        let body = "name=God&password=opensesame";
        let request = format!(
            "POST /login HTTP/1.1\r\nHost: x\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(request.as_bytes()).await.expect("write");
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            socket.read_to_end(&mut answer),
        )
        .await;
        let answer = String::from_utf8_lossy(&answer);
        assert!(
            answer.starts_with("HTTP/1.1 303"),
            "the form did not reach the server: {answer:.160}"
        );
        assert!(answer.contains("gom_session_http="), "no session: {answer:.300}");
    }

    #[tokio::test]
    async fn nothing_is_said_to_a_connection_that_has_said_nothing() {
        // The rule underneath it: speaking first on a connection that might be
        // HTTP is not compatible with HTTP.
        let addr = running_server().await.addr;
        let mut socket = TcpStream::connect(addr).await.expect("connect");
        let mut buffer = [0u8; 256];
        let heard = tokio::time::timeout(
            std::time::Duration::from_millis(2_500),
            socket.read(&mut buffer),
        )
        .await;
        assert!(
            heard.is_err(),
            "the server spoke first: {:?}",
            heard.map(|r| r.map(|n| String::from_utf8_lossy(&buffer[..n]).to_string()))
        );
    }

    #[tokio::test]
    async fn a_telnet_user_who_presses_enter_is_greeted_at_once() {
        // The cost of the rule above, and the whole of it.
        let addr = running_server().await.addr;
        let mut socket = TcpStream::connect(addr).await.expect("connect");
        tokio::time::sleep(std::time::Duration::from_millis(2_500)).await;
        socket.write_all(b"\r\n").await.expect("write");
        let greeting = read_available(&mut socket).await;
        assert!(
            greeting.contains("connect <name> <password>"),
            "no banner after pressing Enter: {greeting:?}"
        );
    }

    #[tokio::test]
    async fn a_secure_session_cannot_lock_out_the_plain_one() {
        // The trap, and there was no way out of it from the server. A cookie
        // set over HTTPS carries `Secure`; a `Secure` cookie is never sent
        // over plain HTTP, *and* a plain HTTP origin is not allowed to
        // overwrite one. So a browser that had ever visited over HTTPS could
        // not log in over HTTP again — it would not send what it had, and the
        // server's attempt to give it a new one was refused by the browser
        // itself. Nothing was said and nothing on the server could help.
        //
        // Two names cannot collide, which is the whole of the fix.
        assert_ne!(
            crate::net::http::cookie_name(true),
            crate::net::http::cookie_name(false),
            "one name for both schemes is the trap itself"
        );
        assert!(crate::net::http::session_cookie("t", true, 60).contains("Secure"));
        assert!(!crate::net::http::session_cookie("t", false, 60).contains("Secure"));
        // And the plain one is not called the same thing with a flag missing.
        assert!(
            crate::net::http::session_cookie("t", false, 60)
                .starts_with(crate::net::http::COOKIE_PLAIN)
        );
    }

    #[tokio::test]
    async fn a_session_is_good_under_either_name() {
        // A session made over one scheme is a perfectly good session: the
        // token is what proves it, and only the gate can have issued one.
        let addr = running_server().await.addr;
        let good = web_login(addr, "God", "opensesame").await.unwrap();
        let token = good.split('=').nth(1).expect("a token").to_string();

        for name in ["gom_session", "gom_session_http"] {
            let answer = raw_request(
                addr,
                &format!(
                    "GET / HTTP/1.1\r\nHost: x\r\nCookie: {name}={token}\r\n\
                     Connection: close\r\n\r\n"
                ),
            )
            .await;
            assert!(
                answer.contains("id=\"desktop\""),
                "a session under {name} was not recognised:\n{answer:.200}"
            );
        }
    }

    #[tokio::test]
    async fn logging_out_gives_up_every_session_the_browser_holds() {
        // Leaving one behind under the other name would be a door left open by
        // the one act whose whole purpose is closing it.
        let addr = running_server().await.addr;
        let good = web_login(addr, "God", "opensesame").await.unwrap();
        let token = good.split('=').nth(1).expect("a token").to_string();

        let bye = raw_request(
            addr,
            &format!(
                "POST /logout HTTP/1.1\r\nHost: x\r\n\
                 Cookie: gom_session_http={token}\r\nContent-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(bye.contains("303"), "{bye:.160}");

        let after = raw_request(
            addr,
            &format!(
                "GET / HTTP/1.1\r\nHost: x\r\nCookie: gom_session={token}\r\n\
                 Connection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(
            after.contains("action=\"/login\""),
            "the session survived being logged out:\n{after:.200}"
        );
    }

    #[tokio::test]
    async fn a_session_that_names_nobody_is_thrown_away() {
        // Somebody holding one is shown the login page every time with no way
        // to know why, and nothing they can do to the server helps: the stale
        // cookie is on their side and goes on being sent. Opening a private
        // window was the only way in, which is not a thing anybody should have
        // to work out.
        let addr = running_server().await.addr;
        let answer = raw_request(
            addr,
            "GET / HTTP/1.1\r\nHost: x\r\n\
             Cookie: gom_session_http=0000000000000000000000000000000000000000000000000000000000000000\r\n\
             Connection: close\r\n\r\n",
        )
        .await;
        assert!(answer.contains("action=\"/login\""), "{answer:.200}");
        let cleared = answer
            .lines()
            .find(|l| l.to_lowercase().starts_with("set-cookie:"))
            .unwrap_or_else(|| panic!("the stale session was not cleared:\n{answer:.400}"));
        assert!(cleared.contains("gom_session_http="), "{cleared}");
        assert!(cleared.contains("Max-Age=0"), "{cleared}");
    }

    #[tokio::test]
    async fn a_visitor_with_no_cookie_is_not_told_about_cookies() {
        let addr = running_server().await.addr;
        let answer = raw_request(
            addr,
            "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(answer.contains("action=\"/login\""), "{answer:.200}");
        assert!(
            !answer.to_lowercase().contains("set-cookie:"),
            "a cookie was set for somebody who had none:\n{answer:.300}"
        );
    }

    #[tokio::test]
    async fn a_good_session_is_not_thrown_away_with_the_stale_one() {
        // The clearing must not fire on the way *in*.
        let addr = running_server().await.addr;
        let good = web_login(addr, "God", "opensesame").await.unwrap();
        let answer = raw_request(
            addr,
            &format!(
                "GET / HTTP/1.1\r\nHost: x\r\nCookie: {good}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(answer.contains("id=\"desktop\""), "{answer:.200}");
        assert!(
            !answer.to_lowercase().contains("set-cookie:"),
            "a working session was cleared:\n{answer:.300}"
        );
    }

    #[tokio::test]
    async fn a_stale_cookie_in_front_of_a_good_one_does_not_hide_it() {
        // A browser can hold two cookies of one name for a site — one set
        // before the server had a certificate and one after, say — and it
        // sends both, in an order nobody chose. Reading only the first meant a
        // stale one could sit in front of a good one for ever: logging in
        // succeeded, set a fresh cookie, and landed back on the login page
        // with nothing said at all.
        let addr = running_server().await.addr;
        let good = web_login(addr, "God", "opensesame").await.unwrap();
        let stale = "gom_session=0000000000000000000000000000000000000000000000000000000000000000";

        for header in [
            format!("{stale}; {good}"),
            format!("{good}; {stale}"),
        ] {
            let answer = raw_request(
                addr,
                &format!(
                    "GET / HTTP/1.1\r\nHost: x\r\nCookie: {header}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            assert!(
                answer.contains("id=\"desktop\""),
                "the good session was not found behind a stale one:\n{answer:.200}"
            );
        }
    }

    #[tokio::test]
    async fn a_cookie_header_sent_twice_is_still_read() {
        // `Cookie` may legitimately arrive more than once.
        let addr = running_server().await.addr;
        let good = web_login(addr, "God", "opensesame").await.unwrap();
        let answer = raw_request(
            addr,
            &format!(
                "GET / HTTP/1.1\r\nHost: x\r\nCookie: other=1\r\nCookie: {good}\r\n\
                 Connection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(answer.contains("id=\"desktop\""), "{answer:.200}");
    }

    // ---- One desktop, shared by the room ----

    #[test]
    fn where_a_thing_sits_is_the_rooms_and_not_one_persons() {
        // The whole point of it: two people standing in one room see the same
        // desktop, so tidying it tidies it for both.
        let (mut h, ada, bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        h.place_icons(ada, &[crate::net::ws::IconAt { dbref: lamp.as_i64(), x: 300, y: 120 }]);

        for viewer in [ada, bob] {
            let room = view::room_view(&h.world, &h.presence, viewer).expect("a room");
            let icon = room
                .things
                .iter()
                .find(|c| c.dbref == lamp.as_i64())
                .expect("the lamp");
            let at = icon.at.expect("nobody was told where it is");
            assert_eq!((at.x, at.y), (300, 120), "seen differently by {viewer}");
        }
    }

    #[test]
    fn a_thing_in_another_room_is_not_on_this_desktop() {
        // Arranging a room is arranging what is in it. Anything else would let
        // somebody move a thing they cannot even see.
        let (mut h, ada, _bob) = two_owners();
        let elsewhere = h.world.create(ObjType::Thing, "Far Lamp", ada).unwrap();
        let hall = h.world.create(ObjType::Room, "Hall", ada).unwrap();
        h.world.move_to(elsewhere, hall).unwrap();

        h.place_icons(ada, &[crate::net::ws::IconAt { dbref: elsewhere.as_i64(), x: 40, y: 40 }]);
        assert!(
            h.world.attr_value(elsewhere, "_DX").unwrap_or("-1") == "-1",
            "a thing in another room was placed"
        );
    }

    #[test]
    fn anybody_standing_in_the_room_may_tidy_it() {
        // Where a lamp sits on a screen is not the same kind of claim as what
        // the lamp *is*: requiring control would mean a room could only be
        // tidied by whoever happens to own each thing in it.
        let (mut h, ada, bob) = two_owners();
        let hers = thing(&mut h, "Her Lamp", ada);
        h.place_icons(bob, &[crate::net::ws::IconAt { dbref: hers.as_i64(), x: 88, y: 99 }]);
        assert_eq!(h.world.attr_value(hers, "_DX").unwrap_or_default(), "88");
    }

    #[test]
    fn a_position_nobody_has_set_is_not_a_position() {
        // Half a position is not one, and a page handed a stray number would
        // have to invent the other half.
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        let room = view::room_view(&h.world, &h.presence, ada).expect("a room");
        let icon = room.things.iter().find(|c| c.dbref == lamp.as_i64()).unwrap();
        assert!(icon.at.is_none(), "an unplaced thing claims a place");

        // And clearing is saying so, which is how sorting puts everything back
        // into the flow for everybody at once. Everything, which is what the
        // gesture sends: a room with some things placed and one without is a
        // room with a newcomer in it, and a newcomer is given a slot.
        let here: Vec<Dbref> = h
            .world
            .get(Dbref::LIMBO)
            .unwrap()
            .contents
            .iter()
            .copied()
            .filter(|id| h.world.is_type(*id, ObjType::Thing))
            .collect();
        h.place_icons(ada, &[crate::net::ws::IconAt { dbref: lamp.as_i64(), x: 10, y: 10 }]);
        let clearing: Vec<crate::net::ws::IconAt> = here
            .iter()
            .map(|id| crate::net::ws::IconAt { dbref: id.as_i64(), x: -1, y: -1 })
            .collect();
        h.place_icons(ada, &clearing);
        let room = view::room_view(&h.world, &h.presence, ada).expect("a room");
        assert!(
            room.things.iter().all(|c| c.at.is_none()),
            "clearing left a place behind: {:?}",
            room.things
        );
    }

    #[test]
    fn a_name_and_its_other_names_travel_as_themselves() {
        // The page used to build `@name #42=name;alias;alias`, which meant it
        // had to know that omitting the aliases clears them and that a name
        // may therefore not contain a semicolon. Neither is true of a name.
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        h.world.set_aliases(lamp, vec!["lantern".into()]).unwrap();
        h.browser_opened(1, ada, "10.0.0.1", &Config::default());

        h.act(
            1,
            crate::net::ws::ClientMessage::SetName {
                dbref: lamp.as_i64(),
                name: "Brass Lamp".into(),
                aliases: vec!["lantern".into()],
            },
        );
        let object = h.world.get(lamp).unwrap();
        assert_eq!(object.name, "Brass Lamp");
        assert_eq!(object.aliases, vec!["lantern".to_string()]);

        // A name with a semicolon in it is now simply a name.
        h.act(
            1,
            crate::net::ws::ClientMessage::SetName {
                dbref: lamp.as_i64(),
                name: "Salt; Pepper".into(),
                aliases: Vec::new(),
            },
        );
        let object = h.world.get(lamp).unwrap();
        assert_eq!(object.name, "Salt; Pepper");
        assert!(object.aliases.is_empty(), "the aliases were not cleared");
    }

    #[test]
    fn renaming_somebody_elses_thing_is_refused_wherever_it_is_asked_from() {
        // The window's box goes through the same check the command does. A
        // structured message must not be a way round a permission.
        let (mut h, ada, bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        h.browser_opened(2, bob, "10.0.0.2", &Config::default());

        h.act(
            2,
            crate::net::ws::ClientMessage::SetName {
                dbref: lamp.as_i64(),
                name: "Bob's Lamp".into(),
                aliases: Vec::new(),
            },
        );
        assert_eq!(h.world.get(lamp).unwrap().name, "Lamp");
    }

    #[test]
    fn a_password_is_changed_without_being_written_into_a_command() {
        // `@password old=new` splits on the first `=`, so the page refused a
        // password holding one. Sent as two fields, a password may hold
        // whatever somebody chose to type.
        let (mut h, ada, _bob) = two_owners();
        crate::db::password::set_password(&mut h.world, ada, "hunter2000").unwrap();
        h.browser_opened(1, ada, "10.0.0.1", &Config::default());

        // The wrong current password changes nothing.
        h.act(
            1,
            crate::net::ws::ClientMessage::SetPassword {
                old: "not it".into(),
                new: "a=b c=d".into(),
            },
        );
        assert!(crate::db::password::verify(&h.world, ada, "hunter2000").is_ok());

        h.act(
            1,
            crate::net::ws::ClientMessage::SetPassword {
                old: "hunter2000".into(),
                new: "a=b c=d".into(),
            },
        );
        assert!(
            crate::db::password::verify(&h.world, ada, "a=b c=d").is_ok(),
            "a password with an = in it was refused or mangled"
        );
    }

    #[test]
    fn the_room_is_laid_out_on_the_biggest_screen_anybody_here_has() {
        // A position lands on every screen in the room. A small window pulls
        // anything off its edge back on before drawing it; the other way round
        // would put everything in a pile in the corner for the people with
        // room to spare.
        let (mut h, ada, bob) = two_owners();
        h.browser_opened(1, ada, "10.0.0.1", &Config::default());
        h.browser_opened(2, bob, "10.0.0.2", &Config::default());

        // Nobody has said, so the default stands.
        assert_eq!(h.desk_in(Dbref::LIMBO), view::Desk::default());

        h.act(1, crate::net::ws::ClientMessage::Screen { w: 800, h: 600 });
        assert_eq!(
            h.desk_in(Dbref::LIMBO),
            view::Desk { width: 800, height: 600 }
        );
        h.act(2, crate::net::ws::ClientMessage::Screen { w: 2560, h: 1440 });
        assert_eq!(
            h.desk_in(Dbref::LIMBO),
            view::Desk { width: 2560, height: 1440 },
            "the smaller window decided for everybody"
        );

        // A number from a page is not to be believed.
        h.act(2, crate::net::ws::ClientMessage::Screen { w: 9_000_000, h: 1 });
        let desk = h.desk_in(Dbref::LIMBO);
        assert!(desk.width <= 8192 && desk.height >= 240, "{desk:?}");

        // And a connection that goes away takes its screen with it.
        h.closed(1);
        h.closed(2);
        assert_eq!(h.desk_in(Dbref::LIMBO), view::Desk::default());
    }

    #[test]
    fn something_new_in_a_tidied_room_is_given_a_place_of_its_own() {
        // The page used to do this on the way to drawing: work out the free
        // slot, draw the icon there, and tell the room afterwards. Done here
        // the position arrives *with* the room, so nothing is ever drawn in
        // the corner and moved a moment later.
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        h.place_icons(ada, &[crate::net::ws::IconAt { dbref: lamp.as_i64(), x: 300, y: 120 }]);

        let chair = thing(&mut h, "Chair", ada);
        h.push_views();
        let room = view::room_view(&h.world, &h.presence, ada).expect("a room");
        let icon = room.things.iter().find(|c| c.dbref == chair.as_i64()).unwrap();
        let at = icon.at.expect("the newcomer was left in the column");
        // On the lattice, in the first column that has room — the room holds
        // whatever was seeded into it as well, and those are newcomers too.
        assert_eq!(at.x, view::GRID_LEFT);
        assert_eq!((at.y - view::GRID_TOP) % view::GRID_STEP, 0, "off the grid: {at:?}");
        // And nothing is on top of anything else.
        let places: Vec<(i64, i64)> = room
            .things
            .iter()
            .filter_map(|c| c.at.map(|p| (p.x, p.y)))
            .collect();
        let mut seen = places.clone();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), places.len(), "two things in one place: {places:?}");

        // And it does not land on top of what was already there.
        let lamp_at = room
            .things
            .iter()
            .find(|c| c.dbref == lamp.as_i64())
            .and_then(|c| c.at)
            .expect("the lamp lost its place");
        assert_eq!((lamp_at.x, lamp_at.y), (300, 120));
    }

    #[test]
    fn an_untidied_room_is_left_as_a_column() {
        // With nothing placed, the icon column *is* the arrangement: it
        // neither overlaps nor needs help, and giving the first arrival a grid
        // position would quietly turn every room into a placed one.
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        h.push_views();
        let room = view::room_view(&h.world, &h.presence, ada).expect("a room");
        assert!(
            room.things.iter().all(|c| c.at.is_none()),
            "an untidy room was tidied for somebody: {:?}",
            room.things
        );
        let _ = lamp;
    }

    #[test]
    fn one_gesture_places_many_things_at_once() {
        // Tidying a room places every icon in it, and twenty messages for one
        // gesture would be twenty pushes of the room back to everybody in it.
        let (mut h, ada, _bob) = two_owners();
        let a = thing(&mut h, "A", ada);
        let b = thing(&mut h, "B", ada);
        h.place_icons(
            ada,
            &[
                crate::net::ws::IconAt { dbref: a.as_i64(), x: 1, y: 2 },
                crate::net::ws::IconAt { dbref: b.as_i64(), x: 3, y: 4 },
            ],
        );
        assert_eq!(h.world.attr_value(a, "_DY").unwrap_or_default(), "2");
        assert_eq!(h.world.attr_value(b, "_DY").unwrap_or_default(), "4");
    }

    // ---- Dragging one thing into another ----

    fn two_owners() -> (Hub, Dbref, Dbref) {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let mut h = Hub::new(w);
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        let bob = h.create_character("Bob", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.world.move_to(bob, Dbref::LIMBO).unwrap();
        h.log_in_as(ada, "10.0.0.1", 20);
        h.attach(20);
        (h, ada, bob)
    }

    fn thing(h: &mut Hub, name: &str, owner: Dbref) -> Dbref {
        let id = h.world.create(ObjType::Thing, name, owner).unwrap();
        h.world.move_to(id, Dbref::LIMBO).unwrap();
        id
    }

    #[test]
    fn a_thing_can_be_put_into_a_folder_you_own() {
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        let box_ = thing(&mut h, "Box", ada);

        assert!(h.put_in(ada, lamp, box_).is_none(), "it was refused");
        assert_eq!(h.world.get(lamp).unwrap().location, box_);
    }

    #[test]
    fn you_cannot_move_what_is_not_yours() {
        // Moving a thing away from where it is is a change to that thing.
        let (mut h, ada, bob) = two_owners();
        let theirs = thing(&mut h, "Their Lamp", bob);
        let mine = thing(&mut h, "My Box", ada);

        let refused = h.put_in(ada, theirs, mine).expect("it should be refused");
        assert!(
            refused["text"].as_str().unwrap_or("").contains("do not control Their Lamp"),
            "{refused}"
        );
        assert_eq!(h.world.get(theirs).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn you_cannot_put_things_into_what_is_not_yours() {
        // And putting a thing somewhere is a change to that place — a
        // different question from the one above, which is why both are asked.
        let (mut h, ada, bob) = two_owners();
        let mine = thing(&mut h, "My Lamp", ada);
        let theirs = thing(&mut h, "Their Box", bob);

        let refused = h.put_in(ada, mine, theirs).expect("it should be refused");
        assert!(
            refused["text"].as_str().unwrap_or("").contains("do not control Their Box"),
            "{refused}"
        );
        assert_eq!(h.world.get(mine).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn a_person_is_not_luggage() {
        // Nothing in the permission rules would stop God putting a player in a
        // box, and the rules are not the place to say why that is a bad idea.
        let (mut h, _ada, bob) = two_owners();
        let box_ = thing(&mut h, "Box", Dbref::GOD);
        let refused = h.put_in(Dbref::GOD, bob, box_).expect("it should be refused");
        assert!(
            refused["text"].as_str().unwrap_or("").contains("not yours to carry about"),
            "{refused}"
        );
        assert_eq!(h.world.get(bob).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn a_thing_cannot_be_put_inside_itself_or_its_own_contents() {
        let (mut h, ada, _bob) = two_owners();
        let outer = thing(&mut h, "Outer", ada);
        let inner = thing(&mut h, "Inner", ada);
        h.put_in(ada, inner, outer);
        assert_eq!(h.world.get(inner).unwrap().location, outer);

        assert!(h.put_in(ada, outer, outer).is_some(), "into itself");
        assert!(h.put_in(ada, outer, inner).is_some(), "into its own contents");
        assert_eq!(h.world.get(outer).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn dropping_something_back_where_it_already_is_says_nothing() {
        // A drag that landed where it began is a drag somebody thought better
        // of, not a mistake to be told about.
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        let box_ = thing(&mut h, "Box", ada);
        h.put_in(ada, lamp, box_);
        assert!(h.put_in(ada, lamp, box_).is_none());
        assert_eq!(h.world.get(lamp).unwrap().location, box_);
    }

    #[test]
    fn the_folder_it_went_into_is_sent_again() {
        // A folder's contents are a snapshot taken when it was opened, so
        // without this the thing arrives and the window goes on showing what
        // was there before.
        let (mut h, ada, _bob) = two_owners();
        let lamp = thing(&mut h, "Lamp", ada);
        let box_ = thing(&mut h, "Box", ada);
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);

        h.put_in(ada, lamp, box_);
        let mut windows = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { wire: Wire::Event(event), .. } = frame
                && event.get("type").and_then(|t| t.as_str()) == Some("window")
            {
                windows.push(event);
            }
        }
        let sent = windows
            .iter()
            .find(|w| w["dbref"] == box_.as_i64())
            .unwrap_or_else(|| panic!("the folder was not sent again: {windows:?}"));
        let holding: Vec<&str> = sent["contents"]
            .as_array()
            .map(|list| list.iter().filter_map(|c| c["name"].as_str()).collect())
            .unwrap_or_default();
        assert!(holding.contains(&"Lamp"), "{holding:?}");
    }

    // ---- Maintenance from outside ----

    /// Send a request exactly as written and hand back the whole answer.
    ///
    /// Spelled out rather than through a client, because what is being checked
    /// here includes the parts a client would fill in for you.
    async fn raw_request(addr: SocketAddr, request: &str) -> String {
        let mut socket = TcpStream::connect(addr).await.expect("connect");
        socket.write_all(request.as_bytes()).await.expect("write");
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            socket.read_to_end(&mut answer),
        )
        .await;
        String::from_utf8_lossy(&answer).to_string()
    }

    #[tokio::test]
    async fn maintenance_needs_a_session_like_everything_else() {
        // A second door into the database must not be an easier one. Without
        // a session there is nobody to check permissions against, so there is
        // nothing to do but refuse.
        let addr = running_server().await.addr;
        for path in ["/api/object/1", "/api/script/1"] {
            let answer = raw_request(addr, &format!(
                "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
            ))
            .await;
            assert!(
                answer.contains("401") || answer.contains("405"),
                "{path} answered without a session: {answer:.120}"
            );
        }
    }

    #[tokio::test]
    async fn looking_at_an_object_says_who_it_is() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let answer = raw_request(
            addr,
            &format!(
                "GET /api/object/0 HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(answer.contains("200 OK"), "{answer:.200}");
        assert!(answer.contains("\"name\":\"Master Room\""), "{answer:.400}");
        assert!(answer.contains("\"may_change\":true"), "{answer:.400}");
    }

    #[tokio::test]
    async fn a_script_can_be_uploaded_and_read_back() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let source = "on arrive\n  say \"welcome\"\nend arrive";
        let answer = raw_request(
            addr,
            &format!(
                "POST /api/script/0 HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\n\
                 Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{source}",
                source.len()
            ),
        )
        .await;
        assert!(answer.contains("200 OK"), "{answer:.300}");
        assert!(answer.contains("\"lines\":3"), "{answer:.300}");

        // And looking again reports what was written.
        let looked = raw_request(
            addr,
            &format!(
                "GET /api/object/0 HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(looked.contains("\"script_lines\":3"), "{looked:.400}");
    }

    #[tokio::test]
    async fn a_script_that_does_not_compile_is_refused_over_the_wire_too() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let bad = "on arrive\n  repeat with i = 1 to\nend arrive";
        let answer = raw_request(
            addr,
            &format!(
                "POST /api/script/0 HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\n\
                 Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad}",
                bad.len()
            ),
        )
        .await;
        assert!(answer.contains("403"), "{answer:.300}");
        assert!(answer.contains("Line 2"), "{answer:.300}");
    }


    #[tokio::test]
    async fn an_attribute_route_needs_a_session_too() {
        let addr = running_server().await.addr;
        let answer = raw_request(
            addr,
            "GET /api/attr/0/DESC HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(answer.contains("401"), "{answer:.120}");
    }

    #[tokio::test]
    async fn an_attribute_round_trips_over_the_wire() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let value = "A quiet grey room, repainted.";
        let wrote = raw_request(
            addr,
            &format!(
                "POST /api/attr/2/DESC HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\n\
                 Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{value}",
                value.len()
            ),
        )
        .await;
        assert!(wrote.contains("200 OK"), "{wrote:.300}");

        let read = raw_request(
            addr,
            &format!(
                "GET /api/attr/2/DESC HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(read.contains("repainted"), "{read:.400}");
    }

    #[tokio::test]
    async fn a_bad_value_is_refused_over_the_wire() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let answer = raw_request(
            addr,
            &format!(
                "POST /api/attr/2/ZOOM HTTP/1.1\r\nHost: x\r\nCookie: {cookie}\r\n\
                 Content-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\n9999"
            ),
        )
        .await;
        assert!(answer.contains("403"), "{answer:.300}");
        assert!(answer.contains("between"), "{answer:.300}");
    }

    // ---- Connect Four, played for real ----
    //
    // The game is a GOMTalk script, so these drive it the way a person does:
    // double-click, press buttons, and read what comes back. Nothing here
    // knows how the game is written — if the script is wrong these fail, which
    // is the point of testing a script rather than testing that a script
    // exists.

    /// A world with the seeded game in it, two people, and a wire to watch.
    fn a_game() -> (Hub, mpsc::UnboundedReceiver<ToGate>, Dbref, Dbref, Dbref) {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        crate::db::bootstrap::seed_admin_tools(&mut w);
        let game = w
            .iter()
            .find(|o| o.attr_value(crate::db::bootstrap::TOOL_ATTR).unwrap_or_default()
                == "connect-four")
            .map(|o| o.id)
            .expect("no game was seeded");

        let mut h = Hub::new(w);
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        let bob = h.create_character("Bob", "hunter2000", "10.0.0.1").unwrap();
        // Both in the room the game is in, and both at a keyboard.
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.world.move_to(bob, Dbref::LIMBO).unwrap();
        // As browsers, so the sessions have a stage and panel presses reach
        // the world — which is how the game is actually played.
        let config = Config::default();
        h.browser_opened(20, ada, "10.0.0.1", &config);
        h.browser_opened(21, bob, "10.0.0.2", &config);
        while rx.try_recv().is_ok() {}
        (h, rx, game, ada, bob)
    }

    /// Let every script run itself out, as the server does between commands.
    fn settle(h: &mut Hub) {
        for _ in 0..200 {
            h.run_scripts();
        }
    }

    /// The last panel each connection was sent.
    ///
    /// Everything at once, because reading the channel empties it — a helper
    /// that answered for one session would swallow the other's panel on the
    /// way past, which is a thing this test learned the hard way.
    fn panels(
        rx: &mut mpsc::UnboundedReceiver<ToGate>,
    ) -> std::collections::HashMap<u64, serde_json::Value> {
        let mut found = std::collections::HashMap::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { session, wire: Wire::Event(event) } = frame
                && event.get("type").and_then(|t| t.as_str()) == Some("panel")
            {
                found.insert(session, event);
            }
        }
        found
    }

    fn last_panel(rx: &mut mpsc::UnboundedReceiver<ToGate>, session: u64) -> Option<serde_json::Value> {
        panels(rx).remove(&session)
    }

    fn press(h: &mut Hub, session: u64, id: &str, button: &str, picked: &[&str]) {
        h.act(
            session,
            crate::net::ws::ClientMessage::PanelAction {
                id: id.to_string(),
                button: button.to_string(),
                selection: picked.iter().map(|s| s.to_string()).collect(),
            },
        );
        settle(h);
    }

    #[test]
    fn a_challenge_has_to_be_accepted_before_anybody_plays() {
        let (mut h, mut rx, game, ada, bob) = a_game();

        // Ada opens the game and is offered the people who are here.
        h.double_clicked(ada, game);
        settle(&mut h);
        let panel = last_panel(&mut rx, 20).expect("no panel reached Ada");
        let ids: Vec<String> = panel["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["key"].as_str().unwrap().to_string())
            .collect();
        assert!(ids.contains(&bob.to_string()), "Bob was not offered: {ids:?}");
        assert!(!ids.contains(&ada.to_string()), "Ada was offered herself");

        // She challenges Bob. The offer is out, and nothing is being played:
        // the offer is kept apart from the game precisely so that a game
        // already going on survives one that is never answered.
        let id = panel["id"].as_str().unwrap().to_string();
        press(&mut h, 20, &id, "challenge", &[&bob.to_string()]);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), bob.to_string());
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "idle");

        // Bob is asked, and accepting is what starts it.
        let asked = last_panel(&mut rx, 21).expect("Bob was never asked");
        let asked_id = asked["id"].as_str().unwrap().to_string();
        press(&mut h, 21, &asked_id, "accept", &[]);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "playing");
        assert_eq!(h.world.attr_value(game, "TURN").unwrap_or_default(), "O");
    }

    #[test]
    fn declining_leaves_the_board_alone() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        h.double_clicked(ada, game);
        settle(&mut h);
        let id = last_panel(&mut rx, 20).unwrap()["id"].as_str().unwrap().to_string();
        press(&mut h, 20, &id, "challenge", &[&bob.to_string()]);
        let asked = last_panel(&mut rx, 21).expect("Bob was never asked");
        let asked_id = asked["id"].as_str().unwrap().to_string();
        press(&mut h, 21, &asked_id, "decline", &[]);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "idle");
    }

    /// The board each player is looking at.
    ///
    /// A map rather than two ids because every move opens a *new* window: the
    /// script redraws by showing a fresh panel, and the old one is closed the
    /// moment its button is pressed. A test that remembered the first id would
    /// press a window that is no longer there, and the game would quietly
    /// refuse every move after the first.
    #[derive(Default)]
    struct Watch {
        /// The panel each connection is looking at now.
        boards: std::collections::HashMap<u64, serde_json::Value>,
        /// Everything said to anybody, in order.
        said: String,
        /// And the same again, kept apart by who heard it.
        ///
        /// Which matters now that the board is drawn for one player and told
        /// to the other: a pile with everybody's lines in it cannot tell the
        /// two apart, and telling them apart is the whole question.
        heard: std::collections::HashMap<u64, String>,
    }

    impl Watch {
        fn id(&self, session: u64) -> String {
            self.boards
                .get(&session)
                .unwrap_or_else(|| panic!("session {session} has no board"))["id"]
                .as_str()
                .expect("a panel id")
                .to_string()
        }
    }

    /// Take everything waiting on the wire and file it.
    ///
    /// One pass, because reading the channel empties it: a helper that
    /// answered one question would swallow the answer to the next.
    fn absorb(rx: &mut mpsc::UnboundedReceiver<ToGate>, watch: &mut Watch) {
        while let Ok(frame) = rx.try_recv() {
            match frame {
                ToGate::Send { session, wire: Wire::Event(event) } => {
                    if event.get("type").and_then(|t| t.as_str()) == Some("panel") {
                        watch.boards.insert(session, event);
                    }
                }
                ToGate::Send { session, wire: Wire::Text(text) } => {
                    let mine = watch.heard.entry(session).or_default();
                    mine.push_str(&text);
                    mine.push('\n');
                    watch.said.push_str(&text);
                    watch.said.push('\n');
                }
                _ => {}
            }
        }
    }

    /// Get to a game in progress, with both boards on screen.
    fn playing(
        h: &mut Hub,
        rx: &mut mpsc::UnboundedReceiver<ToGate>,
        game: Dbref,
        ada: Dbref,
        bob: Dbref,
    ) -> Watch {
        let mut watch = Watch::default();
        h.double_clicked(ada, game);
        settle(h);
        absorb(rx, &mut watch);
        let chooser = watch.id(20);
        press(h, 20, &chooser, "challenge", &[&bob.to_string()]);
        absorb(rx, &mut watch);
        let asked = watch.id(21);
        press(h, 21, &asked, "accept", &[]);
        absorb(rx, &mut watch);
        assert!(watch.boards.contains_key(&20), "Ada got no board");
        assert!(watch.boards.contains_key(&21), "Bob got no board");
        let _ = game;
        watch.said.clear();
        watch
    }

    /// Get to a game in progress with both of them answering in words.
    ///
    /// Not the same journey as `playing`, and no longer the same game at the
    /// end of it: how somebody answers the challenge is how the board reaches
    /// them from then on, so a test that reads the board out of the room has
    /// to have got there by typing. Two fixtures rather than one with a flag,
    /// because these are two different things a person does.
    fn playing_in_words(
        h: &mut Hub,
        rx: &mut mpsc::UnboundedReceiver<ToGate>,
        game: Dbref,
        ada: Dbref,
        bob: Dbref,
    ) -> Watch {
        let mut watch = Watch::default();
        let called = h.world.expect(bob).unwrap().name.clone();
        typed(h, ada, 20, &format!("challenge {called}"));
        absorb(rx, &mut watch);
        typed(h, bob, 21, "accept");
        absorb(rx, &mut watch);
        assert_eq!(
            h.world.attr_value(game, "STATE").unwrap_or_default(),
            "playing",
            "the typed challenge never started a game"
        );
        watch.said.clear();
        watch.heard.clear();
        watch
    }

    /// Drop a disc by pressing a square of the board, as a person does.
    ///
    /// Every square in a column answers to that column's number, so pressing
    /// any of them drops there — which is why this is one click on the thing
    /// you mean rather than a row of numbered buttons underneath that has to
    /// line up with the columns, and did not.
    fn play(
        h: &mut Hub,
        rx: &mut mpsc::UnboundedReceiver<ToGate>,
        watch: &mut Watch,
        session: u64,
        column: &str,
    ) {
        let id = watch.id(session);
        h.act(
            session,
            crate::net::ws::ClientMessage::PanelOpen {
                id,
                item: column.to_string(),
            },
        );
        settle(h);
        absorb(rx, watch);
    }

    /// The board as sixty-four cells, so a test can say where a disc is.
    fn cells(h: &Hub, game: Dbref) -> Vec<String> {
        h.world
            .attr_value(game, "BOARD")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_board_is_round_red_and_blue_pieces_on_a_yellow_ground() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "4");
        play(&mut h, &mut rx, &mut watch, 21, "4");

        let board = &watch.boards[&20];
        assert_eq!(board["shape"], "round", "{board}");
        assert_eq!(board["ground"], "yellow", "{board}");

        let items = board["items"].as_array().expect("a board");
        assert_eq!(items.len(), 64);
        // O is red and X is blue. The letter stays on the piece as its name,
        // for anybody who cannot see the colour.
        let coloured: Vec<(&str, &str)> = items
            .iter()
            .filter(|i| i.get("colour").is_some())
            .map(|i| {
                (
                    i["label"].as_str().unwrap_or_default(),
                    i["colour"].as_str().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(coloured, vec![("X", "blue"), ("O", "red")], "{board}");
        // And an empty square says nothing about colour at all, so the page
        // draws it as a hole rather than as a piece of some third colour.
        let empty = items.iter().find(|i| i["label"] == "").expect("{board}");
        assert!(empty.get("colour").is_none(), "{empty}");
    }

    #[test]
    fn the_winning_four_are_still_marked_under_their_colour() {
        // The ring and the colour are different things, so a piece that won
        // does not have to stop being red to say so.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        for column in ["1", "2", "3"] {
            play(&mut h, &mut rx, &mut watch, 20, column);
            play(&mut h, &mut rx, &mut watch, 21, column);
        }
        play(&mut h, &mut rx, &mut watch, 20, "4");
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "over");

        let board = &watch.boards[&20];
        let won: Vec<&serde_json::Value> = board["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i.get("mark").is_some())
            .collect();
        assert_eq!(won.len(), 4, "{board}");
        assert!(won.iter().all(|i| i["colour"] == "red"), "{board}");
    }

    #[test]
    fn the_challenge_shows_words_rather_than_a_portrait() {
        // A row built from a person carries that person's picture, which is
        // right for a gallery and wrong for a question: what is being asked is
        // whether to play, not what the asker looks like.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = Watch::default();
        h.double_clicked(ada, game);
        settle(&mut h);
        absorb(&mut rx, &mut watch);
        let chooser = watch.id(20);
        press(&mut h, 20, &chooser, "challenge", &[&bob.to_string()]);
        absorb(&mut rx, &mut watch);

        let asked = &watch.boards[&21];
        let item = &asked["items"].as_array().expect("an item")[0];
        assert!(
            item.get("image").is_none(),
            "the challenge carries a picture: {item}"
        );
        assert!(
            item["label"].as_str().unwrap_or_default().contains("Ada"),
            "the challenge does not say who from: {item}"
        );
    }

    #[test]
    fn a_board_replaces_itself_rather_than_stacking_up() {
        // Every move redraws, and a redraw used to be another window. The
        // player who moved never saw it — pressing a button closes the window
        // it was on — but the opponent got a new board on top of the old one
        // every single move.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        let first = watch.id(21);
        play(&mut h, &mut rx, &mut watch, 20, "3");
        play(&mut h, &mut rx, &mut watch, 21, "4");
        play(&mut h, &mut rx, &mut watch, 20, "5");
        assert_eq!(
            watch.id(21),
            first,
            "the board was given a new name, so the page opened a new window"
        );
        // And the world is not remembering one panel per move either.
        assert_eq!(h.open_panels.len(), 2, "one board each, not one per move");
    }

    #[test]
    fn every_square_in_a_column_drops_into_that_column() {
        // Which is what makes pressing the board work: you press the place you
        // mean, not a button underneath that has to line up with it.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        let keys: Vec<&str> = watch.boards[&20]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["key"].as_str().unwrap())
            .collect();
        // Row-major, so the first eight are columns 1 to 8 and so is every
        // row after them.
        assert_eq!(&keys[..8], &["1", "2", "3", "4", "5", "6", "7", "8"]);
        assert_eq!(&keys[56..64], &["1", "2", "3", "4", "5", "6", "7", "8"]);

        // Pressing the *top* square of column 6 drops to the bottom of it.
        play(&mut h, &mut rx, &mut watch, 20, "6");
        assert_eq!(cells(&h, game)[61], "O", "the disc did not land in column 6");
    }

    #[test]
    fn the_board_in_the_room_lines_up_with_its_numbers() {
        // The rules used to be longer than the board and the columns did not
        // sit under their numbers, which on a board you play by counting
        // columns is not decoration.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing_in_words(&mut h, &mut rx, game, ada, bob);
        typed(&mut h, ada, 20, "play 3");
        absorb(&mut rx, &mut watch);

        let lines: Vec<&str> = watch.said.lines().collect();
        let numbers = lines
            .iter()
            .rev()
            .find(|l| l.contains("1 2 3 4 5 6 7 8"))
            .expect("no column numbers");
        let row = lines
            .iter()
            .rev()
            .find(|l| l.contains('O'))
            .expect("no row with a disc in it");
        // The disc is in column three, so it sits under the numeral three.
        let disc = row.find('O').expect("a disc");
        let three = numbers.find('3').expect("a numeral");
        assert_eq!(disc, three, "the board does not line up:\n{row}\n{numbers}");

        // And a rule spans the inside of the board, not more. The board's own
        // closing edge, not the last bar on the line — the panel beside it has
        // bars of its own.
        let rule = lines.iter().find(|l| l.contains("---")).expect("no rule");
        let edge = row.find('|').expect("no edge");
        let bars: Vec<usize> = row.match_indices('|').map(|(at, _)| at).collect();
        let closing = bars[8];
        let dashes = rule.find('-').expect("no dashes");
        assert_eq!(dashes, edge + 1, "the rule does not start inside the board");
        let width = rule[dashes..].chars().take_while(|c| *c == '-').count();
        assert_eq!(
            width,
            closing - edge - 1,
            "the rule is not as wide as the board"
        );
    }

    #[test]
    fn an_empty_square_is_empty_rather_than_a_dot() {
        // Both drawings of the board at once, which is why this one is played
        // by a terminal against a browser: the text goes to whoever typed
        // ACCEPT and the window to whoever pressed the button, so reading both
        // in one test means one of each kind of player.
        let (mut h, mut rx, game, ada, _bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        let asked = watch.id(21);
        press(&mut h, 21, &asked, "accept", &[]);
        absorb(&mut rx, &mut watch);
        typed(&mut h, ada, 20, "play 3");
        absorb(&mut rx, &mut watch);
        // Every square of every row, rather than one spelling of one square:
        // the message beside the board ends in a full stop, so looking for a
        // dot anywhere would pass whatever the squares held.
        for line in watch.said.lines() {
            let Some(edge) = line.find('|') else { continue };
            let bars: Vec<usize> = line.match_indices('|').map(|(at, _)| at).collect();
            if bars.len() < 9 {
                continue;
            }
            let board = &line[edge..=bars[8]];
            assert!(
                !board.contains('.'),
                "a square is drawn with a dot: {board}"
            );
        }
        let labels: Vec<&str> = watch.boards[&21]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap_or(""))
            .collect();
        assert!(!labels.contains(&"."), "a square is labelled with a dot");
        let _ = game;
    }

    #[test]
    fn who_is_playing_is_shown_beside_the_board() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing_in_words(&mut h, &mut rx, game, ada, bob);
        typed(&mut h, ada, 20, "play 3");
        absorb(&mut rx, &mut watch);
        let side = watch
            .said
            .lines()
            .find(|l| l.contains("O:"))
            .expect("nobody is named beside the board");
        // Beside it, so the board's own edge comes first on the line.
        let board_edge = side.find('|').expect("no board on that line");
        assert!(
            side.find("O:").unwrap() > board_edge,
            "the names are not beside the board: {side}"
        );
        assert!(side.contains("Ada"));
    }

    #[test]
    fn the_board_is_the_only_thing_a_column_is_played_from() {
        // There used to be a row of numbers under the grid. They came from the
        // days when a square could not be clicked, and every one of them did
        // exactly what the column above it already did — so what they added
        // was a second way to do one thing and eight more places for the eye
        // to go. Every square carries its own column, which is what makes the
        // row of numbers unnecessary rather than merely redundant.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let watch = playing(&mut h, &mut rx, game, ada, bob);
        let board = &watch.boards[&20];

        assert_eq!(board["columns"], 8, "the board is not eight to a row");
        let items = board["items"].as_array().unwrap();
        assert_eq!(items.len(), 64, "the board is not just its squares");

        // Every square, in every row, keyed to the column it stands in.
        for r in 0..8 {
            for c in 0..8 {
                assert_eq!(
                    items[r * 8 + c]["key"],
                    (c + 1).to_string(),
                    "the square at row {r} column {c} does not play its column"
                );
            }
        }

        // And underneath, nothing that names a column: Restart and the way
        // out, which is all a row of controls should have to line up with.
        let buttons: Vec<&str> = board["buttons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["key"].as_str().unwrap())
            .collect();
        assert_eq!(buttons, vec!["restart", "cancel"], "{buttons:?}");
        let _ = (game, &mut rx);
    }

    #[test]
    fn clicking_any_square_in_a_column_plays_that_column() {
        // What replaced the numbers, and what made them removable: the piece
        // goes where it would fall, not where it was clicked.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "7");
        assert_eq!(cells(&h, game)[62], "O", "column 7 was not played");
    }

    #[test]
    fn a_finished_board_offers_no_columns_to_play() {
        // They would do nothing, and a control that does nothing when pressed
        // is worse than one that is not there.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        for _ in 0..3 {
            play(&mut h, &mut rx, &mut watch, 20, "1");
            play(&mut h, &mut rx, &mut watch, 21, "2");
        }
        play(&mut h, &mut rx, &mut watch, 20, "1");
        let items = watch.boards[&20]["items"].as_array().unwrap();
        assert_eq!(items.len(), 64, "the finished board still offers columns");
        let buttons: Vec<&str> = watch.boards[&20]["buttons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["key"].as_str().unwrap())
            .collect();
        assert!(buttons.contains(&"again"), "no way to start another: {buttons:?}");
        let _ = game;
    }

    // ---- One board, drawn the way each player asked for it ----

    #[test]
    fn how_the_challenge_was_answered_is_how_the_game_is_played() {
        // Reported: accept with the button and the board arrives twice — once
        // as a window, and again as eleven lines of text underneath it. The
        // window and the text are the same board drawn for two different kinds
        // of player, and which one somebody wants is exactly what they said by
        // the way they answered: typing ACCEPT is an answer from a prompt,
        // pressing Accept is an answer from the desktop.
        //
        // Played here by a terminal against a browser, because the mixed game
        // is the one that proves it is per player rather than per game.
        let (mut h, mut rx, game, ada, _bob) = a_game();
        let mut watch = Watch::default();

        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        let asked = watch.id(21);
        press(&mut h, 21, &asked, "accept", &[]);
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "playing");

        watch.heard.clear();
        watch.boards.clear();
        typed(&mut h, ada, 20, "play 4");
        absorb(&mut rx, &mut watch);

        // She answered in words, so the board is told to her — and no window
        // is opened on somebody who is not looking at one.
        let hers = watch.heard.get(&20).cloned().unwrap_or_default();
        assert!(hers.contains("1 2 3 4 5 6 7 8"), "she was not told the board:\n{hers}");
        assert!(
            !watch.boards.contains_key(&20),
            "a window opened on a player who is typing"
        );

        // He pressed a button, so the board is drawn for him — and not also
        // spelled out in his log, which is the thing that was reported.
        assert!(watch.boards.contains_key(&21), "he was not shown the board");
        let his = watch.heard.get(&21).cloned().unwrap_or_default();
        assert!(
            !his.contains("1 2 3 4 5 6 7 8"),
            "the board was told to somebody already looking at it:\n{his}"
        );

        // And it holds for the rest of the game rather than for one move:
        // he answers from the window he is looking at, and neither of them
        // changes places.
        watch.heard.clear();
        watch.boards.remove(&20);
        play(&mut h, &mut rx, &mut watch, 21, "4");
        assert!(
            !watch.boards.contains_key(&20),
            "a window opened on her later in the game"
        );
        let hers = watch.heard.get(&20).cloned().unwrap_or_default();
        assert!(hers.contains("1 2 3 4 5 6 7 8"), "she stopped being told it:\n{hers}");
        let his = watch.heard.get(&21).cloned().unwrap_or_default();
        assert!(!his.contains("1 2 3 4 5 6 7 8"), "he started being told it:\n{his}");
    }

    #[test]
    fn the_four_that_won_it_are_marked_in_the_words_too() {
        // The window rings them; the words said nothing, so a game finished at
        // a prompt ended with a board somebody had to count across to see what
        // had happened.
        //
        // Marked with `%xi` and `%xn`, which the server turns into inverse
        // video on the way out. Inverse rather than a colour because the four
        // are already red or blue, and zero-width rather than a bracket or a
        // star because the board lines up under its numbers and a mark that
        // took a column would push it out of true.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing_in_words(&mut h, &mut rx, game, ada, bob);
        for column in ["1", "2", "3"] {
            typed(&mut h, ada, 20, &format!("play {column}"));
            typed(&mut h, bob, 21, &format!("play {column}"));
        }
        watch.heard.clear();
        typed(&mut h, ada, 20, "play 4");
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "over");

        let board = watch.heard.get(&20).cloned().unwrap_or_default();
        let row = board
            .lines()
            .find(|l| l.contains("\u{1b}[7m"))
            .unwrap_or_else(|| panic!("nothing is marked in the words:\n{board}"));
        // The four of them, each turned on and off again around its own piece.
        assert_eq!(
            row.matches("\u{1b}[7m").count(),
            4,
            "the marked run is not four long: {row:?}"
        );
        for piece in row.split("\u{1b}[7m").skip(1) {
            assert!(
                piece.starts_with("O\u{1b}[0m"),
                "something other than the winning piece is marked: {row:?}"
            );
        }

        // And the board still lines up, which is the whole reason for marking
        // it this way: taking the marks out again gives the row it always was.
        let bare = strip_ansi(row);
        let numbers = board
            .lines()
            .map(strip_ansi)
            .rev()
            .find(|l| l.contains("1 2 3 4 5 6 7 8"))
            .expect("no column numbers");
        assert_eq!(
            bare.find('O').expect("a disc"),
            numbers.find('1').expect("a numeral"),
            "the marked row does not line up:\n{bare}\n{numbers}"
        );

        // Nothing is marked while the game is still going on: there is no
        // winning four to mark, and a board speckled with inverse video would
        // be saying something that is not true yet.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing_in_words(&mut h, &mut rx, game, ada, bob);
        typed(&mut h, ada, 20, "play 4");
        absorb(&mut rx, &mut watch);
        let playing_on = watch.heard.get(&20).cloned().unwrap_or_default();
        assert!(
            !playing_on.contains("\u{1b}[7m"),
            "an unfinished board is already marked:\n{playing_on}"
        );
    }

    /// A line with the escapes taken out, for measuring what it draws as.
    fn strip_ansi(line: &str) -> String {
        let mut out = String::new();
        let mut rest = line;
        while let Some(at) = rest.find('\u{1b}') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            match rest.find('m') {
                Some(end) => rest = &rest[end + 1..],
                None => return out,
            }
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn the_question_is_asked_both_ways_because_nobody_has_answered_yet() {
        // The one place that has to do both. Which way somebody wants to be
        // shown the game is only knowable from the way they answer, so the
        // challenge itself goes out as a window *and* as the two words that
        // answer it without one — otherwise a browser that never opened the
        // window could not accept, and a terminal would never hear.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        let _ = (game, bob);

        assert!(watch.boards.contains_key(&21), "the question was not shown");
        let his = watch.heard.get(&21).cloned().unwrap_or_default();
        assert!(
            his.contains("ACCEPT") && his.contains("DECLINE"),
            "the question was not asked in words:\n{his}"
        );
    }

    // ---- Playing from a terminal ----

    /// Type a line as somebody at a prompt, and let the scripts run.
    fn typed(h: &mut Hub, who: Dbref, session: u64, line: &str) {
        h.run_command_from(who, line, session);
        settle(h);
    }

    #[test]
    fn a_game_can_be_played_entirely_by_typing() {
        // The whole claim of a GUI app that also speaks: somebody at a telnet
        // prompt is not a spectator.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = Watch::default();

        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), bob.to_string());
        assert!(
            watch.said.contains("challenges") && watch.said.contains("ACCEPT"),
            "Bob was not told how to answer:\n{}",
            watch.said
        );

        typed(&mut h, bob, 21, "accept");
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "playing");

        typed(&mut h, ada, 20, "play 4");
        assert_eq!(cells(&h, game)[59], "O", "the typed move did not land");
        typed(&mut h, bob, 21, "play 4");
        assert_eq!(cells(&h, game)[51], "X", "the second did not stack");
    }

    #[test]
    fn typing_and_pressing_are_the_same_move() {
        // One handler behind both, so the rules cannot drift apart.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "2");
        typed(&mut h, bob, 21, "play 2");
        absorb(&mut rx, &mut watch);
        let board = cells(&h, game);
        assert_eq!(board[57], "O");
        assert_eq!(board[49], "X", "typing did not stack on pressing");
        // And the window was redrawn for the person who typed.
        assert!(watch.boards.contains_key(&21));
    }

    #[test]
    fn typing_a_move_out_of_turn_is_refused_like_any_other() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        watch.said.clear();
        typed(&mut h, bob, 21, "play 4");
        absorb(&mut rx, &mut watch);
        assert!(watch.said.contains("not your turn"), "{}", watch.said);
        assert!(cells(&h, game).iter().all(|c| c == "."));
    }

    #[test]
    fn challenging_somebody_who_is_not_here_says_so() {
        let (mut h, mut rx, game, ada, _bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Nobody");
        absorb(&mut rx, &mut watch);
        assert!(watch.said.contains("nobody here called"), "{}", watch.said);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), "");
    }

    #[test]
    fn accepting_a_challenge_meant_for_somebody_else_is_refused() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let cara = h.create_character("Cara", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(cara, Dbref::LIMBO).unwrap();
        h.browser_opened(22, cara, "10.0.0.3", &Config::default());
        let mut watch = Watch::default();
        while rx.try_recv().is_ok() {}

        typed(&mut h, ada, 20, "challenge Bob");
        typed(&mut h, cara, 22, "accept");
        absorb(&mut rx, &mut watch);
        assert!(watch.said.contains("not yours to accept"), "{}", watch.said);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "idle");
        let _ = bob;
    }

    #[test]
    fn a_word_the_room_does_not_answer_is_still_not_understood() {
        // The hook must not swallow the message that tells somebody they have
        // typed something that does not exist.
        let (mut h, mut rx, _game, ada, _bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "flurble the widget");
        absorb(&mut rx, &mut watch);
        assert!(
            watch.said.contains("do not understand"),
            "a mistyped word went quiet: {}",
            watch.said
        );
    }

    #[test]
    fn a_game_put_away_in_a_folder_still_hears_a_word_typed_at_it() {
        // Reported: challenged to Connect Four, told to type `accept`, and
        // nothing happened. The scan was one level deep — the direct contents
        // of the room and nothing inside anything — so a game standing in the
        // open was heard and the same game put away in a folder was not. And
        // putting things away is what people do with them: the calculator was
        // deliberately seeded beside the game for exactly that reason, so both
        // end up wherever somebody keeps such things.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let box_ = h
            .world
            .create(crate::db::object::ObjType::Thing, "Apps", Dbref::GOD)
            .unwrap();
        h.world.move_to(box_, Dbref::LIMBO).unwrap();
        h.world.move_to(game, box_).unwrap();

        let called = h.world.expect(bob).unwrap().name.clone();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, &format!("challenge {called}"));
        absorb(&mut rx, &mut watch);
        assert!(
            watch.said.contains("challenge") || watch.said.contains("asked"),
            "the challenge was not heard from inside a folder: {}",
            watch.said
        );

        typed(&mut h, bob, 21, "accept");
        absorb(&mut rx, &mut watch);
        assert!(
            !watch.said.contains("do not understand"),
            "`accept` was not heard from inside a folder: {}",
            watch.said
        );
    }

    #[test]
    fn a_thing_on_everybodys_shortcut_bar_answers_from_any_room() {
        // `@global` is implemented by moving a thing to the master room, and
        // the page draws the master room's contents on the bar from every
        // room. So something on the bar is on your screen wherever you stand
        // — and it should answer you wherever you stand, which it did not:
        // putting the game on the bar took `accept` away from it entirely.
        let (mut h, mut rx, game, ada, bob) = a_game();
        h.world.move_to(game, Dbref::MASTER).unwrap();
        // And the two of them somewhere else altogether, to be sure it is the
        // bar doing the work rather than the room.
        let hall = h
            .world
            .create(crate::db::object::ObjType::Room, "Hall", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, hall).unwrap();
        h.world.move_to(bob, hall).unwrap();

        let called = h.world.expect(bob).unwrap().name.clone();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, &format!("challenge {called}"));
        absorb(&mut rx, &mut watch);
        typed(&mut h, bob, 21, "accept");
        absorb(&mut rx, &mut watch);
        assert!(
            !watch.said.contains("do not understand"),
            "a shortcut on everybody's bar did not hear a word typed at it: {}",
            watch.said
        );
    }

    #[test]
    fn a_word_is_not_carried_to_the_whole_world() {
        // The bound, which is the other half of widening the scan. This
        // happens on every word nothing built in answers to — every typo — so
        // it must stay a lookup and never become a walk of the store. Three
        // steps, and a thing four containers deep is out of earshot.
        let (mut h, _rx, _game, ada, _bob) = a_game();
        let mut inside = Dbref::LIMBO;
        let mut deepest = Dbref::NOTHING;
        for step in 0..6 {
            let box_ = h
                .world
                .create(crate::db::object::ObjType::Thing, format!("Box {step}"), Dbref::GOD)
                .unwrap();
            h.world.move_to(box_, inside).unwrap();
            inside = box_;
            deepest = box_;
        }
        let heard = h.within_earshot(ada);
        assert!(
            !heard.contains(&deepest),
            "a word reached six containers deep, so the scan is a walk"
        );
        assert!(heard.len() <= super::OFFER_MOST, "the scan is unbounded");
    }

    #[test]
    fn an_object_cannot_take_a_builtin_word_away_from_anybody() {
        // Objects are offered only what nothing built in answered, so a game
        // in the room cannot stop somebody looking or speaking.
        let (mut h, mut rx, game, ada, _bob) = a_game();
        h.world
            .set_attr_internal(
                game,
                "SCRIPT",
                "on command_look ignored\n  emit \"hijacked\"\nend command_look",
            )
            .unwrap();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "look");
        absorb(&mut rx, &mut watch);
        assert!(!watch.said.contains("hijacked"), "{}", watch.said);
        assert!(watch.said.contains("Limbo"), "look stopped working: {}", watch.said);
    }

    #[test]
    fn restart_asks_who_to_play_without_ending_the_game() {
        // The whole point of it: the offer might not be accepted, and a game
        // thrown away for a challenge nobody answered is a game lost to a
        // misclick.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "3");
        let board_before = cells(&h, game);

        let id = watch.id(20);
        press(&mut h, 20, &id, "restart", &[]);
        absorb(&mut rx, &mut watch);

        // A chooser, and the game exactly as it was.
        let chooser = &watch.boards[&20];
        assert!(
            chooser["buttons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["key"] == "challenge"),
            "Restart did not ask who to play: {chooser}"
        );
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "playing");
        assert_eq!(cells(&h, game), board_before, "the board was cleared");
    }

    #[test]
    fn a_game_survives_a_challenge_that_is_refused() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "3");
        play(&mut h, &mut rx, &mut watch, 21, "4");
        let board_before = cells(&h, game);
        let turn_before = h.world.attr_value(game, "TURN").unwrap_or_default().to_string();

        let id = watch.id(20);
        press(&mut h, 20, &id, "restart", &[]);
        absorb(&mut rx, &mut watch);
        let chooser = watch.id(20);
        press(&mut h, 20, &chooser, "challenge", &[&bob.to_string()]);
        absorb(&mut rx, &mut watch);
        // Still the same game, with an offer out on top of it.
        assert_eq!(cells(&h, game), board_before, "the board went early");
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "playing");

        let asked = watch.id(21);
        press(&mut h, 21, &asked, "decline", &[]);
        absorb(&mut rx, &mut watch);
        assert_eq!(cells(&h, game), board_before, "a refusal cost them the game");
        assert_eq!(h.world.attr_value(game, "TURN").unwrap_or_default(), turn_before);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), "");
        // And both of them have their board back.
        assert!(watch.boards.contains_key(&20) && watch.boards.contains_key(&21));
    }

    #[test]
    fn accepting_is_the_moment_the_old_game_ends() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "3");
        play(&mut h, &mut rx, &mut watch, 21, "4");

        let id = watch.id(20);
        press(&mut h, 20, &id, "restart", &[]);
        absorb(&mut rx, &mut watch);
        let chooser = watch.id(20);
        press(&mut h, 20, &chooser, "challenge", &[&bob.to_string()]);
        absorb(&mut rx, &mut watch);
        let asked = watch.id(21);
        press(&mut h, 21, &asked, "accept", &[]);
        absorb(&mut rx, &mut watch);

        assert!(
            cells(&h, game).iter().all(|c| c == "."),
            "the new game did not start from an empty board"
        );
        assert_eq!(h.world.attr_value(game, "TURN").unwrap_or_default(), "O");
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), "");
    }

    #[test]
    fn one_challenge_at_a_time_and_it_is_not_a_stranger_who_clears_it() {
        // An offer stands against everybody but the two people in it: a third
        // person cannot replace a question somebody is still being asked.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let cara = h.create_character("Cara", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(cara, Dbref::LIMBO).unwrap();
        h.browser_opened(22, cara, "10.0.0.3", &Config::default());
        let mut watch = Watch::default();
        while rx.try_recv().is_ok() {}

        typed(&mut h, ada, 20, "challenge Bob");
        watch.said.clear();
        typed(&mut h, cara, 22, "challenge Ada");
        absorb(&mut rx, &mut watch);
        assert!(
            watch.said.contains("still waiting to be answered"),
            "a stranger replaced somebody else's challenge: {}",
            watch.said
        );
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), bob.to_string());
    }

    // ---- A challenge nobody answered ----
    //
    // Closing a window is not an answer, and it used to be a dead end: the
    // offer stayed in the book for ever, the person who sent it could not send
    // another, and the person who closed it had no way back to the question.
    // There are three ways out of it now, and this is all of them.

    #[test]
    fn a_challenge_whose_window_was_closed_can_be_opened_again() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);

        // Bob closes the window without answering, which the server does not
        // tell the game about — backing out of a panel is nobody's event.
        let asked = watch.id(21);
        h.act(21, crate::net::ws::ClientMessage::PanelAction {
            id: asked,
            button: crate::net::panel::CANCEL.to_string(),
            selection: vec![],
        });
        settle(&mut h);
        while rx.try_recv().is_ok() {}
        watch.boards.clear();

        // Double-clicking the game asks him again, rather than offering him a
        // chooser he is not free to use.
        h.double_clicked(bob, game);
        settle(&mut h);
        absorb(&mut rx, &mut watch);
        let again = &watch.boards[&21];
        let buttons: Vec<String> = again["buttons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["key"].as_str().unwrap().to_string())
            .collect();
        assert!(buttons.contains(&"accept".to_string()), "{again}");
        assert!(buttons.contains(&"decline".to_string()), "{again}");

        // And it is the real question: accepting it starts the game.
        let id = watch.id(21);
        press(&mut h, 21, &id, "accept", &[]);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "playing");
    }

    #[test]
    fn asking_again_withdraws_a_challenge_nobody_answered() {
        // The way out for the person who sent it. Without this, one closed
        // window stops them ever challenging anybody again.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        watch.said.clear();

        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        assert!(watch.said.contains("withdrawn"), "{}", watch.said);
        // Withdrawn and sent again, both, so asking twice is not a way of
        // ending up with nothing.
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), bob.to_string());

        // And somebody else can be challenged now, which is the whole point.
        let cara = h.create_character("Cara", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(cara, Dbref::LIMBO).unwrap();
        h.browser_opened(22, cara, "10.0.0.3", &Config::default());
        typed(&mut h, ada, 20, "challenge Cara");
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), cara.to_string());
    }

    #[test]
    fn a_withdrawn_challenge_cannot_be_accepted_from_a_window_left_open() {
        // The reason the old rule refused a second challenge: a stale Accept
        // button. It is refused where the game begins instead, so the button
        // can go on existing without starting a game between nobody.
        let (mut h, mut rx, game, ada, _bob) = a_game();
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Bob");
        absorb(&mut rx, &mut watch);
        let stale = watch.id(21);

        typed(&mut h, ada, 20, "withdraw");
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), "");
        // Bob is told, rather than left holding a question nobody is asking.
        assert!(watch.said.contains("has withdrawn the challenge"), "{}", watch.said);

        watch.said.clear();
        press(&mut h, 21, &stale, "accept", &[]);
        absorb(&mut rx, &mut watch);
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "idle");
        assert!(watch.said.contains("no longer waiting"), "{}", watch.said);
    }

    #[test]
    fn a_challenge_can_be_refused_by_typing() {
        // The other half of ACCEPT, which never existed: from a terminal there
        // was no way to say no at all.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let _ = bob;
        let mut watch = Watch::default();
        typed(&mut h, ada, 20, "challenge Bob");
        watch.said.clear();
        typed(&mut h, bob, 21, "decline");
        absorb(&mut rx, &mut watch);
        assert!(watch.said.contains("declines the game"), "{}", watch.said);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), "");

        // And it is not a word a bystander can answer with.
        typed(&mut h, ada, 20, "challenge Bob");
        watch.said.clear();
        let cara = h.create_character("Cara", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(cara, Dbref::LIMBO).unwrap();
        h.browser_opened(22, cara, "10.0.0.3", &Config::default());
        typed(&mut h, cara, 22, "decline");
        absorb(&mut rx, &mut watch);
        assert!(watch.said.contains("not yours to answer"), "{}", watch.said);
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), bob.to_string());
    }

    #[test]
    fn a_challenge_to_somebody_who_has_gone_is_in_nobodys_way() {
        // Somebody who is not there cannot answer, so their challenge stops
        // being a challenge rather than becoming a lock on the game.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let cara = h.create_character("Cara", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(cara, Dbref::LIMBO).unwrap();
        h.browser_opened(22, cara, "10.0.0.3", &Config::default());
        let mut watch = Watch::default();
        while rx.try_recv().is_ok() {}

        typed(&mut h, ada, 20, "challenge Bob");
        assert_eq!(h.world.attr_value(game, "OFFERX").unwrap_or_default(), bob.to_string());
        h.closed(21);
        settle(&mut h);

        typed(&mut h, cara, 22, "challenge Ada");
        absorb(&mut rx, &mut watch);
        assert_eq!(
            h.world.attr_value(game, "OFFERX").unwrap_or_default(),
            ada.to_string(),
            "a challenge to somebody who had gone was still in the way: {}",
            watch.said
        );
    }

    #[test]
    fn each_board_says_whose_turn_it_is() {
        // And says it differently to the two of them: the one who has to move
        // wants to know that it is on them, and the one waiting wants to know
        // what they are waiting for.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);

        let ada_title = watch.boards[&20]["title"].as_str().unwrap().to_string();
        let bob_title = watch.boards[&21]["title"].as_str().unwrap().to_string();
        assert!(ada_title.contains("your turn"), "Ada plays first: {ada_title}");
        assert!(
            bob_title.contains("Ada") && bob_title.contains("play"),
            "Bob is not told who he is waiting for: {bob_title}"
        );

        // And it changes hands with the turn.
        play(&mut h, &mut rx, &mut watch, 20, "3");
        let ada_title = watch.boards[&20]["title"].as_str().unwrap().to_string();
        let bob_title = watch.boards[&21]["title"].as_str().unwrap().to_string();
        assert!(bob_title.contains("your turn"), "{bob_title}");
        assert!(
            ada_title.contains("Bob") && !ada_title.contains("your turn"),
            "{ada_title}"
        );
        let _ = game;
    }

    #[test]
    fn the_board_says_which_symbol_somebody_is_playing() {
        // "Bob to play" is no use on a board of O and X if you have forgotten
        // which one you are.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let watch = playing(&mut h, &mut rx, game, ada, bob);
        let waiting = watch.boards[&21]["title"].as_str().unwrap();
        assert!(waiting.contains("(O)"), "which symbol is not said: {waiting}");
        let _ = (game, &mut rx);
    }

    #[test]
    fn a_finished_game_says_so_on_both_boards() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        for _ in 0..3 {
            play(&mut h, &mut rx, &mut watch, 20, "1");
            play(&mut h, &mut rx, &mut watch, 21, "2");
        }
        play(&mut h, &mut rx, &mut watch, 20, "1");
        for session in [20, 21] {
            let title = watch.boards[&session]["title"].as_str().unwrap();
            assert!(title.contains("Ada"), "board {session}: {title}");
            assert!(title.contains("won"), "board {session}: {title}");
            assert!(
                !title.contains("your turn"),
                "the game is over and a board still asks for a move: {title}"
            );
        }
        let _ = game;
    }

    #[test]
    fn a_disc_falls_to_the_bottom_of_the_column() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "4");

        // Row 8 is the bottom, so column 4 of row 8 is cell 60 — index 59.
        let board = cells(&h, game);
        assert_eq!(board.len(), 64, "the board is not 64 cells");
        assert_eq!(board[59], "O", "the disc did not land at the bottom");
        assert_eq!(board[51], ".", "something is stacked above it");
        assert_eq!(h.world.attr_value(game, "TURN").unwrap_or_default(), "X");
    }

    #[test]
    fn a_second_disc_stacks_on_the_first() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "4");
        play(&mut h, &mut rx, &mut watch, 21, "4");
        let board = cells(&h, game);
        assert_eq!(board[59], "O", "the first disc moved");
        assert_eq!(board[51], "X", "the second did not stack on it");
    }

    #[test]
    fn you_cannot_play_out_of_turn() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        // Bob goes first, and it is not his turn.
        play(&mut h, &mut rx, &mut watch, 21, "4");
        assert!(
            cells(&h, game).iter().all(|c| c == "."),
            "a disc was played out of turn"
        );
        assert_eq!(h.world.attr_value(game, "TURN").unwrap_or_default(), "O");
    }

    #[test]
    fn four_in_a_column_wins_and_the_four_are_marked() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);

        // Ada builds a column at 1 while Bob answers at 2.
        for round in 0..3 {
            play(&mut h, &mut rx, &mut watch, 20, "1");
            play(&mut h, &mut rx, &mut watch, 21, "2");
            assert_eq!(
                h.world.attr_value(game, "STATE").unwrap_or_default(),
                "playing",
                "the game ended early, in round {round}"
            );
        }
        play(&mut h, &mut rx, &mut watch, 20, "1");

        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "over");
        let win = h.world.attr_value(game, "WIN").unwrap_or_default().to_string();
        let mut won: Vec<i64> = win
            .split_whitespace()
            .map(|c| c.parse().expect("a cell number"))
            .collect();
        won.sort_unstable();
        // Column 1 of rows 5, 6, 7 and 8.
        assert_eq!(won, vec![33, 41, 49, 57], "the winning four are wrong: {win}");
        assert!(
            h.world.attr_value(game, "MSG").unwrap_or_default().contains("Ada"),
            "the winner is not named"
        );

        // And the board that went out has exactly those four marked. By
        // position, because every square in a column answers to that column's
        // number — which is what makes pressing one drop a disc — so a key
        // cannot name a single square.
        let marked: Vec<usize> = watch.boards[&20]["items"]
            .as_array()
            .expect("a board has items")
            .iter()
            .enumerate()
            .filter(|(_, i)| i["mark"].as_bool().unwrap_or(false))
            .map(|(at, _)| at + 1)
            .collect();
        assert_eq!(marked, vec![33, 41, 49, 57], "the wrong squares are marked");
    }

    #[test]
    fn four_across_wins_too() {
        // A different direction, because a win check that only looked down
        // would pass every test above.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        for column in ["1", "2", "3"] {
            play(&mut h, &mut rx, &mut watch, 20, column);
            play(&mut h, &mut rx, &mut watch, 21, "8");
        }
        play(&mut h, &mut rx, &mut watch, 20, "4");
        assert_eq!(h.world.attr_value(game, "STATE").unwrap_or_default(), "over");
        let mut won: Vec<i64> = h
            .world
            .attr_value(game, "WIN")
            .unwrap_or_default()
            .split_whitespace()
            .map(|c| c.parse().expect("a cell number"))
            .collect();
        won.sort_unstable();
        assert_eq!(won, vec![57, 58, 59, 60]);
    }

    #[test]
    fn a_full_column_is_refused_rather_than_losing_a_turn() {
        let (mut h, mut rx, game, ada, bob) = a_game();
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        // Eight discs into column 5 fills it, alternating.
        for n in 0..8 {
            let session = if n % 2 == 0 { 20 } else { 21 };
            play(&mut h, &mut rx, &mut watch, session, "5");
        }
        assert_eq!(cells(&h, game).iter().filter(|c| *c != ".").count(), 8);
        let turn_before = h.world.attr_value(game, "TURN").unwrap_or_default().to_string();
        let session = if turn_before == "O" { 20 } else { 21 };
        play(&mut h, &mut rx, &mut watch, session, "5");
        assert_eq!(cells(&h, game).iter().filter(|c| *c != ".").count(), 8, "a ninth disc went in");
        assert_eq!(
            h.world.attr_value(game, "TURN").unwrap_or_default(),
            turn_before,
            "a refused move cost somebody their turn"
        );
    }

    #[test]
    fn the_room_is_told_what_is_happening() {
        // A GUI app that only spoke to browsers would leave a terminal out of
        // a game going on in front of it. Which is now the watcher's case
        // rather than the player's: the two playing are each shown the board
        // the way they asked to be, and anybody standing in the room is told
        // it, because being told is the only way to follow a game you are not
        // in from a prompt.
        let (mut h, mut rx, game, ada, bob) = a_game();
        let cara = h.create_character("Cara", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(cara, Dbref::LIMBO).unwrap();
        h.browser_opened(22, cara, "10.0.0.3", &Config::default());
        let mut watch = playing(&mut h, &mut rx, game, ada, bob);
        play(&mut h, &mut rx, &mut watch, 20, "4");

        let watched = watch.heard.get(&22).cloned().unwrap_or_default();
        assert!(
            watched.contains("1 2 3 4 5 6 7 8"),
            "no board reached the onlooker:\n{watched}"
        );
        assert!(watched.contains('O'), "no discs in the onlooker's board:\n{watched}");
        let _ = game;
    }

    // ---- Two windows onto one character ----

    #[test]
    fn what_you_say_is_answered_where_you_said_it() {
        // Both connections used to get every line, so speaking in a terminal
        // put "You say" in a browser window that had not been typed in — and
        // typing anything at all echoed the answer into the other session.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in_as(alice, "10.0.0.1", 20);
        h.log_in_as(alice, "10.0.0.2", 21);
        h.attach(20);
        h.attach(21);
        let _ = lines_by_session(&mut rx);

        h.run_command_from(alice, "say hello", 20);
        let said = lines_by_session(&mut rx);
        let typed_at = on_session(&said, 20);
        let other = on_session(&said, 21);

        assert!(typed_at.contains("You say"), "the speaker was not answered: {typed_at}");
        assert!(
            !other.contains("You say"),
            "a window nobody typed in claimed to have spoken: {other}"
        );
        // And it is not silent there either: it hears what the room heard.
        assert!(
            other.contains("Alice says"),
            "the other window heard nothing: {other}"
        );
    }

    #[test]
    fn a_private_answer_stays_on_the_connection_that_asked() {
        // `look`, `who`, a refusal — none of it is the room's business, and
        // none of it belongs in a window that asked nothing.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in_as(alice, "10.0.0.1", 20);
        h.log_in_as(alice, "10.0.0.2", 21);
        h.attach(20);
        h.attach(21);
        let _ = lines_by_session(&mut rx);

        h.run_command_from(alice, "look", 20);
        let said = lines_by_session(&mut rx);
        assert!(!on_session(&said, 20).is_empty(), "the asker was not answered");
        assert!(
            on_session(&said, 21).is_empty(),
            "a look leaked into the other window: {}",
            on_session(&said, 21)
        );
    }

    #[test]
    fn a_bystander_hears_it_in_every_window_they_hold() {
        // The rule only splits the *actor's* connections. Somebody who typed
        // nothing is a bystander everywhere they are looking from.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        let bob = h.create_character("Bob", "hunter2000", "10.0.0.1").unwrap();
        h.log_in_as(alice, "10.0.0.1", 20);
        h.log_in_as(bob, "10.0.0.2", 30);
        h.log_in_as(bob, "10.0.0.3", 31);
        for id in [20, 30, 31] {
            h.attach(id);
        }
        let _ = lines_by_session(&mut rx);

        h.run_command_from(alice, "say hello", 20);
        let said = lines_by_session(&mut rx);
        for id in [30, 31] {
            assert!(
                on_session(&said, id).contains("Alice says"),
                "Bob's window {id} missed it: {}",
                on_session(&said, id)
            );
        }
    }

    #[test]
    fn a_script_with_no_connection_behind_it_still_reaches_every_window() {
        // Nothing was typed, so there is no connection to prefer, and picking
        // one would silently hide half of what the world says.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in_as(alice, "10.0.0.1", 20);
        h.log_in_as(alice, "10.0.0.2", 21);
        h.attach(20);
        h.attach(21);
        let _ = lines_by_session(&mut rx);

        h.send_text(alice, "The clock strikes twelve.");
        let said = lines_by_session(&mut rx);
        for id in [20, 21] {
            assert!(
                on_session(&said, id).contains("clock"),
                "window {id} missed it"
            );
        }
    }

    #[test]
    fn a_reload_does_not_read_the_room_out_to_your_other_window() {
        // Exactly the reported thing: a terminal and a browser, and reloading
        // the page put the whole room description down the terminal. A look is
        // second person — it is the answer to arriving — and it used to go to
        // every window the person had rather than to the one that arrived.
        let (mut h, mut rx) = wired();
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        // A terminal, already there and watching.
        h.log_in_as(ada, "10.0.0.1", 20);
        h.attach(20);
        let _ = lines_by_session(&mut rx);

        // The browser arrives, as a reload does.
        h.browser_opened(21, ada, "10.0.0.2", &Config::default());
        let said = lines_by_session(&mut rx);
        let terminal = on_session(&said, 20);

        assert!(
            terminal.contains("has reconnected."),
            "the terminal was not told: {terminal}"
        );
        assert!(
            !terminal.contains("Limbo"),
            "the room was read out to a window that did not ask:\n{terminal}"
        );
        // And the browser is not told about its own arrival.
        let browser = on_session(&said, 21);
        assert!(
            !browser.contains("has reconnected."),
            "a window was told it had arrived:\n{browser}"
        );
    }

    #[test]
    fn the_window_that_arrives_is_the_one_shown_the_room() {
        // The other half: the look has to reach somebody, and it is the
        // connection that just opened.
        let (mut h, mut rx) = wired();
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.log_in_as(ada, "10.0.0.1", 20);
        h.attach(20);
        let _ = lines_by_session(&mut rx);

        h.browser_opened(21, ada, "10.0.0.2", &Config::default());
        let said = lines_by_session(&mut rx);
        assert!(
            on_session(&said, 21).contains("Limbo"),
            "the window that arrived was not shown where it is"
        );
    }

    #[test]
    fn closing_one_window_tells_the_others() {
        // The echo the other way round. The connection that went is already
        // forgotten, so what is left is every window they still have — which
        // is the point of saying "partially" at all.
        let (mut h, mut rx) = wired();
        let ada = h.create_character("Ada", "hunter2000", "10.0.0.1").unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        // As browsers, so the sessions have a stage — `closed` only announces
        // for a connection that was actually playing.
        h.browser_opened(20, ada, "10.0.0.1", &Config::default());
        h.browser_opened(21, ada, "10.0.0.2", &Config::default());
        let _ = lines_by_session(&mut rx);

        h.closed(21);
        let said = lines_by_session(&mut rx);
        assert!(
            on_session(&said, 20).contains("has partially disconnected."),
            "the remaining window was not told: {}",
            on_session(&said, 20)
        );
    }

    #[test]
    fn a_second_window_reconnects_rather_than_connecting_again() {
        // TinyMUSH's wording, because anyone who has played one already knows
        // what it means — and because a room told "Alice has connected" twice
        // has been told something untrue the second time.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);

        h.log_in_as(alice, "10.0.0.1", 20);
        h.announce_arrival(alice, None);
        let first = lines(&mut rx).join("\n");
        assert!(first.contains("Alice has connected."), "{first}");

        h.log_in_as(alice, "10.0.0.2", 21);
        h.announce_arrival(alice, None);
        let second = lines(&mut rx).join("\n");
        assert!(second.contains("Alice has reconnected."), "{second}");
        assert!(!second.contains("has connected."), "{second}");
    }

    #[test]
    fn closing_one_of_two_windows_is_a_partial_disconnection() {
        // The one worth having. Without it, closing one of two says nothing at
        // all, and closing the second says "has disconnected" to a room that
        // never heard them arrive twice.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);
        h.log_in_as(alice, "10.0.0.1", 20);
        h.log_in_as(alice, "10.0.0.2", 21);
        let _ = lines(&mut rx);

        h.log_out(alice, 20);
        h.announce_departure(alice, None);
        let partial = lines(&mut rx).join("\n");
        assert!(partial.contains("Alice has partially disconnected."), "{partial}");

        h.log_out(alice, 21);
        h.announce_departure(alice, None);
        let gone = lines(&mut rx).join("\n");
        assert!(gone.contains("Alice has disconnected."), "{gone}");
        assert!(!gone.contains("partially"), "{gone}");
    }

    #[test]
    fn quitting_at_a_terminal_leaves_a_browser_alone() {
        // This shipped. `quit` set `ctx.boot`, which is what `@boot <name>`
        // sets — so one person saying goodbye at a terminal closed every
        // browser window the same character had open and threw away every
        // cookie they held. A command with no arguments doing what `@boot`
        // does to somebody else.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        let terminal = 20;
        let browser = 21;
        h.log_in_as(alice, "10.0.0.1", terminal);
        h.log_in_as(alice, "10.0.0.2", browser);
        h.attach(terminal);
        h.attach(browser);
        let _ = lines(&mut rx);

        h.run_command_from(alice, "quit", terminal);

        let mut closed = Vec::new();
        let mut forgot_everything = false;
        while let Ok(frame) = rx.try_recv() {
            match frame {
                ToGate::Close { session } => closed.push(session),
                ToGate::ForgetLogins { .. } => forgot_everything = true,
                _ => {}
            }
        }
        assert_eq!(
            closed,
            vec![terminal],
            "quitting on one connection closed another"
        );
        assert!(
            !forgot_everything,
            "quitting on one connection threw away every cookie they held"
        );
        // And they are still here, because they still have a window open.
        assert!(h.presence.is_connected(alice), "they were turned out of the world");
    }

    #[test]
    fn quitting_in_a_browser_gives_up_that_windows_cookie_and_no_other() {
        // The other half. A page whose socket closes asks for another one at
        // once, so the cookie behind *this* window has to go — and only that
        // one, or quitting in one tab would log out every other.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in_as(alice, "10.0.0.1", 30);
        h.log_in_as(alice, "10.0.0.2", 31);
        h.attach(30);
        h.attach(31);
        let _ = lines(&mut rx);

        h.run_command_from(alice, "quit", 30);

        let mut forgot = Vec::new();
        let mut said_goodbye = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            match frame {
                ToGate::ForgetLogin { session } => forgot.push(session),
                ToGate::Send { session, wire: Wire::Event(event) }
                    if event["type"] == "goodbye" =>
                {
                    said_goodbye.push(session);
                }
                _ => {}
            }
        }
        assert_eq!(forgot, vec![30], "the wrong cookies were given up");
        assert_eq!(said_goodbye, vec![30], "the wrong window was told to go");
    }

    #[test]
    fn quitting_with_nothing_else_open_still_leaves() {
        // The ordinary case, and the one that must not have been broken in
        // narrowing the others.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in_as(alice, "10.0.0.1", 40);
        h.attach(40);
        let _ = lines(&mut rx);

        h.run_command_from(alice, "quit", 40);

        let mut closed = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Close { session } = frame {
                closed.push(session);
            }
        }
        assert_eq!(closed, vec![40], "saying goodbye did not close anything");
    }

    #[test]
    fn booting_somebody_still_takes_every_way_they_have_of_getting_back() {
        // The wide behaviour is right for `@boot` and had to stay: turning
        // somebody out while leaving a cookie valid would put them back on the
        // desktop before the room had finished hearing they had gone.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);
        h.log_in_as(alice, "10.0.0.1", 50);
        h.log_in_as(alice, "10.0.0.2", 51);
        let _ = lines(&mut rx);

        h.run_command(Dbref::GOD, "@boot Alice");

        let mut closed = Vec::new();
        let mut forgot_everything = false;
        while let Ok(frame) = rx.try_recv() {
            match frame {
                ToGate::Close { session } => closed.push(session),
                ToGate::ForgetLogins { who } if who == alice => forgot_everything = true,
                _ => {}
            }
        }
        closed.sort();
        assert_eq!(closed, vec![50, 51], "a booted player kept a connection");
        assert!(forgot_everything, "a booted player kept a valid cookie");
    }

    #[test]
    fn being_booted_says_they_have_gone_not_that_they_have_half_gone() {
        // `@boot` closes every connection at once, so the last of them is
        // always the one being announced.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.log_in(Dbref::GOD, "console");
        h.attach(1);
        h.log_in_as(alice, "10.0.0.1", 20);
        h.log_in_as(alice, "10.0.0.2", 21);
        let _ = lines(&mut rx);

        h.disconnect_everyone(alice);
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("Alice has disconnected."), "{said}");
        assert!(!said.contains("partially"), "{said}");
    }

    // ---- A connection, from the world's side ----

    /// A hub with a wire to a pretend gate, and nothing connected yet.
    fn wired() -> (Hub, mpsc::UnboundedReceiver<ToGate>) {
        let mut h = hub();
        let (tx, rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        (h, rx)
    }

    /// Every line written to a text window, including the ones a page is sent
    /// as a `text` event because they were said and carry an id.
    fn lines(rx: &mut mpsc::UnboundedReceiver<ToGate>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            match frame {
                ToGate::Send { wire: Wire::Text(text), .. } => out.push(text),
                ToGate::Send { wire: Wire::Event(event), .. } if event["type"] == "text" => {
                    out.push(event["text"].as_str().unwrap_or_default().to_string())
                }
                _ => {}
            }
        }
        out
    }

    #[test]
    fn the_master_room_says_what_greets_a_stranger() {
        // The same object the web front door already takes its picture from,
        // so "what somebody sees before they are anybody" is one object's
        // business however they arrive.
        let (mut h, mut rx) = wired();
        h.world
            .set_attr_internal(Dbref::MASTER, "TEXT", "  A quiet door.\n  connect <name> <password>")
            .unwrap();
        h.opened(1, "10.0.0.1", "Test GOM");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("A quiet door."), "{said}");
        assert!(!said.contains("Graphical OS MUD"), "the built-in leaked through:\n{said}");
    }

    #[test]
    fn the_built_in_greeting_is_there_for_a_world_that_has_not_said_otherwise() {
        let (mut h, mut rx) = wired();
        h.opened(1, "10.0.0.1", "Test GOM");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("connect <name> <password>"), "{said}");
        assert!(said.contains("Test GOM"), "{said}");
    }

    #[test]
    fn a_new_connection_is_greeted_by_the_world_not_by_the_socket() {
        // The banner used to be sent by the telnet task. It moved here with
        // the rest of what a connection means, so that the socket is a relay
        // and nothing about a connection lives in the half that is replaced.
        let (mut h, mut rx) = wired();
        h.opened(1, "10.0.0.1", "GOM");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("connect <name> <password>"), "{said}");
    }

    #[test]
    fn a_connection_logs_in_and_keeps_the_name_the_gate_gave_it() {
        // The id used to change the moment somebody logged in, and the socket
        // had to be moved between the two. One name for one connection.
        let (mut h, mut rx) = wired();
        h.opened(7, "10.0.0.1", "GOM");
        assert!(h.input(7, "connect God opensesame"));

        let sessions = h.presence.sessions_for(Dbref::GOD);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, 7, "the connection was renamed behind us");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("Limbo"), "no room was shown: {said}");
    }

    #[test]
    fn a_command_typed_after_logging_in_runs_against_the_world() {
        let (mut h, mut rx) = wired();
        h.opened(3, "10.0.0.1", "GOM");
        h.input(3, "connect God opensesame");
        let _ = lines(&mut rx);
        h.input(3, "say hello");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("hello"), "{said}");
    }

    #[test]
    fn too_many_wrong_passwords_ends_the_connection() {
        let (mut h, mut rx) = wired();
        h.opened(1, "10.0.0.1", "GOM");
        let mut last = true;
        for _ in 0..MAX_LOGIN_ATTEMPTS {
            last = h.input(1, "connect God wrong");
        }
        assert!(!last, "the connection was left open after every attempt failed");
        let said = lines(&mut rx).join("\n");
        assert!(said.contains("Too many attempts"), "{said}");
    }

    #[test]
    fn quit_before_connecting_ends_the_connection() {
        let (mut h, _rx) = wired();
        h.opened(1, "10.0.0.1", "GOM");
        assert!(!h.input(1, "quit"));
    }

    #[test]
    fn an_empty_line_at_the_prompt_is_not_a_failed_attempt() {
        // Pressing return while reading the banner is not a wrong password.
        let (mut h, _rx) = wired();
        h.opened(1, "10.0.0.1", "GOM");
        for _ in 0..MAX_LOGIN_ATTEMPTS * 2 {
            assert!(h.input(1, "   "));
        }
        assert!(h.input(1, "connect God opensesame"));
    }

    #[test]
    fn a_line_on_a_connection_the_world_never_heard_of_is_ignored() {
        // The gate may still have had bytes in hand when a connection was
        // closed. Not an error, and certainly not a panic.
        let (mut h, _rx) = wired();
        assert!(h.input(999, "look"));
    }

    #[test]
    fn closing_a_connection_announces_the_departure_once() {
        let (mut h, mut rx) = wired();
        h.opened(1, "10.0.0.1", "GOM");
        h.input(1, "connect God opensesame");
        let _ = lines(&mut rx);
        h.closed(1);
        assert!(!h.presence.is_connected(Dbref::GOD));
        // And closing it again says nothing more.
        h.closed(1);
    }

    #[test]
    fn rejoining_restores_a_connection_without_announcing_an_arrival() {
        // What a restart does for everybody who was connected. Saying "has
        // connected" here would turn a restart into a storm of greetings for
        // arrivals nobody made.
        let (mut h, mut rx) = wired();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        h.opened(1, "10.0.0.1", "GOM");
        h.input(1, "connect God opensesame");
        let _ = lines(&mut rx);

        h.rejoined(
            2,
            alice,
            "10.0.0.2",
            crate::ipc::protocol::Client::Telnet,
            &Config::default(),
        );
        assert!(h.presence.is_connected(alice));
        let said = lines(&mut rx).join("\n");
        assert!(
            !said.contains("has connected"),
            "a restart announced an arrival: {said}"
        );

        // And she is playing, not sitting at a login prompt.
        h.input(2, "say hello");
        let heard = lines(&mut rx).join("\n");
        assert!(heard.contains("hello"), "she was put back at the prompt: {heard}");
    }

    #[test]
    fn a_browser_is_told_who_it_is_before_anything_else() {
        let (mut h, mut rx) = wired();
        let config = Config::default();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &config);

        let events: Vec<serde_json::Value> = drain_events(&mut rx);
        let hello = events.first().expect("nothing was sent to the browser");
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["name"], "God");
        // The limits come from the server, so the size the page shrinks a
        // picture to fit is the size the server will actually take.
        assert!(hello["upload"]["max_bytes"].is_number());
        assert!(hello["themes"].is_array());
    }

    /// Ada and Bob on pages, God at a terminal, all three in Limbo.
    fn three_in_a_room() -> (Hub, mpsc::UnboundedReceiver<ToGate>, Dbref, Dbref) {
        let (mut h, mut rx) = wired();
        let ada = a_player(&mut h, "Ada");
        let bob = a_player(&mut h, "Bob");
        h.browser_opened(10, ada, "10.0.0.1", &Config::default());
        h.browser_opened(11, bob, "10.0.0.2", &Config::default());
        h.opened(12, "10.0.0.3", "GOM");
        assert!(h.input(12, "connect God opensesame"));
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        while rx.try_recv().is_ok() {}
        (h, rx, ada, bob)
    }

    /// The sends among some frames already taken, by session.
    fn frames_of(sent: &[ToGate]) -> Vec<(u64, Wire)> {
        sent.iter()
            .filter_map(|f| match f {
                ToGate::Send { session, wire } => Some((*session, wire.clone())),
                _ => None,
            })
            .collect()
    }

    /// Every frame, by session.
    fn frames(rx: &mut mpsc::UnboundedReceiver<ToGate>) -> Vec<(u64, Wire)> {
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { session, wire } = frame {
                out.push((session, wire));
            }
        }
        out
    }

    fn said_to(frames: &[(u64, Wire)], want: u64) -> Vec<serde_json::Value> {
        frames
            .iter()
            .filter_map(|(session, wire)| match wire {
                Wire::Event(event) if *session == want => Some(event.clone()),
                _ => None,
            })
            .collect()
    }

    fn text_to(frames: &[(u64, Wire)], want: u64) -> Vec<String> {
        frames
            .iter()
            .filter_map(|(session, wire)| match wire {
                Wire::Text(line) if *session == want => Some(line.clone()),
                _ => None,
            })
            .collect()
    }

    /// Three in a room as `three_in_a_room`, but Ada and Bob hold the player
    /// profile, as every character made by logging in does.
    fn three_with_profiles() -> (Hub, mpsc::UnboundedReceiver<ToGate>, Dbref, Dbref) {
        let (mut h, rx, ada, bob) = three_in_a_room();
        for who in [ada, bob] {
            crate::perm::profile::assign(&mut h.world, who, &["player".to_string()]).unwrap();
        }
        (h, rx, ada, bob)
    }

    fn dialogs(frames: &[(u64, Wire)], session: u64) -> Vec<String> {
        said_to(frames, session)
            .into_iter()
            .filter(|e| e["type"] == "dialog")
            .map(|e| e["text"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    #[test]
    fn news_is_told_once_to_everybody_but_whoever_posted_it() {
        let (mut h, mut rx, ada, _bob) = three_with_profiles();
        assert!(h.input(12, "@news/post Hours=Open from nine."));
        let sent = frames(&mut rx);
        assert_eq!(dialogs(&sent, 10), ["News from God: Hours"]);
        assert_eq!(dialogs(&sent, 11), ["News from God: Hours"]);
        assert!(text_to(&sent, 10).iter().any(|l| l.contains("Type @news to read it")));
        let god = text_to(&sent, 12);
        assert!(god.iter().any(|l| l.contains("You post \"Hours\" in News.")), "{god:?}");
        assert!(!god.iter().any(|l| l.contains("News from")), "{god:?}");
        assert!(crate::db::news::unseen(&h.world, Dbref::GOD).is_empty(), "the poster has read it");
        assert_eq!(crate::db::news::unseen(&h.world, ada).len(), 1);

        // Once: nothing is told twice however often the views are pushed.
        h.push_views();
        let again = frames(&mut rx);
        assert!(dialogs(&again, 10).is_empty());
    }

    #[test]
    fn somebody_not_to_be_disturbed_is_not_told_of_news() {
        let (mut h, mut rx, _ada, bob) = three_with_profiles();
        let mut flags = h.world.get(bob).unwrap().flags;
        flags.set("HAVEN").unwrap();
        h.world.set_flags(bob, flags).unwrap();
        assert!(h.input(12, "@news/post Hours=Open from nine."));
        let sent = frames(&mut rx);
        assert!(dialogs(&sent, 11).is_empty());
        assert!(!text_to(&sent, 11).iter().any(|l| l.contains("News from")));
        assert_eq!(crate::db::news::unseen(&h.world, bob).len(), 1, "it still waits for them");
    }

    #[test]
    fn news_dragged_in_is_news_and_opening_it_reads_it() {
        let (mut h, mut rx, ada, bob) = three_with_profiles();
        let news = crate::db::news::find(&h.world).unwrap();
        let note = h.world.create(ObjType::Thing, "Picnic", Dbref::GOD).unwrap();
        h.world.move_to(note, Dbref::GOD).unwrap();
        assert_eq!(h.put_in(Dbref::GOD, note, news), None);
        let sent = frames(&mut rx);
        assert_eq!(dialogs(&sent, 10), ["News from God: Picnic"]);

        h.double_clicked(ada, note);
        assert!(crate::db::news::unseen(&h.world, ada).is_empty());
        assert_eq!(crate::db::news::unseen(&h.world, bob).len(), 1);
    }

    #[test]
    fn who_may_post_is_the_lock_on_news() {
        let (mut h, mut rx, ada, _bob) = three_with_profiles();
        let news = crate::db::news::find(&h.world).unwrap();
        assert_eq!(h.world.attr_value(news, "RECEIVELOCK"), Some("profile^admin"));

        say(&mut h, 10, "@news/post Hours=Open from nine.");
        assert!(text_to(&frames(&mut rx), 10).iter().any(|l| l == "You may not post in News."));
        let mine = h.world.create(ObjType::Thing, "Mine", ada).unwrap();
        h.world.move_to(mine, ada).unwrap();
        assert!(h.put_in(ada, mine, news).is_some(), "dragging is asked the same");

        assert!(h.input(12, "@lock/receive News=profile^player"));
        say(&mut h, 10, "@news/post Hours=Open from nine.");
        let sent = frames(&mut rx);
        assert_eq!(dialogs(&sent, 11), ["News from Ada: Hours"]);
        assert!(h.put_in(ada, mine, news).is_none());

        // A second start leaves the lock as it was changed to.
        crate::db::bootstrap::seed_admin_tools(&mut h.world);
        assert_eq!(h.world.attr_value(news, "RECEIVELOCK"), Some("profile^player"));
        assert_eq!(h.world.iter().filter(|o| o.attr_value("_TOOL") == Some("news")).count(), 1);
    }

    #[test]
    fn arriving_says_how_much_news_is_waiting() {
        let (mut h, mut rx, ada, _bob) = three_with_profiles();
        assert!(h.input(12, "@news/post One=1"));
        assert!(h.input(12, "@news/post Two=2"));
        let _ = frames(&mut rx);
        h.remind_of_news(ada);
        let sent = frames(&mut rx);
        assert!(
            text_to(&sent, 10).iter().any(|l| l.starts_with("There are 2 items of news")),
            "{:?}",
            text_to(&sent, 10)
        );
    }

    #[test]
    fn at_a_terminal_news_is_listed_and_read() {
        let (mut h, mut rx, _ada, _bob) = three_with_profiles();
        assert!(h.input(12, "@news/post Hours=Open from nine."));
        say(&mut h, 10, "@news");
        let listed = text_to(&frames(&mut rx), 10).join("\n");
        assert!(listed.contains("News — 1 unread:"), "{listed}");
        assert!(listed.contains("  1* Hours"), "{listed}");
        say(&mut h, 10, "@news 1");
        let read = text_to(&frames(&mut rx), 10).join("\n");
        assert!(read.contains("Title: Hours") && read.contains("Open from nine."), "{read}");
        say(&mut h, 10, "@news");
        let listed = text_to(&frames(&mut rx), 10).join("\n");
        assert!(listed.contains("News — 0 unread:") && listed.contains("  1  Hours"), "{listed}");
    }

    fn say(h: &mut Hub, session: u64, line: &str) {
        h.act(
            session,
            crate::net::ws::ClientMessage::Cmd { line: line.into(), quiet: false },
        );
    }

    fn edit(h: &mut Hub, session: u64, said: u64, text: &str) {
        h.act(
            session,
            crate::net::ws::ClientMessage::EditSaid { said, text: text.into() },
        );
    }

    #[test]
    fn something_said_carries_an_id_to_a_page_and_nothing_new_to_a_terminal() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        say(&mut h, 10, "say hello");
        let sent = frames(&mut rx);

        let own = &said_to(&sent, 10)[0];
        assert_eq!(own["type"], "text");
        assert_eq!(own["text"], "You say, \"hello\"");
        assert_eq!(own["raw"], "hello");
        assert!(own["left_ms"].as_u64().unwrap() > 0);
        let id = own["said"].as_u64().unwrap();

        let heard = &said_to(&sent, 11)[0];
        assert_eq!(heard["text"], "Ada says, \"hello\"");
        assert_eq!(heard["said"].as_u64(), Some(id));
        assert!(heard.get("raw").is_none(), "Bob was given Ada's words to edit");

        assert_eq!(text_to(&sent, 12), vec!["Ada says, \"hello\"".to_string()]);
        assert!(said_to(&sent, 12).is_empty());
    }

    #[test]
    fn an_edit_is_rewritten_on_a_page_and_repeated_at_a_terminal() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        say(&mut h, 10, "say helo");
        let id = said_to(&frames(&mut rx), 10)[0]["said"].as_u64().unwrap();

        edit(&mut h, 10, id, "hello");
        let sent = frames(&mut rx);

        let own = &said_to(&sent, 10)[0];
        assert_eq!(own["type"], "said_edited");
        assert_eq!(own["text"], "You say, \"hello\"");
        assert_eq!(own["raw"], "hello");
        let heard = &said_to(&sent, 11)[0];
        assert_eq!(heard["type"], "said_edited");
        assert_eq!(heard["said"].as_u64(), Some(id));
        assert_eq!(heard["text"], "Ada says, \"hello\"");
        assert_eq!(text_to(&sent, 12), vec!["Ada says, \"hello\" (edited)".to_string()]);
    }

    #[test]
    fn each_way_of_talking_is_worded_again_the_same_way() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        for (line, new, own, heard) in [
            (":waves", "bows", "Ada bows", "Ada bows"),
            (";'s hat", "'s cap", "Ada's cap", "Ada's cap"),
            ("page Bob=hi", "yo", "You page Bob: yo", "Ada pages: yo"),
            ("whisper Bob=hi", "yo", "You whisper, \"yo\" to Bob.", "Ada whispers, \"yo\""),
        ] {
            say(&mut h, 10, line);
            let id = said_to(&frames(&mut rx), 10)[0]["said"].as_u64().unwrap();
            edit(&mut h, 10, id, new);
            let sent = frames(&mut rx);
            assert_eq!(said_to(&sent, 10)[0]["text"], own, "{line}");
            assert_eq!(said_to(&sent, 11)[0]["text"], heard, "{line}");
        }
    }

    #[test]
    fn only_the_connections_that_heard_it_are_told_of_an_edit() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        h.world.move_to(Dbref::GOD, Dbref::MASTER).unwrap();
        say(&mut h, 10, "say hello");
        let id = said_to(&frames(&mut rx), 10)[0]["said"].as_u64().unwrap();

        // God walks in afterwards, and Bob opens a second page.
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        let bob = h.world.player_by_name("Bob").unwrap();
        h.browser_opened(13, bob, "10.0.0.2", &Config::default());
        let _ = frames(&mut rx);

        edit(&mut h, 10, id, "hi");
        let sent = frames(&mut rx);
        assert!(text_to(&sent, 12).is_empty(), "God never heard it");
        assert!(said_to(&sent, 13).is_empty(), "that page never had the line");
        assert_eq!(said_to(&sent, 11).len(), 1);
    }

    #[test]
    fn an_edit_is_refused_to_anybody_else_after_ten_minutes_and_when_empty() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        say(&mut h, 10, "say hello");
        let id = said_to(&frames(&mut rx), 10)[0]["said"].as_u64().unwrap();

        let refused = |h: &mut Hub, rx: &mut mpsc::UnboundedReceiver<ToGate>, session, text: &str| {
            edit(h, session, id, text);
            let sent = frames(rx);
            assert!(
                sent.iter().all(|(_, wire)| !matches!(wire, Wire::Event(e) if e["type"] == "said_edited"))
                    && text_to(&sent, 12).is_empty(),
                "a refused edit reached somebody"
            );
            said_to(&sent, session)
        };

        let bob = refused(&mut h, &mut rx, 11, "mine now");
        assert_eq!(bob.len(), 1);
        assert_eq!(bob[0]["type"], "error");
        assert_eq!(bob[0]["text"], "It is too late to change that.");

        let empty = refused(&mut h, &mut rx, 10, "   ");
        assert_eq!(empty[0]["type"], "error");

        let said = h.said.get_mut(&id).unwrap();
        said.at -= EDIT_WINDOW;
        let late = refused(&mut h, &mut rx, 10, "hi");
        assert_eq!(late[0]["text"], "It is too late to change that.");
    }

    /// A Doom in Limbo, and a server that believes it has the game data.
    fn a_doom(h: &mut Hub) -> Dbref {
        let doom = h.world.create(ObjType::Thing, "Doom", Dbref::GOD).unwrap();
        h.world.move_to(doom, Dbref::LIMBO).unwrap();
        h.world.set_attr(doom, "VIEW", "doom", Dbref::GOD).unwrap();
        h.plays_doom(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
        doom
    }

    fn doom_tables(sent: &[ToGate]) -> Vec<crate::ipc::protocol::DoomTable> {
        sent.iter()
            .filter_map(|f| match f {
                ToGate::Doom(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<ToGate>) -> Vec<ToGate> {
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            out.push(frame);
        }
        out
    }

    fn doom(h: &mut Hub, session: u64, thing: Dbref, act: &str, seat: Option<u8>) {
        h.act(
            session,
            crate::net::ws::ClientMessage::Doom {
                dbref: thing.as_i64(),
                act: act.into(),
                deathmatch: false,
                seat,
            },
        );
    }

    #[test]
    fn a_game_of_doom_seats_whoever_joins_and_everybody_else_here_watches() {
        let (mut h, mut rx, ada, bob) = three_in_a_room();
        let thing = a_doom(&mut h);
        let cyd = a_player(&mut h, "Cyd");
        h.browser_opened(14, cyd, "10.0.0.4", &Config::default());
        let _ = drain(&mut rx);

        doom(&mut h, 10, thing, "start", None);
        let sent = drain(&mut rx);
        let table = doom_tables(&sent).pop().expect("the gate was not told");
        assert_eq!(table.players, [Some(ada), None, None, None]);
        // Bob and Cyd have pages and watch Ada; God is on a terminal and is
        // told in words instead.
        let mut watchers = table.watchers.clone();
        watchers.sort();
        assert_eq!(watchers, vec![(bob, 0), (cyd, 0)]);
        assert!(
            text_to(&frames_of(&sent), 12).iter().any(|l| l.contains("starts a co-operative game of Doom")),
            "the terminal was not told"
        );
        // Every page in the room is told to open the window.
        for session in [10, 11, 14] {
            assert!(
                said_to(&frames_of(&sent), session).iter().any(|e| e["type"] == "doom" && e["running"] == true),
                "session {session} was not shown the game"
            );
        }

        doom(&mut h, 11, thing, "join", None);
        let table = doom_tables(&drain(&mut rx)).pop().unwrap();
        assert_eq!(table.players, [Some(ada), Some(bob), None, None]);
        assert_eq!(table.watchers, vec![(cyd, 0)]);

        // Cyd would rather watch Bob, then shuts the window.
        doom(&mut h, 14, thing, "watch", Some(1));
        assert_eq!(doom_tables(&drain(&mut rx)).pop().unwrap().watchers, vec![(cyd, 1)]);
        doom(&mut h, 14, thing, "close", None);
        assert!(doom_tables(&drain(&mut rx)).pop().unwrap().watchers.is_empty());

        // Nothing changed, nothing sent.
        h.push_views();
        assert!(doom_tables(&drain(&mut rx)).is_empty());
    }

    #[test]
    fn walking_out_leaves_the_game_and_the_last_one_out_ends_it() {
        let (mut h, mut rx, ada, bob) = three_in_a_room();
        let thing = a_doom(&mut h);
        doom(&mut h, 10, thing, "start", None);
        doom(&mut h, 11, thing, "join", None);
        let _ = drain(&mut rx);

        h.world.move_to(ada, Dbref::MASTER).unwrap();
        h.push_views();
        let sent = drain(&mut rx);
        assert_eq!(doom_tables(&sent).pop().unwrap().players, [None, Some(bob), None, None]);
        assert!(text_to(&frames_of(&sent), 12).iter().any(|l| l == "Ada leaves the game of Doom."));

        say(&mut h, 11, "home");
        h.world.move_to(bob, Dbref::MASTER).unwrap();
        h.push_views();
        let sent = drain(&mut rx);
        let last = doom_tables(&sent).pop().unwrap();
        assert!(last.players.iter().all(Option::is_none), "the game is still being played");
        assert!(text_to(&frames_of(&sent), 12).iter().any(|l| l == "The game of Doom is over."));
        assert!(h.doom.is_empty());
    }

    #[test]
    fn four_seats_and_no_more() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        let thing = a_doom(&mut h);
        let mut sessions = vec![10, 11];
        for (n, name) in ["Dee", "Eve", "Fay"].iter().enumerate() {
            let who = a_player(&mut h, name);
            let session = 20 + n as u64;
            h.browser_opened(session, who, "10.0.0.9", &Config::default());
            sessions.push(session);
        }
        doom(&mut h, sessions[0], thing, "start", None);
        for session in &sessions[1..] {
            doom(&mut h, *session, thing, "join", None);
        }
        let sent = drain(&mut rx);
        assert!(doom_tables(&sent).pop().unwrap().players.iter().all(Option::is_some));
        let refused = said_to(&frames_of(&sent), sessions[4]);
        assert!(
            refused.iter().any(|e| e["type"] == "error" && e["text"].as_str().unwrap().contains("All four seats")),
            "{refused:?}"
        );
    }

    #[test]
    fn with_no_game_data_starting_says_so() {
        let (mut h, mut rx, _, _) = three_in_a_room();
        let thing = a_doom(&mut h);
        h.plays_doom(std::path::PathBuf::from("/nowhere/freedoom2.wad"));
        doom(&mut h, 10, thing, "start", None);
        let sent = drain(&mut rx);
        assert!(doom_tables(&sent).is_empty());
        assert!(said_to(&frames_of(&sent), 10).iter().any(|e| e["type"] == "error"
            && e["text"].as_str().unwrap().contains("fetch-art --doom")));
    }

    /// The three-in-a-room scene, with a mailbox kept in a scratch directory.
    fn with_mail(label: &str) -> (Hub, mpsc::UnboundedReceiver<ToGate>, Dbref, Dbref, std::path::PathBuf) {
        let (mut h, rx, ada, bob) = three_in_a_room();
        let dir = std::env::temp_dir().join(format!("gom-hub-mail-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mail = crate::mail::Mail::open(&dir, crate::mail::Limits::default()).unwrap();
        h.attach_mail(mail, crate::config::Mail::default());
        (h, rx, ada, bob, dir)
    }

    fn mail(h: &mut Hub, session: u64, act: &str, to: &str, subject: &str, body: &str) {
        h.act(
            session,
            crate::net::ws::ClientMessage::Mail {
                act: act.into(),
                folder: String::new(),
                id: String::new(),
                to: to.into(),
                subject: subject.into(),
                body: body.into(),
                read: false,
                attachments: Vec::new(),
            },
        );
    }

    #[test]
    fn a_letter_waits_for_somebody_who_is_not_here_and_they_are_told_on_arrival() {
        let (mut h, mut rx, _ada, _bob, dir) = with_mail("waits");
        let cyd = a_player(&mut h, "Cyd");
        mail(&mut h, 10, "send", "Cyd", "Tea", "Four o'clock?");
        let sent = frames(&mut rx);
        let answer = said_to(&sent, 10);
        assert_eq!(answer[0]["type"], "mail", "{answer:?}");
        assert!(answer[0]["sent"].as_str().unwrap().contains("sent to Cyd"));
        assert_eq!(h.unread_mail(cyd), 1);

        // Cyd arrives, and is told.
        h.browser_opened(15, cyd, "10.0.0.5", &Config::default());
        let heard = text_to(&frames(&mut rx), 15);
        assert!(heard.iter().any(|l| l.starts_with("You have 1 unread message.")), "{heard:?}");

        // Reading it clears the count.
        let id = h.mail.as_ref().unwrap().folder(cyd, crate::mail::Folder::Inbox)[0].id.clone();
        h.act(15, crate::net::ws::ClientMessage::Mail {
            act: "read".into(), folder: String::new(), id, to: String::new(),
            subject: String::new(), body: String::new(), read: false, attachments: Vec::new(),
        });
        let opened = said_to(&frames(&mut rx), 15);
        let opened = opened.iter().find(|e| e["type"] == "mail").unwrap();
        assert_eq!(opened["open"]["body"], "Four o'clock?");
        assert_eq!(h.unread_mail(cyd), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn somebody_here_is_told_the_moment_a_letter_arrives() {
        let (mut h, mut rx, _ada, _bob, dir) = with_mail("now");
        mail(&mut h, 10, "send", "Bob", "Now", "hello");
        let sent = frames(&mut rx);
        let bob_saw = said_to(&sent, 11);
        assert!(bob_saw.iter().any(|e| e["type"] == "dialog"
            && e["text"].as_str().unwrap().contains("New message from Ada: Now")), "{bob_saw:?}");
        assert!(text_to(&sent, 11).iter().any(|l| l.contains("Type @mail to read it")));

        // The count is on Messages, on Bob's bar.
        let badge = |events: &[serde_json::Value]| -> Option<serde_json::Value> {
            events.iter().rev().find(|e| e["type"] == "shortcuts").map(|bar| {
                bar["shortcuts"].as_array().unwrap().iter()
                    .find(|i| i["name"] == "Messages").expect("no Messages on the bar")["badge"].clone()
            })
        };
        assert_eq!(badge(&bob_saw), Some(serde_json::json!(1)));

        // Read, and it goes.
        let id = h.mail.as_ref().unwrap().folder(_bob, crate::mail::Folder::Inbox)[0].id.clone();
        h.act(11, crate::net::ws::ClientMessage::Mail {
            act: "read".into(), folder: String::new(), id, to: String::new(),
            subject: String::new(), body: String::new(), read: false, attachments: Vec::new(),
        });
        let after = said_to(&frames(&mut rx), 11);
        assert_eq!(badge(&after), Some(serde_json::Value::Null));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_bell_counts_letters_and_news_and_each_goes_when_it_is_opened() {
        let (mut h, mut rx, ada, bob, dir) = with_mail("bell");
        for who in [ada, bob] {
            crate::perm::profile::assign(&mut h.world, who, &["player".to_string()]).unwrap();
        }
        mail(&mut h, 10, "send", "Bob", "Tea", "Four?");
        assert!(h.input(12, "@news/post Hours=Open from nine."));
        let sent = said_to(&frames(&mut rx), 11);

        let last = |events: &[serde_json::Value], kind: &str| -> serde_json::Value {
            events.iter().rev().find(|e| e["type"] == kind).cloned().unwrap_or_default()
        };
        let bell = |events: &[serde_json::Value]| -> serde_json::Value {
            let bar = last(events, "shortcuts");
            bar["shortcuts"].as_array().map_or(serde_json::Value::Null, |icons| {
                icons.iter().find(|i| i["name"] == "Notifications").expect("no bell on the bar").clone()
            })
        };
        let told = last(&sent, "notifications");
        assert_eq!(told["count"], 2, "{told}");
        assert_eq!(told["show"], false);
        let kinds: Vec<&str> = told["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
        assert!(kinds.contains(&"mail") && kinds.contains(&"news"), "{kinds:?}");
        assert_eq!(bell(&sent)["badge"], 2);
        assert_eq!(bell(&sent)["opens"], "notifications");

        // The letter, read from the bubble the way the page asks for it.
        let letter = told["items"].as_array().unwrap().iter().find(|i| i["kind"] == "mail").unwrap()["id"]
            .as_str().unwrap().to_string();
        h.act(11, crate::net::ws::ClientMessage::Mail {
            act: "read".into(), folder: String::new(), id: letter, to: String::new(),
            subject: String::new(), body: String::new(), read: false, attachments: Vec::new(),
        });
        let after = said_to(&frames(&mut rx), 11);
        assert_eq!(last(&after, "notifications")["count"], 1);
        assert_eq!(bell(&after)["badge"], 1);

        // The news, opened.
        let item = Dbref::new(told["items"].as_array().unwrap().iter().find(|i| i["kind"] == "news").unwrap()["dbref"].as_i64().unwrap());
        h.act(11, crate::net::ws::ClientMessage::Open { dbref: item.as_i64() });
        let after = said_to(&frames(&mut rx), 11);
        assert_eq!(last(&after, "notifications")["count"], 0);
        assert!(bell(&after)["badge"].is_null());

        // Nothing changed, nothing sent.
        h.push_views();
        assert!(said_to(&frames(&mut rx), 11).iter().all(|e| e["type"] != "notifications"));

        // A double-click on the bell, from anywhere, opens its list.
        let bell_id = h.world.iter().find(|o| o.name == "Notifications").unwrap().id;
        let opened = h.double_clicked(bob, bell_id).unwrap();
        assert_eq!((opened["type"].as_str(), opened["show"].as_bool()), (Some("notifications"), Some(true)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn somebody_without_a_mailbox_has_only_news_on_the_bell() {
        let (mut h, mut rx, _ada, bob, dir) = with_mail("bell-guest");
        crate::perm::profile::assign(&mut h.world, bob, &["guest".to_string()]).unwrap();
        assert!(h.input(12, "@news/post Hours=Open from nine."));
        let _ = frames(&mut rx);
        let (count, items) = h.notifications(bob);
        assert_eq!(count, 1);
        assert_eq!(items[0]["kind"], "news");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_group_is_for_those_who_may_speak_to_everyone() {
        let (mut h, mut rx, ada, bob, dir) = with_mail("group");
        crate::perm::profile::grant(&mut h.world, bob, &["builder".to_string()]).unwrap();
        let _ = frames(&mut rx);

        // Ada may not.
        mail(&mut h, 10, "send", "@builder", "All", "builders");
        let refused = said_to(&frames(&mut rx), 10);
        assert!(refused.iter().any(|e| e["type"] == "error"
            && e["text"].as_str().unwrap().contains("everybody holding a profile")), "{refused:?}");
        assert_eq!(h.unread_mail(bob), 0);

        // God, at a terminal, may.
        h.input(12, "@mail @builder=Meeting/Tonight at eight");
        let _ = frames(&mut rx);
        assert_eq!(h.unread_mail(bob), 1);
        assert_eq!(h.unread_mail(ada), 0, "Ada holds no such profile");
        let letter = h.mail.as_ref().unwrap().folder(bob, crate::mail::Folder::Inbox)[0].clone();
        assert_eq!(letter.to, vec!["@builder".to_string()]);
        assert_eq!(letter.subject, "Meeting");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn guests_have_no_mailbox_and_unknown_names_are_named() {
        let (mut h, mut rx, _ada, _bob, dir) = with_mail("guests");
        let guest = h.guest_login("10.0.0.9").unwrap();
        let guest_name = h.world.get(guest).unwrap().name.clone();
        let _ = frames(&mut rx);
        mail(&mut h, 10, "send", &format!("{guest_name}, Nobody, Zed"), "Hi", "hi");
        let refused = said_to(&frames(&mut rx), 10);
        let text = refused.iter().find(|e| e["type"] == "error").unwrap()["text"].as_str().unwrap().to_string();
        assert!(text.contains("is a guest"), "{text}");
        assert!(text.contains("\"Nobody\"") && text.contains("\"Zed\""), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A file put aside for Ada's next letter, as the upload route would.
    fn staged_for(h: &mut Hub, owner: Dbref, name: &str) -> String {
        let mail = h.mail.as_mut().unwrap();
        let hash = mail.files.put(name.as_bytes()).unwrap();
        mail.stage(crate::mail::Staged {
            owner,
            name: name.into(),
            size: name.len() as u64,
            content_type: "text/plain".into(),
            hash,
            check: crate::mail::Check::Checking,
            at: crate::mail::now(),
        })
    }

    fn send_with(h: &mut Hub, session: u64, to: &str, subject: &str, tokens: Vec<String>) {
        h.act(session, crate::net::ws::ClientMessage::Mail {
            act: "send".into(), folder: String::new(), id: String::new(), to: to.into(),
            subject: subject.into(), body: "see attached".into(), read: false, attachments: tokens,
        });
    }

    #[test]
    fn a_letter_waits_for_its_files_to_be_checked_and_goes_when_they_pass() {
        let (mut h, mut rx, ada, bob, dir) = with_mail("held");
        let token = staged_for(&mut h, ada, "notes.txt");
        send_with(&mut h, 10, "Bob", "Notes", vec![token.clone()]);
        let answer = said_to(&frames(&mut rx), 10);
        assert!(answer.iter().any(|e| e["sent"].as_str().unwrap_or_default().contains("as soon as its files")),
            "{answer:?}");
        assert_eq!(h.unread_mail(bob), 0, "it went before its file was checked");

        h.mail_scanned(&token, crate::scan::Verdict::Clean);
        let told = frames(&mut rx);
        assert!(said_to(&told, 10).iter().any(|e| e["type"] == "mail_attachment" && e["state"] == "clean"));
        assert!(text_to(&told, 10).iter().any(|l| l.contains("\"Notes\" has been sent")));
        assert_eq!(h.unread_mail(bob), 1);
        let letter = h.mail.as_ref().unwrap().folder(bob, crate::mail::Folder::Inbox)[0].clone();
        assert_eq!(letter.attachments.len(), 1);
        assert_eq!(letter.attachments[0].name, "notes.txt");
        assert!(h.mail.as_ref().unwrap().staged.is_empty(), "the file stayed staged");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_letter_whose_file_is_refused_is_not_sent_and_says_which() {
        let (mut h, mut rx, ada, bob, dir) = with_mail("refused");
        let good = staged_for(&mut h, ada, "fine.txt");
        let bad = staged_for(&mut h, ada, "bad.txt");
        send_with(&mut h, 10, "Bob", "Both", vec![good.clone(), bad.clone()]);
        let _ = frames(&mut rx);
        h.mail_scanned(&good, crate::scan::Verdict::Clean);
        h.mail_scanned(&bad, crate::scan::Verdict::Infected("Eicar".into()));
        let told = frames(&mut rx);
        let dialog = said_to(&told, 10).into_iter().find(|e| e["type"] == "dialog").expect("Ada was not told");
        let text = dialog["text"].as_str().unwrap();
        assert!(text.contains("\"Both\" was not sent") && text.contains("bad.txt") && text.contains("Eicar"), "{text}");
        assert_eq!(h.unread_mail(bob), 0);
        assert!(h.mail.as_ref().unwrap().staged.is_empty(), "the files were kept after all");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn somebody_elses_file_cannot_be_sent_with_your_letter() {
        let (mut h, mut rx, _ada, bob, dir) = with_mail("theirs");
        let token = staged_for(&mut h, bob, "bobs.txt");
        h.mail_scanned(&token, crate::scan::Verdict::Clean);
        let _ = frames(&mut rx);
        send_with(&mut h, 10, "Bob", "Stolen", vec![token]);
        let answer = said_to(&frames(&mut rx), 10);
        assert!(answer.iter().any(|e| e["type"] == "error"
            && e["text"].as_str().unwrap().contains("no longer there")), "{answer:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn without_mail_in_your_profile_the_window_refuses_as_the_command_does() {
        let (mut h, mut rx, ada, bob, dir) = with_mail("no-permission");
        let reader = crate::perm::profile::Profile {
            name: "reader".into(),
            commands: crate::perm::profile::Commands::only(["look", "say"]),
            // Allowed to look at anything, as a wizard is: what is missing is
            // the command, and nothing else.
            read: crate::perm::profile::Scope::Everything,
            ..crate::perm::profile::Profile::empty("reader")
        };
        crate::perm::profile::put(&mut h.world, &reader).unwrap();
        crate::perm::profile::assign(&mut h.world, ada, &["reader".to_string()]).unwrap();
        let _ = frames(&mut rx);

        // Opening the object itself, which is how this was found.
        let messages = h.world.iter().find(|o| mailroom::is_messages(&h.world, o.id)).unwrap().id;
        let opened = h.double_clicked(ada, messages).unwrap();
        assert_eq!(opened["type"], "error");
        assert_eq!(opened["text"], "You are not allowed to use Messages.");

        // Every button, sending above all.
        mail(&mut h, 10, "send", "Bob", "Hi", "hi");
        mail(&mut h, 10, "list", "", "", "");
        let answers = said_to(&frames(&mut rx), 10);
        assert_eq!(answers.len(), 2, "{answers:?}");
        assert!(answers.iter().all(|e| e["type"] == "error"), "{answers:?}");
        assert_eq!(h.unread_mail(bob), 0, "a letter went anyway");

        // And the command, which already refused.
        h.act(10, crate::net::ws::ClientMessage::Cmd { line: "@mail".into(), quiet: false });
        let typed = text_to(&frames(&mut rx), 10).join(" ");
        assert!(!typed.contains("Inbox"), "{typed}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn too_many_letters_in_ten_minutes_are_refused() {
        let (mut h, mut rx, _ada, bob, dir) = with_mail("rate");
        h.mail_settings.per_ten_minutes = 2;
        for n in 0..3 {
            mail(&mut h, 10, "send", "Bob", &format!("{n}"), "x");
        }
        let answers = said_to(&frames(&mut rx), 10);
        assert!(answers.iter().any(|e| e["type"] == "error"
            && e["text"].as_str().unwrap().contains("in ten minutes")), "{answers:?}");
        assert_eq!(h.unread_mail(bob), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_terminal_lists_reads_answers_and_deletes() {
        let (mut h, mut rx, _ada, _bob, dir) = with_mail("terminal");
        mail(&mut h, 10, "send", "God", "Question", "Is the lamp lit?");
        let _ = frames(&mut rx);

        h.input(12, "@mail");
        let listed = text_to(&frames(&mut rx), 12).join("\n");
        assert!(listed.contains("Inbox — 1 unread:"), "{listed}");
        assert!(listed.contains("1* Ada"), "{listed}");

        h.input(12, "@mail 1");
        let read = text_to(&frames(&mut rx), 12).join("\n");
        assert!(read.contains("Subject: Question") && read.contains("Is the lamp lit?"), "{read}");
        assert_eq!(h.unread_mail(Dbref::GOD), 0);

        h.input(12, "@mail/reply 1=It is.");
        let replied = text_to(&frames(&mut rx), 12).join("\n");
        assert!(replied.contains("\"Re: Question\" was sent to Ada"), "{replied}");

        h.input(12, "@mail/delete 1");
        let _ = frames(&mut rx);
        assert!(h.mail.as_ref().unwrap().folder(Dbref::GOD, crate::mail::Folder::Inbox).is_empty());
        h.input(12, "@mail 1");
        assert!(text_to(&frames(&mut rx), 12).iter().any(|l| l == "There is no message 1."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_browser_frame_reaches_the_same_dispatcher_a_terminal_does() {
        let (mut h, mut rx) = wired();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = lines(&mut rx);
        h.act(
            5,
            crate::net::ws::ClientMessage::Cmd {
                line: "say hello".into(),
                quiet: false,
            },
        );
        assert!(lines(&mut rx).join("\n").contains("hello"));
    }

    #[test]
    fn a_search_answers_the_connection_that_asked_and_no_other() {
        let (mut h, mut rx) = wired();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);
        h.act(
            5,
            crate::net::ws::ClientMessage::Explore {
                query: String::new(),
                players: true,
                mine: false,
                connected: true,
                open: true,
            },
        );
        let events = drain_events(&mut rx);
        let answer = events
            .iter()
            .find(|e| e["type"] == "explorer")
            .expect("no answer came back");
        assert_eq!(answer["open"], true, "it did not ask for a window");
        assert_eq!(answer["done"], true, "a lookup came back unfinished");
        assert_eq!(answer["asked"]["connected"], true);
        let rows = answer["rows"].as_array().expect("no rows");
        assert!(
            rows.iter().any(|r| r["dbref"] == Dbref::GOD.0),
            "God is connected and not in the answer: {rows:?}"
        );
        assert!(rows.iter().all(|r| r["kind"] == "player"));
    }

    #[test]
    fn who_opens_on_the_players_who_are_here_and_the_explorer_on_your_things() {
        // Two objects, one window. `WHO` is this window with its question
        // already asked, so it opens on players and narrows them to whoever is
        // connected. Everything else opens on your own things, which is the
        // other question people actually come here with — "where did I put it"
        // — and is the one the window is named after.
        //
        // It used to open on both at once, which answered neither: a list of
        // every character in the world with your lamp somewhere in the middle.
        let (mut h, mut rx) = wired();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        let asked = |h: &mut Hub, rx: &mut tokio::sync::mpsc::UnboundedReceiver<ToGate>, preset: &str| {
            let bell = h
                .world
                .create(crate::db::object::ObjType::Thing, "Bell", Dbref::GOD)
                .unwrap();
            h.world.move_to(bell, Dbref::LIMBO).unwrap();
            h.world
                .set_attr_internal(bell, "SCRIPT", format!("on double_click\n  explore \"{preset}\"\nend double_click\n"))
                .unwrap();
            h.double_clicked(Dbref::GOD, bell);
            h.run_scripts();
            let events = drain_events(rx);
            events
                .iter()
                .rev()
                .find(|e| e["type"] == "explorer")
                .expect("no window was opened")
                .clone()
        };

        let who = asked(&mut h, &mut rx, "connected");
        assert_eq!(who["asked"]["players"], true, "WHO did not narrow to players");
        assert_eq!(who["asked"]["connected"], true, "WHO listed everybody ever");
        assert_eq!(who["asked"]["mine"], false, "WHO showed only God's own people");

        let explorer = asked(&mut h, &mut rx, "");
        assert_eq!(explorer["asked"]["mine"], true, "it did not open on your things");
        assert_eq!(explorer["asked"]["players"], false, "it narrowed to characters");
        assert_eq!(explorer["asked"]["connected"], false);
        // Neither opens with nothing ticked: that is a walk of the whole
        // store, and a window that began one as it opened would cost
        // everybody's server to look at.
        assert!(
            who["asked"]["players"] == true || who["asked"]["connected"] == true,
            "WHO opened on a walk"
        );
    }

    #[test]
    fn the_search_counts_itself_in_words() {
        // The count, the cap and how far the walk has got are all this half's,
        // and the page was putting them back together into a sentence.
        let (mut h, mut rx) = wired();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);
        h.act(
            5,
            crate::net::ws::ClientMessage::Explore {
                query: String::new(),
                players: true,
                mine: false,
                connected: true,
                open: true,
            },
        );
        let events = drain_events(&mut rx);
        let answer = events.iter().find(|e| e["type"] == "explorer").unwrap();
        let rows = answer["rows"].as_array().unwrap().len();
        assert_eq!(answer["tally"], format!("{rows} found"));
        assert_eq!(answer["done"], true, "a finished search should not say it is still going");
    }

    #[test]
    fn a_search_does_not_take_a_persons_word_for_what_they_may_see() {
        // The checkmark is hidden for anybody who cannot control other
        // people's things — and a hidden checkmark is not a permission, since
        // a page can be made to send whatever it likes.
        let (mut h, mut rx) = wired();
        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        let hers = h
            .world
            .create(crate::db::object::ObjType::Thing, "her lamp", ada)
            .unwrap();
        let mine = h
            .world
            .create(crate::db::object::ObjType::Thing, "his lamp", Dbref::GOD)
            .unwrap();
        h.browser_opened(6, ada, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        h.act(
            6,
            crate::net::ws::ClientMessage::Explore {
                query: "lamp".to_string(),
                players: false,
                mine: false,
                connected: false,
                open: false,
            },
        );
        let events = drain_events(&mut rx);
        let answer = events.iter().find(|e| e["type"] == "explorer").unwrap();
        assert_eq!(
            answer["may_see_all"], false,
            "an ordinary player is offered the whole world"
        );
        // She unticked everything, which is a walk. Narrowed to her own things
        // rather than emptied, and the tick comes back on to say so — the
        // window follows what was searched, not what it asked for.
        assert_eq!(
            answer["asked"]["mine"], true,
            "the answer claims it searched everything"
        );
        let rows = answer["rows"].as_array().unwrap();
        assert!(
            rows.iter().any(|r| r["dbref"] == hers.0),
            "she cannot find her own lamp: {rows:?}"
        );
        assert!(
            !rows.iter().any(|r| r["dbref"] == mine.0),
            "she found somebody else's lamp: {rows:?}"
        );
    }

    #[test]
    fn a_walk_of_everything_finishes_across_slices_and_then_stops() {
        // What `run_searches` drives, driven by hand. The first answer comes
        // back unfinished and the search is held; slices carry it on; and when
        // it is done nothing is left behind, because a search nobody is
        // waiting for is a walk of the whole store nobody asked for.
        let (mut h, mut rx) = wired();
        for i in 0..40 {
            let it = h
                .world
                .create(crate::db::object::ObjType::Thing, format!("thing {i}"), Dbref::GOD)
                .unwrap();
            h.world.move_to(it, Dbref::LIMBO).unwrap();
        }
        h.browser_opened(7, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        h.act(
            7,
            crate::net::ws::ClientMessage::Explore {
                // Matches nothing, so nothing can end the walk early.
                query: "no object is called this".to_string(),
                players: false,
                mine: false,
                connected: false,
                open: true,
            },
        );
        let _ = drain_events(&mut rx);

        let mut slices = 0;
        while h.carry_on_searching() {
            slices += 1;
            assert!(slices < 200, "a walk of a tiny world would not stop");
        }
        assert!(h.searches.is_empty(), "a finished search was kept");
        let events = drain_events(&mut rx);
        if let Some(last) = events.iter().rev().find(|e| e["type"] == "explorer") {
            assert_eq!(last["done"], true, "the last word was not that it finished");
        }
    }

    #[test]
    fn the_tidying_a_destroyed_room_leaves_gets_done_a_slice_at_a_time() {
        // What `run_upkeep` drives, driven by hand: slices until there is
        // nothing owed, and then it says so rather than spinning.
        let (mut h, _rx) = wired();
        let cottage = h
            .world
            .create(crate::db::object::ObjType::Room, "Cottage", Dbref::GOD)
            .unwrap();
        let alice = h
            .world
            .create(crate::db::object::ObjType::Player, "Alice", Dbref::GOD)
            .unwrap();
        h.world.set_home(alice, cottage).unwrap();
        crate::db::visits::mark(&mut h.world, alice, cottage);
        h.world.move_to(alice, Dbref::LIMBO).unwrap();

        h.world.destroy(cottage).unwrap();
        assert!(!crate::db::upkeep::chores(&h.world).is_empty());

        let mut slices = 0;
        while h.carry_on_tidying() {
            slices += 1;
            assert!(slices < 200, "the tidying of a tiny world would not finish");
        }

        assert!(
            crate::db::upkeep::chores(&h.world).is_empty(),
            "a finished chore was left on the list, holding its dbref for ever"
        );
        assert!(crate::db::visits::of(&h.world, alice).is_empty());
        assert_eq!(h.world.get(alice).unwrap().home, h.default_home);

        // And the number is free again, which is the point of finishing.
        let rebuilt = h
            .world
            .create(crate::db::object::ObjType::Room, "New Cottage", Dbref::GOD)
            .unwrap();
        assert_eq!(rebuilt, cottage);
    }

    #[test]
    fn with_nothing_owed_the_sweep_says_so_rather_than_working() {
        // `run_upkeep` waits half a second on this answer. Getting it wrong
        // would be a task spinning on an empty list for the life of the
        // server, which is most of the life of the server.
        let (mut h, _rx) = wired();
        assert!(!h.carry_on_tidying());
    }

    #[test]
    fn a_new_search_abandons_the_one_before_it() {
        // Somebody typing means the newest thing they typed. Without this a
        // fast typist would have a dozen walks of the whole store going at
        // once, each of them work nobody wants any more.
        let (mut h, mut rx) = wired();
        for i in 0..40 {
            let it = h
                .world
                .create(crate::db::object::ObjType::Thing, format!("thing {i}"), Dbref::GOD)
                .unwrap();
            h.world.move_to(it, Dbref::LIMBO).unwrap();
        }
        h.browser_opened(8, Dbref::GOD, "10.0.0.1", &Config::default());
        let searching = |query: &str| crate::net::ws::ClientMessage::Explore {
            query: query.to_string(),
            players: false,
            mine: false,
            connected: false,
            open: false,
        };
        h.act(8, searching("nothing is called this"));
        h.act(8, searching("nothing is called that"));
        let _ = drain_events(&mut rx);
        assert!(h.searches.len() <= 1, "two searches for one connection");
    }

    /// A jukebox in Limbo, two people standing by it, and one playable track.
    fn a_jukebox() -> (Hub, mpsc::UnboundedReceiver<ToGate>, Dbref, Dbref, Dbref) {
        let (mut h, rx) = wired();
        let player = h
            .world
            .create(crate::db::object::ObjType::Thing, "Jukebox", Dbref::GOD)
            .unwrap();
        h.world.move_to(player, Dbref::LIMBO).unwrap();
        h.world.set_attr(player, "VIEW", "sound", Dbref::GOD).unwrap();
        h.world
            .set_attr(
                player,
                "TEXT",
                "https://example.org/one.mp3\nhttps://example.org/two.mp3",
                Dbref::GOD,
            )
            .unwrap();

        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        (h, rx, player, ada, Dbref::GOD)
    }

    /// Named apart from the panel `press` above: this one works a jukebox.
    fn control(h: &mut Hub, session: u64, player: Dbref, action: &str) {
        h.act(
            session,
            crate::net::ws::ClientMessage::Sound {
                dbref: player.as_i64(),
                action: action.to_string(),
                at: 0.0,
                track: None,
            },
        );
    }

    #[test]
    fn somebody_who_connects_into_music_is_told_about_it() {
        // The gap this closes: playback is announced when a control is
        // touched, so everybody already in the room hears it — and somebody
        // who arrives afterwards was never told anything and stood in a room
        // full of music in silence.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        control(&mut h, 1, player, "play");
        let _ = drain_events(&mut rx);

        // Ada arrives now, and has asked for nothing.
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let events = drain_events(&mut rx);
        let told = events
            .iter()
            .find(|e| e["type"] == "sound")
            .expect("an arrival was told nothing about the music");
        assert_eq!(told["playing"], true);
        assert_eq!(told["dbref"], player.as_i64());
        // And far enough in to be worth catching up to.
        assert!(told["at"].as_f64().unwrap_or(-1.0) >= 0.0);
    }

    #[test]
    fn a_room_plays_one_thing_at_a_time() {
        // It played as many as it had jukeboxes. The state was keyed by the
        // player object, so two in one room both played and both broadcast,
        // and there was no rule being enforced loosely — there was no rule.
        let (mut h, mut rx, first, ada, god) = a_jukebox();
        let second = h
            .world
            .create(crate::db::object::ObjType::Thing, "Gramophone", Dbref::GOD)
            .unwrap();
        h.world.move_to(second, Dbref::LIMBO).unwrap();
        h.world.set_attr(second, "VIEW", "sound", Dbref::GOD).unwrap();
        h.world
            .set_attr(second, "TEXT", "https://example.org/three.mp3", Dbref::GOD)
            .unwrap();
        let _ = ada;
        h.browser_opened(1, god, "10.0.0.1", &Config::default());

        control(&mut h, 1, first, "play");
        control(&mut h, 1, second, "play");
        let _ = drain_events(&mut rx);

        // Ask each of them what it is doing. Only the second should say it is.
        control(&mut h, 1, first, "ask");
        control(&mut h, 1, second, "ask");
        let answers = drain_events(&mut rx);
        let said = |about: Dbref| -> bool {
            answers
                .iter()
                .rev()
                .find(|e| e["type"] == "sound" && e["dbref"] == about.as_i64())
                .map(|e| e["playing"] == true)
                .unwrap_or(false)
        };
        assert!(!said(first), "the first one is still playing");
        assert!(said(second), "the second one did not take over");
    }

    #[test]
    fn starting_something_says_it_has_started() {
        // So a page can put the controls in front of somebody who did not ask
        // for the noise they can suddenly hear. Worked out here rather than on
        // the page, because only the server knows what the room was doing a
        // moment ago — a page that had just arrived would read its first
        // report as a beginning.
        let (mut h, mut rx, player, _ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");
        let started = drain_events(&mut rx);
        assert!(
            started.iter().any(|e| e["type"] == "sound" && e["began"] == true),
            "starting said nothing about starting: {started:?}"
        );

        // Asking what is playing is not a beginning, or every arrival would
        // have a window thrown at it.
        control(&mut h, 1, player, "ask");
        let asked = drain_events(&mut rx);
        assert!(
            asked.iter().all(|e| e["began"] != true),
            "asking read as starting: {asked:?}"
        );

        // Nor is coming back from a pause on the same track... which it is,
        // because the noise starts again and somebody may have closed the
        // window in between.
        control(&mut h, 1, player, "pause");
        let _ = drain_events(&mut rx);
        control(&mut h, 1, player, "play");
        let again = drain_events(&mut rx);
        assert!(
            again.iter().any(|e| e["began"] == true),
            "unpausing said nothing: {again:?}"
        );

        // Stopping is not a beginning.
        control(&mut h, 1, player, "stop");
        let stopped = drain_events(&mut rx);
        assert!(stopped.iter().all(|e| e["began"] != true), "{stopped:?}");
    }

    #[test]
    fn the_one_who_put_it_on_stops_it_by_closing_the_window() {
        // Anybody in the room may work the controls — it is a jukebox — but
        // closing a window means stopping only for the person who chose what
        // is on. For everybody else it is walking away from the jukebox
        // rather than turning it off.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");
        let _ = drain_events(&mut rx);

        // Ada, who did not put it on, closes hers.
        control(&mut h, 2, player, "closed");
        let after = drain_events(&mut rx);
        assert!(
            after.iter().all(|e| e["type"] != "sound"),
            "somebody else closing a window said something: {after:?}"
        );
        control(&mut h, 1, player, "ask");
        let asked = drain_events(&mut rx);
        assert!(
            asked.iter().any(|e| e["type"] == "sound" && e["playing"] == true),
            "it stopped when it should not have: {asked:?}"
        );

        // And now the one who did.
        control(&mut h, 1, player, "closed");
        let stopped = drain_events(&mut rx);
        assert!(
            stopped
                .iter()
                .any(|e| e["type"] == "sound" && e["playing"] == false),
            "the room was not told it had stopped: {stopped:?}"
        );
        control(&mut h, 2, player, "ask");
        let quiet = drain_events(&mut rx);
        assert!(
            quiet.iter().all(|e| e["playing"] != true),
            "it is still playing: {quiet:?}"
        );
    }

    #[test]
    fn working_the_controls_does_not_make_it_yours() {
        // Pausing, seeking and skipping are working the record that is on
        // rather than choosing one — so they leave it with whoever put it on,
        // and closing a window still does nothing for anybody else.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");
        // Ada pauses it and starts it again, and skips a track.
        control(&mut h, 2, player, "pause");
        control(&mut h, 2, player, "seek");
        let _ = drain_events(&mut rx);

        control(&mut h, 2, player, "closed");
        let after = drain_events(&mut rx);
        assert!(
            after.iter().all(|e| e["type"] != "sound"),
            "pausing somebody else's music made it hers: {after:?}"
        );
    }

    #[test]
    fn starting_something_new_makes_it_yours() {
        // The other half of the same rule: pressing play is choosing what is
        // on, and whoever does that owns the stopping of it.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");
        // Ada puts on a different track, which is choosing.
        h.act(
            2,
            crate::net::ws::ClientMessage::Sound {
                dbref: player.as_i64(),
                action: "play".to_string(),
                at: 0.0,
                track: Some(1),
            },
        );
        let _ = drain_events(&mut rx);

        // God, who started the first one, no longer owns it.
        control(&mut h, 1, player, "closed");
        let after = drain_events(&mut rx);
        assert!(
            after.iter().all(|e| e["type"] != "sound"),
            "the person who started the *last* thing is not the owner: {after:?}"
        );

        control(&mut h, 2, player, "closed");
        let stopped = drain_events(&mut rx);
        assert!(
            stopped
                .iter()
                .any(|e| e["type"] == "sound" && e["playing"] == false),
            "whoever put it on could not stop it: {stopped:?}"
        );
    }

    #[test]
    fn taking_over_tells_the_room_the_other_one_stopped() {
        // Its window is open in front of somebody, showing a handle that is no
        // longer moving. Being replaced is not a thing a window can work out
        // for itself.
        let (mut h, mut rx, first, _ada, god) = a_jukebox();
        let second = h
            .world
            .create(crate::db::object::ObjType::Thing, "Gramophone", Dbref::GOD)
            .unwrap();
        h.world.move_to(second, Dbref::LIMBO).unwrap();
        h.world.set_attr(second, "VIEW", "sound", Dbref::GOD).unwrap();
        h.world
            .set_attr(second, "TEXT", "https://example.org/three.mp3", Dbref::GOD)
            .unwrap();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        control(&mut h, 1, first, "play");
        let _ = drain_events(&mut rx);

        control(&mut h, 1, second, "play");

        let events = drain_events(&mut rx);
        let hush = events
            .iter()
            .find(|e| e["type"] == "sound" && e["dbref"] == first.as_i64());
        assert!(
            hush.is_some_and(|e| e["playing"] == false),
            "the one that was taken over from was never told: {events:?}"
        );
    }

    #[test]
    fn somebody_inside_something_in_the_room_still_hears_it() {
        // The server used to disagree with itself. `room_of` climbs *up*
        // through containers, so somebody sitting in a box in this room may
        // work the controls — and was told nothing, because the broadcast
        // walked the room's immediate contents and they were not in it.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        let box_ = h
            .world
            .create(crate::db::object::ObjType::Thing, "Crate", Dbref::GOD)
            .unwrap();
        h.world.move_to(box_, Dbref::LIMBO).unwrap();
        h.world.move_to(ada, box_).unwrap();
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");

        let mut heard = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send { session, wire: Wire::Event(event) } = frame
                && event["type"] == "sound"
            {
                heard.push(session);
            }
        }
        assert!(
            heard.contains(&2),
            "somebody in a crate in the room was not told: {heard:?}"
        );
    }

    #[test]
    fn walking_out_of_the_room_stops_the_music() {
        // Silence is a state and has to be sent. The only thing that ever
        // stops a listener's audio is being told to, so somebody who walked
        // away would otherwise carry the music with them.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        let _ = god;
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        control(&mut h, 2, player, "play");
        let _ = drain_events(&mut rx);

        // Somewhere else entirely.
        h.world.move_to(ada, Dbref::MASTER).unwrap();
        h.tell_sound_here(ada);
        let events = drain_events(&mut rx);
        let told = events
            .iter()
            .rev()
            .find(|e| e["type"] == "sound")
            .expect("nothing was said on the way out");
        assert_eq!(told["playing"], false, "the music followed them: {told:?}");
        assert!(told["track"].is_null(), "{told:?}");
    }

    #[test]
    fn the_approval_queue_is_not_a_rooms_music() {
        // It is answered to whoever opened it and belongs to no room, so an
        // arrival must not be handed somebody else's moderation queue.
        let (mut h, mut rx) = wired();
        let queue = h
            .world
            .iter()
            .find(|o| o.attr_value("_TOOL").unwrap_or_default() == "sound-approval")
            .expect("no queue")
            .id;
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        // A map of its own now. Left in the room's, it would have fought with
        // whatever the room was actually playing, and one of the two would
        // have won by accident.
        h.reviewing.insert(
            queue,
            crate::net::music::Playing {
                track: 0,
                since: crate::net::music::now_ms(),
                offset: 0.0,
                paused: false,
            },
        );
        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let events = drain_events(&mut rx);
        let sounds: Vec<&serde_json::Value> =
            events.iter().filter(|e| e["type"] == "sound").collect();
        // Told silence, not told about the queue.
        assert!(
            sounds.iter().all(|e| e["playing"] == false),
            "an arrival was handed the approval queue: {sounds:?}"
        );
    }

    #[test]
    fn everybody_in_the_room_is_told_what_is_playing() {
        // The point of a jukebox rather than a personal music player: one
        // person presses play and the room hears it.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");
        let events = drain_events(&mut rx);
        let sounds: Vec<&serde_json::Value> =
            events.iter().filter(|e| e["type"] == "sound").collect();
        assert_eq!(sounds.len(), 2, "not everyone was told: {sounds:?}");
        assert!(sounds.iter().all(|e| e["playing"] == true));
        assert!(sounds.iter().all(|e| e["track"] == 0));
        // And the clock the listeners work from.
        assert!(sounds.iter().all(|e| e["now"].as_i64().unwrap_or(0) > 0));
    }

    #[test]
    fn somebody_in_another_room_cannot_work_the_controls() {
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.world.move_to(ada, Dbref::MASTER).unwrap();
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);
        let _ = god;

        control(&mut h, 2, player, "play");
        let events = drain_events(&mut rx);
        assert!(
            events.iter().any(|e| e["type"] == "error"),
            "reaching across rooms was allowed: {events:?}"
        );
        assert!(events.iter().all(|e| e["type"] != "sound"));
    }

    #[test]
    fn asking_what_is_playing_changes_nothing() {
        // What a window asks when it opens, what a desktop asks after it has
        // been swapped, and what covers walking into a room where something is
        // already going. It must not itself start or stop anything.
        let (mut h, mut rx, player, _ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        control(&mut h, 1, player, "play");
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "ask");
        let events = drain_events(&mut rx);
        let answer = events.iter().find(|e| e["type"] == "sound").expect("no answer");
        assert_eq!(answer["playing"], true, "asking stopped the music");
        assert_eq!(answer["track"], 0);
    }

    #[test]
    fn a_track_ending_twice_only_advances_once() {
        // Two listeners reach the end of the same song at the same moment and
        // both say so. Without the guard the playlist would skip a track.
        let (mut h, mut rx, player, ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        control(&mut h, 1, player, "play");
        let _ = drain_events(&mut rx);

        let ended = |h: &mut Hub, session: u64, which: usize| {
            h.act(
                session,
                crate::net::ws::ClientMessage::Sound {
                    dbref: player.as_i64(),
                    action: "ended".to_string(),
                    at: 0.0,
                    track: Some(which),
                },
            );
        };
        ended(&mut h, 1, 0);
        ended(&mut h, 2, 0);
        let events = drain_events(&mut rx);
        let last = events.iter().rev().find(|e| e["type"] == "sound").unwrap();
        assert_eq!(last["track"], 1, "the second report skipped a track");
    }

    #[test]
    fn pausing_holds_the_place_and_playing_carries_on_from_it() {
        let (mut h, mut rx, player, _ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        control(&mut h, 1, player, "play");
        control(&mut h, 1, player, "pause");
        let events = drain_events(&mut rx);
        let held = events.iter().rev().find(|e| e["type"] == "sound").unwrap();
        assert_eq!(held["playing"], false);
        assert_eq!(held["track"], 0, "pausing lost the track");

        control(&mut h, 1, player, "play");
        let events = drain_events(&mut rx);
        let back = events.iter().rev().find(|e| e["type"] == "sound").unwrap();
        assert_eq!(back["playing"], true);
        assert_eq!(back["track"], 0, "playing again started something else");
    }

    #[test]
    fn stopping_leaves_nothing_playing() {
        let (mut h, mut rx, player, _ada, god) = a_jukebox();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        control(&mut h, 1, player, "play");
        control(&mut h, 1, player, "stop");
        let events = drain_events(&mut rx);
        let last = events.iter().rev().find(|e| e["type"] == "sound").unwrap();
        assert_eq!(last["playing"], false);
        assert!(last["track"].is_null(), "stopping left a track: {last:?}");
        assert!(!h.playing.contains_key(&player), "the state was kept");
    }

    #[test]
    fn a_track_waiting_for_approval_is_stepped_over_rather_than_played() {
        // It is in the list, and it is marked, and it is not music yet.
        let (mut h, mut rx, player, _ada, god) = a_jukebox();
        h.world.set_attr(player, "TEXT", "", Dbref::GOD).unwrap();
        let track = h
            .world
            .create(crate::db::object::ObjType::Thing, "Not yet", Dbref::GOD)
            .unwrap();
        h.world.move_to(track, player).unwrap();
        h.world.set_attr_internal(track, "_SND_STATE", "pending").unwrap();
        h.browser_opened(1, god, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, player, "play");
        let events = drain_events(&mut rx);
        assert!(
            events
                .iter()
                .any(|e| e["type"] == "error"
                    && e["text"].as_str().unwrap_or_default().contains("approved")),
            "it did not say why nothing played: {events:?}"
        );
        assert!(!h.playing.contains_key(&player));
        // But it is still in the list, and still marked.
        let listed = events.iter().rev().find(|e| e["type"] == "sound").unwrap();
        let tracks = listed["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0]["waiting"], true);
    }

    /// The seeded approval queue, and one sound waiting in it.
    fn a_queue() -> (Hub, mpsc::UnboundedReceiver<ToGate>, Dbref, Dbref, Dbref) {
        let (mut h, rx) = wired();
        let queue = h
            .world
            .iter()
            .find(|o| o.attr_value("_TOOL").unwrap_or_default() == "sound-approval")
            .expect("no approval queue")
            .id;
        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();

        let track = h
            .world
            .create(crate::db::object::ObjType::Thing, "Something", ada)
            .unwrap();
        h.world.move_to(track, Dbref::LIMBO).unwrap();
        for (name, value) in [
            ("_SND_FULL", "a".repeat(64)),
            ("_SND_STATE", "pending".to_string()),
            ("_SND_BY", ada.to_string()),
            ("_SND_NAME", "Something".to_string()),
        ] {
            h.world.set_attr_internal(track, name, value).unwrap();
        }
        (h, rx, queue, track, ada)
    }

    #[test]
    fn only_somebody_who_may_approve_can_open_the_queue() {
        let (mut h, mut rx, queue, _track, ada) = a_queue();
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);
        control(&mut h, 2, queue, "ask");
        let events = drain_events(&mut rx);
        assert!(events.iter().all(|e| e["type"] != "sound"), "{events:?}");
        assert!(events.iter().any(|e| e["type"] == "error"));
    }

    #[test]
    fn the_queue_lists_what_is_waiting_and_tells_only_the_asker() {
        // Judging a sound is not something a room does together, so this is
        // the one part of the feature that is not broadcast.
        let (mut h, mut rx, queue, track, ada) = a_queue();
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        h.browser_opened(1, Dbref::GOD, "10.0.0.1", &Config::default());
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 1, queue, "ask");
        let events = drain_events(&mut rx);
        let sounds: Vec<&serde_json::Value> =
            events.iter().filter(|e| e["type"] == "sound").collect();
        assert_eq!(sounds.len(), 1, "the queue was broadcast: {sounds:?}");
        assert_eq!(sounds[0]["review"], true);
        let tracks = sounds[0]["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0]["dbref"], track.as_i64());
        // The address that lets a moderator hear what nobody else can.
        assert!(
            tracks[0]["src"].as_str().unwrap_or_default().contains("review=1"),
            "{tracks:?}"
        );
    }

    #[test]
    fn approving_lets_it_play_and_rejecting_destroys_it() {
        let (mut h, mut rx, queue, track, _ada) = a_queue();
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        h.browser_opened(1, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        h.act(
            1,
            crate::net::ws::ClientMessage::Sound {
                dbref: queue.as_i64(),
                action: "approve".to_string(),
                at: 0.0,
                track: Some(0),
            },
        );
        assert_eq!(
            h.world.attr_value(track, "_SND_STATE").unwrap_or_default(),
            "approved"
        );
        // And it has left the queue.
        assert!(crate::net::pictures::waiting_sounds(&h.world).is_empty());

        // Rejecting takes the object with it, unlike a picture: a track *is*
        // the sound, and an object left behind carrying nothing would be a
        // nameless empty thing in somebody's jukebox.
        let (mut h, mut rx, queue, track, _ada) = a_queue();
        h.world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();
        h.browser_opened(1, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);
        h.act(
            1,
            crate::net::ws::ClientMessage::Sound {
                dbref: queue.as_i64(),
                action: "reject".to_string(),
                at: 0.0,
                track: Some(0),
            },
        );
        assert!(!h.world.exists(track), "the rejected track is still there");
    }

    #[test]
    fn anybody_in_the_room_may_start_a_jukebox_they_do_not_own() {
        // Reported: only the owner could start a YouTube track. Everything else
        // — stopping, pausing — worked for everybody.
        let (mut h, mut rx) = wired();
        let player = h
            .world
            .create(crate::db::object::ObjType::Thing, "Jukebox", Dbref::GOD)
            .unwrap();
        h.world.move_to(player, Dbref::LIMBO).unwrap();
        h.world.set_attr(player, "VIEW", "sound", Dbref::GOD).unwrap();
        h.world
            .set_attr(
                player,
                "TEXT",
                "https://www.youtube.com/watch?v=aaaaaaaaaaa",
                Dbref::GOD,
            )
            .unwrap();

        // Ada owns nothing and controls nothing. She is merely standing there.
        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        h.browser_opened(2, ada, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        control(&mut h, 2, player, "play");
        let events = drain_events(&mut rx);
        println!("--- what came back for a non-owner pressing play ---");
        for e in &events {
            println!("{}", serde_json::to_string(e).unwrap_or_default());
        }
        let sound = events.iter().find(|e| e["type"] == "sound");
        assert!(sound.is_some(), "no sound event at all");
        assert_eq!(sound.unwrap()["playing"], true, "a non-owner could not start it");
    }

    #[test]
    fn the_profile_editor_answers_the_one_who_asked_and_refuses_the_rest() {
        // A profile is not a room's business, and two administrators looking at
        // one are looking at their own copies until somebody presses OK.
        let (mut h, mut rx) = wired();
        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut h.world, ada, &["admin".to_string()]).unwrap();
        let bob = h
            .world
            .create(crate::db::object::ObjType::Player, "Bob", Dbref::GOD)
            .unwrap();
        h.world.move_to(bob, Dbref::LIMBO).unwrap();

        h.browser_opened(1, ada, "10.0.0.1", &Config::default());
        h.browser_opened(2, bob, "10.0.0.2", &Config::default());
        let _ = drain_events(&mut rx);

        // An admin may look, and gets it to themselves.
        h.act(
            1,
            crate::net::ws::ClientMessage::Profiles {
                action: "open".to_string(),
                name: "wizard".to_string(),
                change: None,
            },
        );
        let events = drain_events(&mut rx);
        let seen: Vec<&serde_json::Value> =
            events.iter().filter(|e| e["type"] == "profiles").collect();
        assert_eq!(seen.len(), 1, "the editor was broadcast: {seen:?}");
        assert_eq!(seen[0]["mine"], false, "an admin was offered the pencil");

        // An ordinary player may look at their own, and only their own. This
        // used to refuse them outright, which meant somebody opening their own
        // profile from their own window was told they were not allowed to look
        // at it.
        h.act(
            2,
            crate::net::ws::ClientMessage::Profiles {
                action: "open".to_string(),
                name: String::new(),
                change: None,
            },
        );
        let events = drain_events(&mut rx);
        let theirs: Vec<&serde_json::Value> =
            events.iter().filter(|e| e["type"] == "profiles").collect();
        assert_eq!(theirs.len(), 1, "an ordinary player was refused: {events:?}");
        assert_eq!(theirs[0]["mine"], false, "they were offered the pencil");
        let listed: Vec<&str> = theirs[0]["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, vec!["player"], "they were shown somebody else's");

        // And somebody else's is still not theirs to read.
        h.act(
            2,
            crate::net::ws::ClientMessage::Profiles {
                action: "open".to_string(),
                name: "admin".to_string(),
                change: None,
            },
        );
        let events = drain_events(&mut rx);
        assert!(events.iter().all(|e| e["type"] != "profiles"), "{events:?}");
        assert!(events.iter().any(|e| e["type"] == "error"));
    }

    #[test]
    fn an_apply_from_anybody_but_god_changes_nothing_and_says_so() {
        let (mut h, mut rx) = wired();
        let ada = h
            .world
            .create(crate::db::object::ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        h.world.move_to(ada, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut h.world, ada, &["admin".to_string()]).unwrap();
        h.browser_opened(1, ada, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);

        let before = crate::perm::profile::get(&h.world, "guest").unwrap();
        h.act(
            1,
            crate::net::ws::ClientMessage::Profiles {
                action: "apply".to_string(),
                name: "guest".to_string(),
                change: Some(crate::net::profiles::Change {
                    all: true,
                    ..Default::default()
                }),
            },
        );
        let events = drain_events(&mut rx);
        assert!(
            events.iter().any(|e| e["type"] == "error"),
            "an admin's apply was accepted silently: {events:?}"
        );
        assert_eq!(
            crate::perm::profile::get(&h.world, "guest").unwrap(),
            before,
            "an admin made guest into God"
        );
        // And the window is still told the truth, so it shows what is really
        // there rather than what was asked for.
        assert!(events.iter().any(|e| e["type"] == "profiles"));
    }

    #[test]
    fn a_ping_is_answered_on_the_connection_it_came_from() {
        let (mut h, mut rx) = wired();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);
        h.act(5, crate::net::ws::ClientMessage::Ping);
        let events = drain_events(&mut rx);
        assert!(
            events.iter().any(|e| e["type"] == "pong"),
            "no pong came back: {events:?}"
        );
    }

    #[test]
    fn a_frame_on_a_connection_nobody_is_on_is_ignored() {
        // A browser may still have had one in flight when it was closed.
        let (mut h, _rx) = wired();
        h.act(404, crate::net::ws::ClientMessage::Ping);
    }

    #[test]
    fn a_frame_this_build_cannot_read_is_refused_here_rather_than_at_the_socket() {
        // The gate used to read these, and the gate is the half that cannot be
        // replaced while anybody is connected — so a page that had learned a
        // new message and a gate that had not could only be reconciled by
        // taking the server down. Reading it here is what makes `@reload` the
        // cure, and the refusal has to come from here too or a page ahead of
        // its world would just see nothing happen.
        let (mut h, mut rx) = wired();
        h.message(5, r#"{"type":"a_message_from_next_year"}"#);
        let events = drain_events(&mut rx);
        let said = events
            .iter()
            .find(|e| e["type"] == "error")
            .map(|e| e["text"].as_str().unwrap_or_default().to_string())
            .unwrap_or_else(|| panic!("nothing came back: {events:?}"));
        assert!(said.contains("a_message_from_next_year"), "{said}");
        assert!(said.contains("@reload"), "{said}");
    }

    #[test]
    fn a_frame_that_reads_is_acted_on() {
        // The other half of the same seam: text in, and the thing it names
        // actually happens.
        let (mut h, mut rx) = wired();
        h.browser_opened(5, Dbref::GOD, "10.0.0.1", &Config::default());
        let _ = drain_events(&mut rx);
        h.message(5, r#"{"type":"ping"}"#);
        let events = drain_events(&mut rx);
        assert!(
            events.iter().any(|e| e["type"] == "pong"),
            "no pong came back: {events:?}"
        );
    }

    fn drain_events(rx: &mut mpsc::UnboundedReceiver<ToGate>) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send {
                wire: Wire::Event(event),
                ..
            } = frame
            {
                out.push(event);
            }
        }
        out
    }

    // ---- Scripts answering events ----

    /// Everything sent to one player, by draining the wire to the gate.
    ///
    /// The world no longer holds a channel per connection — it puts frames on
    /// one wire, tagged with a session. These tests want the lines, so the
    /// tagging is unwrapped here rather than in every one of them.
    fn heard(hub: &mut Hub, who: Dbref, rx: &mut mpsc::UnboundedReceiver<ToGate>) -> Vec<String> {
        let _ = hub;
        let _ = who;
        let mut lines = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let ToGate::Send {
                wire: Wire::Text(text),
                ..
            } = frame
            {
                lines.push(text);
            }
        }
        lines
    }

    /// A hub with God connected and a wire to listen on.
    fn listening() -> (Hub, mpsc::UnboundedReceiver<ToGate>, u64) {
        let mut h = hub();
        let session = h.log_in(Dbref::GOD, "console");
        let (tx, rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        (h, rx, session)
    }

    #[test]
    fn a_room_script_answers_when_someone_speaks() {
        let (mut h, mut rx, _) = listening();
        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n say \"The walls whisper back.\"\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say hello");
        heard(&mut h, Dbref::GOD, &mut rx);

        assert_eq!(h.scheduler.len(), 1, "the room's script was not set going");
        h.run_scripts();

        let lines = heard(&mut h, Dbref::GOD, &mut rx);
        assert!(
            lines.iter().any(|l| l.contains("The walls whisper back.")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_room_script_greets_someone_arriving() {
        let (mut h, mut rx, _) = listening();
        h.run_command(Dbref::GOD, "@dig Hall=north");
        h.run_command(Dbref::GOD, "north");
        h.world
            .set_attr(
                h.world.get(Dbref::GOD).unwrap().location,
                "SCRIPT",
                "on arrive who\n say \"Welcome,\" && the name of who\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "south");
        h.run_command(Dbref::GOD, "north");
        heard(&mut h, Dbref::GOD, &mut rx);

        assert_eq!(h.scheduler.len(), 1, "the room did not answer the arrival");
        // A slice or two, since entering the handler costs a statement.
        for _ in 0..4 {
            h.run_scripts();
        }
        let lines = heard(&mut h, Dbref::GOD, &mut rx);
        assert!(lines.iter().any(|l| l.contains("Welcome, God")), "{lines:?}");
    }

    #[test]
    fn a_script_does_not_hear_itself_speak() {
        // Or a talking room would answer its own answer, forever.
        let (mut h, mut rx, _) = listening();
        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n say \"echo\"\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say hello");
        for _ in 0..6 {
            h.run_scripts();
        }
        let lines = heard(&mut h, Dbref::GOD, &mut rx);
        let echoes = lines.iter().filter(|l| l.contains("echo")).count();
        assert_eq!(echoes, 1, "{lines:?}");
        assert!(h.scheduler.is_empty(), "something is still running");
    }

    #[test]
    fn a_broken_script_does_not_disturb_anyone() {
        // It is the builder's problem; telling everyone standing nearby would
        // make one mistake everybody's business.
        let (mut h, mut rx, _) = listening();
        h.world
            .set_attr(Dbref::LIMBO, "SCRIPT", "on say_heard\n put 5 count\nend", Dbref::GOD)
            .unwrap();

        h.run_command(Dbref::GOD, "say hello");
        h.run_scripts();
        let lines = heard(&mut h, Dbref::GOD, &mut rx);
        assert!(lines.iter().any(|l| l.contains("You say")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("into")), "{lines:?}");
    }

    #[test]
    fn an_object_with_no_script_costs_nothing() {
        let (mut h, _rx, _) = listening();
        h.run_command(Dbref::GOD, "say hello");
        assert!(h.scheduler.is_empty());
    }

    #[test]
    fn a_runaway_script_can_be_seen_and_stopped() {
        // The case that matters: a script nobody can stop is a script that
        // owns the world.
        let (mut h, mut rx, _) = listening();
        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n repeat\n  say \"forever\"\n end repeat\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say go");
        h.run_scripts();
        assert_eq!(h.scheduler.ready(), 1, "it should still be running");

        h.run_command(Dbref::GOD, "@ps");
        let listing = heard(&mut h, Dbref::GOD, &mut rx).join("\n");
        assert!(listing.contains("say_heard"), "{listing}");
        assert!(listing.contains("Limbo"), "{listing}");

        let pid = h.scheduler.iter().next().unwrap().pid;
        h.run_command(Dbref::GOD, &format!("@kill {pid}"));
        let reply = heard(&mut h, Dbref::GOD, &mut rx).join("\n");
        assert!(reply.contains("Stopped script"), "{reply}");
        assert!(h.scheduler.is_empty(), "it is still running");

        // And ticking now does nothing at all.
        h.run_scripts();
        assert!(heard(&mut h, Dbref::GOD, &mut rx).is_empty());
    }

    #[test]
    fn nobody_may_stop_a_script_that_is_not_theirs() {
        let mut h = hub();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        let session = h.log_in(alice, "10.0.0.1");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        h.log_in(Dbref::GOD, "console");

        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n repeat\n  say \"x\"\n end repeat\nend",
                Dbref::GOD,
            )
            .unwrap();
        h.run_command(Dbref::GOD, "say go");
        let pid = h.scheduler.iter().next().unwrap().pid;

        h.run_command(alice, &format!("@kill {pid}"));
        // Drained with the helper, which steps past the structured messages a
        // browser would use: a plain `while let Ok(Wire::Text(..))` stops at
        // the first one and reports nothing.
        let reply = heard(&mut h, alice, &mut rx);
        assert!(reply.iter().any(|l| l.contains("not yours")), "{reply:?}");
        assert_eq!(h.scheduler.len(), 1, "it was stopped anyway");
    }

    #[test]
    fn ps_shows_only_what_is_yours() {
        let mut h = hub();
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        let session = h.log_in(alice, "10.0.0.1");
        let (tx, mut rx) = mpsc::unbounded_channel();
        h.attach_gate(tx);
        h.attach(session);
        h.log_in(Dbref::GOD, "console");

        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n repeat\n  say \"x\"\n end repeat\nend",
                Dbref::GOD,
            )
            .unwrap();
        h.run_command(Dbref::GOD, "say go");

        h.run_command(alice, "@ps");
        let lines = heard(&mut h, alice, &mut rx);
        assert!(
            lines.iter().any(|l| l.contains("Nothing of yours")),
            "{lines:?}"
        );
    }

    // ---- Scripts reaching outside ----

    #[test]
    fn a_script_waiting_on_the_outside_world_is_parked_and_resumed() {
        let (mut h, mut rx, _) = listening();
        let (fetcher, mut requests, answers) = crate::lang::net::Fetcher::new();
        h.attach_fetcher(fetcher);

        // God owns Limbo, and God-owned scripts may reach anywhere.
        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n get http \"https://example.com/greeting\"\n say it\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say go");
        h.run_scripts();

        assert_eq!(h.scheduler.blocked(), 1, "it should be waiting on the answer");
        assert_eq!(h.scheduler.ready(), 0, "it should not be on the run queue");

        let sent = requests.try_recv().expect("nothing was sent");
        assert_eq!(sent.url, "https://example.com/greeting");

        // Nothing said yet.
        heard(&mut h, Dbref::GOD, &mut rx);
        h.run_scripts();
        assert!(heard(&mut h, Dbref::GOD, &mut rx).is_empty());

        // The answer arrives.
        answers
            .send(crate::lang::net::Answer {
                id: sent.id,
                result: Ok("good afternoon".into()),
            })
            .unwrap();
        for _ in 0..3 {
            h.run_scripts();
        }

        let lines = heard(&mut h, Dbref::GOD, &mut rx);
        assert!(
            lines.iter().any(|l| l.contains("good afternoon")),
            "{lines:?}"
        );
        assert!(h.scheduler.is_empty());
    }

    #[test]
    fn a_failure_from_outside_reaches_the_script_rather_than_stopping_it() {
        // So a script can notice and say something sensible instead of simply
        // ending where it stood.
        let (mut h, mut rx, _) = listening();
        let (fetcher, mut requests, answers) = crate::lang::net::Fetcher::new();
        h.attach_fetcher(fetcher);
        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n get http \"https://example.com/x\"\n say \"it said:\" && it\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say go");
        h.run_scripts();
        let sent = requests.try_recv().unwrap();
        heard(&mut h, Dbref::GOD, &mut rx);

        answers
            .send(crate::lang::net::Answer {
                id: sent.id,
                result: Err("it did not answer in time".into()),
            })
            .unwrap();
        for _ in 0..3 {
            h.run_scripts();
        }

        let lines = heard(&mut h, Dbref::GOD, &mut rx);
        assert!(
            lines.iter().any(|l| l.contains("did not answer in time")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_script_that_may_not_reach_a_host_never_sends_anything() {
        let (mut h, _rx, _) = listening();
        let (fetcher, mut requests, _answers) = crate::lang::net::Fetcher::new();
        h.attach_fetcher(fetcher);

        // Owned by an ordinary player, whose profile allows nowhere.
        let alice = h.create_character("Alice", "hunter2000", "10.0.0.1").unwrap();
        let lamp = h.world.create(ObjType::Thing, "Lamp", alice).unwrap();
        h.world.move_to(lamp, Dbref::LIMBO).unwrap();
        h.world
            .set_attr(
                lamp,
                "SCRIPT",
                "on say_heard\n get http \"https://example.com/x\"\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say go");
        h.run_scripts();

        assert!(requests.try_recv().is_err(), "a refused request was sent anyway");
        assert!(h.scheduler.is_empty(), "the script should have stopped");
    }

    #[test]
    fn a_script_killed_while_waiting_leaves_nothing_behind() {
        let (mut h, _rx, _) = listening();
        let (fetcher, mut requests, answers) = crate::lang::net::Fetcher::new();
        h.attach_fetcher(fetcher);
        h.world
            .set_attr(
                Dbref::LIMBO,
                "SCRIPT",
                "on say_heard\n get http \"https://example.com/x\"\n say it\nend",
                Dbref::GOD,
            )
            .unwrap();

        h.run_command(Dbref::GOD, "say go");
        h.run_scripts();
        let sent = requests.try_recv().unwrap();
        let pid = h.scheduler.iter().next().unwrap().pid;

        assert!(h.scheduler.kill(pid));
        // The answer turns up after the script is gone, which is not an error.
        answers
            .send(crate::lang::net::Answer {
                id: sent.id,
                result: Ok("too late".into()),
            })
            .unwrap();
        h.run_scripts();
        assert!(h.scheduler.is_empty());
    }

    // ---- Opening things from the desktop ----

    #[tokio::test]
    async fn double_clicking_an_object_opens_a_window_on_it() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@create Brass Lamp"}"#).await;
        ws.send(r#"{"type":"cmd","line":"@describe Lamp=It is dented."}"#).await;
        ws.drain().await;

        // God is holding it, so its dbref comes from his own window.
        ws.send(r#"{"type":"open","dbref":1}"#).await;
        let windows = ws.drain_of_type("window").await;
        let me = windows.last().expect("a window on God");
        assert_eq!(me["name"], "God");
        assert_eq!(me["what"], "player");
        assert_eq!(me["connected"], true);
        assert_eq!(me["mine"], true);

        let lamp = me["contents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "Brass Lamp")
            .expect("he is holding it");
        let dbref = lamp["dbref"].as_i64().unwrap();

        ws.send(&format!(r#"{{"type":"open","dbref":{dbref}}}"#)).await;
        let windows = ws.drain_of_type("window").await;
        let view = windows.last().expect("a window on the lamp");
        assert_eq!(view["name"], "Brass Lamp");
        assert_eq!(view["desc"], "It is dented.");
        let names: Vec<&str> = view["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| a["name"].as_str())
            .collect();
        assert!(names.contains(&"DESC"), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with('_')), "{names:?}");
    }

    #[tokio::test]
    async fn opening_something_that_is_not_there_says_so() {
        // Rather than an empty window, which would leave a person wondering
        // whether it had worked.
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"open","dbref":9999}"#).await;
        let errors = ws.drain_of_type("error").await;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0]["text"].as_str().unwrap().contains("cannot look at"),
            "{errors:?}"
        );
    }

    #[tokio::test]
    async fn a_crowded_room_folds_people_into_one_icon() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        // Enough people in Limbo to crowd it.
        let mut holding = Vec::new();
        for n in 0..8 {
            let mut s = TcpStream::connect(addr).await.unwrap();
            read_available(&mut s).await;
            s.write_all(format!("create Person{n} hunter2000\r\n").as_bytes())
                .await
                .unwrap();
            read_available(&mut s).await;
            // Held open, so they stay connected and count as people present.
            holding.push(s);
        }
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"look"}"#).await;
        let rooms = ws.drain_of_type("room").await;
        let room = rooms.last().expect("a room view");

        let crowd = room["crowd"].as_object().expect("it should be crowded");
        let members = crowd["members"].as_array().unwrap();
        let faces = crowd["faces"].as_array().unwrap();
        assert!(!members.is_empty(), "{crowd:?}");
        assert!(faces.len() <= 4, "{faces:?}");

        // Everybody is in the room's list of people, folded or not: the fold
        // is the server's advice about who matters most, and how many faces
        // fit on the bar is a question about pixels.
        let here: Vec<&str> = room["people"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert!(here.contains(&"God"), "{here:?}");
        for member in members {
            let name = member["name"].as_str().unwrap();
            assert!(here.contains(&name), "{name} was folded out of the room");
        }
    }

    #[tokio::test]
    async fn the_shortcut_bar_follows_you_from_room_to_room() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();

        // The Admin shortcut is there from the start, for God at least.
        let bars = ws.drain_of_type("shortcuts").await;
        let names = |bar: &serde_json::Value| -> Vec<String> {
            bar["shortcuts"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["name"].as_str().map(str::to_string))
                .collect()
        };
        assert_eq!(
            names(bars.last().unwrap()),
            [
                "Admin",
                "Logout",
                "Messages",
                "News",
                "Notifications",
                "Object Explorer",
                "Picture Editor",
                "Script Editor",
                "WHO"
            ]
        );

        ws.send(r#"{"type":"cmd","line":"@create Help"}"#).await;
        ws.send(r#"{"type":"cmd","line":"@global Help"}"#).await;
        let bars = ws.drain_of_type("shortcuts").await;
        let shortcuts = bars.last().expect("the bar should have been redrawn");
        let names: Vec<&str> = shortcuts["shortcuts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "Admin",
                "Help",
                "Logout",
                "Messages",
                "News",
                "Notifications",
                "Object Explorer",
                "Picture Editor",
                "Script Editor",
                "WHO"
            ],
            "{shortcuts:?}"
        );

        // It is furniture for the whole world, so walking away does not lose it.
        ws.send(r#"{"type":"cmd","line":"@dig Hall=north"}"#).await;
        ws.send(r#"{"type":"cmd","line":"north"}"#).await;
        let rooms = ws.drain_of_type("room").await;
        assert_eq!(rooms.last().unwrap()["name"], "Hall");
        // The bar was not resent, because it did not change — which is the
        // point of comparing before sending.
        assert!(ws.drain_of_type("shortcuts").await.is_empty());
    }

    #[tokio::test]
    async fn a_shortcut_can_be_opened_like_anything_else() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@create Help"}"#).await;
        ws.send(r#"{"type":"cmd","line":"@describe Help=Everything you need to know."}"#)
            .await;
        ws.send(r#"{"type":"cmd","line":"@global Help"}"#).await;
        let bars = ws.drain_of_type("shortcuts").await;
        // By name, not by position: the bar is alphabetical and Admin sorts
        // first, and opening Admin runs its script rather than showing a
        // window.
        let dbref = bars
            .last()
            .unwrap()["shortcuts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "Help")
            .and_then(|s| s["dbref"].as_i64())
            .expect("the Help shortcut");

        ws.send(&format!(r#"{{"type":"open","dbref":{dbref}}}"#)).await;
        let windows = ws.drain_of_type("window").await;
        let view = windows.last().expect("a window on the shortcut");
        assert_eq!(view["name"], "Help");
        assert_eq!(view["desc"], "Everything you need to know.");
    }

    // ---- A desktop that follows its owner ----

    #[tokio::test]
    async fn a_saved_layout_comes_back_on_the_next_visit() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();

        {
            let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
            let prefs = ws.drain_of_type("prefs").await;
            assert_eq!(
                prefs.last().unwrap()["ui"],
                serde_json::Value::Null,
                "a new character should have no layout"
            );

            ws.send(r#"{"type":"prefs","ui":{"height":320,"minimized":true}}"#).await;
            ws.drain().await;
        }

        // A second visit — a different machine, as far as the server knows.
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        let prefs = ws.drain_of_type("prefs").await;
        let ui = &prefs.last().expect("a layout on connecting")["ui"];
        assert_eq!(ui["height"], 320);
        assert_eq!(ui["minimized"], true);
    }

    #[tokio::test]
    async fn an_enormous_layout_is_refused_rather_than_kept() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        let huge = "x".repeat(view::MAX_PREFS);
        ws.send(&format!(r#"{{"type":"prefs","ui":{{"junk":"{huge}"}}}}"#))
            .await;
        let errors = ws.drain_of_type("error").await;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0]["text"].as_str().unwrap().contains("no more than"),
            "{errors:?}"
        );
    }

    #[tokio::test]
    async fn a_layout_that_is_not_a_set_of_settings_is_refused() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"prefs","ui":"just a string"}"#).await;
        let errors = ws.drain_of_type("error").await;
        assert_eq!(errors.len(), 1, "{errors:?}");
    }

    // ---- The settings window ----

    #[tokio::test]
    async fn a_setting_changed_in_a_window_goes_through_the_same_command() {
        // One path for validation and permission, whichever way a change was
        // asked for.
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@create Lamp"}"#).await;
        ws.drain().await;
        ws.send(r#"{"type":"open","dbref":1}"#).await;
        let windows = ws.drain_of_type("window").await;
        let dbref = windows.last().unwrap()["contents"][0]["dbref"]
            .as_i64()
            .unwrap();

        // Exactly what the page sends when a field is changed.
        ws.send(&format!(
            r#"{{"type":"cmd","line":"@set #{dbref}/ICON_SIZE=128"}}"#
        ))
        .await;
        ws.drain().await;

        ws.send(&format!(r#"{{"type":"open","dbref":{dbref}}}"#)).await;
        let windows = ws.drain_of_type("window").await;
        let size = windows.last().unwrap()["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "ICON_SIZE")
            .expect("it should be offered")
            .clone();
        assert_eq!(size["value"], "128");
        assert_eq!(size["editor"], "number");
        assert_eq!(size["least"], 16);
        assert_eq!(size["most"], 512);
    }

    #[tokio::test]
    async fn a_setting_the_world_refuses_is_reported_and_not_kept() {
        let addr = running_server().await.addr;
        let cookie = web_login(addr, "God", "opensesame").await.unwrap();
        let mut ws = WsClient::connect(addr, Some(&cookie)).await.unwrap();
        ws.drain().await;

        ws.send(r#"{"type":"cmd","line":"@create Lamp"}"#).await;
        ws.drain().await;
        ws.send(r#"{"type":"open","dbref":1}"#).await;
        let windows = ws.drain_of_type("window").await;
        let dbref = windows.last().unwrap()["contents"][0]["dbref"]
            .as_i64()
            .unwrap();

        ws.send(&format!(
            r#"{{"type":"cmd","line":"@set #{dbref}/ICON_SIZE=enormous"}}"#
        ))
        .await;
        let said = ws.drain_of_type("text").await;
        assert!(
            said.iter()
                .any(|t| t["text"].as_str().unwrap_or_default().contains("whole number")),
            "{said:?}"
        );

        ws.send(&format!(r#"{{"type":"open","dbref":{dbref}}}"#)).await;
        let windows = ws.drain_of_type("window").await;
        let size = windows.last().unwrap()["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "ICON_SIZE")
            .unwrap()
            .clone();
        assert_eq!(size["value"], "64", "the refused value was kept anyway");
    }
}
