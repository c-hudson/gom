//! Reading lines from a telnet client.
//!
//! Telnet clients interleave option negotiation with the text a person typed.
//! Those sequences start with IAC (0xFF) and are not valid UTF-8, so the bytes
//! have to be filtered before anything tries to read them as a string.

use tokio::io::{AsyncRead, AsyncReadExt};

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

/// Reads whole lines from a byte stream, tolerating telnet negotiation.
pub struct LineReader<R> {
    inner: R,
    buf: Vec<u8>,
    /// Set once the current line has outgrown [`MAX_LINE`], so the rest of it
    /// is discarded rather than accumulated.
    overflowed: bool,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(inner: R) -> Self {
        LineReader {
            inner,
            buf: Vec::with_capacity(256),
            overflowed: false,
        }
    }

    /// The next line, or `None` at end of stream.
    ///
    /// Trailing carriage returns are removed, so a client sending CRLF and one
    /// sending LF produce the same line.
    pub async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            if let Some(newline) = self.buf.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=newline).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if self.overflowed {
                    // The head of this line was already thrown away, so the
                    // tail would be a fragment. Drop it and start clean.
                    self.overflowed = false;
                    continue;
                }
                let cleaned = strip_telnet(&line);
                return Ok(Some(String::from_utf8_lossy(&cleaned).into_owned()));
            }

            let mut chunk = [0u8; 1024];
            let n = self.inner.read(&mut chunk).await?;
            if n == 0 {
                if self.buf.is_empty() || self.overflowed {
                    return Ok(None);
                }
                // A final line with no newline after it.
                let cleaned = strip_telnet(&std::mem::take(&mut self.buf));
                let line = String::from_utf8_lossy(&cleaned).into_owned();
                return Ok(Some(line));
            }
            self.buf.extend_from_slice(&chunk[..n]);

            if self.buf.len() > MAX_LINE {
                // Keep only what follows the most recent newline, if any.
                match self.buf.iter().rposition(|b| *b == b'\n') {
                    Some(last) => {
                        self.buf.drain(..=last);
                    }
                    None => {
                        self.buf.clear();
                        self.overflowed = true;
                    }
                }
            }
        }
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
pub fn login_screen(custom: &str, server_name: &str) -> String {
    let custom = custom.trim_end();
    if custom.trim().is_empty() {
        return login_banner(server_name);
    }
    if custom.len() <= MOST_BANNER {
        return custom.to_string();
    }
    let cut = custom[..MOST_BANNER]
        .rfind('\n')
        .unwrap_or(MOST_BANNER);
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
    fn a_screen_with_no_line_breaks_at_all_is_still_cut() {
        // Nowhere tidy to cut is not a reason to send the whole thing.
        let huge = "x".repeat(MOST_BANNER * 2);
        assert_eq!(login_screen(&huge, "X").len(), MOST_BANNER);
    }
    use super::*;
    use std::io::Cursor;

    async fn lines(input: &[u8]) -> Vec<String> {
        let mut r = LineReader::new(Cursor::new(input.to_vec()));
        let mut out = Vec::new();
        while let Some(line) = r.next_line().await.unwrap() {
            out.push(line);
        }
        out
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

    #[tokio::test]
    async fn lines_are_split_on_newlines() {
        assert_eq!(lines(b"one\ntwo\nthree\n").await, ["one", "two", "three"]);
    }

    #[tokio::test]
    async fn carriage_returns_are_stripped_so_crlf_and_lf_agree() {
        assert_eq!(lines(b"one\r\ntwo\r\n").await, ["one", "two"]);
        assert_eq!(lines(b"one\r\n").await, lines(b"one\n").await);
    }

    #[tokio::test]
    async fn a_final_line_without_a_newline_is_still_delivered() {
        assert_eq!(lines(b"one\ntwo").await, ["one", "two"]);
    }

    #[tokio::test]
    async fn an_empty_stream_yields_nothing() {
        assert!(lines(b"").await.is_empty());
    }

    #[tokio::test]
    async fn blank_lines_are_preserved() {
        // Someone pressing return is a real event; the dispatcher decides what
        // it means, not the reader.
        assert_eq!(lines(b"one\n\ntwo\n").await, ["one", "", "two"]);
    }

    #[tokio::test]
    async fn negotiation_split_across_reads_is_still_removed() {
        let input = [b"say ".as_slice(), &[IAC, DO, 3], b"hello\n"].concat();
        assert_eq!(lines(&input).await, ["say hello"]);
    }

    #[tokio::test]
    async fn an_overlong_line_is_discarded_rather_than_eating_memory() {
        let mut input = vec![b'x'; MAX_LINE * 2];
        input.push(b'\n');
        input.extend_from_slice(b"after\n");
        // The runaway line is dropped; the next real line still arrives.
        assert_eq!(lines(&input).await, ["after"]);
    }

    #[tokio::test]
    async fn invalid_utf8_does_not_kill_the_connection() {
        let input = [b"caf".as_slice(), &[0xC3, 0x28], b" au lait\n"].concat();
        let got = lines(&input).await;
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
