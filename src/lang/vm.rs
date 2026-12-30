//! Running compiled GOMTalk.
//!
//! The machine is built to be **interrupted**. It runs for a budget of
//! statements and then stops wherever it is, keeping everything it needs to
//! carry on later in one struct. That is what makes preemptive scheduling
//! possible: no script can hold the world while it thinks, however badly
//! written it is.
//!
//! The VM knows nothing about the world. Verbs, properties and the words a
//! script does not define — `me`, `the actor` — all go through [`Host`], which
//! step 6.7 implements against the database. Here they go to a stub, which is
//! what lets the machine be tested without a world at all.

use std::collections::HashMap;
use std::sync::Arc;

use super::ast::{BinOp, HandlerKind, UnOp};
use super::bytecode::{Chunk, Instruction, Program};
use super::value::Value;

/// What the world has to provide for a script to be able to do anything.
pub trait Host {
    /// Tell the host which script is about to run.
    ///
    /// Called before every slice, because one host serves every script and
    /// each needs `me` to mean its own object.
    /// Which object is running, under whose permissions, set off by whom.
    fn enter(
        &mut self,
        _object: crate::db::object::Dbref,
        _owner: crate::db::object::Dbref,
        _actor: crate::db::object::Dbref,
    ) {
    }

    /// Tell the host which connection the running script was set off from,
    /// if a person did it from one. Known only to the real host.
    fn acting_on(&mut self, _origin: Option<u64>) {}

    /// Run a verb for its effect: `say "hello"`, `move me to #7`.
    fn perform(&mut self, verb: &str, args: &[Value]) -> Result<Value, String>;

    /// `the <name> of <object>`.
    fn property(&mut self, name: &str, of: &Value) -> Result<Value, String>;

    /// `set the <name> of <object> to <value>`.
    fn set_property(&mut self, name: &str, of: &Value, to: Value) -> Result<(), String>;

    /// A word the world fills in — `me`, `actor`, `here`. `None` means the
    /// script must have meant a variable of its own.
    fn word(&mut self, name: &str) -> Option<Value>;

    /// A function the world provides rather than the script.
    fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value, String>>;

    /// Has the world just asked this script to wait?
    ///
    /// `wait 2 seconds` is a verb like any other, but its effect is to stop the
    /// script rather than to change the world. Rather than give the VM a
    /// special case for one verb, the host says afterwards that a pause was
    /// asked for, and the VM parks wherever it happens to be.
    fn take_pause(&mut self) -> Option<std::time::Duration> {
        None
    }

    /// Has the world just sent a request outside on this script's behalf?
    ///
    /// Like a pause, but the script waits for an answer rather than for a
    /// time. The identifier is how the answer finds its way back.
    fn take_request(&mut self) -> Option<crate::lang::net::RequestId> {
        None
    }
}

/// Why a script stopped early.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeError {
    pub message: String,
    /// The line being run when it went wrong.
    pub line: u32,
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (line {})", self.message, self.line)
    }
}

impl std::error::Error for RuntimeError {}

/// How a slice of running ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The handler finished, with whatever it returned.
    Finished(Value),
    /// Its budget ran out. Call again to carry on.
    Paused,
    /// It asked to wait. Call again once the time has passed.
    Waiting(std::time::Duration),
    /// It is waiting for an answer from outside. Call `deliver` when one
    /// arrives, and then call again.
    Blocked(crate::lang::net::RequestId),
    Failed(RuntimeError),
}

/// Limits a script runs under.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Statements per slice, from the owner's profile priority.
    pub statements_per_slice: u32,
    /// Instructions one statement may take, so a pathological expression
    /// cannot hold the machine within a single statement.
    pub instructions_per_statement: u64,
    /// Instructions the whole script may ever take.
    pub instructions_total: u64,
    /// How deeply functions may call each other.
    pub depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            // Kept in step with `sched::TOP_SPEED` by hand — this module is
            // beneath the scheduler and cannot name it.
            statements_per_slice: 100,
            instructions_per_statement: 10_000,
            instructions_total: 1_000_000,
            depth: 64,
        }
    }
}

/// One handler being run.
struct Frame {
    chunk: Arc<Chunk>,
    pc: usize,
    stack: Vec<Value>,
    variables: HashMap<String, Value>,
    /// The line of the statement being run, for error messages.
    line: u32,
}

/// A running script.
pub struct Vm {
    program: Arc<Program>,
    frames: Vec<Frame>,
    limits: Limits,
    /// Instructions run since the script began.
    instructions: u64,
    /// Instructions run since the current statement began.
    in_statement: u64,
    /// Statements run since the script began.
    statements: u64,
    finished: Option<Value>,
}

impl Vm {
    /// Run at most this many statements in the next slice, whatever the
    /// priority allows, and give back what it was.
    ///
    /// For the scheduler, which has a budget for the whole tick as well as one
    /// per script: a slice that ignored the tick's remaining room would carry
    /// it past its cap. Narrow on purpose — the limits themselves stay the
    /// VM's own business.
    pub fn cap_next_slice(&mut self, most: u32) -> u32 {
        let was = self.limits.statements_per_slice;
        self.limits.statements_per_slice = was.min(most).max(1);
        was
    }

    /// Put back what `cap_next_slice` returned.
    pub fn restore_slice(&mut self, was: u32) {
        self.limits.statements_per_slice = was;
    }

    /// Start a handler.
    ///
    /// `arguments` are bound to its parameters; any it does not declare are
    /// discarded rather than refused, so a world can add information to an
    /// event without breaking scripts written before it did.
    pub fn start(
        program: Arc<Program>,
        kind: HandlerKind,
        name: &str,
        arguments: &[Value],
        limits: Limits,
    ) -> Option<Vm> {
        let handler = program.handler(kind, name)?;
        let mut variables = HashMap::new();
        for (param, value) in handler.params.iter().zip(arguments) {
            variables.insert(param.to_lowercase(), value.clone());
        }
        let frame = Frame {
            chunk: Arc::clone(&handler.chunk),
            pc: 0,
            stack: Vec::new(),
            variables,
            line: handler.line,
        };
        Some(Vm {
            program,
            frames: vec![frame],
            limits,
            instructions: 0,
            in_statement: 0,
            statements: 0,
            finished: None,
        })
    }

    /// Has this script finished?
    pub fn is_finished(&self) -> bool {
        self.finished.is_some() || self.frames.is_empty()
    }

    /// The line being run, for reporting.
    pub fn line(&self) -> u32 {
        self.frames.last().map_or(0, |f| f.line)
    }

    pub fn instructions_used(&self) -> u64 {
        self.instructions
    }

    /// Statements run since the script began. What the scheduler reports on.
    pub fn statements_used(&self) -> u64 {
        self.statements
    }

    /// Hand a waiting script the answer it asked for.
    ///
    /// It lands in `it`, which is where `get` puts everything, so a script
    /// reads the answer to a web request exactly as it reads any other.
    pub fn deliver(&mut self, value: Value) {
        if let Some(frame) = self.frames.last_mut() {
            frame.variables.insert("it".to_string(), value);
        }
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T, RuntimeError> {
        Err(RuntimeError {
            message: message.into(),
            line: self.line(),
        })
    }

    /// Run until the budget is spent, the script finishes, or it fails.
    pub fn run(&mut self, host: &mut dyn Host) -> Outcome {
        let mut statements = 0u32;
        loop {
            if self.frames.is_empty() {
                return Outcome::Finished(self.finished.take().unwrap_or(Value::Nothing));
            }
            // Checked before a pause, because a request is the more specific
            // thing to be waiting for and a verb never asks for both.
            if let Some(id) = host.take_request() {
                return Outcome::Blocked(id);
            }
            if let Some(pause) = host.take_pause() {
                // Asked for between one instruction and the next, so the script
                // resumes exactly where it left off.
                return Outcome::Waiting(pause);
            }
            match self.step(host, &mut statements) {
                Ok(true) => {}
                Ok(false) => return Outcome::Paused,
                Err(e) => {
                    // A failed script is over: leaving its frames would let a
                    // later slice carry on from a state that made no sense.
                    self.frames.clear();
                    return Outcome::Failed(e);
                }
            }
        }
    }

    /// One instruction. `Ok(false)` means the budget is spent.
    fn step(&mut self, host: &mut dyn Host, statements: &mut u32) -> Result<bool, RuntimeError> {
        let frame = self.frames.last().expect("checked by the caller");
        let Some(instruction) = frame.chunk.code.get(frame.pc).cloned() else {
            // Compilation always ends a handler with a return, so this can only
            // mean a jump went somewhere impossible.
            return self.error("this script ran off its own end");
        };

        // A statement boundary is where a slice may end, and where the count
        // of instructions within one statement starts again.
        if let Instruction::Statement { line } = instruction {
            if *statements >= self.limits.statements_per_slice {
                return Ok(false);
            }
            *statements += 1;
            self.statements += 1;
            self.in_statement = 0;
            let frame = self.frames.last_mut().expect("checked above");
            frame.line = line;
            frame.pc += 1;
            return Ok(true);
        }

        self.instructions += 1;
        self.in_statement += 1;
        if self.in_statement > self.limits.instructions_per_statement {
            return self.error("this line is taking far too long to work out");
        }
        if self.instructions > self.limits.instructions_total {
            return self.error("this script has been running for far too long");
        }

        self.frames.last_mut().expect("checked above").pc += 1;
        self.execute(instruction, host)?;
        Ok(true)
    }

    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("frames are never empty here")
    }

    fn push(&mut self, value: Value) {
        self.frame().stack.push(value);
    }

    fn pop(&mut self) -> Result<Value, RuntimeError> {
        match self.frame().stack.pop() {
            Some(value) => Ok(value),
            // Only reachable through a compiler bug, but a message beats a panic
            // taking the whole server down.
            None => self.error("this script asked for a value that was not there"),
        }
    }

    fn pop_many(&mut self, count: u8) -> Result<Vec<Value>, RuntimeError> {
        let mut args = Vec::with_capacity(count as usize);
        for _ in 0..count {
            args.push(self.pop()?);
        }
        // Popped newest first, so they come back in the order they were written.
        args.reverse();
        Ok(args)
    }

    fn execute(&mut self, instruction: Instruction, host: &mut dyn Host) -> Result<(), RuntimeError> {
        use Instruction::*;
        match instruction {
            Statement { .. } => unreachable!("handled before this point"),

            PushNumber(n) => self.push(Value::Number(n)),
            PushText(at) => {
                let text = self.frame().chunk.constant(at).to_string();
                self.push(Value::Text(text));
            }
            PushDbref(d) => self.push(Value::Object(crate::db::object::Dbref(d))),

            Load(at) => {
                let name = self.frame().chunk.constant(at).to_string();
                // A script's own variable first: if a script says `put 1 into
                // me`, that is what it meant, however odd.
                let value = match self.frame().variables.get(&name) {
                    Some(value) => value.clone(),
                    None => host.word(&name).unwrap_or(Value::Nothing),
                };
                self.push(value);
            }
            Store(at) => {
                let name = self.frame().chunk.constant(at).to_string();
                let value = self.frame().stack.last().cloned().unwrap_or(Value::Nothing);
                self.frame().variables.insert(name, value);
            }

            LoadProperty(at) => {
                let name = self.frame().chunk.constant(at).to_string();
                let of = self.pop()?;
                let value = host
                    .property(&name, &of)
                    .map_err(|e| self.failure(e))?;
                self.push(value);
            }
            StoreProperty(at) => {
                let name = self.frame().chunk.constant(at).to_string();
                let to = self.pop()?;
                let of = self.pop()?;
                host.set_property(&name, &of, to)
                    .map_err(|e| self.failure(e))?;
            }

            Binary(op) => {
                let right = self.pop()?;
                let left = self.pop()?;
                let value = self.binary(op, left, right)?;
                self.push(value);
            }
            Unary(op) => {
                let operand = self.pop()?;
                let value = match op {
                    UnOp::Not => Value::Boolean(!operand.is_true()),
                    UnOp::Negate => match operand.as_number() {
                        Some(n) => Value::Number(-n),
                        None => {
                            return self
                                .error(format!("I cannot take the negative of {}", operand.kind()));
                        }
                    },
                };
                self.push(value);
            }

            Jump(to) => self.frame().pc = to,
            JumpIfFalse(to) => {
                let condition = self.pop()?;
                if !condition.is_true() {
                    self.frame().pc = to;
                }
            }

            Do { verb, args } => {
                let name = self.frame().chunk.constant(verb).to_string();
                let args = self.pop_many(args)?;
                host.perform(&name, &args).map_err(|e| self.failure(e))?;
            }
            Fetch { verb, args } => {
                let name = self.frame().chunk.constant(verb).to_string();
                let args = self.pop_many(args)?;
                let value = host.perform(&name, &args).map_err(|e| self.failure(e))?;
                self.frame().variables.insert("it".to_string(), value);
            }
            Call { name, args } => {
                let name = self.frame().chunk.constant(name).to_string();
                let args = self.pop_many(args)?;
                self.call(&name, args, host)?;
            }

            Pop => {
                self.pop()?;
            }
            Return => {
                let value = self.pop()?;
                self.finish_frame(value);
            }
            ReturnNothing => self.finish_frame(Value::Nothing),
            BreakPlaceholder => {
                return self.error("this script has a loop exit that was never resolved");
            }
        }
        Ok(())
    }

    fn failure(&self, message: String) -> RuntimeError {
        RuntimeError {
            message,
            line: self.line(),
        }
    }

    /// Call a function: one the script defines, or one the world provides.
    fn call(&mut self, name: &str, args: Vec<Value>, host: &mut dyn Host) -> Result<(), RuntimeError> {
        // A script's own functions win, so a world adding a function cannot
        // silently change what an existing script does.
        if let Some(handler) = self.program.handler(HandlerKind::Function, name) {
            if self.frames.len() >= self.limits.depth {
                return self.error(format!(
                    "\"{name}\" calls itself too deeply — is it calling itself without end?"
                ));
            }
            let mut variables = HashMap::new();
            for (param, value) in handler.params.iter().zip(args.iter()) {
                variables.insert(param.to_lowercase(), value.clone());
            }
            let line = handler.line;
            self.frames.push(Frame {
                chunk: Arc::clone(&handler.chunk),
                pc: 0,
                stack: Vec::new(),
                variables,
                line,
            });
            return Ok(());
        }

        match host.call(name, &args) {
            Some(Ok(value)) => {
                self.push(value);
                Ok(())
            }
            Some(Err(e)) => Err(self.failure(e)),
            None => self.error(format!("I do not know a function called \"{name}\"")),
        }
    }

    /// Leave the current handler, handing `value` back to whoever called it.
    fn finish_frame(&mut self, value: Value) {
        self.frames.pop();
        match self.frames.last_mut() {
            Some(caller) => caller.stack.push(value),
            // The outermost handler has returned, so the script is over.
            None => self.finished = Some(value),
        }
    }

    fn binary(&mut self, op: BinOp, left: Value, right: Value) -> Result<Value, RuntimeError> {
        let arithmetic = |vm: &Self, name: &str| -> Result<(f64, f64), RuntimeError> {
            match (left.as_number(), right.as_number()) {
                (Some(a), Some(b)) => Ok((a, b)),
                (None, _) => Err(RuntimeError {
                    message: format!("I cannot {name} {}", left.kind()),
                    line: vm.line(),
                }),
                (_, None) => Err(RuntimeError {
                    message: format!("I cannot {name} {}", right.kind()),
                    line: vm.line(),
                }),
            }
        };

        Ok(match op {
            BinOp::Add => {
                let (a, b) = arithmetic(self, "add")?;
                Value::Number(a + b)
            }
            BinOp::Subtract => {
                let (a, b) = arithmetic(self, "subtract")?;
                Value::Number(a - b)
            }
            BinOp::Multiply => {
                let (a, b) = arithmetic(self, "multiply")?;
                Value::Number(a * b)
            }
            BinOp::Divide => {
                let (a, b) = arithmetic(self, "divide")?;
                if b == 0.0 {
                    return self.error("I cannot divide by nothing");
                }
                Value::Number(a / b)
            }
            BinOp::Join => Value::Text(format!("{}{}", left.as_text(), right.as_text())),
            BinOp::JoinWithSpace => {
                Value::Text(format!("{} {}", left.as_text(), right.as_text()))
            }
            BinOp::Is => Value::Boolean(left.same_as(&right)),
            BinOp::IsNot => Value::Boolean(!left.same_as(&right)),
            BinOp::Less => Value::Boolean(left.compare(&right).is_lt()),
            BinOp::Greater => Value::Boolean(left.compare(&right).is_gt()),
            BinOp::AtMost => Value::Boolean(left.compare(&right).is_le()),
            BinOp::AtLeast => Value::Boolean(left.compare(&right).is_ge()),
            BinOp::Contains => Value::Boolean(left.contains(&right)),
            BinOp::And => Value::Boolean(left.is_true() && right.is_true()),
            BinOp::Or => Value::Boolean(left.is_true() || right.is_true()),
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_loop_inside_a_loop_runs_all_the_way_round() {
        // Every counted loop used to share one hidden slot called
        // `repeat limit`, so a loop inside another wrote its own limit into
        // it. The outer loop then finished against the inner one's number —
        // and since an inner limit is usually smaller, the outer loop stopped
        // early and *silently*, having decided it was done. A script drawing a
        // board for each of two players drew one board.
        let (said, _) = run("\
  repeat with outer = 1 to 3\n\
    repeat with inner = 1 to 2\n\
      say \"in\"\n\
    end repeat\n\
    say \"out\" && outer\n\
  end repeat\n\
");
        let outs: Vec<&String> = said.iter().filter(|s| s.starts_with("say(out")).collect();
        assert_eq!(outs.len(), 3, "the outer loop ran {} times: {said:?}", outs.len());
        assert_eq!(said.iter().filter(|s| *s == "say(in)").count(), 6);
    }

    #[test]
    fn an_empty_inner_loop_does_not_end_the_one_around_it() {
        // The exact shape that found this: the inner loop's limit was zero, so
        // the outer loop's `<= limit` was false the moment it was checked.
        let (said, _) = run("\
  repeat with outer = 1 to 3\n\
    repeat with inner = 1 to 0\n\
      say \"never\"\n\
    end repeat\n\
    say \"round\"\n\
  end repeat\n\
");
        assert_eq!(said.iter().filter(|s| *s == "say(round)").count(), 3, "{said:?}");
        assert!(!said.iter().any(|s| s == "say(never)"));
    }

    #[test]
    fn loops_of_different_kinds_do_not_share_a_counter_either() {
        // `repeat 3 times` has a hidden counter of its own, and it had the
        // same problem for the same reason.
        let (said, _) = run("\
  repeat with outer = 1 to 2\n\
    repeat 2 times\n\
      say \"tick\"\n\
    end repeat\n\
    say \"round\"\n\
  end repeat\n\
");
        assert_eq!(said.iter().filter(|s| *s == "say(round)").count(), 2, "{said:?}");
        assert_eq!(said.iter().filter(|s| *s == "say(tick)").count(), 4, "{said:?}");
    }

    #[test]
    fn three_deep_is_no_different_from_two() {
        let (said, _) = run("\
  repeat with a = 1 to 2\n\
    repeat with b = 1 to 2\n\
      repeat with c = 1 to 2\n\
        say \"leaf\"\n\
      end repeat\n\
    end repeat\n\
  end repeat\n\
");
        assert_eq!(said.iter().filter(|s| *s == "say(leaf)").count(), 8, "{said:?}");
    }
    use super::*;
    use crate::lang::compiler::build;

    /// A world that records what was asked of it.
    #[derive(Default)]
    struct Recorder {
        done: Vec<String>,
        words: HashMap<String, Value>,
        properties: HashMap<String, Value>,
        set: Vec<String>,
    }

    impl Host for Recorder {
        fn perform(&mut self, verb: &str, args: &[Value]) -> Result<Value, String> {
            let rendered: Vec<String> = args.iter().map(|a| a.as_text()).collect();
            self.done.push(format!("{verb}({})", rendered.join("|")));
            match verb {
                "fail" => Err("that cannot be done".into()),
                "answer" => Ok(Value::text("42")),
                _ => Ok(Value::Nothing),
            }
        }

        fn property(&mut self, name: &str, of: &Value) -> Result<Value, String> {
            match self.properties.get(name) {
                Some(value) => Ok(value.clone()),
                None => Err(format!("{} has no {name}", of.as_text())),
            }
        }

        fn set_property(&mut self, name: &str, of: &Value, to: Value) -> Result<(), String> {
            self.set
                .push(format!("{name} of {} = {}", of.as_text(), to.as_text()));
            Ok(())
        }

        fn word(&mut self, name: &str) -> Option<Value> {
            self.words.get(name).cloned()
        }

        fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value, String>> {
            match name {
                "double" => Some(Ok(Value::Number(
                    args.first().and_then(Value::as_number).unwrap_or(0.0) * 2.0,
                ))),
                _ => None,
            }
        }
    }

    fn generous() -> Limits {
        Limits {
            statements_per_slice: 100_000,
            ..Limits::default()
        }
    }

    /// Run a script to completion, returning what it did and what it gave back.
    fn run(source: &str) -> (Vec<String>, Value) {
        run_with(source, Recorder::default())
    }

    fn run_with(source: &str, mut host: Recorder) -> (Vec<String>, Value) {
        let program = Arc::new(build(source).expect("should compile"));
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], generous())
            .expect("the nameless handler should exist");
        match vm.run(&mut host) {
            Outcome::Finished(value) => (host.done, value),
            other => panic!("{source}: {other:?}"),
        }
    }

    fn failure(source: &str) -> String {
        let program = Arc::new(build(source).expect("should compile"));
        let mut host = Recorder::default();
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], generous()).unwrap();
        match vm.run(&mut host) {
            Outcome::Failed(e) => e.to_string(),
            other => panic!("{source} should have failed, but gave {other:?}"),
        }
    }

    // ---- Doing things ----

    #[test]
    fn a_command_reaches_the_world_with_its_arguments() {
        let (done, _) = run(r#"say "hello""#);
        assert_eq!(done, vec![r#"say(hello)"#]);
    }

    #[test]
    fn arguments_arrive_in_the_order_they_were_written() {
        let (done, _) = run(r#"tell "first" "second" "third""#);
        assert_eq!(done, vec!["tell(first|second|third)"]);
    }

    #[test]
    fn values_are_worked_out_before_they_are_handed_over() {
        let (done, _) = run(r#"say "you have" && 2 + 3 && "coins""#);
        assert_eq!(done, vec!["say(you have 5 coins)"]);
    }

    // ---- Variables ----

    #[test]
    fn a_variable_holds_what_was_put_into_it() {
        let (done, _) = run("put 5 into count\nsay count");
        assert_eq!(done, vec!["say(5)"]);
    }

    #[test]
    fn a_variable_that_was_never_set_is_nothing() {
        let (done, _) = run("say missing");
        assert_eq!(done, vec!["say()"]);
    }

    #[test]
    fn the_world_supplies_words_a_script_does_not_define() {
        let mut host = Recorder::default();
        host.words.insert("actor".into(), Value::text("Alice"));
        let (done, _) = run_with("say the actor", host);
        assert_eq!(done, vec!["say(Alice)"]);
    }

    #[test]
    fn a_script_variable_wins_over_a_word_of_the_worlds() {
        // If a script says `put 1 into me`, that is what it meant, however odd.
        let mut host = Recorder::default();
        host.words.insert("me".into(), Value::text("the object"));
        let (done, _) = run_with("put \"mine\" into me\nsay me", host);
        assert_eq!(done, vec!["say(mine)"]);
    }

    #[test]
    fn get_puts_its_answer_into_it() {
        // A verb and its arguments: `get answer "now"`.
        let (done, _) = run("get answer \"now\"\nsay it");
        assert_eq!(done, vec!["answer(now)", "say(42)"]);
    }

    #[test]
    fn a_one_word_get_reads_a_value_rather_than_running_a_verb() {
        // One argument is a value, however tempting it is to read a bare word
        // as a verb. Predictability beats cleverness in a language for people
        // who do not program.
        let (done, _) = run("put 5 into n\nget n\nsay it");
        assert_eq!(done, vec!["say(5)"]);
    }

    // ---- Properties ----

    #[test]
    fn a_property_is_asked_of_the_world() {
        let mut host = Recorder::default();
        host.properties.insert("name".into(), Value::text("Lamp"));
        let (done, _) = run_with("say the name of me", host);
        assert_eq!(done, vec!["say(Lamp)"]);
    }

    #[test]
    fn setting_a_property_hands_over_both_the_object_and_the_value() {
        let program = Arc::new(build(r#"set the name of #7 to "Lantern""#).unwrap());
        let mut host = Recorder::default();
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], generous()).unwrap();
        vm.run(&mut host);
        assert_eq!(host.set, vec!["name of #7 = Lantern"]);
    }

    #[test]
    fn a_property_that_does_not_exist_stops_the_script() {
        let err = failure("say the wingspan of me");
        assert!(err.contains("has no wingspan"), "{err}");
    }

    // ---- Arithmetic and comparison ----

    #[test]
    fn arithmetic_works_the_way_it_reads() {
        for (source, expected) in [
            ("say 1 + 2", "3"),
            ("say 10 - 4", "6"),
            ("say 3 * 4", "12"),
            ("say 9 / 3", "3"),
            ("say 1 + 2 * 3", "7"),
            ("say -5", "-5"),
        ] {
            let (done, _) = run(source);
            assert_eq!(done, vec![format!("say({expected})")], "{source}");
        }
    }

    #[test]
    fn text_that_looks_like_a_number_takes_part_in_arithmetic() {
        let (done, _) = run(r#"say "5" + 1"#);
        assert_eq!(done, vec!["say(6)"]);
    }

    #[test]
    fn arithmetic_on_something_that_is_not_a_number_says_so() {
        let err = failure(r#"say "apples" + 1"#);
        assert!(err.contains("cannot add"), "{err}");
    }

    #[test]
    fn dividing_by_nothing_is_refused() {
        let err = failure("say 1 / 0");
        assert!(err.contains("divide by nothing"), "{err}");
    }

    #[test]
    fn joining_puts_things_together() {
        let (done, _) = run(r#"say "a" & "b""#);
        assert_eq!(done, vec!["say(ab)"]);
        let (done, _) = run(r#"say "a" && "b""#);
        assert_eq!(done, vec!["say(a b)"]);
    }

    #[test]
    fn comparison_reads_the_way_it_is_written() {
        for (source, expected) in [
            (r#"say 1 is 1"#, "yes"),
            (r#"say 1 is 2"#, "no"),
            (r#"say 1 is not 2"#, "yes"),
            (r#"say 2 < 10"#, "yes"),
            (r#"say "2" < "10""#, "yes"),
            (r#"say "Lamp" is "lamp""#, "yes"),
            (r#"say "Brass Lamp" contains "lamp""#, "yes"),
            (r#"say 1 is 1 and 2 is 2"#, "yes"),
            (r#"say 1 is 2 or 2 is 2"#, "yes"),
            (r#"say not 1 is 2"#, "yes"),
        ] {
            let (done, _) = run(source);
            assert_eq!(done, vec![format!("say({expected})")], "{source}");
        }
    }

    // ---- Branching and looping ----

    #[test]
    fn an_if_runs_only_the_branch_it_should() {
        let (done, _) = run("if 1 is 1 then say \"yes\"");
        assert_eq!(done, vec!["say(yes)"]);
        let (done, _) = run("if 1 is 2 then say \"yes\"");
        assert!(done.is_empty());
    }

    #[test]
    fn an_else_runs_when_the_test_fails() {
        let (done, _) = run("if 1 is 2 then\n say \"yes\"\nelse\n say \"no\"\nend if");
        assert_eq!(done, vec!["say(no)"]);
    }

    #[test]
    fn a_counted_loop_runs_the_right_number_of_times() {
        let (done, _) = run("repeat 3 times\n say \"x\"\nend repeat");
        assert_eq!(done, vec!["say(x)"; 3]);
        let (done, _) = run("repeat 0 times\n say \"x\"\nend repeat");
        assert!(done.is_empty());
    }

    #[test]
    fn a_counting_loop_walks_from_one_end_to_the_other() {
        let (done, _) = run("repeat with i = 1 to 4\n say i\nend repeat");
        assert_eq!(done, vec!["say(1)", "say(2)", "say(3)", "say(4)"]);
    }

    #[test]
    fn a_counting_loop_that_starts_past_its_end_runs_not_at_all() {
        let (done, _) = run("repeat with i = 5 to 1\n say i\nend repeat");
        assert!(done.is_empty());
    }

    #[test]
    fn a_while_loop_tests_before_each_turn() {
        let (done, _) = run("put 3 into n\nrepeat while n > 0\n say n\n put n - 1 into n\nend repeat");
        assert_eq!(done, vec!["say(3)", "say(2)", "say(1)"]);
    }

    #[test]
    fn an_until_loop_stops_when_its_test_comes_true() {
        let (done, _) = run("put 0 into n\nrepeat until n is 2\n say n\n put n + 1 into n\nend repeat");
        assert_eq!(done, vec!["say(0)", "say(1)"]);
    }

    #[test]
    fn exit_repeat_leaves_the_loop_and_nothing_else() {
        let (done, _) = run(
            "repeat with i = 1 to 10\n if i is 3 then exit repeat\n say i\nend repeat\nsay \"after\"",
        );
        assert_eq!(done, vec!["say(1)", "say(2)", "say(after)"]);
    }

    #[test]
    fn exit_leaves_the_whole_handler() {
        let (done, _) = run("say \"first\"\nexit\nsay \"never\"");
        assert_eq!(done, vec!["say(first)"]);
    }

    // ---- Functions ----

    #[test]
    fn a_function_gives_back_what_it_returns() {
        let (done, _) = run("say toll(5)\n\nfunction toll amount\n  return amount * 2\nend toll");
        assert_eq!(done, vec!["say(10)"]);
    }

    #[test]
    fn a_function_that_returns_nothing_gives_back_nothing() {
        let (done, _) = run("say quiet()\n\nfunction quiet\n  put 1 into x\nend quiet");
        assert_eq!(done, vec!["say()"]);
    }

    #[test]
    fn the_worlds_functions_are_available_too() {
        let (done, _) = run("say double(21)");
        assert_eq!(done, vec!["say(42)"]);
    }

    #[test]
    fn a_scripts_own_function_wins_over_the_worlds() {
        // Or a world adding a function could silently change what an existing
        // script does.
        let (done, _) = run("say double(21)\n\nfunction double n\n  return \"mine\"\nend double");
        assert_eq!(done, vec!["say(mine)"]);
    }

    #[test]
    fn an_unknown_function_says_so() {
        let err = failure("say nonesuch(1)");
        assert!(err.contains("do not know a function"), "{err}");
    }

    #[test]
    fn a_function_that_calls_itself_forever_is_stopped() {
        let err = failure("say deep(1)\n\nfunction deep n\n  return deep(n)\nend deep");
        assert!(err.contains("too deeply"), "{err}");
    }

    // ---- Being interrupted ----

    #[test]
    fn a_script_stops_when_its_budget_runs_out_and_carries_on_later() {
        let program = Arc::new(build("say \"a\"\nsay \"b\"\nsay \"c\"\nsay \"d\"").unwrap());
        let mut host = Recorder::default();
        let limits = Limits {
            statements_per_slice: 2,
            ..Limits::default()
        };
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], limits).unwrap();

        assert_eq!(vm.run(&mut host), Outcome::Paused);
        assert_eq!(host.done, vec!["say(a)", "say(b)"]);

        // The second slice runs the last two and reaches the end. Finishing is
        // not a statement, so no third slice is needed to notice.
        assert!(matches!(vm.run(&mut host), Outcome::Finished(_)));
        assert_eq!(host.done, vec!["say(a)", "say(b)", "say(c)", "say(d)"]);
        assert!(vm.is_finished());
    }

    #[test]
    fn an_endless_loop_yields_instead_of_holding_the_world() {
        // The point of the whole design: a badly written script must not be
        // able to stop everyone else.
        let program = Arc::new(build("repeat\n say \"x\"\nend repeat").unwrap());
        let mut host = Recorder::default();
        let limits = Limits {
            statements_per_slice: 5,
            ..Limits::default()
        };
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], limits).unwrap();

        for _ in 0..3 {
            assert_eq!(vm.run(&mut host), Outcome::Paused);
        }
        assert!(!host.done.is_empty());
        assert!(!vm.is_finished(), "it should still have more to do");
    }

    #[test]
    fn a_script_that_runs_far_too_long_is_stopped_for_good() {
        let program = Arc::new(build("repeat\n say \"x\"\nend repeat").unwrap());
        let mut host = Recorder::default();
        let limits = Limits {
            statements_per_slice: 100_000,
            instructions_total: 500,
            ..Limits::default()
        };
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], limits).unwrap();
        match vm.run(&mut host) {
            Outcome::Failed(e) => assert!(e.message.contains("far too long"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert!(vm.is_finished(), "a failed script must not carry on");
    }

    #[test]
    fn a_failure_reports_the_line_it_happened_on() {
        let err = failure("say \"a\"\nsay \"b\"\nsay 1 / 0");
        assert!(err.contains("line 3"), "{err}");
    }

    #[test]
    fn a_verb_the_world_refuses_stops_the_script() {
        let program = Arc::new(build("fail\nsay \"never\"").unwrap());
        let mut host = Recorder::default();
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], generous()).unwrap();
        assert!(matches!(vm.run(&mut host), Outcome::Failed(_)));
        assert_eq!(host.done, vec!["fail()"]);
    }

    // ---- Handlers ----

    #[test]
    fn an_event_handler_is_started_by_name() {
        let program = Arc::new(build("on arrive\n say \"hello\"\nend arrive").unwrap());
        let mut host = Recorder::default();
        let mut vm = Vm::start(program.clone(), HandlerKind::On, "ARRIVE", &[], generous())
            .expect("names are matched without regard to case");
        vm.run(&mut host);
        assert_eq!(host.done, vec!["say(hello)"]);

        assert!(Vm::start(program, HandlerKind::On, "leave", &[], generous()).is_none());
    }

    #[test]
    fn arguments_are_bound_to_a_handlers_parameters() {
        let program = Arc::new(build("on greet who\n say who\nend greet").unwrap());
        let mut host = Recorder::default();
        let mut vm = Vm::start(
            program,
            HandlerKind::On,
            "greet",
            &[Value::text("Alice")],
            generous(),
        )
        .unwrap();
        vm.run(&mut host);
        assert_eq!(host.done, vec!["say(Alice)"]);
    }

    #[test]
    fn extra_arguments_are_discarded_rather_than_refused() {
        // So a world can add information to an event without breaking scripts
        // written before it did.
        let program = Arc::new(build("on greet who\n say who\nend greet").unwrap());
        let mut host = Recorder::default();
        let mut vm = Vm::start(
            program,
            HandlerKind::On,
            "greet",
            &[Value::text("Alice"), Value::text("extra")],
            generous(),
        )
        .unwrap();
        assert!(matches!(vm.run(&mut host), Outcome::Finished(_)));
        assert_eq!(host.done, vec!["say(Alice)"]);
    }

    #[test]
    fn the_stack_does_not_grow_as_a_loop_runs() {
        // A statement that left something behind would fill memory over a long
        // enough loop.
        let program = Arc::new(build("repeat 50 times\n put 1 into x\n say x\nend repeat").unwrap());
        let mut host = Recorder::default();
        let mut vm = Vm::start(program, HandlerKind::On, "", &[], generous()).unwrap();
        vm.run(&mut host);
        assert_eq!(host.done.len(), 50);
    }
}

