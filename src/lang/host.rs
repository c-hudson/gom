//! What a script can actually do to the world.
//!
//! This is where GOMTalk stops being a language and becomes part of a MUD. The
//! VM asks for a verb, a property or a word; here those questions are answered
//! against the database, under the same permissions a person would face.
//!
//! A script acts **as its owner**, never as whoever set it off. Otherwise
//! leaving a scripted object lying about would be a way to borrow the powers of
//! anyone who touched it.

use std::time::Duration;

use crate::cmd::Output;
use crate::db::object::{Dbref, ObjType, canon_attr_name};
use crate::db::world::World;
use crate::lang::net::{self, Fetcher, Method, Request, RequestId};
use crate::net::panel::{Button, Draft, Item, Layout, Select, Shape};
use crate::lang::value::Value;
use crate::lang::vm::Host;

/// How far outward `around` will walk before giving up.
///
/// Containment cannot loop — the world refuses to build one — so this is not
/// a guard against something that happens. It is a guard against a function
/// that would hang the server if it ever did.
const MOST_LEVELS: usize = 32;
use crate::perm;
use crate::session::Presence;

/// The widest a panel may be told to lay itself out.
///
/// A board with more columns than this is not a board anybody can read on a
/// screen, and a script asking for a thousand is a script with a bug in it.
const MOST_COLUMNS: u32 = 24;

/// The world, as a running script sees it.
pub struct WorldHost<'a> {
    pub world: &'a mut World,
    pub presence: &'a Presence,
    /// Everything the scripts have said this tick.
    pub out: Output,
    /// The object whose script is running — what `me` means.
    me: Dbref,
    /// Whose permissions it runs under.
    owner: Dbref,
    /// Who set the event off, if anyone.
    actor: Dbref,
    pause: Option<Duration>,
    /// How much each object's scripts have said, kept across ticks.
    ///
    /// The statement budget bounds how *fast* a script can talk, but not for
    /// how long: a loop that says something is stopped ten times a second and
    /// resumed ten times a second, and floods a room for as long as it lives.
    /// This bounds the total, and is held by the hub rather than here because
    /// a host is built fresh for every tick.
    spoken: Option<&'a mut std::collections::HashMap<Dbref, usize>>,
    /// How much that may be before an object's scripts are stopped: the
    /// server's `script.max_output_lines`, [`MAX_LINES`] unless changed.
    most_said: usize,
    /// A request just sent outside, waiting to be reported to the VM.
    request: Option<RequestId>,
    /// Where outside requests go. Absent when the world has no way out, in
    /// which case asking for one is refused rather than silently ignored.
    fetcher: Option<&'a mut Fetcher>,
    /// Panels being built, one per object, kept across ticks.
    ///
    /// A script gets a handful of statements per tick and a panel takes
    /// several to describe, so a half-built one has to survive the gap. Like
    /// the flood tally, it is held by the hub because a host is built fresh
    /// every tick.
    drafts: Option<&'a mut std::collections::HashMap<Dbref, Draft>>,
    /// Panels finished this tick, waiting for the hub to name and deliver them.
    shown: Vec<Shown>,
    /// Plain messages a script has asked to put in front of somebody.
    alerted: Vec<Alerted>,
    /// Events one script has asked another object to answer.
    ///
    /// Collected rather than fired on the spot: starting a script needs the
    /// scheduler, which the host does not have and should not, or a script
    /// could set off a chain of them inside a single statement.
    sent: Vec<Sent>,
    /// Editors a script has asked to be opened.
    ///
    /// Collected like `shown`, and for the same reason: putting a window in
    /// front of somebody needs the hub, which knows their connections, and the
    /// host is built fresh every tick.
    opened: Vec<Opened>,
    explored: Vec<Explored>,
    /// Characters a script has asked to be disconnected.
    ///
    /// Collected for the same reason as the two above: connections belong to
    /// the session layer, which a host cannot reach and should not. Draining
    /// this is the hub's job, exactly as it is for `@boot`.
    booted: Vec<(Dbref, Option<u64>)>,
    /// The connection the running script was set off from, if a person did
    /// it from one. Set per process by the scheduler.
    origin: Option<u64>,
}

/// One script asking another object to answer an event.
#[derive(Debug, Clone)]
pub struct Sent {
    /// Who asked — the object whose script said `send`. Kept so the limit on
    /// how many one script may set off counts that script's own sends and not
    /// everybody's together: the host is shared by every script in a tick.
    pub from: Dbref,
    pub to: Dbref,
    pub event: String,
    pub actor: Dbref,
    /// The connection the sending script was set off from, carried on so a
    /// chain of `send`s ending in `quit` finishes the one window too.
    pub origin: Option<u64>,
}

/// An editor a script has asked to be put in front of somebody.
#[derive(Debug, Clone)]
pub struct Opened {
    pub viewer: Dbref,
    pub target: Dbref,
    pub kind: String,
}

/// The object explorer, asked for by a script.
///
/// Deliberately not an `Opened` with a kind of its own. Every editor is an
/// editor *of* something, and this is a search — there is no object it is
/// showing, and pretending there was would mean inventing one for `WHO` to
/// point at.
#[derive(Debug, Clone)]
pub struct Explored {
    pub viewer: Dbref,
    /// What the checkmarks start as. `"connected"` is the `WHO` preset: people
    /// and connected, with the answer already in the window. Anything else
    /// opens it as it is, for somebody to ask their own question.
    pub preset: String,
}

/// A message a script has asked to be put in front of somebody.
///
/// A panel with nothing in it but words and an OK, which is the shape most of
/// what a script wants to say actually is — a refusal, a warning, a "that
/// worked". Building one out of `new panel` / `add` / `show panel` was three
/// statements and a list with one row in it.
#[derive(Debug, Clone)]
pub struct Alerted {
    pub viewer: Dbref,
    pub title: String,
    pub text: String,
}

/// A panel a script has asked to be put in front of somebody.
#[derive(Debug, Clone)]
pub struct Shown {
    /// The object whose script built it, and which will hear the answer.
    pub owner: Dbref,
    pub viewer: Dbref,
    pub draft: Draft,
}

impl<'a> WorldHost<'a> {
    pub fn new(world: &'a mut World, presence: &'a Presence) -> Self {
        WorldHost {
            world,
            presence,
            out: Output::new(),
            me: Dbref::NOTHING,
            owner: Dbref::NOTHING,
            actor: Dbref::NOTHING,
            pause: None,
            spoken: None,
            most_said: MAX_LINES,
            drafts: None,
            shown: Vec::new(),
            alerted: Vec::new(),
            sent: Vec::new(),
            opened: Vec::new(),
            explored: Vec::new(),
            booted: Vec::new(),
            origin: None,
            request: None,
            fetcher: None,
        }
    }

    /// Stop an object's scripts once they have said this much.
    pub fn with_most_said(mut self, most: usize) -> Self {
        self.most_said = most.max(1);
        self
    }

    /// Keep count of how much each object's scripts have said.
    pub fn with_tally(
        mut self,
        tally: &'a mut std::collections::HashMap<Dbref, usize>,
    ) -> Self {
        self.spoken = Some(tally);
        self
    }

    /// Where half-built panels live between ticks.
    pub fn with_drafts(
        mut self,
        drafts: &'a mut std::collections::HashMap<Dbref, Draft>,
    ) -> Self {
        self.drafts = Some(drafts);
        self
    }

    /// Give this host a way to reach outside.
    pub fn with_fetcher(mut self, fetcher: &'a mut Fetcher) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    /// Who set off the script about to run.
    pub fn set_actor(&mut self, actor: Dbref) {
        self.actor = actor;
    }

    /// Turn a value into an object, by number or by name from where `me` is.
    fn resolve(&self, value: &Value) -> Option<Dbref> {
        if let Some(dbref) = value.as_object()
            && self.world.exists(dbref)
        {
            return Some(dbref);
        }
        let name = value.as_text();
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        match name.to_lowercase().as_str() {
            "me" => return Some(self.me),
            "here" => return Some(self.where_am_i()),
            "actor" => return Some(self.actor),
            _ => {}
        }
        // A dbref means that object wherever it is. Without this a script could
        // only reach what is under its nose, which is no use to something like
        // a moderation queue: the things in it are all somewhere else, and it
        // was handed their numbers rather than their names.
        if let Ok(dbref) = name.parse::<Dbref>()
            && self.world.exists(dbref)
        {
            return Some(dbref);
        }
        // Nearby first, then any player anywhere, which is how a script would
        // reasonably expect a name to be found.
        crate::cmd::look::resolve(self.world, self.me, name)
            .or_else(|| self.world.player_by_name(name))
    }

    /// The place this script's object is in.
    ///
    /// A room *is* a place, so a script on one speaks into itself rather than
    /// into whatever contains it — which is nothing at all.
    fn where_am_i(&self) -> Dbref {
        match self.world.get(self.me) {
            Some(o) if o.otype == crate::db::object::ObjType::Room => o.id,
            Some(o) => o.location,
            None => Dbref::NOTHING,
        }
    }

    fn my_name(&self) -> String {
        self.world
            .get(self.me)
            .map_or_else(|| "Something".to_string(), |o| o.name.clone())
    }

    fn text_of(args: &[Value], at: usize) -> String {
        args.get(at).map(Value::as_text).unwrap_or_default()
    }

    /// Drop the arguments that carry nothing.
    ///
    /// GOMTalk reads as English, and English has words that are there for the
    /// reader: `wait 2 seconds`, `move me to here`. Those arrive as ordinary
    /// words that name no variable, and so evaluate to nothing. Dropping them
    /// lets a verb count its real arguments without the language having to
    /// reserve `to` and `seconds`, which would be reserved words by another
    /// name.
    ///
    /// An argument the author meant to have a value but which turned out empty
    /// is dropped too. That is the right reading: a verb's arguments are the
    /// things that are actually there.
    fn meaningful(args: &[Value]) -> Vec<Value> {
        args.iter()
            .filter(|v| !matches!(v, Value::Nothing))
            .cloned()
            .collect()
    }


    // ---- Building a panel --------------------------------------------------

    /// Start a new panel, discarding anything half-built.
    ///
    /// Discarding rather than refusing: a script that failed partway through
    /// last time would otherwise be stuck forever, unable to start again.
    fn draft_start(&mut self, title: String) -> Result<(), String> {
        let me = self.me;
        let drafts = self
            .drafts
            .as_mut()
            .ok_or("this world cannot open windows")?;
        drafts.insert(me, Draft::new(title));
        Ok(())
    }

    fn draft_mut(&mut self) -> Result<&mut Draft, String> {
        let me = self.me;
        self.drafts
            .as_mut()
            .ok_or("this world cannot open windows")?
            .get_mut(&me)
            .ok_or_else(|| {
                "there is no panel being built here — say `new panel \"Something\"` first"
                    .to_string()
            })
    }

    /// Read a colour name, or say what the names are.
    ///
    /// A named colour and never CSS: what a script asks for is `red`, and what
    /// red looks like is the page's business — which is what lets the dark
    /// theme pick a red that can be read on it.
    fn colour_named(word: &str) -> Result<&'static str, String> {
        if word.trim().is_empty() {
            return Err(format!(
                "which colour? One of: {}.",
                crate::net::panel::COLOURS.join(", ")
            ));
        }
        crate::net::panel::colour(word).ok_or_else(|| {
            format!(
                "I do not know the colour \"{word}\". One of: {}.",
                crate::net::panel::COLOURS.join(", ")
            )
        })
    }

    /// The object a panel item names, if it names one at all.
    ///
    /// Nearly [`resolve`], but it will not read a **bare number** as a dbref.
    /// A key is the script's own word for a row and is very often a number —
    /// a square's column, a page, a choice out of several — and `add 3 "O"`
    /// quietly fetching object 3 and putting its name and picture in the row
    /// is a trap nobody would think to look for. `#3` still means object 3,
    /// which is how everything that hands a script a list of things spells it.
    ///
    /// [`resolve`]: Self::resolve
    fn named_object(&self, value: &Value) -> Option<Dbref> {
        // On the *variant*, not on what it could be read as. `as_object` takes
        // a plain number for a dbref on purpose — that is what lets `#7` and 7
        // mean the same thing to a command — so asking it here would answer
        // "yes, object 3" for the very case this exists to exclude.
        match value {
            Value::Object(_) => self.resolve(value),
            Value::Number(_) => None,
            other => {
                let text = other.as_text();
                let text = text.trim();
                if !text.starts_with('#') && text.parse::<i64>().is_ok() {
                    return None;
                }
                self.resolve(other)
            }
        }
    }

    /// One row of a panel, from either an object or plain text.
    fn item_from(&mut self, args: &[Value]) -> Result<Item, String> {
        if let Some(object) = args.first().and_then(|v| self.named_object(v))
            && let Some(found) = self.world.get(object)
        {
            // An object brings its own name and, if it has one, its picture.
            let has_picture = !found
                .attr_value("_PIC_STATE")
                .unwrap_or_default()
                .is_empty();
            return Ok(Item {
                key: object.to_string(),
                label: if args.len() > 1 {
                    Self::text_of(args, 1)
                } else {
                    found.name.clone()
                },
                image: if has_picture {
                    // A panel listing a picture nobody has approved, shown to
                    // somebody who may approve it, is a queue of work — and
                    // the work is looking at the picture. So this asks for it
                    // unblurred, which is the only place that does.
                    //
                    // Everywhere else a pending picture is blurred for
                    // everybody, moderators included, so that a room shows at
                    // a glance that something is waiting rather than the queue
                    // being the only place it is visible.
                    //
                    // The flag is a *request*, not a permission: the world
                    // checks who is asking and refuses anybody who could not
                    // approve it anyway. Adding it here for a viewer who could
                    // not would simply change nothing.
                    let reviewing = found.attr_value("_PIC_STATE").unwrap_or_default()
                        == "pending"
                        && crate::perm::may_moderate(self.world, self.actor);
                    // Versioned like every other picture URL, so a thumbnail
                    // that was the blur a moment ago is fetched again once the
                    // picture behind it has been approved.
                    let url = crate::net::view::versioned(
                        found,
                        &format!("/picture/{}/thumb", object.as_i64()),
                    );
                    if reviewing { format!("{url}&review=1") } else { url }
                } else {
                    String::new()
                },
                sub: Self::text_of(args, 2),
                mark: false,
                colour: String::new(),
            });
        }

        let key = Self::text_of(args, 0);
        if key.trim().is_empty() {
            return Err("add something to the panel: add #42, or add \"key\" \"Label\"".into());
        }
        let label = match args.get(1) {
            Some(_) => Self::text_of(args, 1),
            None => key.clone(),
        };
        Ok(Item {
            key,
            label,
            image: String::new(),
            sub: Self::text_of(args, 2),
            mark: false,
            colour: String::new(),
        })
    }

    /// Put a plain message in front of somebody.
    ///
    /// The same rule as a panel, and asked through the same function: a script
    /// may reach whoever set it off, or its own owner, and God's objects are
    /// unrestricted. A dialogue nobody asked for is somewhere between a
    /// nuisance and an attack whether it has buttons in it or not.
    fn alert(&mut self, viewer: Dbref, title: String, text: String) -> Result<(), String> {
        self.may_show_to(viewer)?;
        self.alerted.push(Alerted {
            viewer,
            title,
            text,
        });
        Ok(())
    }

    /// Whether this script may open something on this person at all.
    fn may_show_to(&self, viewer: Dbref) -> Result<(), String> {
        if !self.world.is_type(viewer, ObjType::Player) {
            return Err("only a person can be shown a window".into());
        }
        if viewer == self.actor || viewer == self.owner || self.owner == Dbref::GOD {
            return Ok(());
        }
        let name = self
            .world
            .get(viewer)
            .map(|o| o.name.clone())
            .unwrap_or_else(|| viewer.to_string());
        Err(format!(
            "this script may not open a window on {name}. A script may show \
             a panel to whoever set it off, or to its own owner."
        ))
    }

    /// Put the finished panel in front of somebody.
    ///
    /// Not just anybody: a script may open a window on whoever set off the
    /// event it is handling, or on its own owner. Otherwise any object in the
    /// world could throw windows at strangers, and a desktop nobody asked for
    /// is somewhere between a nuisance and an attack. God's own objects are
    /// unrestricted, as they are for reaching outside.
    fn show_panel(&mut self, viewer: Dbref) -> Result<(), String> {
        self.may_show_to(viewer)?;
        let me = self.me;
        let draft = self
            .drafts
            .as_mut()
            .ok_or("this world cannot open windows")?
            .remove(&me)
            .ok_or_else(|| {
                "there is no panel to show — say `new panel \"Something\"` first".to_string()
            })?;
        self.shown.push(Shown {
            owner: me,
            viewer,
            draft,
        });
        Ok(())
    }

    /// Refuse anything the owner would not be allowed to do by hand.
    fn may(&self, target: Dbref, access: perm::Access) -> bool {
        perm::can(self.world, self.owner, target, access)
    }

    /// Open a socket, if the owner's profiles allow it.
    ///
    /// The same allowlist as a web request, because it is the same question:
    /// which machines may this world's scripts talk to. A profile that names
    /// `example.com` allows both.
    fn reach_socket(&mut self, target: &str, line: Option<String>) -> Result<Value, String> {
        let Some((host, port)) = net::address_of(target) else {
            return Err(format!(
                "\"{target}\" is not an address I can reach. It should be a name \
                 or a number, and may say which port: example.com:4201"
            ));
        };

        if !perm::may_reach(self.world, self.owner, &host) {
            return Err(format!(
                "this script is not allowed to reach {host}. \
                 Ask God for: @netallow <profile>={host}"
            ));
        }

        let Some(fetcher) = self.fetcher.as_mut() else {
            return Err("this world has no way out".into());
        };
        let id = fetcher.next_id();
        fetcher.send(Request {
            id,
            method: Method::Telnet,
            // Kept as host and port rather than a URL, since it is not one.
            url: format!("{host}:{port}"),
            body: line,
        });
        self.request = Some(id);
        Ok(Value::Nothing)
    }

    /// Send a request outside, if the owner's profiles allow it.
    ///
    /// The check happens **before** anything is sent, and on the host named in
    /// the URL rather than on wherever a redirect might lead — which is why
    /// redirects are not followed at all.
    fn reach(&mut self, method: Method, url: &str, body: Option<String>) -> Result<Value, String> {
        let Some(host) = net::host_of(url) else {
            return Err(format!(
                "\"{url}\" is not a web address I can reach. It needs to begin \
                 http:// or https://, and carry no username."
            ));
        };

        if !perm::may_reach(self.world, self.owner, &host) {
            // Named plainly, because the fix is for God to allow the host and
            // the owner needs to know which one to ask for.
            return Err(format!(
                "this script is not allowed to reach {host}. \
                 Ask God for: @netallow <profile>={host}"
            ));
        }

        let Some(fetcher) = self.fetcher.as_mut() else {
            return Err("this world has no way out".into());
        };
        let id = fetcher.next_id();
        fetcher.send(Request {
            id,
            method,
            url: url.to_string(),
            body,
        });
        self.request = Some(id);
        // Nothing useful yet: the script is about to be parked, and the answer
        // arrives in `it` when it comes.
        Ok(Value::Nothing)
    }
}

impl Host for WorldHost<'_> {
    fn enter(&mut self, object: Dbref, owner: Dbref, actor: Dbref) {
        self.actor = actor;
        self.me = object;
        self.owner = owner;
        // Reset here and set by `acting_on` right after when the scheduler
        // knows one: a host serves every script in a tick, so a leftover
        // origin would otherwise follow the next script that had none.
        self.origin = None;
    }

    fn acting_on(&mut self, origin: Option<u64>) {
        self.origin = origin;
    }

    fn perform(&mut self, verb: &str, args: &[Value]) -> Result<Value, String> {
        let args = &Self::meaningful(args)[..];
        if matches!(
            verb,
            "say" | "pose" | "emote" | "tell" | "page" | "emit" | "announce" | "alert"
        ) {
            let me = self.me;
            if let Some(tally) = self.spoken.as_deref_mut() {
                let said = tally.entry(me).or_insert(0);
                *said += 1;
                if *said > self.most_said {
                    return Err(format!(
                        "this has said {} things and shows no sign of stopping. \
                         Is it speaking inside a repeat with no way out?",
                        self.most_said
                    ));
                }
            }
        }
        match verb {
            // ---- Speaking ----
            "say" => {
                let text = Self::text_of(args, 0);
                let name = self.my_name();
                let here = self.where_am_i();
                self.out
                    .to_room(self.world, here, &[], format!("{name} says, \"{text}\""));
                Ok(Value::Nothing)
            }
            "pose" | "emote" => {
                let text = Self::text_of(args, 0);
                let name = self.my_name();
                let here = self.where_am_i();
                self.out.to_room(self.world, here, &[], format!("{name} {text}"));
                Ok(Value::Nothing)
            }
            "tell" => {
                // `tell <who> <what>`, which is how the design writes it.
                let who = args
                    .first()
                    .and_then(|v| self.resolve(v))
                    .ok_or_else(|| format!("I cannot find \"{}\"", Self::text_of(args, 0)))?;
                self.out.to(who, Self::text_of(args, 1));
                Ok(Value::Nothing)
            }
            // `alert <who> <what>`, which reads like `tell` because it is
            // `tell` for something that should not scroll away: a refusal, a
            // warning, anything somebody has to have seen. A third argument
            // titles the window.
            //
            // At a terminal it *is* `tell` — there is nowhere to put a window
            // — so a script written with this works in both places rather than
            // going quiet in one of them.
            "alert" => {
                let who = args
                    .first()
                    .and_then(|v| self.resolve(v))
                    .ok_or_else(|| format!("I cannot find \"{}\"", Self::text_of(args, 0)))?;
                let text = Self::text_of(args, 1);
                let title = match args.len() {
                    0..=2 => String::new(),
                    _ => Self::text_of(args, 2),
                };
                self.alert(who, title, text)?;
                Ok(Value::Nothing)
            }

            // ---- Waiting ----
            "wait" => {
                let seconds = args.first().and_then(Value::as_number).unwrap_or(0.0);
                if seconds < 0.0 {
                    return Err("I cannot wait for less than no time".into());
                }
                // Capped, so a script cannot park itself past the heat death of
                // the universe and sit in the queue forever.
                self.pause = Some(Duration::from_secs_f64(seconds.min(86_400.0)));
                Ok(Value::Nothing)
            }

            "page" => {
                let who = args
                    .first()
                    .and_then(|v| self.resolve(v))
                    .ok_or_else(|| format!("I cannot find \"{}\"", Self::text_of(args, 0)))?;
                if self.world.get(who).is_some_and(|o| o.has_flag("HAVEN")) {
                    return Err("they are not accepting pages".into());
                }
                let name = self.my_name();
                self.out
                    .to(who, format!("{name} pages: {}", Self::text_of(args, 1)));
                Ok(Value::Nothing)
            }
            // Speaking without a name in front of it, for scenery and effects.
            "emit" | "announce" => {
                let here = self.where_am_i();
                self.out
                    .to_room(self.world, here, &[], Self::text_of(args, 0));
                Ok(Value::Nothing)
            }

            // ---- Moving ----
            "move" => {
                let what = args
                    .first()
                    .and_then(|v| self.resolve(v))
                    .ok_or_else(|| "move what?".to_string())?;
                let to = args
                    .get(1)
                    .and_then(|v| self.resolve(v))
                    .ok_or_else(|| "move it where?".to_string())?;
                if !self.may(what, perm::Access::Write) {
                    return Err(format!(
                        "{} may not move that",
                        self.world.get(self.owner).map_or("this script", |o| &o.name)
                    ));
                }
                self.world.move_to(what, to).map_err(|e| e.to_string())?;
                Ok(Value::Nothing)
            }

            // ---- Reaching outside ----
            "http" | "https" | "fetch" | "post" => {
                let method = Method::parse(verb).unwrap_or(Method::Get);
                let url = Self::text_of(args, 0);
                let body = (method == Method::Post).then(|| Self::text_of(args, 1));
                self.reach(method, &url, body)
            }
            "telnet" | "connect" => {
                let target = Self::text_of(args, 0);
                let line = args.get(1).map(Value::as_text);
                self.reach_socket(&target, line)
            }

            // ---- Asking something else to do something ----
            //
            // `send "double_click" to the gallery`. The event name is quoted
            // because a bare word would be read as a variable and dropped
            // before it got here.
            "send" => {
                let event = Self::text_of(args, 0);
                if event.trim().is_empty() {
                    return Err(
                        "send what? Try: send \"double_click\" to the gallery".into()
                    );
                }
                let Some(to) = args.get(1).and_then(|v| self.resolve(v)) else {
                    return Err(format!("send \"{event}\" to what?"));
                };
                if !self.may(to, perm::Access::Read) {
                    return Err("this script may not reach that".into());
                }
                // Only this script's own sends count against it. The host —
                // and so this list — is shared by every script in the tick,
                // and the limit used to be read off the whole list: sixteen
                // sends server-wide, charged to whoever spoke seventeenth.
                if self.sent.iter().filter(|s| s.from == self.me).count() >= MAX_SENT {
                    return Err(format!(
                        "a script may set off {MAX_SENT} other things in one turn"
                    ));
                }
                self.sent.push(Sent {
                    from: self.me,
                    to,
                    event: event.trim().to_lowercase(),
                    actor: self.actor,
                    origin: self.origin,
                });
                Ok(Value::Nothing)
            }

            // ---- Moderating pictures ----
            //
            // The same work the `@approve` and `@reject` commands do, so a
            // button in a gallery and a moderator at a terminal go through one
            // piece of code rather than two that have to agree.
            "approve" | "reject" => {
                if !perm::may_moderate(self.world, self.owner) {
                    return Err("this script is not allowed to moderate pictures".into());
                }
                let Some(target) = args.first().and_then(|v| self.resolve(v)) else {
                    return Err(format!("{verb} what?"));
                };
                if verb == "approve" {
                    self.world
                        .set_attr_internal(target, "_PIC_STATE", "approved")
                        .map_err(|e| e.to_string())?;
                } else {
                    crate::net::pictures::remove(self.world, target)?;
                    if crate::net::shared::is_shared(self.world, target) {
                        crate::net::shared::expire(self.world, target);
                    }
                }
                Ok(Value::Nothing)
            }

            // ---- Editors ----
            //
            // `edit "picture" of #42` — and that, plus a `double_click`
            // handler around it, is a whole application. The widget itself is
            // page code and has to be: a script gets ten statements a tick,
            // and a drag fires sixty events a second.
            //
            // Opened for whoever set the script off, like everything else a
            // script puts on a screen. Which object is being edited is the
            // argument; who is looking at it never is.
            // The object explorer. Like `edit`, it is shown to whoever set the
            // script off — a script that could name whose screen to open a
            // window on would be a script that could fill somebody else's
            // desktop from across the world.
            "explore" => {
                if self.actor == Dbref::NOTHING {
                    return Err("nobody set this off, so there is nobody to show it to".into());
                }
                self.explored.push(Explored {
                    viewer: self.actor,
                    preset: Self::text_of(args, 0).trim().to_lowercase(),
                });
                Ok(Value::Nothing)
            }

            "edit" => {
                if self.actor == Dbref::NOTHING {
                    return Err("nobody set this off, so there is nobody to show it to".into());
                }
                let kind = Self::text_of(args, 0).trim().to_lowercase();
                if !crate::net::view::EDITORS.contains(&kind.as_str()) {
                    return Err(format!(
                        "there is no \"{kind}\" editor. There is {}.",
                        crate::net::view::EDITORS.join(" and ")
                    ));
                }
                let target = match args.get(1).and_then(|v| self.resolve(v)) {
                    Some(target) => target,
                    None => return Err(format!("{kind} of what?")),
                };
                self.opened.push(Opened {
                    viewer: self.actor,
                    target,
                    kind,
                });
                Ok(Value::Nothing)
            }

            // ---- Leaving ----
            //
            // `quit`, spelled the way the command is and the way a MUD player
            // already knows, and taking nothing: it always means whoever set
            // the script off. There is no argument to pass, so there is no
            // rule to get wrong — a script runs as its owner, and one that
            // could name its victim would make a Logout object left lying
            // about by God a way to turn anybody out of the world by getting
            // them to click on it. Booting somebody else is `@boot`, which
            // asks God and says so.
            "quit" => {
                if self.actor == Dbref::NOTHING {
                    return Err("nobody set this off, so there is nobody to send home".into());
                }
                if !args.is_empty() {
                    return Err("quit takes nothing: it always means whoever set it off".into());
                }
                if !self.booted.iter().any(|(who, _)| *who == self.actor) {
                    self.booted.push((self.actor, self.origin));
                }
                Ok(Value::Nothing)
            }

            // ---- Windows ----
            //
            // A panel is built a statement at a time and sent when it is
            // ready. Words like "panel" and "to" in `new panel "Gallery"` and
            // `show panel to the actor` are read and dropped as filler, the
            // same way `wait 2 seconds` drops "seconds" — which is why each of
            // these verbs takes its real arguments as text or objects.
            "new" => {
                let title = Self::text_of(args, 0);
                if title.trim().is_empty() {
                    return Err("a panel needs a title: new panel \"Something\"".into());
                }
                self.draft_start(title)?;
                Ok(Value::Nothing)
            }
            "arrange" => {
                let word = Self::text_of(args, 0);
                let layout = Layout::parse(&word).ok_or_else(|| {
                    format!("I do not know how to arrange a panel as \"{word}\". \
                             Try \"thumbnails\" or \"list\".")
                })?;
                self.draft_mut()?.layout = layout;
                Ok(Value::Nothing)
            }
            "choose" => {
                let word = Self::text_of(args, 0);
                let select = Select::parse(&word).ok_or_else(|| {
                    format!("I do not know how many \"{word}\" is. \
                             Try \"one\", \"many\" or \"none\".")
                })?;
                self.draft_mut()?.select = select;
                Ok(Value::Nothing)
            }
            "add" => {
                let item = self.item_from(args)?;
                self.draft_mut()?.add_item(item)?;
                Ok(Value::Nothing)
            }
            "columns" => {
                let wanted = args.first().and_then(Value::as_number).unwrap_or(0.0);
                if !(1.0..=MOST_COLUMNS as f64).contains(&wanted) {
                    return Err(format!(
                        "a panel can be 1 to {MOST_COLUMNS} columns wide: columns 8"
                    ));
                }
                self.draft_mut()?.columns = wanted as u32;
                Ok(Value::Nothing)
            }
            "highlight" => {
                // A *number* means the nth thing added; anything else means
                // every thing whose key is that word.
                //
                // Both, because a panel's keys are the script's own business
                // and need not be unique: a board where every square in a
                // column answers to the number of that column is exactly what
                // makes clicking a square drop a disc there — and it leaves no
                // way to name one square by key. Counting is the way to say
                // "that one" when the names are deliberately shared.
                if let Some(Value::Number(_)) = args.first() {
                    let at = args
                        .first()
                        .and_then(Value::as_number)
                        .unwrap_or(0.0) as i64;
                    let items = &mut self.draft_mut()?.items;
                    if let Ok(i) = usize::try_from(at - 1)
                        && let Some(item) = items.get_mut(i)
                    {
                        item.mark = true;
                    }
                    return Ok(Value::Nothing);
                }
                let key = Self::text_of(args, 0);
                if key.trim().is_empty() {
                    return Err("highlight which one? highlight 12, or highlight \"lamp\"".into());
                }
                // Silent when nothing matches. A script marking the winning
                // four does not want to be stopped because one of them was
                // never added — it wants the other three drawn.
                for item in &mut self.draft_mut()?.items {
                    if item.key == key {
                        item.mark = true;
                    }
                }
                Ok(Value::Nothing)
            }
            "shape" => {
                let word = Self::text_of(args, 0);
                let shape = Shape::parse(&word).ok_or_else(|| {
                    format!(
                        "I do not know the shape \"{word}\". Try \"round\" or \"square\"."
                    )
                })?;
                self.draft_mut()?.shape = shape;
                Ok(Value::Nothing)
            }
            // A read-out above the items: what the panel says *now*, as
            // against the title, which says what it is.
            //
            // The calculator put its running sum in the title for want of
            // anywhere to put it, and that is a number in the one part of a
            // window nobody reads for one — and the one part that is not there
            // when the window is behind another. A score, a clock, a tally and
            // a total all want the same line.
            "display" => {
                self.draft_mut()?.display = Self::text_of(args, 0);
                Ok(Value::Nothing)
            }
            // A line under the items, above the buttons: whose turn it is,
            // who is playing, the score. Said once a line, up to four. The
            // title says what the window is; a game that put its state there
            // had it cut short to fit the bar.
            "status" => {
                let line = Self::text_of(args, 0);
                self.draft_mut()?.add_status(&line)?;
                Ok(Value::Nothing)
            }
            // The coordinates of a board: `across "a b c d e f g h"` along
            // the bottom, one to a column, and `down "8 7 6 5 4 3 2 1"` along
            // the left, one to a row. A game that says "play d3" and shows a
            // board with no d and no 3 on it is asking the player to count.
            // The script says what they are, because only it knows which way
            // round the board is: black's chess board runs h to a.
            "across" => {
                let text = Self::text_of(args, 0);
                self.draft_mut()?.across = Draft::edge_labels(&text)?;
                Ok(Value::Nothing)
            }
            "down" => {
                let text = Self::text_of(args, 0);
                self.draft_mut()?.down = Draft::edge_labels(&text)?;
                Ok(Value::Nothing)
            }
            // `tally "black" 12 "Ada"`: a piece in the row under the board,
            // the colour of the ones on it, with the count written on it and
            // the name beside it. `tally "red" "Ada"` is a bare piece, for a
            // game with nothing to count. Said in the order it is drawn.
            "tally" => {
                let colour = Self::colour_named(&Self::text_of(args, 0))?;
                let (count, label) = match args.len() {
                    0 | 1 => {
                        return Err("whose piece? tally \"black\" 12 \"Ada\", or tally \"red\" \"Ada\"".into());
                    }
                    2 => (String::new(), Self::text_of(args, 1)),
                    _ => (Self::text_of(args, 1), Self::text_of(args, 2)),
                };
                self.draft_mut()?.add_tally(crate::net::panel::Tally {
                    colour: colour.to_string(),
                    count,
                    label,
                })?;
                Ok(Value::Nothing)
            }
            // The colour behind the things in a panel, which is the part of
            // the window above the buttons. `ground` because that is what this
            // codebase has always called the thing a picture stands on.
            "ground" | "background" => {
                let word = Self::text_of(args, 0);
                let named = Self::colour_named(&word)?;
                self.draft_mut()?.ground = named.to_string();
                Ok(Value::Nothing)
            }
            // `colour "red"` paints the thing just added, which is what a loop
            // drawing a board wants; `colour 12 "red"` paints the twelfth,
            // told apart the way `highlight` tells them apart. By number and
            // not by key, and for the same reason: a board's keys are shared
            // on purpose, so counting is the only way to name one square.
            "colour" | "color" => {
                let (at, word) = match args.first() {
                    Some(Value::Number(n)) => (Some(*n as i64), Self::text_of(args, 1)),
                    _ => (None, Self::text_of(args, 0)),
                };
                let named = Self::colour_named(&word)?;
                let items = &mut self.draft_mut()?.items;
                let target = match at {
                    Some(n) => usize::try_from(n - 1).ok().and_then(|i| items.get_mut(i)),
                    None => items.last_mut(),
                };
                // Silent when there is nothing there, like `highlight`: a
                // script colouring what it has just added should not be
                // stopped because a square it never added is not there.
                if let Some(item) = target {
                    item.colour = named.to_string();
                }
                Ok(Value::Nothing)
            }
            "button" | "danger" => {
                let key = Self::text_of(args, 0);
                if key.trim().is_empty() {
                    return Err("a button needs a name: button \"approve\" \"Approve\"".into());
                }
                let label = match args.get(1) {
                    Some(_) => Self::text_of(args, 1),
                    None => key.clone(),
                };
                let danger = verb == "danger";
                self.draft_mut()?.add_button(Button {
                    key,
                    label,
                    danger,
                    cancel: false,
                })?;
                Ok(Value::Nothing)
            }
            "show" => {
                let Some(viewer) = args.first().and_then(|v| self.resolve(v)) else {
                    return Err("show a panel to somebody: show panel to the actor".into());
                };
                self.show_panel(viewer)?;
                Ok(Value::Nothing)
            }

            other => Err(format!("I do not know how to \"{other}\"")),
        }
    }

    fn property(&mut self, name: &str, of: &Value) -> Result<Value, String> {
        let target = self
            .resolve(of)
            .ok_or_else(|| format!("I cannot find \"{}\"", of.as_text()))?;
        let object = self
            .world
            .get(target)
            .ok_or_else(|| format!("{target} is not there"))?;

        if !self.may(target, perm::Access::Read) {
            return Err(format!("this script may not look at {}", object.name));
        }

        Ok(match name.to_lowercase().as_str() {
            "name" => Value::text(object.name.clone()),
            "owner" => Value::Object(object.owner),
            "location" | "where" => Value::Object(object.location),
            "home" => Value::Object(object.home),
            "kind" | "type" => Value::text(object.otype.name()),
            "number" | "dbref" => Value::Object(object.id),
            "contents" => Value::Number(object.contents.len() as f64),
            "connected" => Value::Boolean(self.presence.is_connected(target)),
            // Anything else is an attribute, which is what makes a script able
            // to use whatever a builder invented without the language knowing.
            other => {
                let canon = canon_attr_name(other);
                if crate::db::attr::is_internal(&canon) {
                    return Err(format!("{other} is the server's own business"));
                }
                match object.attr_value(&canon) {
                    Some(value) => Value::text(value.to_string()),
                    None => Value::Nothing,
                }
            }
        })
    }

    fn set_property(&mut self, name: &str, of: &Value, to: Value) -> Result<(), String> {
        let target = self
            .resolve(of)
            .ok_or_else(|| format!("I cannot find \"{}\"", of.as_text()))?;
        if !self.may(target, perm::Access::Write) {
            let what = self
                .world
                .get(target)
                .map_or_else(|| target.to_string(), |o| o.name.clone());
            return Err(format!("this script may not change {what}"));
        }

        let canon = canon_attr_name(name);
        match canon.as_str() {
            // Structural things a script may set, each through the world's own
            // checks rather than by writing the field.
            "NAME" => self
                .world
                .set_name(target, to.as_text())
                .map_err(|e| e.to_string()),
            "HOME" => {
                let home = self
                    .resolve(&to)
                    .ok_or_else(|| format!("I cannot find \"{}\"", to.as_text()))?;
                self.world.set_home(target, home).map_err(|e| e.to_string())
            }
            // Everything else is an attribute, validated exactly as a person
            // setting it by hand would be.
            _ => {
                let owner = self.owner;
                self.world
                    .set_attr(target, &canon, to.as_text(), owner)
                    .map_err(|e| e.to_string())
            }
        }
    }

    fn word(&mut self, name: &str) -> Option<Value> {
        match name {
            "me" | "self" => Some(Value::Object(self.me)),
            "actor" => Some(Value::Object(self.actor)),
            "here" => Some(Value::Object(self.where_am_i())),
            "owner" => Some(Value::Object(self.owner)),
            _ => None,
        }
    }

    fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value, String>> {
        Some(match name {
            "length" => Ok(Value::Number(Self::text_of(args, 0).chars().count() as f64)),
            "upper" => Ok(Value::text(Self::text_of(args, 0).to_uppercase())),
            "lower" => Ok(Value::text(Self::text_of(args, 0).to_lowercase())),
            "trim" => Ok(Value::text(Self::text_of(args, 0).trim().to_string())),
            // `round(x)` to a whole number, `round(x, 2)` to two places.
            //
            // Added for the calculator, which without it showed a third as
            // 0.3333333333333333 — an honest answer and a poor one to read off
            // a keypad. Nothing else in the language could shorten it: there is
            // no floor, no modulo and no way to cut a string.
            //
            // Ten places at most, because a double has about fifteen digits in
            // it and asking for more would be inventing some.
            "round" => {
                let n = args.first().and_then(Value::as_number).unwrap_or(0.0);
                let places = args
                    .get(1)
                    .and_then(Value::as_number)
                    .unwrap_or(0.0)
                    .clamp(0.0, 10.0) as u32;
                let scale = 10f64.powi(places as i32);
                let rounded = (n * scale).round() / scale;
                // `-0` is a real f64 and prints as "-0", which is not a number
                // anybody means.
                Ok(Value::Number(if rounded == 0.0 { 0.0 } else { rounded }))
            }
            "name" => {
                let who = args.first().and_then(|v| self.resolve(v));
                Ok(match who.and_then(|w| self.world.get(w)) {
                    Some(object) => Value::text(object.name.clone()),
                    None => Value::Nothing,
                })
            }
            "number" => Ok(args
                .first()
                .and_then(Value::as_number)
                .map(Value::Number)
                .unwrap_or(Value::Nothing)),
            "words" => Ok(Value::Number(
                Self::text_of(args, 0).split_whitespace().count() as f64,
            )),
            "word" => {
                // `word(2, "a b c")` is "b" — counting from one, as a person
                // counts words rather than as a machine counts slots.
                let at = args.first().and_then(Value::as_number).unwrap_or(0.0) as i64;
                let text = Self::text_of(args, 1);
                Ok(match at.checked_sub(1).and_then(|i| usize::try_from(i).ok()) {
                    Some(i) => text
                        .split_whitespace()
                        .nth(i)
                        .map(Value::text)
                        .unwrap_or(Value::Nothing),
                    None => Value::Nothing,
                })
            }
            "contents" => {
                // How many things are inside something.
                let who = args.first().and_then(|v| self.resolve(v));
                Ok(match who.and_then(|w| self.world.get(w)) {
                    Some(object) => Value::Number(object.contents.len() as f64),
                    None => Value::Nothing,
                })
            }
            "here" => Ok(Value::Object(self.where_am_i())),
            // Lists come back as space-separated dbrefs, to be read with
            // `words` and `word` — the same way the language reads every other
            // collection, and the reason it needs no list type.
            "things" => {
                let inside = args.first().and_then(|v| self.resolve(v));
                Ok(match inside.and_then(|w| self.world.get(w)) {
                    Some(object) => Value::text(
                        object
                            .contents
                            .iter()
                            .map(|id| id.to_string())
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    None => Value::Nothing,
                })
            }
            // Everything in the same place as the thing named, and in every
            // place that place is in, outward until the room.
            //
            // `things(here)` is not the same question, and the difference is
            // where a reported bug lived: an object sitting inside a folder
            // has that folder as `here`, so a game that looked for players
            // with `things(here)` found the folder's contents and announced
            // that there was nobody to play against.
            //
            // Which thing to ask about matters as much as the walk. A global
            // application lives in a folder in the master room, and the master
            // room is not anywhere — walking outward from the *object* arrives
            // at #0 and stops, still having found nobody. An application on
            // somebody's desktop is wherever *they* are, so what these ask
            // about is `the actor`. Same function, right argument.
            "around" => {
                let from = args
                    .first()
                    .and_then(|v| self.resolve(v))
                    .unwrap_or_else(|| self.where_am_i());
                let mut found: Vec<String> = Vec::new();
                // Outward from what it is *in*, not from itself: what is
                // around a box is not what is inside it. Which also means the
                // only thing that has to be left out of the answer is the
                // asker, who is in its own container's contents.
                let mut at = self.world.get(from).map_or(Dbref::NOTHING, |o| o.location);
                let mut climbed: Vec<Dbref> = vec![from];
                // Bounded rather than trusted. Containment cannot loop — the
                // world refuses to make one — but a function that walked for
                // ever if it ever did would turn an impossible bug into a hung
                // server.
                for _ in 0..MOST_LEVELS {
                    if at == Dbref::NOTHING || climbed.contains(&at) {
                        break;
                    }
                    climbed.push(at);
                    let Some(object) = self.world.get(at) else { break };
                    for id in &object.contents {
                        if *id != from {
                            found.push(id.to_string());
                        }
                    }
                    at = object.location;
                }
                Ok(Value::text(found.join(" ")))
            }
            "pending" => {
                // Only for scripts whose owner could moderate by hand. A queue
                // is a list of things people have not agreed to show yet.
                if !perm::may_moderate(self.world, self.owner) {
                    return Some(Err(
                        "this script is not allowed to see what is waiting to be approved".into(),
                    ));
                }
                Ok(Value::text(
                    crate::net::pictures::waiting(self.world)
                        .iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                        .join(" "),
                ))
            }
            "random" => {
                // `random(6)` gives 1 to 6, the way dice are counted.
                let sides = args.first().and_then(Value::as_number).unwrap_or(0.0);
                if sides < 1.0 {
                    return Some(Err("random needs a number of at least 1".into()));
                }
                Ok(Value::Number(
                    (rand::random_range(0..sides as u64) + 1) as f64,
                ))
            }
            _ => return None,
        })
    }

    fn take_pause(&mut self) -> Option<Duration> {
        self.pause.take()
    }

    fn take_request(&mut self) -> Option<RequestId> {
        self.request.take()
    }
}

/// Build a context out of what a script produced, so the hub can deliver it.
pub fn into_output(host: WorldHost<'_>) -> Output {
    host.out
}

/// Everything a tick produced: what was said, what windows and editors were
/// opened, what one object asked another to do, and who was shown the door.
pub type Parts = (
    Output,
    Vec<Shown>,
    Vec<Sent>,
    Vec<(Dbref, Option<u64>)>,
    Vec<Opened>,
    Vec<Explored>,
    Vec<Alerted>,
);

pub fn into_parts(host: WorldHost<'_>) -> Parts {
    (
        host.out,
        host.shown,
        host.sent,
        host.booted,
        host.opened,
        host.explored,
        host.alerted,
    )
}

/// How many other things one script may set off in a single turn.
///
/// Per script, not per tick: the list it is checked against is shared by every
/// script the tick runs, so each one's sends are counted apart. Not a deep
/// guard — the scheduler's own per-object queue limit is what stops a runaway
/// — but it keeps one statement from spawning a hundred.
pub const MAX_SENT: usize = 16;

/// How much one object's scripts may say before they are stopped.
///
/// Counted across ticks, not within one. The statement budget already bounds
/// how *fast* a script talks; without a total, a loop that says something is
/// paused and resumed ten times a second and floods a room for as long as it
/// lives. Generous for anything sensible, and reached in seconds by a runaway.
///
/// A script that reaches it is **stopped and told why**, rather than having
/// its output quietly dropped: silence would leave its author wondering why
/// half of what they wrote never appeared.
pub const MAX_LINES: usize = 500;

/// The words a script may use without defining them, for `help`.
pub const WORDS: &[&str] = &["me", "actor", "here", "owner", "it"];

/// The verbs a script may use, for `help`.
pub const VERBS: &[&str] = &[
    "say", "pose", "emote", "tell", "alert", "page", "emit", "announce", "wait", "move", "http",
    "https", "fetch", "post", "telnet", "connect",
];

/// The functions a script may call, for `help`.
pub const FUNCTIONS: &[&str] = &[
    "length", "upper", "lower", "trim", "name", "number", "words", "word", "contents",
    "here", "random", "things", "around", "pending",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;

    use crate::lang::ast::HandlerKind;
    use crate::lang::compiler::build;
    use crate::lang::sched::Scheduler;
    use crate::lang::vm::{Outcome, Vm};
    use std::sync::Arc;

    struct Scene {
        world: World,
        presence: Presence,
        lamp: Dbref,
        alice: Dbref,
    }

    fn scene() -> Scene {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut world);

        let alice = world.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut world, alice, &["builder".into()]).unwrap();
        world.move_to(alice, Dbref::LIMBO).unwrap();

        let lamp = world.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        world.move_to(lamp, Dbref::LIMBO).unwrap();

        let mut presence = Presence::new();
        presence.connect(alice, "10.0.0.1");
        Scene {
            world,
            presence,
            lamp,
            alice,
        }
    }

    /// Run a script as the lamp, owned by Alice, set off by Alice.
    /// Run a script and report who it asked to have disconnected.
    fn run_for_booted(scene: &mut Scene, source: &str) -> Result<Vec<Dbref>, String> {
        let program = Arc::new(build(source).expect("should compile"));
        let mut vm = Vm::start(
            program,
            HandlerKind::On,
            "",
            &[],
            Scheduler::limits_for(1),
        )
        .expect("nameless handler");

        let (lamp, alice) = (scene.lamp, scene.alice);
        let mut host = WorldHost::new(&mut scene.world, &scene.presence);
        host.enter(lamp, alice, alice);
        loop {
            match vm.run(&mut host) {
                Outcome::Finished(_) => return Ok(into_parts(host).3.into_iter().map(|(who, _)| who).collect()),
                Outcome::Paused | Outcome::Waiting(_) => continue,
                Outcome::Blocked(_) => panic!("unexpectedly reached outside"),
                Outcome::Failed(e) => return Err(e.message),
            }
        }
    }

    #[test]
    fn each_scripts_sends_are_counted_apart() {
        // One host serves every script a tick runs, and the send limit used
        // to be read off the host's whole list: sixteen sends server-wide,
        // refused to whoever happened to speak seventeenth.
        let mut scene = scene();
        let bell = scene.world.create(ObjType::Thing, "Bell", scene.alice).unwrap();
        scene.world.move_to(bell, Dbref::LIMBO).unwrap();
        let (lamp, alice) = (scene.lamp, scene.alice);
        let mut host = WorldHost::new(&mut scene.world, &scene.presence);

        // Ten sends each from two scripts: both fit, because the limit is
        // each script's own.
        host.enter(lamp, alice, alice);
        for _ in 0..10 {
            host.perform("send", &[Value::text("ping"), Value::Object(bell)])
                .expect("the lamp's own sends were counted against somebody else");
        }
        host.enter(bell, alice, alice);
        for _ in 0..10 {
            host.perform("send", &[Value::text("pong"), Value::Object(lamp)])
                .expect("the bell's own sends were counted against the lamp");
        }

        // And one script's seventeenth is still refused.
        host.enter(lamp, alice, alice);
        for _ in 0..(MAX_SENT - 10) {
            host.perform("send", &[Value::text("ping"), Value::Object(bell)]).unwrap();
        }
        let refused = host
            .perform("send", &[Value::text("ping"), Value::Object(bell)])
            .expect_err("the seventeenth went through");
        assert!(refused.contains("16"), "{refused}");
        assert_eq!(into_parts(host).2.len(), 10 + MAX_SENT);
    }

    #[test]
    fn quit_sends_home_whoever_set_the_script_off() {
        let mut scene = scene();
        let alice = scene.alice;
        assert_eq!(run_for_booted(&mut scene, "quit").unwrap(), vec![alice]);
    }

    #[test]
    fn quit_will_not_be_pointed_at_anybody_else() {
        // A script runs as its owner, so a verb that could name its victim
        // would make a Logout object left lying about by God a way to turn
        // anyone out of the world by getting them to click on it. Booting
        // somebody else is `@boot`, which asks God and says so.
        let mut scene = scene();
        let refused = run_for_booted(&mut scene, "quit me").unwrap_err();
        assert!(refused.contains("takes nothing"), "{refused}");
    }

    #[test]
    fn a_thing_in_a_box_can_still_see_the_room_it_is_standing_in() {
        // The reported bug, exactly. Connect Four looked for players with
        // `things(here)`, and `here` for a game inside a folder is the folder
        // — so it found the folder's contents, found no players, and announced
        // that there was nobody to play against while standing in a room full
        // of people.
        let mut scene = scene();
        let folder = scene
            .world
            .create(ObjType::Thing, "Applications", scene.alice)
            .unwrap();
        scene.world.move_to(folder, Dbref::LIMBO).unwrap();
        scene.world.move_to(scene.lamp, folder).unwrap();

        // What it used to ask, and the answer that caused the bug.
        let inside = run(&mut scene, "tell the actor things(here)").unwrap();
        assert!(
            !inside.lines_for(scene.alice).is_empty(),
            "the control said nothing at all, so it proves nothing either way"
        );
        assert!(
            !inside.lines_for(scene.alice).join(" ").contains(&scene.alice.to_string()),
            "the old question found her after all, so this proves nothing"
        );

        // What it asks now.
        let outward = run(&mut scene, "tell the actor around(me)").unwrap();
        let said = outward.lines_for(scene.alice).join(" ");
        assert!(
            said.contains(&scene.alice.to_string()),
            "somebody standing in the room is out of reach of a thing on its floor: {said}"
        );
        assert!(
            said.contains(&folder.to_string()),
            "the box it is in is not in reach either: {said}"
        );
    }

    #[test]
    fn an_application_in_the_master_room_looks_where_the_person_is() {
        // Reported twice, and the second time was the real one. The first fix
        // walked outward from the *object*, which is right for a thing lying
        // on the floor of a room and wrong for an application: those live in a
        // folder in the master room, and the master room is not anywhere. The
        // walk reached #0 and stopped, having found nobody, while two people
        // stood together in Limbo.
        //
        // An application on somebody's desktop is wherever they are. So it
        // asks about `the actor`, and this is the arrangement that broke.
        let mut scene = scene();
        let folder = scene
            .world
            .create(ObjType::Thing, "Applications", Dbref::GOD)
            .unwrap();
        scene.world.move_to(folder, Dbref::MASTER).unwrap();
        scene.world.move_to(scene.lamp, folder).unwrap();

        let bob = scene
            .world
            .create(ObjType::Player, "Bob", Dbref::GOD)
            .unwrap();
        scene.world.move_to(bob, Dbref::LIMBO).unwrap();

        // Alice, who set it off, is in Limbo with Bob. The object is not.
        let from_object = run(&mut scene, "tell the actor around(me)").unwrap();
        assert!(
            !from_object.lines_for(scene.alice).join(" ").contains(&bob.to_string()),
            "asking about the object found him, so this proves nothing"
        );

        let from_person = run(&mut scene, "tell the actor around(the actor)").unwrap();
        let said = from_person.lines_for(scene.alice).join(" ");
        assert!(
            said.contains(&bob.to_string()),
            "an application cannot see who is standing with the person using it: {said}"
        );
    }

    #[test]
    fn connect_four_asks_about_the_person_rather_than_itself() {
        // The script that had the bug, checked where it lives rather than
        // where it was copied to. Both ways of finding an opponent — the
        // double-click and the typed `challenge` — have to ask the same thing.
        let source = crate::db::bootstrap::CONNECT_FOUR;
        assert!(
            !source.contains("things(here)"),
            "it still asks what is in its own container"
        );
        assert_eq!(
            source.matches("around(the actor)").count(),
            2,
            "both ways of finding somebody should ask about the person"
        );
        assert!(
            !source.contains("around(me)"),
            "something still asks about the object"
        );
    }

    #[test]
    fn looking_outward_never_counts_the_same_place_twice() {
        // A thing in a room is in the room's contents, and the room is what
        // the walk climbs to — so without this the thing would find itself.
        let mut scene = scene();
        let outward = run(&mut scene, "tell the actor around(me)").unwrap();
        let said = outward.lines_for(scene.alice).join(" ");
        let mine = scene.lamp.to_string();
        assert!(
            !said.split(' ').any(|word| word == mine),
            "a thing found itself standing next to itself: {said}"
        );
    }

    fn run(scene: &mut Scene, source: &str) -> Result<Output, String> {
        let program = Arc::new(build(source).expect("should compile"));
        let mut vm = Vm::start(
            program,
            HandlerKind::On,
            "",
            &[],
            Scheduler::limits_for(1),
        )
        .expect("nameless handler");

        let (lamp, alice) = (scene.lamp, scene.alice);
        let mut host = WorldHost::new(&mut scene.world, &scene.presence);
        host.enter(lamp, alice, alice);

        // Generous: these tests are about what a script may do, not about
        // being interrupted, which the scheduler's own tests cover.
        loop {
            match vm.run(&mut host) {
                Outcome::Finished(_) => return Ok(into_output(host)),
                Outcome::Paused => continue,
                Outcome::Waiting(_) => continue,
                // These tests give the host no way out, so a script that got
                // this far would wait for an answer that can never come.
                Outcome::Blocked(_) => panic!("unexpectedly reached outside"),
                Outcome::Failed(e) => return Err(e.message),
            }
        }
    }

    /// Like `run`, but keeps the messages a script asked to show.
    fn run_for_alerts(scene: &mut Scene, source: &str) -> Result<Vec<Alerted>, String> {
        let program = Arc::new(build(source).expect("should compile"));
        let mut vm = Vm::start(
            program,
            HandlerKind::On,
            "",
            &[],
            Scheduler::limits_for(1),
        )
        .expect("nameless handler");

        let (lamp, alice) = (scene.lamp, scene.alice);
        let mut host = WorldHost::new(&mut scene.world, &scene.presence);
        host.enter(lamp, alice, alice);

        loop {
            match vm.run(&mut host) {
                Outcome::Finished(_) => return Ok(into_parts(host).6),
                Outcome::Paused | Outcome::Waiting(_) => continue,
                Outcome::Blocked(_) => panic!("unexpectedly reached outside"),
                Outcome::Failed(e) => return Err(e.message),
            }
        }
    }

    #[test]
    fn a_script_can_put_one_message_in_front_of_somebody() {
        // The shape most of what a script has to say actually is. Building it
        // out of `new panel` / `add` / `show panel` was three statements and a
        // list with one row in it.
        let mut s = scene();
        let shown =
            run_for_alerts(&mut s, r#"alert the actor "The door is locked.""#).unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].viewer, s.alice);
        assert_eq!(shown[0].text, "The door is locked.");
        assert_eq!(shown[0].title, "", "no title was asked for");
    }

    #[test]
    fn a_message_can_be_given_a_title() {
        let mut s = scene();
        let shown = run_for_alerts(
            &mut s,
            r#"alert the actor "The door is locked." "The Cellar""#,
        )
        .unwrap();
        assert_eq!(shown[0].title, "The Cellar");
        assert_eq!(shown[0].text, "The door is locked.");
    }

    #[test]
    fn a_message_may_not_be_thrown_at_a_stranger() {
        // The same rule a panel follows, and asked through the same function.
        // A dialogue nobody asked for is somewhere between a nuisance and an
        // attack whether it has buttons in it or not.
        let mut s = scene();
        let stranger = s
            .world
            .create(ObjType::Player, "Mallory", Dbref::GOD)
            .unwrap();
        s.world.move_to(stranger, Dbref::LIMBO).unwrap();
        let err = run_for_alerts(&mut s, r#"alert #{} "Buy gold""#.replace("{}", &stranger.as_i64().to_string()).as_str())
            .unwrap_err();
        assert!(err.contains("may not open a window"), "{err}");
    }

    #[test]
    fn a_message_is_only_for_people() {
        let mut s = scene();
        let lamp = s.lamp;
        let err = run_for_alerts(
            &mut s,
            &format!(r#"alert #{} "hello""#, lamp.as_i64()),
        )
        .unwrap_err();
        assert!(err.contains("only a person"), "{err}");
    }

    /// Like `run`, but keeps the panels a script asked to open, and the drafts
    /// it left half-built — which is what a hub would hold between ticks.
    fn run_with_panels(
        scene: &mut Scene,
        drafts: &mut std::collections::HashMap<Dbref, Draft>,
        source: &str,
    ) -> Result<Vec<Shown>, String> {
        let program = Arc::new(build(source).expect("should compile"));
        let mut vm = Vm::start(
            program,
            HandlerKind::On,
            "",
            &[],
            Scheduler::limits_for(1),
        )
        .expect("nameless handler");

        let (lamp, alice) = (scene.lamp, scene.alice);
        let mut host =
            WorldHost::new(&mut scene.world, &scene.presence).with_drafts(drafts);
        host.enter(lamp, alice, alice);

        loop {
            match vm.run(&mut host) {
                Outcome::Finished(_) => return Ok(into_parts(host).1),
                Outcome::Paused | Outcome::Waiting(_) => continue,
                Outcome::Blocked(_) => panic!("unexpectedly reached outside"),
                Outcome::Failed(e) => return Err(e.message),
            }
        }
    }

    fn lines(out: &Output, to: Dbref) -> Vec<String> {
        out.lines_for(to).into_iter().map(str::to_string).collect()
    }

    // ---- Speaking ----

    #[test]
    fn a_script_can_speak_and_the_room_hears_it() {
        let mut s = scene();
        let out = run(&mut s, r#"say "hello""#).unwrap();
        // God is standing in Limbo, and hears the lamp.
        assert_eq!(lines(&out, Dbref::GOD), vec![r#"Brass Lamp says, "hello""#]);
        assert_eq!(lines(&out, s.alice), vec![r#"Brass Lamp says, "hello""#]);
    }

    #[test]
    fn a_script_can_speak_to_one_person() {
        let mut s = scene();
        let out = run(&mut s, r#"tell the actor "just for you""#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["just for you"]);
        assert!(lines(&out, Dbref::GOD).is_empty());
    }

    #[test]
    fn telling_someone_who_is_not_there_says_so() {
        let mut s = scene();
        let err = run(&mut s, r#"tell "Mallory" "hello""#).unwrap_err();
        assert!(err.contains("cannot find"), "{err}");
    }

    // ---- The world's own words ----

    #[test]
    fn me_and_here_and_the_actor_mean_what_they_should() {
        let mut s = scene();
        let out = run(
            &mut s,
            r#"tell the actor the name of me && "in" && the name of here"#,
        )
        .unwrap();
        assert_eq!(lines(&out, s.alice), vec!["Brass Lamp in Limbo"]);
    }

    #[test]
    fn an_attribute_a_builder_invented_is_readable() {
        // Which is what lets a script use whatever a world has, without the
        // language knowing anything about it.
        let mut s = scene();
        s.world
            .set_attr(s.lamp, "WICK", "trimmed", Dbref::GOD)
            .unwrap();
        let out = run(&mut s, r#"tell the actor the wick of me"#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["trimmed"]);
    }

    #[test]
    fn an_attribute_that_is_not_set_is_nothing_rather_than_an_error() {
        let mut s = scene();
        let out = run(&mut s, r#"tell the actor "[" & the wingspan of me & "]""#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["[]"]);
    }

    #[test]
    fn the_servers_own_attributes_are_not_a_scripts_business() {
        let mut s = scene();
        let err = run(&mut s, "tell the actor the _password of the actor").unwrap_err();
        assert!(err.contains("server's own business"), "{err}");
    }

    // ---- Changing things ----

    #[test]
    fn a_script_may_change_what_its_owner_owns() {
        let mut s = scene();
        run(&mut s, r#"set the desc of me to "Freshly polished.""#).unwrap();
        assert_eq!(
            s.world.attr_value(s.lamp, "DESC"),
            Some("Freshly polished.")
        );
    }

    #[test]
    fn a_script_may_not_change_what_its_owner_does_not_own() {
        // A scripted object left lying about must not be a way to borrow the
        // powers of whoever picks it up.
        let mut s = scene();
        let idol = s.world.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        s.world.move_to(idol, Dbref::LIMBO).unwrap();

        let err = run(&mut s, r#"set the desc of "Idol" to "Mine now.""#).unwrap_err();
        assert!(err.contains("may not change"), "{err}");
        assert_eq!(
            s.world.attr_value(idol, "DESC"),
            Some("You see nothing special.")
        );
    }

    #[test]
    fn a_script_runs_as_its_owner_not_as_whoever_set_it_off() {
        // God sets off a script owned by Alice; it still may not touch God's
        // things.
        let mut s = scene();
        let sceptre = s.world.create(ObjType::Thing, "Sceptre", Dbref::GOD).unwrap();
        s.world.move_to(sceptre, Dbref::LIMBO).unwrap();

        let program = Arc::new(build(r#"set the desc of "Sceptre" to "Taken.""#).unwrap());
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1))
            .unwrap();
        let (lamp, alice) = (s.lamp, s.alice);
        let mut host = WorldHost::new(&mut s.world, &s.presence);
        // Set off by God, but owned by Alice.
        host.enter(lamp, alice, Dbref::GOD);

        assert!(matches!(vm.run(&mut host), Outcome::Failed(_)));
        assert_eq!(
            s.world.attr_value(sceptre, "DESC"),
            Some("You see nothing special.")
        );
    }

    #[test]
    fn an_attribute_a_script_sets_is_validated_like_any_other() {
        let mut s = scene();
        let err = run(&mut s, r#"set the icon_size of me to "enormous""#).unwrap_err();
        assert!(err.contains("whole number"), "{err}");
    }

    #[test]
    fn a_script_may_rename_what_it_owns() {
        let mut s = scene();
        run(&mut s, r#"set the name of me to "Lantern""#).unwrap();
        assert_eq!(s.world.get(s.lamp).unwrap().name, "Lantern");
    }

    // ---- Moving ----

    #[test]
    fn a_script_can_move_what_it_owns() {
        let mut s = scene();
        let hall = s.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        run(&mut s, &format!("move me to #{}", hall.as_i64())).unwrap();
        assert_eq!(s.world.get(s.lamp).unwrap().location, hall);
    }

    // ---- Waiting ----

    #[test]
    fn waiting_asks_the_scheduler_for_a_pause() {
        let mut s = scene();
        let program = Arc::new(build("wait 2\nsay \"later\"").unwrap());
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1))
            .unwrap();
        let (lamp, alice) = (s.lamp, s.alice);
        let mut host = WorldHost::new(&mut s.world, &s.presence);
        host.enter(lamp, alice, alice);

        match vm.run(&mut host) {
            Outcome::Waiting(d) => assert_eq!(d, Duration::from_secs(2)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_wait_is_capped_so_a_script_cannot_sit_in_the_queue_forever() {
        let mut s = scene();
        let program = Arc::new(build("wait 99999999").unwrap());
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1))
            .unwrap();
        let (lamp, alice) = (s.lamp, s.alice);
        let mut host = WorldHost::new(&mut s.world, &s.presence);
        host.enter(lamp, alice, alice);

        match vm.run(&mut host) {
            Outcome::Waiting(d) => assert!(d <= Duration::from_secs(86_400), "{d:?}"),
            other => panic!("{other:?}"),
        }
    }

    // ---- Functions ----

    #[test]
    fn the_worlds_functions_do_what_they_say() {
        let mut s = scene();
        let out = run(
            &mut s,
            r#"tell the actor upper("a") & lower("B") & length("abc") & trim("  x  ")"#,
        )
        .unwrap();
        assert_eq!(lines(&out, s.alice), vec!["Ab3x"]);
    }

    #[test]
    fn a_name_can_be_asked_for_directly() {
        let mut s = scene();
        let out = run(&mut s, "tell the actor name(me)").unwrap();
        assert_eq!(lines(&out, s.alice), vec!["Brass Lamp"]);
    }

    #[test]
    fn a_script_can_speak_without_its_name_in_front() {
        // For scenery and effects, where "The candle gutters." reads better
        // than "Candle says, \"The candle gutters.\"".
        let mut s = scene();
        let out = run(&mut s, r#"emit "The candle gutters.""#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["The candle gutters."]);
    }

    #[test]
    fn a_script_can_page_someone_who_is_elsewhere() {
        let mut s = scene();
        let hall = s.world.create(ObjType::Room, "Hall", Dbref::GOD).unwrap();
        s.world.move_to(s.alice, hall).unwrap();

        let out = run(&mut s, r#"page "Alice" "come back""#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["Brass Lamp pages: come back"]);
    }

    #[test]
    fn paging_someone_who_wants_to_be_left_alone_is_refused() {
        let mut s = scene();
        let mut flags = s.world.get(s.alice).unwrap().flags;
        flags.set("HAVEN").unwrap();
        s.world.set_flags(s.alice, flags).unwrap();

        let err = run(&mut s, r#"page "Alice" "hello""#).unwrap_err();
        assert!(err.contains("not accepting pages"), "{err}");
    }

    #[test]
    fn the_text_functions_count_the_way_a_person_would() {
        let mut s = scene();
        let out = run(
            &mut s,
            r#"tell the actor words("one two three") && word(2, "one two three")"#,
        )
        .unwrap();
        // Counting from one, as a person counts words.
        assert_eq!(lines(&out, s.alice), vec!["3 two"]);
    }

    #[test]
    fn asking_for_a_word_that_is_not_there_gives_nothing() {
        let mut s = scene();
        let out = run(&mut s, r#"tell the actor "[" & word(9, "a b") & "]""#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["[]"]);
        let out = run(&mut s, r#"tell the actor "[" & word(0, "a b") & "]""#).unwrap();
        assert_eq!(lines(&out, s.alice), vec!["[]"]);
    }

    #[test]
    fn random_rolls_within_its_range() {
        let mut s = scene();
        for _ in 0..20 {
            let out = run(&mut s, "tell the actor random(6)").unwrap();
            let rolled: i64 = lines(&out, s.alice)[0].parse().unwrap();
            assert!((1..=6).contains(&rolled), "rolled {rolled}");
        }
    }

    #[test]
    fn random_of_nothing_is_refused_rather_than_guessed_at() {
        let mut s = scene();
        assert!(run(&mut s, "tell the actor random(0)").is_err());
    }

    #[test]
    fn a_property_can_be_written_with_put_as_well_as_set() {
        let mut s = scene();
        run(&mut s, r#"put "Newly polished." into the desc of me"#).unwrap();
        assert_eq!(s.world.attr_value(s.lamp, "DESC"), Some("Newly polished."));
    }

    // ---- Reaching outside ----

    #[test]
    fn a_script_may_not_reach_outside_by_default() {
        let mut s = scene();
        let err = run(&mut s, r#"get http "https://example.com/api""#).unwrap_err();
        assert!(err.contains("not allowed to reach example.com"), "{err}");
        // And it says how to be allowed, since the owner has to ask for it.
        assert!(err.contains("@netallow"), "{err}");
    }

    #[test]
    fn a_profile_can_open_the_way_out() {
        let mut s = scene();
        let mut builder = crate::perm::profile::get(&s.world, "builder").unwrap();
        builder.net_hosts = vec!["*.example.com".into()];
        crate::perm::profile::put(&mut s.world, &builder).unwrap();

        // Allowed now, so it gets as far as needing somewhere to send it.
        let err = run(&mut s, r#"get http "https://api.example.com/x""#).unwrap_err();
        assert!(err.contains("no way out"), "{err}");
        // And a host that is not on the list is still refused.
        let err = run(&mut s, r#"get http "https://elsewhere.net/x""#).unwrap_err();
        assert!(err.contains("not allowed to reach"), "{err}");
    }

    #[test]
    fn something_that_is_not_a_web_address_is_refused_before_anything_is_checked() {
        let mut s = scene();
        for bad in [
            "file:///etc/passwd",
            "ftp://example.com",
            "example.com",
            "https://evil.com@trusted.net/",
        ] {
            let err = run(&mut s, &format!(r#"get http "{bad}""#)).unwrap_err();
            assert!(
                err.contains("not a web address"),
                "{bad} gave: {err}"
            );
        }
    }

    #[test]
    fn a_script_that_reaches_outside_is_parked_rather_than_waiting() {
        let mut s = scene();
        let mut builder = crate::perm::profile::get(&s.world, "builder").unwrap();
        builder.net_hosts = vec!["*".into()];
        crate::perm::profile::put(&mut s.world, &builder).unwrap();

        let (mut fetcher, mut requests, _answers) = Fetcher::new();
        let program = std::sync::Arc::new(
            build(r#"get http "https://example.com/api"
say it"#).unwrap(),
        );
        let mut vm =
            Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1)).unwrap();

        let (lamp, alice) = (s.lamp, s.alice);
        let mut host =
            WorldHost::new(&mut s.world, &s.presence).with_fetcher(&mut fetcher);
        host.enter(lamp, alice, alice);

        match vm.run(&mut host) {
            Outcome::Blocked(id) => {
                let sent = requests.try_recv().expect("nothing was sent");
                assert_eq!(sent.id, id);
                assert_eq!(sent.url, "https://example.com/api");
                assert_eq!(sent.method, Method::Get);
            }
            other => panic!("{other:?}"),
        }
        // And nothing was said, because the script has not got that far.
        assert!(host.out.is_empty());
    }

    #[test]
    fn a_socket_is_governed_by_the_same_allowlist_as_a_page() {
        // It is the same question: which machines may this world's scripts
        // talk to. A profile that names a host allows both.
        let mut s = scene();
        let err = run(&mut s, r#"get telnet "example.com:4201" "who""#).unwrap_err();
        assert!(err.contains("not allowed to reach example.com"), "{err}");

        let mut builder = crate::perm::profile::get(&s.world, "builder").unwrap();
        builder.net_hosts = vec!["example.com".into()];
        crate::perm::profile::put(&mut s.world, &builder).unwrap();

        let err = run(&mut s, r#"get telnet "example.com:4201" "who""#).unwrap_err();
        assert!(err.contains("no way out"), "{err}");
    }

    #[test]
    fn something_that_is_not_an_address_is_refused() {
        let mut s = scene();
        for bad in ["https://example.com", "example.com/path", "", "example.com:0"] {
            let err = run(&mut s, &format!(r#"get telnet "{bad}" "hello""#)).unwrap_err();
            assert!(err.contains("not an address"), "{bad} gave: {err}");
        }
    }

    #[test]
    fn a_socket_request_carries_the_host_and_port_and_what_to_say() {
        let mut s = scene();
        let mut builder = crate::perm::profile::get(&s.world, "builder").unwrap();
        builder.net_hosts = vec!["*".into()];
        crate::perm::profile::put(&mut s.world, &builder).unwrap();

        let (mut fetcher, mut requests, _answers) = Fetcher::new();
        let program = std::sync::Arc::new(
            build(r#"get telnet "example.com:4201" "who"
say it"#).unwrap(),
        );
        let mut vm =
            Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1)).unwrap();
        let (lamp, alice) = (s.lamp, s.alice);
        let mut host =
            WorldHost::new(&mut s.world, &s.presence).with_fetcher(&mut fetcher);
        host.enter(lamp, alice, alice);

        assert!(matches!(vm.run(&mut host), Outcome::Blocked(_)));
        let sent = requests.try_recv().expect("nothing was sent");
        assert_eq!(sent.method, Method::Telnet);
        assert_eq!(sent.url, "example.com:4201");
        assert_eq!(sent.body.as_deref(), Some("who"));
    }

    #[test]
    fn a_socket_with_nothing_to_say_still_listens() {
        // Plenty of servers announce themselves the moment you connect.
        let mut s = scene();
        let mut builder = crate::perm::profile::get(&s.world, "builder").unwrap();
        builder.net_hosts = vec!["*".into()];
        crate::perm::profile::put(&mut s.world, &builder).unwrap();

        let (mut fetcher, mut requests, _answers) = Fetcher::new();
        let program =
            std::sync::Arc::new(build(r#"get telnet "example.com:4201""#).unwrap());
        let mut vm =
            Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1)).unwrap();
        let (lamp, alice) = (s.lamp, s.alice);
        let mut host =
            WorldHost::new(&mut s.world, &s.presence).with_fetcher(&mut fetcher);
        host.enter(lamp, alice, alice);

        assert!(matches!(vm.run(&mut host), Outcome::Blocked(_)));
        assert_eq!(requests.try_recv().unwrap().body, None);
    }

    #[test]
    fn god_owned_scripts_may_reach_anywhere() {
        let mut s = scene();
        // Owned by God rather than Alice.
        s.world.set_owner(s.lamp, Dbref::GOD).unwrap();

        let (mut fetcher, mut requests, _answers) = Fetcher::new();
        let program =
            std::sync::Arc::new(build(r#"get http "https://anywhere.example/x""#).unwrap());
        let mut vm =
            Vm::start(program, HandlerKind::On, "", &[], Scheduler::limits_for(1)).unwrap();
        let lamp = s.lamp;
        let mut host =
            WorldHost::new(&mut s.world, &s.presence).with_fetcher(&mut fetcher);
        host.enter(lamp, Dbref::GOD, Dbref::GOD);

        assert!(matches!(vm.run(&mut host), Outcome::Blocked(_)));
        assert!(requests.try_recv().is_ok());
    }

    #[test]
    fn a_script_that_will_not_stop_talking_is_stopped_and_told_why() {
        // The statement budget bounds how fast a script talks, not for how
        // long. Without a total, a loop that says something floods a room for
        // as long as it lives.
        let mut s = scene();
        let mut tally = std::collections::HashMap::new();
        let (lamp, alice) = (s.lamp, s.alice);
        let mut host = WorldHost::new(&mut s.world, &s.presence).with_tally(&mut tally);
        host.enter(lamp, alice, alice);

        for n in 0..MAX_LINES {
            assert!(
                host.perform("say", &[Value::text("x")]).is_ok(),
                "stopped after only {n}"
            );
        }
        let err = host.perform("say", &[Value::text("x")]).unwrap_err();
        assert!(err.contains("shows no sign of stopping"), "{err}");
        // And it says what to look for, rather than only that it stopped.
        assert!(err.contains("repeat"), "{err}");
    }

    #[test]
    fn an_ordinary_amount_of_talking_is_not_disturbed() {
        let mut s = scene();
        let out = run(&mut s, "repeat 20 times\n  say \"hello\"\nend repeat").unwrap();
        assert_eq!(out.lines_for(s.alice).len(), 20);
    }

    #[test]
    fn one_talkative_object_does_not_silence_another() {
        // The count is per object, so a chatty lamp does not spend the world's
        // whole allowance.
        let mut s = scene();
        let mut tally = std::collections::HashMap::new();
        let (lamp, alice) = (s.lamp, s.alice);
        let bell = s.world.create(ObjType::Thing, "Bell", alice).unwrap();

        let mut host = WorldHost::new(&mut s.world, &s.presence).with_tally(&mut tally);
        host.enter(lamp, alice, alice);
        for _ in 0..MAX_LINES {
            let _ = host.perform("say", &[Value::text("x")]);
        }
        assert!(host.perform("say", &[Value::text("x")]).is_err());

        host.enter(bell, alice, alice);
        assert!(host.perform("say", &[Value::text("x")]).is_ok());
    }

    #[test]
    fn an_unknown_verb_says_so_rather_than_doing_nothing() {
        let mut s = scene();
        let err = run(&mut s, "frobnicate the actor").unwrap_err();
        assert!(err.contains("do not know how to"), "{err}");
    }

    // ---- Windows a script opens --------------------------------------------

    #[test]
    fn a_script_can_build_a_window_and_show_it() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Approval Gallery"
            arrange "thumbnails"
            choose "many"
            button "approve" "Approve"
            danger "reject" "Reject"
            show panel to the actor
            "#,
        )
        .unwrap();

        assert_eq!(shown.len(), 1);
        let panel = shown[0].draft.clone().finish("g1");
        assert_eq!(panel.title, "Approval Gallery");
        assert_eq!(panel.layout, Layout::Thumbnails);
        assert_eq!(panel.select, Select::Many);
        assert_eq!(shown[0].viewer, s.alice);
        assert_eq!(shown[0].owner, s.lamp);

        let labels: Vec<&str> = panel.buttons.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["Approve", "Reject", "Cancel"]);
        assert!(panel.buttons[1].danger, "a danger button should say so");
    }

    #[test]
    fn a_script_can_give_its_panel_a_read_out() {
        // The title is what the window is; the read-out is what it says now.
        // The calculator had only the first and was putting a running sum in
        // it, which is a number in the one part of a window nobody reads for
        // one — and the one part that is gone when the window is behind
        // another.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Calculator"
            display "12 + 3"
            add "7" "7"
            show panel to the actor
            "#,
        )
        .unwrap();

        let panel = shown[0].draft.clone().finish("c1");
        assert_eq!(panel.title, "Calculator");
        assert_eq!(panel.display, "12 + 3");
    }

    #[test]
    fn a_read_out_can_be_anything_a_script_can_say() {
        // A number is a number, not a string, and a script that had to turn one
        // into text before it could show it would be a script with a `& ""` in
        // it for no reason anybody could explain.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Score"
            display 42
            show panel to the actor
            "#,
        )
        .unwrap();
        assert_eq!(shown[0].draft.clone().finish("s").display, "42");
    }

    #[test]
    fn a_script_can_put_status_lines_under_its_panel() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Othello"
            add "1" ""
            status "Black: Ada 2" && "·" && "White: Bob 2"
            put "" into nothing
            status nothing
            status "Your turn."
            show panel to the actor
            "#,
        )
        .unwrap();
        let panel = shown[0].draft.clone().finish("o1");
        assert_eq!(panel.title, "Othello");
        assert_eq!(panel.status, ["Black: Ada 2 · White: Bob 2", "Your turn."]);
    }

    #[test]
    fn a_board_can_say_what_its_edges_read() {
        // Letters along the bottom and numbers down the side, the way the
        // script wants them: black's chess board runs the other way.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Chess"
            columns 8
            put "h g f e d c b a" into files
            across files
            down "1 2 3 4 5 6 7 8"
            show panel to the actor
            "#,
        )
        .unwrap();
        let draft = &shown[0].draft;
        assert_eq!(draft.across, ["h", "g", "f", "e", "d", "c", "b", "a"]);
        assert_eq!(draft.down, ["1", "2", "3", "4", "5", "6", "7", "8"]);

        // An edge is a strip the width of a letter or two; a word is refused.
        let refused = run_with_panels(
            &mut s,
            &mut drafts,
            "new panel \"P\"\nacross \"a b column\"",
        )
        .unwrap_err();
        assert!(refused.contains("\"column\""), "{refused}");
    }

    #[test]
    fn a_tally_is_a_piece_a_count_and_a_name_in_the_order_they_are_drawn() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Othello"
            put 12 into black
            tally "black" black "Ada"
            tally "White" (black + 1) (upper("bob"))
            tally "red" "Cy"
            show panel to the actor
            "#,
        )
        .unwrap();
        let tally = &shown[0].draft.tally;
        assert_eq!(tally.len(), 3);
        assert_eq!((tally[0].colour.as_str(), tally[0].count.as_str(), tally[0].label.as_str()), ("black", "12", "Ada"));
        // The colour is one of ours, in our spelling, however it was written.
        assert_eq!((tally[1].colour.as_str(), tally[1].count.as_str(), tally[1].label.as_str()), ("white", "13", "BOB"));
        // Two words is a bare piece and a name: nothing to count.
        assert_eq!((tally[2].colour.as_str(), tally[2].count.as_str(), tally[2].label.as_str()), ("red", "", "Cy"));

        let unnamed = run_with_panels(&mut s, &mut drafts, "new panel \"P\"\ntally \"red\"").unwrap_err();
        assert!(unnamed.contains("whose piece"), "{unnamed}");
        let not_a_colour = run_with_panels(&mut s, &mut drafts, "new panel \"P\"\ntally \"Ada\" 2 \"Ada\"").unwrap_err();
        assert!(not_a_colour.contains("I do not know the colour"), "{not_a_colour}");
    }

    #[test]
    fn a_half_built_panel_survives_between_ticks() {
        // The reason drafts are held outside the host: a script gets a handful
        // of statements a tick, and describing a window takes more than that.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();

        run_with_panels(&mut s, &mut drafts, r#"new panel "Slowly""#).unwrap();
        assert_eq!(drafts.len(), 1, "the draft should have outlived the tick");

        run_with_panels(&mut s, &mut drafts, r#"button "ok" "OK""#).unwrap();
        let shown = run_with_panels(&mut s, &mut drafts, "show panel to the actor").unwrap();

        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].draft.title, "Slowly");
        assert!(drafts.is_empty(), "showing it should clear the draft away");
    }

    #[test]
    fn adding_an_object_takes_its_name_and_its_picture() {
        let mut s = scene();
        let lamp = s.lamp;
        s.world
            .set_attr_internal(lamp, "_PIC_STATE", "approved")
            .unwrap();
        let mut drafts = std::collections::HashMap::new();

        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            &format!(
                r#"
                new panel "Things"
                add #{}
                show panel to the actor
                "#,
                lamp.as_i64()
            ),
        )
        .unwrap();

        let items = &shown[0].draft.items;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Brass Lamp");
        assert_eq!(items[0].key, lamp.to_string());
        // Which picture, not which spelling: an uploaded picture's address
        // carries a version, so that a thumbnail which was the blur a moment
        // ago is fetched again once the picture behind it is approved.
        assert!(
            items[0]
                .image
                .starts_with(&format!("/picture/{}/thumb", lamp.as_i64())),
            "{}",
            items[0].image
        );
    }

    #[test]
    fn a_queue_of_pictures_to_approve_shows_them_to_whoever_may_approve() {
        // The one place a picture nobody has approved is shown unblurred.
        // Without this the approval gallery would be a wall of blurs and there
        // would be no way to approve anything from it.
        let mut s = scene();
        let lamp = s.lamp;
        s.world
            .set_attr_internal(lamp, "_PIC_STATE", "pending")
            .unwrap();
        let mut drafts = std::collections::HashMap::new();

        // Alice is a builder, not a moderator: she gets the ordinary address,
        // and so the blur, even in a panel.
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            &format!("new panel \"Waiting\"\nadd #{}\nshow panel to the actor", lamp.as_i64()),
        )
        .unwrap();
        assert!(
            !shown[0].draft.items[0].image.contains("review"),
            "somebody who cannot approve was offered the unblurred address: {}",
            shown[0].draft.items[0].image
        );

        // God can approve, so the same line in the same script asks for the
        // picture itself.
        s.alice = Dbref::GOD;
        s.presence.connect(Dbref::GOD, "10.0.0.1");
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            &format!("new panel \"Waiting\"\nadd #{}\nshow panel to the actor", lamp.as_i64()),
        )
        .unwrap();
        assert!(
            shown[0].draft.items[0].image.contains("review=1"),
            "the approval queue would be a wall of blurs: {}",
            shown[0].draft.items[0].image
        );
    }

    #[test]
    fn an_approved_picture_needs_no_review_marker() {
        // It is shown to everybody anyway, so asking to review it would be
        // noise on the address and a second copy in every cache.
        let mut s = scene();
        let lamp = s.lamp;
        s.world
            .set_attr_internal(lamp, "_PIC_STATE", "approved")
            .unwrap();
        s.alice = Dbref::GOD;
        s.presence.connect(Dbref::GOD, "10.0.0.1");
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            &format!("new panel \"Things\"\nadd #{}\nshow panel to the actor", lamp.as_i64()),
        )
        .unwrap();
        assert!(!shown[0].draft.items[0].image.contains("review"));
    }

    #[test]
    fn an_object_with_no_picture_gets_no_picture() {
        let mut s = scene();
        let lamp = s.lamp;
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            &format!(
                "new panel \"Things\"\nadd #{}\nshow panel to the actor",
                lamp.as_i64()
            ),
        )
        .unwrap();
        assert!(shown[0].draft.items[0].image.is_empty());
    }

    #[test]
    fn a_panel_can_hold_things_that_are_not_objects_at_all() {
        // The mechanism is general: a script may list whatever it likes.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Colours"
            add "red" "Red" "like a postbox"
            add "blue" "Blue"
            show panel to the actor
            "#,
        )
        .unwrap();

        let items = &shown[0].draft.items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].key, "red");
        assert_eq!(items[0].sub, "like a postbox");
        assert_eq!(items[1].label, "Blue");
    }

    #[test]
    fn a_script_can_say_what_shape_its_panel_is_and_what_colour() {
        // The three things a script may say about how a panel looks, all by
        // name: a shape, a colour behind everything, and a colour for one
        // thing. What any of them look like is the page's business.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "Connect Four"
            shape "round"
            ground "yellow"
            add 1 "O"
            colour "red"
            add 2 "X"
            colour "yellow"
            add 3 ""
            colour 1 "blue"
            show panel to the actor
            "#,
        )
        .unwrap();

        let draft = &shown[0].draft;
        assert_eq!(draft.shape, Shape::Round);
        assert_eq!(draft.ground, "yellow");
        // `colour` with no number paints the thing just added, and with one
        // paints that one — so the first is blue by the time it is shown.
        assert_eq!(draft.items[0].colour, "blue");
        assert_eq!(draft.items[1].colour, "yellow");
        assert_eq!(draft.items[2].colour, "");
    }

    #[test]
    fn a_colour_is_one_of_the_names_and_not_a_piece_of_css() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let refused = run_with_panels(
            &mut s,
            &mut drafts,
            "new panel \"P\"\nadd 1 \"O\"\ncolour \"#bada55; position: fixed\"",
        )
        .unwrap_err();
        assert!(refused.contains("I do not know the colour"), "{refused}");
        // And the refusal says what the names are, because a list of eleven
        // words is more use than being told the one you tried is wrong.
        assert!(refused.contains("yellow"), "{refused}");

        let wrong_shape = run_with_panels(
            &mut s,
            &mut drafts,
            "new panel \"P\"\nshape \"trapezoid\"",
        )
        .unwrap_err();
        assert!(wrong_shape.contains("round"), "{wrong_shape}");
    }

    #[test]
    fn grey_is_spelled_either_way_and_case_is_nobodys_business() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "P"
            ground "GRAY"
            add 1 "x"
            colour "Red"
            show panel to the actor
            "#,
        )
        .unwrap();
        assert_eq!(shown[0].draft.ground, "grey");
        assert_eq!(shown[0].draft.items[0].colour, "red");
    }

    #[test]
    fn colouring_a_square_that_is_not_there_is_quietly_nothing() {
        // Like `highlight`: a script painting a board should not be stopped
        // because one square of it was never added.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            r#"
            new panel "P"
            colour "red"
            add 1 "x"
            colour 99 "blue"
            show panel to the actor
            "#,
        )
        .unwrap();
        assert_eq!(shown[0].draft.items[0].colour, "");
    }

    #[test]
    fn building_on_nothing_says_what_to_do_about_it() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let refused = run_with_panels(&mut s, &mut drafts, r#"button "ok" "OK""#).unwrap_err();
        assert!(refused.contains("new panel"), "{refused}");
    }

    #[test]
    fn a_word_that_is_not_a_layout_is_refused_with_the_ones_that_are() {
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        let refused = run_with_panels(
            &mut s,
            &mut drafts,
            "new panel \"Odd\"\narrange \"sideways\"",
        )
        .unwrap_err();
        assert!(refused.contains("thumbnails"), "{refused}");
    }

    #[test]
    fn starting_again_throws_away_what_was_half_built() {
        // A script that failed partway through would otherwise be stuck for
        // good, unable to begin a second time.
        let mut s = scene();
        let mut drafts = std::collections::HashMap::new();
        run_with_panels(
            &mut s,
            &mut drafts,
            "new panel \"First\"\nadd \"a\" \"A\"",
        )
        .unwrap();
        let shown = run_with_panels(
            &mut s,
            &mut drafts,
            "new panel \"Second\"\nshow panel to the actor",
        )
        .unwrap();
        assert_eq!(shown[0].draft.title, "Second");
        assert!(shown[0].draft.items.is_empty());
    }

    #[test]
    fn a_script_may_not_throw_a_window_at_a_stranger() {
        // Otherwise any object in the world could put windows on any desktop,
        // which is somewhere between a nuisance and an attack.
        let mut s = scene();
        let bystander = s
            .world
            .create(ObjType::Player, "Bystander", Dbref::GOD)
            .unwrap();
        s.world.move_to(bystander, Dbref::LIMBO).unwrap();
        let mut drafts = std::collections::HashMap::new();

        let refused = run_with_panels(
            &mut s,
            &mut drafts,
            &format!(
                "new panel \"Unasked\"\nshow panel to #{}",
                bystander.as_i64()
            ),
        )
        .unwrap_err();
        assert!(refused.contains("may not open a window"), "{refused}");
    }

    #[test]
    fn a_window_can_only_be_shown_to_a_person() {
        let mut s = scene();
        let lamp = s.lamp;
        let mut drafts = std::collections::HashMap::new();
        let refused = run_with_panels(
            &mut s,
            &mut drafts,
            &format!(
                "new panel \"At a lamp\"\nshow panel to #{}",
                lamp.as_i64()
            ),
        )
        .unwrap_err();
        assert!(refused.contains("only a person"), "{refused}");
    }
}
