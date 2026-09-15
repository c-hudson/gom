//! Looking for things in a world that may be very large.
//!
//! The window this serves is one search box and four checkmarks, and every one
//! of those combinations is a different question about cost. Answering them
//! all the same way — walk everything, keep what matches — is correct and, at
//! a million objects, a hundred and twenty milliseconds during which nobody on
//! the server can type. Every connection, the scheduler and the journal go
//! through one lock, and a search holding it is a search that stops the world.
//!
//! So the questions are separated by what they can be answered *from*:
//!
//! * **people** — [`World::players`] is already an index of every character.
//!   There are as many players as there are people, which is a number a
//!   server operator can picture.
//! * **connected** — [`Presence`] is already a map of who is on a socket. It
//!   is smaller still.
//! * **owned** — [`World::owned_by`], the index added alongside this. An
//!   answer proportional to what somebody owns rather than to what exists.
//! * **everything** — the only genuinely unbounded question, and the only one
//!   restricted to whoever may control other people's things. This one walks,
//!   and so this one is written to be walked *in pieces*: [`Scan`] carries
//!   where it got to, so the caller can do a slice, let go of the lock, and
//!   come back.
//!
//! The result is that every question a normal person can ask is a lookup, and
//! the one question that is a walk belongs to somebody who has been told it is
//! a walk.

use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use crate::session::Presence;

/// The most rows a search will hand back.
///
/// A cap rather than a page. Nobody reads the four hundredth line of a search
/// result; they narrow the search. What the cap really buys is that a search
/// which *matches* is over almost at once however large the world is — only a
/// search matching nothing has to reach the end of anything.
pub const MOST_RESULTS: usize = 200;

/// How many objects one slice of a walk looks at before letting go.
///
/// Chosen from measurement rather than taste: a name match runs at roughly
/// eight thousand objects per millisecond in a debug build, so this is about
/// two milliseconds of work. Two milliseconds is under the threshold at which
/// somebody typing notices anything at all, and a million objects is sixty
/// slices — a tenth of a second in total, spent in pieces nobody waits behind.
pub const SLICE: usize = 16_000;

/// What to look for.
///
/// Three filters and a pattern, and the filters are **and**ed. Each one is a
/// question about a single object — is it a player, is it mine, is it
/// connected — so ticking two asks for things that are both, and ticking none
/// asks for everything.
///
/// It used to be two of these that chose *lists* rather than narrowed one:
/// `people` fetched the characters and `objects` fetched what you owned, and
/// the two answers were added together. So ticking both asked for "every
/// character, and also my things", which is not what two ticks look like they
/// mean — reported as Players and My Objects together failing to come down to
/// the one player who is mine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// The text in the search box. Empty means everything the filters allow.
    pub pattern: Pattern,
    /// Only characters.
    pub players: bool,
    /// Only what the asker owns — which includes the asker, since a character
    /// owns itself.
    pub mine: bool,
    /// Only what is on a socket. Nothing but a character can be, so this is a
    /// second way of narrowing to people whether or not `players` is ticked.
    pub connected: bool,
}

impl Ask {
    /// Whether answering this needs a walk of the whole store.
    ///
    /// Only when nothing narrows it. Each filter names an index that already
    /// holds the answer, so any one of them turns the question into a lookup;
    /// with none, the only honest answer is everything there is.
    pub fn needs_a_walk(&self) -> bool {
        !self.players && !self.mine && !self.connected
    }
}

/// One thing found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub dbref: Dbref,
    pub name: String,
    /// What kind of thing it is, in the word the page shows.
    pub kind: &'static str,
    /// The name of what it is inside, or where an exit leads.
    pub where_: String,
    /// Whether this is a character on a socket right now. `None` for anything
    /// that cannot be connected, which is how the page knows not to draw a
    /// state for it at all.
    pub connected: Option<bool>,
    /// Where they connected from, for somebody allowed to be told.
    ///
    /// `None` covers three different things on purpose — not a person, never
    /// connected, and none of the asker's business — because the page has no
    /// use for the difference and the last of the three is the reason this is
    /// gathered rather than filtered. Somebody who may not see an address
    /// never has one assembled, so there is nothing further out for a mistake
    /// to leak.
    pub host: Option<String>,
}

/// How far a search got, and whether that was all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub found: Vec<Found>,
    /// How many objects were looked at. What the window counts.
    pub looked: usize,
    /// Set when the cap was reached and there was more that would have matched.
    pub capped: bool,
    /// Set when the walk has not finished and should be resumed.
    pub more: Option<Scan>,
}

/// Where a walk of everything got to.
///
/// Just the dbref to start the next slice at. Deliberately not an iterator or
/// a borrowed cursor: the whole point is that the lock is *dropped* between
/// slices, so nothing may be held across one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scan {
    pub next: usize,
}

// ---- Matching ----

/// A compiled search box.
///
/// Wildcards only bite when somebody types one. Three letters typed into a
/// search box mean "containing these", not "called exactly this" — a box that
/// answered nothing to `bra` because the lamp is called "brass lamp" would be
/// a box people stopped using. But `*` and `?` should mean what they say the
/// moment they are used, so a pattern with either in it is matched whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pattern {
    /// No search box at all: everything the scopes allow.
    Anything,
    /// Somewhere in the name, ignoring case.
    Containing(String),
    /// The whole name, with `*` for any run and `?` for exactly one.
    Glob(String),
}

impl Pattern {
    pub fn parse(text: &str) -> Pattern {
        let text = text.trim();
        if text.is_empty() {
            return Pattern::Anything;
        }
        if text.contains('*') || text.contains('?') {
            return Pattern::Glob(text.to_lowercase());
        }
        Pattern::Containing(text.to_lowercase())
    }

    /// Whether a name matches.
    ///
    /// `Containing` lowercases the name and uses the standard substring
    /// search, which is vectorised. A hand-rolled allocation-free version was
    /// measured at four times slower, which is the whole story of this line.
    pub fn matches(&self, name: &str) -> bool {
        match self {
            Pattern::Anything => true,
            Pattern::Containing(needle) => name.to_lowercase().contains(needle.as_str()),
            Pattern::Glob(glob) => glob_matches(glob, &name.to_lowercase()),
        }
    }
}

/// `*` for any run of characters, `?` for exactly one, over the whole name.
///
/// Iterative with one backtracking point rather than recursive: `****a` on a
/// long name is a pattern somebody will eventually type, and the recursive
/// version of this is where those turn into minutes.
fn glob_matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    // Where to come back to if this run of the pattern turns out not to fit:
    // the last `*` seen, and how much of the name it had swallowed by then.
    let (mut star, mut after_star) = (None, 0usize);

    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            after_star = ni;
            pi += 1;
        } else if let Some(at) = star {
            // Give the star one more character and try again from there.
            pi = at + 1;
            after_star += 1;
            ni = after_star;
        } else {
            return false;
        }
    }
    // Trailing stars match nothing, which is still a match.
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ---- Asking ----

/// Whether somebody may ask for everything rather than only their own things.
///
/// The same question the checkmark is held down by, asked again on the way in.
/// A page can be made to send anything; what it may have is decided here.
///
/// **Whoever looks after other people's things**, which is what this file has
/// said since it was written — and was not what it did. It asked
/// [`crate::perm::may_moderate`], which is `@approve`, which is about
/// photographs waiting for somebody to look at them. A wizard's profile says
/// "May change anything that is not God's" and does not carry `@approve`, so
/// the one role the sentence describes was the one it turned away. Reported by
/// a wizard who could not untick their own name.
///
/// Not read scope, which would look like the closer fit and is not: every
/// built-in profile down to `player` reads everything, so gating on it would
/// hand the walk to everybody. The walk is the one unbounded question here,
/// and what makes it somebody's to ask is that they are already responsible
/// for more than their own corner.
pub fn may_see_everything(world: &World, who: Dbref) -> bool {
    crate::perm::looks_after_others(world, who)
}

/// Answer, without walking anything that does not have to be walked.
///
/// Returns `Answer::more` set when this was a walk of everything and the slice
/// ran out before the world did. Call again with that `Scan` — after letting
/// go of the lock, which is the entire reason it comes back rather than
/// finishing.
pub fn ask(
    world: &World,
    presence: &Presence,
    who: Dbref,
    request: &Ask,
    from: Option<Scan>,
) -> Answer {
    // Asked once, here, rather than per row: it is a fact about the asker.
    let hosts = crate::perm::may_see_hosts(world, who);

    // Nothing narrows it, so there is nothing to answer it from but the store.
    // Refused to anybody who may not have it — they are given their own things
    // instead, and the window shows what was actually searched rather than
    // what it asked for, so the tick comes back on and says so.
    if request.needs_a_walk() {
        if may_see_everything(world, who) {
            return walk(world, presence, who, request, hosts, from.unwrap_or(Scan { next: 0 }));
        }
        let narrowed = Ask {
            mine: true,
            ..request.clone()
        };
        return from_the_index(world, presence, who, &narrowed, hosts);
    }

    from_the_index(world, presence, who, request, hosts)
}

/// Answer from whichever index already holds the candidates.
///
/// This is the whole cost argument of the module in one function. Each filter
/// names a list that is already kept: connected names [`Presence`], players
/// names `World::players`, mine names `World::owned_by`. Any one of them turns
/// the question into a walk of *that* list rather than of the store, and the
/// filters that are left are applied to each candidate as a test.
///
/// So the candidates come from the **smallest** list any ticked filter can
/// supply, and nothing else is looked at. None of this touches an object that
/// was not going to be considered, so none of it needs a budget or a cursor.
fn from_the_index(
    world: &World,
    presence: &Presence,
    who: Dbref,
    request: &Ask,
    hosts: bool,
) -> Answer {
    // Connected first: it is the smallest of the three by a wide margin, and a
    // `WHO` should not walk every character who ever existed to find the four
    // who are here.
    let candidates: Vec<Dbref> = if request.connected {
        presence.connected()
    } else if request.mine && request.players {
        // Both, so either would do and the shorter one is the one to take.
        // Which that is depends on the world: a builder owns a hundred things
        // and a server has ten thousand characters, or the other way about.
        let owned = world.owned_by(who);
        let players = world.player_dbrefs();
        if owned.len() <= players.len() {
            owned.to_vec()
        } else {
            players
        }
    } else if request.mine {
        world.owned_by(who).to_vec()
    } else {
        world.player_dbrefs()
    };

    let mut found = Vec::new();
    let mut looked = 0usize;
    let mut capped = false;
    for id in candidates {
        looked += 1;
        if !keep(world, presence, who, id, request, hosts, &mut found) {
            continue;
        }
        if found.len() >= MOST_RESULTS {
            capped = true;
            break;
        }
    }

    found.sort_by_key(|one| one.dbref);
    Answer {
        found,
        looked,
        capped,
        more: None,
    }
}

/// One slice of a walk of the whole store.
fn walk(
    world: &World,
    presence: &Presence,
    who: Dbref,
    request: &Ask,
    hosts: bool,
    from: Scan,
) -> Answer {
    let mut found = Vec::new();
    let mut looked = 0usize;
    let mut capped = false;
    let end = world.high_water();
    let mut at = from.next;

    while at < end && looked < SLICE {
        let id = Dbref(at as i64);
        at += 1;
        looked += 1;
        if world.get(id).is_none() {
            continue;
        }
        if !keep(world, presence, who, id, request, hosts, &mut found) {
            continue;
        }
        if found.len() >= MOST_RESULTS {
            capped = true;
            break;
        }
    }

    Answer {
        found,
        looked,
        capped,
        // Finished when the store ran out or the cap was hit; otherwise this
        // slice is over and the next one starts where it stopped.
        more: if at < end && !capped {
            Some(Scan { next: at })
        } else {
            None
        },
    }
}

/// Test one object against the request, and record it if it passes.
///
/// Returns whether it was recorded, so a caller can count what it kept without
/// counting it twice.
fn keep(
    world: &World,
    presence: &Presence,
    who: Dbref,
    id: Dbref,
    request: &Ask,
    hosts: bool,
    into: &mut Vec<Found>,
) -> bool {
    let Some(object) = world.get(id) else {
        return false;
    };
    let person = object.otype == ObjType::Player;
    // Every filter, every time, whichever list the candidate came off. The
    // list is chosen for cheapness and proves only the filter it was chosen
    // for — the ones it does not prove are asked here, and asking all of them
    // is what makes two ticks mean both.
    if request.players && !person {
        return false;
    }
    if request.mine && object.owner != who {
        return false;
    }
    // Nothing but a character can be on a socket, so this rules out every
    // object as well as every player who is away. A chair is not disconnected,
    // it is a chair — but somebody who asked for what is connected did not
    // ask for chairs.
    let on = if person {
        Some(presence.is_connected(id))
    } else {
        None
    };
    if request.connected && on != Some(true) {
        return false;
    }
    if !request.pattern.matches(&object.name) {
        return false;
    }

    let where_ = match object.otype {
        // A room is not inside anything, and saying "in nothing" is worse than
        // saying nothing.
        ObjType::Room => String::new(),
        ObjType::Exit => world
            .get(object.destination)
            .map_or_else(String::new, |to| format!("to {}", to.name)),
        _ => world
            .get(object.location)
            .map_or_else(String::new, |place| place.name.clone()),
    };

    // Live if they are on a socket, remembered if they are not. Not looked up
    // at all unless the asker may be told, which is what keeps an address out
    // of a payload rather than merely out of a page.
    let host = if person && hosts {
        presence
            .sessions_for(id)
            .first()
            .map(|session| session.host.clone())
            .or_else(|| {
                Some(world.attr_value(id, "_LAST_HOST").unwrap_or_default().to_string())
            })
            .filter(|host| !host.is_empty())
    } else {
        None
    };

    into.push(Found {
        dbref: id,
        name: object.name.clone(),
        kind: match object.otype {
            ObjType::Player => "player",
            ObjType::Room => "room",
            ObjType::Exit => "exit",
            ObjType::Thing => "thing",
        },
        where_,
        connected: on,
        host,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;

    fn world_with(people: usize, things: usize) -> (World, Presence, Dbref) {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut world);
        let mut presence = Presence::new();
        for i in 0..people {
            // Self-owned, as a character made through the login page is: the
            // server does `set_owner(who, who)` the moment it makes one. It
            // matters here because "mine" is an owner test, and a fixture
            // where God owned everybody would quietly make "Players and My
            // Objects" mean every player in the world.
            let who = world
                .create(ObjType::Player, format!("Player{i}"), Dbref::NOTHING)
                .unwrap();
            world.set_owner(who, who).unwrap();
            world.move_to(who, Dbref::LIMBO).unwrap();
            if i % 2 == 0 {
                presence.connect(who, "10.0.0.1");
            }
        }
        for i in 0..things {
            let it = world
                .create(ObjType::Thing, format!("brass thing {i}"), Dbref::GOD)
                .unwrap();
            world.move_to(it, Dbref::LIMBO).unwrap();
        }
        (world, presence, Dbref::GOD)
    }

    /// Three filters, in the order the window offers them.
    fn asking(pattern: &str, players: bool, mine: bool, connected: bool) -> Ask {
        Ask {
            pattern: Pattern::parse(pattern),
            players,
            mine,
            connected,
        }
    }

    #[test]
    fn an_address_is_gathered_only_for_somebody_who_may_be_told() {
        // Gathered rather than filtered: somebody who may not see an address
        // never has one assembled, so there is nothing further out for a
        // mistake to leak. `None` covers "not allowed" and "not a person"
        // alike, because the page has no use for the difference.
        let (mut world, mut presence, god) = world_with(2, 0);
        let ada = world
            .create(ObjType::Player, "Ada", Dbref::GOD)
            .unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        presence.connect(ada, "203.0.113.9");

        let looking = asking("Ada", true, false, false);

        let told = ask(&world, &presence, god, &looking, None);
        let hers = told.found.iter().find(|f| f.dbref == ada).expect("not found");
        assert_eq!(
            hers.host.as_deref(),
            Some("203.0.113.9"),
            "God was not told where somebody connected from"
        );

        // And an ordinary player is not.
        let hidden = ask(&world, &presence, ada, &looking, None);
        assert!(
            hidden.found.iter().all(|f| f.host.is_none()),
            "an address reached somebody who may not run @hosts: {:?}",
            hidden.found
        );
    }

    #[test]
    fn a_thing_has_no_address_however_is_asking() {
        let (world, presence, god) = world_with(0, 0);
        // Nothing ticked, so everything there is — which God may ask for.
        let looking = asking("", false, false, false);
        let found = ask(&world, &presence, god, &looking, None);
        assert!(!found.found.is_empty(), "nothing was found at all");
        assert!(found.found.iter().all(|f| f.host.is_none()));
    }

    #[test]
    fn plain_text_matches_anywhere_and_a_wildcard_matches_the_whole_name() {
        // Three letters typed into a search box mean "containing these". A box
        // that answered nothing to `bra` because the lamp is called "brass
        // lamp" is a box people stop using. But `*` should mean what it says
        // the moment somebody uses it.
        assert!(Pattern::parse("bra").matches("Brass Lamp"));
        assert!(Pattern::parse("LAMP").matches("brass lamp"));
        assert!(!Pattern::parse("lamp").matches("Brass Key"));

        assert!(Pattern::parse("br*ss*").matches("brass lamp"));
        assert!(!Pattern::parse("br*ss").matches("brass lamp"));
        assert!(Pattern::parse("ad?ick").matches("Adrick"));
        assert!(!Pattern::parse("ad?ick").matches("Adrrick"));
        assert!(Pattern::parse("*").matches("anything at all"));
        assert!(Pattern::parse("").matches("anything at all"));
    }

    #[test]
    fn a_pattern_of_nothing_but_stars_does_not_take_for_ever() {
        // The classic backtracking blow-up. Recursive glob matchers take
        // exponential time on this; the one here has a single backtracking
        // point and does not.
        let name = "a".repeat(200);
        let started = std::time::Instant::now();
        assert!(!Pattern::parse("*******************b").matches(&name));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(50),
            "a pattern of stars took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn who_is_here_never_looks_at_anybody_who_is_not() {
        // The claim the whole module rests on. A WHO in a world of a hundred
        // thousand things must cost what the answer costs, not what the world
        // costs.
        let (world, presence, god) = world_with(20, 500);
        let answer = ask(
            &world,
            &presence,
            god,
            &asking("", true, false, true),
            None,
        );
        assert!(
            answer.looked <= presence.connected().len(),
            "a WHO looked at {} things to find {}",
            answer.looked,
            answer.found.len()
        );
        assert!(answer.found.iter().all(|one| one.connected == Some(true)));
        assert!(answer.found.iter().all(|one| one.kind == "player"));
    }

    #[test]
    fn your_own_things_cost_what_you_own_and_not_what_exists() {
        let (mut world, presence, god) = world_with(4, 300);
        let ada = world.create(ObjType::Player, "Ada", god).unwrap();
        let hers = world.create(ObjType::Thing, "brass thing hers", ada).unwrap();
        let answer = ask(
            &world,
            &presence,
            ada,
            &asking("brass", false, true, false),
            None,
        );
        assert_eq!(
            answer.found.iter().map(|f| f.dbref).collect::<Vec<_>>(),
            vec![hers],
            "somebody else's things came back"
        );
        // One object owned, one object looked at — not the three hundred that
        // would have matched the name if this had been a scan.
        assert_eq!(answer.looked, 1, "it walked more than she owns");
    }

    #[test]
    fn only_somebody_who_may_control_other_peoples_things_may_ask_for_everything() {
        // The checkmark is hidden for everyone else, and a hidden checkmark is
        // not a permission: a page can be made to send anything.
        let (mut world, presence, god) = world_with(3, 40);
        let ada = world.create(ObjType::Player, "Ada", god).unwrap();
        assert!(may_see_everything(&world, god));
        assert!(!may_see_everything(&world, ada));

        let greedy = asking("brass", false, false, false);
        let refused = ask(&world, &presence, ada, &greedy, None);
        assert!(
            refused.found.is_empty(),
            "asking for everything got it: {:?}",
            refused.found
        );
        let allowed = ask(&world, &presence, god, &greedy, None);
        assert!(!allowed.found.is_empty(), "God cannot see the world");
    }

    #[test]
    fn a_walk_of_everything_comes_back_in_slices() {
        // What keeps the server answering while somebody searches a very large
        // world: the walk stops on its own, says where it got to, and the
        // caller lets go of the lock before asking for more.
        let (world, presence, god) = world_with(2, 60);
        // A pattern that matches nothing, so nothing can end it early.
        let request = asking("nothing is called this", false, false, false);

        let mut slices = 0;
        let mut looked = 0;
        let mut at = None;
        loop {
            let answer = ask(&world, &presence, god, &request, at);
            slices += 1;
            looked += answer.looked;
            match answer.more {
                Some(next) => at = Some(next),
                None => break,
            }
            assert!(slices < 100, "a walk of sixty objects took {slices} slices");
        }
        assert!(looked >= 60, "the walk missed things: looked at {looked}");
    }

    #[test]
    fn a_search_that_matches_stops_at_the_cap_rather_than_at_the_end() {
        // Why a cap is not a page. Nobody reads the four hundredth row; what
        // the cap buys is that a search which matches is over at once however
        // large the world is, and only a search matching nothing has to reach
        // the end of anything.
        let (world, presence, god) = world_with(2, MOST_RESULTS + 300);
        let answer = ask(
            &world,
            &presence,
            god,
            &asking("brass", false, false, false),
            None,
        );
        assert_eq!(answer.found.len(), MOST_RESULTS);
        assert!(answer.capped, "it filled up without saying so");
        assert!(answer.more.is_none(), "it wants to carry on past the cap");
    }

    #[test]
    fn a_thing_is_never_reported_as_disconnected() {
        // A chair is not asleep, it is a chair — so the page is given nothing
        // to draw rather than a state that would read as one.
        let (world, presence, god) = world_with(2, 3);
        let answer = ask(
            &world,
            &presence,
            god,
            &asking("brass", false, true, false),
            None,
        );
        assert!(!answer.found.is_empty());
        assert!(answer.found.iter().all(|one| one.connected.is_none()));
    }

    #[test]
    fn ticking_nothing_asks_for_everything() {
        // These are filters and not scopes, so none of them is no restriction
        // rather than no answer. It used to be the other way — two of them
        // chose lists rather than narrowing one, so with neither chosen there
        // was nothing to look through — and that is why the test that used to
        // be here asserted the opposite.
        let (world, presence, god) = world_with(4, 10);
        let answer = ask(&world, &presence, god, &asking("", false, false, false), None);
        assert!(
            answer.found.iter().any(|one| one.kind == "player"),
            "no players in everything"
        );
        assert!(
            answer.found.iter().any(|one| one.kind == "thing"),
            "no things in everything"
        );
    }

    #[test]
    fn two_ticks_mean_both_rather_than_either() {
        // Reported: Players and My Objects together did not come down to the
        // one player who is mine. They were two lists being added together
        // rather than two questions about one thing.
        let (mut world, mut presence, god) = world_with(4, 10);
        let ada = world.create(ObjType::Player, "Ada", Dbref::NOTHING).unwrap();
        world.set_owner(ada, ada).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        presence.connect(ada, "203.0.113.9");

        // A character owns itself, so "mine" and "a player" meet at exactly
        // one object: you.
        let mine = ask(&world, &presence, god, &asking("", true, true, false), None);
        assert_eq!(
            mine.found.iter().map(|f| f.dbref).collect::<Vec<_>>(),
            vec![god],
            "{:?}",
            mine.found
        );

        // And each on its own is wider than the two together, which is the
        // whole of what "and" means.
        let players = ask(&world, &presence, god, &asking("", true, false, false), None);
        let owned = ask(&world, &presence, god, &asking("", false, true, false), None);
        assert!(players.found.len() > 1, "{:?}", players.found);
        assert!(owned.found.len() > 1, "{:?}", owned.found);
    }

    #[test]
    fn connected_rules_out_everything_that_cannot_be() {
        // Nothing but a character can be on a socket, so this narrows to
        // people whether or not Players is ticked — a chair is not
        // disconnected, but somebody asking what is connected did not ask for
        // chairs.
        let (mut world, mut presence, god) = world_with(4, 10);
        let ada = world.create(ObjType::Player, "Ada", Dbref::NOTHING).unwrap();
        world.set_owner(ada, ada).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        presence.connect(ada, "203.0.113.9");

        let answer = ask(&world, &presence, god, &asking("", false, false, true), None);
        assert!(!answer.found.is_empty());
        assert!(
            answer.found.iter().all(|one| one.connected == Some(true)),
            "{:?}",
            answer.found
        );
        assert!(answer.found.iter().all(|one| one.kind == "player"));
    }

    #[test]
    fn a_wizard_may_ask_for_everything() {
        // Reported by a wizard who could not untick their own name. The gate
        // was `@approve` — the permission for looking at photographs waiting
        // to be moderated — and the wizard profile says "May change anything
        // that is not God's" and does not carry it. The one role this file's
        // own sentence describes was the one it turned away.
        let (mut world, presence, _god) = world_with(2, 4);
        let merlin = world.create(ObjType::Player, "Merlin", Dbref::NOTHING).unwrap();
        world.set_owner(merlin, merlin).unwrap();
        world.move_to(merlin, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut world, merlin, &["wizard".into()]).unwrap();
        assert!(
            !crate::perm::may_moderate(&world, merlin),
            "the fixture has drifted: a wizard is not a moderator"
        );

        assert!(may_see_everything(&world, merlin));
        let answer = ask(&world, &presence, merlin, &asking("", false, false, false), None);
        assert!(
            answer.found.iter().any(|one| one.dbref == Dbref::GOD),
            "a wizard asking for everything did not get God: {:?}",
            answer.found
        );
    }

    #[test]
    fn an_admin_may_too_and_a_builder_may_not() {
        // The line is whether somebody's reach goes past their own things, and
        // not whether they read everything: every built-in profile down to
        // `player` reads everything, so that would hand the walk to all of
        // them.
        let (mut world, _presence, _god) = world_with(0, 0);
        let mut made = |name: &str, profile: &str| {
            let id = world.create(ObjType::Player, name, Dbref::NOTHING).unwrap();
            world.set_owner(id, id).unwrap();
            crate::perm::profile::assign(&mut world, id, &[profile.into()]).unwrap();
            id
        };
        let boss = made("Boss", "admin");
        let maker = made("Maker", "builder");
        let ordinary = made("Ordinary", "player");
        let visitor = made("Visitor", "guest");

        assert!(may_see_everything(&world, boss), "an admin may not");
        assert!(!may_see_everything(&world, maker), "a builder may");
        assert!(!may_see_everything(&world, ordinary), "a player may");
        assert!(!may_see_everything(&world, visitor), "a guest may");
        assert!(may_see_everything(&world, Dbref::GOD), "God may not");
    }

    #[test]
    fn somebody_who_may_not_walk_the_world_is_given_their_own_things() {
        // Unticking everything is a walk of the whole store. Refused rather
        // than answered, and narrowed rather than emptied: the window shows
        // what was actually searched, so the tick comes back on and says so.
        let (mut world, mut presence, _god) = world_with(2, 4);
        let ada = world.create(ObjType::Player, "Ada", Dbref::NOTHING).unwrap();
        world.set_owner(ada, ada).unwrap();
        world.move_to(ada, Dbref::LIMBO).unwrap();
        presence.connect(ada, "203.0.113.9");
        let hers = world.create(ObjType::Thing, "her lamp", ada).unwrap();
        world.move_to(hers, Dbref::LIMBO).unwrap();

        let answer = ask(&world, &presence, ada, &asking("", false, false, false), None);
        assert!(
            answer.found.iter().all(|one| one.dbref == ada || one.dbref == hers),
            "an ordinary player was handed the world: {:?}",
            answer.found
        );
        assert!(answer.found.iter().any(|one| one.dbref == hers));
    }
}
