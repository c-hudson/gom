//! Windows a script can put on someone's screen.
//!
//! Until now a script could only produce *text*. It could say things, tell one
//! person something, or change the world and let the desktop notice — but it
//! could not put a window in front of somebody and ask them a question.
//!
//! A panel is that, described rather than drawn: a title, a list of items, a
//! row of buttons, and a rule about how many items may be picked at once. The
//! page decides what all of that looks like; the script decides what is in it.
//! Neither knows anything about the other's business, which is what keeps this
//! from being one gallery with a coat of paint — the Approval Gallery is
//! written in GOMTalk on top of these, and so is anything else anyone builds.
//!
//! The shape follows the precedent already in the codebase: the settings window
//! is generated from the attribute registry, where the server sends
//! `{name, value, editor, choices}` and the page decides what widget that is.
//! This is that idea one level up.

// The hub starts building and delivering these in 11.2 and 11.3; for now the
// only caller is the test module below.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::db::object::Dbref;

/// How the items are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// A grid of pictures. What the Approval Gallery wants.
    Thumbnails,
    /// A column of names. What a list of things inside something wants.
    #[default]
    List,
}

impl Layout {
    pub fn parse(word: &str) -> Option<Layout> {
        match word.trim().to_lowercase().as_str() {
            "thumbnails" | "thumbnail" | "pictures" | "icons" => Some(Layout::Thumbnails),
            "list" | "lines" | "names" => Some(Layout::List),
            _ => None,
        }
    }
}

/// The shape of the things in a panel.
///
/// A property of the panel and not of each thing in it, because it is a
/// statement about the *kind* of window: a board of discs is a board of discs,
/// and a script that had to say so sixty-four times would say it wrong once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    /// Rectangles with a corner radius, like every other window furniture.
    #[default]
    Square,
    /// Circles. A counter, a token, a piece — a thing you would pick up.
    Round,
}

impl Shape {
    pub fn parse(word: &str) -> Option<Shape> {
        match word.trim().to_lowercase().as_str() {
            "round" | "circle" | "circles" | "disc" | "discs" => Some(Shape::Round),
            "square" | "squares" | "box" | "boxes" => Some(Shape::Square),
            _ => None,
        }
    }
}

/// The colours a script may name.
///
/// A short list of *names*, not CSS. Two reasons, and the second is the one
/// that matters: a name is something the page can render its own way — a red
/// that is legible on the light theme and on the dark one — and text from a
/// script that reached a stylesheet would be a script writing CSS into
/// somebody else's browser.
pub const COLOURS: &[&str] = &[
    "red", "orange", "yellow", "green", "blue", "purple", "pink", "brown", "grey", "black",
    "white",
];

/// Read a colour name, in either spelling of grey and in any case.
///
/// The answer is one of [`COLOURS`] — a `&'static str` rather than the text
/// that was handed in, so what leaves here is always one of ours.
pub fn colour(word: &str) -> Option<&'static str> {
    let word = word.trim().to_lowercase();
    let word = if word == "gray" { "grey".to_string() } else { word };
    COLOURS.iter().copied().find(|known| *known == word)
}

/// How many items may be picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Select {
    /// A list to look at, not to choose from.
    #[default]
    None,
    One,
    Many,
}

impl Select {
    pub fn parse(word: &str) -> Option<Select> {
        match word.trim().to_lowercase().as_str() {
            "none" | "nothing" => Some(Select::None),
            "one" | "single" => Some(Select::One),
            "many" | "several" | "any" => Some(Select::Many),
            _ => None,
        }
    }
}

/// One thing in a panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// What comes back when this is chosen. A dbref for anything from the
    /// world, but a script may use whatever it likes.
    pub key: String,
    pub label: String,
    /// A picture to show. Empty for a plain list.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image: String,
    /// A second line, smaller. Who uploaded it, when, that sort of thing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sub: String,
    /// Drawn as standing out from the rest.
    ///
    /// Whatever "the important ones" means is the script's business — the
    /// winning four in a row, the item that just changed, the one that failed.
    /// The page only knows to make it obvious.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mark: bool,
    /// What colour to draw it, by name. Empty for the window's own.
    ///
    /// One of [`COLOURS`] and nothing else, which is checked where it is set
    /// rather than trusted here.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colour: String,
}

/// One piece in the row under a board: who is playing, and how they stand.
///
/// A piece the colour of the ones on the board, the count written on it, and
/// the name beside it. Said that way round because it is read that way round:
/// the disc is the thing a player recognises, the number is what it is worth,
/// and the name is whose it is. "Black: Ada 2" as a line of text put the one
/// thing nobody was looking for — the word — first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    /// One of [`COLOURS`], checked where it is set.
    pub colour: String,
    /// What is written on the piece. Empty for a bare piece, which is what a
    /// game with nothing to count wants: red is Ada, blue is Bob.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub count: String,
    /// Whose it is.
    pub label: String,
}

/// One button along the bottom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Button {
    /// What comes back when this is pressed.
    pub key: String,
    pub label: String,
    /// Drawn as something to be careful with.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub danger: bool,
    /// Closes the panel and tells the script nothing. Every panel gets one of
    /// these whether or not the script asked, along with the corner cross —
    /// a window somebody cannot back out of is a trap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancel: bool,
}

/// A whole window, ready to send.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    // Always "panel". Skipped when reading back, because a borrowed &'static
    // str cannot be deserialised from a temporary — and it carries no
    // information anyway, being the thing that told the reader it was a panel.
    #[serde(rename = "type", skip_deserializing, default = "panel_kind")]
    pub kind: &'static str,
    pub id: String,
    pub title: String,
    pub layout: Layout,
    pub select: Select,
    /// Lay the items out this many to a row, rather than as many as fit.
    ///
    /// Zero means "as many as fit", which is what a gallery of pictures wants.
    /// A board wants a fixed number: eight columns of Connect Four are eight
    /// columns however wide the window is, or they are not a board.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub columns: u32,
    /// The shape of the items. Squares unless a script says otherwise.
    #[serde(default, skip_serializing_if = "is_square")]
    pub shape: Shape,
    /// A colour behind the items, by name. Empty for the window's own.
    ///
    /// Behind the *items*, which is the part of the window above the rule the
    /// buttons sit under — the buttons keep the window's own ground, because
    /// they are the window's furniture rather than the script's picture.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ground: String,
    /// A read-out above the items: the panel's current value, in large type.
    ///
    /// A title says what a window *is* and does not change; this says what it
    /// says *now*. The calculator put its running sum in the title for want of
    /// anywhere else, which is a read-out in the one part of a window nobody
    /// reads for a number and the one part that is not there when the window
    /// is behind another. A score, a clock, a tally and a total all want the
    /// same thing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display: String,
    /// Lines under the items, above the buttons: what is going on — whose
    /// turn it is, who is playing, the score.
    ///
    /// Not the title. A title is one line, cut short to fit the bar, and is
    /// the part of a window that is hidden when another is in front of it;
    /// a game's "Ada (black) to play" lost its end there. These wrap to the
    /// width of what is above them and never widen the window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<String>,
    /// Labels along the bottom edge, one to a column: the letters of a board.
    ///
    /// A game that says "play d3" and shows a board with no d and no 3 on it
    /// is asking the player to count. The script says what the labels are,
    /// because only it knows: a chess board turned round for black runs h to
    /// a, and Connect Four's columns are numbers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub across: Vec<String>,
    /// Labels down the left edge, one to a row: the numbers of a board.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub down: Vec<String>,
    /// A row of pieces under the items: who is playing, as the piece they
    /// play with, the count on it and the name beside it. See [`Tally`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tally: Vec<Tally>,
    pub items: Vec<Item>,
    pub buttons: Vec<Button>,
}

fn is_square(shape: &Shape) -> bool {
    *shape == Shape::Square
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn panel_kind() -> &'static str {
    "panel"
}

/// The key of the button every panel has, whether or not it was asked for.
pub const CANCEL: &str = "cancel";

/// A panel under construction.
///
/// A script builds one a statement at a time — `new panel`, `add picture`,
/// `add button` — and a script gets only a handful of statements per tick, so
/// this outlives a tick and cannot live on the host, which is rebuilt every
/// time. It is held by the hub, keyed by the object doing the building.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub title: String,
    pub layout: Layout,
    pub select: Select,
    pub columns: u32,
    pub shape: Shape,
    pub ground: String,
    pub display: String,
    pub status: Vec<String>,
    pub across: Vec<String>,
    pub down: Vec<String>,
    pub tally: Vec<Tally>,
    pub items: Vec<Item>,
    pub buttons: Vec<Button>,
}

/// The most a panel may hold.
///
/// A script that built a window with a million rows in it would not be
/// attacking the server so much as its own reader, but the view still has to
/// be serialised and pushed, so there is a limit.
pub const MAX_ITEMS: usize = 500;
pub const MAX_BUTTONS: usize = 8;
/// Status lines under the items. Enough for who is playing, whose turn it
/// is and one thing more; a window that needed more would be a page.
pub const MAX_STATUS: usize = 4;
/// Pieces in the tally row. Two is a game; eight is a table.
pub const MAX_TALLY: usize = 8;
/// Labels along an edge: one to a column or a row, and a panel is at most
/// twenty-four columns wide.
pub const MAX_EDGE: usize = 24;
/// The most characters an edge label may be. The edge is a narrow strip the
/// width of a letter or two; "10" fits, a word does not.
pub const MAX_EDGE_LABEL: usize = 3;

impl Draft {
    pub fn new(title: impl Into<String>) -> Self {
        Draft {
            title: title.into(),
            ..Draft::default()
        }
    }

    pub fn add_item(&mut self, item: Item) -> Result<(), String> {
        if self.items.len() >= MAX_ITEMS {
            return Err(format!("a panel may hold {MAX_ITEMS} things at most"));
        }
        self.items.push(item);
        Ok(())
    }

    pub fn add_button(&mut self, button: Button) -> Result<(), String> {
        if self.buttons.len() >= MAX_BUTTONS {
            return Err(format!("a panel may have {MAX_BUTTONS} buttons at most"));
        }
        self.buttons.push(button);
        Ok(())
    }

    /// Add a line under the items. An empty one is nothing, so a script can
    /// pass along a message that may not be there without testing it first.
    pub fn add_status(&mut self, line: &str) -> Result<(), String> {
        let line = line.trim();
        if line.is_empty() {
            return Ok(());
        }
        if self.status.len() >= MAX_STATUS {
            return Err(format!("a panel may have {MAX_STATUS} status lines at most"));
        }
        self.status.push(line.to_string());
        Ok(())
    }

    /// Read the labels for one edge of a board: the words of the text, each
    /// no longer than the edge is wide.
    ///
    /// Words rather than characters, so "10 11 12" is three labels and not
    /// six — and so an author writes `across "a b c d e f g h"` the way the
    /// text board already prints it.
    pub fn edge_labels(text: &str) -> Result<Vec<String>, String> {
        let labels: Vec<String> = text.split_whitespace().map(str::to_string).collect();
        if labels.len() > MAX_EDGE {
            return Err(format!("an edge may carry {MAX_EDGE} labels at most"));
        }
        if let Some(long) = labels.iter().find(|l| l.chars().count() > MAX_EDGE_LABEL) {
            return Err(format!(
                "an edge label is a letter or a number, {MAX_EDGE_LABEL} characters at most: \"{long}\" is too long"
            ));
        }
        Ok(labels)
    }

    /// Add a piece to the row under the items.
    pub fn add_tally(&mut self, tally: Tally) -> Result<(), String> {
        if self.tally.len() >= MAX_TALLY {
            return Err(format!("a panel may tally {MAX_TALLY} players at most"));
        }
        self.tally.push(tally);
        Ok(())
    }

    /// Finish, and give it a name to be answered by.
    pub fn finish(mut self, id: impl Into<String>) -> Panel {
        // Nobody has to remember to offer a way out, so nobody can forget.
        if !self.buttons.iter().any(|b| b.cancel || b.key == CANCEL) {
            self.buttons.push(Button {
                key: CANCEL.to_string(),
                label: "Cancel".to_string(),
                danger: false,
                cancel: true,
            });
        }
        Panel {
            kind: "panel",
            id: id.into(),
            title: self.title,
            layout: self.layout,
            select: self.select,
            columns: self.columns,
            shape: self.shape,
            ground: self.ground,
            display: self.display,
            status: self.status,
            across: self.across,
            down: self.down,
            tally: self.tally,
            items: self.items,
            buttons: self.buttons,
        }
    }
}

/// A panel that is open on somebody's screen, so an answer can be sent back to
/// whatever opened it.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    /// The object whose script opened it, and which will hear the answer.
    pub owner: Dbref,
    /// Who it was shown to. An answer from anyone else is refused: the id is
    /// not a secret, and without this anyone could press another person's
    /// buttons by guessing one.
    pub viewer: Dbref,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> Item {
        Item {
            key: key.to_string(),
            label: key.to_string(),
            image: String::new(),
            sub: String::new(),
            mark: false,
            colour: String::new(),
        }
    }

    #[test]
    fn a_panel_says_what_it_is_on_the_wire() {
        let panel = Draft::new("Approval Gallery").finish("g1");
        let json = serde_json::to_value(&panel).unwrap();
        assert_eq!(json["type"], "panel");
        assert_eq!(json["id"], "g1");
        assert_eq!(json["title"], "Approval Gallery");
    }

    #[test]
    fn a_panel_with_a_read_out_carries_it_and_one_without_says_nothing() {
        // A title says what a window is; a read-out says what it reads now.
        // Absent rather than empty when there is none, so a list or a gallery
        // does not carry a field it will never use.
        let plain = Draft::new("Gallery").finish("g1");
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("display").is_none(), "{json}");

        let mut draft = Draft::new("Calculator");
        draft.display = "12 + 3".to_string();
        let panel = draft.finish("c1");
        assert_eq!(panel.display, "12 + 3");
        assert_eq!(
            serde_json::to_value(&panel).unwrap()["display"],
            "12 + 3",
            "the read-out did not reach the page"
        );
    }

    #[test]
    fn status_lines_go_under_the_items_and_are_absent_when_there_are_none() {
        let plain = Draft::new("Gallery").finish("g1");
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("status").is_none(), "{json}");

        let mut draft = Draft::new("Othello");
        draft.add_status("Black: Ada 2  ·  White: Bob 2").unwrap();
        // Nothing to say is nothing added.
        draft.add_status("   ").unwrap();
        draft.add_status("Your turn.").unwrap();
        let json = serde_json::to_value(draft.clone().finish("o1")).unwrap();
        assert_eq!(json["status"], serde_json::json!(["Black: Ada 2  ·  White: Bob 2", "Your turn."]));

        draft.add_status("three").unwrap();
        draft.add_status("four").unwrap();
        assert!(draft.add_status("five").is_err(), "a window is not a page");
    }

    #[test]
    fn a_board_can_carry_its_coordinates_and_a_panel_without_them_says_nothing() {
        // A game that says "play d3" and shows a board with no d and no 3 on
        // it is asking the player to count squares. The script says what the
        // labels are, because only it knows which way round the board is.
        let plain = Draft::new("Gallery").finish("g1");
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("across").is_none(), "{json}");
        assert!(json.get("down").is_none(), "{json}");

        let mut draft = Draft::new("Chess");
        draft.across = Draft::edge_labels(" h g f e d c b a ").unwrap();
        draft.down = Draft::edge_labels("1 2 3 4 5 6 7 8").unwrap();
        let sent = draft.finish("c1");
        let json = serde_json::to_value(&sent).unwrap();
        assert_eq!(json["across"], serde_json::json!(["h", "g", "f", "e", "d", "c", "b", "a"]));
        assert_eq!(json["down"], serde_json::json!(["1", "2", "3", "4", "5", "6", "7", "8"]));
        let back: Panel = serde_json::from_value(json).unwrap();
        assert_eq!(back, sent);

        // Words, not characters: "10 11 12" is three labels.
        assert_eq!(Draft::edge_labels("9 10 11").unwrap(), ["9", "10", "11"]);
        // The edge is a strip the width of a letter or two. A word is refused
        // by name, so the author knows which one.
        let long = Draft::edge_labels("a b column").unwrap_err();
        assert!(long.contains("\"column\""), "{long}");
        let many = Draft::edge_labels(&"x ".repeat(MAX_EDGE + 1)).unwrap_err();
        assert!(many.contains("at most"), "{many}");
    }

    #[test]
    fn a_tally_is_a_row_of_pieces_and_is_absent_when_there_is_none() {
        let plain = Draft::new("Gallery").finish("g1");
        assert!(serde_json::to_value(&plain).unwrap().get("tally").is_none());

        let mut draft = Draft::new("Othello");
        draft
            .add_tally(Tally { colour: "black".into(), count: "2".into(), label: "Ada".into() })
            .unwrap();
        // A game with nothing to count: the piece is bare.
        draft
            .add_tally(Tally { colour: "white".into(), count: String::new(), label: "Bob".into() })
            .unwrap();
        let sent = draft.clone().finish("o1");
        let json = serde_json::to_value(&sent).unwrap();
        assert_eq!(
            json["tally"],
            serde_json::json!([
                {"colour": "black", "count": "2", "label": "Ada"},
                {"colour": "white", "label": "Bob"},
            ])
        );
        let back: Panel = serde_json::from_value(json).unwrap();
        assert_eq!(back, sent);

        for i in 2..MAX_TALLY {
            draft
                .add_tally(Tally { colour: "red".into(), count: String::new(), label: i.to_string() })
                .unwrap();
        }
        assert!(draft.add_tally(Tally { colour: "red".into(), count: String::new(), label: "x".into() }).is_err());
    }

    #[test]
    fn every_panel_can_be_backed_out_of() {
        // A window somebody cannot close without answering is a trap, so the
        // way out is added here rather than left to whoever wrote the script.
        let panel = Draft::new("Careful now").finish("p");
        assert!(panel.buttons.iter().any(|b| b.cancel));
    }

    #[test]
    fn a_script_that_offers_its_own_way_out_does_not_get_two() {
        let mut draft = Draft::new("Careful now");
        draft
            .add_button(Button {
                key: "never mind".into(),
                label: "Never mind".into(),
                danger: false,
                cancel: true,
            })
            .unwrap();
        let panel = draft.finish("p");
        assert_eq!(panel.buttons.iter().filter(|b| b.cancel).count(), 1);
        assert_eq!(panel.buttons[0].label, "Never mind");
    }

    #[test]
    fn items_and_buttons_keep_the_order_the_script_gave_them() {
        // The views are compared by hash before being resent, so an order that
        // wobbled would push the same panel over and over.
        let mut draft = Draft::new("Ordered");
        for key in ["c", "a", "b"] {
            draft.add_item(item(key)).unwrap();
        }
        let panel = draft.finish("p");
        let keys: Vec<&str> = panel.items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["c", "a", "b"]);
    }

    #[test]
    fn a_panel_will_not_grow_without_limit() {
        let mut draft = Draft::new("Too much");
        for i in 0..MAX_ITEMS {
            draft.add_item(item(&i.to_string())).unwrap();
        }
        let refused = draft.add_item(item("one too many")).unwrap_err();
        assert!(refused.contains("at most"), "{refused}");

        for i in 0..MAX_BUTTONS {
            draft
                .add_button(Button {
                    key: i.to_string(),
                    label: i.to_string(),
                    danger: false,
                    cancel: false,
                })
                .unwrap();
        }
        assert!(
            draft
                .add_button(Button {
                    key: "extra".into(),
                    label: "Extra".into(),
                    danger: false,
                    cancel: false,
                })
                .is_err()
        );
    }

    #[test]
    fn empty_parts_of_an_item_are_left_off_the_wire() {
        // A list of five hundred names should not carry five hundred empty
        // picture fields, since the whole thing is serialised and hashed on
        // every push.
        let panel = {
            let mut draft = Draft::new("Plain");
            draft.add_item(item("a")).unwrap();
            draft.finish("p")
        };
        let json = serde_json::to_string(&panel).unwrap();
        assert!(!json.contains("image"), "{json}");
        assert!(!json.contains("sub"), "{json}");
    }

    #[test]
    fn layouts_and_selections_are_read_the_way_a_person_would_write_them() {
        assert_eq!(Layout::parse("thumbnails"), Some(Layout::Thumbnails));
        assert_eq!(Layout::parse("  Pictures "), Some(Layout::Thumbnails));
        assert_eq!(Layout::parse("LIST"), Some(Layout::List));
        assert_eq!(Layout::parse("sideways"), None);

        assert_eq!(Select::parse("many"), Some(Select::Many));
        assert_eq!(Select::parse("One"), Some(Select::One));
        assert_eq!(Select::parse("none"), Some(Select::None));
        assert_eq!(Select::parse("some"), None);
    }

    #[test]
    fn a_panel_defaults_to_a_list_nobody_can_pick_from() {
        // The safe shape: a script that says nothing gets something to read
        // rather than something that quietly accepts input it never asked for.
        let draft = Draft::new("Plain");
        assert_eq!(draft.layout, Layout::List);
        assert_eq!(draft.select, Select::None);
    }

    #[test]
    fn a_colour_is_read_by_name_and_only_by_name() {
        assert_eq!(colour("red"), Some("red"));
        assert_eq!(colour("  YELLOW "), Some("yellow"));
        // Both spellings, one answer, so what leaves here is always ours.
        assert_eq!(colour("gray"), Some("grey"));
        assert_eq!(colour("grey"), Some("grey"));
        assert_eq!(colour("#bada55"), None);
        assert_eq!(colour("red; position: fixed"), None);
        assert_eq!(colour(""), None);
    }

    #[test]
    fn a_shape_is_read_the_way_somebody_would_say_it() {
        assert_eq!(Shape::parse("round"), Some(Shape::Round));
        assert_eq!(Shape::parse("Discs"), Some(Shape::Round));
        assert_eq!(Shape::parse("square"), Some(Shape::Square));
        assert_eq!(Shape::parse("hexagon"), None);
        assert_eq!(Shape::default(), Shape::Square);
    }

    #[test]
    fn a_panel_that_says_nothing_about_how_it_looks_sends_nothing() {
        // The wire stays what it was for every panel written before any of
        // this existed: no shape, no ground, no colour.
        let mut draft = Draft::new("Plain");
        draft.add_item(item("one")).unwrap();
        let json = serde_json::to_string(&draft.finish("p1")).unwrap();
        assert!(!json.contains("shape"), "{json}");
        assert!(!json.contains("ground"), "{json}");
        assert!(!json.contains("colour"), "{json}");
    }

    #[test]
    fn a_board_carries_its_shape_its_ground_and_its_pieces() {
        let mut draft = Draft::new("Connect Four");
        draft.shape = Shape::Round;
        draft.ground = "yellow".into();
        let mut piece = item("1");
        piece.colour = "red".into();
        draft.add_item(piece).unwrap();

        let sent = draft.finish("p1");
        let json = serde_json::to_string(&sent).unwrap();
        assert!(json.contains(r#""shape":"round""#), "{json}");
        assert!(json.contains(r#""ground":"yellow""#), "{json}");
        assert!(json.contains(r#""colour":"red""#), "{json}");
        let back: Panel = serde_json::from_str(&json).unwrap();
        assert_eq!(back, sent);
    }

    #[test]
    fn a_panel_survives_a_trip_through_json() {
        let mut draft = Draft::new("Approval Gallery");
        draft.layout = Layout::Thumbnails;
        draft.select = Select::Many;
        draft
            .add_item(Item {
                key: "#42".into(),
                label: "Lamp".into(),
                image: "/picture/42/thumb".into(),
                sub: "by Ada".into(),
                mark: false,
                colour: "red".into(),
            })
            .unwrap();
        draft
            .add_button(Button {
                key: "approve".into(),
                label: "Approve".into(),
                danger: false,
                cancel: false,
            })
            .unwrap();
        let panel = draft.finish("g1");

        let encoded = serde_json::to_string(&panel).unwrap();
        let back: Panel = serde_json::from_str(&encoded).unwrap();
        assert_eq!(back, panel);
    }
}
