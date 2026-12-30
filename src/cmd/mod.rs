//! Command dispatch.
//!
//! One dispatcher serves every kind of connection. A telnet session and the
//! browser's input box hand the same line to [`dispatch`] and get the same
//! behaviour — there are deliberately no GUI-only command variants, because two
//! command tables would drift apart.
//!
//! A line is resolved in this order:
//!
//! 1. **Punctuation prefixes** — `"` says, `:` and `;` pose. Rewritten into the
//!    ordinary verb form before anything else looks at them.
//! 2. **Builtin commands**, matched on the first word.
//! 3. **Exits in the current room**, matched against the whole line, so `north`,
//!    `n` and `Oak Door` all walk you through.
//! 4. Otherwise the line is not understood.


pub mod admin;
pub mod build;
pub mod calendar;
pub mod comm;
pub mod mail;
pub mod news;
pub mod help;
pub mod lock;
pub mod look;
pub mod movement;
pub mod program;
pub mod things;

use std::fmt;

use crate::db::grid::GridError;
use crate::db::object::{Dbref, ObjType};
use crate::db::world::{World, WorldError};
use crate::perm;
use crate::session::Presence;

/// Who a line was meant for, which decides how many of somebody's connections
/// see it.
///
/// A player may hold a telnet session and a browser at once, and the two are
/// not one screen. What you typed is answered where you typed it; what the
/// room heard, you hear from the room — on your other connections, in the
/// room's words rather than your own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// Said to one person, in the second person. `You say "hello"`, `Set.`,
    /// `You can't go that way.` Belongs on the connection that asked, and
    /// nowhere else.
    Personal,
    /// What the room heard. Addressed to a bystander, who sees it on every
    /// connection they hold, because they did not type anything anywhere.
    Room,
    /// What the room heard, addressed to somebody who was *left out* of it
    /// because they got a personal line instead. Delivered only to that
    /// person's other connections — the ones that did not ask — so a second
    /// window shows `Adrick says "hello"` rather than a second `You say`.
    Echo,
}

/// One line of output addressed to one object.
///
/// Commands address players by dbref and never touch a socket. The session
/// layer decides which connections a dbref currently maps to, and — using
/// [`Audience`] — which of them this particular line was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub to: Dbref,
    pub text: String,
    pub audience: Audience,
}

/// Everything a command wants said, in the order it was said.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Output {
    deliveries: Vec<Delivery>,
}

impl Output {
    pub fn new() -> Self {
        Output::default()
    }

    /// Say something to one object, in the second person.
    pub fn to(&mut self, who: Dbref, text: impl Into<String>) {
        self.deliveries.push(Delivery {
            to: who,
            text: text.into(),
            audience: Audience::Personal,
        });
    }

    /// Say something to one object as a bystander — it reaches every
    /// connection they hold.
    //
    // `to_` means addressed to, not converted to, as with `to` and `to_room`.
    #[allow(clippy::wrong_self_convention)]
    fn to_bystander(&mut self, who: Dbref, text: impl Into<String>, audience: Audience) {
        self.deliveries.push(Delivery {
            to: who,
            text: text.into(),
            audience,
        });
    }

    /// Say something to every player in a room, skipping those in `except`.
    ///
    /// Expanded here rather than carried as a "to this room" message so that
    /// the recipient list is fixed at the moment the thing happened. Someone
    /// who walks in while a command is still running did not hear it.
    //
    // `to_` here means addressed to, not converted to — `Output::to` above sets
    // that convention for this type — so the naming lint does not apply.
    #[allow(clippy::wrong_self_convention)]
    pub fn to_room(
        &mut self,
        world: &World,
        room: Dbref,
        except: &[Dbref],
        text: impl Into<String>,
    ) {
        let text = text.into();
        let listeners: Vec<Dbref> = match world.get(room) {
            Some(r) => r
                .contents
                .iter()
                .copied()
                .filter(|id| world.is_type(*id, ObjType::Player) && !except.contains(id))
                .collect(),
            None => return,
        };
        for who in listeners {
            self.to_bystander(who, text.clone(), Audience::Room);
        }

        // The people who were left out got a personal line instead — but they
        // may be watching from a second connection that did not ask for
        // anything, and that connection is a bystander like any other. Recorded
        // here rather than worked out later, because this is the only place
        // that knows what the room actually heard.
        //
        // Only those actually in the room: `except` also names people who were
        // never there to hear it.
        let elsewhere: Vec<Dbref> = match world.get(room) {
            Some(r) => except
                .iter()
                .copied()
                .filter(|id| r.contents.contains(id) && world.is_type(*id, ObjType::Player))
                .collect(),
            None => Vec::new(),
        };
        for who in elsewhere {
            self.to_bystander(who, text.clone(), Audience::Echo);
        }
    }

    pub fn deliveries(&self) -> &[Delivery] {
        &self.deliveries
    }

    /// Drop everything addressed to one person, leaving what was said to
    /// everybody else.
    ///
    /// For a change the page made on somebody's behalf: they did not type it,
    /// so the world confirming it back to them is noise — but the room being
    /// told something still happened, and should still hear it.
    ///
    /// Their *personal* lines only. A second connection they hold is a
    /// bystander that asked for nothing, and what the room heard is exactly
    /// what a bystander should hear.
    pub fn hush(&mut self, who: Dbref) {
        self.deliveries
            .retain(|d| d.to != who || d.audience != Audience::Personal);
    }

    /// Used by tests and by the WebSocket layer in step 3.4.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.deliveries.is_empty()
    }

    /// Everything one object sees on the connection it acted from, in order.
    /// Mostly for tests.
    ///
    /// The echo is left out: it is the same event in the room's words, meant
    /// for a *different* connection, and counting it here would report every
    /// speech twice.
    #[allow(dead_code)]
    pub fn lines_for(&self, who: Dbref) -> Vec<&str> {
        self.deliveries
            .iter()
            .filter(|d| d.to == who && d.audience != Audience::Echo)
            .map(|d| d.text.as_str())
            .collect()
    }

    /// Consumed by the WebSocket layer in step 3.4.
    #[allow(dead_code)]
    pub fn take(&mut self) -> Vec<Delivery> {
        std::mem::take(&mut self.deliveries)
    }
}

/// What a command needs to do its work.
pub struct Ctx<'a> {
    pub world: &'a mut World,
    /// Who is connected and how long they have been quiet.
    ///
    /// Read-only from a command's point of view. Connecting, disconnecting and
    /// marking activity all belong to the session layer, which does them around
    /// the call rather than through it.
    pub presence: &'a Presence,
    /// Who typed the line.
    pub actor: Dbref,
    pub out: Output,
    /// The scripts currently running, so `@ps` can list them.
    ///
    /// Read-only: stopping one is asked for through `kill_script`, because the
    /// scheduler is the hub's to change and a command that reached into it
    /// would be reaching around the world lock.
    pub scripts: &'a crate::lang::sched::Scheduler,
    /// A script the actor has asked to stop.
    pub kill_script: Option<u64>,
    /// A character the actor has asked to disconnect.
    ///
    /// Recorded rather than done, for the same reason as `kill_script`:
    /// connections belong to the session layer, and a command that closed one
    /// would be reaching around the world lock.
    ///
    /// **Every** connection they have, and every cookie: this is `@boot`, which
    /// is turning somebody out of the world. Somebody leaving under their own
    /// steam sets `leaving` instead.
    pub boot: Option<Dbref>,
    /// The actor is leaving, on the connection they typed it on.
    ///
    /// Deliberately not `boot`. `quit` used to set that, which turned one
    /// person saying goodbye at a terminal into every window they had open
    /// being closed and every cookie they held being thrown away — a command
    /// with no arguments doing what `@boot <name>` does.
    ///
    /// Recorded rather than done, like the rest of these: which connection this
    /// was typed on is something only the session layer knows, and a command
    /// does not have one to close.
    pub leaving: bool,
    /// Whether the command reported a failure.
    ///
    /// `Outcome::Ran` has never distinguished a command that worked from one
    /// that explained why it could not — its own comment says so. The page
    /// needs the difference: it sends changes on your behalf that you did not
    /// type, and their confirmations are noise, but their *refusals* are not.
    pub failed: bool,
    /// Set when the actor has asked for the certificate to be re-read.
    ///
    /// Recorded rather than done, and for a sharper reason than the others:
    /// the certificate is not in this process at all. It belongs to the gate,
    /// which is the half holding the sockets — so this is a message, and the
    /// answer comes back on the asker's own connection.
    pub reload_certificates: bool,
    /// Set when the actor has asked for the world to be replaced.
    ///
    /// Recorded rather than done, like `boot` and `kill_script`: replacing a
    /// process is the session layer's business, and a command that exited from
    /// inside the dispatcher would leave everything above it holding a lock
    /// and a half-written journal.
    pub restart: bool,
    /// A profile the actor has asked to be shown the editor for.
    ///
    /// Recorded rather than done, like the rest of these: a window is pushed
    /// down a connection, and a command does not have one — it has an actor,
    /// who may be reading this at a terminal with nowhere to put a window.
    pub show_profiles: Option<String>,
    /// Something to say once and take away again.
    ///
    /// For an answer that is worth seeing and not worth keeping — a walk that
    /// could not be made, and nothing else yet. A refusal stays on the screen
    /// until somebody presses OK, which is right when they have to know and
    /// wrong when they have already found out by not moving.
    ///
    /// Recorded rather than shown, like the rest of these: a window belongs to
    /// a connection and a command has none. Somebody at a terminal gets the
    /// sentence as a line instead.
    pub notice: Option<String>,
    /// A picture the actor has asked to have described.
    ///
    /// Recorded rather than done, for the usual reason and one of its own: the
    /// queue it goes into belongs to the hub, and the work at the far end of it
    /// is a program that may think for a minute. A command that waited for that
    /// would be holding the world while it did.
    ///
    /// Which picture it was travels with it so that what comes back can be
    /// checked against what is there then — a minute is long enough for
    /// somebody to have changed the picture.
    pub caption_wanted: Option<(Dbref, crate::caption::Subject, String)>,
    /// A YouTube video the actor has asked to have copied into a media
    /// player: the player, and the video's id.
    ///
    /// Recorded rather than done, the way `caption_wanted` is and for the same
    /// reasons: the queue belongs to the hub, and a download takes minutes.
    /// The hub checks what only it can see — whether downloading is turned on,
    /// whether the same video is already on its way — and gives the answer.
    pub download_wanted: Option<(Dbref, String)>,
    /// What the actor did that belongs in the audit log.
    ///
    /// Recorded rather than done, like `boot` and the rest: the log is a file
    /// the hub holds open, and a command has no more business writing to it
    /// than it has closing a socket. Buffered here and drained by the session
    /// layer once the command has finished, so a command that fails partway
    /// through does not leave half of what it said on the record.
    pub remembered: Vec<Remembered>,
    /// Something said that may be changed afterwards.
    ///
    /// Recorded rather than done, like the rest: which connections heard it is
    /// only known once the session layer has delivered it, and that list is
    /// what an edit is sent to.
    pub spoken: Option<Spoken>,
    /// Something asked of the actor's mailbox by `@mail`.
    ///
    /// Recorded rather than done: the letters are the hub's, kept beside the
    /// world rather than in it.
    pub mail_wanted: Option<MailAsk>,
    /// What `@config` asked of the server's settings.
    ///
    /// Recorded rather than done: the settings are the hub's, held beside the
    /// world, and a change to them has to reach the gate as well.
    pub config_wanted: Option<ConfigAsk>,
    /// What `@bans` asked. Recorded like `@config`, and for the same reason:
    /// the ban table is the hub's.
    pub bans_wanted: Option<BansAsk>,
    /// The shortest password this server accepts: `login.min_password`.
    pub password_min: usize,
    /// What came after the `/` in `@lock/enter`, for the commands that take
    /// one ([`TAKES_SWITCHES`]). `None` when nothing did.
    pub switch: Option<String>,
    /// Set by movement when the actor actually went somewhere.
    ///
    /// Recorded here rather than inferred from which branch of the dispatcher
    /// ran, because a player can move by naming an exit, by typing a cardinal
    /// verb, or by going `home`, and callers care that they moved, not how.
    pub moved: Option<(Dbref, Dbref)>,
}

impl<'a> Ctx<'a> {
    pub fn new(world: &'a mut World, presence: &'a Presence, actor: Dbref) -> Self {
        // Tests that do not care about scripts get an empty scheduler, which
        // is the truthful answer for a world where none are running.
        static NONE: std::sync::OnceLock<crate::lang::sched::Scheduler> =
            std::sync::OnceLock::new();
        Ctx::with_scripts(
            world,
            presence,
            NONE.get_or_init(crate::lang::sched::Scheduler::default),
            actor,
        )
    }

    pub fn with_scripts(
        world: &'a mut World,
        presence: &'a Presence,
        scripts: &'a crate::lang::sched::Scheduler,
        actor: Dbref,
    ) -> Self {
        Ctx {
            world,
            presence,
            scripts,
            kill_script: None,
            boot: None,
            leaving: false,
            restart: false,
            reload_certificates: false,
            failed: false,
            actor,
            out: Output::new(),
            moved: None,
            show_profiles: None,
            notice: None,
            caption_wanted: None,
            download_wanted: None,
            remembered: Vec::new(),
            spoken: None,
            mail_wanted: None,
            config_wanted: None,
            bans_wanted: None,
            password_min: crate::db::password::MIN_LENGTH,
            switch: None,
        }
    }

    /// The room the actor is standing in.
    pub fn location(&self) -> Dbref {
        self.world
            .get(self.actor)
            .map_or(Dbref::NOTHING, |o| o.location)
    }

    pub fn actor_name(&self) -> String {
        self.world
            .get(self.actor)
            .map_or_else(|| "Someone".to_string(), |o| o.name.clone())
    }

    /// Say something to the actor.
    pub fn reply(&mut self, text: impl Into<String>) {
        let actor = self.actor;
        self.out.to(actor, text);
    }

    /// Say something to everyone else in the actor's room.
    pub fn announce(&mut self, text: impl Into<String>) {
        let room = self.location();
        let actor = self.actor;
        self.out.to_room(self.world, room, &[actor], text);
    }

    /// Note that what was just said may be edited.
    pub fn spoke(&mut self, speech: comm::Speech, text: impl Into<String>) {
        self.spoken = Some(Spoken {
            speech,
            text: text.into(),
        });
    }

    /// Note something for the audit log.
    ///
    /// What is written down is what was *said*, not the line that was typed:
    /// `say hello`, `"hello` and a script speaking on somebody's behalf all
    /// produce the same word, and an audit that recorded the typing would show
    /// three different things for one.
    pub fn remember(
        &mut self,
        kind: crate::history::Kind,
        target: Option<String>,
        text: impl Into<String>,
    ) {
        self.remembered.push(Remembered {
            kind,
            target,
            text: text.into(),
        });
    }
}

/// What `@config` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigAsk {
    /// The sections, or one section's settings (or one setting).
    List(Option<String>),
    /// Change one setting to this, written as typed.
    Set(String, String),
}

/// What `@bans` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BansAsk {
    /// Who is banned and what is being watched.
    List,
    /// Lift one address's ban.
    Pardon(String),
}

/// What `@mail` asked for. Numbers count from the newest letter, as the
/// list shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailAsk {
    List(crate::mail::Folder),
    Read(crate::mail::Folder, usize),
    Send { to: String, subject: String, body: String },
    Reply { n: usize, body: String },
    Delete(crate::mail::Folder, usize),
}

/// What was said, and how, by a command whose words may be changed later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    pub speech: comm::Speech,
    pub text: String,
}

/// One line a command wants written to the audit log.
#[derive(Debug, Clone)]
pub struct Remembered {
    pub kind: crate::history::Kind,
    /// Who it was said or done to, by name, when there is one.
    pub target: Option<String>,
    pub text: String,
}

/// Why a command did not do what was asked.
///
/// These reach the player as prose, so every variant reads as a sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmdError {
    /// Said in the player's own words, when nothing more structured fits.
    Failed(String),
    /// The command needs an argument that was not given.
    NeedsArgument(&'static str),
    World(WorldError),
    Grid(GridError),
}

impl fmt::Display for CmdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CmdError::Failed(m) => f.write_str(m),
            CmdError::NeedsArgument(usage) => write!(f, "Usage: {usage}"),
            CmdError::World(e) => write!(f, "{e}"),
            CmdError::Grid(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CmdError {}

impl From<WorldError> for CmdError {
    fn from(e: WorldError) -> Self {
        CmdError::World(e)
    }
}

impl From<GridError> for CmdError {
    fn from(e: GridError) -> Self {
        CmdError::Grid(e)
    }
}

/// May the actor change this object?
///
/// A thin name over [`perm::can`], kept because "controls" is what the
/// building commands mean and reads better at the call sites.
pub fn controls(world: &World, actor: Dbref, target: Dbref) -> bool {
    perm::can(world, actor, target, perm::Access::Write)
}

/// Refuse unless the actor passes the object's lock of this kind.
///
/// Failing says what the object says about it — its FAIL, or the like — and,
/// if it has anything to tell the room, tells the room.
pub fn check_lock(
    ctx: &mut Ctx<'_>,
    object: Dbref,
    kind: crate::perm::lock::LockType,
    default: &str,
) -> CmdResult {
    use crate::perm::lock;
    if lock::passes(ctx.world, ctx.actor, object, kind) {
        return Ok(());
    }
    let (mine, room) = lock::fail_lines(ctx.world, ctx.actor, object, kind, default);
    if let Some(room) = room {
        ctx.announce(room);
    }
    Err(fail(mine))
}

/// May the actor destroy this object?
pub fn may_destroy(world: &World, actor: Dbref, target: Dbref) -> bool {
    perm::can(world, actor, target, perm::Access::Delete)
}

/// Shorthand for building a [`CmdError::Failed`].
pub fn fail(message: impl Into<String>) -> CmdError {
    CmdError::Failed(message.into())
}

pub type CmdResult = Result<(), CmdError>;

/// A builtin command.
#[derive(Clone, Copy)]
pub struct Command {
    /// The canonical name, as `help` lists it.
    pub name: &'static str,
    /// Other words that reach the same handler.
    pub aliases: &'static [&'static str],
    /// One line, shown by `help`.
    pub help: &'static str,
    pub handler: fn(&mut Ctx<'_>, &str) -> CmdResult,
}

impl Command {
    fn answers_to(&self, verb: &str) -> bool {
        self.name.eq_ignore_ascii_case(verb)
            || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(verb))
    }
}

/// What the dispatcher did with a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing was typed.
    Empty,
    /// A builtin ran. It may still have reported a failure to the player.
    Ran(&'static str),
    /// The line named an exit and the actor walked through it.
    Moved { exit: Dbref, to: Dbref },
    /// The line matched nothing.
    NotFound,
}

/// Commands that take a `/switch` after their name, as TinyMUSH's do.
///
/// Only these: everything else that has a slash in it is a command of its own,
/// like `@mail/sent`, and is found by its whole name.
pub const TAKES_SWITCHES: &[&str] = &["@lock", "@unlock"];

/// The builtin command table, assembled from the modules that own each verb.
///
/// A function rather than a `const` so the dispatcher can be handed a different
/// table in tests, and so each module can keep its own commands beside their
/// implementations instead of in one list that drifts.
pub fn commands() -> &'static [Command] {
    static TABLE: std::sync::OnceLock<Vec<Command>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table: Vec<Command> = Vec::new();
        table.extend_from_slice(admin::COMMANDS);
        table.extend_from_slice(build::COMMANDS);
        table.extend_from_slice(calendar::COMMANDS);
        table.extend_from_slice(comm::COMMANDS);
        table.extend_from_slice(mail::COMMANDS);
        table.extend_from_slice(news::COMMANDS);
        table.extend_from_slice(help::COMMANDS);
        table.extend_from_slice(lock::COMMANDS);
        table.extend_from_slice(look::COMMANDS);
        table.extend_from_slice(movement::COMMANDS);
        table.extend_from_slice(program::COMMANDS);
        table.extend_from_slice(things::COMMANDS);

        debug_assert!(
            no_duplicate_verbs(&table),
            "two commands answer to the same word"
        );
        table
    })
}

/// No two commands may answer to the same word, or which one runs would depend
/// on table order.
fn no_duplicate_verbs(table: &[Command]) -> bool {
    let mut seen = std::collections::HashSet::new();
    table
        .iter()
        .flat_map(|c| std::iter::once(c.name).chain(c.aliases.iter().copied()))
        .all(|verb| seen.insert(verb.to_ascii_lowercase()))
}

/// Rewrite the punctuation shorthands into ordinary verbs.
///
/// `"hello` becomes `say hello`, `:waves` becomes `pose waves`, and `;waves`
/// becomes `semipose waves`. Done before anything else so the shorthands and
/// the spelled-out verbs cannot diverge.
fn expand_prefix(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    match line.as_bytes().first() {
        Some(b'"') => ("say", line[1..].trim_start()),
        Some(b':') => ("pose", line[1..].trim_start()),
        Some(b';') => ("semipose", line[1..].trim_start()),
        // TinyMUSH's attribute shorthand: `&DESC thing=text`. The attribute
        // name is left attached, because it is this command's first argument.
        Some(b'&') => ("@setattr", line[1..].trim_start()),
        _ => ("", line),
    }
}

/// Split a line into its first word and the rest.
fn split_verb(line: &str) -> (&str, &str) {
    match line.find(char::is_whitespace) {
        Some(i) => (&line[..i], line[i..].trim_start()),
        None => (line, ""),
    }
}

/// The exit in `room` that answers to `name`.
///
/// Matches against the whole remaining line, so a multi-word exit name works
/// as a command. Cardinal aliases are guaranteed present by the grid, so
/// `north` and `n` always resolve.
pub fn find_exit(world: &World, room: Dbref, name: &str) -> Option<Dbref> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    world
        .get(room)?
        .exits
        .iter()
        .copied()
        .find(|e| world.get(*e).is_some_and(|o| o.matches_name(name)))
}

/// Run one line on behalf of the actor.
///
/// A command that fails reports the failure to the actor and still counts as
/// having run; only a line that matches nothing is [`Outcome::NotFound`].
pub fn dispatch(ctx: &mut Ctx<'_>, table: &'static [Command], line: &str) -> Outcome {
    let (prefix_verb, rest) = expand_prefix(line);
    let (verb, args) = if prefix_verb.is_empty() {
        split_verb(rest.trim())
    } else {
        (prefix_verb, rest)
    };

    if verb.is_empty() {
        return Outcome::Empty;
    }

    // `@lock/enter`: a command that takes a switch is found by the word before
    // the slash, and is told the rest. Exact names are asked first, so
    // `@mail/sent`, which is a command of its own, is not disturbed.
    let mut switched = None;
    let found = table.iter().find(|c| c.answers_to(verb)).or_else(|| {
        let (base, switch) = verb.split_once('/')?;
        let cmd = table
            .iter()
            .find(|c| c.answers_to(base) && TAKES_SWITCHES.contains(&c.name))?;
        switched = Some(switch.to_string());
        Some(cmd)
    });
    if let Some(cmd) = found {
        ctx.switch = switched;
        // Whether a command exists *for you* is asked before it runs, so a
        // refusal never half-happens. Matched on the canonical name, not the
        // alias typed, or a profile would have to list every spelling.
        if !perm::may_run(ctx.world, ctx.actor, cmd.name) {
            ctx.reply(format!("You are not allowed to {}.", cmd.name));
            return Outcome::Ran(cmd.name);
        }
        if let Err(e) = (cmd.handler)(ctx, args) {
            ctx.reply(e.to_string());
            ctx.failed = true;
        }
        // A cardinal verb, `go` and `home` all move the actor; report that as
        // movement rather than as an anonymous command having run.
        return match ctx.moved {
            Some((exit, to)) => Outcome::Moved { exit, to },
            None => Outcome::Ran(cmd.name),
        };
    }

    // Not a builtin. The whole line — not just the first word — is offered to
    // the room's exits, so an exit called "Oak Door" is walked through by
    // typing its name.
    let room = ctx.location();
    let whole = if prefix_verb.is_empty() {
        rest.trim()
    } else {
        line.trim()
    };
    if let Some(exit) = find_exit(ctx.world, room, whole) {
        return match movement::go(ctx, exit) {
            Ok(to) => Outcome::Moved { exit, to },
            Err(e) => {
                ctx.reply(e.to_string());
                Outcome::Ran("go")
            }
        };
    }

    ctx.reply(format!("I do not understand \"{whole}\"."));
    Outcome::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Presence;
    use crate::db::bootstrap::bootstrap;
    use crate::db::grid::{self, Direction};

    fn spoke(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
        let name = ctx.actor_name();
        ctx.reply(format!("You say, \"{args}\""));
        ctx.announce(format!("{name} says, \"{args}\""));
        Ok(())
    }

    fn posed(ctx: &mut Ctx<'_>, args: &str) -> CmdResult {
        let name = ctx.actor_name();
        ctx.reply(format!("{name} {args}"));
        Ok(())
    }

    fn always_fails(_: &mut Ctx<'_>, _: &str) -> CmdResult {
        Err(fail("You cannot do that here."))
    }

    fn needs_argument(_: &mut Ctx<'_>, args: &str) -> CmdResult {
        if args.is_empty() {
            return Err(CmdError::NeedsArgument("poke <thing>"));
        }
        Ok(())
    }

    static TEST_TABLE: &[Command] = &[
        Command {
            name: "say",
            aliases: &[],
            help: "Speak to the room.",
            handler: spoke,
        },
        Command {
            name: "pose",
            aliases: &["emote"],
            help: "Act something out.",
            handler: posed,
        },
        Command {
            name: "semipose",
            aliases: &[],
            help: "Pose without a space.",
            handler: posed,
        },
        Command {
            name: "jump",
            aliases: &["hop", "leap"],
            help: "Jump on the spot.",
            handler: always_fails,
        },
        Command {
            name: "poke",
            aliases: &[],
            help: "Poke something.",
            handler: needs_argument,
        },
    ];

    /// A world with Limbo, a room to the north, and Alice standing in Limbo.
    fn scene() -> (World, Dbref, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let hall = grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        // The dispatcher tests use invented verbs, so their actor needs a
        // profile that allows every command.
        crate::perm::profile::assign(&mut w, alice, &["admin".into()]).unwrap();
        w.set_home(alice, Dbref::LIMBO).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        (w, alice, hall)
    }

    fn run(world: &mut World, actor: Dbref, line: &str) -> (Outcome, Output) {
        let presence = Presence::new();
        let mut ctx = Ctx::new(world, &presence, actor);
        let outcome = dispatch(&mut ctx, TEST_TABLE, line);
        (outcome, ctx.out)
    }

    // ---- Builtins ----

    #[test]
    fn a_builtin_runs() {
        let (mut w, alice, _) = scene();
        let (outcome, out) = run(&mut w, alice, "say hello there");
        assert_eq!(outcome, Outcome::Ran("say"));
        assert_eq!(out.lines_for(alice), vec![r#"You say, "hello there""#]);
    }

    #[test]
    fn verbs_are_case_insensitive() {
        let (mut w, alice, _) = scene();
        for line in ["SAY hi", "Say hi", "sAy hi"] {
            assert_eq!(run(&mut w, alice, line).0, Outcome::Ran("say"));
        }
    }

    #[test]
    fn aliases_reach_the_same_command() {
        let (mut w, alice, _) = scene();
        for line in ["jump", "hop", "leap", "LEAP"] {
            assert_eq!(run(&mut w, alice, line).0, Outcome::Ran("jump"));
        }
    }

    #[test]
    fn a_failing_command_still_counts_as_having_run() {
        let (mut w, alice, _) = scene();
        let (outcome, out) = run(&mut w, alice, "jump");
        // It ran and said why it could not help; that is not "not understood".
        assert_eq!(outcome, Outcome::Ran("jump"));
        assert_eq!(out.lines_for(alice), vec!["You cannot do that here."]);
    }

    #[test]
    fn a_missing_argument_is_reported_as_usage() {
        let (mut w, alice, _) = scene();
        let (_, out) = run(&mut w, alice, "poke");
        assert_eq!(out.lines_for(alice), vec!["Usage: poke <thing>"]);
        // With an argument it is happy and says nothing.
        let (_, out) = run(&mut w, alice, "poke Bob");
        assert!(out.is_empty());
    }

    // ---- Punctuation prefixes ----

    #[test]
    fn the_quote_prefix_says() {
        let (mut w, alice, _) = scene();
        let (outcome, out) = run(&mut w, alice, r#""hello there"#);
        assert_eq!(outcome, Outcome::Ran("say"));
        assert_eq!(out.lines_for(alice), vec![r#"You say, "hello there""#]);
    }

    #[test]
    fn the_colon_and_semicolon_prefixes_pose() {
        let (mut w, alice, _) = scene();
        assert_eq!(run(&mut w, alice, ":waves").0, Outcome::Ran("pose"));
        assert_eq!(run(&mut w, alice, ";waves").0, Outcome::Ran("semipose"));
    }

    #[test]
    fn a_prefix_and_its_spelled_out_verb_agree() {
        let (mut w, alice, _) = scene();
        let (_, shorthand) = run(&mut w, alice, r#""hello"#);
        let (_, spelled) = run(&mut w, alice, "say hello");
        assert_eq!(shorthand, spelled);
    }

    #[test]
    fn a_prefix_with_no_text_still_reaches_its_command() {
        let (mut w, alice, _) = scene();
        assert_eq!(run(&mut w, alice, r#"""#).0, Outcome::Ran("say"));
    }

    #[test]
    fn a_prefix_is_recognized_after_leading_spaces() {
        let (mut w, alice, _) = scene();
        assert_eq!(run(&mut w, alice, r#"   "hello"#).0, Outcome::Ran("say"));
    }

    // ---- Exits ----

    #[test]
    fn an_exit_name_walks_you_through_it() {
        let (mut w, alice, hall) = scene();
        let (outcome, _) = run(&mut w, alice, "north");
        assert!(matches!(outcome, Outcome::Moved { to, .. } if to == hall));
        assert_eq!(w.get(alice).unwrap().location, hall);
    }

    #[test]
    fn an_exit_abbreviation_works_too() {
        let (mut w, alice, hall) = scene();
        assert!(matches!(run(&mut w, alice, "n").0, Outcome::Moved { .. }));
        assert_eq!(w.get(alice).unwrap().location, hall);
    }

    #[test]
    fn a_multi_word_exit_name_is_matched_whole() {
        let (mut w, alice, hall) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        grid::rename_exit(&mut w, exit, "Oak Door", vec![]).unwrap();

        // The whole line is offered to the exits, not just the first word.
        let (outcome, _) = run(&mut w, alice, "Oak Door");
        assert!(matches!(outcome, Outcome::Moved { to, .. } if to == hall));
        // And the cardinal names the grid restored still work.
        let (mut w, alice, _) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        grid::rename_exit(&mut w, exit, "Oak Door", vec![]).unwrap();
        assert!(matches!(run(&mut w, alice, "north").0, Outcome::Moved { .. }));
    }

    #[test]
    fn a_builtin_wins_over_an_exit_of_the_same_name() {
        let (mut w, alice, _) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        grid::rename_exit(&mut w, exit, "jump", vec![]).unwrap();

        // Builtins are checked first, so the exit does not shadow the command.
        assert_eq!(run(&mut w, alice, "jump").0, Outcome::Ran("jump"));
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    #[test]
    fn an_exit_in_another_room_is_not_reachable() {
        let (mut w, alice, hall) = scene();
        // "south" exists in the Hall, not in Limbo.
        assert!(grid::exit_in_direction(&w, hall, Direction::South).is_some());
        assert_eq!(run(&mut w, alice, "south").0, Outcome::NotFound);
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
    }

    // ---- Nothing, and nothing understood ----

    #[test]
    fn an_empty_line_does_nothing() {
        let (mut w, alice, _) = scene();
        for line in ["", "   ", "\t"] {
            let (outcome, out) = run(&mut w, alice, line);
            assert_eq!(outcome, Outcome::Empty, "on {line:?}");
            assert!(out.is_empty());
        }
    }

    #[test]
    fn an_unknown_command_says_so_and_quotes_it_back() {
        let (mut w, alice, _) = scene();
        let (outcome, out) = run(&mut w, alice, "xyzzy the frobnitz");
        assert_eq!(outcome, Outcome::NotFound);
        assert_eq!(
            out.lines_for(alice),
            vec![r#"I do not understand "xyzzy the frobnitz"."#]
        );
    }

    // ---- Output routing ----

    #[test]
    fn the_room_hears_what_the_actor_says_but_not_twice() {
        let (mut w, alice, _) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();

        let (_, out) = run(&mut w, alice, "say hello");
        assert_eq!(out.lines_for(alice), vec![r#"You say, "hello""#]);
        assert_eq!(out.lines_for(bob), vec![r#"Alice says, "hello""#]);
        // God is standing in Limbo too, and hears it.
        assert_eq!(out.lines_for(Dbref::GOD), vec![r#"Alice says, "hello""#]);
    }

    #[test]
    fn someone_in_another_room_hears_nothing() {
        let (mut w, alice, hall) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, hall).unwrap();

        let (_, out) = run(&mut w, alice, "say hello");
        assert!(out.lines_for(bob).is_empty());
    }

    #[test]
    fn objects_in_the_room_are_not_addressed() {
        let (mut w, alice, _) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();

        let (_, out) = run(&mut w, alice, "say hello");
        assert!(out.lines_for(rock).is_empty());
    }

    #[test]
    fn output_preserves_the_order_things_were_said() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let mut out = Output::new();
        out.to(Dbref::GOD, "first");
        out.to(Dbref::LIMBO, "second");
        out.to(Dbref::GOD, "third");
        assert_eq!(out.lines_for(Dbref::GOD), vec!["first", "third"]);
        assert_eq!(out.deliveries().len(), 3);
        assert_eq!(out.deliveries()[1].to, Dbref::LIMBO);
    }

    #[test]
    fn broadcasting_to_a_missing_room_says_nothing() {
        let (mut w, _, _) = scene();
        let mut out = Output::new();
        out.to_room(&w, Dbref(999), &[], "hello");
        assert!(out.is_empty());
        // And a fresh world with nobody in the room is equally quiet.
        w.destroy(Dbref(3)).ok();
    }
}
