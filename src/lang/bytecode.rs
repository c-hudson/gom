//! What a compiled GOMTalk handler is made of.
//!
//! A flat list of instructions with a pool of constants beside it. Flat,
//! because the scheduler has to be able to stop a script between any two
//! instructions and pick it up later — which is far easier when "where it got
//! to" is a single number than when it is a position in a tree.

use std::fmt;

use super::ast::{BinOp, UnOp};

/// Where an instruction jumps to, or a constant lives.
pub type Address = usize;

/// One step of a compiled handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Instruction {
    /// Marks the start of a statement.
    ///
    /// The scheduler budgets scripts in statements rather than instructions,
    /// because a statement is what a person writing one can see. Counting them
    /// needs somewhere to count, and this is it.
    Statement { line: u32 },

    PushNumber(f64),
    /// Text, by its place in the constant pool.
    PushText(Address),
    PushDbref(i64),
    /// A variable or one of the world's own words — `me`, `it`, `the actor`.
    Load(Address),
    /// Store into a variable, leaving the stack as it was.
    Store(Address),
    /// `the <name> of <object>`: pops the object, pushes the value.
    LoadProperty(Address),
    /// `set the <name> of <object> to <value>`: pops the value, then the object.
    StoreProperty(Address),

    Binary(BinOp),
    Unary(UnOp),

    Jump(Address),
    JumpIfFalse(Address),

    /// A verb and its arguments, run for its effect. Arguments are on the
    /// stack, deepest first.
    Do { verb: Address, args: u8 },
    /// A verb run for its answer, which is put into `it`.
    Fetch { verb: Address, args: u8 },
    /// A function, whether written in this script or built in.
    Call { name: Address, args: u8 },

    /// Discard the top of the stack.
    Pop,
    /// Leave the handler, with the value on the stack.
    Return,
    /// Leave the handler with nothing.
    ReturnNothing,
    /// Leave the innermost loop. Compiled to a jump; this never reaches the VM.
    BreakPlaceholder,
}

/// A compiled handler: its instructions and the constants they refer to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chunk {
    pub code: Vec<Instruction>,
    /// Text and names, kept once each.
    pub constants: Vec<String>,
}

impl Chunk {
    /// Add a constant, reusing one already there.
    ///
    /// Reused so that a handler mentioning `the actor` twenty times carries the
    /// word once, and so two compilations of the same source produce the same
    /// chunk — which the tests depend on.
    pub fn intern(&mut self, text: &str) -> Address {
        if let Some(at) = self.constants.iter().position(|c| c == text) {
            return at;
        }
        self.constants.push(text.to_string());
        self.constants.len() - 1
    }

    pub fn constant(&self, at: Address) -> &str {
        self.constants.get(at).map_or("", String::as_str)
    }

    pub fn emit(&mut self, instruction: Instruction) -> Address {
        self.code.push(instruction);
        self.code.len() - 1
    }

    /// Where the next instruction will go.
    pub fn here(&self) -> Address {
        self.code.len()
    }

    /// Point a jump written earlier at wherever we are now.
    pub fn patch(&mut self, at: Address, target: Address) {
        match &mut self.code[at] {
            Instruction::Jump(a) | Instruction::JumpIfFalse(a) => *a = target,
            other => panic!("tried to patch {other:?}, which is not a jump"),
        }
    }

    pub fn len(&self) -> usize {
        self.code.len()
    }

    pub fn is_empty(&self) -> bool {
        self.code.is_empty()
    }
}

/// A compiled handler.
#[derive(Debug, Clone, PartialEq)]
pub struct Handler {
    pub kind: super::ast::HandlerKind,
    pub name: String,
    pub params: Vec<String>,
    /// Shared, because every call of a function builds a frame around its
    /// chunk. This used to be owned, and each call deep-copied the code and
    /// every constant in it — a price paid once per call, for nothing, since
    /// compiled code never changes.
    pub chunk: std::sync::Arc<Chunk>,
    pub line: u32,
}

/// A whole compiled script.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Program {
    pub handlers: Vec<Handler>,
}

impl Program {
    pub fn handler(&self, kind: super::ast::HandlerKind, name: &str) -> Option<&Handler> {
        // Handler names are stored lowercased, so an ASCII query — which is
        // every event the server itself makes — compares without allocating.
        // This runs on every call of every builtin, word() in a loop included.
        if name.is_ascii() {
            return self
                .handlers
                .iter()
                .find(|h| h.kind == kind && h.name.eq_ignore_ascii_case(name));
        }
        let name = name.to_lowercase();
        self.handlers
            .iter()
            .find(|h| h.kind == kind && h.name == name)
    }

    pub fn events(&self) -> Vec<&str> {
        self.handlers
            .iter()
            .filter(|h| h.kind == super::ast::HandlerKind::On)
            .map(|h| h.name.as_str())
            .collect()
    }
}

/// Render a chunk, one instruction per line.
///
/// Every address is shown, so a jump can be followed by eye and a test can
/// assert exactly what was produced.
pub fn disassemble(chunk: &Chunk) -> String {
    let mut out = String::new();
    for (at, instruction) in chunk.code.iter().enumerate() {
        out.push_str(&format!("{at:>4}  {}\n", render(chunk, instruction)));
    }
    out
}

fn render(chunk: &Chunk, instruction: &Instruction) -> String {
    use Instruction::*;
    match instruction {
        Statement { line } => format!("statement           line {line}"),
        PushNumber(n) => format!("push                {n}"),
        PushText(a) => format!("push                \"{}\"", chunk.constant(*a)),
        PushDbref(d) => format!("push                #{d}"),
        Load(a) => format!("load                {}", chunk.constant(*a)),
        Store(a) => format!("store               {}", chunk.constant(*a)),
        LoadProperty(a) => format!("property            {}", chunk.constant(*a)),
        StoreProperty(a) => format!("set-property        {}", chunk.constant(*a)),
        Binary(op) => format!("binary              {}", op.name()),
        Unary(UnOp::Negate) => "negate".to_string(),
        Unary(UnOp::Not) => "not".to_string(),
        Jump(a) => format!("jump                {a}"),
        JumpIfFalse(a) => format!("jump-if-false       {a}"),
        Do { verb, args } => format!("do                  {} ({args})", chunk.constant(*verb)),
        Fetch { verb, args } => format!("fetch               {} ({args})", chunk.constant(*verb)),
        Call { name, args } => format!("call                {} ({args})", chunk.constant(*name)),
        Pop => "pop".to_string(),
        Return => "return".to_string(),
        ReturnNothing => "return-nothing".to_string(),
        BreakPlaceholder => "break (unpatched)".to_string(),
    }
}

impl fmt::Display for Chunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&disassemble(self))
    }
}
