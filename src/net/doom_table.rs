//! Who is playing Doom where: the world's half.
//!
//! The game itself runs in the gate ([`crate::net::doom`]); this decides who
//! is in it. A room has at most one game. The four seats are Doom's four
//! players, and everybody else standing in the room with a page open is
//! watching one of them — which is what "everybody in the room can see it"
//! comes to, since a room is somewhere people stand together.
//!
//! What is held here is only what people *chose*: who took which seat, whose
//! eyes each watcher picked, who shut the window. Who is actually in the room
//! is worked out again after every command, from where people are standing,
//! so walking out, being teleported, disconnecting or being `@boot`ed all take
//! somebody out of the game without any of them having to know it exists.

use std::collections::{HashMap, HashSet};

use crate::db::object::Dbref;
use crate::ipc::protocol::{DoomTable, ToGate};
use crate::net::doom::SLOTS;

use super::Hub;
use tokio::sync::mpsc;

/// What an object has to say about itself to be a Doom.
pub const VIEW: &str = "doom";

/// The colours Doom gives its four players, which is how they know each other.
const COLOURS: [&str; SLOTS] = ["green", "indigo", "brown", "red"];

/// One room's game.
#[derive(Debug, Clone)]
pub struct Game {
    /// The Doom that was double-clicked to start it.
    thing: Dbref,
    deathmatch: bool,
    seats: [Option<Dbref>; SLOTS],
    /// Whose eyes each watcher chose. Anybody not in here watches the first
    /// seat taken.
    watching: HashMap<Dbref, u8>,
    /// People who shut the window. Sent no pictures until they open it again.
    closed: HashSet<Dbref>,
    /// What the gate was last told, so it is told only when something changes.
    told: Option<DoomTable>,
}

/// What a page asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Start { deathmatch: bool },
    Join,
    Leave,
    Watch { seat: u8 },
    Close,
}

impl Act {
    pub fn parse(act: &str, deathmatch: bool, seat: Option<u8>) -> Option<Act> {
        match act {
            "start" => Some(Act::Start { deathmatch }),
            "join" => Some(Act::Join),
            "leave" => Some(Act::Leave),
            "watch" => seat.map(|seat| Act::Watch { seat }),
            "close" => Some(Act::Close),
            _ => None,
        }
    }
}

/// Whether an object is a Doom. Its `VIEW`, like the Media Player: set it on
/// anything and that is a Doom too.
pub fn is_doom(world: &crate::db::world::World, id: Dbref) -> bool {
    world
        .attr_value(id, "VIEW")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case(VIEW))
}

fn error(text: &str) -> Option<serde_json::Value> {
    Some(serde_json::json!({ "type": "error", "text": text }))
}

impl Hub {
    /// Say where the game data is. With none there, starting a game is
    /// refused with a sentence rather than failing somewhere out of sight.
    pub fn plays_doom(&mut self, wad: std::path::PathBuf, program: Option<std::path::PathBuf>) {
        self.doom_wad = Some(wad);
        self.doom_program = program;
    }

    /// Where to send a request for Freedoom when it is not here. Without one,
    /// a missing file is only reported.
    pub fn attach_doom_fetcher(&mut self, fetch: mpsc::UnboundedSender<std::path::PathBuf>) {
        self.doom_fetch = Some(fetch);
    }

    /// Somebody wanted to play and there is no game data. Freedoom is fetched,
    /// once however many ask, when the file wanted is Freedoom; anything else
    /// somebody named themselves is theirs to put there.
    fn doom_data_missing(&mut self, who: Dbref) -> Option<serde_json::Value> {
        let wad = self.doom_wad.clone()?;
        let freedoom = wad.file_name().is_some_and(|name| name == "freedoom2.wad");
        let Some(fetch) = self.doom_fetch.as_ref().filter(|_| freedoom) else {
            return error(
                "Doom's game data is not on this server. [doom] wad in gom.toml \
                 says where it should be.",
            );
        };
        if !self.doom_fetching {
            if fetch.send(wad).is_err() {
                return error("Doom's game data is not on this server, and cannot be fetched.");
            }
            self.doom_fetching = true;
        }
        if !self.doom_waiting.contains(&who) {
            self.doom_waiting.push(who);
        }
        error(
            "Doom's game data is being fetched — Freedoom, 28 MB, the first time \
             anybody plays here. You will be told when it is ready.",
        )
    }

    /// The fetch has finished, one way or the other. Everybody who asked is told.
    pub fn doom_data_arrived(&mut self, outcome: Result<(), String>) {
        self.doom_fetching = false;
        let said = match &outcome {
            Ok(()) => "Doom is ready. Double-click it and start a game.".to_string(),
            Err(why) => format!("Doom's game data could not be fetched: {why}"),
        };
        match &outcome {
            Ok(()) => tracing::info!("Freedoom fetched"),
            Err(why) => tracing::warn!(error = %why, "Freedoom could not be fetched"),
        }
        for who in std::mem::take(&mut self.doom_waiting) {
            self.send_text(who, &said);
        }
    }

    /// A Doom double-clicked: the window, showing whatever is going on.
    pub fn doom_opened(&mut self, who: Dbref, thing: Dbref) -> Option<serde_json::Value> {
        let room = crate::net::music::room_of(&self.world, who)?;
        if crate::net::music::room_of(&self.world, thing) != Some(room) {
            return error("You have to be in the room with it.");
        }
        if let Some(game) = self.doom.get_mut(&room) {
            game.closed.remove(&who);
        }
        self.keep_doom();
        // Marked as asked for, so the page opens the window even when there
        // is no game yet — a game ending is also "not running", and that one
        // should not open anything.
        let mut event = self.doom_event(room, who, thing);
        event["opened"] = serde_json::json!(true);
        Some(event)
    }

    /// Something pressed in the window.
    pub fn doom_act(&mut self, who: Dbref, thing: Dbref, act: Act) -> Option<serde_json::Value> {
        let room = crate::net::music::room_of(&self.world, who)?;
        if !is_doom(&self.world, thing) || crate::net::music::room_of(&self.world, thing) != Some(room) {
            return error("You have to be in the room with it.");
        }
        let name = self.world.get(who).map_or_else(|| "Someone".to_string(), |o| o.name.clone());
        match act {
            Act::Start { deathmatch } => {
                if self.doom.contains_key(&room) {
                    return self.doom_act(who, thing, Act::Join);
                }
                if self.doom_program.as_ref().is_some_and(|p| !p.exists()) {
                    return error(
                        "Doom is not installed on this server: gom-doom has to be \
                         beside gom.",
                    );
                }
                if !self.doom_wad.as_ref().is_some_and(|w| w.exists()) {
                    return self.doom_data_missing(who);
                }
                let mut seats = [None; SLOTS];
                seats[0] = Some(who);
                self.doom.insert(
                    room,
                    Game {
                        thing,
                        deathmatch,
                        seats,
                        watching: HashMap::new(),
                        closed: HashSet::new(),
                        told: None,
                    },
                );
                let kind = if deathmatch { "deathmatch" } else { "co-operative" };
                self.say_to_room(
                    room,
                    &format!(
                        "{name} starts a {kind} game of Doom. Open the desktop and \
                         double-click Doom to join in or watch."
                    ),
                );
            }
            Act::Join => {
                let Some(game) = self.doom.get_mut(&room) else {
                    return self.doom_act(who, thing, Act::Start { deathmatch: false });
                };
                if game.seats.contains(&Some(who)) {
                    return None;
                }
                let Some(seat) = game.seats.iter().position(Option::is_none) else {
                    return error("All four seats are taken. You can still watch.");
                };
                game.seats[seat] = Some(who);
                game.closed.remove(&who);
                self.say_to_room(
                    room,
                    &format!("{name} joins the game of Doom, playing {}.", COLOURS[seat]),
                );
            }
            Act::Leave | Act::Close => {
                let game = self.doom.get_mut(&room)?;
                let seat = game.seats.iter().position(|s| *s == Some(who));
                if let Some(seat) = seat {
                    game.seats[seat] = None;
                }
                if act == Act::Close {
                    game.closed.insert(who);
                }
                if seat.is_some() {
                    self.say_to_room(room, &format!("{name} leaves the game of Doom."));
                }
            }
            Act::Watch { seat } => {
                let game = self.doom.get_mut(&room)?;
                if (seat as usize) < SLOTS && game.seats[seat as usize].is_some() {
                    game.watching.insert(who, seat);
                    game.closed.remove(&who);
                }
            }
        }
        self.keep_doom();
        None
    }

    /// Make every game match who is actually there, and tell the gate and the
    /// room about anything that changed.
    ///
    /// Run after everything that could move somebody, which is why it is
    /// called from `push_views`.
    pub(super) fn keep_doom(&mut self) {
        if self.doom.is_empty() {
            return;
        }
        let rooms: Vec<Dbref> = self.doom.keys().copied().collect();
        for room in rooms {
            let here: Vec<Dbref> = self.here_and_within(room);
            let Some(mut game) = self.doom.remove(&room) else { continue };

            // Anybody gone is out of their seat, and forgets what they chose.
            let mut gone = Vec::new();
            for seat in game.seats.iter_mut() {
                if let Some(who) = *seat
                    && !here.contains(&who)
                {
                    *seat = None;
                    gone.push(who);
                }
            }
            game.watching.retain(|who, _| here.contains(who));
            game.closed.retain(|who| here.contains(who));
            for who in gone {
                let name = self.world.get(who).map_or_else(|| "Someone".to_string(), |o| o.name.clone());
                self.say_to_room(room, &format!("{name} leaves the game of Doom."));
            }

            let first = game.seats.iter().position(Option::is_some);
            let table = DoomTable {
                room,
                deathmatch: game.deathmatch,
                players: game.seats,
                watchers: match first {
                    None => Vec::new(),
                    Some(first) => here
                        .iter()
                        .filter(|who| !game.seats.contains(&Some(**who)))
                        .filter(|who| !game.closed.contains(*who))
                        .filter(|who| self.has_a_page(**who))
                        .map(|who| {
                            let chosen = game
                                .watching
                                .get(who)
                                .copied()
                                .filter(|s| game.seats[*s as usize].is_some());
                            (*who, chosen.unwrap_or(first as u8))
                        })
                        .collect(),
                },
            };
            if game.told.as_ref() != Some(&table) {
                self.to_gate(ToGate::Doom(table.clone()));
                game.told = Some(table);
                let thing = game.thing;
                let over = first.is_none();
                if over {
                    self.say_to_room(room, "The game of Doom is over.");
                } else {
                    self.doom.insert(room, game);
                }
                // Everybody in the room is told, each in their own terms: a
                // page opens the window for a game that has just begun, and
                // shuts it for one that is over.
                for who in here {
                    let event = self.doom_event(room, who, thing);
                    for session in self.presence.sessions_for(who).to_vec() {
                        if self.browsers.contains(&session.id) {
                            self.send_event(session.id, event.clone());
                        }
                    }
                }
                continue;
            }
            self.doom.insert(room, game);
        }
    }

    /// The window's contents, as one person sees them.
    fn doom_event(&self, room: Dbref, who: Dbref, thing: Dbref) -> serde_json::Value {
        let name_of = |id: Option<Dbref>| {
            id.and_then(|id| self.world.get(id).map(|o| o.name.clone()))
        };
        let Some(game) = self.doom.get(&room) else {
            return serde_json::json!({
                "type": "doom",
                "dbref": thing.as_i64(),
                "running": false,
            });
        };
        let seat = game.seats.iter().position(|s| *s == Some(who));
        let watching = game
            .told
            .as_ref()
            .and_then(|t| t.watchers.iter().find(|(w, _)| *w == who).map(|(_, s)| *s));
        serde_json::json!({
            "type": "doom",
            "dbref": game.thing.as_i64(),
            "running": true,
            "deathmatch": game.deathmatch,
            "players": game.seats.iter().map(|s| name_of(*s)).collect::<Vec<_>>(),
            "colours": COLOURS,
            "seat": seat,
            "watching": watching,
            "closed": game.closed.contains(&who),
        })
    }

    /// Whether somebody has a page open anywhere. A terminal cannot show a
    /// picture, so nobody is sent pictures on its account.
    fn has_a_page(&self, who: Dbref) -> bool {
        self.presence
            .sessions_for(who)
            .iter()
            .any(|s| self.browsers.contains(&s.id))
    }

    /// One line to everybody in a room, page or terminal.
    fn say_to_room(&self, room: Dbref, text: &str) {
        for who in self.here_and_within(room) {
            self.send_text(who, text);
        }
    }
}
