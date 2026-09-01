//! Turning GOMTalk source into tokens.
//!
//! The language is meant to be readable by people who do not program, so the
//! lexer keeps very little to itself: there are no reserved words. `count`,
//! `name` and even `end` are ordinary words here, and it is the parser that
//! decides when a word is doing a keyword's job. That way a script can call a
//! variable whatever makes sense in the world it belongs to.
//!
//! Line endings matter, because a statement ends at the end of a line. A line
//! can be continued by ending it with a backslash.

use std::fmt;

/// What a token is.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    /// A bare word, as typed. Keywords are recognized later, by the parser.
    Word(String),
    Number(f64),
    /// The contents of a quoted string, with escapes already resolved.
    Text(String),
    /// An object reference written literally, as `#7`.
    Dbref(i64),
    /// Punctuation or an operator.
    Op(&'static str),
    /// The end of a statement.
    Newline,
    /// The end of the source.
    End,
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenKind::Word(w) => write!(f, "{w}"),
            TokenKind::Number(n) => write!(f, "{n}"),
            TokenKind::Text(t) => write!(f, "\"{t}\""),
            TokenKind::Dbref(d) => write!(f, "#{d}"),
            TokenKind::Op(o) => write!(f, "{o}"),
            TokenKind::Newline => f.write_str("end of line"),
            TokenKind::End => f.write_str("end of script"),
        }
    }
}

/// A token, and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    /// Counting from 1, so it matches what an editor shows.
    pub line: u32,
    pub column: u32,
    /// How wide the token was **in the source**.
    ///
    /// Not recoverable from the kind: `1.50` and `1.5` are the same number,
    /// and a quoted string has had its escapes resolved and its quotes taken
    /// off. An editor colouring the source needs the width it actually
    /// occupied, so the lexer records it while it still knows.
    pub len: u32,
}

impl Token {
    /// Is this the given word, whatever its capitalization?
    ///
    /// The comparison every keyword check goes through, so `END IF` and
    /// `end if` cannot come to mean different things.
    pub fn is_word(&self, word: &str) -> bool {
        matches!(&self.kind, TokenKind::Word(w) if w.eq_ignore_ascii_case(word))
    }

    pub fn is_op(&self, op: &str) -> bool {
        matches!(&self.kind, TokenKind::Op(o) if *o == op)
    }

    /// The word this token holds, lowercased, if it is one.
    pub fn word(&self) -> Option<String> {
        match &self.kind {
            TokenKind::Word(w) => Some(w.to_lowercase()),
            _ => None,
        }
    }
}

/// Why a script could not be read.
#[derive(Debug, Clone, PartialEq)]
pub struct LexError {
    pub message: String,
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Written the way a person reads an error: what is wrong, then where.
        write!(f, "{} (line {}, column {})", self.message, self.line, self.column)
    }
}

impl std::error::Error for LexError {}

/// Operators, longest first so that `&&` is never read as two `&`.
const OPERATORS: &[&str] = &[
    "&&", "<=", ">=", "<>", "!=", "&", "=", "<", ">", "+", "-", "*", "/", "(", ")", ",", ".",
];

/// Split source into tokens.
pub fn tokenize(source: &str) -> Result<Vec<Token>, LexError> {
    Lexer::new(source).run()
}

struct Lexer<'a> {
    chars: Vec<char>,
    source: &'a str,
    at: usize,
    line: u32,
    column: u32,
    tokens: Vec<Token>,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Lexer {
            chars: source.chars().collect(),
            source,
            at: 0,
            line: 1,
            column: 1,
            tokens: Vec::new(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.at).copied()?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(c)
    }

    fn error(&self, message: impl Into<String>) -> LexError {
        LexError {
            message: message.into(),
            line: self.line,
            column: self.column,
        }
    }

    fn push(&mut self, kind: TokenKind, line: u32, column: u32) {
        // Called once the token has been consumed, so the cursor has already
        // moved past it and the difference is its width.
        let len = if self.line == line {
            self.column.saturating_sub(column)
        } else {
            // A token that ended the line: whatever was left of it.
            0
        };
        self.tokens.push(Token {
            kind,
            line,
            column,
            len,
        });
    }

    fn run(mut self) -> Result<Vec<Token>, LexError> {
        while let Some(c) = self.peek() {
            let (line, column) = (self.line, self.column);

            match c {
                // Spaces and tabs separate; they carry no meaning of their own.
                ' ' | '\t' | '\r' => {
                    self.bump();
                }
                // A line ends a statement, and several in a row end only one:
                // blank lines and spacing are for the reader.
                '\n' => {
                    self.bump();
                    if !matches!(
                        self.tokens.last().map(|t| &t.kind),
                        None | Some(TokenKind::Newline)
                    ) {
                        self.push(TokenKind::Newline, line, column);
                    }
                }
                // A backslash at the end of a line joins it to the next.
                '\\' if self.rest_of_line_is_blank(1) => {
                    while let Some(c) = self.peek() {
                        self.bump();
                        if c == '\n' {
                            break;
                        }
                    }
                }
                // Anywhere else it means nothing, and saying so is kinder than
                // "I do not know what to do with \".
                '\\' => {
                    return Err(self.error(
                        "a backslash joins a line to the next one, so it must be the last \
                         thing on its line",
                    ));
                }
                '-' if self.peek_at(1) == Some('-') => self.skip_comment(),
                '"' => {
                    let text = self.read_string()?;
                    self.push(TokenKind::Text(text), line, column);
                }
                '#' if self.peek_at(1).is_some_and(|c| c.is_ascii_digit() || c == '-') => {
                    let dbref = self.read_dbref()?;
                    self.push(TokenKind::Dbref(dbref), line, column);
                }
                c if c.is_ascii_digit() => {
                    let number = self.read_number()?;
                    self.push(TokenKind::Number(number), line, column);
                }
                c if is_word_start(c) => {
                    let word = self.read_word();
                    self.push(TokenKind::Word(word), line, column);
                }
                _ => match self.read_operator() {
                    Some(op) => self.push(TokenKind::Op(op), line, column),
                    None => {
                        return Err(self.error(format!("I do not know what to do with \"{c}\"")));
                    }
                },
            }
        }

        // A statement at the end of the file ends there, whether or not the
        // author left a final newline.
        if !matches!(
            self.tokens.last().map(|t| &t.kind),
            None | Some(TokenKind::Newline)
        ) {
            let (line, column) = (self.line, self.column);
            self.push(TokenKind::Newline, line, column);
        }
        let (line, column) = (self.line, self.column);
        self.push(TokenKind::End, line, column);
        Ok(self.tokens)
    }

    /// Is everything from `offset` to the end of the line blank?
    fn rest_of_line_is_blank(&self, offset: usize) -> bool {
        let mut i = self.at + offset;
        while let Some(c) = self.chars.get(i) {
            match c {
                ' ' | '\t' | '\r' => i += 1,
                '\n' => return true,
                _ => return false,
            }
        }
        // The end of the file counts as the end of a line.
        true
    }

    fn skip_comment(&mut self) {
        while let Some(c) = self.peek() {
            if c == '\n' {
                break;
            }
            self.bump();
        }
    }

    fn read_word(&mut self) -> String {
        let mut word = String::new();
        while let Some(c) = self.peek() {
            if is_word_part(c) {
                word.push(c);
                self.bump();
            } else {
                break;
            }
        }
        word
    }

    fn read_number(&mut self) -> Result<f64, LexError> {
        let mut text = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                text.push(c);
                self.bump();
            } else if c == '.' && self.peek_at(1).is_some_and(|n| n.is_ascii_digit()) {
                // Only a decimal point with digits after it: `1.` at the end of
                // a sentence is a number and a full stop, not a broken number.
                if text.contains('.') {
                    break;
                }
                text.push(c);
                self.bump();
            } else {
                break;
            }
        }
        text.parse()
            .map_err(|_| self.error(format!("\"{text}\" is not a number I can read")))
    }

    fn read_dbref(&mut self) -> Result<i64, LexError> {
        self.bump();
        let mut text = String::new();
        if self.peek() == Some('-') {
            text.push('-');
            self.bump();
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                text.push(c);
                self.bump();
            } else {
                break;
            }
        }
        text.parse()
            .map_err(|_| self.error(format!("#{text} is not an object number")))
    }

    fn read_string(&mut self) -> Result<String, LexError> {
        let opened = self.line;
        self.bump();
        let mut text = String::new();
        loop {
            match self.bump() {
                None => {
                    return Err(LexError {
                        message: "this quotation is never closed".into(),
                        line: opened,
                        column: self.column,
                    });
                }
                // A quotation ends at the end of a line rather than running on
                // into the rest of the script, so one missing quote spoils one
                // line instead of everything after it.
                Some('\n') => {
                    return Err(LexError {
                        message: "this quotation is never closed".into(),
                        line: opened,
                        column: self.column,
                    });
                }
                Some('"') => return Ok(text),
                Some('\\') => match self.bump() {
                    Some('n') => text.push('\n'),
                    Some('t') => text.push('\t'),
                    Some('"') => text.push('"'),
                    Some('\\') => text.push('\\'),
                    Some(other) => {
                        // Anything else keeps both characters, so a Windows
                        // path in a string does not silently lose its slashes.
                        text.push('\\');
                        text.push(other);
                    }
                    None => {
                        return Err(self.error("this quotation is never closed"));
                    }
                },
                Some(c) => text.push(c),
            }
        }
    }

    fn read_operator(&mut self) -> Option<&'static str> {
        let remaining: String = self.chars[self.at..].iter().collect();
        let found = OPERATORS.iter().find(|op| remaining.starts_with(**op))?;
        for _ in 0..found.chars().count() {
            self.bump();
        }
        Some(found)
    }
}

fn is_word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '@'
}

fn is_word_part(c: char) -> bool {
    // No full stop: GOMTalk says `the name of the actor`, never `actor.name`,
    // so a full stop is punctuation and belongs to the sentence, not the word.
    c.is_alphanumeric() || c == '_' || c == '@'
}

/// Render tokens compactly, for tests and for `@decompile`.
pub fn render(tokens: &[Token]) -> String {
    tokens
        .iter()
        .map(|t| match &t.kind {
            TokenKind::Newline => "/".to_string(),
            TokenKind::End => ".".to_string(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_token_knows_how_wide_it_was_in_the_source() {
        // Not recoverable from the kind afterwards: `1.50` is the same number
        // as `1.5`, and a quoted string has lost its quotes and had its
        // escapes resolved. An editor colouring the source needs the width it
        // actually occupied.
        let tokens = tokenize("put 1.50 into \"a\\nb\"").unwrap();
        let widths: Vec<(String, u32)> = tokens
            .iter()
            .filter(|t| !matches!(t.kind, TokenKind::Newline | TokenKind::End))
            .map(|t| (t.kind.to_string(), t.len))
            .collect();
        assert_eq!(widths[0], ("put".to_string(), 3));
        // Four characters of source, however the number reads back.
        assert_eq!(widths[1].1, 4, "{widths:?}");
        assert_eq!(widths[2], ("into".to_string(), 4));
        // Two quotes, two letters and a two-character escape: six of source,
        // for a string that reads back as three characters.
        assert_eq!(widths[3].1, 6, "{widths:?}");
    }

    #[test]
    fn a_width_reaches_the_end_of_what_was_typed() {
        // Column plus width should land exactly where the next token starts,
        // give or take the spaces between them — which is what lets an editor
        // wrap each token in its own span without gaps or overlaps.
        let tokens = tokenize("north").unwrap();
        assert_eq!((tokens[0].column, tokens[0].len), (1, 5));
    }
    use super::*;

    fn kinds(source: &str) -> Vec<TokenKind> {
        tokenize(source).unwrap().into_iter().map(|t| t.kind).collect()
    }

    fn shape(source: &str) -> String {
        render(&tokenize(source).unwrap())
    }

    fn word(w: &str) -> TokenKind {
        TokenKind::Word(w.to_string())
    }

    #[test]
    fn a_simple_line_becomes_words() {
        assert_eq!(
            kinds("say hello"),
            vec![word("say"), word("hello"), TokenKind::Newline, TokenKind::End]
        );
    }

    #[test]
    fn nothing_at_all_is_a_script_too() {
        assert_eq!(kinds(""), vec![TokenKind::End]);
        assert_eq!(kinds("   \n\n  \n"), vec![TokenKind::End]);
    }

    #[test]
    fn words_keep_the_capitalization_they_were_typed_with() {
        // The parser compares case-insensitively; the source is kept as
        // written so error messages quote what the author actually wrote.
        assert_eq!(kinds("Say"), vec![word("Say"), TokenKind::Newline, TokenKind::End]);
        let token = &tokenize("END").unwrap()[0];
        assert!(token.is_word("end"));
        assert!(token.is_word("End"));
        assert_eq!(token.word().as_deref(), Some("end"));
    }

    #[test]
    fn there_are_no_reserved_words() {
        // A script should be able to call a variable whatever makes sense.
        for name in ["end", "put", "count", "name", "if", "repeat"] {
            let tokens = tokenize(&format!("put 1 into {name}")).unwrap();
            assert!(tokens.iter().any(|t| t.is_word(name)), "{name} was swallowed");
        }
    }

    #[test]
    fn a_statement_ends_at_the_end_of_a_line() {
        assert_eq!(shape("say hello\nsay again"), "say hello / say again / .");
    }

    #[test]
    fn blank_lines_and_spacing_are_for_the_reader() {
        // Several line endings in a row end one statement, not several.
        assert_eq!(shape("say a\n\n\n  \nsay b"), "say a / say b / .");
    }

    #[test]
    fn a_final_statement_needs_no_trailing_newline() {
        assert_eq!(shape("say hello"), "say hello / .");
        assert_eq!(shape("say hello\n"), "say hello / .");
    }

    #[test]
    fn a_line_can_be_continued_with_a_backslash() {
        assert_eq!(
            shape("say hello \\\n  and goodbye"),
            "say hello and goodbye / ."
        );
        // A backslash with anything after it is not a continuation, and says so.
        let err = tokenize("say a \\ b").unwrap_err();
        assert!(err.message.contains("last thing on its line"), "{err}");
    }

    #[test]
    fn comments_run_to_the_end_of_the_line() {
        assert_eq!(shape("say hello -- a greeting\nsay again"), "say hello / say again / .");
        assert_eq!(shape("-- nothing but a comment"), ".");
        // A comment on its own line does not end a statement by itself.
        assert_eq!(shape("say a\n-- why\nsay b"), "say a / say b / .");
    }

    #[test]
    fn subtraction_is_not_mistaken_for_a_comment() {
        assert_eq!(shape("put 5 - 3 into x"), "put 5 - 3 into x / .");
        assert_eq!(shape("put 5--3 into x"), "put 5 / .");
    }

    #[test]
    fn quoted_text_is_one_token() {
        assert_eq!(
            kinds(r#"say "hello there""#),
            vec![
                word("say"),
                TokenKind::Text("hello there".into()),
                TokenKind::Newline,
                TokenKind::End
            ]
        );
    }

    #[test]
    fn a_comment_inside_a_quotation_is_just_text() {
        assert_eq!(
            kinds(r#"say "-- not a comment""#),
            vec![
                word("say"),
                TokenKind::Text("-- not a comment".into()),
                TokenKind::Newline,
                TokenKind::End
            ]
        );
    }

    #[test]
    fn escapes_inside_quotations_are_resolved() {
        assert_eq!(
            kinds(r#""a \"quote\" and a \\ and a \n""#)[0],
            TokenKind::Text("a \"quote\" and a \\ and a \n".into())
        );
    }

    #[test]
    fn an_unknown_escape_keeps_both_characters() {
        // So a path like "C:\Users" does not silently lose its slashes.
        assert_eq!(
            kinds(r#""C:\Users""#)[0],
            TokenKind::Text(r"C:\Users".into())
        );
    }

    #[test]
    fn a_quotation_must_be_closed_on_its_own_line() {
        // One missing quote should spoil one line, not everything after it.
        let err = tokenize("say \"hello\nsay goodbye").unwrap_err();
        assert!(err.message.contains("never closed"), "{err}");
        assert_eq!(err.line, 1);

        let err = tokenize("say \"hello").unwrap_err();
        assert!(err.message.contains("never closed"), "{err}");
    }

    #[test]
    fn numbers_are_read_whole_and_fractional() {
        assert_eq!(kinds("42")[0], TokenKind::Number(42.0));
        assert_eq!(kinds("3.5")[0], TokenKind::Number(3.5));
        assert_eq!(kinds("0.25")[0], TokenKind::Number(0.25));
    }

    #[test]
    fn a_full_stop_is_punctuation_not_part_of_what_it_follows() {
        // "wait 2." ends a sentence; it is not a broken number.
        assert_eq!(
            kinds("wait 2."),
            vec![
                word("wait"),
                TokenKind::Number(2.0),
                TokenKind::Op("."),
                TokenKind::Newline,
                TokenKind::End
            ]
        );
        // And GOMTalk says `the name of the actor`, never `actor.name`, so a
        // full stop never joins itself to a word either.
        assert_eq!(
            kinds("the name."),
            vec![
                word("the"),
                word("name"),
                TokenKind::Op("."),
                TokenKind::Newline,
                TokenKind::End
            ]
        );
    }

    #[test]
    fn object_numbers_are_read_as_such() {
        assert_eq!(kinds("#7")[0], TokenKind::Dbref(7));
        assert_eq!(kinds("#-1")[0], TokenKind::Dbref(-1));
        assert_eq!(kinds("look at #12")[2], TokenKind::Dbref(12));
    }

    #[test]
    fn operators_are_read_longest_first() {
        // Or `&&` would be read as two separate concatenations.
        assert_eq!(kinds("a && b")[1], TokenKind::Op("&&"));
        assert_eq!(kinds("a & b")[1], TokenKind::Op("&"));
        assert_eq!(kinds("a <= b")[1], TokenKind::Op("<="));
        assert_eq!(kinds("a < b")[1], TokenKind::Op("<"));
        assert_eq!(kinds("a <> b")[1], TokenKind::Op("<>"));
    }

    #[test]
    fn every_operator_is_recognized() {
        for op in OPERATORS {
            let tokens = kinds(&format!("a {op} b"));
            assert_eq!(tokens[1], TokenKind::Op(op), "{op} was not read");
        }
    }

    #[test]
    fn something_unreadable_says_where_it_is() {
        let err = tokenize("say a\nsay §").unwrap_err();
        assert!(err.message.contains("do not know what to do"), "{err}");
        assert_eq!(err.line, 2, "{err}");
        assert!(err.to_string().contains("line 2"), "{err}");
    }

    #[test]
    fn positions_are_counted_the_way_an_editor_shows_them() {
        let tokens = tokenize("say\n  hello").unwrap();
        assert_eq!((tokens[0].line, tokens[0].column), (1, 1));
        let hello = tokens.iter().find(|t| t.is_word("hello")).unwrap();
        assert_eq!((hello.line, hello.column), (2, 3));
    }

    // ---- The samples from the design ----

    #[test]
    fn the_arrival_handler_from_the_design_reads() {
        let source = r#"
on arrive
  wait 2 seconds
  say "Welcome," && the name of the actor
end arrive
"#;
        assert_eq!(
            shape(source),
            r#"on arrive / wait 2 seconds / say "Welcome," && the name of the actor / end arrive / ."#
        );
    }

    #[test]
    fn the_double_click_handler_from_the_design_reads() {
        let source = r#"
on double_click
  if the owner of me is the actor then
    tell the actor "You own this."
  else
    tell the actor "That is not yours."
  end if
end double_click
"#;
        let tokens = tokenize(source).unwrap();
        assert!(tokens.iter().any(|t| t.is_word("double_click")));
        assert!(tokens.iter().any(|t| t.is_word("else")));
        assert_eq!(
            tokens
                .iter()
                .filter(|t| matches!(t.kind, TokenKind::Text(_)))
                .count(),
            2
        );
    }

    #[test]
    fn the_function_from_the_design_reads() {
        let source = r#"
function toll amount
  if the wealth of the actor < amount then return "no"
  return "yes"
end toll
"#;
        assert_eq!(
            shape(source),
            r#"function toll amount / if the wealth of the actor < amount then return "no" / return "yes" / end toll / ."#
        );
    }

    #[test]
    fn the_loop_from_the_design_reads() {
        let source = r#"
repeat with i = 1 to 5
  put i into count
  if count > 3 then exit repeat
end repeat
"#;
        assert_eq!(
            shape(source),
            "repeat with i = 1 to 5 / put i into count / if count > 3 then exit repeat / end repeat / ."
        );
    }

    #[test]
    fn the_network_call_from_the_design_reads() {
        assert_eq!(
            shape(r#"get http "https://example.com/api""#),
            r#"get http "https://example.com/api" / ."#
        );
    }

    #[test]
    fn tokenizing_is_stable() {
        // The same source must always give the same tokens, because step 6.2
        // compares parse trees against golden files.
        let source = "on arrive\n  say \"hello\" && the name of the actor\nend arrive";
        assert_eq!(tokenize(source).unwrap(), tokenize(source).unwrap());
    }
}
