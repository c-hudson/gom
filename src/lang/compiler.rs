//! Turning a parsed script into instructions.
//!
//! One pass, straight down the tree. There is no optimizer and no clever
//! register allocation: the point of compiling at all is that the scheduler
//! can stop a script between any two instructions, which a tree-walking
//! interpreter makes awkward.
//!
//! Every statement emits a [`Instruction::Statement`] marker first. That is
//! what the scheduler counts, because a statement is the unit a person writing
//! one can see, and a budget measured in anything else would be unpredictable.

use super::ast::{self, Expr, Fetch, RepeatKind, Script, Statement, Stmt, Target};
use super::bytecode::{Address, Chunk, Handler, Instruction, Program};

/// Why a script could not be compiled.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileError {
    pub message: String,
    pub line: u32,
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (line {})", self.message, self.line)
    }
}

impl std::error::Error for CompileError {}

/// Most arguments any verb or function may take.
///
/// A limit exists because the count travels in one byte; it is far above
/// anything a person would write, and saying so beats a silent wrap-around.
const MAX_ARGS: usize = 255;

/// Compile a parsed script.
pub fn compile(script: &Script) -> Result<Program, CompileError> {
    let mut handlers = Vec::with_capacity(script.handlers.len());
    for handler in &script.handlers {
        handlers.push(compile_handler(handler)?);
    }
    Ok(Program { handlers })
}

/// Read and compile in one step.
/// Where a script stopped making sense, and where to point at it.
///
/// `build` flattens this into a sentence, which is right for telling somebody
/// at a terminal and useless to an editor: the line is in the middle of the
/// string. Both halves of the front end already carry a position — the parser
/// a line and a column, the compiler a line — so this hands it over intact
/// rather than making anybody read it back out of prose.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub message: String,
    pub line: u32,
    /// The parser knows one; the compiler works on whole statements and does
    /// not.
    pub column: Option<u32>,
}

/// Read a script and say what is wrong with it, if anything.
///
/// The same two steps `build` takes, so an editor cannot mark a script as good
/// that the server would then refuse.
pub fn check(source: &str) -> Option<Fault> {
    let script = match super::parser::parse(source) {
        Ok(script) => script,
        Err(e) => {
            return Some(Fault {
                message: e.message,
                line: e.line,
                column: Some(e.column),
            });
        }
    };
    compile(&script).err().map(|e| Fault {
        message: e.message,
        line: e.line,
        column: None,
    })
}

pub fn build(source: &str) -> Result<Program, String> {
    let script = super::parser::parse(source).map_err(|e| e.to_string())?;
    compile(&script).map_err(|e| e.to_string())
}

fn compile_handler(handler: &ast::Handler) -> Result<Handler, CompileError> {
    let mut compiler = Compiler {
        chunk: Chunk::default(),
        loops: Vec::new(),
        line: handler.line,
        hidden: 0,
    };
    compiler.body(&handler.body)?;
    // Every handler ends by leaving, whether or not the author said so.
    compiler.chunk.emit(Instruction::ReturnNothing);

    Ok(Handler {
        kind: handler.kind,
        name: handler.name.clone(),
        params: handler.params.clone(),
        chunk: std::sync::Arc::new(compiler.chunk),
        line: handler.line,
    })
}

/// A loop being compiled, and the exits waiting to be pointed at its end.
struct Loop {
    breaks: Vec<Address>,
}

struct Compiler {
    chunk: Chunk,
    loops: Vec<Loop>,
    /// The line most recently seen, for error messages and statement markers.
    line: u32,
    /// How many hidden variables have been handed out, so each loop gets one
    /// nobody else is using.
    hidden: usize,
}

type CResult<T> = Result<T, CompileError>;

impl Compiler {
    fn error<T>(&self, message: impl Into<String>) -> CResult<T> {
        Err(CompileError {
            message: message.into(),
            line: self.line,
        })
    }

    fn body(&mut self, body: &[Statement]) -> CResult<()> {
        for statement in body {
            self.statement(statement)?;
        }
        Ok(())
    }

    fn statement(&mut self, statement: &Statement) -> CResult<()> {
        // The line travels with the statement, so an error can say where it
        // happened rather than naming the top of the handler every time.
        self.line = statement.line;
        self.chunk.emit(Instruction::Statement { line: statement.line });

        match &statement.kind {
            Stmt::Put {
                value,
                into: Target::Variable(name),
            } => {
                self.expression(value)?;
                let name = self.chunk.intern(name);
                self.chunk.emit(Instruction::Store(name));
                self.chunk.emit(Instruction::Pop);
            }
            Stmt::Put {
                value,
                into: Target::Property { name, of },
            } => {
                // The same instructions `set` produces: one way of writing a
                // property, whichever way it was said.
                self.expression(of)?;
                self.expression(value)?;
                let name = self.chunk.intern(&name.to_lowercase());
                self.chunk.emit(Instruction::StoreProperty(name));
            }
            Stmt::Get(Fetch::Value(value)) => {
                self.expression(value)?;
                // `get` puts its answer in `it`, which is what makes the next
                // line able to say `it` at all.
                let it = self.chunk.intern("it");
                self.chunk.emit(Instruction::Store(it));
                self.chunk.emit(Instruction::Pop);
            }
            Stmt::Get(Fetch::From { verb, args }) => {
                let count = self.arguments(args)?;
                let verb = self.chunk.intern(&verb.to_lowercase());
                self.chunk.emit(Instruction::Fetch { verb, args: count });
            }
            Stmt::Set { property, of, to } => {
                // Object first, then value, so the VM pops them in the order
                // it wants them.
                self.expression(of)?;
                self.expression(to)?;
                let name = self.chunk.intern(&property.to_lowercase());
                self.chunk.emit(Instruction::StoreProperty(name));
            }
            Stmt::Do { verb, args } => {
                let count = self.arguments(args)?;
                let verb = self.chunk.intern(&verb.to_lowercase());
                self.chunk.emit(Instruction::Do { verb, args: count });
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
            } => self.if_statement(condition, then_body, else_body)?,
            Stmt::Repeat { kind, body } => self.repeat(kind, body)?,
            Stmt::ExitRepeat => {
                if self.loops.is_empty() {
                    return self.error("\"exit repeat\" is only meaningful inside a repeat");
                }
                let at = self.chunk.emit(Instruction::Jump(0));
                self.loops
                    .last_mut()
                    .expect("checked just above")
                    .breaks
                    .push(at);
            }
            // Leaving a handler by name and leaving it plainly are the same
            // act: there is only ever one handler running in this frame.
            Stmt::ExitHandler(_) => {
                self.chunk.emit(Instruction::ReturnNothing);
            }
            Stmt::Return(None) => {
                self.chunk.emit(Instruction::ReturnNothing);
            }
            Stmt::Return(Some(value)) => {
                self.expression(value)?;
                self.chunk.emit(Instruction::Return);
            }
        }
        Ok(())
    }

    fn arguments(&mut self, args: &[Expr]) -> CResult<u8> {
        if args.len() > MAX_ARGS {
            return self.error(format!(
                "that is {} arguments, and no more than {MAX_ARGS} are allowed",
                args.len()
            ));
        }
        for arg in args {
            self.expression(arg)?;
        }
        Ok(args.len() as u8)
    }

    fn if_statement(
        &mut self,
        condition: &Expr,
        then_body: &[Statement],
        else_body: &[Statement],
    ) -> CResult<()> {
        self.expression(condition)?;
        let skip_then = self.chunk.emit(Instruction::JumpIfFalse(0));
        self.body(then_body)?;

        if else_body.is_empty() {
            let here = self.chunk.here();
            self.chunk.patch(skip_then, here);
            return Ok(());
        }

        let skip_else = self.chunk.emit(Instruction::Jump(0));
        let else_start = self.chunk.here();
        self.chunk.patch(skip_then, else_start);
        self.body(else_body)?;
        let here = self.chunk.here();
        self.chunk.patch(skip_else, here);
        Ok(())
    }

    /// A hidden variable of its own for one loop.
    ///
    /// Every counted loop used to share one slot called `repeat limit`, and a
    /// loop inside another wrote its own limit into it. The outer loop then
    /// finished against the inner one's number — and because the inner limit
    /// was usually *smaller*, the outer loop ended early and silently, having
    /// simply decided it was done. A script drawing a board inside a loop over
    /// two players drew one board.
    ///
    /// The space in the name is what keeps these out of a script's reach:
    /// `repeat` is a word, `repeat limit 3` is not something anybody can
    /// write. The number is per compiled loop, so nesting to any depth is
    /// fine, and a handler called again gets a fresh frame of variables and so
    /// a fresh set of these.
    fn hidden_name(&mut self, what: &str) -> usize {
        let n = self.hidden;
        self.hidden += 1;
        self.chunk.intern(&format!("{what} {n}"))
    }

    fn repeat(&mut self, kind: &RepeatKind, body: &[Statement]) -> CResult<()> {
        self.loops.push(Loop { breaks: Vec::new() });

        let result = match kind {
            RepeatKind::Forever => self.repeat_forever(body),
            RepeatKind::While(c) => self.repeat_conditional(c, body, false),
            RepeatKind::Until(c) => self.repeat_conditional(c, body, true),
            RepeatKind::Times(n) => self.repeat_times(n, body),
            RepeatKind::With { name, from, to } => self.repeat_with(name, from, to, body),
        };

        let finished = self.loops.pop().expect("pushed just above");
        let end = self.chunk.here();
        for at in finished.breaks {
            self.chunk.patch(at, end);
        }
        result
    }

    fn repeat_forever(&mut self, body: &[Statement]) -> CResult<()> {
        let top = self.chunk.here();
        self.body(body)?;
        self.chunk.emit(Instruction::Jump(top));
        Ok(())
    }

    fn repeat_conditional(&mut self, condition: &Expr, body: &[Statement], until: bool) -> CResult<()> {
        let top = self.chunk.here();
        self.expression(condition)?;
        if until {
            // `repeat until X` is `repeat while not X`, and saying so here
            // means the VM needs only one kind of conditional jump.
            self.chunk.emit(Instruction::Unary(ast::UnOp::Not));
        }
        let leave = self.chunk.emit(Instruction::JumpIfFalse(0));
        self.body(body)?;
        self.chunk.emit(Instruction::Jump(top));
        let end = self.chunk.here();
        self.chunk.patch(leave, end);
        Ok(())
    }

    fn repeat_times(&mut self, times: &Expr, body: &[Statement]) -> CResult<()> {
        // A hidden counter, named so that no variable of a script's own can
        // collide with it — `repeat` is spelled without a space — and numbered
        // so that no *other loop* can either. See `hidden_name`.
        let counter = self.hidden_name("repeat counter");
        self.expression(times)?;
        self.chunk.emit(Instruction::Store(counter));
        self.chunk.emit(Instruction::Pop);

        let top = self.chunk.here();
        self.chunk.emit(Instruction::Load(counter));
        self.chunk.emit(Instruction::PushNumber(0.0));
        self.chunk.emit(Instruction::Binary(ast::BinOp::Greater));
        let leave = self.chunk.emit(Instruction::JumpIfFalse(0));

        self.body(body)?;

        self.chunk.emit(Instruction::Load(counter));
        self.chunk.emit(Instruction::PushNumber(1.0));
        self.chunk.emit(Instruction::Binary(ast::BinOp::Subtract));
        self.chunk.emit(Instruction::Store(counter));
        self.chunk.emit(Instruction::Pop);
        self.chunk.emit(Instruction::Jump(top));

        let end = self.chunk.here();
        self.chunk.patch(leave, end);
        Ok(())
    }

    fn repeat_with(&mut self, name: &str, from: &Expr, to: &Expr, body: &[Statement]) -> CResult<()> {
        let variable = self.chunk.intern(name);
        // The limit is worked out once, so changing what it was computed from
        // partway through does not move the finishing line. Numbered, so that
        // a loop inside this one does not move it either.
        let limit = self.hidden_name("repeat limit");

        self.expression(from)?;
        self.chunk.emit(Instruction::Store(variable));
        self.chunk.emit(Instruction::Pop);
        self.expression(to)?;
        self.chunk.emit(Instruction::Store(limit));
        self.chunk.emit(Instruction::Pop);

        let top = self.chunk.here();
        self.chunk.emit(Instruction::Load(variable));
        self.chunk.emit(Instruction::Load(limit));
        self.chunk.emit(Instruction::Binary(ast::BinOp::AtMost));
        let leave = self.chunk.emit(Instruction::JumpIfFalse(0));

        self.body(body)?;

        self.chunk.emit(Instruction::Load(variable));
        self.chunk.emit(Instruction::PushNumber(1.0));
        self.chunk.emit(Instruction::Binary(ast::BinOp::Add));
        self.chunk.emit(Instruction::Store(variable));
        self.chunk.emit(Instruction::Pop);
        self.chunk.emit(Instruction::Jump(top));

        let end = self.chunk.here();
        self.chunk.patch(leave, end);
        Ok(())
    }

    fn expression(&mut self, expression: &Expr) -> CResult<()> {
        match expression {
            Expr::Number(n) => {
                self.chunk.emit(Instruction::PushNumber(*n));
            }
            Expr::Text(t) => {
                let at = self.chunk.intern(t);
                self.chunk.emit(Instruction::PushText(at));
            }
            Expr::Dbref(d) => {
                self.chunk.emit(Instruction::PushDbref(*d));
            }
            Expr::Name(name) => {
                let at = self.chunk.intern(&name.to_lowercase());
                self.chunk.emit(Instruction::Load(at));
            }
            Expr::Property { name, of } => {
                self.expression(of)?;
                let at = self.chunk.intern(&name.to_lowercase());
                self.chunk.emit(Instruction::LoadProperty(at));
            }
            Expr::Call { name, args } => {
                let count = self.arguments(args)?;
                let at = self.chunk.intern(&name.to_lowercase());
                self.chunk.emit(Instruction::Call { name: at, args: count });
            }
            Expr::Binary { op, left, right } => {
                self.expression(left)?;
                self.expression(right)?;
                self.chunk.emit(Instruction::Binary(*op));
            }
            Expr::Unary { op, operand } => {
                self.expression(operand)?;
                self.chunk.emit(Instruction::Unary(*op));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_fault_says_which_line_rather_than_burying_it_in_a_sentence() {
        // `build` flattens the position into prose, which is right for telling
        // somebody at a terminal and useless to an editor that wants to point
        // at the line.
        let broken = "on double_click\n  repeat with i = 1 to\nend double_click\n";
        let fault = check(broken).expect("that should not compile");
        assert_eq!(fault.line, 2, "{fault:?}");
        assert!(!fault.message.is_empty());
    }

    #[test]
    fn a_script_that_compiles_has_no_fault() {
        assert!(check("on double_click\n  tell the actor \"hello\"\nend double_click\n").is_none());
    }

    #[test]
    fn check_and_build_agree_about_what_is_good() {
        // An editor that marked a script good which `@program` then refused
        // would be worse than one with no checking at all.
        for source in [
            "on a\n  say \"x\"\nend a\n",
            "on a\n  repeat with i = 1 to\nend a\n",
            "this is not a script at all",
            "",
        ] {
            assert_eq!(
                check(source).is_none(),
                build(source).is_ok(),
                "they disagree about {source:?}"
            );
        }
    }
    use super::*;
    use super::super::bytecode::disassemble;

    /// Compile a script written outside any handler, and disassemble it.
    fn asm(source: &str) -> String {
        let program = build(source).expect("should compile");
        disassemble(&program.handlers[0].chunk)
    }

    /// The instruction names only, in order, for asserting shape compactly.
    fn ops(source: &str) -> Vec<String> {
        asm(source)
            .lines()
            .map(|l| {
                l.split_whitespace()
                    .skip(1)
                    .take(1)
                    .collect::<Vec<_>>()
                    .join("")
            })
            .collect()
    }

    /// The disassembly as a list of lines, with the addresses trimmed off the
    /// front — easier to write down and easier to read when it fails.
    fn lines(source: &str) -> Vec<String> {
        asm(source)
            .lines()
            .map(|l| l.split_at(6).1.trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_command_pushes_its_arguments_then_does_it() {
        assert_eq!(
            lines(r#"say "hello""#),
            vec![
                "statement           line 1",
                "push                \"hello\"",
                "do                  say (1)",
                "return-nothing",
            ]
        );
    }

    #[test]
    fn every_statement_is_marked_for_the_scheduler() {
        // The budget is counted in statements, so there must be one marker per
        // statement and no more.
        let ops = ops("say \"a\"\nsay \"b\"\nsay \"c\"");
        assert_eq!(ops.iter().filter(|o| *o == "statement").count(), 3);
    }

    #[test]
    fn a_statement_marker_carries_the_line_it_came_from() {
        assert!(asm("say \"a\"").contains("line 1"));
    }

    #[test]
    fn constants_are_kept_once_each() {
        // So a handler mentioning `the actor` twenty times carries it once.
        let program = build("say \"hello\"\nsay \"hello\"\nsay \"hello\"").unwrap();
        let chunk = &program.handlers[0].chunk;
        assert_eq!(chunk.constants.iter().filter(|c| *c == "hello").count(), 1);
    }

    #[test]
    fn arithmetic_compiles_to_the_order_it_is_worked_out_in() {
        assert_eq!(
            ops("put 1 + 2 * 3 into x"),
            vec![
                "statement", "push", "push", "push", "binary", "binary", "store", "pop",
                "return-nothing"
            ]
        );
    }

    #[test]
    fn put_stores_and_leaves_nothing_behind() {
        // A statement must not leave anything on the stack, or a long loop
        // would grow it without limit.
        let ops = ops("put 5 into count");
        assert_eq!(ops.last().unwrap(), "return-nothing");
        assert!(ops.contains(&"pop".to_string()));
    }

    #[test]
    fn get_puts_its_answer_into_it() {
        let asm = asm("get the name of me");
        assert!(asm.contains("property            name"), "{asm}");
        assert!(asm.contains("store               it"), "{asm}");
    }

    #[test]
    fn a_fetching_verb_is_compiled_as_one() {
        let asm = asm(r#"get http "https://example.com""#);
        assert!(asm.contains("fetch               http (1)"), "{asm}");
    }

    #[test]
    fn a_property_loads_its_object_first() {
        assert_eq!(
            ops("say the name of the actor"),
            vec!["statement", "load", "property", "do", "return-nothing"]
        );
    }

    #[test]
    fn setting_a_property_pushes_the_object_then_the_value() {
        let asm = asm(r#"set the name of me to "Lamp""#);
        let lines: Vec<&str> = asm.lines().collect();
        assert!(lines[1].contains("load                me"), "{asm}");
        assert!(lines[2].contains("push                \"Lamp\""), "{asm}");
        assert!(lines[3].contains("set-property        name"), "{asm}");
    }

    #[test]
    fn an_if_jumps_over_its_body_when_false() {
        assert_eq!(
            lines("if a then\n  say \"yes\"\nend if"),
            vec![
                "statement           line 1",
                "load                a",
                // Past the whole then-branch, landing on what follows it.
                "jump-if-false       6",
                // The inner statement reports its own line, not the if's.
                "statement           line 2",
                "push                \"yes\"",
                "do                  say (1)",
                "return-nothing",
            ]
        );
    }

    #[test]
    fn an_if_with_an_else_jumps_over_the_other_branch() {
        let asm = asm("if a then\n  say \"yes\"\nelse\n  say \"no\"\nend if");
        // The then-branch ends with a jump past the else.
        assert!(asm.contains("jump                10"), "{asm}");
        assert!(asm.contains("jump-if-false       7"), "{asm}");
    }

    #[test]
    fn a_repeat_while_tests_before_each_turn() {
        let asm = asm("repeat while a\n  say \"x\"\nend repeat");
        assert!(asm.contains("jump-if-false"), "{asm}");
        // And loops back to the test, not to the body.
        assert!(asm.contains("jump                1"), "{asm}");
    }

    #[test]
    fn a_repeat_until_is_a_while_with_the_test_turned_round() {
        // So the VM needs only one kind of conditional jump.
        let asm = asm("repeat until a\n  say \"x\"\nend repeat");
        assert!(asm.contains("not"), "{asm}");
        assert!(asm.contains("jump-if-false"), "{asm}");
    }

    #[test]
    fn a_counted_repeat_counts_down_in_a_hidden_variable() {
        let asm = asm("repeat 3 times\n  say \"x\"\nend repeat");
        // Named with a space, so no variable a script could write can collide.
        assert!(asm.contains("repeat counter"), "{asm}");
        assert!(asm.contains("binary              -"), "{asm}");
    }

    #[test]
    fn a_repeat_with_works_out_its_limit_once() {
        // Or changing what the limit was computed from partway through would
        // move the finishing line.
        let asm = asm("repeat with i = 1 to n\n  say i\nend repeat");
        assert!(asm.contains("store               repeat limit"), "{asm}");
        assert_eq!(asm.matches("load                n").count(), 1, "{asm}");
    }

    #[test]
    fn exit_repeat_jumps_past_the_end_of_the_loop() {
        let asm = asm("repeat\n  exit repeat\nend repeat");
        let end = asm.lines().count() - 1;
        assert!(asm.contains(&format!("jump                {end}")), "{asm}");
    }

    #[test]
    fn exit_repeat_from_the_inner_loop_leaves_only_that_one() {
        let asm = asm(
            "repeat with i = 1 to 2\n  repeat with j = 1 to 2\n    exit repeat\n  end repeat\n  say i\nend repeat",
        );
        // The say survives the inner exit, so the outer loop still runs it.
        assert!(asm.contains("do                  say (1)"), "{asm}");
    }

    #[test]
    fn exit_repeat_outside_a_loop_is_refused() {
        let err = build("exit repeat").unwrap_err();
        assert!(err.contains("only meaningful inside a repeat"), "{err}");
    }

    #[test]
    fn a_handler_always_ends_by_leaving() {
        // Whether or not the author said so, so the VM never runs off the end.
        for source in ["say \"x\"", "return 1", "exit"] {
            let program = build(source).unwrap();
            let last = program.handlers[0].chunk.code.last().unwrap();
            assert!(
                matches!(last, Instruction::ReturnNothing),
                "{source}: {last:?}"
            );
        }
    }

    #[test]
    fn handlers_keep_their_names_and_parameters() {
        let program = build(
            "on arrive\n  say \"hi\"\nend arrive\n\nfunction toll amount\n  return amount\nend toll",
        )
        .unwrap();
        assert_eq!(program.handlers.len(), 2);
        assert_eq!(program.events(), vec!["arrive"]);

        let toll = program.handler(ast::HandlerKind::Function, "toll").unwrap();
        assert_eq!(toll.params, vec!["amount"]);
    }

    #[test]
    fn compiling_is_stable() {
        // The same source must always give the same instructions, or two
        // servers replaying the same world would not agree.
        let source = "on arrive\n  say \"hello\" && the name of the actor\nend arrive";
        assert_eq!(build(source).unwrap(), build(source).unwrap());
    }

    #[test]
    fn every_jump_lands_somewhere_real() {
        // An unpatched jump would send the VM to instruction zero and loop.
        let sources = [
            "if a then\n say \"x\"\nend if",
            "if a then\n say \"x\"\nelse\n say \"y\"\nend if",
            "repeat while a\n say \"x\"\nend repeat",
            "repeat until a\n say \"x\"\nend repeat",
            "repeat 3 times\n say \"x\"\nend repeat",
            "repeat with i = 1 to 3\n say i\nend repeat",
            "repeat\n exit repeat\nend repeat",
            "repeat\n if a then exit repeat\nend repeat",
        ];
        for source in sources {
            let program = build(source).unwrap();
            let chunk = &program.handlers[0].chunk;
            for (at, instruction) in chunk.code.iter().enumerate() {
                if let Instruction::Jump(target) | Instruction::JumpIfFalse(target) = instruction {
                    assert!(
                        *target <= chunk.len(),
                        "{source}: jump at {at} goes to {target}, past the end"
                    );
                    assert!(
                        !(*target == 0 && at > 0),
                        "{source}: jump at {at} was never patched"
                    );
                }
                assert!(
                    !matches!(instruction, Instruction::BreakPlaceholder),
                    "{source}: a break was left unpatched"
                );
            }
        }
    }

    // ---- The samples from the design ----

    #[test]
    fn the_arrival_handler_from_the_design_compiles() {
        let program = build(
            "on arrive\n  wait 2 seconds\n  say \"Welcome,\" && the name of the actor\nend arrive",
        )
        .unwrap();
        let asm = disassemble(&program.handlers[0].chunk);
        assert!(asm.contains("do                  wait (2)"), "{asm}");
        assert!(asm.contains("binary              &&"), "{asm}");
        assert!(asm.contains("property            name"), "{asm}");
    }

    #[test]
    fn the_function_from_the_design_compiles() {
        let program = build(
            "function toll amount\n  if the wealth of the actor < amount then return \"no\"\n  return \"yes\"\nend toll",
        )
        .unwrap();
        let asm = disassemble(&program.handlers[0].chunk);
        assert!(asm.contains("binary              <"), "{asm}");
        assert_eq!(asm.matches("return\n").count(), 2, "{asm}");
    }

    #[test]
    fn the_loop_from_the_design_compiles_and_is_walkable() {
        let asm = asm(
            "repeat with i = 1 to 5\n  put i into count\n  if count > 3 then exit repeat\nend repeat",
        );
        assert!(asm.contains("store               i"), "{asm}");
        assert!(asm.contains("store               count"), "{asm}");
        assert!(asm.contains("binary              >"), "{asm}");
    }

    #[test]
    fn a_script_with_no_statements_compiles_to_nothing_much() {
        let program = build("on arrive\nend arrive").unwrap();
        assert_eq!(
            program.handlers[0].chunk.code,
            vec![Instruction::ReturnNothing]
        );
    }

    #[test]
    fn a_parse_failure_is_reported_rather_than_compiled() {
        let err = build("put 5 count").unwrap_err();
        assert!(err.contains("into"), "{err}");
    }
}
