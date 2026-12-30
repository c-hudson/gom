//! The live board: a canvas in a room that everybody there draws on.
//!
//! A board is any thing whose `VIEW` is `board`. Its drawing is a list of
//! strokes — a colour, a width, and a run of points on a 1000×700 canvas —
//! kept in memory here while the world runs and written to the object's
//! `_BOARD` attribute now and then, never per stroke: an attribute write
//! journals the whole value before and after, and a drawing is the one thing
//! that is appended to many times a minute.
//!
//! What crosses the wire is small. A finished stroke goes to everybody in
//! the room and is kept; a stroke still being drawn goes the same way marked
//! `live`, so the others see the hand move, and is not kept anywhere — the
//! gate does not even keep it for a page that reconnects, since the finished
//! stroke follows and a page that opens the board is given the whole drawing.
//!
//! Who may draw is who is in the room, unless the board's use lock says
//! otherwise, and whoever may draw may also erase the whole drawing — they
//! could paint it out with the eraser anyway. Saving it as the board's
//! picture is for whoever may change the board, who may also erase it from
//! anywhere.
//!
//! A board in the master room is everybody's: it is on every shortcut bar,
//! so it is drawn on from wherever you stand. Nobody stands in the master
//! room, so what is drawn on it goes to the connections that have it open
//! rather than to the room — and not to every connection there is, which
//! would fill the reload history of everyone not looking at it with strokes.
//!
//! Opening a board puts it up for everybody: everybody in its room, or
//! everybody connected for a board on every bar, has its window opened for
//! them, and so does anybody who arrives while it is up. Whoever closes their
//! own window has put it away for themselves and is not shown it again until
//! it is put up afresh. Whoever put it up closing it — or leaving the world —
//! puts it away for everybody. A page that is only asking for the drawing
//! again, after a restart or a walk back into the room, says `ask` rather
//! than `open`, so putting a board back on a screen is never mistaken for
//! somebody opening it.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::Hub;
use crate::db::object::Dbref;
use crate::db::world::World;
use crate::perm::{self, lock};

/// Where a board's drawing is kept between runs.
pub const ATTR: &str = "_BOARD";
pub const WIDTH: i64 = 1000;
pub const HEIGHT: i64 = 700;
/// Colours are chosen by number; this many, and one more for the eraser.
pub const COLOURS: u8 = 8;
pub const ERASER: u8 = COLOURS;
pub const WIDEST: u8 = 24;
/// The most points one stroke holds; the page starts another when it is reached.
pub const MOST_IN_STROKE: usize = 500;
pub const MOST_STROKES: usize = 2000;
/// The most points on a board altogether, which bounds what `_BOARD` can
/// grow to: sixty thousand points is under half a megabyte of JSON.
pub const MOST_POINTS: usize = 60_000;
/// How long a changed board waits before it is written.
pub const FLUSH_SECS: i64 = 10;
/// Who put a board up for everybody, kept so a world that starts again
/// still knows: their dbref, or nothing.
pub const UP_ATTR: &str = "_BOARD_UP";
/// How long a board stays up after whoever put it up has gone from the world
/// entirely. Long enough for a world restart, when every connection comes
/// back one after another, not to look like them leaving.
pub const ORPHANED_SECS: i64 = 30;

/// One stroke: colour, width, and the points, flattened as `x, y, x, y, …`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stroke {
    pub c: u8,
    pub w: u8,
    pub p: Vec<i64>,
    /// Who drew it, so they can take it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Dbref>,
}

/// A board as it is now.
#[derive(Debug, Clone, Default)]
pub struct Board {
    pub strokes: Vec<Stroke>,
    /// Changed since it was last written.
    pub dirty: bool,
    /// When it was last written, in seconds since the epoch.
    pub saved_at: i64,
    /// The connections that have it open, which is who a board everybody
    /// has is drawn to. Never written: a page asks again when a world takes
    /// its connection over.
    pub open: HashSet<u64>,
    /// Put up for everybody, and by whom.
    pub up: Option<Up>,
}

/// A board that somebody has put up for everybody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Up {
    /// Whoever opened it: their closing it puts it away for everybody.
    pub by: Dbref,
    /// Who has closed it since, and is not to have it opened in front of
    /// them again until it is put up afresh.
    pub dismissed: HashSet<Dbref>,
    /// When whoever put it up was first seen to be gone from the world.
    pub orphaned_since: Option<i64>,
}

impl Up {
    fn by(by: Dbref) -> Up {
        Up { by, dismissed: HashSet::new(), orphaned_since: None }
    }
}

impl Board {
    pub fn points(&self) -> usize {
        self.strokes.iter().map(|s| s.p.len() / 2).sum()
    }
}

/// Whether a thing is a board: its `VIEW`, like a jukebox.
pub fn is_board(world: &World, id: Dbref) -> bool {
    world.get(id).is_some_and(|o| o.otype == crate::db::object::ObjType::Thing)
        && world
            .attr_value(id, "VIEW")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("board"))
}

/// A board's drawing as last written, and whether it was up.
pub fn load(world: &World, id: Dbref) -> Board {
    let strokes: Vec<Stroke> = world
        .attr_value(id, ATTR)
        .and_then(|text| serde_json::from_str(text.trim()).ok())
        .unwrap_or_default();
    let up = world
        .attr_value(id, UP_ATTR)
        .and_then(|text| text.trim().trim_start_matches('#').parse::<i64>().ok())
        .map(Dbref::new)
        .filter(|by| world.get(*by).is_some_and(|o| o.otype == crate::db::object::ObjType::Player))
        .map(Up::by);
    Board { strokes, dirty: false, saved_at: crate::mail::now(), open: HashSet::new(), up }
}

/// The boards that were up for everybody when the world last ran, so a
/// world that starts again goes on showing them — and goes on knowing whose
/// closing them puts them away.
pub fn restored(world: &World) -> std::collections::HashMap<Dbref, Board> {
    world
        .iter()
        .filter(|o| o.attr_value(UP_ATTR).is_some_and(|v| !v.trim().is_empty()))
        .map(|o| o.id)
        .filter(|id| is_board(world, *id))
        .map(|id| (id, load(world, id)))
        .filter(|(_, board)| board.up.is_some())
        .collect()
}

/// Whether a board is everybody's: in the master room, or put away in a
/// folder there, which is what every shortcut bar shows.
pub fn is_everywhere(world: &World, id: Dbref) -> bool {
    super::music::room_of(world, id) == Some(Dbref::MASTER)
}

/// A stroke as the page sent it, checked: in range, in bounds, not too
/// long. Points are clamped to the canvas rather than refused, since a hand
/// can run off the edge.
pub fn check(sent: &serde_json::Value) -> Result<Stroke, &'static str> {
    let c = sent["c"].as_u64().ok_or("a stroke needs a colour")?;
    if c > ERASER as u64 {
        return Err("that is not one of the colours");
    }
    let w = sent["w"].as_u64().ok_or("a stroke needs a width")?;
    if w == 0 || w > WIDEST as u64 {
        return Err("that is not a width a stroke can be");
    }
    let points = sent["p"].as_array().ok_or("a stroke needs points")?;
    if points.len() < 2 || points.len() % 2 != 0 {
        return Err("a stroke is pairs of points");
    }
    if points.len() / 2 > MOST_IN_STROKE {
        return Err("that stroke is too long");
    }
    let mut p = Vec::with_capacity(points.len());
    for (i, point) in points.iter().enumerate() {
        let n = point.as_f64().ok_or("a point is a number")?;
        if !n.is_finite() {
            return Err("a point is a number");
        }
        let most = if i % 2 == 0 { WIDTH } else { HEIGHT };
        p.push((n.round() as i64).clamp(0, most));
    }
    Ok(Stroke { c: c as u8, w: w as u8, p, by: None })
}

impl Hub {
    /// The board as it is now, read from the world the first time it is asked for.
    fn board_mut(&mut self, id: Dbref) -> &mut Board {
        if !self.boards.contains_key(&id) {
            let loaded = load(&self.world, id);
            self.boards.insert(id, loaded);
        }
        self.boards.get_mut(&id).expect("just put there")
    }

    /// Whether somebody may draw on a board: standing where it is, or
    /// anywhere at all when it is everybody's, and passing its use lock if
    /// it has one.
    fn may_draw(&self, who: Dbref, id: Dbref) -> bool {
        (is_everywhere(&self.world, id) || super::music::within_reach(&self.world, who, id))
            && lock::passes(&self.world, who, id, lock::LockType::Use)
    }

    fn may_change(&self, who: Dbref, id: Dbref) -> bool {
        perm::can(&self.world, who, id, perm::Access::Write)
    }

    /// Whether somebody may erase the whole drawing: anybody who may draw
    /// on it, and whoever may change the board, from wherever they are.
    fn may_clear(&self, who: Dbref, id: Dbref) -> bool {
        self.may_draw(who, id) || self.may_change(who, id)
    }

    fn board_refuse(&self, session: u64, why: &str) {
        self.send_event(session, serde_json::json!({ "type": "error", "text": why }));
    }

    /// Tell everybody looking at a board what was done to it: the room it
    /// stands in, or, for a board everybody has, whoever has it open and
    /// may still see it.
    fn send_board_event(&self, id: Dbref, room: Dbref, event: &serde_json::Value) {
        if !is_everywhere(&self.world, id) {
            self.send_room_event(room, event);
            return;
        }
        let Some(board) = self.boards.get(&id) else {
            return;
        };
        for session in &board.open {
            if let Some(super::Stage::Playing { who }) = self.stages.get(session)
                && perm::can(&self.world, *who, id, perm::Access::Read)
            {
                self.send_event(*session, event.clone());
            }
        }
    }

    /// A connection has gone, and with it any board it had open. A board
    /// put up by whoever it belonged to goes away for everybody once none of
    /// their connections has it open: leaving the world is closing it.
    pub(super) fn boards_forget(&mut self, session: u64, who: Option<Dbref>) {
        let mut away = Vec::new();
        for (id, board) in self.boards.iter_mut() {
            if !board.open.remove(&session) {
                continue;
            }
            let Some(who) = who else { continue };
            if board.up.as_ref().is_some_and(|up| up.by == who)
                && !self.presence.sessions_for(who).iter().any(|s| s.id != session && board.open.contains(&s.id))
            {
                away.push(*id);
            }
        }
        for id in away {
            self.put_board_away(id, None);
        }
    }

    /// A page drawn again from nothing: it has no windows, whatever this end
    /// thought, so it is taken off every board quietly — without that being
    /// anybody closing anything — and told again about whatever is up.
    pub(super) fn boards_redrawn(&mut self, session: u64) {
        for board in self.boards.values_mut() {
            board.open.remove(&session);
        }
    }

    /// The connections of everybody a board is put up for: everybody in its
    /// room, or everybody connected for one on every bar, who may see it. A
    /// page only: a terminal has no window to open.
    fn board_audience(&self, id: Dbref) -> Vec<u64> {
        let people = if is_everywhere(&self.world, id) {
            self.presence.connected()
        } else {
            match super::music::room_of(&self.world, id) {
                Some(room) => self.here_and_within(room),
                None => Vec::new(),
            }
        };
        people
            .into_iter()
            .filter(|who| perm::can(&self.world, *who, id, perm::Access::Read))
            .flat_map(|who| self.presence.sessions_for(who).iter().map(|s| s.id).collect::<Vec<_>>())
            .filter(|session| self.browsers.contains(session))
            .collect()
    }

    /// Somebody opened a board's window themselves. Up already, it is simply
    /// theirs to look at again; otherwise it goes up for everybody, if they
    /// are where it is.
    fn board_opened(&mut self, who: Dbref, id: Dbref) {
        if let Some(up) = self.board_mut(id).up.as_mut() {
            up.dismissed.remove(&who);
            return;
        }
        // A board in another room, looked at through a window left open,
        // is not somebody else's to have put in front of them.
        if !is_everywhere(&self.world, id) && !super::music::within_reach(&self.world, who, id) {
            return;
        }
        self.board_mut(id).up = Some(Up::by(who));
        let _ = self.world.set_attr_internal(id, UP_ATTR, who.as_i64().to_string());
        let show = serde_json::json!({ "type": "board", "dbref": id.as_i64(), "show": true });
        let open = self.boards.get(&id).map(|b| b.open.clone()).unwrap_or_default();
        for session in self.board_audience(id) {
            if !open.contains(&session) {
                self.send_event(session, show.clone());
            }
        }
    }

    /// Take a board down for everybody: every window on it is closed, and
    /// every window about to be. `except` is the window that closed it, which
    /// has gone already.
    fn put_board_away(&mut self, id: Dbref, except: Option<u64>) {
        let Some(board) = self.boards.get_mut(&id) else { return };
        if board.up.take().is_none() {
            return;
        }
        let mut told: HashSet<u64> = board.open.clone();
        if self.world.exists(id) {
            let _ = self.world.set_attr_internal(id, UP_ATTR, "");
        }
        // Everybody it was put up for as well as everybody with it open: a
        // page that was told to open it a moment ago may not have yet.
        told.extend(self.board_audience(id));
        if let Some(except) = except {
            told.remove(&except);
        }
        let hide = serde_json::json!({ "type": "board", "dbref": id.as_i64(), "hide": true });
        for session in told {
            self.send_event(session, hide.clone());
        }
    }

    /// Tell somebody's pages about every board that is up where they now
    /// are: arriving, connecting, coming back after a restart and a page
    /// drawn again from nothing are all the same thing. Somebody who has
    /// closed it is left alone.
    pub(super) fn tell_boards_here(&mut self, who: Dbref) {
        let sessions: Vec<u64> = self
            .presence
            .sessions_for(who)
            .iter()
            .map(|s| s.id)
            .filter(|s| self.browsers.contains(s))
            .collect();
        if sessions.is_empty() {
            return;
        }
        let here = super::music::room_of(&self.world, who);
        for (id, board) in &self.boards {
            let Some(up) = board.up.as_ref() else { continue };
            if up.dismissed.contains(&who) || !is_board(&self.world, *id) {
                continue;
            }
            let reaches = is_everywhere(&self.world, *id)
                || (here.is_some() && super::music::room_of(&self.world, *id) == here);
            if !reaches || !perm::can(&self.world, who, *id, perm::Access::Read) {
                continue;
            }
            let show = serde_json::json!({ "type": "board", "dbref": id.as_i64(), "show": true });
            for session in &sessions {
                if !board.open.contains(session) {
                    self.send_event(*session, show.clone());
                }
            }
        }
    }

    /// Boards up for somebody who is no longer in the world, or that are no
    /// longer boards, are taken down. A grace for the first, so a restart's
    /// connections coming back one by one is not mistaken for leaving.
    pub(super) fn sweep_boards(&mut self) {
        let now = crate::mail::now();
        let mut away = Vec::new();
        for (id, board) in self.boards.iter_mut() {
            let Some(up) = board.up.as_mut() else { continue };
            if !is_board(&self.world, *id) {
                away.push(*id);
                continue;
            }
            if !self.presence.sessions_for(up.by).is_empty() {
                up.orphaned_since = None;
                continue;
            }
            match up.orphaned_since {
                None => up.orphaned_since = Some(now),
                Some(since) if now - since >= ORPHANED_SECS => away.push(*id),
                Some(_) => {}
            }
        }
        for id in away {
            self.put_board_away(id, None);
        }
    }

    /// Something done in a board window.
    pub(super) fn board_action(
        &mut self,
        session: u64,
        who: Dbref,
        id: Dbref,
        action: &str,
        stroke: &serde_json::Value,
    ) {
        if !is_board(&self.world, id) || !perm::can(&self.world, who, id, perm::Access::Read) {
            self.board_refuse(session, "That is not a board you can see.");
            return;
        }
        let Some(room) = super::music::room_of(&self.world, id) else {
            self.board_refuse(session, "That board is nowhere.");
            return;
        };
        match action {
            // `open` is somebody opening it; `ask` is a page putting back a
            // window it already had, which never puts it up for anybody.
            "open" | "ask" => {
                self.board_mut(id).open.insert(session);
                let event = self.board_event(who, id, room);
                self.send_event(session, event);
                if action == "open" {
                    self.board_opened(who, id);
                }
            }
            "close" => {
                let Some(board) = self.boards.get_mut(&id) else { return };
                board.open.remove(&session);
                let ends = match board.up.as_mut() {
                    Some(up) if up.by == who => true,
                    Some(up) => {
                        up.dismissed.insert(who);
                        false
                    }
                    None => false,
                };
                if ends {
                    self.put_board_away(id, Some(session));
                }
            }
            "stroke" | "partial" => {
                if !self.may_draw(who, id) {
                    self.board_refuse(session, "You cannot draw on that from here.");
                    return;
                }
                let mut drawn = match check(stroke) {
                    Ok(drawn) => drawn,
                    Err(why) => {
                        self.board_refuse(session, &format!("That stroke was not taken: {why}."));
                        return;
                    }
                };
                drawn.by = Some(who);
                if action == "partial" {
                    // Seen, not kept: the finished stroke follows.
                    self.send_board_event(
                        id,
                        room,
                        &serde_json::json!({
                            "type": "board", "dbref": id.as_i64(), "live": true,
                            "by": who.as_i64(), "stroke": drawn,
                        }),
                    );
                    return;
                }
                let board = self.board_mut(id);
                if board.strokes.len() >= MOST_STROKES || board.points() + drawn.p.len() / 2 > MOST_POINTS {
                    self.board_refuse(session, "The board is full. Take some strokes back, or clear it.");
                    return;
                }
                board.strokes.push(drawn.clone());
                board.dirty = true;
                self.send_board_event(
                    id,
                    room,
                    &serde_json::json!({
                        "type": "board", "dbref": id.as_i64(), "by": who.as_i64(), "stroke": drawn,
                    }),
                );
            }
            "undo" => {
                if !self.may_draw(who, id) {
                    self.board_refuse(session, "You cannot draw on that from here.");
                    return;
                }
                let board = self.board_mut(id);
                let Some(at) = board.strokes.iter().rposition(|s| s.by == Some(who)) else {
                    return;
                };
                board.strokes.remove(at);
                board.dirty = true;
                self.send_board_event(
                    id,
                    room,
                    &serde_json::json!({ "type": "board", "dbref": id.as_i64(), "remove": at }),
                );
            }
            "clear" => {
                if !self.may_clear(who, id) {
                    self.board_refuse(session, "You cannot erase that from here.");
                    return;
                }
                let board = self.board_mut(id);
                board.strokes.clear();
                board.dirty = true;
                board.saved_at = 0;
                self.flush_boards(true);
                self.send_board_event(
                    id,
                    room,
                    &serde_json::json!({ "type": "board", "dbref": id.as_i64(), "clear": true }),
                );
            }
            _ => self.board_refuse(session, "That is not something a board does."),
        }
    }

    /// The whole drawing, and what this person may do to it.
    fn board_event(&mut self, who: Dbref, id: Dbref, room: Dbref) -> serde_json::Value {
        let may_draw = self.may_draw(who, id);
        let may_clear = self.may_clear(who, id);
        let may_save = self.may_change(who, id);
        let everywhere = is_everywhere(&self.world, id);
        let board = self.board_mut(id);
        serde_json::json!({
            "type": "board",
            "dbref": id.as_i64(),
            "room": room.as_i64(),
            // So the page does not take a step out of a room for a step away
            // from a board that is on every bar.
            "everywhere": everywhere,
            "strokes": board.strokes,
            "may_draw": may_draw,
            "may_clear": may_clear,
            "may_save": may_save,
            "width": WIDTH,
            "height": HEIGHT,
        })
    }

    /// Write changed boards to the world: the ones that have waited long
    /// enough, or all of them when `force` — before the journal is flushed,
    /// and when a board is cleared.
    pub(super) fn flush_boards(&mut self, force: bool) {
        let now = crate::mail::now();
        let gone: Vec<Dbref> = self.boards.keys().copied().filter(|id| !self.world.exists(*id)).collect();
        for id in gone {
            self.boards.remove(&id);
        }
        let due: Vec<Dbref> = self
            .boards
            .iter()
            .filter(|(_, b)| b.dirty && (force || now - b.saved_at >= FLUSH_SECS))
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let text = {
                let board = &self.boards[&id];
                if board.strokes.is_empty() {
                    String::new()
                } else {
                    serde_json::to_string(&board.strokes).unwrap_or_default()
                }
            };
            if self.world.set_attr_internal(id, ATTR, text).is_ok()
                && let Some(board) = self.boards.get_mut(&id)
            {
                board.dirty = false;
                board.saved_at = now;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stroke_is_checked_and_clamped() {
        let good = check(&serde_json::json!({ "c": 2, "w": 5, "p": [1, 2, 1200.4, -3] })).unwrap();
        assert_eq!((good.c, good.w), (2, 5));
        assert_eq!(good.p, [1, 2, 1000, 0], "points off the canvas are brought back");
        assert_eq!(good.by, None);
        for (bad, why) in [
            (serde_json::json!({ "w": 5, "p": [1, 2] }), "colour"),
            (serde_json::json!({ "c": 9, "w": 5, "p": [1, 2] }), "colours"),
            (serde_json::json!({ "c": 1, "w": 0, "p": [1, 2] }), "width"),
            (serde_json::json!({ "c": 1, "w": 25, "p": [1, 2] }), "width"),
            (serde_json::json!({ "c": 1, "w": 5, "p": [1] }), "pairs"),
            (serde_json::json!({ "c": 1, "w": 5, "p": [1, "x"] }), "number"),
            (serde_json::json!({ "c": 1, "w": 5, "p": vec![0; 1002] }), "too long"),
        ] {
            let err = check(&bad).unwrap_err();
            assert!(err.contains(why), "{bad}: {err}");
        }
        let eraser = check(&serde_json::json!({ "c": ERASER, "w": 24, "p": vec![3; 1000] })).unwrap();
        assert_eq!(eraser.p.len(), 1000);
    }
}
