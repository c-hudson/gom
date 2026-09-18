//! The core object: everything in a GOM world is one of these.
//!
//! Rooms, players, things and exits share a single representation. Their
//! differences are carried by [`ObjType`], which is fixed at creation and can
//! never change — an object may be renamed, re-owned, re-flagged and moved, but
//! a room can never become a player.
//!
//! This module holds object *data*. The schema that says which attributes exist,
//! what they default to and which are server-maintained lives in `db::attr`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// A database reference: the `#123` that names every object in the world.
///
/// [`Dbref::NOTHING`] (`#-1`) is the null reference, used for an exit with no
/// destination, an object with no home, and the owner of the bootstrap objects
/// before God exists.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Dbref(pub i64);

impl Dbref {
    /// The null reference, `#-1`.
    pub const NOTHING: Dbref = Dbref(-1);

    /// Master room, holding global shortcut objects visible from every room.
    pub const MASTER: Dbref = Dbref(0);
    /// The God character.
    pub const GOD: Dbref = Dbref(1);
    /// Limbo: the default home, and where new characters first appear.
    pub const LIMBO: Dbref = Dbref(2);

    #[allow(dead_code)]
    pub fn new(n: i64) -> Self {
        Dbref(n)
    }

    /// Serde default for optional references.
    ///
    /// `Dbref` deliberately does not implement `Default`: the derived value
    /// would be `#0`, the master room, so a missing field would silently point
    /// at a real object instead of at nothing.
    fn nothing() -> Dbref {
        Dbref::NOTHING
    }

    pub fn as_i64(self) -> i64 {
        self.0
    }

    /// True for any reference that could name a real object. Says nothing about
    /// whether that object currently exists — ask the world for that.
    pub fn is_valid(self) -> bool {
        self.0 >= 0
    }

    /// Usable as an index into the world's object vector.
    pub fn index(self) -> Option<usize> {
        usize::try_from(self.0).ok()
    }
}

impl fmt::Display for Dbref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

impl FromStr for Dbref {
    type Err = std::num::ParseIntError;

    /// Accepts both `#123` and a bare `123`, so commands can take either.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.trim().trim_start_matches('#').parse().map(Dbref)
    }
}

/// What kind of thing an object is. Fixed at creation; there is deliberately no
/// setter for this anywhere in the codebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjType {
    /// A location on the grid. Holds contents and exits.
    Room,
    /// A character, whether connected or not.
    Player,
    /// Anything that is neither a place, a person, nor a way between places.
    Thing,
    /// A one-way link from its `location` room to its `destination` room.
    Exit,
}

impl ObjType {
    pub fn name(self) -> &'static str {
        match self {
            ObjType::Room => "room",
            ObjType::Player => "player",
            ObjType::Thing => "thing",
            ObjType::Exit => "exit",
        }
    }

    /// Single-letter tag used in listings, as TinyMUSH does.
    #[allow(dead_code)]
    pub fn tag(self) -> char {
        match self {
            ObjType::Room => 'R',
            ObjType::Player => 'P',
            ObjType::Thing => 'T',
            ObjType::Exit => 'E',
        }
    }

    /// True if this type can contain other objects.
    pub fn is_container(self) -> bool {
        matches!(self, ObjType::Room | ObjType::Player | ObjType::Thing)
    }
}

impl fmt::Display for ObjType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for ObjType {
    type Err = UnknownName;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "room" => Ok(ObjType::Room),
            "player" | "character" => Ok(ObjType::Player),
            "thing" | "object" => Ok(ObjType::Thing),
            "exit" => Ok(ObjType::Exit),
            other => Err(UnknownName(other.to_string())),
        }
    }
}

/// A name that did not match any known type or flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownName(pub String);

impl fmt::Display for UnknownName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown name: {}", self.0)
    }
}

impl std::error::Error for UnknownName {}

/// Object flags, stored as a bitset but always spoken about by name.
///
/// The name table is the single source of truth: adding a flag here makes it
/// settable, listable and displayable everywhere at once.
pub const FLAG_NAMES: &[(&str, u64)] = &[
    // Players may set their home to this room.
    ("ABODE", 1 << 0),
    // Contents are not listed to casual observers.
    ("DARK", 1 << 1),
    // Others may link their exits to this room.
    ("LINK_OK", 1 << 2),
    // Returns home when dropped.
    ("STICKY", 1 << 3),
    // Refuses pages and incoming scripted messages.
    ("HAVEN", 1 << 4),
    // Suppresses connect/disconnect announcements.
    ("QUIET", 1 << 5),
    // A guest character, recycled between sessions.
    ("GUEST", 1 << 6),
    // Renders in the GUI as a picture rather than an icon plus stats.
    ("PICTURE", 1 << 7),
    // A shortcut object: visible from every room, not just the master room.
    ("GLOBAL", 1 << 8),
    // Anyone may climb inside it. Without this only its owner may.
    ("ENTER_OK", 1 << 9),
];

/// A set of object flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FlagSet(pub u64);

impl FlagSet {
    pub const EMPTY: FlagSet = FlagSet(0);

    /// Look up a flag's bit by name, case-insensitively.
    pub fn bit(name: &str) -> Result<u64, UnknownName> {
        let upper = name.trim().to_ascii_uppercase();
        FLAG_NAMES
            .iter()
            .find(|(n, _)| *n == upper)
            .map(|(_, b)| *b)
            .ok_or(UnknownName(upper))
    }

    pub fn contains(self, name: &str) -> bool {
        FlagSet::bit(name).is_ok_and(|b| self.0 & b != 0)
    }

    pub fn set(&mut self, name: &str) -> Result<(), UnknownName> {
        self.0 |= FlagSet::bit(name)?;
        Ok(())
    }

    pub fn clear(&mut self, name: &str) -> Result<(), UnknownName> {
        self.0 &= !FlagSet::bit(name)?;
        Ok(())
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Set flag names, in declaration order.
    pub fn names(self) -> Vec<&'static str> {
        FLAG_NAMES
            .iter()
            .filter(|(_, b)| self.0 & b != 0)
            .map(|(n, _)| *n)
            .collect()
    }
}

impl fmt::Display for FlagSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.names().join(" "))
    }
}

/// Flags on an individual attribute.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AttrFlags(pub u32);

/// Most of these are read by the permission checks in phase 5 and the settings
/// window in step 7.8.
#[allow(dead_code)]
impl AttrFlags {
    pub const EMPTY: AttrFlags = AttrFlags(0);
    /// Server-maintained. Refused to every writer including God; only server
    /// code may change these. Login history, host records, profile assignment.
    pub const INTERNAL: AttrFlags = AttrFlags(1 << 0);
    /// Owner has locked it against the write permissions that would otherwise
    /// let another player change it.
    pub const LOCKED: AttrFlags = AttrFlags(1 << 1);

    pub fn contains(self, other: AttrFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn with(self, other: AttrFlags) -> Self {
        AttrFlags(self.0 | other.0)
    }

    pub fn without(self, other: AttrFlags) -> Self {
        AttrFlags(self.0 & !other.0)
    }

    pub fn is_internal(self) -> bool {
        self.contains(AttrFlags::INTERNAL)
    }

    pub fn is_locked(self) -> bool {
        self.contains(AttrFlags::LOCKED)
    }
}

/// One attribute value on one object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attr {
    pub value: String,
    /// Who set it. An attribute can outlive its setter's ownership of the object.
    pub owner: Dbref,
    #[serde(default, skip_serializing_if = "flags_empty")]
    pub flags: AttrFlags,
}

fn flags_empty(f: &AttrFlags) -> bool {
    f.0 == 0
}

#[allow(dead_code)]
impl Attr {
    pub fn new(value: impl Into<String>, owner: Dbref) -> Self {
        Attr {
            value: value.into(),
            owner,
            flags: AttrFlags::EMPTY,
        }
    }

    pub fn internal(value: impl Into<String>, owner: Dbref) -> Self {
        Attr {
            value: value.into(),
            owner,
            flags: AttrFlags::INTERNAL,
        }
    }
}

/// Canonical form of an attribute name.
///
/// Attribute names are case-insensitive and stored uppercase, so `desc`, `Desc`
/// and `DESC` are one attribute. Server-maintained attributes keep their leading
/// underscore, which is what marks the reserved namespace.
pub fn canon_attr_name(name: &str) -> String {
    name.trim().to_ascii_uppercase()
}

/// True for names in the reserved, server-maintained namespace.
pub fn is_reserved_attr_name(name: &str) -> bool {
    name.trim_start().starts_with('_')
}

/// How near a typed name came to one a thing answers to.
///
/// Ordered nearest first, which is the order they are tried in and the whole
/// of what the ordering means: a thing called `shadow` is what `shadow`
/// reaches, a `shadowbox` is what it reaches when nothing is called that, and
/// a `theshadow` is what it reaches when nothing is called that either.
///
/// The three do not overlap. Each name is placed at the nearest degree it
/// reaches and at no other, so a tie between two things at one degree is a
/// tie a looser degree cannot break — which is what stops `shadow` picking a
/// `shadowbox` in the room over the two things called `shadow` in your hands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Closeness {
    /// The whole of one of its names: `shadow` for a `Shadow`.
    Exact,
    /// The start of a word of one of its names: `lamp` for a `Brass Lamp`.
    Start,
    /// Anywhere inside one of its names: `shadow` for a `theshadow`.
    Inside,
}

impl Closeness {
    /// Nearest first, for walking the degrees in the order they are preferred.
    pub const ALL: [Closeness; 3] = [Closeness::Exact, Closeness::Start, Closeness::Inside];
}

/// Everything in the world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub id: Dbref,
    /// Immutable after creation.
    pub otype: ObjType,
    pub name: String,
    /// Alternate names this object answers to. For exits, the cardinal
    /// direction aliases are maintained here automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub owner: Dbref,
    /// Containing object. For an exit, the room it leads *from*.
    pub location: Dbref,
    /// Where an exit leads. Always `NOTHING` for other types.
    #[serde(default = "Dbref::nothing", skip_serializing_if = "is_nothing")]
    pub destination: Dbref,
    /// Where this object goes when its location is destroyed, or when it is
    /// sent home. Rooms and exits do not have one.
    #[serde(default = "Dbref::nothing", skip_serializing_if = "is_nothing")]
    pub home: Dbref,
    /// Objects and players inside this one. Exits are tracked separately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contents: Vec<Dbref>,
    /// Exits leading out of this room. Kept apart from `contents` so that
    /// movement and map building never have to filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exits: Vec<Dbref>,
    #[serde(default, skip_serializing_if = "flagset_empty")]
    pub flags: FlagSet,
    /// Sorted by name so that snapshot output is byte-for-byte reproducible,
    /// which the journal integrity checks depend on.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, Attr>,
    #[serde(with = "time::serde::rfc3339")]
    pub created: OffsetDateTime,
}

fn is_nothing(d: &Dbref) -> bool {
    *d == Dbref::NOTHING
}

fn flagset_empty(f: &FlagSet) -> bool {
    f.is_empty()
}

impl Object {
    /// A bare object with no attributes. Callers go through the world's create
    /// path, which also applies the attribute registry's defaults.
    pub fn new(id: Dbref, otype: ObjType, name: impl Into<String>, owner: Dbref) -> Self {
        Object {
            id,
            otype,
            name: name.into(),
            aliases: Vec::new(),
            owner,
            location: Dbref::NOTHING,
            destination: Dbref::NOTHING,
            home: Dbref::NOTHING,
            contents: Vec::new(),
            exits: Vec::new(),
            flags: FlagSet::EMPTY,
            attrs: BTreeMap::new(),
            created: OffsetDateTime::now_utc(),
        }
    }

    /// How near a typed name came to one of the names this thing answers to.
    ///
    /// `None` when it did not reach it at all. The nearest of every name and
    /// alias, so a thing called `Brass Lamp` with the alias `lamp` is reached
    /// exactly by the alias rather than approximately by the name.
    pub fn how_close(&self, name: &str) -> Option<Closeness> {
        let want = name.trim().to_lowercase();
        if want.is_empty() {
            return None;
        }
        let mut best: Option<Closeness> = None;
        for candidate in self.all_names() {
            // Folded once per name rather than compared byte by byte. The
            // hand-rolled version this replaces sliced `word[..want.len()]`,
            // which panics when that lands inside a character: a thing whose
            // name began with an accented letter and somebody typing one
            // letter at it was enough to bring the command down.
            let candidate = candidate.to_lowercase();
            let near = if candidate == want {
                Closeness::Exact
            } else if candidate.split_whitespace().any(|word| word.starts_with(&want)) {
                Closeness::Start
            } else if candidate.contains(&want) {
                Closeness::Inside
            } else {
                continue;
            };
            best = Some(best.map_or(near, |had| had.min(near)));
            if best == Some(Closeness::Exact) {
                break;
            }
        }
        best
    }

    /// Does this object answer to `name`? Matches the name or any alias,
    /// case-insensitively. This is how `north`, `n` and `Oak Door` all reach
    /// the same exit.
    pub fn matches_name(&self, name: &str) -> bool {
        self.how_close(name) == Some(Closeness::Exact)
    }

    /// Every name this object answers to, primary name first.
    pub fn all_names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    pub fn attr(&self, name: &str) -> Option<&Attr> {
        self.attrs.get(&canon_attr_name(name))
    }

    pub fn attr_value(&self, name: &str) -> Option<&str> {
        self.attr(name).map(|a| a.value.as_str())
    }

    pub fn has_flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    /// How this object is written in logs and wizard listings: `Name(#7R)`.
    /// Consumed by `@examine` in step 8.2.
    #[allow(dead_code)]
    pub fn dbref_name(&self) -> String {
        format!("{}(#{}{})", self.name, self.id.as_i64(), self.otype.tag())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(otype: ObjType, name: &str) -> Object {
        Object::new(Dbref(7), otype, name, Dbref::GOD)
    }

    #[test]
    fn dbref_displays_and_parses() {
        assert_eq!(Dbref(12).to_string(), "#12");
        assert_eq!("#12".parse::<Dbref>().unwrap(), Dbref(12));
        // A bare number is accepted too, so commands can take either form.
        assert_eq!("12".parse::<Dbref>().unwrap(), Dbref(12));
        assert_eq!(" #12 ".parse::<Dbref>().unwrap(), Dbref(12));
        assert!("north".parse::<Dbref>().is_err());
    }

    #[test]
    fn nothing_is_not_a_valid_reference() {
        assert!(!Dbref::NOTHING.is_valid());
        assert_eq!(Dbref::NOTHING.index(), None);
        assert!(Dbref(0).is_valid());
        assert_eq!(Dbref(3).index(), Some(3));
    }

    #[test]
    fn bootstrap_dbrefs_are_fixed() {
        assert_eq!(Dbref::MASTER.as_i64(), 0);
        assert_eq!(Dbref::GOD.as_i64(), 1);
        assert_eq!(Dbref::LIMBO.as_i64(), 2);
    }

    #[test]
    fn objtype_names_round_trip() {
        for t in [ObjType::Room, ObjType::Player, ObjType::Thing, ObjType::Exit] {
            assert_eq!(t.name().parse::<ObjType>().unwrap(), t);
        }
        assert_eq!("CHARACTER".parse::<ObjType>().unwrap(), ObjType::Player);
        assert_eq!("Object".parse::<ObjType>().unwrap(), ObjType::Thing);
        assert!("dragon".parse::<ObjType>().is_err());
    }

    #[test]
    fn only_exits_are_not_containers() {
        assert!(ObjType::Room.is_container());
        assert!(ObjType::Player.is_container());
        assert!(ObjType::Thing.is_container());
        assert!(!ObjType::Exit.is_container());
    }

    #[test]
    fn flags_set_clear_and_list_by_name() {
        let mut f = FlagSet::EMPTY;
        assert!(f.is_empty());
        f.set("abode").unwrap();
        f.set("DARK").unwrap();
        assert!(f.contains("ABODE"));
        assert!(f.contains("dark"));
        assert_eq!(f.names(), vec!["ABODE", "DARK"]);
        assert_eq!(f.to_string(), "ABODE DARK");
        f.clear("Abode").unwrap();
        assert!(!f.contains("ABODE"));
        assert!(f.contains("DARK"));
    }

    #[test]
    fn unknown_flag_names_are_rejected() {
        let mut f = FlagSet::EMPTY;
        assert!(f.set("SPARKLY").is_err());
        assert!(!f.contains("SPARKLY"));
    }

    #[test]
    fn flag_bits_are_distinct() {
        let mut seen = std::collections::HashSet::new();
        for (name, bit) in FLAG_NAMES {
            assert!(bit.is_power_of_two(), "{name} is not a single bit");
            assert!(seen.insert(*bit), "{name} reuses a bit");
        }
    }

    #[test]
    fn attr_flags_compose() {
        let f = AttrFlags::EMPTY.with(AttrFlags::INTERNAL);
        assert!(f.is_internal());
        assert!(!f.is_locked());
        let f = f.with(AttrFlags::LOCKED);
        assert!(f.is_internal() && f.is_locked());
        assert!(!f.without(AttrFlags::INTERNAL).is_internal());
    }

    #[test]
    fn attribute_names_are_case_insensitive() {
        let mut o = sample(ObjType::Thing, "Lamp");
        o.attrs
            .insert(canon_attr_name("desc"), Attr::new("a brass lamp", Dbref::GOD));
        assert_eq!(o.attr_value("DESC"), Some("a brass lamp"));
        assert_eq!(o.attr_value("Desc"), Some("a brass lamp"));
        assert_eq!(o.attr_value("desc"), Some("a brass lamp"));
        assert_eq!(o.attr_value("missing"), None);
    }

    #[test]
    fn reserved_namespace_is_the_underscore_prefix() {
        assert!(is_reserved_attr_name("_last_host"));
        assert!(is_reserved_attr_name("_PROFILES"));
        assert!(!is_reserved_attr_name("desc"));
        // Canonicalization preserves the marker.
        assert_eq!(canon_attr_name("_last_host"), "_LAST_HOST");
    }

    #[test]
    fn name_matching_covers_aliases_and_ignores_case() {
        let mut e = sample(ObjType::Exit, "Oak Door");
        e.aliases = vec!["door".into(), "north".into(), "n".into()];
        assert!(e.matches_name("oak door"));
        assert!(e.matches_name("NORTH"));
        assert!(e.matches_name(" n "));
        assert!(!e.matches_name("south"));
        // An empty request must not match a thing with an empty alias.
        assert!(!e.matches_name(""));
        assert_eq!(
            e.all_names().collect::<Vec<_>>(),
            vec!["Oak Door", "door", "north", "n"]
        );
    }

    #[test]
    fn dbref_name_is_the_wizard_listing_form() {
        let r = Object::new(Dbref(7), ObjType::Room, "Library", Dbref::GOD);
        assert_eq!(r.dbref_name(), "Library(#7R)");
        let p = Object::new(Dbref(1), ObjType::Player, "God", Dbref::GOD);
        assert_eq!(p.dbref_name(), "God(#1P)");
    }

    #[test]
    fn every_object_type_round_trips_through_json() {
        for otype in [ObjType::Room, ObjType::Player, ObjType::Thing, ObjType::Exit] {
            let mut o = sample(otype, "Subject");
            o.aliases = vec!["subj".into()];
            o.location = Dbref::LIMBO;
            o.destination = if otype == ObjType::Exit {
                Dbref(9)
            } else {
                Dbref::NOTHING
            };
            o.home = Dbref::LIMBO;
            o.contents = vec![Dbref(4)];
            o.exits = vec![Dbref(5)];
            o.flags.set("DARK").unwrap();
            o.attrs
                .insert("DESC".into(), Attr::new("a thing", Dbref::GOD));
            o.attrs
                .insert("_LAST_HOST".into(), Attr::internal("10.0.0.1", Dbref::GOD));

            let json = serde_json::to_string(&o).unwrap();
            let back: Object = serde_json::from_str(&json).unwrap();
            assert_eq!(o, back, "round trip failed for {otype}");
        }
    }

    #[test]
    fn empty_fields_are_omitted_from_serialized_form() {
        // Snapshots hold every object in the world, so the common case of a
        // plain object must not pay for fields it does not use.
        let o = sample(ObjType::Thing, "Rock");
        let json = serde_json::to_string(&o).unwrap();
        for absent in [
            "aliases",
            "destination",
            "home",
            "contents",
            "exits",
            "flags",
            "attrs",
        ] {
            assert!(!json.contains(absent), "{absent} should be omitted: {json}");
        }
        assert_eq!(o, serde_json::from_str::<Object>(&json).unwrap());
    }

    #[test]
    fn attribute_order_is_deterministic() {
        // Snapshot output must be reproducible for the journal integrity checks.
        let mut a = sample(ObjType::Thing, "Rock");
        let mut b = sample(ObjType::Thing, "Rock");
        b.created = a.created;
        for (k, v) in [("ZED", "z"), ("ALPHA", "a"), ("MID", "m")] {
            a.attrs.insert(k.into(), Attr::new(v, Dbref::GOD));
        }
        for (k, v) in [("MID", "m"), ("ZED", "z"), ("ALPHA", "a")] {
            b.attrs.insert(k.into(), Attr::new(v, Dbref::GOD));
        }
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }
}
