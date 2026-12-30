//! A split screen for a telnet player who asked for one.
//!
//! Most people on a terminal have a MUD client, and a client draws its own
//! screen. Somebody on plain `telnet` has nothing: what the world says lands in
//! the middle of what they are typing, a long room scrolls off before it is
//! read, and nothing wraps at a word. Setting `VISUAL` to `on` gives them the
//! smallest useful part of a client — the look of clay's visual mode, done
//! here:
//!
//! ```text
//!   output, wrapped at a word, pausing when a page has gone by unread
//!   ─ More   42 ● GOM ──────────────────────────────────────── 10:42 ─
//!   what is being typed
//! ```
//!
//! And nothing else. There are no `/commands`, no worlds, no macros, no
//! triggers and nothing that runs: a line typed here goes to the world exactly
//! as a line typed into any client would. Everything on this screen is about
//! showing text, never about doing anything with it.
//!
//! This is a pure value: bytes in, bytes out. The telnet task that owns the
//! socket feeds it and writes what it returns, which is what lets every part of
//! it be tested without a socket.

use std::collections::VecDeque;
use std::sync::OnceLock;

/// The bar's background: clay's own, `#284b63`.
const BAR: &str = "\x1b[48;2;40;75;99m";
/// Black on red, for `More` while output is waiting.
const WAITING: &str = "\x1b[30;41m";
const RESET: &str = "\x1b[0m";

/// Characters a line may be broken after when a word does not fit, as well as
/// spaces. Clay's list, so that a long path or address breaks where clay would
/// break it.
const BREAK_AFTER: &[char] = &[']', ')', ',', '\\', '/', '-', '_', '&', '=', '?', ';'];

/// Lines remembered for walking back through with the arrow keys.
pub const MOST_HISTORY: usize = 50;

/// Rows held while paused. A client that stops reading should not be able to
/// make the server hold everything said to it for ever; past this the oldest
/// waiting rows are let go.
pub const MOST_WAITING: usize = 10_000;

/// The terminal's offset from UTC, learned once before any thread starts.
///
/// The `time` crate will only ask the system for this in a process with one
/// thread, because the answer comes from reading an environment that another
/// thread could be writing. So `main` asks at the very top, and the clock reads
/// what it was told; a server whose answer could not be had shows UTC.
static OFFSET: OnceLock<time::UtcOffset> = OnceLock::new();

/// Learn the local offset. Called from `main` before the runtime starts.
pub fn remember_local_offset() {
    if let Ok(offset) = time::UtcOffset::current_local_offset() {
        let _ = OFFSET.set(offset);
    }
}

/// The time as the bar shows it: `H:MM`, twelve-hour, no leading zero, as clay
/// does.
pub fn clock_now() -> String {
    let offset = OFFSET.get().copied().unwrap_or(time::UtcOffset::UTC);
    let now = time::OffsetDateTime::now_utc().to_offset(offset);
    clock(now.hour(), now.minute())
}

fn clock(hour: u8, minute: u8) -> String {
    let h = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h}:{minute:02}")
}

/// How many columns a character takes.
///
/// Close enough rather than complete: combining marks and zero-width joiners
/// take none, the wide East Asian blocks and the common emoji take two, and
/// everything else takes one. A miscount costs a row a column too long or
/// short, never a broken screen, because every row is followed by an absolute
/// cursor move.
fn columns(c: char) -> usize {
    let c = c as u32;
    match c {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0x20D0..=0x20FF => 0,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// One piece of a line: something shown, or a colour.
enum Piece {
    Char(char),
    /// An SGR escape, whole.
    Colour(String),
}

/// A line taken apart into what is shown and what colours it.
///
/// Only colour survives. Anything else that starts with an escape — a cursor
/// move, a screen clear, a title — is dropped, along with every other control
/// character: on this screen a stray cursor move would put somebody's words on
/// top of the bar, and the world has no business sending one. Tabs become
/// spaces to the next multiple of eight.
fn pieces(line: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    let mut column = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    let mut params = String::new();
                    let mut last = None;
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            last = Some(c);
                            break;
                        }
                        params.push(c);
                    }
                    if last == Some('m') {
                        out.push(Piece::Colour(format!("\x1b[{params}m")));
                    }
                }
                Some(']') => {
                    // An operating-system command runs to BEL or ESC \.
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            },
            '\t' => {
                let to = 8 - column % 8;
                for _ in 0..to {
                    out.push(Piece::Char(' '));
                }
                column += to;
            }
            c if c.is_control() => {}
            c => {
                column += columns(c);
                out.push(Piece::Char(c));
            }
        }
    }
    out
}

/// Whether an SGR escape turns everything off.
fn is_reset(sgr: &str) -> bool {
    let params = &sgr[2..sgr.len() - 1];
    params.is_empty() || params == "0" || params == "00"
}

/// One line as rows no wider than `width`.
///
/// Broken after the last space, or after the last of [`BREAK_AFTER`], that
/// fits; a word with nowhere to break is cut where the row ends. A colour that
/// is on where a row ends is closed there and opened again at the start of the
/// next, so each row stands alone — which it must, because rows are drawn one
/// at a time and the bar is drawn between them.
pub fn wrap(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    // The colours on, in the order they were set; cleared by a reset.
    let mut on: Vec<String> = Vec::new();
    let mut row = String::new();
    let mut used = 0usize;
    // Where the row could be broken: just after this byte, with this many
    // columns before it, and these colours on at that point.
    let mut can_break: Option<(usize, usize, Vec<String>)> = None;

    let close = |row: &mut String, on: &[String]| {
        if !on.is_empty() {
            row.push_str(RESET);
        }
    };

    for piece in pieces(line) {
        let c = match piece {
            Piece::Colour(sgr) => {
                if is_reset(&sgr) {
                    on.clear();
                } else {
                    on.push(sgr.clone());
                }
                row.push_str(&sgr);
                continue;
            }
            Piece::Char(c) => c,
        };
        let w = columns(c);
        if used + w > width && used > 0 {
            if c == ' ' {
                // The space the row would have been broken at anyway: the row
                // ends here and the space goes with it.
                close(&mut row, &on);
                rows.push(std::mem::take(&mut row));
                row = on.concat();
                used = 0;
                can_break = None;
                continue;
            }
            match can_break.take() {
                Some((at, before, then_on)) => {
                    let tail = row.split_off(at);
                    // A space broken at is not shown at the end of the row.
                    while row.ends_with(' ') {
                        row.pop();
                    }
                    close(&mut row, &then_on);
                    rows.push(std::mem::take(&mut row));
                    row = then_on.concat();
                    row.push_str(&tail);
                    used -= before;
                }
                None => {
                    close(&mut row, &on);
                    rows.push(std::mem::take(&mut row));
                    row = on.concat();
                    used = 0;
                }
            }
        }
        row.push(c);
        used += w;
        if c == ' ' || BREAK_AFTER.contains(&c) {
            can_break = Some((row.len(), used, on.clone()));
        }
    }
    rows.push(row);
    rows
}

/// What `More` shows: the number right-aligned in four columns, then
/// thousands, then clay's word for more than that.
fn waiting_count(n: usize) -> String {
    if n <= 9999 {
        format!("{n:>4}")
    } else if n < 1_000_000 {
        format!("{:>3}K", n / 1000)
    } else {
        "Alot".to_string()
    }
}

/// Where the reader of keys is part-way through an escape sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Keys {
    Plain,
    /// Just read ESC.
    Escape,
    /// `ESC [` and the parameters so far.
    Csi(String),
    /// `ESC O`, which some terminals send for arrows.
    Ss3,
}

/// A key that does something other than type a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
    KillToEnd,
    KillToStart,
    KillWord,
    /// Tab: let the next page of waiting output through.
    More,
    /// ^L: draw everything again.
    Redraw,
}

/// One telnet player's split screen.
#[derive(Debug)]
pub struct Screen {
    width: usize,
    height: usize,
    /// Shown on the bar after the dot: the game's name.
    title: String,
    /// What the bar's clock says, kept so a redraw does not change it.
    time: String,

    input: Vec<char>,
    /// An index into `input`: the cursor sits before this character.
    cursor: usize,
    /// The first input row on screen, when what is typed is longer than the
    /// input area.
    top: usize,
    history: VecDeque<String>,
    /// Which history line is showing, if one is.
    recalled: Option<usize>,
    /// What was being typed before the arrows went back through history.
    draft: Vec<char>,

    keys: Keys,
    /// Bytes of a character that has not finished arriving.
    partial: Vec<u8>,
    /// Just read a carriage return, so a line feed or NUL after it is part of
    /// the same Enter.
    after_cr: bool,

    /// Rows on screen, newest last, for drawing again after a resize.
    shown: VecDeque<String>,
    /// Rows waiting for Tab.
    waiting: VecDeque<String>,
    /// Rows shown since the player last pressed Enter or Tab.
    since: usize,
    /// Lines kept for the arrow keys, and rows held while paused: the
    /// server's `terminal.history` and `terminal.max_waiting`.
    most_history: usize,
    most_waiting: usize,
}

impl Screen {
    pub fn new(title: &str, width: u16, height: u16) -> Self {
        let mut screen = Screen {
            width: 80,
            height: 24,
            title: title.to_string(),
            time: String::new(),
            input: Vec::new(),
            cursor: 0,
            top: 0,
            history: VecDeque::new(),
            recalled: None,
            draft: Vec::new(),
            keys: Keys::Plain,
            partial: Vec::new(),
            after_cr: false,
            shown: VecDeque::new(),
            waiting: VecDeque::new(),
            since: 0,
            most_history: MOST_HISTORY,
            most_waiting: MOST_WAITING,
        };
        screen.set_size(width, height);
        screen
    }

    /// Keep this many lines for the arrow keys and hold this many rows while
    /// paused.
    pub fn with_limits(mut self, history: usize, waiting: usize) -> Self {
        self.most_history = history;
        self.most_waiting = waiting.max(1);
        self
    }

    fn set_size(&mut self, width: u16, height: u16) {
        // A client that says 0 does not know; one that says 3 cannot hold a
        // bar and anything either side of it.
        self.width = if width == 0 { 80 } else { (width as usize).clamp(20, 1000) };
        self.height = if height == 0 { 24 } else { (height as usize).clamp(5, 500) };
    }

    /// Rows for typing in: three, like clay, unless the window is too short
    /// to spare them.
    fn input_rows(&self) -> usize {
        if self.height >= 12 { 3 } else { 1 }
    }

    /// Rows of output: everything above the bar.
    fn output_rows(&self) -> usize {
        self.height - 1 - self.input_rows()
    }

    /// The bar's row, counted from 1.
    fn bar_row(&self) -> usize {
        self.output_rows() + 1
    }

    /// How many rows of output go by before it waits: a page less two, as in
    /// clay, so the last thing read is still on screen when the next page
    /// starts.
    fn page(&self) -> usize {
        self.output_rows().saturating_sub(2).max(1)
    }

    /// Text is wrapped a column short of the edge. Writing the last column
    /// leaves a terminal waiting to wrap, and what the next byte does then is
    /// one of the places terminals disagree.
    fn text_width(&self) -> usize {
        self.width - 1
    }

    /// Whether output is being held for Tab.
    pub fn paused(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Whatever was half-typed in line mode, carried onto the input line.
    pub fn set_input(&mut self, typed: &str) {
        self.input = typed.chars().filter(|c| !c.is_control()).collect();
        self.cursor = self.input.len();
    }

    /// The whole screen, from nothing.
    pub fn draw(&mut self, time: &str) -> Vec<u8> {
        self.time = time.to_string();
        let mut out = String::new();
        // Reset, clear, and keep scrolling to the output rows.
        out.push_str(RESET);
        out.push_str("\x1b[r\x1b[2J");
        out.push_str(&format!("\x1b[1;{}r", self.output_rows()));
        let rows = self.output_rows();
        let skip = self.shown.len().saturating_sub(rows);
        let first = rows - (self.shown.len() - skip) + 1;
        for (i, row) in self.shown.iter().skip(skip).enumerate() {
            out.push_str(&format!("\x1b[{};1H{row}{RESET}", first + i));
        }
        out.push_str(&self.bar());
        out.push_str(&self.input_area());
        out.into_bytes()
    }

    /// The window changed size: everything rewrapped and drawn again.
    pub fn resize(&mut self, width: u16, height: u16) -> Vec<u8> {
        self.set_size(width, height);
        let w = self.text_width();
        let rewrap = |rows: &VecDeque<String>| -> VecDeque<String> {
            rows.iter().flat_map(|r| wrap(r, w)).collect()
        };
        self.shown = rewrap(&self.shown);
        while self.shown.len() > self.output_rows() {
            self.shown.pop_front();
        }
        self.waiting = rewrap(&self.waiting);
        let time = self.time.clone();
        self.draw(&time)
    }

    /// The clock moved on.
    pub fn tick(&mut self, time: &str) -> Vec<u8> {
        if self.time == time {
            return Vec::new();
        }
        self.time = time.to_string();
        let mut out = self.bar();
        out.push_str(&self.place_cursor());
        out.into_bytes()
    }

    /// Something the world said: shown, or held if a page has gone by.
    pub fn text(&mut self, text: &str) -> Vec<u8> {
        let was_paused = self.paused();
        let mut rows = Vec::new();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            for row in wrap(line, self.text_width()) {
                if self.paused() || self.since >= self.page() {
                    self.wait(row);
                } else {
                    self.since += 1;
                    rows.push(row);
                }
            }
        }
        let mut out = self.scroll_in(&rows);
        if self.paused() || was_paused {
            out.push_str(&self.bar());
        }
        if !out.is_empty() {
            out.push_str(&self.place_cursor());
        }
        out.into_bytes()
    }

    fn wait(&mut self, row: String) {
        self.waiting.push_back(row);
        if self.waiting.len() > self.most_waiting {
            self.waiting.pop_front();
        }
    }

    /// Rows added at the bottom of the output, scrolling the rest up.
    fn scroll_in(&mut self, rows: &[String]) -> String {
        if rows.is_empty() {
            return String::new();
        }
        let mut out = format!("\x1b[{};1H", self.output_rows());
        for row in rows {
            // A line feed at the foot of the scrolling region scrolls only the
            // region; the bar and the input stay where they are.
            out.push_str("\r\n");
            out.push_str(row);
            out.push_str(RESET);
            self.shown.push_back(row.clone());
        }
        while self.shown.len() > self.output_rows() {
            self.shown.pop_front();
        }
        out
    }

    /// Leaving the split screen: the terminal put back as it was, with
    /// anything still waiting let through, since nothing will page it now.
    pub fn leave(&mut self) -> Vec<u8> {
        let mut out = String::from("\x1b[0m\x1b[r\x1b[2J\x1b[H");
        for row in self.waiting.drain(..) {
            out.push_str(&row);
            out.push_str("\r\n");
        }
        out.into_bytes()
    }

    /// The connection is closing: the terminal handed back with the last
    /// screen still on it, and the cursor below it, as a program leaving
    /// would leave it.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = String::new();
        // Anything still waiting is shown, since nothing will page it now.
        let rows: Vec<String> = self.waiting.drain(..).collect();
        out.push_str(&self.scroll_in(&rows));
        out.push_str(&format!("\x1b[0m\x1b[r\x1b[{};1H\r\n", self.height));
        out.into_bytes()
    }

    /// The bar, drawn on its row.
    fn bar(&self) -> String {
        let width = self.width;
        let mut out = format!("\x1b[{};1H{RESET}", self.bar_row());
        let mut used = 0;

        if self.paused() {
            out.push_str(WAITING);
            out.push_str("More");
            out.push(' ');
            out.push_str(&waiting_count(self.waiting.len()));
            out.push_str(RESET);
        } else {
            out.push_str(BAR);
            out.push_str("         ");
        }
        used += 9;

        out.push_str(BAR);
        out.push_str("\x1b[92m\u{25CF}\x1b[39m ");
        used += 2;

        let time_cols = self.time.chars().count();
        // Room for the name, leaving a gap before the clock.
        let room = width.saturating_sub(used + time_cols + 2);
        let mut name = String::new();
        let mut name_cols = 0;
        for c in self.title.chars().filter(|c| !c.is_control()) {
            let w = columns(c);
            if name_cols + w > room {
                break;
            }
            name.push(c);
            name_cols += w;
        }
        out.push_str("\x1b[97m");
        out.push_str(&name);
        out.push_str("\x1b[39m");
        used += name_cols;

        let fill = width.saturating_sub(used + time_cols);
        out.push_str(&" ".repeat(fill));
        out.push_str("\x1b[97m");
        out.push_str(&self.time);
        out.push_str(RESET);
        out
    }

    /// Rows of input, each as wide as the screen less a column, and the row and
    /// column of the cursor among them.
    fn input_layout(&self) -> (Vec<String>, usize, usize) {
        let cols = self.text_width();
        let mut rows = vec![String::new()];
        let mut used = 0;
        let mut at = (0, 0);
        for (i, &c) in self.input.iter().enumerate() {
            let w = columns(c);
            if used + w > cols {
                rows.push(String::new());
                used = 0;
            }
            if i == self.cursor {
                at = (rows.len() - 1, used);
            }
            rows.last_mut().unwrap().push(c);
            used += w;
        }
        if self.cursor >= self.input.len() {
            if used >= cols {
                rows.push(String::new());
                used = 0;
            }
            at = (rows.len() - 1, used);
        }
        (rows, at.0, at.1)
    }

    /// Keep the cursor's row inside the input area.
    fn follow_cursor(&mut self) {
        let (_, row, _) = self.input_layout();
        let n = self.input_rows();
        if row < self.top {
            self.top = row;
        } else if row >= self.top + n {
            self.top = row + 1 - n;
        }
    }

    /// The input area, drawn, with the cursor left in it.
    fn input_area(&mut self) -> String {
        self.follow_cursor();
        let (rows, _, _) = self.input_layout();
        let first = self.bar_row() + 1;
        let mut out = String::from(RESET);
        for i in 0..self.input_rows() {
            out.push_str(&format!("\x1b[{};1H", first + i));
            if let Some(row) = rows.get(self.top + i) {
                out.push_str(row);
            }
            out.push_str("\x1b[K");
        }
        out.push_str(&self.place_cursor());
        out
    }

    fn place_cursor(&self) -> String {
        let (_, row, col) = self.input_layout();
        let row = self.bar_row() + 1 + row.saturating_sub(self.top);
        format!("\x1b[{};{}H", row, col + 1)
    }

    /// Keys pressed: what to draw, and any lines finished with Enter, in order.
    pub fn keys(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<String>) {
        let mut lines = Vec::new();
        let mut out = String::new();
        let mut typed = false;
        for &b in bytes {
            let cr = std::mem::take(&mut self.after_cr);
            let key = match std::mem::replace(&mut self.keys, Keys::Plain) {
                Keys::Escape => match b {
                    b'[' => {
                        self.keys = Keys::Csi(String::new());
                        None
                    }
                    b'O' => {
                        self.keys = Keys::Ss3;
                        None
                    }
                    0x1b => {
                        self.keys = Keys::Escape;
                        None
                    }
                    // Alt and a key: nothing here uses it.
                    _ => None,
                },
                Keys::Csi(mut params) => {
                    if (0x40..=0x7e).contains(&b) {
                        csi_key(&params, b)
                    } else {
                        if params.len() < 16 {
                            params.push(b as char);
                        }
                        self.keys = Keys::Csi(params);
                        None
                    }
                }
                Keys::Ss3 => csi_key("", b),
                Keys::Plain => match b {
                    0x1b => {
                        self.keys = Keys::Escape;
                        None
                    }
                    b'\r' => {
                        self.after_cr = true;
                        Some(Key::Enter)
                    }
                    // CR LF and CR NUL are both one Enter.
                    b'\n' | 0 if cr => None,
                    b'\n' => Some(Key::Enter),
                    0x7f | 0x08 => Some(Key::Backspace),
                    b'\t' => Some(Key::More),
                    0x01 => Some(Key::Home),
                    0x05 => Some(Key::End),
                    0x02 => Some(Key::Left),
                    0x06 => Some(Key::Right),
                    0x04 => Some(Key::Delete),
                    0x0b => Some(Key::KillToEnd),
                    0x15 => Some(Key::KillToStart),
                    0x17 => Some(Key::KillWord),
                    0x10 => Some(Key::Up),
                    0x0e => Some(Key::Down),
                    0x0c => Some(Key::Redraw),
                    b if b < 0x20 => None,
                    b => {
                        if let Some(c) = self.character(b)
                            && self.input.len() < super::telnet::MAX_LINE
                        {
                            self.input.insert(self.cursor, c);
                            self.cursor += 1;
                            typed = true;
                        }
                        None
                    }
                },
            };
            let Some(key) = key else { continue };
            match key {
                Key::Enter => {
                    let line: String = self.input.drain(..).collect();
                    self.cursor = 0;
                    self.top = 0;
                    self.recalled = None;
                    if !line.is_empty() {
                        self.history.push_back(line.clone());
                        if self.history.len() > self.most_history {
                            self.history.pop_front();
                        }
                    }
                    lines.push(line);
                    // A page is counted from the last thing the player did.
                    self.since = 0;
                    typed = true;
                }
                Key::More => out.push_str(&self.release()),
                Key::Redraw => {
                    let time = self.time.clone();
                    out.push_str(&String::from_utf8_lossy(&self.draw(&time)));
                }
                Key::Up => typed |= self.recall_older(),
                Key::Down => typed |= self.recall_newer(),
                other => typed |= self.edit(other),
            }
        }
        if typed {
            out.push_str(&self.input_area());
        }
        (out.into_bytes(), lines)
    }

    /// A byte of typing, put together into a character once it has all
    /// arrived. Anything that is not UTF-8 is dropped.
    fn character(&mut self, b: u8) -> Option<char> {
        if b < 0x80 {
            self.partial.clear();
            return Some(b as char);
        }
        if b >= 0xC0 {
            self.partial.clear();
        } else if self.partial.is_empty() {
            return None;
        }
        self.partial.push(b);
        let want = match self.partial[0] {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => {
                self.partial.clear();
                return None;
            }
        };
        if self.partial.len() < want {
            return None;
        }
        let c = std::str::from_utf8(&self.partial)
            .ok()
            .and_then(|s| s.chars().next())
            .filter(|c| !c.is_control());
        self.partial.clear();
        c
    }

    fn edit(&mut self, key: Key) -> bool {
        match key {
            Key::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.input.remove(self.cursor);
            }
            Key::Delete if self.cursor < self.input.len() => {
                self.input.remove(self.cursor);
            }
            Key::Left if self.cursor > 0 => self.cursor -= 1,
            Key::Right if self.cursor < self.input.len() => self.cursor += 1,
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.input.len(),
            Key::KillToEnd => self.input.truncate(self.cursor),
            Key::KillToStart => {
                self.input.drain(..self.cursor);
                self.cursor = 0;
            }
            Key::KillWord => {
                let end = self.cursor;
                let mut start = end;
                while start > 0 && self.input[start - 1] == ' ' {
                    start -= 1;
                }
                while start > 0 && self.input[start - 1] != ' ' {
                    start -= 1;
                }
                self.input.drain(start..end);
                self.cursor = start;
            }
            _ => return false,
        }
        true
    }

    fn recall_older(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        let at = match self.recalled {
            None => {
                self.draft = self.input.clone();
                self.history.len() - 1
            }
            Some(0) => return false,
            Some(n) => n - 1,
        };
        self.recalled = Some(at);
        self.input = self.history[at].chars().collect();
        self.cursor = self.input.len();
        true
    }

    fn recall_newer(&mut self) -> bool {
        let Some(at) = self.recalled else { return false };
        if at + 1 < self.history.len() {
            self.recalled = Some(at + 1);
            self.input = self.history[at + 1].chars().collect();
        } else {
            self.recalled = None;
            self.input = std::mem::take(&mut self.draft);
        }
        self.cursor = self.input.len();
        true
    }

    /// Tab: the next page of what is waiting, or nothing if nothing is.
    fn release(&mut self) -> String {
        if !self.paused() {
            return String::new();
        }
        let n = self.page().min(self.waiting.len()).max(1);
        let rows: Vec<String> = self.waiting.drain(..n).collect();
        self.since = 0;
        let mut out = self.scroll_in(&rows);
        out.push_str(&self.bar());
        out.push_str(&self.place_cursor());
        out
    }
}

/// The key an escape sequence names, from its parameters and final byte.
fn csi_key(params: &str, last: u8) -> Option<Key> {
    match (params, last) {
        (_, b'A') => Some(Key::Up),
        (_, b'B') => Some(Key::Down),
        (_, b'C') => Some(Key::Right),
        (_, b'D') => Some(Key::Left),
        (_, b'H') | ("1" | "7", b'~') => Some(Key::Home),
        (_, b'F') | ("4" | "8", b'~') => Some(Key::End),
        ("3", b'~') => Some(Key::Delete),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a stream of bytes looks like with the escapes taken out.
    fn plain(bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        pieces(&text)
            .into_iter()
            .filter_map(|p| match p {
                Piece::Char(c) => Some(c),
                Piece::Colour(_) => None,
            })
            .collect()
    }

    fn screen() -> Screen {
        // 40 by 12: nine rows of output, a bar, three of input; a page is
        // seven rows.
        let mut s = Screen::new("GOM", 40, 13);
        s.draw("10:42");
        s
    }

    #[test]
    fn a_line_that_fits_is_one_row() {
        assert_eq!(wrap("hello there", 20), ["hello there"]);
        assert_eq!(wrap("", 20), [""]);
    }

    #[test]
    fn lines_break_after_a_word_and_the_space_goes() {
        assert_eq!(
            wrap("the quick brown fox jumps over", 10),
            ["the quick", "brown fox", "jumps over"]
        );
    }

    #[test]
    fn a_word_with_nowhere_to_break_is_cut_where_the_row_ends() {
        assert_eq!(wrap("abcdefghijkl", 5), ["abcde", "fghij", "kl"]);
    }

    #[test]
    fn a_path_breaks_after_a_slash_rather_than_mid_name() {
        assert_eq!(wrap("see /usr/local/share", 14), ["see /usr/", "local/share"]);
        let rows = wrap("go to http://example.com/a/longer/path", 20);
        for row in &rows {
            assert!(row.chars().count() <= 20, "{rows:?}");
        }
        assert_eq!(rows.concat().replace(' ', ""), "gotohttp://example.com/a/longer/path");
        assert!(rows[1].ends_with('/'), "{rows:?}");
    }

    #[test]
    fn a_colour_on_at_a_break_is_closed_and_opened_again() {
        let rows = wrap("\x1b[31mred red red red\x1b[0m", 8);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].starts_with("\x1b[31m"), "{rows:?}");
        assert!(rows[0].ends_with("\x1b[0m"), "{rows:?}");
        assert!(rows[1].starts_with("\x1b[31m"), "{rows:?}");
        assert_eq!(plain(rows[0].as_bytes()), "red red");
        assert_eq!(plain(rows[1].as_bytes()), "red red");
    }

    #[test]
    fn colour_takes_no_room_and_other_escapes_are_dropped() {
        assert_eq!(wrap("\x1b[1mbold\x1b[0m", 4), ["\x1b[1mbold\x1b[0m"]);
        // A cursor move, a clear and a title would all land on the bar.
        assert_eq!(wrap("a\x1b[2J\x1b[5;1Hb\x1b]0;t\x07c\x07", 10), ["abc"]);
    }

    #[test]
    fn tabs_are_spaces_to_the_next_stop() {
        assert_eq!(wrap("a\tb", 20), ["a       b"]);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(wrap("日本語です", 4), ["日本", "語で", "す"]);
    }

    #[test]
    fn the_clock_is_twelve_hour_without_a_leading_zero() {
        assert_eq!(clock(0, 5), "12:05");
        assert_eq!(clock(9, 30), "9:30");
        assert_eq!(clock(13, 0), "1:00");
        assert_eq!(clock(12, 59), "12:59");
    }

    #[test]
    fn the_waiting_count_is_four_columns_however_big() {
        assert_eq!(waiting_count(42), "  42");
        assert_eq!(waiting_count(9999), "9999");
        assert_eq!(waiting_count(12_345), " 12K");
        assert_eq!(waiting_count(5_000_000), "Alot");
    }

    #[test]
    fn the_bar_is_the_width_of_the_screen() {
        for width in [20u16, 40, 80, 133] {
            let mut s = Screen::new("A Rather Long Game Name Indeed", width, 24);
            s.time = "10:42".into();
            let bar = s.bar();
            let shown: String = plain(bar.as_bytes());
            assert_eq!(shown.chars().count(), width as usize, "{shown:?}");
            assert!(shown.ends_with("10:42"), "{shown:?}");
            assert!(shown.contains('\u{25CF}'), "{shown:?}");
        }
    }

    #[test]
    fn the_scrolling_region_stops_above_the_bar() {
        let mut s = Screen::new("GOM", 80, 24);
        let drawn = String::from_utf8(s.draw("1:00")).unwrap();
        // 24 rows: 20 of output, the bar on 21, input on 22 to 24.
        assert!(drawn.contains("\x1b[1;20r"), "{drawn:?}");
        assert!(drawn.contains("\x1b[21;1H"), "{drawn:?}");
        assert!(drawn.ends_with("\x1b[22;1H"), "{drawn:?}");
    }

    #[test]
    fn a_short_window_still_has_a_bar_and_a_line_to_type_on() {
        let mut s = Screen::new("GOM", 80, 6);
        let drawn = String::from_utf8(s.draw("1:00")).unwrap();
        assert!(drawn.contains("\x1b[1;4r"), "{drawn:?}");
        assert!(drawn.ends_with("\x1b[6;1H"), "{drawn:?}");
    }

    #[test]
    fn output_pauses_once_a_page_has_gone_by() {
        let mut s = screen();
        let page = s.page();
        for i in 0..page {
            s.text(&format!("line {i}"));
        }
        assert!(!s.paused());
        let held = String::from_utf8(s.text("one too many")).unwrap();
        assert!(s.paused());
        assert!(!held.contains("one too many"), "{held:?}");
        assert!(plain(held.as_bytes()).contains("More    1"), "{held:?}");
    }

    #[test]
    fn a_long_line_is_shown_as_far_as_the_page_goes() {
        let mut s = screen();
        for _ in 0..s.page() - 1 {
            s.text("x");
        }
        let words = "word ".repeat(30);
        s.text(&words);
        assert!(s.paused());
        assert_eq!(s.since, s.page());
    }

    #[test]
    fn enter_starts_a_new_page_but_does_not_let_anything_through() {
        let mut s = screen();
        for _ in 0..s.page() + 3 {
            s.text("x");
        }
        assert_eq!(s.waiting.len(), 3);
        let (_, lines) = s.keys(b"look\r");
        assert_eq!(lines, ["look"]);
        assert_eq!(s.waiting.len(), 3, "Enter let output through");
        // Still paused, so anything new waits behind what is already waiting.
        s.text("y");
        assert_eq!(s.waiting.len(), 4);
    }

    #[test]
    fn tab_lets_through_a_page_and_no_more() {
        let mut s = screen();
        let page = s.page();
        for i in 0..page * 3 {
            s.text(&format!("line {i}"));
        }
        assert_eq!(s.waiting.len(), page * 2);
        let (out, lines) = s.keys(b"\t");
        assert!(lines.is_empty());
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(&format!("line {page}")), "{out:?}");
        assert!(!out.contains(&format!("line {}", page * 2)), "{out:?}");
        assert_eq!(s.waiting.len(), page);
        s.keys(b"\t");
        assert!(!s.paused());
        // Nothing waiting: Tab does nothing at all.
        assert!(s.keys(b"\t").0.is_empty());
    }

    #[test]
    fn leaving_lets_through_whatever_was_waiting() {
        let mut s = screen();
        for i in 0..s.page() + 2 {
            s.text(&format!("line {i}"));
        }
        let out = String::from_utf8(s.leave()).unwrap();
        assert!(out.contains("\x1b[r"), "the scrolling region was left set");
        assert!(out.contains(&format!("line {}", s.page() + 1)), "{out:?}");
        assert!(!s.paused());
    }

    #[test]
    fn waiting_output_is_capped() {
        let mut s = screen();
        for _ in 0..MOST_WAITING + 100 {
            s.text("x");
        }
        assert_eq!(s.waiting.len(), MOST_WAITING);
    }

    #[test]
    fn typing_and_editing_make_the_line_that_is_sent() {
        let mut s = screen();
        // "sya", left twice, delete the y, type y after the s... then home,
        // and end.
        let (_, lines) = s.keys(b"sya\x1b[D\x1b[D\x1b[3~\x1b[Cy hello\x01\x05\r\n");
        assert_eq!(lines, ["say hello"]);
        let (_, lines) = s.keys(b"one two\x17three\r");
        assert_eq!(lines, ["one three"]);
        let (_, lines) = s.keys(b"abc\x7f\x7fx\r\0");
        assert_eq!(lines, ["ax"]);
        let (_, lines) = s.keys(b"keep\x02\x02\x0b\x01\x06\x15\r");
        assert_eq!(lines, ["e"]);
    }

    #[test]
    fn crlf_lf_and_cr_nul_are_each_one_enter() {
        let mut s = screen();
        assert_eq!(s.keys(b"a\r\nb\nc\r\0").1, ["a", "b", "c"]);
        // And a blank Enter is still a line: the world decides what it means.
        assert_eq!(s.keys(b"\r").1, [""]);
    }

    #[test]
    fn an_escape_sequence_split_across_reads_is_still_one_key() {
        let mut s = screen();
        s.keys(b"ab\x1b");
        s.keys(b"[");
        s.keys(b"D");
        assert_eq!(s.keys(b"X\r").1, ["aXb"]);
    }

    #[test]
    fn utf8_typed_a_byte_at_a_time_is_put_back_together() {
        let mut s = screen();
        for b in "café".as_bytes() {
            s.keys(&[*b]);
        }
        assert_eq!(s.keys(b"\r").1, ["café"]);
    }

    #[test]
    fn the_arrows_walk_back_through_what_was_typed() {
        let mut s = screen();
        s.keys(b"first\rsecond\r");
        s.keys(b"draft");
        s.keys(b"\x1b[A");
        assert_eq!(s.input.iter().collect::<String>(), "second");
        s.keys(b"\x1bOA\x1b[A");
        assert_eq!(s.input.iter().collect::<String>(), "first");
        s.keys(b"\x1b[B\x1b[B");
        assert_eq!(s.input.iter().collect::<String>(), "draft");
    }

    #[test]
    fn long_input_scrolls_to_keep_the_cursor_in_view() {
        let mut s = screen();
        // 39 columns a row, three rows: 200 characters is six rows.
        let (out, _) = s.keys(&[b'z'; 200]);
        let out = String::from_utf8(out).unwrap();
        assert!(s.top > 0);
        // The cursor is put on the last input row.
        assert!(out.ends_with(&format!("\x1b[13;{}H", 200 % 39 + 1)), "{out:?}");
    }

    #[test]
    fn a_resize_rewraps_what_is_on_screen() {
        let mut s = Screen::new("GOM", 80, 24);
        s.draw("1:00");
        s.text(&"word ".repeat(15));
        assert_eq!(s.shown.len(), 1);
        s.resize(30, 24);
        assert!(s.shown.len() > 1);
        for row in &s.shown {
            assert!(row.chars().count() <= 29, "{row:?}");
        }
    }
}
