//! Reading lines from a telnet client.
//!
//! Telnet clients interleave option negotiation with the text a person typed.
//! Those sequences start with IAC (0xFF) and are not valid UTF-8, so the bytes
//! have to be filtered before anything tries to read them as a string.

/// Telnet's "interpret as command" marker.
const IAC: u8 = 255;
/// Start and end of a subnegotiation block.
const SB: u8 = 250;
const SE: u8 = 240;
/// The four option-negotiation verbs, each followed by one option byte.
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;

/// Longest line accepted from a client.
///
/// A client that never sends a newline would otherwise grow the buffer without
/// limit; this turns that into a truncated line instead of exhausted memory.
pub const MAX_LINE: usize = 8 * 1024;

/// Remove telnet negotiation, leaving only what was typed.
///
/// Options are dropped rather than answered. GOM asks for nothing and needs
/// nothing agreed, so silence is a complete and correct response.
pub fn strip_telnet(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != IAC {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        match bytes.get(i + 1) {
            // A doubled IAC is a literal 0xFF byte.
            Some(&IAC) => {
                out.push(IAC);
                i += 2;
            }
            Some(&(WILL | WONT | DO | DONT)) => i += 3,
            Some(&SB) => {
                // Skip to the closing IAC SE, or to the end if it never comes.
                let mut j = i + 2;
                while j + 1 < bytes.len() && !(bytes[j] == IAC && bytes[j + 1] == SE) {
                    j += 1;
                }
                i = (j + 2).min(bytes.len());
            }
            // Any other command byte, or a trailing IAC at the end of a read.
            Some(_) => i += 2,
            None => i += 1,
        }
    }
    out
}

/// Echo, suppress-go-ahead and window size: the three options a visual
/// terminal asks for, and the only three GOM ever names.
pub const ECHO: u8 = 1;
pub const SGA: u8 = 3;
pub const NAWS: u8 = 31;

/// `IAC <verb> <option>`, for saying something to the client.
pub fn negotiate(verb: Verb, option: u8) -> [u8; 3] {
    let verb = match verb {
        Verb::Will => WILL,
        Verb::Wont => WONT,
        Verb::Do => DO,
    };
    [IAC, verb, option]
}

/// The four ways of talking about an option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Will,
    Wont,
    Do,
}

/// What a client sent, once the negotiation has been taken out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// Bytes somebody typed.
    Data(Vec<u8>),
    /// The client's window, in columns and rows.
    Size { width: u16, height: u16 },
}

/// Where the decoder is in a telnet command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    Iac,
    /// Read a verb; the option byte comes next.
    Option,
    /// Inside `IAC SB`, collecting until `IAC SE`.
    Sub,
    /// An IAC inside a subnegotiation: either a doubled byte or the end.
    SubIac,
}

/// The most of one subnegotiation that is kept. A window size is four bytes
/// and an option; nothing GOM reads is longer, and a client that never sends
/// `IAC SE` should not be able to grow this.
const MOST_SUB: usize = 64;

/// Telnet negotiation taken out of a byte stream, a read at a time.
///
/// [`strip_telnet`] works on a whole buffer, which is right for a line that has
/// already arrived and wrong for a stream: a command split across two reads
/// would be half-stripped. This keeps its place between reads, and it is the
/// only thing that reads the inside of a subnegotiation — which is where the
/// client says how big its window is.
#[derive(Debug)]
pub struct Decoder {
    state: State,
    sub: Vec<u8>,
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder {
            state: State::Text,
            sub: Vec::new(),
        }
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Everything one read contained, in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Heard> {
        let mut out = Vec::new();
        let mut data = Vec::new();
        for &b in bytes {
            match self.state {
                State::Text => {
                    if b == IAC {
                        self.state = State::Iac;
                    } else {
                        data.push(b);
                    }
                }
                State::Iac => {
                    self.state = match b {
                        IAC => {
                            data.push(IAC);
                            State::Text
                        }
                        WILL | WONT | DO | DONT => State::Option,
                        SB => {
                            self.sub.clear();
                            State::Sub
                        }
                        _ => State::Text,
                    };
                }
                State::Option => self.state = State::Text,
                State::Sub => {
                    if b == IAC {
                        self.state = State::SubIac;
                    } else if self.sub.len() < MOST_SUB {
                        self.sub.push(b);
                    }
                }
                State::SubIac => {
                    if b == SE {
                        self.state = State::Text;
                        if let Some(size) = self.size() {
                            if !data.is_empty() {
                                out.push(Heard::Data(std::mem::take(&mut data)));
                            }
                            out.push(size);
                        }
                    } else {
                        // A doubled IAC is a literal 0xFF in the payload; a
                        // window 255 wide is sent that way.
                        if b == IAC && self.sub.len() < MOST_SUB {
                            self.sub.push(IAC);
                        }
                        self.state = State::Sub;
                    }
                }
            }
        }
        if !data.is_empty() {
            out.push(Heard::Data(data));
        }
        out
    }

    /// The window size, if the subnegotiation just closed was one.
    fn size(&self) -> Option<Heard> {
        match self.sub.as_slice() {
            [NAWS, w1, w0, h1, h0] => Some(Heard::Size {
                width: u16::from_be_bytes([*w1, *w0]),
                height: u16::from_be_bytes([*h1, *h0]),
            }),
            _ => None,
        }
    }
}

/// Whole lines out of typed bytes.
///
/// Split from the reading so that a terminal which is sometimes a line at a
/// time and sometimes a key at a time can hand its bytes here only when it is
/// the first.
#[derive(Debug, Default)]
pub struct Lines {
    buf: Vec<u8>,
    /// Set once the current line has outgrown [`MAX_LINE`], so the rest of it
    /// is discarded rather than accumulated.
    overflowed: bool,
}

impl Lines {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every line these bytes finish.
    ///
    /// Trailing carriage returns are removed, so a client sending CRLF and one
    /// sending LF produce the same line.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for &b in bytes {
            if b != b'\n' {
                if self.overflowed {
                    continue;
                }
                self.buf.push(b);
                if self.buf.len() > MAX_LINE {
                    self.buf.clear();
                    self.overflowed = true;
                }
                continue;
            }
            let mut line = std::mem::take(&mut self.buf);
            if self.overflowed {
                // The head of this line was already thrown away, so the tail
                // would be a fragment. Drop it and start clean.
                self.overflowed = false;
                continue;
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            out.push(String::from_utf8_lossy(&line).into_owned());
        }
        out
    }

    /// A final line with no newline after it, at the end of the stream.
    pub fn finish(&mut self) -> Option<String> {
        let line = std::mem::take(&mut self.buf);
        if line.is_empty() || std::mem::take(&mut self.overflowed) {
            return None;
        }
        Some(String::from_utf8_lossy(&line).into_owned())
    }

    /// Whatever has been typed of a line not yet finished, taken away.
    pub fn take_partial(&mut self) -> String {
        self.overflowed = false;
        String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned()
    }
}

/// The most of the master room's `TEXT` that will be used as a banner.
///
/// This is sent to every connection before anybody has proved who they are, so
/// its size is not entirely the operator's own business. Only God and admins
/// can write it, which makes an enormous one self-inflicted rather than an
/// attack — but a whole megabyte down every socket that opens is worth not
/// doing by accident.
///
/// Cut at the last line break that fits rather than mid-sentence, so what
/// arrives is short rather than broken.
pub const MOST_BANNER: usize = 8 * 1024;

/// The screen shown before anyone has connected.
///
/// The master room's `TEXT` when it has any, and the built-in below when it
/// does not. That is the same place the web front door already takes its
/// picture from, so "what greets a stranger" is one object's business however
/// they arrive.
///
/// Used exactly as written: no name is substituted into it, no line is added
/// to it. A banner somebody sets and a banner they see should be the same
/// thing, and a server that quietly rewrote it would be a thing to work
/// around rather than a feature.
#[cfg(test)]
pub fn login_screen(custom: &str, server_name: &str) -> String {
    login_screen_within(custom, server_name, MOST_BANNER)
}

/// The same, cut at `most` bytes: the server's `server.max_banner`.
pub fn login_screen_within(custom: &str, server_name: &str, most: usize) -> String {
    let custom = custom.trim_end();
    if custom.trim().is_empty() {
        return login_banner(server_name);
    }
    if custom.len() <= most {
        return custom.to_string();
    }
    // Never in the middle of a character: a banner is somebody's text, and
    // an accented letter straddling the limit must not take the server down.
    let mut end = most.min(custom.len());
    while !custom.is_char_boundary(end) {
        end -= 1;
    }
    let cut = custom[..end].rfind('\n').unwrap_or(end);
    custom[..cut].to_string()
}

/// The screen shown when the master room has nothing to say.
pub fn login_banner(server_name: &str) -> String {
    format!(
        "\
+------------------------------------------------------------+
  {server_name} — a Graphical OS MUD

  connect <name> <password>     enter as an existing character
  create  <name> <password>     make a new character
  guest                         look around without one
  who                           see who is here
  quit                          disconnect

  A web browser pointed at this same port gets the desktop.
+------------------------------------------------------------+
"
    )
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_built_in_screen_is_used_when_the_master_room_says_nothing() {
        let shown = login_screen("", "Test GOM");
        assert!(shown.contains("Test GOM"), "{shown}");
        assert!(shown.contains("connect <name> <password>"), "{shown}");
        // Whitespace is not something to say either.
        assert_eq!(login_screen("   \n\t \n", "Test GOM"), shown);
    }

    #[test]
    fn the_master_rooms_text_is_the_screen_when_it_has_one() {
        let mine = "  Welcome to somewhere.\n\n  connect <name> <password>";
        let shown = login_screen(mine, "Test GOM");
        assert_eq!(shown, mine, "the screen was not what was set");
        // Used exactly as written: no name pushed into it, no line added.
        assert!(!shown.contains("Test GOM"), "the server put its own name in");
        assert!(!shown.contains("Graphical OS MUD"), "the built-in leaked through");
    }

    #[test]
    fn indentation_is_kept_and_trailing_blank_lines_are_not() {
        // Leading space is somebody's layout — ASCII art lives on it. Trailing
        // blank lines are what a text box leaves behind.
        let shown = login_screen("    +---+\n    | o |\n    +---+\n\n\n", "X");
        assert!(shown.starts_with("    +---+"), "{shown:?}");
        assert!(shown.ends_with("+---+"), "{shown:?}");
    }

    #[test]
    fn an_enormous_screen_is_cut_at_a_line_rather_than_mid_sentence() {
        // It goes to every connection before anybody has proved who they are,
        // so a megabyte of it is worth not sending by accident. Cut where a
        // line ends, so what arrives is short rather than broken.
        let huge = "a line that is quite long indeed\n".repeat(2000);
        let shown = login_screen(&huge, "X");
        assert!(shown.len() <= MOST_BANNER, "{} bytes", shown.len());
        assert!(shown.ends_with("indeed"), "cut in the middle of a line");
    }

    #[test]
    fn a_cut_never_lands_inside_a_character() {
        let accented = "é".repeat(100);
        let shown = login_screen_within(&accented, "X", 51);
        assert!(shown.len() <= 51);
        assert!(shown.chars().all(|c| c == 'é'));
        // And the server's own limit is the one used.
        assert_eq!(login_screen_within(&"a\n".repeat(100), "X", 20).len(), 19);
    }

    #[test]
    fn a_screen_with_no_line_breaks_at_all_is_still_cut() {
        // Nowhere tidy to cut is not a reason to send the whole thing.
        let huge = "x".repeat(MOST_BANNER * 2);
        assert_eq!(login_screen(&huge, "X").len(), MOST_BANNER);
    }
    use super::*;

    /// Every line in a stream, read in reads of `size` bytes.
    fn lines_in_reads(input: &[u8], size: usize) -> Vec<String> {
        let mut decoder = Decoder::new();
        let mut assembler = Lines::new();
        let mut out = Vec::new();
        for read in input.chunks(size.max(1)) {
            for heard in decoder.feed(read) {
                if let Heard::Data(bytes) = heard {
                    out.extend(assembler.push(&bytes));
                }
            }
        }
        out.extend(assembler.finish());
        out
    }

    fn lines(input: &[u8]) -> Vec<String> {
        lines_in_reads(input, 1024)
    }

    fn sizes(input: &[u8], size: usize) -> Vec<(u16, u16)> {
        let mut decoder = Decoder::new();
        input
            .chunks(size)
            .flat_map(|read| decoder.feed(read))
            .filter_map(|h| match h {
                Heard::Size { width, height } => Some((width, height)),
                Heard::Data(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_window_size_is_read_out_of_its_subnegotiation() {
        let input = [b"a".as_slice(), &[IAC, SB, NAWS, 0, 132, 0, 43, IAC, SE], b"b\n"].concat();
        assert_eq!(sizes(&input, 1024), [(132, 43)]);
        assert_eq!(lines(&input), ["ab"]);
    }

    #[test]
    fn a_window_size_survives_arriving_a_byte_at_a_time() {
        let input = [IAC, SB, NAWS, 0, 80, 0, 24, IAC, SE];
        assert_eq!(sizes(&input, 1), [(80, 24)]);
    }

    #[test]
    fn a_window_ten_rows_high_is_not_a_newline() {
        // 10 is a line feed. Splitting lines before reading negotiation would
        // cut this in half and type the other half.
        let input = [&[IAC, SB, NAWS, 0, 80, 0, 10, IAC, SE][..], b"look\n"].concat();
        assert_eq!(sizes(&input, 1024), [(80, 10)]);
        assert_eq!(lines(&input), ["look"]);
    }

    #[test]
    fn a_doubled_iac_in_a_window_size_is_one_byte() {
        let input = [IAC, SB, NAWS, 0, IAC, IAC, 0, 50, IAC, SE];
        assert_eq!(sizes(&input, 1024), [(255, 50)]);
    }

    #[test]
    fn half_typed_text_can_be_taken_away() {
        let mut assembler = Lines::new();
        assert!(assembler.push(b"say hel").is_empty());
        assert_eq!(assembler.take_partial(), "say hel");
        assert_eq!(assembler.push(b"lo\n"), ["lo"]);
    }

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(strip_telnet(b"connect god secret"), b"connect god secret");
        assert_eq!(strip_telnet(b""), b"");
    }

    #[test]
    fn option_negotiation_is_removed() {
        // IAC WILL ECHO, then text, then IAC DO SGA.
        let input = [
            &[IAC, WILL, 1][..],
            b"hello",
            &[IAC, DO, 3][..],
            b" there",
        ]
        .concat();
        assert_eq!(strip_telnet(&input), b"hello there");
    }

    #[test]
    fn subnegotiation_blocks_are_removed_whole() {
        // IAC SB <option> <data...> IAC SE
        let input = [
            b"a".as_slice(),
            &[IAC, SB, 24, b'x', b'y', b'z', IAC, SE],
            b"b",
        ]
        .concat();
        assert_eq!(strip_telnet(&input), b"ab");
    }

    #[test]
    fn an_unterminated_subnegotiation_does_not_run_away() {
        let input = [b"a".as_slice(), &[IAC, SB, 24, b'x', b'y']].concat();
        assert_eq!(strip_telnet(&input), b"a");
    }

    #[test]
    fn a_doubled_iac_is_a_literal_byte() {
        assert_eq!(strip_telnet(&[b'a', IAC, IAC, b'b']), vec![b'a', IAC, b'b']);
    }

    #[test]
    fn a_trailing_iac_is_dropped_rather_than_read_past_the_end() {
        assert_eq!(strip_telnet(&[b'a', IAC]), b"a");
        assert_eq!(strip_telnet(&[b'a', IAC, WILL]), b"a");
    }

    #[test]
    fn lines_are_split_on_newlines() {
        assert_eq!(lines(b"one\ntwo\nthree\n"), ["one", "two", "three"]);
    }

    #[test]
    fn carriage_returns_are_stripped_so_crlf_and_lf_agree() {
        assert_eq!(lines(b"one\r\ntwo\r\n"), ["one", "two"]);
        assert_eq!(lines(b"one\r\n"), lines(b"one\n"));
    }

    #[test]
    fn a_final_line_without_a_newline_is_still_delivered() {
        assert_eq!(lines(b"one\ntwo"), ["one", "two"]);
    }

    #[test]
    fn an_empty_stream_yields_nothing() {
        assert!(lines(b"").is_empty());
    }

    #[test]
    fn blank_lines_are_preserved() {
        // Someone pressing return is a real event; the dispatcher decides what
        // it means, not the reader.
        assert_eq!(lines(b"one\n\ntwo\n"), ["one", "", "two"]);
    }

    #[test]
    fn negotiation_split_across_reads_is_still_removed() {
        let input = [b"say ".as_slice(), &[IAC, DO, 3], b"hello\n"].concat();
        for size in 1..input.len() {
            assert_eq!(lines_in_reads(&input, size), ["say hello"], "reads of {size}");
        }
    }

    #[test]
    fn an_overlong_line_is_discarded_rather_than_eating_memory() {
        let mut input = vec![b'x'; MAX_LINE * 2];
        input.push(b'\n');
        input.extend_from_slice(b"after\n");
        // The runaway line is dropped; the next real line still arrives.
        assert_eq!(lines(&input), ["after"]);
    }

    #[test]
    fn invalid_utf8_does_not_kill_the_connection() {
        let input = [b"caf".as_slice(), &[0xC3, 0x28], b" au lait\n"].concat();
        let got = lines(&input);
        assert_eq!(got.len(), 1);
        assert!(got[0].ends_with(" au lait"), "{got:?}");
    }

    #[test]
    fn the_banner_says_how_to_get_in() {
        let b = login_banner("GOM");
        assert!(b.contains("connect <name> <password>"));
        assert!(b.contains("create"));
        assert!(b.contains("quit"));
        assert!(b.contains("GOM"));
    }
}
