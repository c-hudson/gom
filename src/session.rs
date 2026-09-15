//! Who is connected, and how long they have been quiet.
//!
//! Deliberately **not** in the database. Connection state changes on every
//! keystroke, and phase 4 writes a journal record for every database change —
//! persisting idle time would bury the change log in noise for something that
//! is meaningless the moment the server restarts.
//!
//! A player may hold several sessions at once: the same character logged in
//! from a telnet client and a browser is one player with two connections, and
//! output addressed to them reaches both.

use std::collections::HashMap;

use time::{Duration, OffsetDateTime};

use crate::db::object::Dbref;

/// One connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Distinguishes this connection from the same player's others.
    pub id: u64,
    pub connected_at: OffsetDateTime,
    pub last_active: OffsetDateTime,
    /// Where they connected from. Copied to `_LAST_HOST` on connect.
    pub host: String,
    /// How many commands have come in on this connection, which is the `Cmds`
    /// column of a wizard's `who`.
    pub commands: u64,
}

/// Every live connection, by player.
#[derive(Debug, Default)]
pub struct Presence {
    sessions: HashMap<Dbref, Vec<Session>>,
    next_id: u64,
    /// The most connections that have ever been open at once, which is the
    /// `record` `who` reports. Like the rest of this, it is not in the
    /// database: it is the record since the server started.
    record: usize,
}

impl Presence {
    pub fn new() -> Self {
        Presence::default()
    }

    /// Record a connection whose id was decided elsewhere.
    ///
    /// Session ids are the gate's to hand out: it accepts the socket, and it
    /// keeps the socket across a restart, so it is the only half that can name
    /// a connection consistently for the connection's whole life. `next_id` is
    /// kept above whatever arrives so that an id minted here later cannot
    /// collide with one already in use.
    pub fn connect_with_id(&mut self, who: Dbref, host: impl Into<String>, id: u64) {
        self.next_id = self.next_id.max(id);
        let at = OffsetDateTime::now_utc();
        self.sessions.entry(who).or_default().push(Session {
            id,
            connected_at: at,
            last_active: at,
            host: host.into(),
            commands: 0,
        });
        self.note_record();
    }

    /// Record a new connection, returning its id.
    pub fn connect(&mut self, who: Dbref, host: impl Into<String>) -> u64 {
        self.connect_at(who, host, OffsetDateTime::now_utc())
    }

    /// As [`Presence::connect`], with an explicit time. For tests, and for
    /// replaying a session whose start is already known.
    pub fn connect_at(&mut self, who: Dbref, host: impl Into<String>, at: OffsetDateTime) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.sessions.entry(who).or_default().push(Session {
            id,
            connected_at: at,
            last_active: at,
            host: host.into(),
            commands: 0,
        });
        self.note_record();
        id
    }

    /// Drop one connection. The player stays online if they have others.
    pub fn disconnect(&mut self, who: Dbref, id: u64) {
        if let Some(list) = self.sessions.get_mut(&who) {
            list.retain(|s| s.id != id);
            if list.is_empty() {
                self.sessions.remove(&who);
            }
        }
    }

    /// Drop every connection a player has. Consumed by `@boot` in step 8.2.
    #[allow(dead_code)]
    pub fn disconnect_all(&mut self, who: Dbref) {
        self.sessions.remove(&who);
    }

    /// Note that a player just did something.
    pub fn touch(&mut self, who: Dbref) {
        self.touch_at(who, OffsetDateTime::now_utc());
    }

    pub fn touch_at(&mut self, who: Dbref, at: OffsetDateTime) {
        if let Some(list) = self.sessions.get_mut(&who) {
            for s in list {
                s.last_active = at;
            }
        }
    }

    /// Note that a player did something *on one connection*.
    ///
    /// Which is what `who` has always claimed to show: somebody typing at a
    /// terminal is not made un-idle in the browser they left open yesterday.
    /// A command with no connection behind it — a script's, or the page
    /// acting on somebody's behalf — touches all of them, because there is no
    /// one window it belongs to.
    pub fn touch_session(&mut self, who: Dbref, id: u64) {
        self.touch_session_at(who, id, OffsetDateTime::now_utc());
    }

    pub fn touch_session_at(&mut self, who: Dbref, id: u64, at: OffsetDateTime) {
        if let Some(session) = self
            .sessions
            .get_mut(&who)
            .and_then(|list| list.iter_mut().find(|s| s.id == id))
        {
            session.last_active = at;
            session.commands += 1;
        } else {
            // A connection the gate has not told us about, or a command from
            // nowhere. Better the whole player than nobody.
            self.touch_at(who, at);
        }
    }

    pub fn is_connected(&self, who: Dbref) -> bool {
        self.sessions.contains_key(&who)
    }

    /// How many connections a player is holding.
    #[allow(dead_code)]
    pub fn connection_count(&self, who: Dbref) -> usize {
        self.sessions.get(&who).map_or(0, Vec::len)
    }

    /// Everyone connected, in dbref order so listings are stable.
    pub fn connected(&self) -> Vec<Dbref> {
        let mut who: Vec<Dbref> = self.sessions.keys().copied().collect();
        who.sort();
        who
    }

    #[allow(dead_code)]
    pub fn count(&self) -> usize {
        self.sessions.len()
    }

    /// Every live connection, counted the way `who`'s last line counts them:
    /// one per connection, so a character holding a terminal and a browser is
    /// two.
    pub fn live_connections(&self) -> usize {
        self.sessions.values().map(Vec::len).sum()
    }

    /// The most connections ever open at once since the server started.
    pub fn record(&self) -> usize {
        self.record
    }

    /// Called after every connection is added, because a record is only ever
    /// broken by somebody arriving.
    fn note_record(&mut self) {
        self.record = self.record.max(self.live_connections());
    }

    pub fn sessions_for(&self, who: Dbref) -> &[Session] {
        self.sessions.get(&who).map_or(&[], Vec::as_slice)
    }

    /// How long since a player last did anything, taken from their *least*
    /// idle connection — someone typing in a browser is not idle merely
    /// because a forgotten telnet window is.
    /// How long one connection has been open, and how long it has been quiet.
    ///
    /// Per connection rather than per player, because `who` lists connections:
    /// somebody who left a browser open all day and has just opened a terminal
    /// is not idle, and the aggregate would say they were not — hiding the
    /// browser that is.
    pub fn session_times(&self, session: &Session) -> (Duration, Duration) {
        self.session_times_at(session, OffsetDateTime::now_utc())
    }

    pub fn session_times_at(&self, session: &Session, now: OffsetDateTime) -> (Duration, Duration) {
        (now - session.connected_at, now - session.last_active)
    }

    pub fn idle(&self, who: Dbref) -> Option<Duration> {
        self.idle_at(who, OffsetDateTime::now_utc())
    }

    pub fn idle_at(&self, who: Dbref, now: OffsetDateTime) -> Option<Duration> {
        self.sessions
            .get(&who)?
            .iter()
            .map(|s| now - s.last_active)
            .min()
    }

    /// Everyone in `candidates` who is connected, least idle first.
    ///
    /// This is the ordering the crowded-room icon uses to decide who keeps
    /// their own icon and who is folded into the crowd. Consumed by step 7.5.
    #[allow(dead_code)]
    pub fn by_idleness(&self, candidates: &[Dbref]) -> Vec<Dbref> {
        self.by_idleness_at(candidates, OffsetDateTime::now_utc())
    }

    #[allow(dead_code)]
    pub fn by_idleness_at(&self, candidates: &[Dbref], now: OffsetDateTime) -> Vec<Dbref> {
        let mut live: Vec<(Duration, Dbref)> = candidates
            .iter()
            .filter_map(|c| Some((self.idle_at(*c, now)?, *c)))
            .collect();
        // Ties broken by dbref so the order never flickers between renders.
        live.sort_by_key(|(idle, who)| (*idle, *who));
        live.into_iter().map(|(_, who)| who).collect()
    }
}

/// Render a duration the way the desktop's idle badge shows it: `3d`, `4:05`,
/// `42s`. Not what `who` prints — that column is TinyMUSH's to the character,
/// which is what [`on_for`] and [`idle_for`] are for.
pub fn brief_duration(d: Duration) -> String {
    let secs = d.whole_seconds().max(0);
    if secs >= 86_400 {
        format!("{}d", secs / 86_400)
    } else if secs >= 60 {
        format!("{}:{:02}", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// How long a connection has been open, in TinyMUSH's `On For` column.
///
/// `time_format_1`: hours and minutes, zero-padded, and the days in front of
/// them only once there are any — `00:04`, `13:05`, `3d 04:11`.
pub fn on_for(d: Duration) -> String {
    let secs = d.whole_seconds().max(0);
    let (days, hours, mins) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60);
    if days > 0 {
        format!("{days}d {hours:02}:{mins:02}")
    } else {
        format!("{hours:02}:{mins:02}")
    }
}

/// How long a connection has been quiet, in TinyMUSH's `Idle` column.
///
/// `time_format_2`: the largest unit that is not zero and nothing smaller, so
/// the column stays inside its four characters — `45s`, `7m`, `2h`, `3d`.
pub fn idle_for(d: Duration) -> String {
    let secs = d.whole_seconds().max(0);
    if secs >= 86_400 {
        format!("{}d", secs / 86_400)
    } else if secs >= 3_600 {
        format!("{}h", secs / 3_600)
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: Dbref = Dbref(10);
    const BOB: Dbref = Dbref(11);

    fn t(offset_secs: i64) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(offset_secs)
    }

    #[test]
    fn nobody_is_connected_to_begin_with() {
        let p = Presence::new();
        assert!(!p.is_connected(ALICE));
        assert_eq!(p.count(), 0);
        assert!(p.connected().is_empty());
        assert_eq!(p.idle(ALICE), None);
    }

    #[test]
    fn an_id_from_outside_is_kept_and_never_handed_out_again() {
        // Connections are named by the gate, which is the only half that sees
        // one from end to end — the world is replaced in the middle of it. An
        // id minted here afterwards must not collide with one already in use,
        // which is what bit the browser and the terminal being given the same
        // name and each then seeing the other's room.
        let mut p = Presence::new();
        p.connect_with_id(ALICE, "10.0.0.1", 40);
        assert!(p.is_connected(ALICE));
        assert_eq!(p.sessions_for(ALICE)[0].id, 40);

        let next = p.connect(BOB, "10.0.0.2");
        assert!(next > 40, "an id was handed out that is already in use");
    }

    #[test]
    fn connecting_and_disconnecting_tracks_presence() {
        let mut p = Presence::new();
        let id = p.connect(ALICE, "10.0.0.1");
        assert!(p.is_connected(ALICE));
        assert_eq!(p.count(), 1);
        p.disconnect(ALICE, id);
        assert!(!p.is_connected(ALICE));
        assert_eq!(p.count(), 0);
    }

    #[test]
    fn one_player_can_hold_several_connections() {
        // The same character in a telnet client and a browser at once.
        let mut p = Presence::new();
        let telnet = p.connect(ALICE, "10.0.0.1");
        let browser = p.connect(ALICE, "10.0.0.2");
        assert_eq!(p.connection_count(ALICE), 2);
        // One player, not two.
        assert_eq!(p.count(), 1);

        p.disconnect(ALICE, telnet);
        assert!(p.is_connected(ALICE), "closing one window logged them out");
        assert_eq!(p.connection_count(ALICE), 1);

        p.disconnect(ALICE, browser);
        assert!(!p.is_connected(ALICE));
    }

    #[test]
    fn disconnecting_an_unknown_session_is_harmless() {
        let mut p = Presence::new();
        p.connect(ALICE, "10.0.0.1");
        p.disconnect(ALICE, 999);
        p.disconnect(BOB, 1);
        assert!(p.is_connected(ALICE));
    }

    #[test]
    fn idleness_comes_from_the_least_idle_connection() {
        let mut p = Presence::new();
        p.connect_at(ALICE, "telnet", t(0));
        p.connect_at(ALICE, "browser", t(0));
        // Only the browser session sees activity.
        let browser = p.sessions_for(ALICE)[1].id;
        if let Some(list) = p.sessions.get_mut(&ALICE) {
            for s in list.iter_mut().filter(|s| s.id == browser) {
                s.last_active = t(90);
            }
        }
        // Someone typing in one window is not idle because another is quiet.
        assert_eq!(p.idle_at(ALICE, t(100)), Some(Duration::seconds(10)));
    }

    #[test]
    fn touching_resets_idleness() {
        let mut p = Presence::new();
        p.connect_at(ALICE, "host", t(0));
        assert_eq!(p.idle_at(ALICE, t(60)), Some(Duration::seconds(60)));
        p.touch_at(ALICE, t(60));
        assert_eq!(p.idle_at(ALICE, t(60)), Some(Duration::ZERO));
    }

    #[test]
    fn each_connection_keeps_its_own_times() {
        // `who` lists connections rather than players, so the times are the
        // connection's. An aggregate would say somebody typing at a terminal
        // was not idle and hide the browser they left open all morning.
        let mut p = Presence::new();
        p.connect_at(ALICE, "first", t(0));
        p.connect_at(ALICE, "second", t(500));
        p.touch_at(ALICE, t(500));

        let sessions = p.sessions_for(ALICE).to_vec();
        let (older, _) = p.session_times_at(&sessions[0], t(600));
        let (newer, _) = p.session_times_at(&sessions[1], t(600));
        assert_eq!(older, Duration::seconds(600));
        assert_eq!(newer, Duration::seconds(100));
    }

    #[test]
    fn listings_are_in_a_stable_order() {
        let mut p = Presence::new();
        p.connect(BOB, "h");
        p.connect(ALICE, "h");
        assert_eq!(p.connected(), vec![ALICE, BOB]);
    }

    #[test]
    fn ordering_by_idleness_puts_the_busiest_first() {
        let mut p = Presence::new();
        p.connect_at(ALICE, "h", t(0));
        p.connect_at(BOB, "h", t(0));
        p.touch_at(BOB, t(90));

        // Bob spoke more recently, so he comes first.
        assert_eq!(p.by_idleness_at(&[ALICE, BOB], t(100)), vec![BOB, ALICE]);
    }

    #[test]
    fn ordering_by_idleness_skips_the_disconnected() {
        let mut p = Presence::new();
        p.connect_at(ALICE, "h", t(0));
        assert_eq!(p.by_idleness_at(&[ALICE, BOB], t(10)), vec![ALICE]);
    }

    #[test]
    fn ties_are_broken_stably_so_the_display_does_not_flicker() {
        let mut p = Presence::new();
        p.connect_at(BOB, "h", t(0));
        p.connect_at(ALICE, "h", t(0));
        let order = p.by_idleness_at(&[BOB, ALICE], t(10));
        assert_eq!(order, vec![ALICE, BOB]);
        // Same answer every time it is asked.
        assert_eq!(p.by_idleness_at(&[ALICE, BOB], t(10)), order);
    }

    #[test]
    fn durations_read_the_way_who_shows_them() {
        assert_eq!(brief_duration(Duration::seconds(0)), "0s");
        assert_eq!(brief_duration(Duration::seconds(42)), "42s");
        assert_eq!(brief_duration(Duration::seconds(60)), "1:00");
        assert_eq!(brief_duration(Duration::seconds(245)), "4:05");
        assert_eq!(brief_duration(Duration::seconds(86_400)), "1d");
        assert_eq!(brief_duration(Duration::seconds(200_000)), "2d");
        // A clock that stepped backwards must not print a negative age.
        assert_eq!(brief_duration(Duration::seconds(-5)), "0s");
    }

    #[test]
    fn on_for_reads_as_tinymush_writes_it() {
        assert_eq!(on_for(Duration::seconds(0)), "00:00");
        assert_eq!(on_for(Duration::seconds(59)), "00:00");
        assert_eq!(on_for(Duration::seconds(245)), "00:04");
        assert_eq!(on_for(Duration::seconds(3_600)), "01:00");
        assert_eq!(on_for(Duration::seconds(47_100)), "13:05");
        assert_eq!(on_for(Duration::seconds(86_400)), "1d 00:00");
        assert_eq!(on_for(Duration::seconds(273_060)), "3d 03:51");
        assert_eq!(on_for(Duration::seconds(-5)), "00:00");
    }

    #[test]
    fn idle_reads_as_tinymush_writes_it() {
        // One unit and never two, which is what keeps it inside four columns.
        assert_eq!(idle_for(Duration::seconds(0)), "0s");
        assert_eq!(idle_for(Duration::seconds(45)), "45s");
        assert_eq!(idle_for(Duration::seconds(60)), "1m");
        assert_eq!(idle_for(Duration::seconds(3_599)), "59m");
        assert_eq!(idle_for(Duration::seconds(3_600)), "1h");
        assert_eq!(idle_for(Duration::seconds(86_399)), "23h");
        assert_eq!(idle_for(Duration::seconds(200_000)), "2d");
        assert_eq!(idle_for(Duration::seconds(-5)), "0s");
    }

    #[test]
    fn the_record_is_the_most_ever_on_at_once() {
        let mut p = Presence::new();
        assert_eq!(p.record(), 0);
        let a = p.connect(ALICE, "here");
        p.connect(BOB, "there");
        assert_eq!((p.live_connections(), p.record()), (2, 2));
        p.disconnect(ALICE, a);
        // Everybody leaving does not unmake the record.
        assert_eq!((p.live_connections(), p.record()), (1, 2));
        // A second window is a second connection, and can break it.
        p.connect(BOB, "second-window");
        p.connect(BOB, "third-window");
        assert_eq!((p.live_connections(), p.record()), (3, 3));
    }
}
