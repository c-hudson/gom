//! Reading GOMTalk into a shape the compiler can walk.
//!
//! The grammar is deliberately shallow. A statement is a verb and its
//! arguments unless it begins with one of a handful of words the language
//! reserves for structure — `put`, `get`, `set`, `if`, `repeat`, `exit`,
//! `return`, `on`, `function`, `end`. Everything else is a command, and what
//! commands exist is a question for the VM rather than the grammar.
//!
//! That is what lets a world add verbs without touching the parser, and what
//! keeps errors about spelling rather than syntax.

use super::ast::*;
use super::lexer::{LexError, Token, TokenKind, tokenize};

/// Why a script could not be read.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub line: u32,
    pub column: u32,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (line {}, column {})", self.message, self.line, self.column)
    }
}

impl std::error::Error for ParseError {}

impl From<LexError> for ParseError {
    fn from(e: LexError) -> Self {
        ParseError {
            message: e.message,
            line: e.line,
            column: e.column,
        }
    }
}

/// Words that begin a statement of their own. Everything else is a verb.
const STRUCTURE: &[&str] = &[
    "put", "get", "set", "if", "repeat", "exit", "return", "on", "function", "end", "else",
    "then",
];

/// Read a script.
pub fn parse(source: &str) -> Result<Script, ParseError> {
    let tokens = tokenize(source)?;
    Parser { tokens, at: 0 }.script()
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

type PResult<T> = Result<T, ParseError>;

impl Parser {
    fn peek(&self) -> &Token {
        // The lexer always ends with `End`, so there is always a token here.
        &self.tokens[self.at.min(self.tokens.len() - 1)]
    }

    fn peek_at(&self, ahead: usize) -> &Token {
        &self.tokens[(self.at + ahead).min(self.tokens.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let token = self.peek().clone();
        if self.at < self.tokens.len() - 1 {
            self.at += 1;
        }
        token
    }

    fn at_end(&self) -> bool {
        matches!(self.peek().kind, TokenKind::End)
    }

    fn error<T>(&self, message: impl Into<String>) -> PResult<T> {
        let token = self.peek();
        Err(ParseError {
            message: message.into(),
            line: token.line,
            column: token.column,
        })
    }

    /// Take a word if it is the one expected.
    fn eat_word(&mut self, word: &str) -> bool {
        if self.peek().is_word(word) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.peek().is_op(op) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_word(&mut self, word: &str, within: &str) -> PResult<()> {
        if self.eat_word(word) {
            return Ok(());
        }
        self.error(format!(
            "I expected \"{word}\" here, in {within}, but found \"{}\"",
            self.peek().kind
        ))
    }

    /// Skip end-of-statement markers.
    fn skip_newlines(&mut self) {
        while matches!(self.peek().kind, TokenKind::Newline) {
            self.bump();
        }
    }

    /// Require the end of a statement, ignoring a trailing full stop.
    fn end_statement(&mut self) -> PResult<()> {
        // A person writing English will sometimes end a line with a full stop,
        // and refusing that would be pedantry rather than help.
        self.eat_op(".");
        match self.peek().kind {
            TokenKind::Newline | TokenKind::End => {
                self.skip_newlines();
                Ok(())
            }
            _ => self.error(format!(
                "I did not expect \"{}\" at the end of this line",
                self.peek().kind
            )),
        }
    }

    // ---- The whole script --------------------------------------------------

    fn script(mut self) -> PResult<Script> {
        let mut handlers = Vec::new();
        let mut loose: Vec<Statement> = Vec::new();
        let mut loose_line = 1;

        self.skip_newlines();
        while !self.at_end() {
            if self.peek().is_word("on") || self.peek().is_word("function") {
                handlers.push(self.handler()?);
            } else {
                // Statements written outside any handler still have to live
                // somewhere: they become a nameless one, which is what a
                // one-off evaluation runs.
                if loose.is_empty() {
                    loose_line = self.peek().line;
                }
                loose.push(self.statement()?);
            }
            self.skip_newlines();
        }

        if !loose.is_empty() {
            handlers.push(Handler {
                kind: HandlerKind::On,
                name: String::new(),
                params: Vec::new(),
                body: loose,
                line: loose_line,
            });
        }
        Ok(Script { handlers })
    }

    fn handler(&mut self) -> PResult<Handler> {
        let line = self.peek().line;
        let kind = if self.eat_word("on") {
            HandlerKind::On
        } else {
            self.expect_word("function", "a handler")?;
            HandlerKind::Function
        };

        let name = match self.peek().word() {
            Some(name) => {
                self.bump();
                name
            }
            None => return self.error(format!("{kind} needs a name")),
        };

        // Parameters are bare words up to the end of the line, with commas
        // optional, so `function toll amount` and `function toll(amount)` and
        // `function toll amount, tip` all read.
        let mut params = Vec::new();
        self.eat_op("(");
        while let Some(param) = self.peek().word() {
            if STRUCTURE.contains(&param.as_str()) {
                break;
            }
            self.bump();
            params.push(param);
            self.eat_op(",");
        }
        self.eat_op(")");
        self.end_statement()?;

        let body = self.block(&["end"], &name, kind)?;
        self.expect_word("end", &format!("{kind} {name}"))?;
        // `end arrive` and a bare `end` both close it; naming it is a courtesy
        // to the reader, not a requirement.
        if self.peek().is_word(&name) {
            self.bump();
        }
        self.end_statement()?;

        Ok(Handler {
            kind,
            name,
            params,
            body,
            line,
        })
    }

    /// Statements up to one of `stoppers`, which is left unconsumed.
    fn block(
        &mut self,
        stoppers: &[&str],
        within: &str,
        kind: HandlerKind,
    ) -> PResult<Vec<Statement>> {
        let mut body = Vec::new();
        self.skip_newlines();
        loop {
            if self.at_end() {
                return self.error(format!(
                    "this {kind} {within} is never closed — I expected \"{}\"",
                    stoppers[0]
                ));
            }
            if stoppers.iter().any(|s| self.peek().is_word(s)) {
                return Ok(body);
            }
            body.push(self.statement()?);
            self.skip_newlines();
        }
    }

    // ---- Statements --------------------------------------------------------

    fn statement(&mut self) -> PResult<Statement> {
        let line = self.peek().line;
        let kind = self.statement_body()?;
        self.end_statement()?;
        Ok(Statement { line, kind })
    }

    /// A statement without its terminator, so `if … then …` can hold one.
    fn statement_body(&mut self) -> PResult<Stmt> {
        match self.peek().word().as_deref() {
            Some("put") => self.put(),
            Some("get") => self.get(),
            Some("set") => self.set(),
            Some("if") => self.if_statement(),
            Some("repeat") => self.repeat(),
            Some("exit") => self.exit(),
            Some("return") => {
                self.bump();
                if matches!(self.peek().kind, TokenKind::Newline | TokenKind::End)
                    || self.peek().is_op(".")
                {
                    Ok(Stmt::Return(None))
                } else {
                    Ok(Stmt::Return(Some(self.expression()?)))
                }
            }
            Some(word) if STRUCTURE.contains(&word) => {
                self.error(format!("\"{word}\" does not begin a statement here"))
            }
            Some(_) => self.command(),
            None => self.error(format!(
                "a statement begins with a word, but this line begins with \"{}\"",
                self.peek().kind
            )),
        }
    }

    /// `get the name of me`, or `get http "https://example.com"`.
    ///
    /// Told apart by how many arguments there are: one is a value, and more
    /// than one is a verb with arguments after it.
    fn get(&mut self) -> PResult<Stmt> {
        self.bump();
        let args = self.arguments()?;
        match args.len() {
            0 => self.error("get what? I expected something to fetch"),
            1 => Ok(Stmt::Get(Fetch::Value(
                args.into_iter().next().expect("checked"),
            ))),
            _ => {
                let mut args = args.into_iter();
                match args.next() {
                    Some(Expr::Name(verb)) => Ok(Stmt::Get(Fetch::From {
                        verb,
                        args: args.collect(),
                    })),
                    _ => self.error("get takes one value, or a verb and its arguments"),
                }
            }
        }
    }

    /// Arguments up to the end of a statement.
    ///
    /// Two expressions side by side are two arguments; commas are allowed but
    /// never required, which is what lets `tell the actor "hi"` read.
    fn arguments(&mut self) -> PResult<Vec<Expr>> {
        let mut args = Vec::new();
        while !matches!(self.peek().kind, TokenKind::Newline | TokenKind::End)
            && !self.peek().is_op(".")
        {
            args.push(self.expression()?);
            self.eat_op(",");
        }
        Ok(args)
    }

    /// Close a block: `end`, and optionally the word that names it.
    ///
    /// Refusing some *other* word is the point — `end arrive` must not quietly
    /// close an `if`, or an unclosed block would be reported far from where it
    /// actually went wrong.
    fn end_block(&mut self, word: &str) -> PResult<()> {
        self.expect_word("end", &format!("a {word}"))?;
        if self.peek().is_word(word) {
            self.bump();
            return Ok(());
        }
        match self.peek().word() {
            Some(other) => self.error(format!(
                "I expected \"end {word}\" here, but found \"end {other}\" — \
                 is this {word} missing its end?"
            )),
            None => Ok(()),
        }
    }

    fn put(&mut self) -> PResult<Stmt> {
        self.bump();
        let value = self.expression()?;
        self.expect_word("into", "a put")?;

        // `put 5 into count` names a variable; `put "mossy" into the desc of
        // me` names a property. Told apart by what follows the name, which is
        // the same way `the name of X` is recognized in an expression.
        let had_the = self.peek().is_word("the");
        if had_the {
            self.bump();
        }
        let Some(name) = self.peek().word() else {
            return self.error("put … into what? I expected a name here");
        };
        self.bump();

        if self.eat_word("of") {
            let of = self.word_or_primary()?;
            return Ok(Stmt::Put {
                value,
                into: Target::Property { name, of },
            });
        }
        if had_the {
            // `put 1 into the count` reads as a variable called count, since
            // `the` is decoration everywhere else too.
            return Ok(Stmt::Put {
                value,
                into: Target::Variable(name),
            });
        }
        Ok(Stmt::Put {
            value,
            into: Target::Variable(name),
        })
    }

    fn set(&mut self) -> PResult<Stmt> {
        self.bump();
        self.eat_word("the");
        let property = match self.peek().word() {
            Some(name) => {
                self.bump();
                name
            }
            None => return self.error("set what? I expected the name of a property"),
        };
        self.expect_word("of", "a set")?;
        let of = self.expression()?;
        self.expect_word("to", "a set")?;
        let to = self.expression()?;
        Ok(Stmt::Set { property, of, to })
    }

    fn if_statement(&mut self) -> PResult<Stmt> {
        self.bump();
        let condition = self.expression()?;
        self.expect_word("then", "an if")?;

        // `if … then <statement>` on one line, which needs no `end if`.
        if !matches!(self.peek().kind, TokenKind::Newline | TokenKind::End) {
            let line = self.peek().line;
            let kind = self.statement_body()?;
            let then_body = vec![Statement { line, kind }];
            return Ok(Stmt::If {
                condition,
                then_body,
                else_body: Vec::new(),
            });
        }

        self.skip_newlines();
        let then_body = self.block(&["else", "end"], "if", HandlerKind::On)?;
        let mut else_body = Vec::new();
        if self.eat_word("else") {
            // `else if …` reads as an if nested inside the else, which is what
            // it means, and needs only one `end if` at the bottom.
            if self.peek().is_word("if") {
                let line = self.peek().line;
                let kind = self.if_statement()?;
                else_body = vec![Statement { line, kind }];
                return Ok(Stmt::If {
                    condition,
                    then_body,
                    else_body,
                });
            }
            self.end_statement()?;
            else_body = self.block(&["end"], "if", HandlerKind::On)?;
        }
        self.end_block("if")?;
        Ok(Stmt::If {
            condition,
            then_body,
            else_body,
        })
    }

    fn repeat(&mut self) -> PResult<Stmt> {
        self.bump();
        let kind = if self.eat_word("while") {
            RepeatKind::While(self.expression()?)
        } else if self.eat_word("until") {
            RepeatKind::Until(self.expression()?)
        } else if self.eat_word("with") {
            let name = match self.peek().word() {
                Some(name) => {
                    self.bump();
                    name
                }
                None => return self.error("repeat with what? I expected a name"),
            };
            if !self.eat_op("=") {
                self.expect_word("from", "a repeat")?;
            }
            let from = self.expression()?;
            self.expect_word("to", "a repeat")?;
            let to = self.expression()?;
            RepeatKind::With { name, from, to }
        } else if matches!(self.peek().kind, TokenKind::Newline | TokenKind::End) {
            RepeatKind::Forever
        } else {
            self.eat_word("for");
            let times = self.expression()?;
            // `repeat 5 times`, where the word is there for the reader.
            self.eat_word("times");
            self.eat_word("time");
            RepeatKind::Times(times)
        };

        self.end_statement()?;
        let body = self.block(&["end"], "repeat", HandlerKind::On)?;
        self.end_block("repeat")?;
        Ok(Stmt::Repeat { kind, body })
    }

    fn exit(&mut self) -> PResult<Stmt> {
        self.bump();
        if self.eat_word("repeat") {
            return Ok(Stmt::ExitRepeat);
        }
        match self.peek().word() {
            Some(name) => {
                self.bump();
                Ok(Stmt::ExitHandler(name))
            }
            // A bare `exit` leaves whatever it is in, which is the reading a
            // person expects even though HyperTalk asks for a name.
            None => Ok(Stmt::ExitHandler(String::new())),
        }
    }

    /// A verb and its arguments.
    fn command(&mut self) -> PResult<Stmt> {
        let verb = self
            .peek()
            .word()
            .expect("only called when the next token is a word");
        self.bump();

        let args = self.arguments()?;
        Ok(Stmt::Do { verb, args })
    }

    // ---- Expressions -------------------------------------------------------

    fn expression(&mut self) -> PResult<Expr> {
        self.or_expression()
    }

    fn or_expression(&mut self) -> PResult<Expr> {
        let mut left = self.and_expression()?;
        while self.peek().is_word("or") {
            self.bump();
            let right = self.and_expression()?;
            left = binary(BinOp::Or, left, right);
        }
        Ok(left)
    }

    fn and_expression(&mut self) -> PResult<Expr> {
        let mut left = self.not_expression()?;
        while self.peek().is_word("and") {
            self.bump();
            let right = self.not_expression()?;
            left = binary(BinOp::And, left, right);
        }
        Ok(left)
    }

    /// `not` binds looser than comparison, because `not a is b` plainly means
    /// "it is not the case that a is b" and not "(not a) is b".
    fn not_expression(&mut self) -> PResult<Expr> {
        if self.peek().is_word("not") {
            self.bump();
            let operand = self.not_expression()?;
            return Ok(Expr::Unary {
                op: UnOp::Not,
                operand: Box::new(operand),
            });
        }
        self.comparison()
    }

    fn comparison(&mut self) -> PResult<Expr> {
        let mut left = self.join()?;
        loop {
            let op = if self.peek().is_word("is") {
                self.bump();
                // `is not` is one operator, spelled as two words.
                if self.eat_word("not") {
                    BinOp::IsNot
                } else {
                    BinOp::Is
                }
            } else if self.peek().is_word("contains") {
                self.bump();
                BinOp::Contains
            } else if self.eat_op("=") {
                BinOp::Is
            } else if self.eat_op("<>") || self.eat_op("!=") {
                BinOp::IsNot
            } else if self.eat_op("<=") {
                BinOp::AtMost
            } else if self.eat_op(">=") {
                BinOp::AtLeast
            } else if self.eat_op("<") {
                BinOp::Less
            } else if self.eat_op(">") {
                BinOp::Greater
            } else {
                return Ok(left);
            };
            let right = self.join()?;
            left = binary(op, left, right);
        }
    }

    fn join(&mut self) -> PResult<Expr> {
        let mut left = self.additive()?;
        loop {
            let op = if self.eat_op("&&") {
                BinOp::JoinWithSpace
            } else if self.eat_op("&") {
                BinOp::Join
            } else {
                return Ok(left);
            };
            let right = self.additive()?;
            left = binary(op, left, right);
        }
    }

    fn additive(&mut self) -> PResult<Expr> {
        let mut left = self.multiplicative()?;
        loop {
            let op = if self.eat_op("+") {
                BinOp::Add
            } else if self.eat_op("-") {
                BinOp::Subtract
            } else {
                return Ok(left);
            };
            let right = self.multiplicative()?;
            left = binary(op, left, right);
        }
    }

    fn multiplicative(&mut self) -> PResult<Expr> {
        let mut left = self.unary()?;
        loop {
            let op = if self.eat_op("*") {
                BinOp::Multiply
            } else if self.eat_op("/") {
                BinOp::Divide
            } else {
                return Ok(left);
            };
            let right = self.unary()?;
            left = binary(op, left, right);
        }
    }

    fn unary(&mut self) -> PResult<Expr> {
        if self.eat_op("-") {
            let operand = self.unary()?;
            return Ok(Expr::Unary {
                op: UnOp::Negate,
                operand: Box::new(operand),
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> PResult<Expr> {
        let token = self.peek().clone();
        match token.kind {
            TokenKind::Number(n) => {
                self.bump();
                Ok(Expr::Number(n))
            }
            TokenKind::Text(ref t) => {
                self.bump();
                Ok(Expr::Text(t.clone()))
            }
            TokenKind::Dbref(d) => {
                self.bump();
                Ok(Expr::Dbref(d))
            }
            TokenKind::Op("(") => {
                self.bump();
                let inner = self.expression()?;
                if !self.eat_op(")") {
                    return self.error("this bracket is never closed");
                }
                Ok(inner)
            }
            TokenKind::Word(_) => self.word_expression(),
            _ => self.error(format!(
                "I expected something here, but found \"{}\"",
                token.kind
            )),
        }
    }

    /// A word, which may be an article, a property, a call, or a plain name.
    fn word_expression(&mut self) -> PResult<Expr> {
        // `the` is decoration: `the actor` and `actor` are the same thing, and
        // `the name of me` is a property.
        if self.peek().is_word("the") {
            self.bump();
        }

        let name = match self.peek().word() {
            Some(name) => name,
            None => {
                return self.error(format!(
                    "I expected a name here, but found \"{}\"",
                    self.peek().kind
                ));
            }
        };
        self.bump();

        // `greeting(who)`, with the bracket touching the name.
        if self.peek().is_op("(") {
            self.bump();
            let mut args = Vec::new();
            if !self.eat_op(")") {
                loop {
                    args.push(self.expression()?);
                    if self.eat_op(",") {
                        continue;
                    }
                    if self.eat_op(")") {
                        break;
                    }
                    return self.error("I expected a comma or a closing bracket here");
                }
            }
            return Ok(Expr::Call { name, args });
        }

        // `the name of the actor`. Chained, so `the owner of the location of
        // me` reads right to left as it should.
        if self.peek().is_word("of") {
            self.bump();
            let of = self.word_or_primary()?;
            return Ok(Expr::Property {
                name,
                of: Box::new(of),
            });
        }

        Ok(Expr::Name(name))
    }

    /// The right-hand side of `of`, which binds tighter than any operator.
    fn word_or_primary(&mut self) -> PResult<Expr> {
        match self.peek().kind {
            TokenKind::Word(_) => self.word_expression(),
            _ => self.primary(),
        }
    }
}

fn binary(op: BinOp, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

/// Render a script back to a single line, for tests and for `@list`.
///
/// Not a pretty-printer: a compact, unambiguous shape, so a test can assert
/// what was understood rather than what was typed.
pub fn render(script: &Script) -> String {
    script
        .handlers
        .iter()
        .map(render_handler)
        .collect::<Vec<_>>()
        .join(" ")
}

fn render_handler(h: &Handler) -> String {
    let params = if h.params.is_empty() {
        String::new()
    } else {
        format!("({})", h.params.join(","))
    };
    format!(
        "{} {}{}[{}]",
        h.kind,
        h.name,
        params,
        render_body(&h.body)
    )
}

fn render_body(body: &[Statement]) -> String {
    body.iter()
        .map(|s| render_stmt(&s.kind))
        .collect::<Vec<_>>()
        .join("; ")
}

fn render_stmt(s: &Stmt) -> String {
    match s {
        Stmt::Put { value, into } => match into {
            Target::Variable(name) => format!("put {} into {name}", render_expr(value)),
            Target::Property { name, of } => format!(
                "put {} into {name} of {}",
                render_expr(value),
                render_expr(of)
            ),
        },
        Stmt::Get(Fetch::Value(e)) => format!("get {}", render_expr(e)),
        Stmt::Get(Fetch::From { verb, args }) => format!(
            "get {verb} {}",
            args.iter().map(render_expr).collect::<Vec<_>>().join(", ")
        ),
        Stmt::Set { property, of, to } => format!(
            "set {property} of {} to {}",
            render_expr(of),
            render_expr(to)
        ),
        Stmt::Do { verb, args } => {
            let args: Vec<String> = args.iter().map(render_expr).collect();
            if args.is_empty() {
                verb.clone()
            } else {
                format!("{verb} {}", args.join(", "))
            }
        }
        Stmt::If {
            condition,
            then_body,
            else_body,
        } => {
            let mut out = format!("if {} [{}]", render_expr(condition), render_body(then_body));
            if !else_body.is_empty() {
                out.push_str(&format!(" else [{}]", render_body(else_body)));
            }
            out
        }
        Stmt::Repeat { kind, body } => {
            let head = match kind {
                RepeatKind::Forever => "repeat".to_string(),
                RepeatKind::Times(e) => format!("repeat {} times", render_expr(e)),
                RepeatKind::While(e) => format!("repeat while {}", render_expr(e)),
                RepeatKind::Until(e) => format!("repeat until {}", render_expr(e)),
                RepeatKind::With { name, from, to } => format!(
                    "repeat with {name} = {} to {}",
                    render_expr(from),
                    render_expr(to)
                ),
            };
            format!("{head} [{}]", render_body(body))
        }
        Stmt::ExitRepeat => "exit repeat".to_string(),
        Stmt::ExitHandler(name) if name.is_empty() => "exit".to_string(),
        Stmt::ExitHandler(name) => format!("exit {name}"),
        Stmt::Return(None) => "return".to_string(),
        Stmt::Return(Some(e)) => format!("return {}", render_expr(e)),
    }
}

fn render_expr(e: &Expr) -> String {
    match e {
        Expr::Number(n) => {
            if n.fract() == 0.0 {
                format!("{}", *n as i64)
            } else {
                format!("{n}")
            }
        }
        Expr::Text(t) => format!("\"{t}\""),
        Expr::Dbref(d) => format!("#{d}"),
        Expr::Name(n) => n.clone(),
        Expr::Property { name, of } => format!("{name}-of-{}", render_expr(of)),
        Expr::Call { name, args } => format!(
            "{name}({})",
            args.iter().map(render_expr).collect::<Vec<_>>().join(",")
        ),
        Expr::Binary { op, left, right } => {
            format!("({} {} {})", render_expr(left), op.name(), render_expr(right))
        }
        Expr::Unary { op, operand } => match op {
            UnOp::Negate => format!("(-{})", render_expr(operand)),
            UnOp::Not => format!("(not {})", render_expr(operand)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(source: &str) -> String {
        render(&parse(source).expect("should parse"))
    }

    fn body(source: &str) -> String {
        // The statements of a script written outside any handler.
        let script = parse(source).expect("should parse");
        render_body(&script.handlers[0].body)
    }

    fn error(source: &str) -> String {
        parse(source).unwrap_err().to_string()
    }

    // ---- Expressions ----

    #[test]
    fn arithmetic_binds_the_usual_way() {
        assert_eq!(body("put 1 + 2 * 3 into x"), "put (1 + (2 * 3)) into x");
        assert_eq!(body("put (1 + 2) * 3 into x"), "put ((1 + 2) * 3) into x");
        assert_eq!(body("put 8 / 2 - 1 into x"), "put ((8 / 2) - 1) into x");
    }

    #[test]
    fn joining_binds_looser_than_arithmetic() {
        // So `"total: " & 1 + 2` joins the sum, not the "1".
        assert_eq!(
            body(r#"put "total: " & 1 + 2 into x"#),
            r#"put ("total: " & (1 + 2)) into x"#
        );
    }

    #[test]
    fn comparison_binds_looser_than_joining() {
        assert_eq!(
            body(r#"if "a" & "b" is "ab" then say "yes""#),
            r#"if (("a" & "b") is "ab") [say "yes"]"#
        );
    }

    #[test]
    fn and_and_or_bind_loosest_of_all() {
        assert_eq!(
            body("if a is 1 and b is 2 then say \"yes\""),
            "if ((a is 1) and (b is 2)) [say \"yes\"]"
        );
        assert_eq!(
            body("if a or b and c then say \"yes\""),
            "if (a or (b and c)) [say \"yes\"]"
        );
    }

    #[test]
    fn is_not_is_one_operator_spelled_as_two_words() {
        assert_eq!(body("if a is not b then say \"x\""), "if (a is not b) [say \"x\"]");
        assert_eq!(body("if a is b then say \"x\""), "if (a is b) [say \"x\"]");
    }

    #[test]
    fn every_comparison_spelling_is_understood() {
        for (written, meant) in [
            ("a = b", "(a is b)"),
            ("a <> b", "(a is not b)"),
            ("a != b", "(a is not b)"),
            ("a < b", "(a < b)"),
            ("a > b", "(a > b)"),
            ("a <= b", "(a <= b)"),
            ("a >= b", "(a >= b)"),
            ("a contains b", "(a contains b)"),
        ] {
            assert_eq!(
                body(&format!("if {written} then say \"x\"")),
                format!("if {meant} [say \"x\"]"),
                "{written}"
            );
        }
    }

    #[test]
    fn the_is_decoration_and_can_be_left_out() {
        assert_eq!(body("say the actor"), body("say actor"));
        assert_eq!(body("say the name of the actor"), body("say name of actor"));
    }

    #[test]
    fn properties_chain_from_the_inside_out() {
        assert_eq!(
            body("say the owner of the location of me"),
            "say owner-of-location-of-me"
        );
    }

    #[test]
    fn a_property_of_a_bracketed_expression_reads() {
        assert_eq!(body("say the name of (me)"), "say name-of-me");
    }

    #[test]
    fn functions_are_called_with_brackets() {
        assert_eq!(body("say greeting(who)"), "say greeting(who)");
        assert_eq!(body("say greeting()"), "say greeting()");
        assert_eq!(body("say toll(1, 2)"), "say toll(1,2)");
    }

    #[test]
    fn negation_and_not_are_understood() {
        assert_eq!(body("put -1 into x"), "put (-1) into x");
        assert_eq!(body("if not a then say \"x\""), "if (not a) [say \"x\"]");
    }

    #[test]
    fn object_numbers_and_text_are_values() {
        assert_eq!(body("say #7"), "say #7");
        assert_eq!(body(r#"say "hello""#), r#"say "hello""#);
        assert_eq!(body("say 3.5"), "say 3.5");
    }

    // ---- Statements ----

    #[test]
    fn a_bare_verb_is_a_command() {
        assert_eq!(body("look"), "look");
        assert_eq!(body(r#"say "hello""#), r#"say "hello""#);
    }

    #[test]
    fn two_expressions_side_by_side_are_two_arguments() {
        // What lets `tell the actor "hi"` read without a comma.
        assert_eq!(body(r#"tell the actor "hi""#), r#"tell actor, "hi""#);
        assert_eq!(body(r#"tell the actor, "hi""#), r#"tell actor, "hi""#);
    }

    #[test]
    fn put_can_write_a_property_as_well_as_a_variable() {
        assert_eq!(body("put 5 into count"), "put 5 into count");
        assert_eq!(body("put 5 into the count"), "put 5 into count");
        assert_eq!(
            body(r#"put "mossy" into the desc of me"#),
            r#"put "mossy" into desc of me"#
        );
        // Which is another way of saying the same thing as `set`.
        assert_eq!(
            body(r#"put "mossy" into desc of me"#),
            body(r#"put "mossy" into the desc of me"#)
        );
    }

    #[test]
    fn put_and_get_and_set_are_understood() {
        assert_eq!(body("put 5 into count"), "put 5 into count");
        assert_eq!(body("get the name of me"), "get name-of-me");
        assert_eq!(
            body(r#"set the name of me to "Lamp""#),
            r#"set name of me to "Lamp""#
        );
    }

    #[test]
    fn a_one_line_if_needs_no_end() {
        assert_eq!(
            body(r#"if a is 1 then say "yes""#),
            r#"if (a is 1) [say "yes"]"#
        );
    }

    #[test]
    fn a_block_if_runs_to_its_end() {
        assert_eq!(
            body("if a is 1 then\n  say \"yes\"\n  say \"still\"\nend if"),
            "if (a is 1) [say \"yes\"; say \"still\"]"
        );
    }

    #[test]
    fn else_is_understood() {
        assert_eq!(
            body("if a then\n  say \"yes\"\nelse\n  say \"no\"\nend if"),
            "if a [say \"yes\"] else [say \"no\"]"
        );
    }

    #[test]
    fn else_if_needs_only_one_end() {
        // It reads as an if inside the else, which is what it means.
        assert_eq!(
            body("if a then\n  say \"a\"\nelse if b then\n  say \"b\"\nelse\n  say \"c\"\nend if"),
            "if a [say \"a\"] else [if b [say \"b\"] else [say \"c\"]]"
        );
    }

    #[test]
    fn every_shape_of_repeat_is_understood() {
        assert_eq!(body("repeat\n  say \"x\"\nend repeat"), "repeat [say \"x\"]");
        assert_eq!(
            body("repeat 5 times\n  say \"x\"\nend repeat"),
            "repeat 5 times [say \"x\"]"
        );
        assert_eq!(
            body("repeat while a\n  say \"x\"\nend repeat"),
            "repeat while a [say \"x\"]"
        );
        assert_eq!(
            body("repeat until a\n  say \"x\"\nend repeat"),
            "repeat until a [say \"x\"]"
        );
        assert_eq!(
            body("repeat with i = 1 to 5\n  say i\nend repeat"),
            "repeat with i = 1 to 5 [say i]"
        );
        // `from` reads as well as `=`.
        assert_eq!(
            body("repeat with i from 1 to 5\n  say i\nend repeat"),
            "repeat with i = 1 to 5 [say i]"
        );
    }

    #[test]
    fn exit_and_return_are_understood() {
        assert_eq!(
            body("repeat\n  exit repeat\nend repeat"),
            "repeat [exit repeat]"
        );
        assert_eq!(body("exit arrive"), "exit arrive");
        assert_eq!(body("exit"), "exit");
        assert_eq!(body("return"), "return");
        assert_eq!(body(r#"return "no""#), r#"return "no""#);
    }

    #[test]
    fn a_trailing_full_stop_is_forgiven() {
        // A person writing English will sometimes end a line with one.
        assert_eq!(body(r#"say "hello"."#), r#"say "hello""#);
        assert_eq!(body("wait 2."), "wait 2");
    }

    // ---- Handlers ----

    #[test]
    fn a_handler_is_read_with_its_name_and_body() {
        assert_eq!(
            shape("on arrive\n  say \"hello\"\nend arrive"),
            "on arrive[say \"hello\"]"
        );
    }

    #[test]
    fn a_bare_end_closes_a_handler_too() {
        // Naming it is a courtesy to the reader, not a requirement.
        assert_eq!(
            shape("on arrive\n  say \"hello\"\nend"),
            "on arrive[say \"hello\"]"
        );
    }

    #[test]
    fn a_function_takes_parameters_however_they_are_written() {
        for written in [
            "function toll amount\n  return amount\nend toll",
            "function toll(amount)\n  return amount\nend toll",
        ] {
            assert_eq!(shape(written), "function toll(amount)[return amount]", "{written}");
        }
        assert_eq!(
            shape("function toll amount, tip\n  return amount\nend toll"),
            "function toll(amount,tip)[return amount]"
        );
    }

    #[test]
    fn several_handlers_live_in_one_script() {
        let script = parse(
            "on arrive\n  say \"hi\"\nend arrive\n\non leave\n  say \"bye\"\nend leave",
        )
        .unwrap();
        assert_eq!(script.handlers.len(), 2);
        assert_eq!(script.events(), vec!["arrive", "leave"]);
        assert!(script.handler(HandlerKind::On, "ARRIVE").is_some());
        assert!(script.handler(HandlerKind::Function, "arrive").is_none());
    }

    #[test]
    fn statements_outside_a_handler_become_a_nameless_one() {
        // Which is what a one-off evaluation runs.
        let script = parse("say \"hello\"").unwrap();
        assert_eq!(script.handlers.len(), 1);
        assert_eq!(script.handlers[0].name, "");
    }

    #[test]
    fn handler_names_are_matched_without_regard_to_case() {
        let script = parse("on ARRIVE\n  say \"hi\"\nend").unwrap();
        assert_eq!(script.handlers[0].name, "arrive");
        assert!(script.handler(HandlerKind::On, "Arrive").is_some());
    }

    // ---- Errors ----

    #[test]
    fn an_unclosed_handler_says_so() {
        let err = error("on arrive\n  say \"hello\"");
        assert!(err.contains("never closed"), "{err}");
    }

    #[test]
    fn an_unclosed_if_says_so() {
        // `end arrive` must not quietly close the if, or the real mistake
        // would be reported far from where it happened.
        let err = error("on arrive\n  if a then\n    say \"x\"\nend arrive");
        assert!(err.contains("end if"), "{err}");
        assert!(err.contains("missing its end"), "{err}");
    }

    #[test]
    fn a_bare_end_still_closes_an_if_or_a_repeat() {
        assert_eq!(
            body("if a then\n  say \"x\"\nend"),
            "if a [say \"x\"]"
        );
        assert_eq!(
            body("repeat 2 times\n  say \"x\"\nend"),
            "repeat 2 times [say \"x\"]"
        );
    }

    #[test]
    fn a_missing_word_says_which_one_and_where() {
        let err = error("put 5 count");
        assert!(err.contains("\"into\""), "{err}");
        assert!(err.contains("line 1"), "{err}");

        let err = error("say \"a\"\nput 5 count");
        assert!(err.contains("line 2"), "{err}");
    }

    #[test]
    fn an_unclosed_bracket_says_so() {
        let err = error("put (1 + 2 into x");
        assert!(err.contains("never closed"), "{err}");
    }

    #[test]
    fn a_structure_word_out_of_place_is_reported() {
        let err = error("then say \"x\"");
        assert!(err.contains("does not begin a statement"), "{err}");
    }

    // ---- The samples from the design ----

    #[test]
    fn the_arrival_handler_from_the_design_parses() {
        assert_eq!(
            shape(
                r#"
on arrive
  wait 2 seconds
  say "Welcome," && the name of the actor
end arrive
"#
            ),
            r#"on arrive[wait 2, seconds; say ("Welcome," && name-of-actor)]"#
        );
    }

    #[test]
    fn the_double_click_handler_from_the_design_parses() {
        assert_eq!(
            shape(
                r#"
on double_click
  if the owner of me is the actor then
    tell the actor "You own this."
  else
    tell the actor "That is not yours."
  end if
end double_click
"#
            ),
            r#"on double_click[if (owner-of-me is actor) [tell actor, "You own this."] else [tell actor, "That is not yours."]]"#
        );
    }

    #[test]
    fn the_function_from_the_design_parses() {
        assert_eq!(
            shape(
                r#"
function toll amount
  if the wealth of the actor < amount then return "no"
  return "yes"
end toll
"#
            ),
            r#"function toll(amount)[if (wealth-of-actor < amount) [return "no"]; return "yes"]"#
        );
    }

    #[test]
    fn the_loop_from_the_design_parses() {
        assert_eq!(
            shape(
                r#"
repeat with i = 1 to 5
  put i into count
  if count > 3 then exit repeat
end repeat
"#
            ),
            "on [repeat with i = 1 to 5 [put i into count; if (count > 3) [exit repeat]]]"
        );
    }

    #[test]
    fn the_network_call_from_the_design_parses() {
        assert_eq!(
            body(r#"get http "https://example.com/api""#),
            r#"get http "https://example.com/api""#
        );
        // And a plain value fetch still reads as one.
        assert_eq!(body("get the name of me"), "get name-of-me");
    }

    #[test]
    fn parsing_is_stable() {
        // Step 6.3 compares compiled output, which depends on this.
        let source = "on arrive\n  say \"hello\" && the name of the actor\nend arrive";
        assert_eq!(parse(source).unwrap(), parse(source).unwrap());
    }
}
