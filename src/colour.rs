//! Colour, from what somebody types to what a terminal understands.
//!
//! A person writing a description cannot type an escape character. There is no
//! key for it, a web form will not carry one, and a database full of raw
//! control bytes is a database nobody can read with ordinary tools. So colour
//! is written as `%x` and a letter, and turned into the escape sequences a
//! terminal wants on the way out — once, at the last moment, in
//! `Hub::send_text_to_session`.
//!
//! ## The codes
//!
//! `%x` followed by one character, which is the scheme PennMUSH uses and the
//! one anybody who has built on a MUSH before will already know:
//!
//! | | |
//! |---|---|
//! | `%xn` | back to normal |
//! | `%xh` | highlight — bold, and brighter |
//! | `%xu` `%xi` `%xf` | underline, inverse, flashing |
//! | `%xr` `%xg` `%xy` `%xb` `%xm` `%xc` `%xw` `%xx` | red, green, yellow, blue, magenta, cyan, white, black |
//! | `%xR` `%xG` … | the same eight as a background |
//!
//! There is no separate set of codes for the eight bright colours, because
//! there never was one: `%xh%xr` is bright red, the way `ESC[1;31m` has been
//! since a terminal had eight colours and no bold face to spare. The page's
//! renderer reads it the same way.
//!
//! `%%` is a literal per cent. Anything else beginning with `%` is left
//! exactly as it was typed — a room description saying "a 50% chance" is
//! prose, not markup, and a scheme that ate it would be one people had to be
//! warned about.
//!
//! ## Why every line ends reset
//!
//! Because the alternative is a world where one unclosed code silently paints
//! everything after it. Somebody writes a red description, forgets the `%xn`,
//! and from then on every line that person sees is red — including lines
//! written by other people, and including the ones the server writes. A reset
//! is two bytes and it makes a line the unit of colour, which is what somebody
//! writing one line at a time already assumes it is.

/// What each letter after `%x` means, as the SGR number a terminal wants.
///
/// Written out rather than computed from the letter's position in a string,
/// because the ANSI numbers are not in alphabetical order and a table that
/// says so plainly is one that can be checked against a terminal's manual.
const CODES: &[(char, u8)] = &[
    ('n', 0),
    ('h', 1),
    ('u', 4),
    ('f', 5),
    ('i', 7),
    // Foreground. The order is ANSI's own, which is where `x` for black comes
    // from: `k` was taken by nothing and black is the zeroth colour, so MUSHes
    // have spelled it `x` for thirty years.
    ('x', 30),
    ('r', 31),
    ('g', 32),
    ('y', 33),
    ('b', 34),
    ('m', 35),
    ('c', 36),
    ('w', 37),
    // And the same eight, ten higher, as a background.
    ('X', 40),
    ('R', 41),
    ('G', 42),
    ('Y', 43),
    ('B', 44),
    ('M', 45),
    ('C', 46),
    ('W', 47),
];

/// The escape sequence one code letter stands for.
fn sgr_for(letter: char) -> Option<u8> {
    CODES
        .iter()
        .find(|(c, _)| *c == letter)
        .map(|(_, code)| *code)
}

/// Turn written colour into the escapes a terminal understands.
///
/// The line is returned ending in a reset if anything in it was coloured, and
/// untouched if nothing was — so an ordinary line costs one scan and not a
/// byte more, which matters because every line the server says goes through
/// here.
pub fn to_ansi(line: &str) -> String {
    walk(line, |out, code| {
        out.push_str("\x1b[");
        out.push_str(&code.to_string());
        out.push('m');
    })
}

/// The same reading, with the colour thrown away rather than rendered.
///
/// For everywhere a description is shown that is not the text window: the
/// desktop's own panels draw a room's description as part of a window, and a
/// `%xr` sitting in the middle of it there would be somebody's markup showing
/// through the furniture.
pub fn strip(line: &str) -> String {
    walk(line, |_, _| {})
}

/// One pass over a line, handing each code to `emit`.
///
/// Both readings have to agree about exactly what is a code and what is prose
/// — one of them deciding that `%%` is an escape and the other not would mean
/// a description that reads differently depending on which window it is in.
/// So there is one reader, and what differs is what it does when it finds one.
fn walk(line: &str, emit: impl Fn(&mut String, u8)) -> String {
    if !line.contains('%') {
        return line.to_string();
    }

    let mut out = String::with_capacity(line.len());
    let mut coloured = false;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            // A doubled per cent is one per cent, and is not the start of
            // anything: `%%xr` is the letters, not a colour.
            Some('%') => {
                chars.next();
                out.push('%');
            }
            Some('x') => {
                // Look past the `x` without consuming it yet: `%x` at the very
                // end of a line is two characters somebody typed, not half a
                // code, and it has to survive being read.
                let mut ahead = chars.clone();
                ahead.next();
                match ahead.next().and_then(sgr_for) {
                    Some(code) => {
                        chars.next();
                        chars.next();
                        emit(&mut out, code);
                        coloured = true;
                    }
                    None => out.push('%'),
                }
            }
            _ => out.push('%'),
        }
    }

    // Never leave a colour open at the end of a line. See the note above about
    // what one forgotten `%xn` would otherwise do to everybody else's output.
    if coloured {
        let reset = "\x1b[0m";
        let mut probe = String::new();
        emit(&mut probe, 0);
        if !probe.is_empty() && !out.ends_with(reset) {
            out.push_str(reset);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESC: char = '\x1b';

    #[test]
    fn a_line_with_no_markup_in_it_is_returned_as_it_was() {
        // The overwhelmingly common case, and the one that must cost nothing:
        // every line the server says passes through here.
        for line in ["", "You say, \"Hello.\"", "A brass lantern sits here."] {
            assert_eq!(to_ansi(line), line);
            assert_eq!(strip(line), line);
        }
    }

    #[test]
    fn a_colour_becomes_an_escape_and_the_line_is_closed() {
        let out = to_ansi("a %xrred%xn lamp");
        assert_eq!(out, format!("a {ESC}[31mred{ESC}[0m lamp{ESC}[0m"));
        assert_eq!(strip("a %xrred%xn lamp"), "a red lamp");
    }

    #[test]
    fn a_line_that_forgets_to_close_is_closed_for_it() {
        // The whole reason the reset is unconditional. One person forgetting
        // `%xn` would otherwise paint every line everybody saw after it —
        // including lines that person did not write.
        let out = to_ansi("%xrred to the end");
        assert!(out.ends_with(&format!("{ESC}[0m")), "{out:?}");
        assert_eq!(out.matches(&format!("{ESC}[0m")).count(), 1, "{out:?}");
    }

    #[test]
    fn a_line_that_closes_itself_is_not_closed_twice() {
        let out = to_ansi("%xrred%xn");
        assert_eq!(out, format!("{ESC}[31mred{ESC}[0m"));
    }

    #[test]
    fn bright_is_highlight_and_a_colour_together() {
        // There is no separate code for the bright eight because there never
        // was one. `%xh%xr` is how a MUSH has always written bright red, and
        // `ESC[1;31m` is how a terminal has always read it.
        assert_eq!(
            to_ansi("%xh%xrbright%xn"),
            format!("{ESC}[1m{ESC}[31mbright{ESC}[0m")
        );
    }

    #[test]
    fn a_doubled_per_cent_is_a_per_cent_and_stops_a_code() {
        // Otherwise there would be no way to write one, and `%%xr` would be a
        // colour rather than the four characters somebody typed.
        assert_eq!(to_ansi("100%% sure"), "100% sure");
        assert_eq!(to_ansi("%%xr"), "%xr");
        assert_eq!(strip("%%xr"), "%xr");
    }

    #[test]
    fn prose_that_merely_contains_a_per_cent_is_left_alone() {
        // A scheme that ate "a 50% chance" is one every builder would have to
        // be warned about, which is a worse scheme.
        for line in ["a 50% chance", "%", "100%", "%z is not a code", "ends in %"] {
            assert_eq!(to_ansi(line), line, "{line:?}");
            assert_eq!(strip(line), line, "{line:?}");
        }
    }

    #[test]
    fn a_half_written_code_at_the_end_survives_being_read() {
        // `%x` with nothing after it is two characters somebody typed. Reading
        // past the end of the line to find the third would be a crash.
        assert_eq!(to_ansi("ends in %x"), "ends in %x");
        assert_eq!(strip("ends in %x"), "ends in %x");
    }

    #[test]
    fn every_code_in_the_table_is_one_a_terminal_knows() {
        // The numbers are ANSI's, and they are not in alphabetical order, so
        // the table is the kind of thing that goes wrong quietly. This checks
        // the shape of it: the marks are low, the eight foregrounds are the
        // thirties, and the eight backgrounds are exactly ten higher.
        for (letter, code) in CODES {
            match letter {
                'n' | 'h' | 'u' | 'f' | 'i' => assert!(*code < 10, "{letter} is {code}"),
                'a'..='z' => assert!((30..=37).contains(code), "{letter} is {code}"),
                _ => assert!((40..=47).contains(code), "{letter} is {code}"),
            }
        }
        for letter in ['x', 'r', 'g', 'y', 'b', 'm', 'c', 'w'] {
            let fg = sgr_for(letter).expect("no foreground");
            let bg = sgr_for(letter.to_ascii_uppercase()).expect("no background");
            assert_eq!(bg, fg + 10, "{letter} disagrees about its background");
        }
    }

    #[test]
    fn both_readings_agree_about_what_is_markup() {
        // The text window renders colour and the desktop's panels do not, so
        // one description is read twice. If the two readers disagreed about
        // where a code ended, the same sentence would come out with different
        // words in different windows.
        for line in ["%xrred%xn", "100%% sure", "%z", "ends in %x", "%xh%xB on"] {
            let rendered = to_ansi(line);
            let plain = strip(line);
            let bare: String = rendered
                .split(ESC)
                .enumerate()
                .map(|(at, part)| {
                    if at == 0 {
                        part.to_string()
                    } else {
                        // Drop the `[..m` that follows each escape.
                        part.split_once('m').map(|(_, r)| r).unwrap_or("").to_string()
                    }
                })
                .collect();
            assert_eq!(bare, plain, "the two readings disagree about {line:?}");
        }
    }
}
