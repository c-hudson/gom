//! What a graphical client is shown of the room it is standing in.
//!
//! The desktop needs more than the prose `look` prints: it needs the room's
//! identity, its background, and one entry per object so each can become an
//! icon. This module builds that, and nothing else decides what a browser sees.
//!
//! The same visibility rules apply as to `look` — a DARK room keeps its
//! contents to itself, and a DARK object is not listed — because a graphical
//! client must not be able to see what a terminal cannot.

use serde::Serialize;
use serde_json::Value;

use crate::db::attr;
use crate::db::grid::{self, Direction};
use crate::db::object::{Dbref, ObjType};
use crate::db::world::World;
use crate::perm;
use crate::session::Presence;

/// One thing in the room, as an icon.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IconView {
    pub dbref: i64,
    pub name: String,
    /// `player` or `thing`; exits are listed separately.
    pub kind: &'static str,
    /// Image for the icon, or empty to let the page draw a default.
    ///
    /// A picture object with no icon of its own uses its picture, scaled down
    /// by the page. That is what the design asks for, and doing it in the
    /// browser rather than on the server means no second copy of every image
    /// to keep, invalidate and serve.
    pub icon: String,
    /// Edge length in pixels the owner asked for.
    pub size: u32,
    /// How the picture is framed inside that square.
    #[serde(flatten)]
    pub frame: Frame,
    /// Where this sits on the desktop, if anybody has placed it.
    ///
    /// On the object rather than on each person looking, so a room arranged by
    /// one person is arranged for everybody in it. `None` means nobody has
    /// moved it and the page may put it where it likes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Spot>,
    /// True for the viewer's own icon, which never folds into a crowd.
    pub is_self: bool,
    /// A picture object shows its picture rather than stats when opened.
    pub is_picture: bool,
    /// Opening it shows what is inside — a folder or a gallery — so something
    /// dropped on the icon goes in, as it would dropped on the open window.
    pub folder: bool,
    /// Whether anyone is at the keyboard.
    ///
    /// A disconnected character does not leave the room — their body stays
    /// where it was — so the desktop shows them dimmed rather than removing
    /// them. Always true for things, which are never awake or asleep.
    pub connected: bool,
    /// When this arrived where it is, so the desktop can arrange icons by it.
    ///
    /// RFC 3339, which sorts correctly as text. Empty for anything that has
    /// not moved since the world was made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arrived: String,
    /// Whether this viewer may destroy it from its icon. See [`deletable`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deletable: bool,
}

/// Whether somebody may destroy a thing from its icon.
///
/// The same two questions `@destroy` asks — may they run it, and may they
/// destroy this — because that is what the menu runs, and offering something
/// the command would then refuse is a menu that lies. A thing only: a
/// character is never offered, however much somebody controls it. Destroying a
/// person is a decision for the command line, where it has to be typed out.
fn deletable(world: &World, viewer: Dbref, object: &crate::db::object::Object) -> bool {
    object.otype == ObjType::Thing
        && perm::may_run(world, viewer, "@destroy")
        && crate::cmd::may_destroy(world, viewer, object.id)
}

/// One way out.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExitView {
    pub dbref: i64,
    pub name: String,
    /// The cardinal direction, which the grid guarantees every exit answers to.
    pub dir: Option<&'static str>,
}

/// How many people a room shows individually before it starts consolidating.
#[derive(Debug, Clone, Copy)]
pub struct CrowdRules {
    /// Above this many people, the room begins to consolidate.
    pub before_crowd: usize,
    /// How many of the least idle keep an icon of their own.
    pub individual: usize,
    /// Faces drawn on the crowd icon itself.
    pub thumbnails: usize,
}

impl Default for CrowdRules {
    fn default() -> Self {
        CrowdRules::from(&crate::config::World::default())
    }
}

impl From<&crate::config::World> for CrowdRules {
    fn from(world: &crate::config::World) -> Self {
        CrowdRules {
            before_crowd: world.icons_before_crowd,
            individual: world.crowd_individual,
            thumbnails: world.crowd_thumbnails,
        }
    }
}

/// The people a room has folded together.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CrowdView {
    /// How many are in it.
    pub count: usize,
    /// The faces drawn on the icon: the most recent arrivals among them.
    pub faces: Vec<IconView>,
    /// Everyone in it, for the window that opens on a double-click.
    pub members: Vec<IconView>,
}

/// Everything the desktop draws for one room.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RoomView {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub dbref: i64,
    pub name: String,
    pub desc: String,
    /// Background image, or empty until step 3.8 assigns one.
    pub background: String,
    /// How that background is framed.
    #[serde(flatten)]
    pub frame: Frame,
    /// Whether the viewer may change the room they are standing in.
    ///
    /// Carried so the desktop's own right-click can offer the room's
    /// properties to whoever can act on them, and not to everybody else.
    pub mine: bool,
    /// Everyone standing here, newest arrival first — the order the world
    /// window's title bar reads them in.
    ///
    /// Everybody, including anyone the crowd has folded: the strip shows as
    /// many as fit and counts the rest, and which of them fit is a question
    /// about pixels that only the page can answer.
    pub people: Vec<IconView>,
    /// Everything else here, in the order this viewer asked for.
    ///
    /// People and things travel apart because they are drawn in two different
    /// places — the title bar and the desktop — and the page used to take one
    /// list and make these two out of it, filtering the players out of the
    /// icons and adding the folded ones back for the faces.
    pub things: Vec<IconView>,
    /// Present when the room holds more people than it will show separately.
    pub crowd: Option<CrowdView>,
    pub exits: Vec<ExitView>,
}

/// One attribute, as the detail window shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AttributeView {
    pub name: String,
    pub value: String,
    /// What it is for, from the registry, or empty for one a builder invented.
    pub about: &'static str,
    /// Whether this viewer may change it.
    pub editable: bool,
    /// Which editor the page should offer: `text`, `line`, `number`, `yesno`
    /// or `choice`. Taken from the registry, so adding an attribute there gives
    /// it the right editor everywhere without the page knowing it exists.
    pub editor: &'static str,
    /// Which *window* it opens in: `value`, `picture` or `script`.
    ///
    /// A different question from `editor`, which is the shape of the box. The
    /// page used to answer this one itself, from its own list of which
    /// attributes describe a picture.
    pub opens: &'static str,
    /// For a number, the range it must fall in.
    pub least: Option<i64>,
    pub most: Option<i64>,
    /// For a choice, what may be chosen.
    pub choices: Vec<&'static str>,
    /// Whether this is a picture the server could write a description of.
    ///
    /// Only ever true where `opens` is `picture`. It is sent per row rather
    /// than once for the object because the offer belongs on the thing it is
    /// about: a room's `BACKGROUND` is a picture sitting in the settings table,
    /// and right-clicking it used to offer to edit it and nothing else — while
    /// the very same picture, shown at the top of the same window, offered to
    /// have it described.
    pub described: bool,
}

/// One tab along the top of a person's or a place's window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PaneView {
    pub key: &'static str,
    pub label: &'static str,
}

/// Which tabs a window gets, and what they are called.
///
/// Decided here because it is a question about the *object*: a place is not
/// allowed to do anything, so it has no profiles to list, and it does not
/// carry what is in it — people are standing in it — so the word is Contents
/// rather than Inventory. The page used to hold both lists and choose between
/// them, which is two tables about the world kept in a browser.
pub fn panes_of(kind: &str) -> Vec<PaneView> {
    let mut panes = vec![
        PaneView {
            key: "contents",
            label: if kind == "room" { "Contents" } else { "Inventory" },
        },
        PaneView {
            key: "properties",
            label: "Properties",
        },
    ];
    if kind != "room" {
        panes.push(PaneView {
            key: "profiles",
            label: "Profiles",
        });
    }
    panes.push(PaneView {
        key: "history",
        label: "History",
    });
    panes
}

/// What is shown when an object is opened.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ObjectView {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub dbref: i64,
    pub name: String,
    pub what: &'static str,
    pub owner: String,
    pub icon: String,
    pub size: u32,
    /// How the picture is framed. The properties window opens with it, large.
    #[serde(flatten)]
    pub frame: Frame,
    /// A picture object shows this and nothing else.
    pub picture: String,
    /// Which attribute the picture above came out of.
    ///
    /// A room's is `BACKGROUND` and everything else's is `PICTURE`. The page
    /// used to say `PICTURE` whatever it was looking at, which was harmless
    /// while only things had one and wrong the moment a room's was drawn: the
    /// right-click on it would have offered to edit an attribute the room does
    /// not have.
    pub picture_attr: &'static str,
    /// Whether there is a stored picture behind it — one with bytes in the
    /// blob store, rather than a painting that shipped with the server.
    ///
    /// Only a stored one can be handed to something that looks at pictures, so
    /// this is what decides whether a description can be asked for. Decided
    /// here rather than guessed at from the URL, which is the sort of rule that
    /// has to be kept in step by hand and is not.
    pub describable: bool,
    pub is_picture: bool,
    /// Which of the eight windows this is: the page draws from this rather
    /// than working it out from the fields, so what it shows and what the
    /// object says it is can never disagree.
    pub view: &'static str,
    /// The tabs along the top, for the two windows that have any.
    ///
    /// Empty for the rest, which is how the page knows there is no row to
    /// draw rather than by asking which kind of window it is holding.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub panes: Vec<PaneView>,
    /// What is written on it, for a note. Falls back to the description, so a
    /// sign written before there was anywhere else to put the words still reads.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// For a note: what is written a line at a time, whether each line has a
    /// box, and what this viewer may do with it. See [`crate::net::notes`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<crate::net::notes::NoteView>,
    pub desc: String,
    /// A description written from the picture, waiting to be accepted.
    ///
    /// Its own field rather than a row in `attributes`, and not because that
    /// would have been hard: `_CAPTION` is internal, and internal attributes
    /// are kept out of that table on purpose. This is not a setting anyway —
    /// it is a question being put to somebody, with two answers.
    ///
    /// Only sent to whoever may change the object, which is the only person who
    /// can answer it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caption: String,
    pub attributes: Vec<AttributeView>,
    pub contents: Vec<IconView>,
    /// Whether anyone is at the keyboard, for a character.
    pub connected: bool,
    /// How long they have been quiet, for a character.
    pub idle: String,
    /// Whether the viewer may change this object at all.
    pub mine: bool,
    /// The other names this answers to.
    ///
    /// Carried so that renaming from the window cannot quietly destroy them.
    /// `@name` takes the name and the aliases together — omitting the aliases
    /// clears them, and it is the only way to clear them — so a page that sent
    /// the name alone would take a lamp called `Lamp;lantern;lamp` and leave
    /// it answering to one word.
    pub aliases: Vec<String>,
    /// The profiles this character holds, for the section that lists them.
    ///
    /// Empty for anything that is not a person, and for a viewer with no
    /// business knowing — which is everybody except the person themselves and
    /// whoever may look at profiles at all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    /// Whether this viewer may hand this person a profile, or take one back.
    ///
    /// Narrower than `mine`: a wizard may edit somebody's settings and still
    /// may not decide what they are allowed to do. Sent so the page can leave
    /// the gesture out rather than offering a drag that is always refused.
    pub may_assign: bool,
    /// Whether this window should offer to change a password.
    ///
    /// Only ever true on your own window, and only when you are allowed to run
    /// the command — a guest cannot, and a control that refuses when pressed
    /// is worse than one that is not there.
    pub may_change_password: bool,
}

/// A place on the desktop, in the page's own pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Spot {
    pub x: i64,
    pub y: i64,
}

impl Spot {
    /// Where an object has been put, if anywhere.
    ///
    /// Both or neither: half a position is not a position, and a page handed
    /// one would have to invent the other.
    pub fn of(object: &crate::db::object::Object) -> Option<Spot> {
        let read = |name: &str| object.attr_value(name).and_then(|v| v.parse::<i64>().ok());
        match (read("_DX"), read("_DY")) {
            (Some(x), Some(y)) if x >= 0 && y >= 0 => Some(Spot { x, y }),
            _ => None,
        }
    }
}

/// The lattice a desktop lays its icons out on.
///
/// The numbers are what the page draws with: a step of 96 pixels, the first
/// column 20 in from the left, the first row 15 down — level with the top of
/// the icon column, which starts at the very top of the desktop — and 140 kept
/// clear at the bottom for the input. They lived in the page, which is where
/// they are used; where a *newly arrived* icon goes is the room's business,
/// and answering that needs them here.
///
/// The first row was 90 down, under a title bar the desktop no longer has.
/// Nothing could be put in the top row, and the first thing placed in a room
/// moved every icon in its column down a row to meet the grid.
pub const GRID_STEP: i64 = 96;
pub const GRID_TOP: i64 = 15;
pub const GRID_LEFT: i64 = 20;
pub const GRID_BOTTOM: i64 = 140;

/// A desktop, as big as the browser drawing it says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desk {
    pub width: i64,
    pub height: i64,
}

impl Default for Desk {
    /// What a desktop is taken to be before any browser has said.
    ///
    /// Somewhere has to be picked: a world may have nobody in it with a screen
    /// at all — everyone at a terminal, or a thing dropped by a script — and a
    /// newcomer still has to be put somewhere. A shape near the middle of what
    /// people use, and the page pulls anything off the edge back on before it
    /// draws it, so being wrong here costs a tidier arrangement rather than a
    /// lost icon.
    fn default() -> Self {
        Desk {
            width: 1280,
            height: 800,
        }
    }
}

impl Desk {
    /// How many icons fit down one column.
    fn per_column(&self) -> i64 {
        ((self.height - GRID_TOP - GRID_BOTTOM) / GRID_STEP).max(1)
    }

    /// And how many columns across.
    fn across(&self) -> i64 {
        ((self.width - GRID_LEFT) / GRID_STEP).max(1)
    }

    /// How many slots there are altogether.
    pub fn slots(&self) -> i64 {
        self.per_column() * self.across()
    }

    /// Where the nth slot is, filling a column before starting the next.
    pub fn slot_at(&self, index: i64) -> Spot {
        let down = self.per_column();
        Spot {
            x: GRID_LEFT + (index / down) * GRID_STEP,
            y: GRID_TOP + (index % down) * GRID_STEP,
        }
    }
}

/// The square an icon takes up, which is its own size and not one grid step.
///
/// `ICON_SIZE` goes to 512, so something large covers several slots and the
/// ones beside it are not free. Twelve pixels of padding, which is what the
/// stylesheet leaves around one.
fn icon_box(at: Spot, size: u32) -> (i64, i64, i64) {
    let edge = GRID_STEP.max(i64::from(size.max(1)) + 12);
    (at.x, at.y, edge)
}

fn boxes_overlap(a: (i64, i64, i64), b: (i64, i64, i64)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.2 && b.1 < a.1 + a.2
}

/// The point on the lattice nearest a position: whole steps from where the
/// grid begins, and never before it.
pub fn snapped(x: i64, y: i64) -> Spot {
    let step = |value: i64, origin: i64| {
        let steps = ((value - origin) as f64 / GRID_STEP as f64).round().max(0.0) as i64;
        origin + steps * GRID_STEP
    };
    Spot {
        x: step(x, GRID_LEFT),
        y: step(y, GRID_TOP),
    }
}

/// Where the first row was before it moved to the top of the desktop.
const OLD_GRID_TOP: i64 = 90;

/// Move every icon's place onto the grid as it is now, once, after the grid
/// itself has moved.
///
/// Places are written down in pixels, so moving the grid leaves every room
/// arranged on the old one a fixed distance off the new one. Moved by that
/// distance rather than snapped to the nearest new row: the old first row
/// snapped to the nearest would land on the second, which is the very thing
/// the move was for.
///
/// The master room remembers which grid the places were written for, so this
/// happens once and never again — moving them a second time would move every
/// arrangement off the grid it has just been put on.
pub fn move_to_current_grid(world: &mut World) -> usize {
    let written_for = world
        .attr_value(Dbref::MASTER, "_GRID_TOP")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(OLD_GRID_TOP);
    if written_for == GRID_TOP {
        return 0;
    }
    let shift = GRID_TOP - written_for;
    let placed: Vec<(Dbref, Spot)> = world
        .iter()
        .filter_map(|o| Spot::of(o).map(|at| (o.id, at)))
        .collect();
    let mut moved = 0;
    for (id, was) in placed {
        let at = snapped(was.x, was.y + shift);
        if at != was {
            let _ = world.set_attr_internal(id, "_DX", at.x.to_string());
            let _ = world.set_attr_internal(id, "_DY", at.y.to_string());
            moved += 1;
        }
    }
    if world.exists(Dbref::MASTER) {
        let _ = world.set_attr_internal(Dbref::MASTER, "_GRID_TOP", GRID_TOP.to_string());
    }
    moved
}

/// How far out to look for a free slot before settling for a shared one.
const FARTHEST_RING: i64 = 64;

/// Where something being put down at `wanted` actually goes: there, if
/// nothing else placed in the room covers it, or the nearest slot nothing
/// does.
///
/// Nearest by distance, looked for in rings around the place asked for, so a
/// thing dropped on another lands beside it rather than somewhere in the first
/// column. `ignore` is things whose own places do not count — the rest of a
/// batch being placed in one gesture, whose old places are about to be given
/// up. If every slot within reach is taken, it goes where it was asked to.
pub fn free_spot_near(
    world: &World,
    room: Dbref,
    moving: Dbref,
    wanted: Spot,
    ignore: &[Dbref],
) -> Spot {
    let size = icon_size(world, moving);
    let taken: Vec<(i64, i64, i64)> = world
        .get(room)
        .map(|r| {
            r.contents
                .iter()
                .copied()
                .filter(|id| *id != moving && !ignore.contains(id))
                .filter(|id| world.is_type(*id, ObjType::Thing))
                .filter_map(|id| {
                    world
                        .get(id)
                        .and_then(Spot::of)
                        .map(|at| icon_box(at, icon_size(world, id)))
                })
                .collect()
        })
        .unwrap_or_default();
    let free = |at: Spot| !taken.iter().any(|other| boxes_overlap(icon_box(at, size), *other));
    if free(wanted) {
        return wanted;
    }
    let column = (wanted.x - GRID_LEFT) / GRID_STEP;
    let row = (wanted.y - GRID_TOP) / GRID_STEP;
    for ring in 1..=FARTHEST_RING {
        let mut best: Option<(i64, Spot)> = None;
        for across in -ring..=ring {
            for down in -ring..=ring {
                if across.abs().max(down.abs()) != ring {
                    continue;
                }
                let (c, r) = (column + across, row + down);
                if c < 0 || r < 0 {
                    continue;
                }
                let at = Spot {
                    x: GRID_LEFT + c * GRID_STEP,
                    y: GRID_TOP + r * GRID_STEP,
                };
                let distance = across * across + down * down;
                if best.is_none_or(|(nearest, _)| distance < nearest) && free(at) {
                    best = Some((distance, at));
                }
            }
        }
        if let Some((_, at)) = best {
            return at;
        }
    }
    wanted
}

/// Where a newcomer goes: the first slot with nothing already in it.
///
/// The nearest one to where the grid starts, so a hole left by something that
/// has gone is filled before the arrangement grows. Bounded by how many slots
/// there are *plus* how many are being placed, because stopping at the slot
/// count would leave everything past it holding the same position — which is
/// stacking, the very thing this exists to avoid.
fn free_slot(desk: &Desk, taken: &[(i64, i64, i64)], size: u32, limit: i64) -> Spot {
    let mut slot = 0;
    loop {
        let at = desk.slot_at(slot);
        if slot >= limit || !taken.iter().any(|box_| boxes_overlap(icon_box(at, size), *box_)) {
            return at;
        }
        slot += 1;
    }
}

/// Give everything in a room that has no place on the desktop one.
///
/// Only once something *has* been placed. With an empty layout the icon column
/// is the arrangement — it neither overlaps nor needs help — and putting the
/// first arrival at a grid position would quietly turn every room into a
/// placed one.
///
/// Answers how many were given a place, which is how the caller knows whether
/// anything changed.
///
/// This used to be the page's: it worked out the slot, drew the icon there
/// immediately, and *then* told the room, because a round trip is exactly as
/// long as somebody walking into a room. Done here it is not a round trip at
/// all — the position arrives with the room that needed it.
pub fn place_newcomers(world: &mut World, room: Dbref, desk: Desk) -> usize {
    let Some(here) = world.get(room) else {
        return 0;
    };
    let things: Vec<Dbref> = here
        .contents
        .iter()
        .copied()
        .filter(|id| world.is_type(*id, ObjType::Thing))
        .collect();

    let mut taken: Vec<(i64, i64, i64)> = Vec::new();
    let mut homeless: Vec<Dbref> = Vec::new();
    for id in &things {
        let Some(object) = world.get(*id) else {
            continue;
        };
        match Spot::of(object) {
            Some(at) => taken.push(icon_box(at, icon_size(world, *id))),
            None => homeless.push(*id),
        }
    }
    if taken.is_empty() || homeless.is_empty() {
        return 0;
    }

    let limit = desk.slots() + homeless.len() as i64;
    let mut placed = 0;
    for id in homeless {
        let size = icon_size(world, id);
        let at = free_slot(&desk, &taken, size, limit);
        taken.push(icon_box(at, size));
        let _ = world.set_attr_internal(id, "_DX", at.x.to_string());
        let _ = world.set_attr_internal(id, "_DY", at.y.to_string());
        placed += 1;
    }
    placed
}

/// How an object's picture is cropped and centred when it is drawn.
///
/// Not a crop: nothing is cut from the picture, and these can be changed back.
/// The page turns them into `background-size` and `background-position`, which
/// is what every icon already used — so framing needed storing and carrying,
/// not implementing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Frame {
    /// Percent. 100 fits the whole picture in; 200 shows half of it, twice the
    /// size.
    pub zoom: u32,
    /// Which part to keep in view when it is cropped, 0–100 each way.
    pub focus_x: u32,
    pub focus_y: u32,
}

impl Frame {
    /// The whole picture, centred: what an object that has never been framed
    /// looks like, and what Reset goes back to.
    pub const PLAIN: Frame = Frame {
        zoom: 100,
        focus_x: 50,
        focus_y: 50,
    };

    fn of(object: &crate::db::object::Object) -> Frame {
        let read = |name: &str, fallback: u32| {
            object
                .attr_value(name)
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(fallback)
        };
        Frame {
            zoom: read("ZOOM", Frame::PLAIN.zoom),
            focus_x: read("FOCUS_X", Frame::PLAIN.focus_x),
            focus_y: read("FOCUS_Y", Frame::PLAIN.focus_y),
        }
    }
}

/// Default icon size when an object has not been given one.
const DEFAULT_ICON_SIZE: u32 = 64;

fn icon_size(world: &World, id: Dbref) -> u32 {
    world
        .attr_value(id, "ICON_SIZE")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_ICON_SIZE)
}

/// Build the room a player is standing in, as their client should see it.
///
/// Returns `None` when the viewer is nowhere — which happens between being
/// turned out of a destroyed room and being sent home.
#[cfg(test)]
pub fn room_view(world: &World, presence: &Presence, viewer: Dbref) -> Option<RoomView> {
    room_view_with(world, presence, viewer, CrowdRules::default())
}

/// When someone arrived where they are now, for choosing which faces to show.
fn arrived_at(world: &World, who: Dbref) -> String {
    let stamped = world.attr_value(who, "_ARRIVED").unwrap_or_default();
    if !stamped.is_empty() {
        return stamped.to_string();
    }
    // Only a character walking in stamps an arrival. A thing was put here by
    // somebody, and the nearest honest answer for when is when it was made —
    // which is better than calling it the dawn of the world, and better than
    // stamping every `move_to`, since that primitive also runs when the world
    // is rebuilt from its log and would then record the time of the replay
    // rather than the time of the move.
    world
        .get(who)
        .and_then(|o| {
            o.created
                .format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

pub fn room_view_with(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    rules: CrowdRules,
) -> Option<RoomView> {
    let here = world.get(viewer)?.location;
    let room = world.get(here)?;
    // Not only a room. Somebody who has climbed inside a thing is somewhere,
    // and the desktop has to say where — the alternative is not an empty
    // screen but a stale one, still showing the room they left with their own
    // icon standing in it, because `push_views` skips a view that is `None`.
    if !room.otype.is_container() {
        return None;
    }

    let dark = room.has_flag("DARK");

    let standing_here: Vec<IconView> = room
        .contents
        .iter()
        .filter_map(|id| world.get(*id))
        // A DARK room hides everyone but the viewer, who can always see
        // themselves; a DARK object hides always.
        .filter(|o| (!dark || o.id == viewer) && !o.has_flag("DARK"))
        .filter(|o| matches!(o.otype, ObjType::Player | ObjType::Thing))
        // A character nobody is connected to is not in the room. Their body is
        // still there — `examine` on the room shows it, and it is still
        // somewhere to walk back into — but a room full of sleepers is a room
        // that looks busy and is empty, and standing among people who are not
        // there is worse than standing alone.
        //
        // The viewer is always drawn: you are here whatever anybody else is.
        .filter(|o| {
            o.id == viewer || o.otype != ObjType::Player || presence.is_connected(o.id)
        })
        .map(|o| IconView {
            dbref: o.id.as_i64(),
            name: o.name.clone(),
            kind: if o.otype == ObjType::Player {
                "player"
            } else {
                "thing"
            },
            icon: icon_for(world, o),
            size: icon_size(world, o.id),
            frame: Frame::of(o),
            at: Spot::of(o),
            is_self: o.id == viewer,
            is_picture: is_picture(o),
            folder: holds_things(world, o.id),
            connected: o.otype != ObjType::Player || presence.is_connected(o.id),
            arrived: arrived_at(world, o.id),
            deletable: deletable(world, viewer, o),
        })
        .collect();

    // A room with more people in it than it will show separately keeps the
    // least idle as they are and folds the rest into one icon. Which of them
    // that is changes as people speak and fall quiet, so the grouping is
    // worked out afresh each time the room is drawn — but only the *grouping*
    // travels, never the idle times themselves, or the room would be redrawn
    // every second for nobody's benefit.
    let standing: Vec<Dbref> = standing_here
        .iter()
        .filter(|c| c.kind == "player")
        .map(|c| Dbref::new(c.dbref))
        .collect();

    let mut crowd = None;
    if standing.len() > rules.before_crowd && rules.individual < standing.len() {
        let mut keep: Vec<Dbref> = presence.by_idleness(&standing);
        // Anyone not connected has no idleness to sort by, and is folded in
        // behind those who have.
        for person in &standing {
            if !keep.contains(person) {
                keep.push(*person);
            }
        }
        // The viewer always keeps their own icon: a crowded room must never
        // fold someone away from themselves.
        let mut individual: Vec<Dbref> =
            keep.iter().copied().take(rules.individual).collect();
        if !individual.contains(&viewer) && standing.contains(&viewer) {
            individual.push(viewer);
        }

        let mut members: Vec<IconView> = standing_here
            .iter()
            .filter(|c| c.kind == "player" && !individual.contains(&Dbref::new(c.dbref)))
            .cloned()
            .collect();

        if !members.is_empty() {
            // The faces on the icon are the most recent arrivals among those
            // folded in, which is what makes it worth glancing at.
            let mut newest = members.clone();
            newest.sort_by(|a, b| {
                arrived_at(world, Dbref::new(b.dbref))
                    .cmp(&arrived_at(world, Dbref::new(a.dbref)))
                    .then(a.dbref.cmp(&b.dbref))
            });
            newest.truncate(rules.thumbnails);
            members.sort_by(|a, b| a.name.cmp(&b.name));

            crowd = Some(CrowdView {
                count: members.len(),
                faces: newest,
                members,
            });
        }
    }

    // Two lists rather than one, because they are drawn in two places. Nothing
    // is taken out of `people` for having been folded: the strip shows as many
    // as fit and counts the rest, and how many fit is a question about the
    // width of somebody's window.
    let mut people: Vec<IconView> = Vec::new();
    let mut things: Vec<IconView> = Vec::new();
    for icon in standing_here {
        if icon.kind == "player" {
            people.push(icon);
        } else {
            things.push(icon);
        }
    }
    // Who is here reads newest first, always: the strip is about who has just
    // walked in. What is here reads in whichever order this viewer asked for.
    people.sort_by(newest_first);
    match arrange_of(world, viewer) {
        // Case-folded rather than collated: the answer has to be the same
        // every time it is asked, because a room whose order wobbled would be
        // sent again every time it was built.
        "name" => things.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.dbref.cmp(&b.dbref))
        }),
        "arrival" => things.sort_by(newest_first),
        // The order they came into existence, said plainly rather than left to
        // however the room happens to hold its contents.
        _ => things.sort_by_key(|c| c.dbref),
    }

    let exits = room
        .exits
        .iter()
        .filter_map(|id| world.get(*id))
        .filter(|e| !e.has_flag("DARK"))
        .map(|e| ExitView {
            dbref: e.id.as_i64(),
            name: e.name.clone(),
            dir: grid::direction_of(world, e.id).map(Direction::name),
        })
        .collect();

    Some(RoomView {
        kind: "room",
        dbref: here.as_i64(),
        name: room.name.clone(),
        // Stripped rather than rendered. The text window draws colour; the
        // desktop's panels draw a description as part of a window, and a bare
        // `%xr` showing through the furniture is somebody's markup leaking
        // into the chrome. Only the shown copy — the editable one further
        // down keeps every character, or editing a description would quietly
        // throw the colour out of it.
        desc: crate::colour::strip(room.attr_value("DESC").unwrap_or_default()),
        mine: perm::can(world, viewer, here, perm::Access::Write),
        frame: Frame::of(room),
        background: {
            let painted = room.attr_value("BACKGROUND").unwrap_or_default();
            if painted.is_empty() && room.otype != ObjType::Room {
                // A container has no background of its own, but it usually has
                // a picture, and being inside something ought to look like it.
                versioned(room, room.attr_value("PICTURE").unwrap_or_default())
            } else {
                versioned(room, painted)
            }
        },
        people,
        things,
        crowd,
        exits,
    })
}

/// Newest arrival first, with anything that has never moved last.
///
/// Last rather than first: a thing with no arrival time has not just arrived,
/// and sorting it to the top would say it had. Ties go to the dbref so the
/// answer is the same every time — an order that wobbled would send the room
/// again for nothing.
fn newest_first(a: &IconView, b: &IconView) -> std::cmp::Ordering {
    match (a.arrived.is_empty(), b.arrived.is_empty()) {
        (true, true) => a.dbref.cmp(&b.dbref),
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => b.arrived.cmp(&a.arrived).then(a.dbref.cmp(&b.dbref)),
    }
}

/// The room view as a message ready to send.
#[cfg(test)]
pub fn room_event(world: &World, presence: &Presence, viewer: Dbref) -> Option<Value> {
    room_event_with(world, presence, viewer, CrowdRules::default())
}

/// The same, with this server's rules for when people become a crowd.
pub fn room_event_with(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    rules: CrowdRules,
) -> Option<Value> {
    serde_json::to_value(room_view_with(world, presence, viewer, rules)?).ok()
}

/// Build what a viewer should see when they open an object.
///
/// Returns `None` when they may not look at it at all. What they see beyond
/// that is filtered rather than refused: an object's name and description are
/// public in a way its attributes are not.
pub fn object_view(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    target: Dbref,
) -> Option<ObjectView> {
    if !perm::can(world, viewer, target, perm::Access::Read) {
        return None;
    }
    let object = world.get(target)?;
    let mine = perm::can(world, viewer, target, perm::Access::Write);
    // Asked once for the whole window. An object keeps one picture however
    // many attributes point at it, so this is a fact about the object even
    // though it is sent again on every row that could carry the offer.
    let describable = crate::caption::subject_of(world, target).is_some();

    // Server-maintained attributes are never listed. They are not a viewer's
    // business, and showing them read-only would only invite the question of
    // why they cannot be changed.
    let mut attributes: Vec<AttributeView> = object
        .attrs
        .iter()
        .filter(|(name, attr)| !attr.flags.is_internal() && !attr::is_internal(name))
        // Set with @lock, which reads the key; a box here could only be refused.
        .filter(|(name, _)| !attr::is_lock_attr(name))
        // Set by dragging rather than typing, so the window offers the tool
        // instead of a box holding an address the server chose.
        .filter(|(name, _)| !attr::set_by_tool(name))
        // An attribute the registry says belongs to another kind of object.
        // Changing what a spec applies to leaves the old values behind on
        // everything that already had them, and a stale `VIEW` on a player
        // would otherwise be offered as a plain text box — the one editor that
        // fits anything and validates nothing.
        .filter(|(name, _)| {
            attr::spec(name).is_none_or(|spec| spec.applies(object.otype))
        })
        .map(|(name, attr)| {
            let spec = attr::spec(name);
            let (editor, least, most, choices) = describe_kind(spec.map(|s| s.kind));
            AttributeView {
                name: name.clone(),
                value: attr.value.clone(),
                about: spec.map_or("", |s| s.doc),
                editable: mine,
                editor,
                opens: attr::editor_window(name),
                least,
                most,
                choices,
                // Only on a row that opens the picture editor, and only when
                // there is a picture behind it to hand over.
                described: describable && attr::editor_window(name) == "picture",
            }
        })
        .collect();
    attributes.sort_by(|a, b| a.name.cmp(&b.name));

    let contents = object
        .contents
        .iter()
        .filter_map(|id| world.get(*id))
        .filter(|o| !o.has_flag("DARK"))
        .filter(|o| matches!(o.otype, ObjType::Player | ObjType::Thing))
        .filter(|o| !gods_only(viewer, o))
        .map(|o| IconView {
            dbref: o.id.as_i64(),
            name: o.name.clone(),
            kind: if o.otype == ObjType::Player { "player" } else { "thing" },
            icon: icon_for(world, o),
            size: icon_size(world, o.id),
            frame: Frame::of(o),
            at: Spot::of(o),
            is_self: o.id == viewer,
            is_picture: is_picture(o),
            folder: holds_things(world, o.id),
            connected: o.otype != ObjType::Player || presence.is_connected(o.id),
            arrived: arrived_at(world, o.id),
            deletable: deletable(world, viewer, o),
        })
        .collect();

    let idle = if object.otype == ObjType::Player {
        presence
            .idle(target)
            .map(crate::session::brief_duration)
            .unwrap_or_default()
    } else {
        String::new()
    };

    Some(ObjectView {
        kind: "window",
        dbref: target.as_i64(),
        name: object.name.clone(),
        what: object.otype.name(),
        owner: world
            .get(object.owner)
            .map_or_else(String::new, |o| o.name.clone()),
        icon: icon_for(world, object),
        size: icon_size(world, target),
        frame: Frame::of(object),
        picture: versioned(object, object.attr_value(picture_attr(object)).unwrap_or_default()),
        picture_attr: picture_attr(object),
        // Any picture this server can open: one somebody uploaded, or one it
        // ships itself. What it cannot describe is a picture that lives on
        // another machine, which is an address and not a file.
        describable,
        is_picture: is_picture(object),
        view: view_of(world, target),
        panes: match view_of(world, target) {
            kind @ ("player" | "room") => panes_of(kind),
            _ => Vec::new(),
        },
        text: {
            let written = object.attr_value("TEXT").unwrap_or_default().trim();
            if written.is_empty() {
                crate::colour::strip(object.attr_value("DESC").unwrap_or_default())
            } else {
                crate::colour::strip(written)
            }
        },
        note: (view_of(world, target) == "note")
            .then(|| crate::net::notes::note_of(world, viewer, target)),
        // Shown, so stripped — see the room's own description above.
        desc: crate::colour::strip(object.attr_value("DESC").unwrap_or_default()),
        caption: if mine {
            crate::colour::strip(object.attr_value("_CAPTION").unwrap_or_default())
        } else {
            String::new()
        },
        attributes,
        contents,
        connected: object.otype != ObjType::Player || presence.is_connected(target),
        idle,
        mine,
        aliases: object.aliases.clone(),
        // Your own profiles are a fact about you. Somebody else's are a
        // question about permissions, and the answer is the same one the
        // editor asks.
        profiles: if object.otype == ObjType::Player
            && (viewer == target || crate::net::profiles::may_see(world, viewer))
        {
            crate::perm::profile::assigned_names(world, target)
        } else {
            Vec::new()
        },
        may_assign: object.otype == ObjType::Player
            && crate::net::profiles::may_edit(viewer),
        may_change_password: viewer == target
            && object.otype == ObjType::Player
            && perm::may_run(world, viewer, "@password"),
    })
}

/// The global objects, which appear on every desktop wherever its owner is
/// standing.
///
/// Kept in the master room, which is not a place: nobody walks into it, and
/// what is in it is furniture for the whole world rather than for one room.
///
/// Not quite the same for everyone: an object carrying a `VISIBLE_TO` naming a
/// command appears only for people allowed to run it. That is how the Admin
/// shortcut is kept off everybody else's screen, and it is a rule rather than a
/// special case — the same attribute would hide a builders' toolbox from
/// players, with nothing in this file needing to know what either is for.
pub fn shortcuts_view(world: &World, viewer: Dbref) -> Vec<IconView> {
    let Some(master) = world.get(Dbref::MASTER) else {
        return Vec::new();
    };
    let mut shortcuts: Vec<IconView> = master
        .contents
        .iter()
        .filter_map(|id| world.get(*id))
        // Things only. The master room is a container for global objects, not
        // a place, but nothing stops a person being sent there — and a player
        // who wandered in would otherwise appear on everyone's bar, which is
        // not what a shortcut is for.
        .filter(|o| o.otype == ObjType::Thing)
        .filter(|o| !o.has_flag("DARK"))
        .filter(|o| visible_to(world, viewer, o))
        .map(|o| IconView {
            dbref: o.id.as_i64(),
            name: o.name.clone(),
            kind: "thing",
            icon: icon_for(world, o),
            size: icon_size(world, o.id),
            frame: Frame::of(o),
            // The shortcut bar lays itself out, so a place on the desktop is
            // not its business even when the object has one.
            at: None,
            is_self: false,
            is_picture: is_picture(o),
            folder: holds_things(world, o.id),
            connected: true,
            arrived: arrived_at(world, o.id),
            deletable: deletable(world, viewer, o),
        })
        .collect();
    // By name. Creation order is the order they happened to be added in, which
    // nobody chose and nobody can predict; a bar you look at every day should
    // put things where they were yesterday. Ties break by dbref so the order is
    // fixed — the views are compared by hash, and an order that wobbled between
    // two objects sharing a name would resend the bar endlessly.
    shortcuts.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.dbref.cmp(&b.dbref))
    });
    shortcuts
}

/// May this person see this shortcut?
///
/// `VISIBLE_TO` names a command rather than a profile, so that who sees a thing
/// and who may use it are the same question asked once. The Admin shortcut says
/// `@approve`, which is exactly what moderating a picture needs.
fn visible_to(world: &World, viewer: Dbref, object: &crate::db::object::Object) -> bool {
    let needs = object.attr_value("VISIBLE_TO").unwrap_or_default().trim();
    if needs.eq_ignore_ascii_case(GOD_ONLY) {
        return viewer == Dbref::GOD;
    }
    needs.is_empty() || crate::perm::may_run(world, viewer, needs)
}

/// `VISIBLE_TO` for something nobody but God may see.
///
/// A command cannot say it: the admin profile may run every command there is,
/// so naming one — even `@reload`, which only God may use — would still show
/// the thing to every admin. Server Settings is the one that needs this.
pub const GOD_ONLY: &str = "god";

/// Whether this is hidden from this viewer for being God's alone.
///
/// Checked in a folder's contents as well as on the shortcut bar, because the
/// Server Settings icon lives inside Admin, which admins can open. Narrower
/// than [`visible_to`] on purpose: a folder has always shown what is in it
/// whatever its `VISIBLE_TO` says, and that is left as it was.
pub fn gods_only(viewer: Dbref, object: &crate::db::object::Object) -> bool {
    viewer != Dbref::GOD
        && object
            .attr_value("VISIBLE_TO")
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case(GOD_ONLY)
}

pub fn shortcuts_event(world: &World, viewer: Dbref) -> Value {
    serde_json::json!({
        "type": "shortcuts",
        "shortcuts": shortcuts_view(world, viewer),
    })
}

/// The theme a character has chosen, or the default if they have not.
///
/// The list itself lives with the attribute registry, which is what makes the
/// settings window offer exactly these and nothing else.
pub fn theme_of(world: &World, who: Dbref) -> &'static str {
    let saved = world.attr_value(who, "THEME").unwrap_or_default().trim();
    attr::THEMES
        .iter()
        .find(|name| **name == saved)
        .copied()
        .unwrap_or(attr::THEMES[0])
}

/// The order a character's desktop lays the things in a room out in.
///
/// Beside [`theme_of`] and for the same reason: a choice from a list the server
/// keeps is not the same kind of thing as the layout blob, which the server
/// stores and never reads. Anything it does not recognise reads as the default,
/// so a hand-set attribute cannot leave somebody with no order at all.
pub fn arrange_of(world: &World, who: Dbref) -> &'static str {
    let saved = world.attr_value(who, "ARRANGE").unwrap_or_default().trim();
    attr::ARRANGEMENTS
        .iter()
        .find(|name| **name == saved)
        .copied()
        .unwrap_or(attr::ARRANGEMENTS[0])
}

/// Whether a character's telnet connections draw the split screen.
///
/// Anything but `on` is off, so a hand-set value nobody recognises leaves a
/// terminal as it always was rather than drawing on it.
pub fn visual_of(world: &World, who: Dbref) -> bool {
    world.attr_value(who, "VISUAL").unwrap_or_default().trim() == "on"
}

/// The most a saved desktop layout may take up.
///
/// It is journalled like every other attribute, so a page that sent a megabyte
/// of it would put a megabyte into every change file that followed.
pub const MAX_PREFS: usize = 4096;

/// A player's saved desktop layout, as the page will read it back.
///
/// Sent as whatever the page last saved, uninterpreted: what the layout of a
/// window means is the page's business, and a server that understood it would
/// have to be changed every time the page grew a new control.
pub fn prefs_event(world: &World, viewer: Dbref) -> Value {
    let saved = world.attr_value(viewer, "_UI").unwrap_or_default();
    let ui: Value = serde_json::from_str(saved).unwrap_or(Value::Null);
    // The theme travels beside the layout rather than inside it. The layout is
    // the page's own business and the server does not read it; a theme is a
    // choice from a list the server keeps, so it is not the same kind of thing
    // and does not belong in the same bag.
    // Which key does what, whole rather than as the changes: the page should
    // never have to keep a second copy of the defaults to fill the gaps with.
    let keys: serde_json::Map<String, Value> = crate::keys::bindings(world, viewer)
        .into_iter()
        .map(|(action, key)| (action.to_string(), Value::String(key)))
        .collect();
    serde_json::json!({
        "type": "prefs",
        "ui": ui,
        "theme": theme_of(world, viewer),
        "arrange": arrange_of(world, viewer),
        "keys": keys,
    })
}

/// Check a layout before it is kept.
pub fn check_prefs(ui: &Value) -> Result<String, String> {
    if ui.is_null() {
        return Ok(String::new());
    }
    if !ui.is_object() {
        return Err("a saved layout should be a set of settings".into());
    }
    let encoded = ui.to_string();
    if encoded.len() > MAX_PREFS {
        return Err(format!(
            "that layout is {} bytes, and no more than {MAX_PREFS} are kept",
            encoded.len()
        ));
    }
    Ok(encoded)
}

pub fn object_event(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    target: Dbref,
) -> Option<Value> {
    serde_json::to_value(object_view(world, presence, viewer, target)?).ok()
}

/// The editors a script or a button can open on an object.
///
/// Deliberately a short, closed list. An editor is page code — a script cannot
/// implement one, because it gets ten statements per tick and a drag fires
/// sixty events a second — so what crosses is the *name* of an editor the page
/// knows how to draw, and adding one later is a name here and a case there.
pub const EDITORS: &[&str] = &["picture", "pictures", "script", "value"];

/// Whether an attribute is one the properties window would show at all.
///
/// The same three questions the listing asks, in one place so the editor and
/// the listing cannot disagree about what exists: not server-maintained, not
/// set by dragging something onto the object, and not left over from a spec
/// that has since been said to apply to another kind of thing.
fn worth_showing(object: &crate::db::object::Object, name: &str) -> bool {
    let held = object.attrs.get(name);
    if held.is_some_and(|attr| attr.flags.is_internal()) || attr::is_internal(name) {
        return false;
    }
    if attr::set_by_tool(name) {
        return false;
    }
    attr::spec(name).is_none_or(|spec| spec.applies(object.otype))
}

/// One attribute as a window would show it.
fn attribute_view(
    object: &crate::db::object::Object,
    name: &str,
    mine: bool,
) -> Option<AttributeView> {
    if !worth_showing(object, name) {
        return None;
    }
    let held = object.attrs.get(name)?;
    let spec = attr::spec(name);
    let (editor, least, most, choices) = describe_kind(spec.map(|s| s.kind));
    Some(AttributeView {
        name: name.to_string(),
        value: held.value.clone(),
        about: spec.map_or("", |s| s.doc),
        editable: mine,
        editor,
        opens: attr::editor_window(name),
        least,
        most,
        choices,
        // This is the plain value editor, opened on one attribute. A picture
        // never reaches it: the picture editor is a different window.
        described: false,
    })
}

/// The most pictures a chooser lists.
///
/// Finding them is a walk over every object, the same one `@find` does, so the
/// cost is bounded by the world rather than by the answer — but a window with
/// a thousand thumbnails in it is not a window anybody can use, and asking the
/// browser to draw one is unkind for no gain.
pub const MOST_LISTED: usize = 200;

/// One editor, opened on one object, for one person.
///
/// Not a new frame: `Wire::Event` carries whatever JSON the page can read, and
/// the page already switches on `type` for rooms, windows and panels. An
/// editor is one more kind, which is why this whole mechanism needed no
/// protocol change at all.
///
/// `None` when the viewer may not even look at the object — the same gate
/// `object_view` uses. Whether they may *change* it rides along as `mine`, so
/// the page can show an editor that reads and does not write.
pub fn editor_event(
    world: &World,
    viewer: Dbref,
    target: Dbref,
    kind: &str,
    what: &str,
) -> Option<serde_json::Value> {
    if !EDITORS.contains(&kind) {
        return None;
    }
    if !perm::can(world, viewer, target, perm::Access::Read) {
        return None;
    }
    let object = world.get(target)?;
    let mine = perm::can(world, viewer, target, perm::Access::Write);
    let mut event = serde_json::json!({
        "type": "editor",
        "kind": kind,
        "dbref": target.as_i64(),
        "name": object.name,
        "mine": mine,
    });

    match kind {
        "pictures" => {
            // Owned, not merely controlled. Controlling something is a
            // permission question asked per object — profiles, ownership,
            // God — and answering it for every object in the world to build a
            // list would be a great deal of work for a list nobody asked to be
            // exhaustive. Owning is a field, and it is what "my pictures"
            // means to the person asking.
            let mut mine: Vec<serde_json::Value> = world
                .iter()
                .filter(|o| o.owner == target)
                .filter(|o| {
                    !o.attr_value("PICTURE").unwrap_or_default().trim().is_empty()
                        || !o.attr_value("ICON").unwrap_or_default().trim().is_empty()
                })
                .take(MOST_LISTED)
                .map(|o| {
                    let frame = Frame::of(o);
                    serde_json::json!({
                        "dbref": o.id.as_i64(),
                        "name": o.name,
                        "what": o.otype.name(),
                        // A grid of small squares, so the same rule as an
                        // icon: the thumbnail unless it would be drawn larger
                        // than one.
                        "icon": versioned(o, &small_enough(o, icon_or_picture(o))),
                        "zoom": frame.zoom,
                        "focus_x": frame.focus_x,
                        "focus_y": frame.focus_y,
                        // Whether *this* viewer may change it, asked per
                        // object rather than assumed from the listing.
                        "mine": perm::can(world, viewer, o.id, perm::Access::Write),
                    })
                })
                .collect();
            mine.sort_by(|a, b| {
                a["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or_default().to_lowercase())
            });
            event["pictures"] = mine.into();
            event["owner"] = object.name.clone().into();
            // Only somebody who can moderate may look at another person's
            // things. The same question the Approval Gallery asks, so there is
            // one answer to "is this an administrator" rather than two.
            event["may_choose_owner"] = perm::may_moderate(world, viewer).into();
        }
        "picture" => {
            let frame = Frame::of(object);
            // Its own picture, or its icon — the same fallback the properties
            // window uses, so what you adjust is what you were looking at.
            event["picture"] = versioned(object, icon_or_picture(object)).into();
            event["zoom"] = frame.zoom.into();
            event["focus_x"] = frame.focus_x.into();
            event["focus_y"] = frame.focus_y.into();
        }
        // One attribute, in a window of its own.
        //
        // The right-click on a field in the settings table opens this, and it
        // is the same editor for every kind — a line, a paragraph, a number, a
        // choice — because what differs between them is the shape of the box
        // and the registry already says which shape that is.
        "value" => {
            let wanted = what.trim().to_uppercase();
            let attribute = attribute_view(object, &wanted, mine)?;
            event["attribute"] = serde_json::to_value(&attribute).ok()?;
        }
        _ => {
            event["source"] = object.attr_value("SCRIPT").unwrap_or_default().into();
        }
    }
    Some(event)
}

/// An object's picture, or its icon when it has no picture of its own.
///
/// The fallback the properties window uses, so what you adjust is what you
/// were looking at.
fn icon_or_picture(object: &crate::db::object::Object) -> &str {
    let picture = object.attr_value("PICTURE").unwrap_or_default();
    if picture.trim().is_empty() {
        object.attr_value("ICON").unwrap_or_default()
    } else {
        picture
    }
}

/// The same window, but showing what the thing *is* rather than what it says
/// it is.
///
/// The title-bar control and the right-click item both mean "show me the
/// properties", and answering them with the object's own view meant they
/// opened what was already open: Admin is `VIEW = folder`, so pressing
/// properties on Admin's folder drew the folder again. The one window that
/// could not be reached from the desktop was the one this control exists for.
pub fn properties_event(
    world: &World,
    presence: &Presence,
    viewer: Dbref,
    target: Dbref,
) -> Option<Value> {
    let mut view = object_view(world, presence, viewer, target)?;
    // A place keeps its own window. This is the control that *reaches* a
    // room's settings — the desktop's own right-click has nowhere else to send
    // you — so forcing the bare table here would mean a room could never be
    // opened as itself.
    if !world.is_type(target, ObjType::Room) {
        view.view = "properties";
        // And the bare table has no tabs, whoever it was opened on: a person
        // asked for as properties is a person asked for as a table.
        view.panes = Vec::new();
    }
    serde_json::to_value(view).ok()
}

/// How the page should offer an attribute for editing.
///
/// The registry knows what kind of thing each attribute holds, so adding one
/// there gives it the right editor everywhere without the page having to learn
/// that it exists. An attribute a builder invented has no kind, and gets a
/// plain line — the safest thing to offer for something nobody described.
fn describe_kind(
    kind: Option<attr::AttrKind>,
) -> (&'static str, Option<i64>, Option<i64>, Vec<&'static str>) {
    match kind {
        Some(attr::AttrKind::Text) => ("text", None, None, Vec::new()),
        Some(attr::AttrKind::Line) | None => ("line", None, None, Vec::new()),
        Some(attr::AttrKind::Int { min, max }) => ("number", Some(min), Some(max), Vec::new()),
        Some(attr::AttrKind::Bool) => ("yesno", None, None, vec!["yes", "no"]),
        Some(attr::AttrKind::Ref) => ("line", None, None, Vec::new()),
        Some(attr::AttrKind::Enum(options)) => ("choice", None, None, options.to_vec()),
    }
}

/// How much of somebody's history a viewer may read.
///
/// Three answers rather than two, because "none" and "everything" leave out
/// the useful middle: when a person was connected is public in every MUD there
/// has ever been — `who` shows it, and has since 1990 — while *where they
/// connected from* is an address belonging to a person, and what they said in
/// private is theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Not a person, so there is no history to read.
    Nothing,
    /// Connection times, and no more. No host, no speech, no object activity.
    Times,
    /// All of it.
    Everything,
}

/// Who may read whose history.
///
/// The person themselves, God, and whoever controls them — which is the same
/// rule that decides whether the properties fields are editable, deliberately,
/// so there is one idea of "controls" in this server rather than two that can
/// drift apart. Everybody else gets [`Reach::Times`].
pub fn history_reach(world: &World, viewer: Dbref, target: Dbref) -> Reach {
    if !world.is_type(target, ObjType::Player) {
        return Reach::Nothing;
    }
    if viewer == target
        || viewer == Dbref::GOD
        || perm::can(world, viewer, target, perm::Access::Write)
    {
        return Reach::Everything;
    }
    Reach::Times
}

/// What opening this object shows.
///
/// `auto` is worked out from what the object has rather than from what anybody
/// declared, which is what keeps every world made before this attribute existed
/// behaving exactly as it did. It never resolves to `script`: whether a script
/// answers a double-click is decided before a window is built at all, by
/// [`wants_script`].
/// Whether an object's window shows what it holds, which is what makes it
/// somewhere things can be dropped.
fn holds_things(world: &World, id: Dbref) -> bool {
    matches!(view_of(world, id), "folder" | "gallery")
}

pub fn view_of(world: &World, id: Dbref) -> &'static str {
    let Some(object) = world.get(id) else {
        return "properties";
    };

    // A person is a person, and that is not negotiable by attribute.
    //
    // Two things used to talk them out of it. `PICTURE` applies to anything
    // tangible, so a character who had given themselves a portrait — which is
    // most of them, since the properties window offers the control — opened as
    // a bare picture instead of as themselves. A portrait belongs *in* somebody's
    // window, where `describe` already shows it, not instead of it.
    //
    // And a stale `VIEW`, which was the worse of the two: the registry says
    // `VIEW` is a thing's attribute, the settings table drops any attribute the
    // registry says does not apply, and `view_of` obeyed it regardless. So a
    // character carrying one was stuck with whatever it said and had no control
    // anywhere that could clear it.
    // A place, like a person, is more than a table of settings: what is in it,
    // what it is, and what has happened to it. The same window, with the parts
    // that only make sense for somebody left out.
    if object.otype == ObjType::Room {
        return "room";
    }
    if object.otype == ObjType::Player {
        // A person is not a box with a name on it either. What they are
        // carrying is worth showing — that is what the shelf used to do — but
        // so are the profiles they hold and what they have been doing, and
        // neither fits anywhere in a folder.
        return "player";
    }

    if let Some(named) = asked_view(object)
        && named != "auto"
    {
        return named;
    }

    if is_picture(object) {
        "picture"
    } else if !object.contents.is_empty() {
        "folder"
    } else {
        "properties"
    }
}

/// The view this object asked for, if it is one this object may ask for.
///
/// Two questions, and both have to be asked. Whether the word names a view at
/// all, and whether the registry says this *kind* of object has a `VIEW` —
/// because changing what a spec applies to leaves the old values behind on
/// everything that already had them, and an attribute the settings table
/// filters out is one nothing can reach to correct.
fn asked_view(object: &crate::db::object::Object) -> Option<&'static str> {
    if !attr::spec("VIEW").is_none_or(|spec| spec.applies(object.otype)) {
        return None;
    }
    let asked = object.attr_value("VIEW").unwrap_or_default().trim();
    attr::VIEWS
        .iter()
        .find(|v| v.eq_ignore_ascii_case(asked))
        .copied()
}

/// Should a double-click be answered by the object's own script?
///
/// Only when it was left to work itself out, or asked for outright. An object
/// told to be a folder shows a folder even if it has a handler — which is what
/// makes a scripted object's settings reachable, and what makes `script` a
/// choice rather than a thing that happens to you.
pub fn wants_script(world: &World, id: Dbref) -> bool {
    let Some(object) = world.get(id) else {
        return false;
    };
    // Through the same gate `view_of` reads it through, so the two cannot
    // disagree about what an object asked for. A stale `VIEW` that no longer
    // chooses the window must not go on choosing whether there is one.
    match asked_view(object) {
        None | Some("auto") | Some("script") => true,
        Some(_) => false,
    }
}

/// Is this object a picture, which is shown instead of its stats?
fn is_picture(object: &crate::db::object::Object) -> bool {
    object.has_flag("PICTURE") || !object.attr_value("PICTURE").unwrap_or_default().is_empty()
}

/// What to draw as an object's icon.
///
/// Its own icon if it has been given one; failing that, its picture, which the
/// page scales down. An owner who wants a different icon from their picture can
/// still say so — this only decides what happens when they have not.
/// Which attribute holds the picture this object shows.
///
/// A room wears its picture as a backdrop behind the whole desktop rather than
/// as a portrait, so it is spelled `BACKGROUND`; everything else has a
/// `PICTURE`. The `_PIC_*` family underneath is the same either way — one
/// upload path, one blob, one set of state — which is why a description can be
/// written from either without knowing the difference.
fn picture_attr(object: &crate::db::object::Object) -> &'static str {
    if object.otype == ObjType::Room {
        "BACKGROUND"
    } else {
        "PICTURE"
    }
}

pub(crate) fn icon_for(world: &World, object: &crate::db::object::Object) -> String {
    let icon = object.attr_value("ICON").unwrap_or_default().trim();
    let picture = object.attr_value("PICTURE").unwrap_or_default().trim();
    // An icon the server shipped with a seeded tool gives way to a picture
    // of your own at once — a board saved as its own picture should look
    // like the drawing now, not after the next start, when the seeding
    // would clear the icon anyway.
    let shipped = icon.starts_with(crate::db::bootstrap::SHIPPED_ICONS);
    if !icon.is_empty() && (!shipped || picture.is_empty()) {
        return versioned(object, &small_enough(object, icon));
    }
    if !picture.is_empty() {
        return versioned(object, &small_enough(object, picture));
    }
    media_still(world, object)
}

/// The still a media object wears when it has no picture of its own.
///
/// A jukebox with a video in it looks like a letter in a box, which says
/// nothing about what is in it. It has a picture already: YouTube publishes
/// one for every video at a plain address, and the media window is drawing
/// exactly that as the poster behind the hole — so the icon and the window
/// agree, and a thing somebody dropped a video into looks like the video.
///
/// Last, after `ICON` and `PICTURE`. Somebody who has given a thing a picture
/// has said what it looks like, and its playlist does not get to argue.
///
/// **This is a request to Google for anybody standing in the room**, where the
/// poster was one for anybody who opened the window. It says which video is
/// there without anybody having looked at it. That is the whole of what it
/// costs; an owner who would rather not can set an `ICON`, which wins.
///
/// The approval queue is left out. It is a player whose playlist is everything
/// waiting to be judged, so its icon would be whichever video happened to be
/// first in a queue, which is nobody's idea of what that object is.
fn media_still(world: &World, object: &crate::db::object::Object) -> String {
    if !crate::net::music::is_player(world, object.id)
        || crate::net::music::is_queue(world, object.id)
    {
        return String::new();
    }
    for track in crate::net::music::playlist(world, object.id) {
        if track.waiting {
            continue;
        }
        let (kind, id) = crate::net::music::kind_of(&track.src, track.video);
        if kind == "youtube" {
            return format!("https://img.youtube.com/vi/{id}/hqdefault.jpg");
        }
    }
    String::new()
}

/// The thumbnail of an uploaded picture, when a thumbnail would do.
///
/// An icon is a sixty-four pixel box, and it was being filled with a picture a
/// thousand pixels across — two hundred and fifty times the pixels the box can
/// show, fetched once per viewer per cold cache, for every pictured object in
/// the room. Every upload has already had a two-hundred pixel thumbnail made
/// and stored beside it, with the same permission and blur rules, served from
/// the same route with `/thumb` on the end. Nothing had ever asked for it.
///
/// Three things are left alone, and each for its own reason:
///
/// * a path to a file that shipped with the server, which has no thumbnail and
///   is a URL this server does not own the other end of;
/// * an upload with no `_PIC_THUMB` — made before thumbnails existed, or by
///   hand. Decided here, where the object is, rather than by asking for a
///   thumbnail and coping with a 404: a URL that is known not to resolve
///   should not be built;
/// * an icon drawn larger than the thumbnail is. `ICON_SIZE` goes up to 512
///   and zoom to 400, and asking for two hundred pixels to fill five hundred
///   would trade bytes for something anybody can see. Somebody who asked for a
///   large icon asked to be able to look at it.
///
/// The comparison is against the drawn size in CSS pixels and does not double
/// for a high-density screen, which means a 128-pixel icon on a 2× display is
/// a 1.28× upscale. That is deliberate rather than overlooked: doubling would
/// push every icon above the default back onto the full picture and give back
/// most of the saving, for a softness that has to be looked for.
fn small_enough(object: &crate::db::object::Object, url: &str) -> String {
    let url = url.trim();
    if !url.starts_with("/picture/") || url.ends_with("/thumb") {
        return url.to_string();
    }
    if object.attr_value("_PIC_THUMB").unwrap_or_default().is_empty() {
        return url.to_string();
    }
    let size: u32 = object
        .attr_value("ICON_SIZE")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_ICON_SIZE);
    let drawn = size.saturating_mul(Frame::of(object).zoom) / 100;
    if drawn > crate::media::THUMB_EDGE {
        return url.to_string();
    }
    format!("{url}/thumb")
}

/// Stamp an uploaded picture's URL with a version that changes when the
/// picture does.
///
/// `/picture/42` is the same address whether it serves the blur or the
/// photograph — the server decides that per viewer, on the bytes. Which is
/// right, and it broke approving one: the address did not change, so the view
/// was byte-for-byte identical and never resent, and the browser went on using
/// the blur it had cached for the next five minutes. Approving a picture
/// appeared to do nothing until somebody reconnected.
///
/// The version covers **state and upload time**: approving changes the first,
/// replacing the picture changes the second. It is a hash rather than the
/// values themselves so the URL stays short and says nothing about what is
/// behind it — the rule about who may see an unapproved picture is still
/// asserted on the bytes, and this only decides when to go and ask again.
pub fn versioned(object: &crate::db::object::Object, url: &str) -> String {
    let url = url.trim();
    if !url.starts_with("/picture/") {
        // A path to a file the server already had. Those change by being
        // replaced under the same name, which is the web's problem and not
        // ours.
        return url.to_string();
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    object.attr_value("_PIC_STATE").unwrap_or_default().hash(&mut hasher);
    object.attr_value("_PIC_AT").unwrap_or_default().hash(&mut hasher);
    let version = hasher.finish() as u32;
    let joiner = if url.contains('?') { '&' } else { '?' };
    format!("{url}{joiner}v={version:08x}")
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_shipped_icon_gives_way_to_a_picture_of_your_own_but_a_chosen_one_does_not() {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let board = w.create(ObjType::Thing, "Board", Dbref::GOD).unwrap();
        w.set_attr_internal(board, "ICON", "/assets/icons/whiteboard.svg").unwrap();
        assert_eq!(icon_for(&w, w.get(board).unwrap()), "/assets/icons/whiteboard.svg");
        w.set_attr_internal(board, "PICTURE", "/picture/9").unwrap();
        assert!(icon_for(&w, w.get(board).unwrap()).starts_with("/picture/9"), "the drawing is not worn");
        w.set_attr_internal(board, "ICON", "/picture/4").unwrap();
        assert!(icon_for(&w, w.get(board).unwrap()).starts_with("/picture/4"), "an icon somebody chose still wins");
    }

    /// An object with an uploaded picture, thumbnail and all.
    fn pictured(world: &mut World, name: &str) -> Dbref {
        let id = world.create(ObjType::Thing, name, Dbref::GOD).unwrap();
        world.move_to(id, Dbref::LIMBO).unwrap();
        world
            .set_attr_internal(id, "PICTURE", format!("/picture/{}", id.as_i64()))
            .unwrap();
        world.set_attr_internal(id, "_PIC_STATE", "approved").unwrap();
        world.set_attr_internal(id, "_PIC_FULL", "0".repeat(64)).unwrap();
        world.set_attr_internal(id, "_PIC_THUMB", "1".repeat(64)).unwrap();
        id
    }

    #[test]
    fn an_icon_asks_for_the_thumbnail_and_a_window_asks_for_the_picture() {
        // The whole point of the change. An icon is a sixty-four pixel box and
        // was being filled with a thousand-pixel picture, for every pictured
        // object in the room, once per viewer per cold cache. The full picture
        // is now fetched when somebody opens one, and not before.
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("opensesame")).unwrap();
        let lamp = pictured(&mut world, "brass lamp");

        let icon = icon_for(&world, world.get(lamp).unwrap());
        assert!(
            icon.starts_with(&format!("/picture/{}/thumb", lamp.as_i64())),
            "an icon still fetches the whole picture: {icon}"
        );
        // And the version is still on it, or approving a picture would go on
        // showing the blur the browser had cached.
        assert!(icon.contains("?v="), "the thumbnail is not versioned: {icon}");

        let window = object_view(&world, &Presence::new(), Dbref::GOD, lamp)
            .expect("a view of it");
        assert!(
            window.picture.starts_with(&format!("/picture/{}", lamp.as_i64()))
                && !window.picture.contains("/thumb"),
            "opening it does not fetch the real picture: {}",
            window.picture
        );
    }

    #[test]
    fn a_picture_with_no_thumbnail_keeps_the_address_that_works() {
        // Uploaded before thumbnails existed, or set by hand. Decided where
        // the object is rather than by asking for a thumbnail and coping with
        // a 404: a URL known not to resolve should not be built.
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("opensesame")).unwrap();
        let old = pictured(&mut world, "old lamp");
        world.set_attr_internal(old, "_PIC_THUMB", "").unwrap();
        let icon = icon_for(&world, world.get(old).unwrap());
        assert!(!icon.contains("/thumb"), "{icon}");
    }

    #[test]
    fn a_file_that_shipped_with_the_server_is_left_alone() {
        // It has no thumbnail, and it is a URL whose other end this server
        // does not own.
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("opensesame")).unwrap();
        let id = world.create(ObjType::Thing, "shelf", Dbref::GOD).unwrap();
        world
            .set_attr_internal(id, "ICON", "/assets/backgrounds/library.jpg")
            .unwrap();
        assert_eq!(
            icon_for(&world, world.get(id).unwrap()),
            "/assets/backgrounds/library.jpg"
        );
    }

    #[test]
    fn an_icon_drawn_larger_than_a_thumbnail_asks_for_the_picture() {
        // `ICON_SIZE` goes to 512 and zoom to 400. Asking for two hundred
        // pixels to fill five hundred would trade bytes for something anybody
        // can see, and somebody who asked for a large icon asked to look at it.
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("opensesame")).unwrap();
        let big = pictured(&mut world, "big lamp");
        world.set_attr_internal(big, "ICON_SIZE", "512").unwrap();
        assert!(!icon_for(&world, world.get(big).unwrap()).contains("/thumb"));

        // Zoomed in far enough to draw past the thumbnail's edge, likewise.
        let zoomed = pictured(&mut world, "zoomed lamp");
        world.set_attr_internal(zoomed, "ICON_SIZE", "64").unwrap();
        world.set_attr_internal(zoomed, "ZOOM", "400").unwrap();
        assert!(!icon_for(&world, world.get(zoomed).unwrap()).contains("/thumb"));

        // But the ordinary icon, and a moderately larger one, still do.
        let plain = pictured(&mut world, "plain lamp");
        assert!(icon_for(&world, world.get(plain).unwrap()).contains("/thumb"));
        let middling = pictured(&mut world, "middling lamp");
        world.set_attr_internal(middling, "ICON_SIZE", "128").unwrap();
        assert!(icon_for(&world, world.get(middling).unwrap()).contains("/thumb"));
    }

    #[test]
    fn a_room_full_of_pictures_fetches_no_full_pictures_to_draw_itself() {
        // The claim end to end: standing in a room with pictures in it costs
        // thumbnails, and nothing else, until somebody opens one.
        let mut world = World::new();
        crate::db::bootstrap::bootstrap(&mut world, Some("opensesame")).unwrap();
        for i in 0..6 {
            pictured(&mut world, &format!("lamp {i}"));
        }
        let mut presence = Presence::new();
        presence.connect(Dbref::GOD, "10.0.0.1");
        world.move_to(Dbref::GOD, Dbref::LIMBO).unwrap();

        let room = room_view(&world, &presence, Dbref::GOD).expect("a room");
        let pictured_icons: Vec<&String> = room
            .things
            .iter()
            .map(|c| &c.icon)
            .filter(|icon| icon.starts_with("/picture/"))
            .collect();
        assert!(pictured_icons.len() >= 6, "{pictured_icons:?}");
        assert!(
            pictured_icons.iter().all(|icon| icon.contains("/thumb")),
            "the room fetches full pictures to draw its icons: {pictured_icons:?}"
        );
    }

    use super::*;
    use crate::db::bootstrap::bootstrap;

    fn scene() -> (World, Presence, Dbref) {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        grid::dig(&mut w, Dbref::LIMBO, Direction::North, "Great Hall", Dbref::GOD).unwrap();
        let alice = w.create(ObjType::Player, "Alice", Dbref::GOD).unwrap();
        w.move_to(alice, Dbref::LIMBO).unwrap();
        let mut p = Presence::new();
        p.connect(alice, "10.0.0.1");
        p.connect(Dbref::GOD, "console");
        (w, p, alice)
    }

    #[test]
    fn the_room_carries_its_own_identity() {
        let (w, p, alice) = scene();
        let v = room_view(&w, &p, alice).unwrap();
        assert_eq!(v.kind, "room");
        assert_eq!(v.dbref, Dbref::LIMBO.as_i64());
        assert_eq!(v.name, "Limbo");
        assert!(v.desc.contains("quiet grey room"));
    }

    #[test]
    fn everyone_present_becomes_an_icon_including_the_viewer() {
        let (w, p, alice) = scene();
        let v = room_view(&w, &p, alice).unwrap();
        let names: Vec<&str> = v.people.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"God"), "{names:?}");
        // The viewer gets an icon too, flagged, so a crowded room never folds
        // you away from yourself.
        assert!(names.contains(&"Alice"), "{names:?}");
        let me = v.people.iter().find(|c| c.name == "Alice").unwrap();
        assert!(me.is_self);
        let other = v.people.iter().find(|c| c.name == "God").unwrap();
        assert!(!other.is_self);
    }

    #[test]
    fn a_thing_says_whether_this_viewer_may_delete_it() {
        let (mut w, p, alice) = scene();
        crate::perm::profile::assign(&mut w, alice, &["player".to_string()]).unwrap();
        let hers = w.create(ObjType::Thing, "Teapot", alice).unwrap();
        let gods = w.create(ObjType::Thing, "Sceptre", Dbref::GOD).unwrap();
        for id in [hers, gods] {
            w.move_to(id, Dbref::LIMBO).unwrap();
        }

        let v = room_view(&w, &p, alice).unwrap();
        let may = |name: &str| v.things.iter().find(|c| c.name == name).unwrap().deletable;
        assert!(may("Teapot"), "her own thing cannot be deleted from its icon");
        assert!(!may("Sceptre"), "she was offered God's sceptre to delete");
        // Nobody is offered a person, themselves included.
        assert!(v.people.iter().all(|c| !c.deletable), "{:?}", v.people);

        // God may destroy anything, so is offered both.
        let god = room_view(&w, &p, Dbref::GOD).unwrap();
        for name in ["Teapot", "Sceptre"] {
            assert!(god.things.iter().find(|c| c.name == name).unwrap().deletable, "{name}");
        }

        // Said only when it is true, so a room of things nobody may delete
        // costs nothing to send.
        let sceptre = v.things.iter().find(|c| c.name == "Sceptre").unwrap();
        let json = serde_json::to_value(sceptre).unwrap();
        assert!(json.get("deletable").is_none(), "{json}");
    }

    #[test]
    fn objects_and_people_are_told_apart() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        // Told apart by which list they arrive in, now, rather than by a field
        // the page has to filter on.
        let lamp_view = v.things.iter().find(|c| c.name == "Brass Lamp").unwrap();
        assert_eq!(lamp_view.kind, "thing");
        assert!(!v.things.iter().any(|c| c.kind == "player"), "{:?}", v.things);
        assert_eq!(
            v.people.iter().find(|c| c.name == "God").unwrap().kind,
            "player"
        );
        assert!(v.people.iter().all(|c| c.kind == "player"), "{:?}", v.people);
    }

    #[test]
    fn exits_carry_the_direction_the_map_needs() {
        let (w, p, alice) = scene();
        let v = room_view(&w, &p, alice).unwrap();
        assert_eq!(v.exits.len(), 1);
        // The two are deliberately not the same word. What an exit is
        // *called* has a capital, because somebody reads it; the direction is
        // the word on the wire, which the page turns into `map-way-north`, and
        // a capital there would be a road that stopped being drawn.
        assert_eq!(v.exits[0].name, "North");
        assert_eq!(v.exits[0].dir, Some("north"));
    }

    #[test]
    fn a_renamed_exit_keeps_its_direction() {
        let (mut w, p, alice) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        grid::rename_exit(&mut w, exit, "Oak Door", vec![]).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        assert_eq!(v.exits[0].name, "Oak Door");
        // The grid restored the cardinal aliases, so the map still knows which
        // way this goes.
        assert_eq!(v.exits[0].dir, Some("north"));
    }

    #[test]
    fn an_exit_with_no_direction_still_appears() {
        let (mut w, p, alice) = scene();
        let hatch = w.create(ObjType::Exit, "Trapdoor", Dbref::GOD).unwrap();
        w.move_to(hatch, Dbref::LIMBO).unwrap();
        w.set_destination(hatch, Dbref::LIMBO).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        let found = v.exits.iter().find(|e| e.name == "Trapdoor").unwrap();
        assert_eq!(found.dir, None);
    }

    #[test]
    fn a_graphical_client_cannot_see_what_a_terminal_cannot() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Hidden Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let mut flags = w.get(lamp).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(lamp, flags).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        assert!(!v.things.iter().any(|c| c.name == "Hidden Lamp"));
    }

    #[test]
    fn a_dark_room_shows_you_only_yourself() {
        let (mut w, p, alice) = scene();
        let mut flags = w.get(Dbref::LIMBO).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(Dbref::LIMBO, flags).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        // You can always see yourself; nobody else is visible.
        assert_eq!(v.people.len(), 1);
        assert!(v.people[0].is_self);
        assert!(v.things.is_empty(), "{:?}", v.things);
        // The way out is still shown, or you could never leave.
        assert_eq!(v.exits.len(), 1);
    }

    #[test]
    fn a_dark_exit_is_hidden() {
        let (mut w, p, alice) = scene();
        let exit = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North).unwrap();
        let mut flags = w.get(exit).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(exit, flags).unwrap();
        assert!(room_view(&w, &p, alice).unwrap().exits.is_empty());
    }

    #[test]
    fn icons_and_sizes_come_from_the_object() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        w.set_attr(lamp, "ICON", "/assets/lamp.png", Dbref::GOD).unwrap();
        w.set_attr(lamp, "ICON_SIZE", "128", Dbref::GOD).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        let lamp_view = v.things.iter().find(|c| c.name == "Lamp").unwrap();
        assert_eq!(lamp_view.icon, "/assets/lamp.png");
        assert_eq!(lamp_view.size, 128);
        // Anything unset falls back to a size the page can draw.
        let god = v.people.iter().find(|c| c.name == "God").unwrap();
        assert_eq!(god.size, DEFAULT_ICON_SIZE);
        assert!(god.icon.is_empty());
    }

    #[test]
    fn a_picture_object_uses_its_picture_as_its_icon() {
        // Scaled down by the page, so there is no second copy of every image
        // to keep, invalidate and serve.
        let (mut w, p, alice) = scene();
        let painting = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.move_to(painting, Dbref::LIMBO).unwrap();
        w.set_attr(painting, "PICTURE", "/assets/portrait.jpg", Dbref::GOD)
            .unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        let found = v.things.iter().find(|c| c.name == "Portrait").unwrap();
        assert_eq!(found.icon, "/assets/portrait.jpg");
        assert!(found.is_picture);
    }

    #[test]
    fn an_icon_of_its_own_wins_over_the_picture() {
        // An owner who wants a different icon from their picture may say so.
        let (mut w, p, alice) = scene();
        let painting = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.move_to(painting, Dbref::LIMBO).unwrap();
        w.set_attr(painting, "PICTURE", "/assets/portrait.jpg", Dbref::GOD)
            .unwrap();
        w.set_attr(painting, "ICON", "/assets/frame.png", Dbref::GOD)
            .unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        let found = v.things.iter().find(|c| c.name == "Portrait").unwrap();
        assert_eq!(found.icon, "/assets/frame.png");
    }

    #[test]
    fn an_owner_sets_how_large_their_picture_is_drawn() {
        let (mut w, p, alice) = scene();
        let painting = w.create(ObjType::Thing, "Portrait", alice).unwrap();
        w.move_to(painting, Dbref::LIMBO).unwrap();
        w.set_attr(painting, "PICTURE", "/assets/portrait.jpg", alice)
            .unwrap();
        w.set_attr(painting, "ICON_SIZE", "192", alice).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        let found = v.things.iter().find(|c| c.name == "Portrait").unwrap();
        assert_eq!(found.size, 192);
    }

    #[test]
    fn an_icon_size_is_kept_within_what_a_desktop_can_show() {
        // Otherwise one object could fill the column and hide everything else.
        let (mut w, _, alice) = scene();
        let painting = w.create(ObjType::Thing, "Portrait", alice).unwrap();
        assert!(w.set_attr(painting, "ICON_SIZE", "5000", alice).is_err());
        assert!(w.set_attr(painting, "ICON_SIZE", "1", alice).is_err());
        assert!(w.set_attr(painting, "ICON_SIZE", "256", alice).is_ok());
    }

    #[test]
    fn a_picture_object_is_marked_as_one() {
        let (mut w, p, alice) = scene();
        let painting = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.move_to(painting, Dbref::LIMBO).unwrap();
        w.set_attr(painting, "PICTURE", "/assets/portrait.jpg", Dbref::GOD)
            .unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        let found = v.things.iter().find(|c| c.name == "Portrait").unwrap();
        assert!(found.is_picture);
        assert!(!v.people.iter().find(|c| c.name == "God").unwrap().is_picture);
    }

    #[test]
    fn the_view_follows_the_viewer_as_they_move() {
        let (mut w, p, alice) = scene();
        assert_eq!(room_view(&w, &p, alice).unwrap().name, "Limbo");

        let hall = grid::exit_in_direction(&w, Dbref::LIMBO, Direction::North)
            .and_then(|e| w.get(e).map(|o| o.destination))
            .unwrap();
        w.move_to(alice, hall).unwrap();

        let v = room_view(&w, &p, alice).unwrap();
        assert_eq!(v.name, "Great Hall");
        // God stayed behind, so the Hall holds only Alice.
        assert_eq!(v.people.len(), 1);
        assert!(v.people[0].is_self);
    }

    #[test]
    fn a_character_nobody_is_connected_to_is_not_on_the_desktop() {
        // Their body is still there — `examine` on the room shows it, and it
        // is somewhere to come back to — but a room full of sleeping icons is
        // a room that looks busy and is empty.
        let (w, mut p, alice) = scene();
        p.disconnect_all(Dbref::GOD);

        let v = room_view(&w, &p, alice).unwrap();
        assert!(
            !v.people.iter().any(|c| c.name == "God"),
            "a sleeper was drawn: {:?}",
            v.people.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        // And you are always drawn: you are here whatever anybody else is.
        assert!(v.people.iter().find(|c| c.name == "Alice").unwrap().connected);
    }

    #[test]
    fn you_are_drawn_even_when_your_own_connection_has_gone() {
        // The moment between a window closing and the world hearing about it,
        // and the case of somebody looking at a room they are standing in
        // through a connection that has just dropped. Drawing everybody except
        // the viewer would be a room with a hole where they are.
        let (w, mut p, alice) = scene();
        p.disconnect_all(alice);
        let v = room_view(&w, &p, alice).unwrap();
        assert!(v.people.iter().any(|c| c.name == "Alice"), "{:?}",
            v.people.iter().map(|c| &c.name).collect::<Vec<_>>());
    }

    #[test]
    fn a_thing_is_never_asleep() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        let v = room_view(&w, &p, alice).unwrap();
        assert!(v.things.iter().find(|c| c.name == "Lamp").unwrap().connected);
    }

    // ---- Remembering a desktop ----

    #[test]
    fn a_new_character_has_no_saved_layout() {
        let (w, _, alice) = scene();
        let event = prefs_event(&w, alice);
        assert_eq!(event["type"], "prefs");
        assert_eq!(event["ui"], serde_json::Value::Null);
    }

    #[test]
    fn a_layout_comes_back_as_it_was_saved() {
        // Uninterpreted: what a window's size means is the page's business,
        // and a server that understood it would need changing every time the
        // page grew a new control.
        let (mut w, _, alice) = scene();
        w.set_attr_internal(alice, "_UI", r#"{"height":320,"minimized":true}"#)
            .unwrap();

        let event = prefs_event(&w, alice);
        assert_eq!(event["ui"]["height"], 320);
        assert_eq!(event["ui"]["minimized"], true);
    }

    #[test]
    fn a_layout_that_was_never_valid_reads_as_none() {
        let (mut w, _, alice) = scene();
        w.set_attr_internal(alice, "_UI", "not json at all").unwrap();
        assert_eq!(prefs_event(&w, alice)["ui"], serde_json::Value::Null);
    }

    #[test]
    fn a_layout_is_checked_before_it_is_kept() {
        assert_eq!(check_prefs(&serde_json::json!({"height": 320})).unwrap(),
                   r#"{"height":320}"#);
        assert_eq!(check_prefs(&serde_json::Value::Null).unwrap(), "");
        // Anything that is not a set of settings is refused.
        assert!(check_prefs(&serde_json::json!("hello")).is_err());
        assert!(check_prefs(&serde_json::json!([1, 2, 3])).is_err());
    }

    #[test]
    fn an_enormous_layout_is_refused() {
        // It is journalled like every other attribute, so a page that sent a
        // megabyte would put a megabyte into every change file after it.
        let huge = serde_json::json!({ "junk": "x".repeat(MAX_PREFS) });
        let err = check_prefs(&huge).unwrap_err();
        assert!(err.contains("no more than"), "{err}");
    }

    #[test]
    fn a_layout_is_the_servers_to_keep_not_a_players_to_set() {
        let (mut w, _, alice) = scene();
        assert!(w.set_attr(alice, "_UI", "{}", alice).is_err());
    }

    // ---- Editors ----

    #[test]
    fn an_editor_carries_what_that_editor_needs_and_no_more() {
        let (mut w, p, alice) = scene();
        let _ = &p;
        w.set_attr(alice, "ZOOM", "180", alice).unwrap();
        w.set_attr_internal(alice, "PICTURE", "/picture/9").unwrap();

        let picture = editor_event(&w, alice, alice, "picture", "").expect("a picture editor");
        assert_eq!(picture["type"], "editor");
        assert_eq!(picture["kind"], "picture");
        assert_eq!(picture["zoom"], 180);
        assert!(picture["picture"].as_str().unwrap().starts_with("/picture/9"));
        assert!(picture["source"].is_null(), "a picture editor carries a script");

        let script = editor_event(&w, alice, alice, "script", "").expect("a script editor");
        assert!(script["source"].is_string());
        assert!(script["zoom"].is_null(), "a script editor carries a frame");
    }

    #[test]
    fn a_rooms_properties_show_the_picture_it_actually_wears() {
        // Reported as there being no way to ask a room for a description. The
        // window drew its picture from `PICTURE`; a room wears one as
        // `BACKGROUND`, so a room's window had no picture in it at all — and
        // therefore nothing to right-click.
        let (mut w, p, alice) = scene();
        let room = w.create(ObjType::Room, "Great Hall", alice).unwrap();
        w.set_attr_internal(room, "BACKGROUND", "/picture/9").unwrap();

        // `starts_with`, because a picture URL carries a version on the end so
        // a changed picture is not served from a browser's cache.
        let shown = object_view(&w, &p, alice, room).unwrap();
        assert!(
            shown.picture.starts_with("/picture/9"),
            "a room shows no picture: {:?}",
            shown.picture
        );
        assert_eq!(shown.picture_attr, "BACKGROUND");

        // And a thing still says what it always did.
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.set_attr_internal(lamp, "PICTURE", "/picture/8").unwrap();
        let shown = object_view(&w, &p, alice, lamp).unwrap();
        assert!(shown.picture.starts_with("/picture/8"), "{:?}", shown.picture);
        assert_eq!(shown.picture_attr, "PICTURE");
    }

    #[test]
    fn only_a_picture_this_server_can_open_is_offered_up_to_be_described() {
        // The rule used to be "was it uploaded", which refused every room that
        // had never had a picture dropped on it — and those rooms are looking
        // at one of the five scenes this server ships, which is a file on this
        // disk and as describable as anything else. What is still refused is a
        // picture somewhere else entirely: an address is not bytes.
        let (mut w, p, alice) = scene();
        let shipped = w.create(ObjType::Room, "Library", alice).unwrap();
        w.set_attr_internal(shipped, "BACKGROUND", "/assets/backgrounds/library.jpg")
            .unwrap();
        assert!(
            object_view(&w, &p, alice, shipped).unwrap().describable,
            "a room wearing one of the server's own scenes could not be described"
        );

        let uploaded = w.create(ObjType::Room, "Solar", alice).unwrap();
        w.set_attr_internal(uploaded, "BACKGROUND", "/picture/9").unwrap();
        w.set_attr_internal(uploaded, "_PIC_FULL", "a".repeat(64)).unwrap();
        assert!(object_view(&w, &p, alice, uploaded).unwrap().describable);

        let elsewhere = w.create(ObjType::Room, "Away", alice).unwrap();
        w.set_attr_internal(elsewhere, "BACKGROUND", "https://example.com/hall.jpg")
            .unwrap();
        assert!(
            !object_view(&w, &p, alice, elsewhere).unwrap().describable,
            "a picture on somebody else's machine was offered up to be described"
        );

        let bare = w.create(ObjType::Room, "Blank", alice).unwrap();
        w.set_attr_internal(bare, "BACKGROUND", "").unwrap();
        assert!(!object_view(&w, &p, alice, bare).unwrap().describable);
    }

    #[test]
    fn every_picture_in_the_window_is_offered_up_to_be_described() {
        // Reported as: the portrait at the top of the properties window offered
        // to have a description written and the settings row holding the very
        // same picture did not. The offer belongs on each picture, so it is
        // sent on each row that is one.
        let (mut w, p, alice) = scene();
        let room = w.create(ObjType::Room, "Library", alice).unwrap();
        w.set_attr_internal(room, "BACKGROUND", "/assets/backgrounds/library.jpg")
            .unwrap();
        let shown = object_view(&w, &p, alice, room).unwrap();

        let background = shown
            .attributes
            .iter()
            .find(|a| a.name == "BACKGROUND")
            .expect("a room keeps a row for its background");
        assert_eq!(background.opens, "picture");
        assert!(
            background.described,
            "the row holding the room's picture did not offer to describe it"
        );

        // And nothing that is not a picture pretends to be one, whatever else
        // is true of the object.
        for other in shown.attributes.iter().filter(|a| a.opens != "picture") {
            assert!(!other.described, "{} was offered up as a picture", other.name);
        }
    }

    #[test]
    fn a_person_is_not_offered_a_view_to_choose() {
        // Opening a player shows who they are. A room will want its own list
        // of views one day, and inventing it before anybody has decided what
        // is on it would mean living with the guess.
        let (mut w, p, alice) = scene();
        let thing = w.create(ObjType::Thing, "Lamp", alice).unwrap();

        let offered = |id| {
            object_view(&w, &p, alice, id)
                .unwrap()
                .attributes
                .iter()
                .any(|a| a.name == "VIEW")
        };
        assert!(offered(thing), "a thing should choose how it opens");
        assert!(!offered(alice), "a person was offered a view");
        assert!(!offered(Dbref::LIMBO), "a room was offered a view");
    }

    #[test]
    fn an_attribute_left_over_from_another_kind_is_not_offered() {
        // Changing what a spec applies to leaves the old values behind on
        // everything that already had them — and a stale `VIEW` on a player
        // would be offered as a plain text box, the one editor that fits
        // anything and validates nothing.
        let (mut w, p, alice) = scene();
        w.set_attr_internal(alice, "VIEW", "folder").unwrap();
        assert_eq!(w.attr_value(alice, "VIEW"), Some("folder"));

        let v = object_view(&w, &p, alice, alice).unwrap();
        assert!(
            !v.attributes.iter().any(|a| a.name == "VIEW"),
            "a leftover was offered as a box"
        );
    }

    #[test]
    fn the_chooser_lists_what_you_own_and_nothing_else() {
        // Owned rather than merely controlled: controlling something is a
        // permission question asked per object, and answering it for every
        // object in a world to build a list is a great deal of work for a list
        // nobody asked to be exhaustive.
        let (mut w, p, alice) = scene();
        let _ = &p;
        let hers = w.create(ObjType::Thing, "Portrait", alice).unwrap();
        w.set_attr_internal(hers, "PICTURE", "/picture/9").unwrap();
        let plain = w.create(ObjType::Thing, "Rock", alice).unwrap();
        let theirs = w.create(ObjType::Thing, "Statue", Dbref::GOD).unwrap();
        w.set_attr_internal(theirs, "PICTURE", "/picture/8").unwrap();

        let listed = editor_event(&w, alice, alice, "pictures", "").unwrap();
        let names: Vec<&str> = listed["pictures"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        assert!(names.contains(&"Portrait"), "{names:?}");
        assert!(!names.contains(&"Rock"), "something with no picture: {names:?}");
        assert!(!names.contains(&"Statue"), "somebody else's: {names:?}");
        let _ = plain;
    }

    #[test]
    fn only_a_moderator_may_look_at_somebody_elses_pictures() {
        // The same question the Approval Gallery asks, so there is one answer
        // to "is this an administrator" rather than two that can disagree.
        let (w, p, alice) = scene();
        let _ = &p;
        assert_eq!(
            editor_event(&w, alice, alice, "pictures", "").unwrap()["may_choose_owner"],
            false
        );
        assert_eq!(
            editor_event(&w, Dbref::GOD, Dbref::GOD, "pictures", "").unwrap()["may_choose_owner"],
            true
        );
    }

    #[test]
    fn a_listed_picture_says_whether_this_viewer_may_change_it() {
        // Asked per object rather than assumed from the listing: an
        // administrator looking at somebody else's things is looking, and the
        // window should say so rather than offering controls that the server
        // would then refuse.
        let (mut w, p, alice) = scene();
        let _ = &p;
        let theirs = w.create(ObjType::Thing, "Statue", alice).unwrap();
        w.set_attr_internal(theirs, "PICTURE", "/picture/8").unwrap();

        let listed = editor_event(&w, Dbref::GOD, alice, "pictures", "").unwrap();
        let statue = listed["pictures"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "Statue")
            .expect("it should be listed");
        // God may change anything; the field is filled in per object.
        assert!(statue["mine"].is_boolean(), "{statue}");
    }

    #[test]
    fn an_editor_says_whether_it_may_write() {
        // Reading and changing are two questions. Somebody who may look gets
        // the editor and no controls, which is more useful than being refused.
        let (mut w, p, alice) = scene();
        let _ = &p;
        let mine = w.create(ObjType::Thing, "Mine", alice).unwrap();
        let theirs = w.create(ObjType::Thing, "Theirs", Dbref::GOD).unwrap();

        assert_eq!(editor_event(&w, alice, mine, "picture", "").unwrap()["mine"], true);
        assert_eq!(
            editor_event(&w, alice, theirs, "picture", "").unwrap()["mine"],
            false
        );
    }

    #[test]
    fn a_persons_profiles_are_their_own_business_and_an_administrators() {
        // Your own profiles are a fact about you. Somebody else's are a
        // question about permissions, and the answer is the same one the
        // editor asks.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let ada = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        w.move_to(ada, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut w, ada, &["admin".to_string()]).unwrap();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut w, bob, &["guest".to_string()]).unwrap();

        let seen = |viewer: Dbref, target: Dbref| {
            object_view(&w, &Presence::new(), viewer, target)
                .map(|v| v.profiles)
                .unwrap_or_default()
        };
        // Their own, always.
        assert_eq!(seen(bob, bob), vec!["guest".to_string()]);
        // An admin may look at profiles, so an admin may see whose they are.
        assert_eq!(seen(ada, bob), vec!["guest".to_string()]);
        // Somebody who may not is told nothing rather than told "none", which
        // is why the window draws nothing at all rather than an empty heading.
        assert!(seen(bob, ada).is_empty(), "a guest read an admin's profiles");
    }

    #[test]
    fn an_editor_nobody_has_heard_of_is_refused() {
        // A closed list, because the name is the whole contract: the page
        // draws the widget, and one it does not know would open an empty
        // window that looked like a bug.
        let (mut w, p, alice) = scene();
        let _ = &p;
        w.set_attr(alice, "DESC", "a person", alice).unwrap();
        assert!(editor_event(&w, alice, alice, "spreadsheet", "DESC").is_none());
        for kind in EDITORS {
            // The attribute name is only read by the `value` editor; the rest
            // ignore it, which is why one call covers them all.
            assert!(editor_event(&w, alice, alice, kind, "DESC").is_some(), "{kind}");
        }
        // And `value` needs one. A script can name a kind and an object but has
        // no way to name an attribute, so it is refused rather than guessed at.
        assert!(editor_event(&w, alice, alice, "value", "").is_none());
        assert!(editor_event(&w, alice, alice, "value", "NOSUCHTHING").is_none());
        // Never a server-maintained one, however it is asked for.
        assert!(editor_event(&w, alice, alice, "value", "_PASSWORD").is_none());
    }

    #[test]
    fn the_picture_editor_falls_back_to_the_icon() {
        // What you adjust should be what you were looking at, and the
        // properties window shows the icon when there is no picture.
        let (mut w, p, alice) = scene();
        let _ = &p;
        w.set_attr_internal(alice, "ICON", "/picture/4").unwrap();
        let editor = editor_event(&w, alice, alice, "picture", "").unwrap();
        assert!(editor["picture"].as_str().unwrap().starts_with("/picture/4"));
    }

    // ---- How a picture is framed ----

    #[test]
    fn an_object_nobody_has_framed_shows_the_whole_picture() {
        // The default has to be exactly what the plain rules did before, or
        // every existing world would have its pictures rearranged by an
        // upgrade nobody asked for.
        let (w, p, alice) = scene();
        let v = object_view(&w, &p, alice, alice).unwrap();
        assert_eq!(v.frame, Frame::PLAIN);
        assert_eq!(Frame::PLAIN.zoom, 100);
        assert_eq!((Frame::PLAIN.focus_x, Frame::PLAIN.focus_y), (50, 50));
    }

    #[test]
    fn framing_reaches_the_icon_the_window_and_the_room() {
        // Three places draw a picture and all three must agree, or an object
        // cropped to a face on the desktop would be cropped differently the
        // moment somebody opened it.
        let (mut w, p, alice) = scene();
        for (name, value) in [("ZOOM", "220"), ("FOCUS_X", "30"), ("FOCUS_Y", "70")] {
            w.set_attr(alice, name, value, alice).unwrap();
        }
        let framed = Frame {
            zoom: 220,
            focus_x: 30,
            focus_y: 70,
        };

        assert_eq!(object_view(&w, &p, alice, alice).unwrap().frame, framed);
        let room = room_view(&w, &p, alice).unwrap();
        let hers = room
            .people
            .iter()
            .find(|c| c.dbref == alice.as_i64())
            .expect("her own icon");
        assert_eq!(hers.frame, framed);
    }

    #[test]
    fn a_room_frames_its_own_backdrop() {
        let (mut w, p, alice) = scene();
        w.set_attr_internal(Dbref::LIMBO, "ZOOM", "150").unwrap();
        assert_eq!(room_view(&w, &p, alice).unwrap().frame.zoom, 150);
    }

    #[test]
    fn framing_travels_flattened_so_the_page_reads_it_beside_the_picture() {
        // Flattened rather than nested, because every one of these views is
        // already a bag of fields the page reads directly, and a `frame.zoom`
        // would be the only two-level thing in the protocol.
        let (w, p, alice) = scene();
        let event = object_event(&w, &p, alice, alice).unwrap();
        assert_eq!(event["zoom"], 100);
        assert_eq!(event["focus_x"], 50);
        assert_eq!(event["focus_y"], 50);
    }

    #[test]
    fn nonsense_framing_falls_back_rather_than_breaking_the_view() {
        // The registry validates what a person types, but an attribute can be
        // written by a script or arrive from an older world, and a room that
        // refused to draw would be a worse answer than one drawn plainly.
        let (mut w, p, alice) = scene();
        w.set_attr_internal(alice, "ZOOM", "enormous").unwrap();
        assert_eq!(object_view(&w, &p, alice, alice).unwrap().frame.zoom, 100);
    }

    // ---- A picture that has just been approved ----

    #[test]
    fn approving_a_picture_changes_the_address_the_page_asks_for() {
        // The bug: `/picture/42` is the same address whether it serves the
        // blur or the photograph — the server decides that per viewer, on the
        // bytes. So approving one changed no view, nothing was resent, and the
        // browser went on using the blur it had cached. It looked as though
        // approving did nothing until you reconnected.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let thing = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.set_attr_internal(thing, "PICTURE", "/picture/7").unwrap();
        w.set_attr_internal(thing, "_PIC_AT", "2026-09-01T00:00:00Z").unwrap();
        w.set_attr_internal(thing, "_PIC_STATE", "pending").unwrap();

        let blurred = icon_for(&w, w.get(thing).unwrap());
        w.set_attr_internal(thing, "_PIC_STATE", "approved").unwrap();
        let approved = icon_for(&w, w.get(thing).unwrap());

        assert_ne!(
            blurred, approved,
            "the address did not change, so nothing would be fetched again"
        );
        // Still the same picture, and still the address the server routes.
        assert!(approved.starts_with("/picture/7?"), "{approved}");
    }

    #[test]
    fn a_media_object_wears_its_video_as_its_icon() {
        // Asked for: once a media object has a picture of what is in it, that
        // is its icon. A jukebox drawn as a letter in a box says nothing about
        // what is in it, and the picture already existed — the media window
        // draws exactly this as the poster behind the hole.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let box_ = w.create(ObjType::Thing, "Jukebox", Dbref::GOD).unwrap();
        w.move_to(box_, Dbref::LIMBO).unwrap();

        // Nothing yet: a thing that is not a media object at all, and one that
        // is with nothing in it. Neither invents a picture.
        assert_eq!(icon_for(&w, w.get(box_).unwrap()), "");
        w.set_attr_internal(box_, "VIEW", "media").unwrap();
        assert_eq!(icon_for(&w, w.get(box_).unwrap()), "");

        w.set_attr_internal(
            box_,
            "TEXT",
            "# a line that is not an address, which is skipped\n\
             https://www.youtube.com/watch?v=dQw4w9WgXcQ\n",
        )
        .unwrap();
        assert_eq!(
            icon_for(&w, w.get(box_).unwrap()),
            "https://img.youtube.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
        );

        // A picture of its own wins. Somebody who has said what a thing looks
        // like has said it, and its playlist does not get to argue.
        w.set_attr_internal(box_, "PICTURE", "/assets/backgrounds/tavern.jpg").unwrap();
        assert_eq!(
            icon_for(&w, w.get(box_).unwrap()),
            "/assets/backgrounds/tavern.jpg"
        );
        // And an icon of its own wins over both.
        w.set_attr_internal(box_, "ICON", "/assets/backgrounds/library.jpg").unwrap();
        assert_eq!(
            icon_for(&w, w.get(box_).unwrap()),
            "/assets/backgrounds/library.jpg"
        );
    }

    #[test]
    fn the_approval_queue_does_not_wear_whatever_is_first_in_it() {
        // It is a media object whose playlist is everything waiting to be
        // judged, so the rule above would dress it as whichever video happened
        // to be at the front of a queue. That is nobody's idea of what that
        // object is, and it would change under them as they worked.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        crate::db::bootstrap::seed_admin_tools(&mut w);
        let queue = w
            .iter()
            .find(|o| crate::net::music::is_queue(&w, o.id))
            .map(|o| o.id)
            .expect("no approval queue was seeded");
        w.set_attr_internal(queue, "TEXT", "https://www.youtube.com/watch?v=dQw4w9WgXcQ")
            .unwrap();
        // Its own icon, the one it is seeded with, and not the video's.
        let icon = icon_for(&w, w.get(queue).unwrap());
        assert!(icon.starts_with("/assets/icons/media-approval.svg"), "{icon}");
        assert!(!icon.contains("youtube"), "{icon}");
    }

    #[test]
    fn replacing_a_picture_changes_the_address_too() {
        // Approving is not the only thing that changes what those bytes are.
        // Uploading over one leaves the state alone and changes the picture.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let thing = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.set_attr_internal(thing, "PICTURE", "/picture/7").unwrap();
        w.set_attr_internal(thing, "_PIC_STATE", "pending").unwrap();
        w.set_attr_internal(thing, "_PIC_AT", "2026-09-01T00:00:00Z").unwrap();
        let before = icon_for(&w, w.get(thing).unwrap());

        w.set_attr_internal(thing, "_PIC_AT", "2026-09-01T09:00:00Z").unwrap();
        assert_ne!(before, icon_for(&w, w.get(thing).unwrap()));
    }

    #[test]
    fn a_picture_that_is_a_plain_path_is_left_as_it_is() {
        // A file the server already had. Those change by being replaced under
        // the same name, which is the web's problem and not ours — and a
        // version on the end would only defeat the caching that makes the
        // shipped art free to serve.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let thing = w.create(ObjType::Thing, "Sign", Dbref::GOD).unwrap();
        w.set_attr_internal(thing, "PICTURE", "/assets/backgrounds/tavern.jpg")
            .unwrap();
        assert_eq!(
            icon_for(&w, w.get(thing).unwrap()),
            "/assets/backgrounds/tavern.jpg"
        );
    }

    #[test]
    fn the_version_says_nothing_about_what_is_behind_it() {
        // The rule about who may see an unapproved picture is asserted on the
        // bytes, and this only decides when to go and ask again. It should not
        // become a second, weaker place that leaks the answer.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        let thing = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.set_attr_internal(thing, "PICTURE", "/picture/7").unwrap();
        w.set_attr_internal(thing, "_PIC_STATE", "pending").unwrap();
        let url = icon_for(&w, w.get(thing).unwrap());
        assert!(!url.contains("pending"), "{url}");
        assert!(!url.contains("approved"), "{url}");
    }

    // ---- The shortcuts bar ----

    /// The names on the bar, leaving out the shortcuts every world is born
    /// with. Most of these tests are about a shortcut somebody made, not about
    /// the furniture that came with the room.
    ///
    /// Filtered by `_TOOL` rather than by name: naming them here meant that
    /// seeding one more — Logout — broke five tests that were not about it.
    fn bar(world: &World, viewer: Dbref) -> Vec<String> {
        shortcuts_view(world, viewer)
            .into_iter()
            .filter(|s| {
                world
                    .attr_value(Dbref::new(s.dbref), crate::db::bootstrap::TOOL_ATTR)
                    .unwrap_or_default()
                    .is_empty()
            })
            .map(|s| s.name)
            .collect()
    }

    #[test]
    fn an_icon_says_whether_things_can_be_dropped_into_it() {
        let (mut w, _, _) = scene();
        let apps = w.create(ObjType::Thing, "Apps", Dbref::GOD).unwrap();
        w.move_to(apps, Dbref::MASTER).unwrap();
        let empty = w.create(ObjType::Thing, "Empty", Dbref::GOD).unwrap();
        w.move_to(empty, Dbref::MASTER).unwrap();
        // Holding something makes it a folder; so does saying it is one.
        let note = w.create(ObjType::Thing, "Note", Dbref::GOD).unwrap();
        w.move_to(note, apps).unwrap();
        w.set_attr(empty, "VIEW", "folder", Dbref::GOD).unwrap();
        let bar = shortcuts_view(&w, Dbref::GOD);
        let folder = |name: &str| bar.iter().find(|i| i.name == name).unwrap().folder;
        assert!(folder("Apps"));
        assert!(folder("Empty"));
        assert!(!folder("Logout"), "a script is not somewhere to put things");
        assert!(!folder("Messages"));
    }

    #[test]
    fn a_new_world_comes_with_the_shortcuts_it_seeds() {
        let (w, _, _) = scene();
        let names: Vec<String> = shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        // Admin, which only a moderator sees, and the rest, which everybody
        // does — a way out that some people could not see would not be one,
        // and an application nobody could reach would not be an application.
        assert_eq!(
            names,
            [
                "Admin",
                "Calendar",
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
    }

    #[test]
    fn what_is_in_the_master_room_appears_on_every_desktop() {
        let (mut w, _, _) = scene();
        let help = w.create(ObjType::Thing, "Help", Dbref::GOD).unwrap();
        w.move_to(help, Dbref::MASTER).unwrap();

        assert_eq!(bar(&w, Dbref::GOD), ["Help"]);
        let shortcuts = shortcuts_view(&w, Dbref::GOD);
        let found = shortcuts
            .iter()
            .find(|s| s.name == "Help")
            .expect("the Help shortcut");
        assert_eq!(found.dbref, help.as_i64());
    }

    #[test]
    fn several_shortcuts_come_back_in_a_settled_order() {
        // Alphabetical. Creation order is the order they happened to be added
        // in, which nobody chose and nobody can predict.
        let (mut w, _, _) = scene();
        for name in ["Help", "Mail", "Settings"] {
            let it = w.create(ObjType::Thing, name, Dbref::GOD).unwrap();
            w.move_to(it, Dbref::MASTER).unwrap();
        }
        assert_eq!(bar(&w, Dbref::GOD), ["Help", "Mail", "Settings"]);
    }

    #[test]
    fn a_hidden_shortcut_is_not_shown() {
        let (mut w, _, _) = scene();
        let hidden = w.create(ObjType::Thing, "Secret", Dbref::GOD).unwrap();
        w.move_to(hidden, Dbref::MASTER).unwrap();
        let mut flags = w.get(hidden).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(hidden, flags).unwrap();
        let names: Vec<String> = shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!names.contains(&"Secret".to_string()), "{names:?}");
    }

    #[test]
    fn a_shortcut_carries_its_picture_like_any_other_icon() {
        let (mut w, _, _) = scene();
        let it = w.create(ObjType::Thing, "Map", Dbref::GOD).unwrap();
        w.move_to(it, Dbref::MASTER).unwrap();
        w.set_attr(it, "PICTURE", "/assets/map.png", Dbref::GOD).unwrap();

        let shortcuts = shortcuts_view(&w, Dbref::GOD);
        let map = shortcuts
            .iter()
            .find(|s| s.name == "Map")
            .expect("the Map shortcut");
        assert_eq!(map.icon, "/assets/map.png");
        assert!(map.is_picture);
    }

    #[test]
    fn the_shortcuts_serialize_with_the_type_the_page_switches_on() {
        let (w, _, _) = scene();
        let event = shortcuts_event(&w, Dbref::GOD);
        assert_eq!(event["type"], "shortcuts");
        assert!(event["shortcuts"].is_array());
    }

    // ---- Crowded rooms ----

    /// A room with `count` people in it, connected in order, plus Alice.
    fn crowded(count: usize) -> (World, Presence, Dbref, Vec<Dbref>) {
        let (mut w, mut p, alice) = scene();
        let mut people = Vec::new();
        for n in 0..count {
            let who = w
                .create(ObjType::Player, format!("Person{n}"), Dbref::GOD)
                .unwrap();
            w.move_to(who, Dbref::LIMBO).unwrap();
            w.set_attr_internal(who, "_ARRIVED", format!("2026-08-30T00:00:{n:02}Z"))
                .unwrap();
            p.connect(who, "10.0.0.1");
            people.push(who);
        }
        (w, p, alice, people)
    }

    fn rules() -> CrowdRules {
        CrowdRules {
            before_crowd: 6,
            individual: 4,
            thumbnails: 4,
        }
    }

    #[test]
    fn a_room_that_is_not_crowded_shows_everyone() {
        let (w, p, alice, _) = crowded(3);
        let v = room_view_with(&w, &p, alice, rules()).unwrap();
        // Alice, God and three others: five, which is not a crowd.
        assert!(v.crowd.is_none(), "{:?}", v.crowd);
        assert_eq!(v.people.len(), 5);
    }

    #[test]
    fn a_crowded_room_keeps_the_least_idle_and_folds_the_rest() {
        let (w, _, alice, people) = crowded(8);

        // Built from scratch rather than added to, so nobody has a second
        // session quietly making them look busier than they are.
        let now = time::OffsetDateTime::now_utc();
        let mut p = Presence::new();
        p.connect_at(alice, "10.0.0.1", now - time::Duration::seconds(300));
        p.connect_at(Dbref::GOD, "console", now - time::Duration::seconds(300));
        for (n, person) in people.iter().enumerate() {
            p.connect_at(*person, "10.0.0.1", now - time::Duration::seconds(300));
            // Person7 spoke most recently, then Person6, and so on back.
            p.touch_at(*person, now - time::Duration::seconds((8 - n) as i64));
        }

        let v = room_view_with(&w, &p, alice, rules()).unwrap();
        let crowd = v.crowd.as_ref().expect("it should be crowded");

        let folded: Vec<&str> = crowd.members.iter().map(|m| m.name.as_str()).collect();
        // The four who spoke most recently are the ones kept out of the fold.
        assert!(!folded.contains(&"Person7"), "{folded:?}");
        assert!(!folded.contains(&"Person6"), "{folded:?}");
        assert!(!folded.contains(&"Person5"), "{folded:?}");
        assert!(!folded.contains(&"Person4"), "{folded:?}");
        // And the quietest were folded in.
        assert!(crowd.count > 0);
        assert!(folded.contains(&"Person0"), "{crowd:?}");
        // Everybody is still in `people` whether folded or not: how many faces
        // fit on the bar is a question about pixels, and the fold is only the
        // server's advice about who matters most.
        let here: Vec<&str> = v.people.iter().map(|c| c.name.as_str()).collect();
        assert!(here.contains(&"Person0"), "{here:?}");
        assert!(here.contains(&"Person7"), "{here:?}");
    }

    #[test]
    fn a_crowded_room_never_folds_you_away_from_yourself() {
        let (w, mut p, alice, people) = crowded(10);
        // Alice has been quiet for a long time; everyone else just spoke.
        let now = time::OffsetDateTime::now_utc();
        p.connect_at(alice, "10.0.0.1", now - time::Duration::seconds(9999));
        for person in &people {
            p.touch_at(*person, now);
        }

        let v = room_view_with(&w, &p, alice, rules()).unwrap();
        assert!(
            v.people.iter().any(|c| c.is_self),
            "the viewer is not in the room at all"
        );
        let crowd = v.crowd.as_ref().unwrap();
        assert!(!crowd.members.iter().any(|m| m.is_self));
    }

    #[test]
    fn the_faces_on_the_icon_are_the_most_recent_arrivals_among_those_folded_in() {
        let (w, p, alice, _) = crowded(10);
        let v = room_view_with(&w, &p, alice, rules()).unwrap();
        let crowd = v.crowd.as_ref().unwrap();

        assert!(crowd.faces.len() <= rules().thumbnails);
        assert!(!crowd.faces.is_empty());
        // Every face is someone actually in the crowd.
        for face in &crowd.faces {
            assert!(
                crowd.members.iter().any(|m| m.dbref == face.dbref),
                "{face:?} is not in the crowd"
            );
        }
        // And they are the newest arrivals, not the oldest.
        let newest = crowd
            .members
            .iter()
            .map(|m| arrived_at(&w, Dbref::new(m.dbref)))
            .max()
            .unwrap();
        assert_eq!(arrived_at(&w, Dbref::new(crowd.faces[0].dbref)), newest);
    }

    #[test]
    fn everybody_here_is_in_the_list_once_whether_folded_or_not() {
        // The rule used to be that a folded person left the list. It is not any
        // more: they are drawn on the title bar, which shows as many as fit and
        // counts the rest, so the list is everybody and the fold is advice.
        let (w, p, alice, _) = crowded(12);
        let v = room_view_with(&w, &p, alice, rules()).unwrap();
        let crowd = v.crowd.as_ref().unwrap();

        // Alice, God and twelve others.
        assert_eq!(v.people.len(), 14);
        let mut seen: Vec<i64> = v.people.iter().map(|c| c.dbref).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 14, "somebody is in the room twice");
        for member in &crowd.members {
            assert!(
                v.people.iter().any(|c| c.dbref == member.dbref),
                "{} was folded out of the room entirely",
                member.name
            );
        }
    }

    #[test]
    fn the_crowd_is_listed_in_a_settled_order() {
        // The window that opens on it should not reshuffle itself.
        let (w, p, alice, _) = crowded(10);
        let a = room_view_with(&w, &p, alice, rules()).unwrap();
        let b = room_view_with(&w, &p, alice, rules()).unwrap();
        assert_eq!(a.crowd, b.crowd);

        let names: Vec<&str> = a
            .crowd
            .as_ref()
            .unwrap()
            .members
            .iter()
            .map(|m| m.name.as_str())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn things_are_never_folded_into_a_crowd() {
        // A crowd is people. A room full of furniture is not a crowd.
        let (mut w, p, alice, _) = crowded(10);
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let v = room_view_with(&w, &p, alice, rules()).unwrap();
        assert!(v.things.iter().any(|c| c.name == "Lamp"));
        assert!(
            !v.crowd
                .as_ref()
                .unwrap()
                .members
                .iter()
                .any(|m| m.name == "Lamp")
        );
    }

    #[test]
    fn a_viewer_who_is_nowhere_has_no_view() {
        let (mut w, p, alice) = scene();
        w.move_to(alice, Dbref::NOTHING).unwrap();
        assert!(room_view(&w, &p, alice).is_none());
        assert!(room_view(&w, &p, Dbref(999)).is_none());
    }

    // ---- Where a newcomer goes ----
    //
    // The page used to work this out on its way to drawing: the lattice, the
    // overlap test and the search for a free slot were all in the browser,
    // and the answer was told to the room afterwards.

    #[test]
    fn a_slot_is_a_column_at_a_time() {
        let desk = Desk { width: 1280, height: 800 };
        // Down the first column before starting the second, which is how a
        // desktop has always filled.
        assert_eq!(desk.slot_at(0), Spot { x: GRID_LEFT, y: GRID_TOP });
        assert_eq!(
            desk.slot_at(1),
            Spot { x: GRID_LEFT, y: GRID_TOP + GRID_STEP }
        );
        let down = (800 - GRID_TOP - GRID_BOTTOM) / GRID_STEP;
        assert_eq!(
            desk.slot_at(down),
            Spot { x: GRID_LEFT + GRID_STEP, y: GRID_TOP },
            "the second column does not start at the top"
        );
        assert_eq!(desk.slots(), down * ((1280 - GRID_LEFT) / GRID_STEP));
    }

    #[test]
    fn a_window_too_small_for_a_single_slot_still_has_one() {
        // Somebody with a very short window would otherwise divide by a column
        // of zero icons, and every slot would land in the same place.
        let tiny = Desk { width: 320, height: 240 };
        assert!(tiny.slots() >= 1);
        assert_eq!(tiny.slot_at(0), Spot { x: GRID_LEFT, y: GRID_TOP });
        assert_ne!(tiny.slot_at(1), tiny.slot_at(0), "two slots in one place");
    }

    #[test]
    fn the_first_row_is_the_top_of_the_desktop() {
        // Reported: nothing could be put in the top row. Dropped at the top of
        // the screen, an icon went to a row 90 pixels down — under where the
        // icon column begins — which read as the second row.
        assert_eq!(snapped(30, 20), Spot { x: GRID_LEFT, y: GRID_TOP });
        assert_eq!(snapped(500, 0), Spot { x: GRID_LEFT + 5 * GRID_STEP, y: GRID_TOP });
        // And the top is the top: a drop twenty pixels down is on it.
        assert_eq!(snapped(GRID_LEFT, 20).y, GRID_TOP);
    }

    #[test]
    fn places_written_on_the_old_grid_move_with_it_once() {
        let mut w = World::new();
        bootstrap(&mut w, Some("opensesame")).unwrap();
        let first = w.create(ObjType::Thing, "First", Dbref::GOD).unwrap();
        let second = w.create(ObjType::Thing, "Second", Dbref::GOD).unwrap();
        let loose = w.create(ObjType::Thing, "Never placed", Dbref::GOD).unwrap();
        for (id, x, y) in [(first, 20, 90), (second, 116, 186)] {
            w.set_attr_internal(id, "_DX", x.to_string()).unwrap();
            w.set_attr_internal(id, "_DY", y.to_string()).unwrap();
        }
        let at = |w: &World, id| Spot::of(w.get(id).unwrap());

        assert_eq!(move_to_current_grid(&mut w), 2);
        // The old first row is the new first row, not the second.
        assert_eq!(at(&w, first), Some(Spot { x: 20, y: GRID_TOP }));
        assert_eq!(at(&w, second), Some(Spot { x: 116, y: GRID_TOP + GRID_STEP }));
        assert_eq!(at(&w, loose), None, "something nobody placed was given a place");

        // Once. A second start must not move them up again.
        assert_eq!(move_to_current_grid(&mut w), 0);
        assert_eq!(at(&w, first), Some(Spot { x: 20, y: GRID_TOP }));
    }

    #[test]
    fn a_big_icon_takes_the_room_it_actually_covers() {
        // `ICON_SIZE` goes to 512, so "one grid step" is not the footprint of
        // one icon: the slots beside a large one are not free.
        let small = icon_box(Spot { x: 0, y: 0 }, 64);
        assert_eq!(small.2, GRID_STEP, "a small icon is one step");
        let large = icon_box(Spot { x: 0, y: 0 }, 512);
        assert_eq!(large.2, 512 + 12);
        assert!(boxes_overlap(large, icon_box(Spot { x: 300, y: 300 }, 64)));
        assert!(!boxes_overlap(small, icon_box(Spot { x: GRID_STEP, y: 0 }, 64)));
    }

    #[test]
    fn a_free_slot_is_one_with_nothing_in_it() {
        let desk = Desk::default();
        // The first is free when nothing is taken.
        assert_eq!(free_slot(&desk, &[], 64, desk.slots()), desk.slot_at(0));
        // With the first taken, the next one down.
        let taken = vec![icon_box(desk.slot_at(0), 64)];
        assert_eq!(free_slot(&desk, &taken, 64, desk.slots()), desk.slot_at(1));
        // A hole is filled before the arrangement grows.
        let taken = vec![icon_box(desk.slot_at(1), 64)];
        assert_eq!(free_slot(&desk, &taken, 64, desk.slots()), desk.slot_at(0));
    }

    #[test]
    fn a_covered_desktop_is_not_searched_for_ever() {
        // And every icon past the last slot gets a place of its own rather
        // than all of them getting the same one, which is stacking — the thing
        // the search exists to avoid.
        let desk = Desk { width: 320, height: 300 };
        let taken: Vec<(i64, i64, i64)> = (0..desk.slots())
            .map(|i| icon_box(desk.slot_at(i), 64))
            .collect();
        let limit = desk.slots() + 3;
        let first = free_slot(&desk, &taken, 64, limit);
        let mut with_first = taken.clone();
        with_first.push(icon_box(first, 64));
        let second = free_slot(&desk, &with_first, 64, limit);
        assert_ne!(first, second, "two newcomers were stacked");
    }

    #[test]
    fn a_newcomer_is_placed_only_where_something_has_been_placed() {
        let (mut w, _, alice) = a_shelf();
        let hall = w.get(alice).unwrap().location;
        let names: Vec<Dbref> = w.get(hall).unwrap().contents.clone();
        let things: Vec<Dbref> = names
            .into_iter()
            .filter(|id| w.is_type(*id, ObjType::Thing))
            .collect();

        // Nothing placed: the column is the arrangement and is left alone.
        assert_eq!(place_newcomers(&mut w, hall, Desk::default()), 0);
        assert!(things.iter().all(|id| Spot::of(w.get(*id).unwrap()).is_none()));

        // One placed by hand, and the rest are given somewhere to be.
        w.set_attr_internal(things[0], "_DX", "300").unwrap();
        w.set_attr_internal(things[0], "_DY", "120").unwrap();
        assert_eq!(place_newcomers(&mut w, hall, Desk::default()), things.len() - 1);
        assert!(things.iter().all(|id| Spot::of(w.get(*id).unwrap()).is_some()));
        // The one somebody put somewhere stays where they put it.
        assert_eq!(
            Spot::of(w.get(things[0]).unwrap()),
            Some(Spot { x: 300, y: 120 })
        );
        // And a second pass has nothing left to do.
        assert_eq!(place_newcomers(&mut w, hall, Desk::default()), 0);
    }

    #[test]
    fn nobody_is_ever_placed() {
        // A person is drawn on the title bar and has no place on the desktop
        // to be given. Placing one would write a position nothing reads.
        let (mut w, _, alice) = a_shelf();
        let hall = w.get(alice).unwrap().location;
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, hall).unwrap();
        w.set_attr_internal(lamp, "_DX", "300").unwrap();
        w.set_attr_internal(lamp, "_DY", "120").unwrap();

        place_newcomers(&mut w, hall, Desk::default());
        assert!(Spot::of(w.get(alice).unwrap()).is_none(), "a person was placed");
    }

    // ---- The order things come in ----
    //
    // The page used to sort what it was sent, from a preference the server was
    // holding for it. Now the server sorts, and the preference is a choice
    // from a list it keeps — the same bargain as the theme.

    /// Three things in a room, made in one order and named in another.
    ///
    /// In the Hall rather than in Limbo: a world is seeded with a game and a
    /// media player, and a test about order should be about the things it put
    /// there rather than about what came with the furniture.
    fn a_shelf() -> (World, Presence, Dbref) {
        let (mut w, p, alice) = scene();
        let hall = w
            .iter()
            .find(|o| o.name == "Great Hall")
            .map(|o| o.id)
            .expect("the scene digs one");
        w.move_to(alice, hall).unwrap();
        w.move_to(Dbref::GOD, hall).unwrap();
        for name in ["Zither", "Anvil", "Mirror"] {
            let made = w.create(ObjType::Thing, name, Dbref::GOD).unwrap();
            w.move_to(made, hall).unwrap();
        }
        (w, p, alice)
    }

    fn thing_names(v: &RoomView) -> Vec<&str> {
        v.things.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn things_come_in_the_order_this_viewer_asked_for() {
        let (mut w, p, alice) = a_shelf();

        // Nobody has asked for anything, so: the order they came into
        // existence, said plainly rather than left to however the room holds
        // its contents.
        let plain = room_view(&w, &p, alice).unwrap();
        assert_eq!(thing_names(&plain), vec!["Zither", "Anvil", "Mirror"]);

        w.set_attr(alice, "ARRANGE", "name", alice).unwrap();
        let by_name = room_view(&w, &p, alice).unwrap();
        assert_eq!(thing_names(&by_name), vec!["Anvil", "Mirror", "Zither"]);

        w.set_attr(alice, "ARRANGE", "arrival", alice).unwrap();
        let by_arrival = room_view(&w, &p, alice).unwrap();
        assert_eq!(
            thing_names(&by_arrival),
            vec!["Mirror", "Anvil", "Zither"],
            "newest first"
        );
    }

    #[test]
    fn one_persons_order_is_not_everybody_elses() {
        // It is a preference and not a property of the room: two people
        // standing in one room may read it in two different orders, which is
        // exactly why this could not be settled once for the room.
        let (mut w, p, alice) = a_shelf();
        w.set_attr(alice, "ARRANGE", "name", alice).unwrap();

        let hers = room_view(&w, &p, alice).unwrap();
        assert_eq!(thing_names(&hers), vec!["Anvil", "Mirror", "Zither"]);
        let his = room_view(&w, &p, Dbref::GOD).unwrap();
        assert_eq!(thing_names(&his), vec!["Zither", "Anvil", "Mirror"]);
    }

    #[test]
    fn the_order_is_the_same_every_time_it_is_asked() {
        // The room is sent again whenever it hashes differently, so an order
        // that wobbled would be an endless conversation.
        let (mut w, p, alice) = a_shelf();
        for order in ["default", "name", "arrival"] {
            w.set_attr(alice, "ARRANGE", order, alice).unwrap();
            let a = room_view(&w, &p, alice).unwrap();
            let b = room_view(&w, &p, alice).unwrap();
            assert_eq!(a.things, b.things, "{order} wobbles");
        }
    }

    #[test]
    fn two_things_named_the_same_still_have_an_order() {
        // `sort_by` is stable, but the *input* is a room's contents and that
        // is not something to rely on: the tie is broken on the dbref, which
        // is the one thing no two objects share.
        let (mut w, p, alice) = a_shelf();
        let hall = w.get(alice).unwrap().location;
        let mut made = Vec::new();
        for _ in 0..3 {
            let one = w.create(ObjType::Thing, "Candle", Dbref::GOD).unwrap();
            w.move_to(one, hall).unwrap();
            made.push(one.as_i64());
        }
        w.set_attr(alice, "ARRANGE", "name", alice).unwrap();
        let v = room_view(&w, &p, alice).unwrap();
        let refs: Vec<i64> = v
            .things
            .iter()
            .filter(|c| c.name == "Candle")
            .map(|c| c.dbref)
            .collect();
        assert_eq!(refs, made);
    }

    #[test]
    fn who_is_here_reads_newest_first_whatever_the_things_do() {
        // The strip is about who has just walked in, so it does not follow the
        // preference the icons follow.
        let (mut w, mut p, alice) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        p.connect(bob, "10.0.0.2");

        for order in ["default", "name", "arrival"] {
            w.set_attr(alice, "ARRANGE", order, alice).unwrap();
            let v = room_view(&w, &p, alice).unwrap();
            assert_eq!(
                v.people.first().map(|c| c.name.as_str()),
                Some("Bob"),
                "{order}: the newest arrival is not first"
            );
        }
    }

    #[test]
    fn an_order_nobody_recognises_reads_as_the_default() {
        let (mut w, _, alice) = scene();
        assert_eq!(arrange_of(&w, alice), "default");
        w.set_attr_internal(alice, "ARRANGE", "sideways").unwrap();
        assert_eq!(arrange_of(&w, alice), "default");
        w.set_attr_internal(alice, "ARRANGE", "name").unwrap();
        assert_eq!(arrange_of(&w, alice), "name");
    }

    #[test]
    fn the_order_travels_with_the_theme_and_not_inside_the_layout() {
        // The layout blob is the page's own business and the server does not
        // read it. An order is a choice from a list the server keeps, so it
        // sits beside the theme instead.
        let (mut w, _, alice) = scene();
        w.set_attr(alice, "ARRANGE", "arrival", alice).unwrap();
        let prefs = prefs_event(&w, alice);
        assert_eq!(prefs["arrange"], "arrival");
        assert!(prefs["ui"].is_null(), "the order leaked into the layout");
    }

    #[test]
    fn the_view_serializes_with_the_type_the_page_switches_on() {
        let (w, p, alice) = scene();
        let event = room_event(&w, &p, alice).unwrap();
        assert_eq!(event["type"], "room");
        assert_eq!(event["name"], "Limbo");
        // Two lists, because they are drawn in two places.
        assert!(event["people"].is_array());
        assert!(event["things"].is_array());
        assert!(event["contents"].is_null(), "the old single list is still sent");
        assert!(event["exits"].is_array());
    }

    // ---- Opening an object ----

    #[test]
    fn opening_a_thing_shows_what_it_is_and_who_owns_it() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        w.set_attr(lamp, "DESC", "It is dented.", alice).unwrap();

        let v = object_view(&w, &p, alice, lamp).unwrap();
        assert_eq!(v.kind, "window");
        assert_eq!(v.name, "Brass Lamp");
        assert_eq!(v.what, "thing");
        assert_eq!(v.owner, "Alice");
        assert_eq!(v.desc, "It is dented.");
        assert!(v.mine, "she owns it");
    }

    #[test]
    fn a_room_you_do_not_own_offers_you_nothing_to_change() {
        // Reported as a hole: a room renamed by somebody who did not own it.
        // Asserted end to end here — the window's own answer, the permission
        // behind it, and the command itself — because "the window should not
        // have offered it" and "the world should have refused it" are two
        // separate promises and either one alone is not enough.
        use crate::db::object::ObjType;
        let (mut w, p, alice) = scene();
        let hall = w.create(ObjType::Room, "Great Hall", Dbref::GOD).unwrap();
        w.move_to(alice, hall).unwrap();

        // The window offers no name field, because it is not hers to change.
        assert!(!object_view(&w, &p, alice, hall).unwrap().mine);
        // Nor does the desktop's own right-click, which opens the same room.
        assert!(!room_view(&w, &p, alice).unwrap().mine);
        // And the command refuses her whatever the page did or did not draw.
        let said = {
            let mut ctx = crate::cmd::Ctx::new(&mut w, &p, alice);
            crate::cmd::dispatch(
                &mut ctx,
                crate::cmd::commands(),
                &format!("@name #{}=Mine Now", hall.as_i64()),
            );
            ctx.out
                .deliveries()
                .iter()
                .map(|d| d.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(said.contains("do not control"), "{said}");
        assert_eq!(w.get(hall).unwrap().name, "Great Hall", "the room was renamed");
    }

    #[test]
    fn a_room_you_do_own_is_yours_to_rename() {
        // The other half. A check that refused everything would pass the test
        // above and be useless.
        use crate::db::object::ObjType;
        let (mut w, p, alice) = scene();
        let study = w.create(ObjType::Room, "Study", alice).unwrap();
        w.move_to(alice, study).unwrap();
        assert!(object_view(&w, &p, alice, study).unwrap().mine);
        {
            let mut ctx = crate::cmd::Ctx::new(&mut w, &p, alice);
            crate::cmd::dispatch(
                &mut ctx,
                crate::cmd::commands(),
                &format!("@name #{}=Reading Room", study.as_i64()),
            );
        }
        assert_eq!(w.get(study).unwrap().name, "Reading Room");
    }

    #[test]
    fn a_window_carries_the_other_names_so_renaming_cannot_lose_them() {
        // The window offers a name field, and the command behind it takes the
        // name and the aliases together — omitting the aliases clears them.
        // So the window has to know them, or correcting a typo would quietly
        // cost a lamp every word it answered to but one.
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Brass Lamp", alice).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();
        w.set_aliases(lamp, vec!["lamp".into(), "lantern".into()])
            .unwrap();

        let v = object_view(&w, &p, alice, lamp).unwrap();
        assert_eq!(v.aliases, vec!["lamp".to_string(), "lantern".to_string()]);

        // And the round trip the window actually makes: name plus aliases,
        // through the same command a person would type.
        let spec = format!("{};{}", "Oil Lamp", v.aliases.join(";"));
        crate::cmd::dispatch(
            &mut crate::cmd::Ctx::new(&mut w, &p, alice),
            crate::cmd::commands(),
            &format!("@name #{}={spec}", lamp.as_i64()),
        );
        let after = object_view(&w, &p, alice, lamp).unwrap();
        assert_eq!(after.name, "Oil Lamp");
        assert_eq!(
            after.aliases,
            vec!["lamp".to_string(), "lantern".to_string()],
            "renaming threw away the other names"
        );
    }

    #[test]
    fn the_servers_own_attributes_are_never_listed() {
        // Not a viewer's business, and showing them read-only would only invite
        // the question of why they cannot be changed.
        let (w, p, alice) = scene();
        let v = object_view(&w, &p, alice, alice).unwrap();
        let names: Vec<&str> = v.attributes.iter().map(|a| a.name.as_str()).collect();
        assert!(names.contains(&"DESC"), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with('_')), "{names:?}");
    }

    #[test]
    fn attributes_come_back_in_a_settled_order_with_what_they_are_for() {
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.set_attr(lamp, "WICK", "trimmed", alice).unwrap();

        let v = object_view(&w, &p, alice, lamp).unwrap();
        let names: Vec<&str> = v.attributes.iter().map(|a| a.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "the order should not wander");

        let desc = v.attributes.iter().find(|a| a.name == "DESC").unwrap();
        assert!(!desc.about.is_empty(), "a registered attribute says what it is for");
        let wick = v.attributes.iter().find(|a| a.name == "WICK").unwrap();
        assert!(wick.about.is_empty(), "an invented one has nothing to say");
    }

    #[test]
    fn each_attribute_says_which_editor_to_offer() {
        // The registry knows what kind of thing each holds, so adding one there
        // gives it the right editor without the page learning it exists.
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();
        w.set_attr(lamp, "WICK", "trimmed", alice).unwrap();

        let v = object_view(&w, &p, alice, lamp).unwrap();
        let editor = |name: &str| {
            v.attributes.iter().find(|a| a.name == name).unwrap()
        };
        assert_eq!(editor("DESC").editor, "text", "a description is many lines");
        // Not ICON: a picture arrives by being dropped on the thing, and its
        // value is an address the server chose, so the window offers the
        // picture rather than a box to mistype it into.
        assert!(
            !v.attributes.iter().any(|a| a.name == "ICON"),
            "an address the server chose was offered as a box"
        );

        let size = editor("ICON_SIZE");
        assert_eq!(size.editor, "number");
        assert_eq!(size.least, Some(16));
        assert_eq!(size.most, Some(512));

        // One a builder invented gets a plain line, which is the safest thing
        // to offer for something nobody described.
        assert_eq!(editor("WICK").editor, "line");
        assert!(editor("WICK").about.is_empty());
    }

    #[test]
    fn every_settable_attribute_of_a_thing_is_offered() {
        // Which is what makes "every attribute has a default and a way to
        // change it" true from the desktop as well as from the prompt.
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", alice).unwrap();

        let v = object_view(&w, &p, alice, lamp).unwrap();
        let offered: Vec<&str> = v.attributes.iter().map(|a| a.name.as_str()).collect();
        for spec in attr::settable_specs_for(ObjType::Thing) {
            // Except the ones a tool sets. Three numbers describing a crop are
            // not something anybody types, so the window points at the editor
            // — and `@set` still takes them from anybody who would rather.
            if attr::set_by_tool(spec.name) {
                assert!(
                    !offered.contains(&spec.name),
                    "{} is the editor's to set and should not be a box",
                    spec.name
                );
                continue;
            }
            assert!(offered.contains(&spec.name), "{} was not offered", spec.name);
        }
        assert!(v.attributes.iter().all(|a| a.editable));
    }

    #[test]
    fn what_you_do_not_own_is_shown_but_not_offered_for_changing() {
        let (mut w, p, alice) = scene();
        let idol = w.create(ObjType::Thing, "Idol", Dbref::GOD).unwrap();
        w.move_to(idol, Dbref::LIMBO).unwrap();

        let v = object_view(&w, &p, alice, idol).unwrap();
        assert!(!v.mine);
        assert!(v.attributes.iter().all(|a| !a.editable), "{:?}", v.attributes);
        // But she can still read it, which is how looking at things works.
        assert_eq!(v.name, "Idol");
    }

    #[test]
    fn a_picture_object_says_it_is_one() {
        let (mut w, p, alice) = scene();
        let portrait = w.create(ObjType::Thing, "Portrait", alice).unwrap();
        w.set_attr(portrait, "PICTURE", "/assets/portrait.jpg", alice)
            .unwrap();

        let v = object_view(&w, &p, alice, portrait).unwrap();
        assert!(v.is_picture);
        assert_eq!(v.picture, "/assets/portrait.jpg");
    }

    #[test]
    fn opening_a_character_says_whether_anyone_is_there() {
        let (w, p, alice) = scene();
        let v = object_view(&w, &p, alice, alice).unwrap();
        assert_eq!(v.what, "player");
        assert!(v.connected);
        assert!(!v.idle.is_empty(), "a connected character has an idle time");

        // And a character nobody is at is shown as such.
        let mut quiet = p;
        quiet.disconnect_all(Dbref::GOD);
        let v = object_view(&w, &quiet, alice, Dbref::GOD).unwrap();
        assert!(!v.connected);
    }

    #[test]
    fn opening_a_container_lists_what_is_inside() {
        let (mut w, p, alice) = scene();
        let box_ = w.create(ObjType::Thing, "Box", alice).unwrap();
        let coin = w.create(ObjType::Thing, "Coin", alice).unwrap();
        w.move_to(box_, Dbref::LIMBO).unwrap();
        w.move_to(coin, box_).unwrap();

        let v = object_view(&w, &p, alice, box_).unwrap();
        assert_eq!(v.contents.len(), 1);
        assert_eq!(v.contents[0].name, "Coin");
    }

    #[test]
    fn a_hidden_thing_inside_is_not_listed() {
        let (mut w, p, alice) = scene();
        let box_ = w.create(ObjType::Thing, "Box", alice).unwrap();
        let secret = w.create(ObjType::Thing, "Secret", alice).unwrap();
        w.move_to(box_, Dbref::LIMBO).unwrap();
        w.move_to(secret, box_).unwrap();
        let mut flags = w.get(secret).unwrap().flags;
        flags.set("DARK").unwrap();
        w.set_flags(secret, flags).unwrap();

        let v = object_view(&w, &p, alice, box_).unwrap();
        assert!(v.contents.is_empty());
    }

    #[test]
    fn opening_something_that_is_not_there_gives_nothing() {
        let (w, p, alice) = scene();
        assert!(object_view(&w, &p, alice, Dbref(999)).is_none());
    }

    #[test]
    fn the_window_serializes_with_the_type_the_page_switches_on() {
        let (w, p, alice) = scene();
        let event = object_event(&w, &p, alice, alice).unwrap();
        assert_eq!(event["type"], "window");
        assert!(event["attributes"].is_array());
        assert!(event["contents"].is_array());
    }

    #[test]
    fn shortcuts_come_back_in_alphabetical_order() {
        // Creation order is the order they happened to be added in, which
        // nobody chose. A bar you look at every day should put things where
        // they were yesterday.
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        for name in ["Zebra", "apple", "Mango"] {
            let id = w.create(ObjType::Thing, name, Dbref::GOD).unwrap();
            w.move_to(id, Dbref::MASTER).unwrap();
        }
        assert_eq!(bar(&w, Dbref::GOD), ["apple", "Mango", "Zebra"]);
    }

    #[test]
    fn a_shortcut_can_be_kept_to_the_people_who_can_use_it() {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);

        let ada = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, ada, &["player".into()]).unwrap();

        let everyones = w.create(ObjType::Thing, "Notice Board", Dbref::GOD).unwrap();
        w.move_to(everyones, Dbref::MASTER).unwrap();
        let admins = w.create(ObjType::Thing, "Admin", Dbref::GOD).unwrap();
        w.move_to(admins, Dbref::MASTER).unwrap();
        w.set_attr(admins, "VISIBLE_TO", "@approve", Dbref::GOD)
            .unwrap();

        let for_god: Vec<String> = shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(for_god.contains(&"Admin".to_string()), "{for_god:?}");
        assert!(for_god.contains(&"Notice Board".to_string()), "{for_god:?}");

        // Through `bar`, which leaves out the shortcuts every world is seeded
        // with: this is about the two made just above, not the furniture.
        assert_eq!(
            bar(&w, ada),
            ["Notice Board"],
            "a player should be shown only what they can use"
        );
    }

    #[test]
    fn an_empty_visible_to_hides_nothing() {
        let mut w = World::new();
        crate::db::bootstrap::bootstrap(&mut w, Some("opensesame")).unwrap();
        crate::perm::profile::seed(&mut w);
        let ada = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        crate::perm::profile::assign(&mut w, ada, &["player".into()]).unwrap();

        let board = w.create(ObjType::Thing, "Board", Dbref::GOD).unwrap();
        w.move_to(board, Dbref::MASTER).unwrap();
        w.set_attr(board, "VISIBLE_TO", "", Dbref::GOD).unwrap();

        assert_eq!(bar(&w, ada), ["Board"]);
    }

    #[test]
    fn a_person_standing_in_the_master_room_is_not_a_shortcut() {
        // The master room is a container for global objects rather than a
        // place, but nothing stops somebody being sent there — by @teleport,
        // or by a room being destroyed underneath them. They are still a
        // person standing somewhere, not a button on everyone's bar.
        let (mut w, _, _) = scene();
        let ada = w.create(ObjType::Player, "Ada", Dbref::GOD).unwrap();
        w.move_to(ada, Dbref::MASTER).unwrap();

        let names: Vec<String> = shortcuts_view(&w, Dbref::GOD)
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!names.contains(&"Ada".to_string()), "{names:?}");
    }

    #[test]
    fn a_room_or_an_exit_in_the_master_room_is_not_a_shortcut_either() {
        let (mut w, _, _) = scene();
        // A room cannot be moved into another room, but an exit can end up
        // anywhere, and neither is furniture.
        let door = w.create(ObjType::Exit, "north", Dbref::GOD).unwrap();
        w.move_to(door, Dbref::MASTER).unwrap();
        assert!(bar(&w, Dbref::GOD).is_empty());
    }

    #[test]
    fn everything_on_the_bar_is_a_thing() {
        let (mut w, _, _) = scene();
        for name in ["Help", "Mail"] {
            let it = w.create(ObjType::Thing, name, Dbref::GOD).unwrap();
            w.move_to(it, Dbref::MASTER).unwrap();
        }
        assert!(shortcuts_view(&w, Dbref::GOD).iter().all(|s| s.kind == "thing"));
    }

    #[test]
    fn an_icon_says_when_it_arrived_so_the_desktop_can_sort_by_it() {
        // The desktop offers to arrange icons by arrival, which it cannot do
        // unless the icons say when they arrived.
        let (mut w, p, alice) = scene();
        let lamp = w.create(ObjType::Thing, "Lamp", Dbref::GOD).unwrap();
        w.move_to(lamp, Dbref::LIMBO).unwrap();

        let view = room_view(&w, &p, alice).expect("a room");
        let lamp_icon = view
            .things
            .iter()
            .find(|i| i.name == "Lamp")
            .expect("the lamp is in the room");
        assert!(
            !lamp_icon.arrived.is_empty(),
            "an icon that has moved should say when"
        );
        // RFC 3339, which sorts correctly as text — which is the whole reason
        // the desktop can order by it without parsing anything.
        assert!(lamp_icon.arrived.contains('T'), "{}", lamp_icon.arrived);
    }

    // ---- Which of the eight windows -----------------------------------------

    #[test]
    fn auto_leaves_every_world_already_built_exactly_as_it_was() {
        // The whole reason `auto` is the default. Every object everywhere gets
        // this attribute at its default the moment the spec exists, so a
        // concrete default would have restyled every picture in every world.
        let (mut w, _, _) = scene();

        let portrait = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.set_attr(portrait, "PICTURE", "/assets/p.jpg", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, portrait), "picture");

        let box_ = w.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        let coin = w.create(ObjType::Thing, "Coin", Dbref::GOD).unwrap();
        w.move_to(coin, box_).unwrap();
        assert_eq!(view_of(&w, box_), "folder");

        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, rock), "properties");
    }

    #[test]
    fn what_an_object_says_it_is_beats_what_it_looks_like() {
        let (mut w, _, _) = scene();
        let portrait = w.create(ObjType::Thing, "Portrait", Dbref::GOD).unwrap();
        w.set_attr(portrait, "PICTURE", "/assets/p.jpg", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, portrait), "picture");

        w.set_attr(portrait, "VIEW", "properties", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, portrait), "properties");
        // Written however somebody felt like writing it.
        w.set_attr(portrait, "VIEW", "  Note ", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, portrait), "note");
    }

    #[test]
    fn a_portrait_does_not_turn_somebody_into_a_picture() {
        // This shipped. `PICTURE` applies to anything tangible and the
        // properties window offers the control, so most characters have one —
        // and every one of them opened as a bare picture instead of as
        // themselves. Their portrait is shown *in* their window; it is not the
        // whole of what somebody is.
        let (mut w, _, _) = scene();
        let ada = w.create(ObjType::Player, "Ada", Dbref::NOTHING).unwrap();
        w.set_owner(ada, ada).unwrap();
        w.set_attr(ada, "PICTURE", "/assets/ada.jpg", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, ada), "player");
    }

    #[test]
    fn a_view_left_on_a_character_does_not_decide_what_they_are() {
        // This shipped too, and was the worse of the two, because there was no
        // way out of it. The registry says `VIEW` is a thing's attribute — "a
        // player is a person and opening one shows who they are" — so the
        // settings table drops it from a character's window, and the control
        // that would have cleared it was never offered. `view_of` obeyed it
        // anyway, so a character carrying one was stuck.
        let (mut w, _, _) = scene();
        let ada = w.create(ObjType::Player, "Ada", Dbref::NOTHING).unwrap();
        w.set_owner(ada, ada).unwrap();
        // Set the way a real one got there: past the settings table, which
        // would not have offered it.
        w.set_attr_internal(ada, "VIEW", "picture").unwrap();

        assert_eq!(
            view_of(&w, ada),
            "player",
            "a stale VIEW is still deciding a character's window"
        );
        // And it does not get to decide whether a script answers the click
        // either, or the two would disagree about what was asked for.
        assert!(wants_script(&w, ada));
    }

    #[test]
    fn a_thing_still_gets_the_view_it_asked_for() {
        // The gate is about which *kind* of object may ask, and a thing may.
        // Narrowing it must not quietly stop `VIEW` working where it belongs.
        let (mut w, _, _) = scene();
        let box_ = w.create(ObjType::Thing, "Box", Dbref::GOD).unwrap();
        w.set_attr(box_, "VIEW", "note", Dbref::GOD).unwrap();
        assert_eq!(view_of(&w, box_), "note");
    }

    #[test]
    fn auto_never_resolves_to_script() {
        // Whether a script answers a double-click is decided before a window is
        // built at all, so a window never has to say "script".
        let (mut w, _, _) = scene();
        let bell = w.create(ObjType::Thing, "Bell", Dbref::GOD).unwrap();
        w.set_attr(bell, "SCRIPT", "on double_click
  say \"ding\"
end double_click", Dbref::GOD)
            .unwrap();
        assert_ne!(view_of(&w, bell), "script");
        assert!(wants_script(&w, bell), "left to itself, it answers its own click");
    }

    #[test]
    fn telling_an_object_what_to_be_takes_the_click_away_from_its_script() {
        // This is what makes a scripted object's settings reachable, and what
        // makes `script` a choice rather than a thing that happens to you.
        let (mut w, _, _) = scene();
        let bell = w.create(ObjType::Thing, "Bell", Dbref::GOD).unwrap();
        w.set_attr(bell, "SCRIPT", "on double_click
  say \"ding\"
end double_click", Dbref::GOD)
            .unwrap();

        w.set_attr(bell, "VIEW", "folder", Dbref::GOD).unwrap();
        assert!(!wants_script(&w, bell));

        w.set_attr(bell, "VIEW", "script", Dbref::GOD).unwrap();
        assert!(wants_script(&w, bell));
    }

    #[test]
    fn a_note_reads_its_text_and_falls_back_to_its_description() {
        // A sign written before there was anywhere else to put the words.
        let (mut w, p, alice) = scene();
        let sign = w.create(ObjType::Thing, "Sign", Dbref::GOD).unwrap();
        w.move_to(sign, Dbref::LIMBO).unwrap();
        w.set_attr(sign, "DESC", "Weathered oak.", Dbref::GOD).unwrap();

        let v = object_view(&w, &p, alice, sign).unwrap();
        assert_eq!(v.text, "Weathered oak.");

        w.set_attr(sign, "TEXT", "No entry after dark.", Dbref::GOD).unwrap();
        let v = object_view(&w, &p, alice, sign).unwrap();
        assert_eq!(v.text, "No entry after dark.");
    }

    #[test]
    fn the_window_carries_which_one_it_is() {
        let (mut w, p, alice) = scene();
        let rock = w.create(ObjType::Thing, "Rock", Dbref::GOD).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        assert_eq!(object_view(&w, &p, alice, rock).unwrap().view, "properties");

        w.set_attr(rock, "VIEW", "gallery", Dbref::GOD).unwrap();
        assert_eq!(object_view(&w, &p, alice, rock).unwrap().view, "gallery");
    }

    #[test]
    fn only_your_own_window_offers_to_change_your_password() {
        let (mut w, p, alice) = scene();
        let bob = w.create(ObjType::Player, "Bob", Dbref::GOD).unwrap();
        w.move_to(bob, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut w, bob, &["player".into()]).unwrap();

        assert!(object_view(&w, &p, alice, alice).unwrap().may_change_password);
        assert!(
            !object_view(&w, &p, alice, bob).unwrap().may_change_password,
            "somebody else's window must not offer to change their password"
        );

        // Nor does a thing, which has no password to change.
        let rock = w.create(ObjType::Thing, "Rock", alice).unwrap();
        w.move_to(rock, Dbref::LIMBO).unwrap();
        assert!(!object_view(&w, &p, alice, rock).unwrap().may_change_password);
    }

    #[test]
    fn a_guest_is_not_offered_a_control_that_would_refuse_them() {
        // Guests do not have `@password`, and a button that says no when
        // pressed is worse than one that is not there.
        let (mut w, mut p, _) = scene();
        let wanderer = w.create(ObjType::Player, "Wanderer", Dbref::GOD).unwrap();
        w.move_to(wanderer, Dbref::LIMBO).unwrap();
        crate::perm::profile::assign(&mut w, wanderer, &["guest".into()]).unwrap();
        p.connect(wanderer, "10.0.0.9");

        assert!(!object_view(&w, &p, wanderer, wanderer).unwrap().may_change_password);
    }

    #[test]
    fn somebody_inside_a_thing_is_still_somewhere() {
        // Not a nicety. `push_views` skips a view that is `None`, so the
        // alternative to this is not an empty desktop but a stale one — still
        // showing the room they left, with their own icon standing in it.
        let (mut w, p, alice) = scene();
        let cart = w.create(ObjType::Thing, "Cart", alice).unwrap();
        w.set_attr(cart, "DESC", "Straw and old sacking.", alice).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();
        w.move_to(alice, cart).unwrap();

        let view = room_view(&w, &p, alice).expect("inside a cart is somewhere");
        assert_eq!(view.name, "Cart");
        assert_eq!(view.desc, "Straw and old sacking.");
        assert!(view.exits.is_empty(), "a cart has no doors");
    }

    #[test]
    fn being_inside_something_looks_like_it() {
        let (mut w, p, alice) = scene();
        let cart = w.create(ObjType::Thing, "Cart", alice).unwrap();
        w.set_attr(cart, "PICTURE", "/picture/9", alice).unwrap();
        w.move_to(cart, Dbref::LIMBO).unwrap();
        w.move_to(alice, cart).unwrap();

        let view = room_view(&w, &p, alice).unwrap();
        // Which picture, not which spelling: an uploaded picture's address
        // carries a version so that approving one is noticed, and asserting
        // the exact string would break every time that changed.
        assert!(
            view.background.starts_with("/picture/9"),
            "a container has no background of its own, so its picture is the \
             backdrop — got {}",
            view.background
        );
    }

    #[test]
    fn an_exit_is_still_nowhere_to_be() {
        let (mut w, p, alice) = scene();
        let door = w.create(ObjType::Exit, "north", Dbref::GOD).unwrap();
        // Not reachable by any command, but the guard should hold regardless.
        let _ = w.move_to(alice, door);
        assert_eq!(w.get(alice).unwrap().location, Dbref::LIMBO);
        assert!(room_view(&w, &p, alice).is_some());
    }
}

