//! The shape of a GOMTalk script once it has been read.

use std::fmt;

/// Something that produces a value.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Text(String),
    Dbref(i64),
    /// A variable, or one of the words the world fills in — `me`, `it`,
    /// `actor`, `result`.
    Name(String),
    /// `the name of the actor`.
    Property { name: String, of: Box<Expr> },
    /// `greeting(who)` — a function defined in this script or built in.
    Call { name: String, args: Vec<Expr> },
    Binary { op: BinOp, left: Box<Expr>, right: Box<Expr> },
    Unary { op: UnOp, operand: Box<Expr> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    /// `&` joins two things; `&&` joins them with a space between.
    Join,
    JoinWithSpace,
    Is,
    IsNot,
    Less,
    Greater,
    AtMost,
    AtLeast,
    Contains,
    And,
    Or,
}

impl BinOp {
    pub fn name(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Subtract => "-",
            BinOp::Multiply => "*",
            BinOp::Divide => "/",
            BinOp::Join => "&",
            BinOp::JoinWithSpace => "&&",
            BinOp::Is => "is",
            BinOp::IsNot => "is not",
            BinOp::Less => "<",
            BinOp::Greater => ">",
            BinOp::AtMost => "<=",
            BinOp::AtLeast => ">=",
            BinOp::Contains => "contains",
            BinOp::And => "and",
            BinOp::Or => "or",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Negate,
    Not,
}

/// One step of a script, and the line it was written on.
///
/// The line travels with the statement because a language meant for people who
/// do not program must be able to say *where* something went wrong. Without
/// this, every error in a handler would report the handler's first line.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub line: u32,
    pub kind: Stmt,
}

/// What a step of a script does.
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// `put 5 into count`, or `put "mossy" into the desc of me`.
    Put { value: Expr, into: Target },
    /// `get …` — the answer lands in `it`.
    Get(Fetch),
    /// `set the name of me to "Lamp"`
    Set { property: String, of: Expr, to: Expr },
    /// Anything else that reads as a verb and its arguments: `say "hello"`,
    /// `wait 2 seconds`, `tell the actor "hi"`.
    Do { verb: String, args: Vec<Expr> },
    If {
        condition: Expr,
        then_body: Vec<Statement>,
        else_body: Vec<Statement>,
    },
    Repeat { kind: RepeatKind, body: Vec<Statement> },
    /// `exit repeat`
    ExitRepeat,
    /// `exit arrive` — leave the handler being run.
    ExitHandler(String),
    Return(Option<Expr>),
}

/// Where a `put` puts something.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A variable of the script's own.
    Variable(String),
    /// A property of an object, which is the same thing `set` writes.
    Property { name: String, of: Expr },
}

/// What a `get` fetches.
///
/// Two shapes, because the design asks for both `get the name of me` — plainly
/// a value — and `get http "https://example.com"`, which is a verb doing work
/// and handing back an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Fetch {
    /// A value, worked out and put into `it`.
    Value(Expr),
    /// A verb run for its answer, which is put into `it`.
    From { verb: String, args: Vec<Expr> },
}

/// The several shapes of `repeat`.
#[derive(Debug, Clone, PartialEq)]
pub enum RepeatKind {
    /// `repeat` — until something exits it.
    Forever,
    /// `repeat 5 times`
    Times(Expr),
    /// `repeat while the door is open`
    While(Expr),
    /// `repeat until the door is open`
    Until(Expr),
    /// `repeat with i = 1 to 5`
    With { name: String, from: Expr, to: Expr },
}

/// Whether a block answers an event or is called for its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandlerKind {
    /// `on arrive`
    On,
    /// `function toll amount`
    Function,
}

impl fmt::Display for HandlerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HandlerKind::On => "on",
            HandlerKind::Function => "function",
        })
    }
}

/// A named block of statements.
#[derive(Debug, Clone, PartialEq)]
pub struct Handler {
    pub kind: HandlerKind,
    /// Lowercased, since events and calls are matched without regard to case.
    pub name: String,
    pub params: Vec<String>,
    pub body: Vec<Statement>,
    /// Where it starts, for error messages.
    pub line: u32,
}

/// A whole script.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Script {
    pub handlers: Vec<Handler>,
}

impl Script {
    /// The handler that answers to a name, if there is one.
    pub fn handler(&self, kind: HandlerKind, name: &str) -> Option<&Handler> {
        let name = name.to_lowercase();
        self.handlers
            .iter()
            .find(|h| h.kind == kind && h.name == name)
    }

    pub fn events(&self) -> Vec<&str> {
        self.handlers
            .iter()
            .filter(|h| h.kind == HandlerKind::On)
            .map(|h| h.name.as_str())
            .collect()
    }
}
