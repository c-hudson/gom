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
    pub items: Vec<Item>,
    pub buttons: Vec<Button>,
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
