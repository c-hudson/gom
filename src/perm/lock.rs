//! Locks: who may do what with a thing, said by the thing itself.
//!
//! TinyMUSH's, as nearly as GOM can have them. A lock is a small boolean
//! expression stored in an attribute on the object it guards — `LOCK` for
//! picking something up or walking through a door, `ENTERLOCK` for getting
//! into it, `RECEIVELOCK` for putting things in it, and so on — and set with
//! `@lock/<type> <object>=<key>`.
//!
//! The keys are TinyMUSH's:
//!
//! | key          | true when the one trying…                          |
//! |--------------|----------------------------------------------------|
//! | `obj`        | is `obj`, or carries it                            |
//! | `=obj`       | is `obj`                                           |
//! | `+obj`       | carries `obj`                                      |
//! | `$obj`       | has the same owner as `obj`                        |
//! | `@obj`       | passes `obj`'s own (default) lock                  |
//! | `ATTR:pat`   | has ATTR matching `pat`, or carries something that does |
//! | `a & b`, `a \| b`, `!a`, `( … )` | as they look                    |
//!
//! and one of GOM's own, `profile^name`, true when the one trying holds that
//! permission profile — in the spirit of PennMUSH's `flag^` and `power^`,
//! because in GOM authority is a profile rather than a WIZARD flag.
//!
//! What is left out: TinyMUSH's evaluation locks, `ATTR/value`, which run the
//! attribute as MUSHcode and compare the result. GOM's objects are programmed
//! in GOMTalk and there is no softcode to evaluate, so one is refused rather
//! than half-imitated.
//!
//! Names are turned into dbrefs when the lock is set, as TinyMUSH does, so a
//! lock keeps meaning the same thing after the thing it names is renamed, and
//! means nothing (rather than something else) once that thing is destroyed.
//!
//! God passes every lock. An unset lock passes everyone. A stored lock that no
//! longer reads — which only a hand-edited database could produce — fails
//! closed.

use std::fmt;

use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;

use super::profile;

/// How deep `@obj` may send the question before it is given up on. TinyMUSH's
/// `lock_nest_lim` default.
const INDIRECT_LIMIT: u32 = 20;
/// How deep the brackets and nots in one key may go.
const NESTING_LIMIT: u32 = 32;
/// Longest key accepted, in characters.
const MAX_KEY: usize = 4000;

/// The kinds of lock a thing can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockType {
    /// Picking it up; going through it, for an exit.
    Default,
    Enter,
    Leave,
    Page,
    Use,
    Give,
    Receive,
    Drop,
    Teleport,
}

impl LockType {
    pub const ALL: [LockType; 9] = [
        LockType::Default,
        LockType::Enter,
        LockType::Leave,
        LockType::Page,
        LockType::Use,
        LockType::Give,
        LockType::Receive,
        LockType::Drop,
        LockType::Teleport,
    ];

    /// The attribute it is kept in, by TinyMUSH's name.
    pub fn attr(self) -> &'static str {
        match self {
            LockType::Default => "LOCK",
            LockType::Enter => "ENTERLOCK",
            LockType::Leave => "LEAVELOCK",
            LockType::Page => "PAGELOCK",
            LockType::Use => "USELOCK",
            LockType::Give => "GIVELOCK",
            LockType::Receive => "RECEIVELOCK",
            LockType::Drop => "DROPLOCK",
            LockType::Teleport => "TPORTLOCK",
        }
    }

    /// What `examine` calls it.
    pub fn label(self) -> &'static str {
        match self {
            LockType::Default => "Lock",
            LockType::Enter => "EnterLock",
            LockType::Leave => "LeaveLock",
            LockType::Page => "PageLock",
            LockType::Use => "UseLock",
            LockType::Give => "GiveLock",
            LockType::Receive => "ReceiveLock",
            LockType::Drop => "DropLock",
            LockType::Teleport => "TportLock",
        }
    }

    /// The switch that names it: `@lock/enter`. No switch at all is the default.
    pub fn from_switch(switch: &str) -> Option<LockType> {
        Some(match switch.trim().to_ascii_lowercase().as_str() {
            "" | "default" | "basic" => LockType::Default,
            "enter" => LockType::Enter,
            "leave" => LockType::Leave,
            "page" => LockType::Page,
            "use" => LockType::Use,
            "give" => LockType::Give,
            "receive" => LockType::Receive,
            "drop" => LockType::Drop,
            "tport" | "teleport" => LockType::Teleport,
            _ => return None,
        })
    }

    /// The attributes that say what happens on failing it, to the one who
    /// failed and to the room — TinyMUSH's `@fail`/`@ofail` family.
    pub fn fail_attrs(self) -> Option<(&'static str, &'static str)> {
        match self {
            LockType::Default => Some(("FAIL", "OFAIL")),
            LockType::Enter => Some(("EFAIL", "OEFAIL")),
            LockType::Leave => Some(("LFAIL", "OLFAIL")),
            _ => None,
        }
    }
}

/// A parsed key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// `=obj`
    Is(Dbref),
    /// `+obj`
    Carry(Dbref),
    /// `obj`
    IsOrCarry(Dbref),
    /// `@obj`
    Indirect(Dbref),
    /// `$obj`
    Owner(Dbref),
    /// `ATTR:pattern`
    Attr { name: String, pattern: String },
    /// `profile^name`
    Profile(String),
    Not(Box<Key>),
    And(Box<Key>, Box<Key>),
    Or(Box<Key>, Box<Key>),
}

/// Why a key was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    Empty,
    TooLong,
    TooDeep,
    Newline,
    /// Something was expected here and was not there.
    Expected(String),
    /// A name that could not be turned into a thing.
    Object(String),
    Internal(String),
    UnknownProfile(String),
    Evaluation,
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyError::Empty => f.write_str("That lock is empty."),
            KeyError::TooLong => write!(f, "A lock may be at most {MAX_KEY} characters."),
            KeyError::TooDeep => f.write_str("That lock is nested too deeply."),
            KeyError::Newline => f.write_str("A lock is one line."),
            KeyError::Expected(what) => write!(f, "I don't understand that lock: {what}."),
            KeyError::Object(why) => f.write_str(why),
            KeyError::Internal(name) => {
                write!(f, "{name} is kept by the server, and a lock cannot look at it.")
            }
            KeyError::UnknownProfile(name) => write!(f, "There is no profile called \"{name}\"."),
            KeyError::Evaluation => f.write_str(
                "Evaluation locks (attr/value) are not supported: they evaluate MUSHcode, \
                 and GOM objects run GOMTalk, so there is no softcode to evaluate.",
            ),
        }
    }
}

// ---- Reading a key ---------------------------------------------------------

/// Read a key as somebody typed it.
///
/// `resolve` turns a name into a thing, from wherever the one locking is
/// standing; `profile_exists` says whether a profile name means anything.
pub fn parse(
    text: &str,
    resolve: &dyn Fn(&str) -> Result<Dbref, String>,
    profile_exists: &dyn Fn(&str) -> bool,
) -> Result<Key, KeyError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(KeyError::Empty);
    }
    if text.chars().count() > MAX_KEY {
        return Err(KeyError::TooLong);
    }
    if text.contains(['\n', '\r']) {
        return Err(KeyError::Newline);
    }
    let mut parser = Parser {
        chars: text.chars().collect(),
        at: 0,
        depth: 0,
        resolve,
        profile_exists,
    };
    let key = parser.expression()?;
    parser.skip_space();
    if parser.at < parser.chars.len() {
        return Err(KeyError::Expected(format!(
            "nothing more after \"{}\"",
            parser.chars[..parser.at].iter().collect::<String>().trim()
        )));
    }
    Ok(key)
}

/// Read a key as it was stored: every thing already a `#dbref`.
pub fn parse_stored(text: &str) -> Result<Key, KeyError> {
    parse(
        text,
        &|name| {
            if name.starts_with('#') {
                name.parse::<Dbref>().map_err(|_| format!("\"{name}\" is not a dbref."))
            } else {
                Err(format!("\"{name}\" is not a dbref."))
            }
        },
        &|_| true,
    )
}

struct Parser<'a> {
    chars: Vec<char>,
    at: usize,
    depth: u32,
    resolve: &'a dyn Fn(&str) -> Result<Dbref, String>,
    profile_exists: &'a dyn Fn(&str) -> bool,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while self.chars.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_space();
        self.chars.get(self.at).copied()
    }

    fn deeper(&mut self) -> Result<(), KeyError> {
        self.depth += 1;
        if self.depth > NESTING_LIMIT {
            Err(KeyError::TooDeep)
        } else {
            Ok(())
        }
    }

    /// `T ( '|' T )*`
    fn expression(&mut self) -> Result<Key, KeyError> {
        let mut key = self.term()?;
        while self.peek() == Some('|') {
            self.at += 1;
            let right = self.term()?;
            key = Key::Or(Box::new(key), Box::new(right));
        }
        Ok(key)
    }

    /// `F ( '&' F )*`
    fn term(&mut self) -> Result<Key, KeyError> {
        let mut key = self.factor()?;
        while self.peek() == Some('&') {
            self.at += 1;
            let right = self.factor()?;
            key = Key::And(Box::new(key), Box::new(right));
        }
        Ok(key)
    }

    /// `'!' F | '(' E ')' | atom`
    fn factor(&mut self) -> Result<Key, KeyError> {
        match self.peek() {
            Some('!') => {
                self.at += 1;
                self.deeper()?;
                let inner = self.factor()?;
                self.depth -= 1;
                Ok(Key::Not(Box::new(inner)))
            }
            Some('(') => {
                self.at += 1;
                self.deeper()?;
                let inner = self.expression()?;
                if self.peek() != Some(')') {
                    return Err(KeyError::Expected("a closing \")\"".into()));
                }
                self.at += 1;
                self.depth -= 1;
                Ok(inner)
            }
            None => Err(KeyError::Expected("something to test at the end".into())),
            Some(c @ ('&' | '|' | ')')) => {
                Err(KeyError::Expected(format!("something to test before \"{c}\"")))
            }
            Some(_) => self.atom(),
        }
    }

    /// Raw text up to the next operator, trimmed.
    fn word(&mut self) -> String {
        let start = self.at;
        while self
            .chars
            .get(self.at)
            .is_some_and(|c| !matches!(c, '&' | '|' | ')'))
        {
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect::<String>().trim().to_string()
    }

    fn object(&mut self, what: &str) -> Result<Dbref, KeyError> {
        let name = self.word();
        if name.is_empty() {
            return Err(KeyError::Expected(format!("a thing after \"{what}\"")));
        }
        (self.resolve)(&name).map_err(KeyError::Object)
    }

    fn atom(&mut self) -> Result<Key, KeyError> {
        match self.peek() {
            Some('=') => {
                self.at += 1;
                return Ok(Key::Is(self.object("=")?));
            }
            Some('+') => {
                self.at += 1;
                return Ok(Key::Carry(self.object("+")?));
            }
            Some('@') => {
                self.at += 1;
                return Ok(Key::Indirect(self.object("@")?));
            }
            Some('$') => {
                self.at += 1;
                return Ok(Key::Owner(self.object("$")?));
            }
            _ => {}
        }

        let text = self.word();
        // An attribute, profile or evaluation lock only when what comes before
        // the mark is a plain attribute name; anything else is a thing's name,
        // which may well have a colon in it.
        if let Some(at) = text.find([':', '/', '^']) {
            let (head, rest) = text.split_at(at);
            let mark = rest.chars().next().unwrap_or(':');
            let tail = rest[mark.len_utf8()..].trim().to_string();
            let head = head.trim();
            let plain = !head.is_empty()
                && head
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
            if plain {
                match mark {
                    '^' if head.eq_ignore_ascii_case("profile") => {
                        let name = profile::canon(&tail);
                        if name.is_empty() {
                            return Err(KeyError::Expected("a profile after \"profile^\"".into()));
                        }
                        if !(self.profile_exists)(&name) {
                            return Err(KeyError::UnknownProfile(name));
                        }
                        return Ok(Key::Profile(name));
                    }
                    '^' => {}
                    '/' => return Err(KeyError::Evaluation),
                    _ => {
                        let name = head.to_ascii_uppercase();
                        if crate::db::object::is_reserved_attr_name(&name) {
                            return Err(KeyError::Internal(name));
                        }
                        return Ok(Key::Attr { name, pattern: tail });
                    }
                }
            }
        }
        if text.is_empty() {
            return Err(KeyError::Expected("something to test".into()));
        }
        (self.resolve)(&text).map(Key::IsOrCarry).map_err(KeyError::Object)
    }
}

// ---- Writing one -----------------------------------------------------------

impl Key {
    /// How tightly it binds, for deciding where brackets are needed.
    fn rank(&self) -> u8 {
        match self {
            Key::Or(..) => 0,
            Key::And(..) => 1,
            _ => 2,
        }
    }

    /// Written as `Display` does, with each thing named by `name`.
    fn write(&self, out: &mut String, name: &dyn Fn(Dbref) -> String) {
        let grouped = |key: &Key, out: &mut String, bracket: bool| {
            if bracket {
                out.push('(');
            }
            key.write(out, name);
            if bracket {
                out.push(')');
            }
        };
        match self {
            Key::Is(d) => {
                out.push('=');
                out.push_str(&name(*d));
            }
            Key::Carry(d) => {
                out.push('+');
                out.push_str(&name(*d));
            }
            Key::IsOrCarry(d) => out.push_str(&name(*d)),
            Key::Indirect(d) => {
                out.push('@');
                out.push_str(&name(*d));
            }
            Key::Owner(d) => {
                out.push('$');
                out.push_str(&name(*d));
            }
            Key::Attr { name: attr, pattern } => {
                out.push_str(attr);
                out.push(':');
                out.push_str(pattern);
            }
            Key::Profile(p) => {
                out.push_str("profile^");
                out.push_str(p);
            }
            Key::Not(inner) => {
                out.push('!');
                grouped(inner, out, inner.rank() < 2);
            }
            Key::And(a, b) => {
                grouped(a, out, a.rank() < 1);
                out.push('&');
                grouped(b, out, b.rank() < 1);
            }
            Key::Or(a, b) => {
                a.write(out, name);
                out.push('|');
                b.write(out, name);
            }
        }
    }

    /// Every thing the key names, for a caller that wants to know.
    #[cfg(test)]
    fn things(&self) -> Vec<Dbref> {
        match self {
            Key::Is(d) | Key::Carry(d) | Key::IsOrCarry(d) | Key::Indirect(d) | Key::Owner(d) => {
                vec![*d]
            }
            Key::Attr { .. } | Key::Profile(_) => Vec::new(),
            Key::Not(k) => k.things(),
            Key::And(a, b) | Key::Or(a, b) => {
                let mut all = a.things();
                all.extend(b.things());
                all
            }
        }
    }
}

/// The stored form: every thing by dbref, brackets only where they matter.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        self.write(&mut out, &|d| d.to_string());
        f.write_str(&out)
    }
}

/// The form `examine` shows: each thing by name and number.
pub fn describe(world: &World, key: &Key) -> String {
    let mut out = String::new();
    key.write(&mut out, &|d| match world.get(d) {
        Some(o) => format!("{}({d})", o.name),
        None => format!("{d} (gone)"),
    });
    out
}

// ---- Deciding --------------------------------------------------------------

fn carries(world: &World, actor: Dbref, thing: Dbref) -> bool {
    world.get(actor).is_some_and(|o| o.contents.contains(&thing))
}

/// Whose profiles a lock asks about: the one trying, or, for a thing acting
/// by script, its owner — the rule `perm::may_run` uses.
fn asker(world: &World, actor: Dbref) -> Dbref {
    if world.is_type(actor, ObjType::Player) {
        actor
    } else {
        world.get(actor).map_or(actor, |o| o.owner)
    }
}

fn attr_matches(world: &World, who: Dbref, name: &str, pattern: &str) -> bool {
    let Some(object) = world.get(who) else {
        return false;
    };
    object
        .attrs
        .get(name)
        .is_some_and(|a| !a.flags.is_internal() && wild_match(pattern, &a.value))
}

/// Does the actor pass this key?
pub fn eval(world: &World, actor: Dbref, key: &Key, depth: u32) -> bool {
    match key {
        Key::Is(d) => actor == *d && world.exists(*d),
        Key::Carry(d) => carries(world, actor, *d),
        Key::IsOrCarry(d) => (actor == *d && world.exists(*d)) || carries(world, actor, *d),
        Key::Owner(d) => match (world.get(actor), world.get(*d)) {
            (Some(a), Some(b)) => a.owner == b.owner,
            _ => false,
        },
        Key::Indirect(d) => {
            if depth >= INDIRECT_LIMIT || !world.exists(*d) {
                return false;
            }
            match stored(world, *d, LockType::Default) {
                Stored::Unset => true,
                Stored::Garbled => false,
                Stored::Key(inner) => eval(world, actor, &inner, depth + 1),
            }
        }
        Key::Attr { name, pattern } => {
            attr_matches(world, actor, name, pattern)
                || world.get(actor).is_some_and(|o| {
                    o.contents
                        .iter()
                        .any(|thing| attr_matches(world, *thing, name, pattern))
                })
        }
        Key::Profile(name) => profile::assigned_names(world, asker(world, actor)).contains(name),
        Key::Not(inner) => !eval(world, actor, inner, depth),
        Key::And(a, b) => eval(world, actor, a, depth) && eval(world, actor, b, depth),
        Key::Or(a, b) => eval(world, actor, a, depth) || eval(world, actor, b, depth),
    }
}

enum Stored {
    Unset,
    Garbled,
    Key(Key),
}

fn stored(world: &World, object: Dbref, kind: LockType) -> Stored {
    match world.attr_value(object, kind.attr()).map(str::trim) {
        None | Some("") => Stored::Unset,
        Some(text) => match parse_stored(text) {
            Ok(key) => Stored::Key(key),
            Err(e) => {
                tracing::warn!("{object} has a {} that does not read ({e}); failing it", kind.label());
                Stored::Garbled
            }
        },
    }
}

/// The key a thing is locked with, if it is.
pub fn key_of(world: &World, object: Dbref, kind: LockType) -> Option<Key> {
    match stored(world, object, kind) {
        Stored::Key(key) => Some(key),
        _ => None,
    }
}

/// Is a lock of this kind set on the thing at all?
pub fn is_set(world: &World, object: Dbref, kind: LockType) -> bool {
    world
        .attr_value(object, kind.attr())
        .is_some_and(|v| !v.trim().is_empty())
}

/// Does the actor pass the object's lock of this kind?
pub fn passes(world: &World, actor: Dbref, object: Dbref, kind: LockType) -> bool {
    if actor == Dbref::GOD {
        return true;
    }
    match stored(world, object, kind) {
        Stored::Unset => true,
        Stored::Garbled => false,
        Stored::Key(key) => eval(world, actor, &key, 0),
    }
}

/// May the actor put things into this container?
///
/// Whoever may change it may, as before locks existed. Anybody else may if it
/// has a receive lock and they pass it — which is how a folder that belongs to
/// God, like News, takes things from the people it names.
pub fn may_put_into(world: &World, actor: Dbref, container: Dbref) -> bool {
    super::can(world, actor, container, super::Access::Write)
        || (is_set(world, container, LockType::Receive)
            && passes(world, actor, container, LockType::Receive))
}

/// What failing a lock says: to the one who failed, and — if the thing has
/// something to say about it — to the room, already beginning with their name.
pub fn fail_lines(
    world: &World,
    actor: Dbref,
    object: Dbref,
    kind: LockType,
    default: &str,
) -> (String, Option<String>) {
    let Some((mine, others)) = kind.fail_attrs() else {
        return (default.to_string(), None);
    };
    let said = |name: &str| {
        world
            .attr_value(object, name)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let to_actor = said(mine).unwrap_or_else(|| default.to_string());
    let to_room = said(others).map(|text| {
        let who = world.get(actor).map_or("Someone", |o| o.name.as_str());
        format!("{who} {text}")
    });
    (to_actor, to_room)
}

/// `*` for any run of characters, `?` for exactly one, over the whole text,
/// ignoring case.
///
/// Iterative with one backtracking point rather than recursive: `****a` on a
/// long name is a pattern somebody will eventually type, and the recursive
/// version of this is where those turn into minutes.
pub fn wild_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    // Where to come back to if this run of the pattern turns out not to fit:
    // the last `*` seen, and how much of the text it had swallowed by then.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bootstrap::bootstrap;

    struct Scene {
        world: World,
        ada: Dbref,
        bob: Dbref,
        key: Dbref,
        box_: Dbref,
    }

    fn scene() -> Scene {
        let mut world = World::new();
        bootstrap(&mut world, Some("opensesame")).unwrap();
        profile::seed(&mut world);
        let ada = world.create_self_owned(ObjType::Player, "Ada").unwrap();
        let bob = world.create_self_owned(ObjType::Player, "Bob").unwrap();
        profile::assign(&mut world, ada, &["builder".to_string()]).unwrap();
        profile::assign(&mut world, bob, &["player".to_string()]).unwrap();
        let key = world.create(ObjType::Thing, "Brass Key", ada).unwrap();
        world.move_to(key, ada).unwrap();
        let box_ = world.create(ObjType::Thing, "Box", ada).unwrap();
        Scene { world, ada, bob, key, box_ }
    }

    /// Names in these tests are the things' own, looked for everywhere.
    fn parse_in(world: &World, text: &str) -> Result<Key, KeyError> {
        parse(
            text,
            &|name| {
                if name.starts_with('#') {
                    return name.parse().map_err(|_| "bad".to_string());
                }
                world
                    .iter()
                    .find(|o| o.name.eq_ignore_ascii_case(name))
                    .map(|o| o.id)
                    .ok_or_else(|| format!("I don't see \"{name}\" here."))
            },
            &|p| profile::get(world, p).is_some(),
        )
    }

    fn lock(s: &mut Scene, object: Dbref, kind: LockType, text: &str) {
        let key = parse_in(&s.world, text).unwrap();
        s.world
            .set_lock(object, kind.attr(), Some(key.to_string()), Dbref::GOD)
            .unwrap();
    }

    #[test]
    fn and_binds_tighter_than_or_and_not_tightest() {
        let s = scene();
        let k = parse_in(&s.world, "Ada|Bob&Box").unwrap();
        assert!(matches!(k, Key::Or(_, ref b) if matches!(**b, Key::And(..))));
        let k = parse_in(&s.world, "!Ada&Bob").unwrap();
        assert!(matches!(k, Key::And(ref a, _) if matches!(**a, Key::Not(_))));
        let k = parse_in(&s.world, "(Ada|Bob)&Box").unwrap();
        assert!(matches!(k, Key::And(ref a, _) if matches!(**a, Key::Or(..))));
    }

    #[test]
    fn a_stored_key_reads_back_as_itself() {
        let s = scene();
        for text in [
            "Ada",
            "=Ada",
            "+Brass Key",
            "@Box",
            "$Box",
            "SEX:m*",
            "profile^admin",
            "!Ada",
            "!(Ada|Bob)",
            "!(Ada&Bob)",
            "Ada|Bob&Box",
            "(Ada|Bob)&Box",
            "Ada&(Bob|Box)&!=Bob",
            "(Ada|Bob)&(Box|SEX:f?male)",
            "profile^player|profile^builder&!$Box",
        ] {
            let key = parse_in(&s.world, text).unwrap();
            let stored = key.to_string();
            assert_eq!(parse_stored(&stored).unwrap(), key, "{text} → {stored}");
        }
        assert_eq!(
            parse_in(&s.world, "( Ada | Bob ) & Box").unwrap().to_string(),
            format!("({}|{})&{}", s.ada, s.bob, s.box_),
            "spaces go, and the brackets that matter stay"
        );
    }

    #[test]
    fn each_kind_of_key_says_yes_and_no() {
        let mut s = scene();
        let (ada, bob, key, box_) = (s.ada, s.bob, s.key, s.box_);
        let w = |s: &Scene, t: &str, who: Dbref| eval(&s.world, who, &parse_in(&s.world, t).unwrap(), 0);

        assert!(w(&s, "=Ada", ada));
        assert!(!w(&s, "=Ada", bob));
        assert!(w(&s, "+Brass Key", ada));
        assert!(!w(&s, "+Brass Key", bob));
        assert!(!w(&s, "+Ada", ada), "nobody carries themselves");
        assert!(w(&s, "Brass Key", ada), "carrying it is enough");
        assert!(w(&s, "Ada", ada), "being it is enough");
        assert!(!w(&s, "Brass Key", bob));
        assert!(w(&s, "$Box", key), "the key and the box are both Ada's");
        assert!(!w(&s, "$Box", bob));

        s.world.set_attr(bob, "SEX", "Male", bob).unwrap();
        assert!(w(&s, "SEX:m*", bob), "case does not matter");
        assert!(w(&s, "SEX:?ale", bob));
        assert!(!w(&s, "SEX:m", bob), "the whole value, not a prefix");
        s.world.set_attr(key, "COLOUR", "brass", ada).unwrap();
        assert!(w(&s, "COLOUR:brass", ada), "what the actor carries counts");
        assert!(!w(&s, "COLOUR:brass", bob));

        assert!(w(&s, "profile^builder", ada));
        assert!(!w(&s, "profile^builder", bob));
        assert!(w(&s, "profile^builder", box_), "a thing is judged by its owner");

        assert!(w(&s, "!=Bob", ada));
        assert!(w(&s, "=Bob|=Ada", ada));
        assert!(!w(&s, "=Bob&=Ada", ada));
    }

    #[test]
    fn an_indirect_lock_asks_the_other_things_lock() {
        let mut s = scene();
        let (ada, bob, key, box_) = (s.ada, s.bob, s.key, s.box_);
        let door = s.world.create(ObjType::Thing, "Door", ada).unwrap();
        lock(&mut s, door, LockType::Enter, "@Box");
        assert!(passes(&s.world, bob, door, LockType::Enter), "an unlocked box passes everyone");
        lock(&mut s, box_, LockType::Default, "=Ada");
        assert!(passes(&s.world, ada, door, LockType::Enter));
        assert!(!passes(&s.world, bob, door, LockType::Enter));

        // Round and round, until it gives up and says no.
        lock(&mut s, box_, LockType::Default, "@Brass Key");
        lock(&mut s, key, LockType::Default, "@Box");
        assert!(!passes(&s.world, ada, door, LockType::Enter));
    }

    #[test]
    fn god_passes_everything_and_an_unset_lock_passes_everyone() {
        let mut s = scene();
        let (bob, box_) = (s.bob, s.box_);
        assert!(passes(&s.world, bob, box_, LockType::Default));
        s.world.set_lock(box_, "LOCK", Some("#-5".into()), Dbref::GOD).unwrap();
        assert!(!passes(&s.world, bob, box_, LockType::Default));
        assert!(passes(&s.world, Dbref::GOD, box_, LockType::Default));
        s.world.set_lock(box_, "LOCK", Some("   ".into()), Dbref::GOD).unwrap();
        assert!(passes(&s.world, bob, box_, LockType::Default), "blank is unset");
        s.world.set_lock(box_, "LOCK", Some("((( nonsense".into()), Dbref::GOD).unwrap();
        assert!(!passes(&s.world, bob, box_, LockType::Default), "garbage fails closed");
    }

    #[test]
    fn a_destroyed_thing_is_nobody() {
        let mut s = scene();
        let gone = s.world.create(ObjType::Thing, "Ghost", s.ada).unwrap();
        let key = parse_in(&s.world, "Ghost|$Ghost").unwrap();
        assert_eq!(key.things(), vec![gone, gone]);
        s.world.destroy(gone).unwrap();
        assert!(!eval(&s.world, s.ada, &key, 0));
        assert!(describe(&s.world, &key).contains("(gone)"));
    }

    #[test]
    fn what_is_refused_and_why() {
        let s = scene();
        let refused = |t: &str| parse_in(&s.world, t).unwrap_err();
        assert!(matches!(refused("_PASSWORD:*"), KeyError::Internal(_)));
        let evaluation = refused("SEX/male");
        assert_eq!(evaluation, KeyError::Evaluation);
        assert!(evaluation.to_string().contains("GOMTalk"));
        assert!(matches!(refused("profile^emperor"), KeyError::UnknownProfile(_)));
        assert!(matches!(refused("(Ada|Bob"), KeyError::Expected(_)));
        assert!(matches!(refused("Ada&"), KeyError::Expected(_)));
        assert!(matches!(refused("Ada)"), KeyError::Expected(_)));
        assert!(matches!(refused("Nobody"), KeyError::Object(_)));
        assert_eq!(refused(""), KeyError::Empty);
        assert_eq!(refused(&format!("{}Ada{}", "(".repeat(33), ")".repeat(33))), KeyError::TooDeep);
        assert!(parse_in(&s.world, &format!("{}Ada{}", "(".repeat(32), ")".repeat(32))).is_ok());
        assert_eq!(refused(&"a".repeat(4001)), KeyError::TooLong);
        assert_eq!(refused("Ada\n|Bob"), KeyError::Newline);
    }

    #[test]
    fn a_receive_lock_lets_the_named_put_things_in() {
        let mut s = scene();
        let (ada, bob) = (s.ada, s.bob);
        let news = s.world.create(ObjType::Thing, "News", Dbref::GOD).unwrap();
        assert!(!may_put_into(&s.world, bob, news));
        assert!(!may_put_into(&s.world, ada, news));
        lock(&mut s, news, LockType::Receive, "profile^player");
        assert!(may_put_into(&s.world, bob, news));
        assert!(!may_put_into(&s.world, ada, news));
        assert!(may_put_into(&s.world, Dbref::GOD, news));
    }

    #[test]
    fn failing_says_the_things_own_words() {
        let mut s = scene();
        let (ada, bob, box_) = (s.ada, s.bob, s.box_);
        let (me, room) = fail_lines(&s.world, bob, box_, LockType::Default, "You can't.");
        assert_eq!((me.as_str(), room), ("You can't.", None));
        s.world.set_attr(box_, "FAIL", "It is too heavy.", ada).unwrap();
        s.world.set_attr(box_, "OFAIL", "strains at the box.", ada).unwrap();
        let (me, room) = fail_lines(&s.world, bob, box_, LockType::Default, "You can't.");
        assert_eq!(me, "It is too heavy.");
        assert_eq!(room.as_deref(), Some("Bob strains at the box."));
        let (me, _) = fail_lines(&s.world, bob, box_, LockType::Page, "Not now.");
        assert_eq!(me, "Not now.");
    }

    #[test]
    fn switches_name_every_kind() {
        for kind in LockType::ALL {
            let switch = kind.attr().trim_end_matches("LOCK").to_lowercase();
            let switch = if switch.is_empty() { "default".to_string() } else { switch };
            assert_eq!(LockType::from_switch(&switch), Some(kind), "{switch}");
        }
        assert_eq!(LockType::from_switch("teleport"), Some(LockType::Teleport));
        assert_eq!(LockType::from_switch("sideways"), None);
    }

    #[test]
    fn a_lock_is_not_set_by_hand_even_by_god() {
        let mut s = scene();
        let box_ = s.box_;
        for name in ["LOCK", "enterlock", "ReceiveLock"] {
            let e = s.world.set_attr(box_, name, "#1", Dbref::GOD).unwrap_err();
            assert!(e.to_string().contains("@lock"), "{e}");
            assert!(s.world.clear_attr(box_, name).is_err());
        }
        assert!(s.world.set_lock(box_, "DESC", Some("x".into()), Dbref::GOD).is_err());

        // And set_lock journals, both ways.
        let before = s.world.pending().len();
        s.world.set_lock(box_, "lock", Some("#1".into()), Dbref::GOD).unwrap();
        assert_eq!(s.world.attr_value(box_, "LOCK"), Some("#1"));
        s.world.set_lock(box_, "LOCK", None, Dbref::GOD).unwrap();
        assert_eq!(s.world.attr_value(box_, "LOCK"), None);
        assert_eq!(s.world.pending().len(), before + 2);
    }

    #[test]
    fn nothing_is_given_a_lock_it_did_not_ask_for() {
        for otype in [ObjType::Room, ObjType::Player, ObjType::Thing, ObjType::Exit] {
            let defaults = crate::db::attr::defaults_for(otype, Dbref::GOD);
            for kind in LockType::ALL {
                assert!(!defaults.contains_key(kind.attr()));
            }
        }
        let names: Vec<&str> = LockType::ALL.iter().map(|k| k.attr()).collect();
        assert_eq!(names, crate::db::attr::LOCK_ATTRS);
    }

    #[test]
    fn wildcards() {
        assert!(wild_match("*", ""));
        assert!(wild_match("M*E", "male"));
        assert!(wild_match("?at", "Cat"));
        assert!(!wild_match("?at", "at"));
        assert!(wild_match("****a", &"b".repeat(200).replace("bb", "ba")));
    }
}
