//! A note: something written on a thing, read in a window — and written in
//! the same window, a line at a time.
//!
//! What is written is the thing's `TEXT`, or its `DESC` until anything is.
//! Whoever controls a note may change any line of it, split one in two, and
//! delete one. Anybody may add a line to the end of one that says so.
//!
//! - `CHECKMARKS`: a box beside each line. A tick is kept in the text itself,
//!   as `[x] ` at the start of its line, so it goes wherever the line goes —
//!   moved, edited, read at a terminal — and there is no second list to fall
//!   out of step with the first.
//! - `GUEST_ADD`: anybody, guests included, may add lines to the end. Only
//!   somebody who controls the note may change what is already there, and
//!   that includes ticking it.
//!
//! Every change is to one line, named by where it is and by what it said
//! when the window was drawn. One aimed at a line that has since changed or
//! moved is refused rather than landing on whatever is there now — and
//! because nothing is ever rewritten wholesale, a line added at the bottom
//! while somebody edits one further up is no conflict at all.

use serde::Serialize;

use super::Hub;
use crate::db::object::Dbref;
use crate::db::world::World;
use crate::perm;

/// The longest line somebody who does not control a note may add to it.
pub const MAX_LINE: usize = 500;

/// The most a note may hold for somebody who does not control it to add any
/// more. Generous for a list, and a ceiling for a note anybody may write on.
/// Whoever controls the note is held to neither: it is their note.
pub const MAX_NOTE: usize = 64 * 1024;

/// How a ticked line begins.
const TICKED: &str = "[x] ";

/// What a note's window shows and offers, for one person.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoteView {
    /// Exactly what is written, for the editor.
    pub source: String,
    /// What is written as it is shown when there are no boxes: no colour
    /// codes, and a tick left as the `[x]` it is written as.
    pub shown: String,
    /// The same, a line at a time, as the window lists it.
    pub lines: Vec<NoteLine>,
    /// Whether each line has a box to tick.
    pub checkmarks: bool,
    /// May change what is written: edit it, and tick it.
    pub may_edit: bool,
    /// May add a line to the end.
    pub may_add: bool,
    /// Whether anybody may add to it — which is what keeps a blank line at
    /// its foot, for them to type into.
    pub guest_add: bool,
}

/// One line of a note.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NoteLine {
    /// The line as it is written, which is how the window names it back.
    pub raw: String,
    /// The line as it is shown: no tick, no colour codes.
    pub text: String,
    pub checked: bool,
}

/// Whether an object's window is a note.
pub fn is_note(world: &World, id: Dbref) -> bool {
    crate::net::view::view_of(world, id) == "note"
}

/// What is written on a note: `TEXT`, or its `DESC` until anything is.
///
/// Not the description every new thing is given, though. "You see nothing
/// special." is not something anybody wrote, and a note that offered it as
/// its first line — to tick, or to have the first added line put under it —
/// would be a note with somebody else's words on it.
pub fn written(world: &World, note: Dbref) -> String {
    let text = world.attr_value(note, "TEXT").unwrap_or_default();
    let source = if text.trim().is_empty() {
        let desc = world.attr_value(note, "DESC").unwrap_or_default();
        let given = crate::db::attr::spec("DESC").map_or("", |spec| spec.default);
        if desc.trim() == given { "" } else { desc }
    } else {
        text
    };
    source.replace("\r\n", "\n")
}

fn says_yes(world: &World, id: Dbref, name: &str) -> bool {
    world
        .attr_value(id, name)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("yes"))
}

/// May change what is written on it: control it, as any other change does.
pub fn may_edit(world: &World, who: Dbref, note: Dbref) -> bool {
    perm::can(world, who, note, perm::Access::Write)
}

/// May add a line to it: control it, or it says anybody may.
pub fn may_add(world: &World, who: Dbref, note: Dbref) -> bool {
    may_edit(world, who, note) || says_yes(world, note, "GUEST_ADD")
}

/// The lines of what is written. Nothing for a note with nothing on it.
fn lines_of(source: &str) -> Vec<&str> {
    if source.trim().is_empty() {
        return Vec::new();
    }
    source.trim_end_matches('\n').split('\n').collect()
}

/// Whether a line is ticked, and what it says without its box.
fn tick_of(line: &str) -> (bool, &str) {
    for (mark, ticked) in [("[x]", true), ("[X]", true), ("[ ]", false)] {
        if let Some(rest) = line.strip_prefix(mark) {
            return (ticked, rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    (false, line)
}

/// The same line with its box the other way.
fn toggled(line: &str) -> String {
    match tick_of(line) {
        (true, rest) => rest.to_string(),
        (false, rest) => format!("{TICKED}{rest}"),
    }
}

/// A note's window, as one person sees it.
pub fn note_of(world: &World, viewer: Dbref, note: Dbref) -> NoteView {
    let source = written(world, note);
    let lines = lines_of(&source)
        .into_iter()
        .map(|raw| {
            let (checked, rest) = tick_of(raw);
            NoteLine {
                raw: raw.to_string(),
                text: crate::colour::strip(rest),
                checked,
            }
        })
        .collect();
    NoteView {
        shown: crate::colour::strip(source.trim()),
        checkmarks: says_yes(world, note, "CHECKMARKS"),
        may_edit: may_edit(world, viewer, note),
        may_add: may_add(world, viewer, note),
        guest_add: says_yes(world, note, "GUEST_ADD"),
        lines,
        source,
    }
}

/// What a note's window asked for. See [`crate::net::ws::ClientMessage::Note`].
pub struct NoteAsk<'a> {
    pub action: &'a str,
    pub text: &'a str,
    pub line: Option<usize>,
    pub was: &'a str,
    pub next: &'a str,
}

/// Why something done to a note was not done.
enum Refused {
    /// Said in a window, and that is all.
    Plainly(String),
    /// The window was looking at something that is no longer there: said, and
    /// the note as it is now sent with it, so the window can catch up.
    Stale(String),
}

/// What is written once a line is added to the end. `limited` for somebody
/// who does not control the note.
/// `limits` is the longest line and the longest note, for somebody who does
/// not control it; `None` for somebody who does.
fn with_line_added(
    source: &str,
    line: &str,
    limits: Option<(usize, usize)>,
) -> Result<String, Refused> {
    // One line: an added line is an item, and a paste of twenty would be
    // twenty more than anybody else could take back out.
    let line: String = line
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let line = line.trim();
    if line.is_empty() {
        return Err(Refused::Plainly("There is nothing to add.".into()));
    }
    if let Some((longest, _)) = limits
        && line.chars().count() > longest
    {
        return Err(Refused::Plainly(format!(
            "That line is too long. {longest} characters is the most one may be."
        )));
    }
    let mut added = source.trim_end_matches('\n').to_string();
    if !added.is_empty() {
        added.push('\n');
    }
    added.push_str(line);
    if let Some((_, fullest)) = limits
        && added.len() > fullest
    {
        return Err(Refused::Plainly(
            "This note is full. Somebody who controls it will have to make room first.".into(),
        ));
    }
    Ok(added)
}

/// What is written once one line's box is ticked or unticked.
fn with_line_ticked(source: &str, at: usize, was: &str) -> Result<String, Refused> {
    let mut lines: Vec<String> = lines_of(source).into_iter().map(str::to_string).collect();
    // Named by position, and checked by what was there. A line added or
    // removed since the window was drawn moves the rest, and a tick that went
    // to whatever had moved into the place it was aimed at would be a tick on
    // somebody else's line.
    match lines.get(at) {
        Some(line) if line == was => {}
        _ => {
            return Err(Refused::Stale(
                "That note has changed since you opened it. Here it is as it is now.".into(),
            ));
        }
    }
    if lines[at].trim().is_empty() {
        return Err(Refused::Plainly("There is nothing on that line to tick.".into()));
    }
    lines[at] = toggled(&lines[at]);
    Ok(lines.join("\n"))
}

/// The lines of what is written, checked against what the window saw.
///
/// Named by position, and checked by what was there. A line added or removed
/// since the window was drawn moves the rest, and a change that went to
/// whatever had moved into the place it was aimed at would be a change to
/// somebody else's line.
fn lines_checked(source: &str, at: usize, was: &str) -> Result<Vec<String>, Refused> {
    let lines: Vec<String> = lines_of(source).into_iter().map(str::to_string).collect();
    match lines.get(at) {
        Some(line) if line == was => Ok(lines),
        _ => Err(Refused::Stale(
            "That note has changed since you opened it. Here it is as it is now.".into(),
        )),
    }
}

/// What is written once one line is changed.
///
/// What it is changed to may be more than one line: Enter in the middle of a
/// line splits it there, and is sent as the line with a break in it. The
/// first part keeps the line's tick; anything after it is a new line, and
/// starts unticked.
fn with_line_set(source: &str, at: usize, was: &str, text: &str) -> Result<String, Refused> {
    let mut lines = lines_checked(source, at, was)?;
    let ticked = tick_of(&lines[at]).0;
    let parts: Vec<String> = text
        .replace("\r\n", "\n")
        .split('\n')
        .enumerate()
        .map(|(n, part)| {
            let marked = part.starts_with("[x]") || part.starts_with("[X]") || part.starts_with("[ ]");
            if n == 0 && ticked && !marked {
                format!("{TICKED}{part}")
            } else {
                part.to_string()
            }
        })
        .collect();
    lines.splice(at..=at, parts);
    Ok(lines.join("\n"))
}

/// What is written once a line and the one under it become one.
///
/// Backspace at the start of a line, or Delete at the end of the one above.
/// Both lines are checked against what the window saw, and `text` is what the
/// joined line says — the upper one as it was being typed, with the lower one
/// after it. The upper line keeps its tick.
fn with_lines_joined(source: &str, at: usize, was: &str, next: &str, text: &str) -> Result<String, Refused> {
    let mut lines = lines_checked(source, at, was)?;
    if lines.get(at + 1).map(String::as_str) != Some(next) {
        return Err(Refused::Stale(
            "That note has changed since you opened it. Here it is as it is now.".into(),
        ));
    }
    let text = text.replace(['\r', '\n'], " ");
    lines[at] = if tick_of(&lines[at]).0 { format!("{TICKED}{text}") } else { text };
    lines.remove(at + 1);
    Ok(lines.join("\n"))
}

/// What is written once one line is taken out.
fn with_line_deleted(source: &str, at: usize, was: &str) -> Result<String, Refused> {
    let mut lines = lines_checked(source, at, was)?;
    lines.remove(at);
    Ok(lines.join("\n"))
}

impl Hub {
    /// Something done to a note through its window.
    pub(super) fn note_action(&mut self, session: u64, who: Dbref, note: Dbref, ask: NoteAsk<'_>) {
        let NoteAsk {
            action,
            text,
            line,
            was,
            next,
        } = ask;
        if !self.world.exists(note) || !is_note(&self.world, note) {
            self.send_event(session, super::dialog("", "That is not a note."));
            return;
        }
        let name = self.world.get(note).map(|o| o.name.clone()).unwrap_or_default();

        // Turning the boxes on or off, from the window's title bar. A setting
        // rather than something written, but every window open on the note
        // has to be redrawn either way.
        if action == "checkmarks" {
            if !may_edit(&self.world, who, note) {
                self.send_event(session, super::dialog("", &format!("You do not control {name}.")));
                return;
            }
            let on = if text.trim().eq_ignore_ascii_case("yes") { "yes" } else { "no" };
            self.world.set_actor(who);
            if let Err(e) = self.world.set_attr(note, "CHECKMARKS", on, who) {
                self.send_event(session, super::dialog("", &e.to_string()));
                return;
            }
            self.show_note(note, who);
            return;
        }

        let source = written(&self.world, note);
        let outcome = match action {
            "add" if may_add(&self.world, who, note) => {
                with_line_added(
                    &source,
                    text,
                    (!may_edit(&self.world, who, note))
                        .then_some((self.config.notes.max_line, self.config.notes.max_note)),
                )
            }
            "add" => Err(Refused::Plainly(format!("You may not add to {name}."))),
            "tick" if !says_yes(&self.world, note, "CHECKMARKS") => {
                Err(Refused::Plainly(format!("{name} has no boxes to tick.")))
            }
            "tick" if may_edit(&self.world, who, note) => match line {
                Some(at) => with_line_ticked(&source, at, was),
                None => Err(Refused::Plainly("Which line?".into())),
            },
            "tick" => Err(Refused::Stale(format!(
                "Only somebody who controls {name} may tick it."
            ))),
            "set" | "delete" | "join" if !may_edit(&self.world, who, note) => {
                Err(Refused::Stale(format!("You do not control {name}.")))
            }
            "join" => match line {
                Some(at) => with_lines_joined(&source, at, was, next, text),
                None => Err(Refused::Plainly("Which line?".into())),
            },
            "set" => match line {
                Some(at) => with_line_set(&source, at, was, text),
                None => Err(Refused::Plainly("Which line?".into())),
            },
            "delete" => match line {
                Some(at) => with_line_deleted(&source, at, was),
                None => Err(Refused::Plainly("Which line?".into())),
            },
            _ => return,
        };

        match outcome {
            Ok(written) => {
                self.world.set_actor(who);
                if let Err(e) = self.world.set_attr(note, "TEXT", written, who) {
                    self.send_event(session, super::dialog("", &e.to_string()));
                    return;
                }
                self.show_note(note, who);
            }
            Err(Refused::Plainly(why)) => self.send_event(session, super::dialog("", &why)),
            Err(Refused::Stale(why)) => {
                let view = note_of(&self.world, who, note);
                self.send_event(
                    session,
                    serde_json::json!({
                        "type": "note",
                        "dbref": note.as_i64(),
                        "note": view,
                        "refused": why,
                    }),
                );
            }
        }
    }

    /// Show a note as it is now to every window that may be open on it.
    ///
    /// To everybody who may read it, since that is who may open it. Each is
    /// told what they themselves may do with it, which is why it is built once
    /// a person rather than once. `by` is whoever changed it, so a window that
    /// was waiting on its own edit knows this is the answer.
    pub(super) fn show_note(&mut self, note: Dbref, by: Dbref) {
        for who in self.presence.connected() {
            if !perm::can(&self.world, who, note, perm::Access::Read) {
                continue;
            }
            let event = serde_json::json!({
                "type": "note",
                "dbref": note.as_i64(),
                "note": note_of(&self.world, who, note),
                "by": by.as_i64(),
            });
            for session in self.presence.sessions_for(who).to_vec() {
                if self.browsers.contains(&session.id) {
                    self.send_event(session.id, event.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tick_is_kept_at_the_start_of_its_line() {
        assert_eq!(tick_of("[x] milk"), (true, "milk"));
        assert_eq!(tick_of("[X] milk"), (true, "milk"));
        assert_eq!(tick_of("[ ] milk"), (false, "milk"));
        assert_eq!(tick_of("milk"), (false, "milk"));
        assert_eq!(toggled("milk"), "[x] milk");
        assert_eq!(toggled("[ ] milk"), "[x] milk");
        assert_eq!(toggled("[x] milk"), "milk");
    }

    #[test]
    fn a_line_is_added_to_the_end_and_only_one() {
        let Ok(added) = with_line_added("eggs\nmilk\n", "  bread\nand jam ", Some((MAX_LINE, MAX_NOTE))) else {
            panic!("refused")
        };
        assert_eq!(added, "eggs\nmilk\nbread and jam");
        let Ok(first) = with_line_added("", "eggs", Some((MAX_LINE, MAX_NOTE))) else { panic!("refused") };
        assert_eq!(first, "eggs");
        assert!(with_line_added("eggs", "   ", Some((MAX_LINE, MAX_NOTE))).is_err());
        assert!(with_line_added("eggs", &"x".repeat(MAX_LINE + 1), Some((MAX_LINE, MAX_NOTE))).is_err());
        assert!(with_line_added(&"x".repeat(MAX_NOTE), "one more", Some((MAX_LINE, MAX_NOTE))).is_err());
        // Whoever controls the note writes as much as they like in it.
        assert!(with_line_added("eggs", &"x".repeat(MAX_LINE + 1), None).is_ok());
        assert!(with_line_added(&"x".repeat(MAX_NOTE), "one more", None).is_ok());
    }

    #[test]
    fn a_tick_aimed_at_a_line_that_has_moved_is_refused() {
        let Ok(ticked) = with_line_ticked("eggs\nmilk", 1, "milk") else { panic!("refused") };
        assert_eq!(ticked, "eggs\n[x] milk");
        // Somebody added a line at the top since the window was drawn.
        assert!(matches!(
            with_line_ticked("bread\neggs\nmilk", 1, "milk"),
            Err(Refused::Stale(_))
        ));
        assert!(matches!(with_line_ticked("eggs", 4, "eggs"), Err(Refused::Stale(_))));
    }

    #[test]
    fn a_line_is_changed_where_it_is_and_split_where_enter_was_pressed() {
        let Ok(set) = with_line_set("eggs\nmilk\nbread", 1, "milk", "oat milk") else {
            panic!("refused")
        };
        assert_eq!(set, "eggs\noat milk\nbread");
        // Enter in the middle: two lines where there was one.
        let Ok(split) = with_line_set("eggs\nmilk and bread", 1, "milk and bread", "milk\nbread")
        else {
            panic!("refused")
        };
        assert_eq!(split, "eggs\nmilk\nbread");
        // The first part keeps its tick, and the new line starts without one.
        let Ok(ticked) = with_line_set("[x] milk", 0, "[x] milk", "milk\n") else {
            panic!("refused")
        };
        assert_eq!(ticked, "[x] milk\n");
        // A line that is no longer what the window saw is not changed.
        assert!(matches!(
            with_line_set("eggs\noat milk", 1, "milk", "butter"),
            Err(Refused::Stale(_))
        ));
    }

    #[test]
    fn two_lines_become_one_only_if_both_are_still_what_the_window_saw() {
        let Ok(joined) = with_lines_joined("[x] eggs\nmilk\nbread", 0, "[x] eggs", "milk", "eggs and milk")
        else {
            panic!("refused")
        };
        // The upper line keeps its tick.
        assert_eq!(joined, "[x] eggs and milk\nbread");
        assert!(matches!(
            with_lines_joined("eggs\noat milk", 0, "eggs", "milk", "eggsmilk"),
            Err(Refused::Stale(_))
        ));
        assert!(matches!(with_lines_joined("eggs", 0, "eggs", "", "eggs"), Err(Refused::Stale(_))));
    }

    #[test]
    fn a_line_is_deleted_only_if_it_is_still_the_line_that_was_meant() {
        let Ok(gone) = with_line_deleted("eggs\nmilk\nbread", 1, "milk") else {
            panic!("refused")
        };
        assert_eq!(gone, "eggs\nbread");
        assert!(matches!(
            with_line_deleted("bread\neggs\nmilk", 1, "milk"),
            Err(Refused::Stale(_))
        ));
    }
}
