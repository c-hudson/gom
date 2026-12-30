//! Sharing the machine out between scripts.
//!
//! Every ready script gets a slice in turn, and the size of the slice comes
//! from its owner's profile: the best priority buys [`TOP_SPEED`] statements
//! a turn and the slowest a tenth of that. Turns go round and round within a
//! tick until the tick's whole budget is spent or nothing is left to run — so
//! on a quiet server one script may use the entire budget, under load the
//! shares stay in proportion to priority, and a script that never finishes
//! delays the others by one slice per pass and starves nobody.
//!
//! Two things are deliberately *not* here. Interactive commands — connecting,
//! speaking, moving — never enter this queue at all; they run straight against
//! the world lock, which is what keeps ordinary play answering promptly however
//! much scripting is going on. And the tick itself is bounded, so even a
//! thousand ready scripts cannot make one tick take unbounded time.

use std::collections::VecDeque;
use std::time::Instant;

use super::net::RequestId;
use super::value::Value;
use super::vm::{Host, Limits, Outcome, Vm};
use crate::db::object::Dbref;

/// A running script's identifier.
pub type Pid = u64;

/// Slowest priority, and the number a budget is subtracted from.
///
/// The arithmetic is here rather than spelled out at the call site so there is
/// one place to look when someone asks what a priority means.
pub const SLOWEST: u8 = 10;

/// What the best priority is worth per 100 ms tick.
///
/// This was ten, and ten was picked out of caution rather than out of
/// measurement. The measurement, when it was finally taken, said the caution
/// was misplaced: five hundred scripts looping flat out cost **0.26 ms** of a
/// 100 ms tick, and `max_ops_per_tick` — twenty thousand statements, about
/// 1.7 ms — bounds the whole scheduler at under two per cent of one core
/// whatever this number is. The cap is what protects the server; this only
/// decides how much of that cap a single script may take at a time.
///
/// At ten, a script could do a hundred statements a second, and anything that
/// had to *draw* something — a board of sixty-four squares, a list of any
/// length — took seconds to do it. That is not a language limit, it is this
/// constant, and it was costing far more than it was buying.
///
/// Raising it does not raise the ceiling, so it cannot make the server slower
/// in the worst case. Since the tick became work-conserving it does not cap a
/// script's speed either — slices go round until the tick's budget is spent —
/// so all this decides is *granularity*: how much one script does before the
/// next ready one gets a turn.
pub const TOP_SPEED: u32 = 100;

/// How many statements a priority is worth per turn.
///
/// Priority 1 gets [`TOP_SPEED`], priority 10 a tenth of it, and the rest in
/// between — the same shape the numbers have always had, ten times larger.
/// Never zero: a priority that bought nothing would be a script that never
/// ran, which is not what the slowest setting is supposed to mean.
pub fn budget_for(priority: u8) -> u32 {
    budget_at(priority, TOP_SPEED)
}

/// The same, with the best priority worth `top` rather than [`TOP_SPEED`] —
/// which is what the server's `script.top_speed` setting changes.
pub fn budget_at(priority: u8, top: u32) -> u32 {
    let priority = priority.clamp(1, SLOWEST) as u32;
    let share = (SLOWEST as u32 + 1 - priority) * top / SLOWEST as u32;
    share.max(1)
}

/// The longest one tick may hold the world.
///
/// The statement budget is the working bound; this is the emergency one. The
/// world is locked while a tick runs, and a statement is not a fixed cost —
/// most are nanoseconds, but one that reaches into the world is microseconds —
/// so twenty thousand of the heavy kind could hold every typed command for
/// tens of milliseconds. Ten is short enough that nobody notices and long
/// enough that the full budget of *ordinary* statements fits comfortably.
pub const MOST_HELD: std::time::Duration = std::time::Duration::from_millis(10);

/// What a process is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Waiting only for its turn.
    Ready,
    /// Asked to wait, and not due yet.
    Sleeping { until: Instant },
    /// Waiting for an answer from outside.
    Blocked { request: RequestId },
    Finished,
    Failed(String),
}

/// One running script.
pub struct Process {
    pub pid: Pid,
    /// The object whose script this is — what `me` means inside it.
    pub object: Dbref,
    /// Whose profile governs it, which is where its priority comes from.
    pub owner: Dbref,
    /// Who set it off, if anyone — what `the actor` means inside it.
    ///
    /// Carried by the process rather than set on the host, because a host is
    /// built fresh every tick and a script outlives many of them.
    pub actor: Dbref,
    /// The connection that set it off, when a person did it from one: the
    /// window a double-click or a button came in on. Carried for the same
    /// reason as `actor` — so that a script which says `quit` finishes with
    /// the one window the person used, not every window they have open, the
    /// way typing `quit` in that window would.
    pub origin: Option<u64>,
    /// What set it going, for reporting.
    pub event: String,
    pub priority: u8,
    pub state: State,
    vm: Vm,
}

impl Process {
    pub fn statements_used(&self) -> u64 {
        self.vm.statements_used()
    }

    pub fn line(&self) -> u32 {
        self.vm.line()
    }
}

/// Bounds on a whole tick.
#[derive(Debug, Clone, Copy)]
pub struct TickLimits {
    /// Statements run across every script in one tick.
    ///
    /// Without this a thousand ready scripts would make one tick take a
    /// thousand slices, and the world would stutter however small each slice is.
    pub statements_per_tick: u32,
    /// Scripts one object may have queued at once.
    pub per_object: usize,
    /// What the best priority is worth per tick; see [`TOP_SPEED`].
    pub top_speed: u32,
    /// The bounds each script runs under, other than its slice, which comes
    /// from its priority. See [`Limits`].
    pub instructions_per_statement: u64,
    pub instructions_total: u64,
    pub depth: usize,
}

impl Default for TickLimits {
    fn default() -> Self {
        let each = Limits::default();
        TickLimits {
            statements_per_tick: 20_000,
            per_object: 64,
            top_speed: TOP_SPEED,
            instructions_per_statement: each.instructions_per_statement,
            instructions_total: each.instructions_total,
            depth: each.depth,
        }
    }
}

/// What one tick did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// Scripts given a slice.
    pub ran: usize,
    pub finished: usize,
    pub failed: usize,
    /// Scripts still ready when the tick's budget ran out.
    pub deferred: usize,
    pub statements: u32,
    /// What went wrong, for the log.
    pub failures: Vec<(Pid, String)>,
}

/// Why a script could not be started.
#[derive(Debug, Clone, PartialEq)]
pub enum SpawnError {
    /// The script has no handler for that event, which is not an error so much
    /// as nothing to do.
    NoSuchHandler,
    /// That object already has as many scripts queued as it is allowed.
    TooManyQueued { object: Dbref, limit: usize },
}

/// The queue of running scripts.
pub struct Scheduler {
    /// In the order they will next be given a slice.
    processes: VecDeque<Process>,
    /// Scripts waiting for a time to come, soonest first.
    ///
    /// Kept apart from the run queue so that a thousand sleeping scripts cost
    /// nothing at all: a tick looks at the front of this list, and if that one
    /// is not due yet, none of them are.
    sleeping: Vec<Process>,
    /// Scripts waiting for an answer from outside, by request.
    blocked: std::collections::HashMap<RequestId, Process>,
    next_pid: Pid,
    limits: TickLimits,
}

impl Default for Scheduler {
    fn default() -> Self {
        Scheduler::new(TickLimits::default())
    }
}

impl Scheduler {
    pub fn new(limits: TickLimits) -> Self {
        Scheduler {
            processes: VecDeque::new(),
            sleeping: Vec::new(),
            blocked: std::collections::HashMap::new(),
            next_pid: 1,
            limits,
        }
    }

    /// Every script: running, sleeping, or waiting on the outside world.
    pub fn len(&self) -> usize {
        self.processes.len() + self.sleeping.len() + self.blocked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.processes.is_empty() && self.sleeping.is_empty() && self.blocked.is_empty()
    }

    /// How many are waiting for an answer from outside.
    pub fn blocked(&self) -> usize {
        self.blocked.len()
    }

    /// How many are waiting for their turn rather than for a time.
    pub fn ready(&self) -> usize {
        self.processes.len()
    }

    pub fn asleep(&self) -> usize {
        self.sleeping.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Process> {
        self.processes
            .iter()
            .chain(self.sleeping.iter())
            .chain(self.blocked.values())
    }

    pub fn get(&self, pid: Pid) -> Option<&Process> {
        self.iter().find(|p| p.pid == pid)
    }

    /// How many scripts an object currently has queued.
    pub fn queued_for(&self, object: Dbref) -> usize {
        self.iter().filter(|p| p.object == object).count()
    }

    /// Put a prepared script into the queue.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        &mut self,
        object: Dbref,
        owner: Dbref,
        actor: Dbref,
        origin: Option<u64>,
        event: impl Into<String>,
        priority: u8,
        vm: Vm,
    ) -> Result<Pid, SpawnError> {
        if self.queued_for(object) >= self.limits.per_object {
            return Err(SpawnError::TooManyQueued {
                object,
                limit: self.limits.per_object,
            });
        }
        let pid = self.next_pid;
        self.next_pid += 1;
        self.processes.push_back(Process {
            pid,
            object,
            owner,
            actor,
            origin,
            event: event.into(),
            priority,
            state: State::Ready,
            vm,
        });
        Ok(pid)
    }

    /// Change the limits, for scripts started from now on and for the next
    /// tick. What is already running keeps the bounds it was started with.
    pub fn set_limits(&mut self, limits: TickLimits) {
        self.limits = limits;
    }

    /// The limits a script of this priority runs under on this server.
    pub fn limits(&self, priority: u8) -> Limits {
        Limits {
            statements_per_slice: budget_at(priority, self.limits.top_speed),
            instructions_per_statement: self.limits.instructions_per_statement,
            instructions_total: self.limits.instructions_total,
            depth: self.limits.depth,
        }
    }

    /// The limits a script of this priority runs under by default.
    pub fn limits_for(priority: u8) -> Limits {
        Limits {
            statements_per_slice: budget_for(priority),
            ..Limits::default()
        }
    }

    /// Stop a script, wherever it is waiting.
    pub fn kill(&mut self, pid: Pid) -> bool {
        let before = self.len();
        self.processes.retain(|p| p.pid != pid);
        self.sleeping.retain(|p| p.pid != pid);
        self.blocked.retain(|_, p| p.pid != pid);
        self.len() != before
    }

    /// Every object that has a script anywhere in here, each named once.
    ///
    /// For finding the ones whose object has since been destroyed. Asked for as
    /// a list rather than answered with a predicate because the answer is read
    /// against the world, and the world and the scheduler are two fields that
    /// cannot both be borrowed at once from the thing that holds them.
    pub fn objects(&self) -> Vec<Dbref> {
        let mut seen: Vec<Dbref> = self
            .processes
            .iter()
            .chain(self.sleeping.iter())
            .chain(self.blocked.values())
            .map(|p| p.object)
            .collect();
        seen.sort_by_key(|d| d.as_i64());
        seen.dedup();
        seen
    }

    /// Stop every script belonging to an object.
    pub fn kill_for(&mut self, object: Dbref) -> usize {
        let before = self.len();
        self.processes.retain(|p| p.object != object);
        self.sleeping.retain(|p| p.object != object);
        self.blocked.retain(|_, p| p.object != object);
        before - self.len()
    }

    /// Hand a waiting script the answer it asked for, and let it run again.
    ///
    /// An answer for a request nobody is waiting on is dropped: the script was
    /// killed while the far end was thinking, which is not an error.
    pub fn deliver(&mut self, request: RequestId, answer: Result<String, String>) -> bool {
        let Some(mut process) = self.blocked.remove(&request) else {
            return false;
        };
        // A failure lands in `it` as text, so a script can look at what went
        // wrong instead of simply stopping. Whether that matters is the
        // script's business, not the server's.
        let value = match answer {
            Ok(body) => Value::Text(body),
            Err(why) => Value::Text(why),
        };
        process.vm.deliver(value);
        process.state = State::Ready;
        self.processes.push_back(process);
        true
    }

    /// Move every script whose time has come back into the run queue.
    fn wake(&mut self, now: Instant) {
        // Sorted soonest first, so the moment one is not due, none are.
        while let Some(first) = self.sleeping.first() {
            let State::Sleeping { until } = first.state else {
                // Only a sleeping script belongs here; anything else is put
                // back to run rather than left where it cannot be reached.
                let awake = self.sleeping.remove(0);
                self.processes.push_back(awake);
                continue;
            };
            if now < until {
                return;
            }
            let mut awake = self.sleeping.remove(0);
            awake.state = State::Ready;
            self.processes.push_back(awake);
        }
    }

    /// Park a script until its time comes.
    fn sleep(&mut self, mut process: Process, until: Instant) {
        process.state = State::Sleeping { until };
        let at = self
            .sleeping
            .partition_point(|p| match p.state {
                State::Sleeping { until: theirs } => theirs <= until,
                _ => true,
            });
        self.sleeping.insert(at, process);
    }

    /// Share the tick out among the ready scripts.
    ///
    /// Slices go round in passes — one priority-sized slice each per pass —
    /// until nothing is ready or the tick's budget is spent. The passes are
    /// what keeps this fair *and* fast at once: under contention every ready
    /// script advances by its share each pass, so the shares stay proportional
    /// to priority, and on a quiet server one script simply takes pass after
    /// pass until the whole budget is its own. It used to be one slice per
    /// tick flat, which left 99% of every tick unspent and made a board that
    /// took a thousand statements to draw take seconds to appear.
    pub fn tick(&mut self, host: &mut dyn Host) -> Report {
        self.tick_at(host, Instant::now())
    }

    pub fn tick_at(&mut self, host: &mut dyn Host, now: Instant) -> Report {
        let budget = self.limits.statements_per_tick;
        self.tick_capped(host, now, budget, Instant::now() + MOST_HELD)
    }

    /// The same, with the budget and the deadline in the caller's hands.
    ///
    /// For the hub, which runs a *chain* of these when scripts send events to
    /// each other and needs the whole chain — not each link — bounded by one
    /// tick's budget and one deadline, because the world is locked for all of
    /// it.
    ///
    /// `now` is the tick's one notion of the present: sleepers are woken
    /// against it once, at the top, and never again mid-tick, so a positive
    /// `wait` always crosses to a later tick however many passes this one
    /// makes. (A `wait 0` is due *at* `now`, so it may resume within the same
    /// chain — which is the closest thing this language has to a yield.)
    pub fn tick_capped(
        &mut self,
        host: &mut dyn Host,
        now: Instant,
        budget: u32,
        deadline: Instant,
    ) -> Report {
        let mut report = Report::default();
        let mut statements = 0u32;

        // Anything whose time has come rejoins the queue first, so it is
        // considered in this tick rather than the next.
        self.wake(now);

        // Pass after pass until the queue is empty or the budget is gone.
        // This terminates: every slice either consumes at least one statement
        // — a paused script pauses *at* a statement boundary, having run a
        // whole slice of at least one — or removes its process from the ready
        // queue, so each pass spends budget or shrinks the queue.
        'tick: loop {
            let ready = self.processes.len();
            if ready == 0 || statements >= budget {
                break;
            }
            for _ in 0..ready {
                let Some(mut process) = self.processes.pop_front() else {
                    break;
                };

                // The statement budget is the rule; the deadline is the
                // emergency behind it. Statements are usually far quicker
                // than the worst one can be — a slice of world-touching
                // statements costs real microseconds each — and the world is
                // locked while this runs, so a tick that trusted the count
                // alone could hold every typed command for tens of
                // milliseconds. Whoever was passed over keeps the front of
                // the queue and the next tick finishes the work.
                if statements >= budget || Instant::now() >= deadline {
                    process.state = State::Ready;
                    self.processes.push_front(process);
                    break 'tick;
                }

                process.state = State::Ready;
                let before = process.vm.statements_used();
                // Never more than the tick has left. Without this the cap is
                // only checked *between* slices, so one script could carry a
                // tick past it by most of a slice. The script keeps its
                // priority's slice; it simply cannot spend more of this tick
                // than the tick has.
                let room = budget.saturating_sub(statements);
                let full = process.vm.cap_next_slice(room);
                host.enter(process.object, process.owner, process.actor);
                host.acting_on(process.origin);
                let outcome = process.vm.run(host);
                process.vm.restore_slice(full);
                let used = (process.vm.statements_used() - before) as u32;
                statements += used;
                report.ran += 1;

                match outcome {
                    Outcome::Finished(_) => {
                        process.state = State::Finished;
                        report.finished += 1;
                    }
                    Outcome::Paused => {
                        self.processes.push_back(process);
                    }
                    Outcome::Waiting(how_long) => self.sleep(process, now + how_long),
                    Outcome::Blocked(request) => {
                        process.state = State::Blocked { request };
                        self.blocked.insert(request, process);
                    }
                    Outcome::Failed(e) => {
                        report.failed += 1;
                        report.failures.push((process.pid, e.to_string()));
                        process.state = State::Failed(e.to_string());
                    }
                }
            }
        }

        // Whoever is still in the ready queue was passed over for budget or
        // deadline; an emptied queue reads as nought here, which is the truth.
        report.deferred = self.processes.len();
        report.statements = statements;
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::ast::HandlerKind;
    use std::time::Duration;
    use crate::lang::compiler::build;
    use crate::lang::value::Value;
    use std::sync::Arc;

    /// A world that records who said what, and can be asked to pause.
    struct Recorder {
        said: Vec<(Dbref, String)>,
        current: Dbref,
        pause: Option<Duration>,
    }

    impl Default for Recorder {
        fn default() -> Self {
            Recorder {
                said: Vec::new(),
                // Not derived: `Dbref` has no Default, because #0 is a real
                // object and defaulting to it would blame the master room.
                current: Dbref::NOTHING,
                pause: None,
            }
        }
    }

    impl Host for Recorder {
        fn enter(&mut self, object: Dbref, _owner: Dbref, _actor: Dbref) {
            self.current = object;
        }

        fn perform(&mut self, verb: &str, args: &[Value]) -> Result<Value, String> {
            match verb {
                "say" => {
                    let text = args.first().map(Value::as_text).unwrap_or_default();
                    self.said.push((self.current, text));
                    Ok(Value::Nothing)
                }
                "wait" => {
                    let seconds = args.first().and_then(Value::as_number).unwrap_or(0.0);
                    self.pause = Some(Duration::from_secs_f64(seconds.max(0.0)));
                    Ok(Value::Nothing)
                }
                "fail" => Err("that cannot be done".into()),
                _ => Ok(Value::Nothing),
            }
        }

        fn property(&mut self, name: &str, _of: &Value) -> Result<Value, String> {
            Err(format!("there is no {name}"))
        }

        fn set_property(&mut self, _: &str, _: &Value, _: Value) -> Result<(), String> {
            Ok(())
        }

        fn word(&mut self, _: &str) -> Option<Value> {
            None
        }

        fn call(&mut self, _: &str, _: &[Value]) -> Option<Result<Value, String>> {
            None
        }

        fn take_pause(&mut self) -> Option<Duration> {
            self.pause.take()
        }
    }

    impl Recorder {
        /// What one object said, in order.
        fn from(&self, who: Dbref) -> Vec<&str> {
            self.said
                .iter()
                .filter(|(o, _)| *o == who)
                .map(|(_, t)| t.as_str())
                .collect()
        }
    }

    fn vm_for(source: &str, priority: u8) -> Vm {
        let program = Arc::new(build(source).expect("should compile"));
        Vm::start(
            program,
            HandlerKind::On,
            "",
            &[],
            Scheduler::limits_for(priority),
        )
        .expect("the nameless handler should exist")
    }

    fn spawn(sched: &mut Scheduler, object: i64, priority: u8, source: &str) -> Pid {
        let vm = vm_for(source, priority);
        sched
            .spawn(Dbref(object), Dbref::GOD, Dbref::NOTHING, None, "test", priority, vm)
            .expect("should spawn")
    }

    // ---- Budgets ----

    /// What a tick actually costs, before anything is made parallel.
    ///
    /// Measured before making anything parallel, and the answer was: do not.
    /// Five hundred scripts all looping flat out cost **0.26 ms** of a 100 ms
    /// tick in a release build, and 1.8 ms unoptimised. The cap in
    /// `max_ops_per_tick` — twenty thousand statements — is reached first
    /// either way, which bounds the scheduler at under two per cent of one
    /// core *by design*, however many scripts exist and however many cores the
    /// machine has. Threads would parallelise a sixtieth of a core.
    ///
    /// The assertion is deliberately loose. A tight one would fail whenever
    /// somebody else was compiling, and a test that fails for that is a test
    /// nobody trusts; this one catches a catastrophic regression and nothing
    /// smaller. The numbers are for reading, with
    /// `cargo test --bin gom what_a_tick_costs -- --nocapture`.
    #[test]
    fn what_a_tick_costs() {
        use std::time::Instant;

        for count in [1i64, 10, 100, 500] {
            let mut sched = Scheduler::default();
            // A script that never stops, which is the honest worst case: every
            // process wants its whole slice on every tick. The lifetime
            // instruction cap is lifted for the measurement — a
            // work-conserving tick runs a lone hot loop through a million
            // instructions in moments, and a bench whose subjects die halfway
            // through is measuring empty ticks.
            for object in 0..count {
                let program = Arc::new(build("repeat\n say \"x\"\nend repeat").expect("should compile"));
                let vm = Vm::start(
                    program,
                    HandlerKind::On,
                    "",
                    &[],
                    Limits {
                        instructions_total: u64::MAX,
                        ..Scheduler::limits_for(5)
                    },
                )
                .expect("the nameless handler should exist");
                sched
                    .spawn(Dbref(object), Dbref::GOD, Dbref::NOTHING, None, "test", 5, vm)
                    .expect("should spawn");
            }
            let mut host = Recorder::default();

            let start = Instant::now();
            let mut ticks = 0u64;
            let mut statements = 0u64;
            while start.elapsed() < std::time::Duration::from_millis(400) {
                let report = sched.tick(&mut host);
                statements += report.statements as u64;
                ticks += 1;
                // The recorder keeps every line; over thousands of ticks that
                // is the measurement's own memory, not the scheduler's.
                host.said.clear();
            }
            let elapsed = start.elapsed();
            let per_tick = elapsed.as_secs_f64() * 1000.0 / ticks as f64;
            println!(
                "{count:>4} scripts: {per_tick:>7.3} ms/tick, \
                 {:>9.0} statements/second",
                statements as f64 / elapsed.as_secs_f64()
            );
            assert!(ticks > 0, "nothing ran at all");
            assert!(statements > 0, "the scripts were scheduled but never ran");
            // Two hundred times the measured cost in a release build, and
            // roughly thirty times it unoptimised. Crossing this does not mean
            // "slower than it was"; it means something has gone very wrong.
            assert!(
                per_tick < 50.0,
                "{count} scripts took {per_tick:.1} ms of a 100 ms tick"
            );
        }
    }

    #[test]
    fn a_priority_buys_a_number_of_statements() {
        // The plan's arithmetic: 1 is fastest at ten a tick, 10 is slowest at one.
        assert_eq!(budget_for(1), TOP_SPEED);
        assert_eq!(budget_for(2), TOP_SPEED * 9 / 10);
        assert_eq!(budget_for(5), TOP_SPEED * 6 / 10);
        assert_eq!(budget_for(10), TOP_SPEED / 10);
        // The shape is what matters, not the size: better priority, more
        // statements, and never nothing at all.
        for p in 1..=SLOWEST {
            assert!(budget_for(p) >= 1, "priority {p} bought nothing");
            if p > 1 {
                assert!(budget_for(p - 1) > budget_for(p), "priority {p} is not ordered");
            }
        }
    }

    #[test]
    fn a_priority_outside_the_range_is_brought_back_into_it() {
        assert_eq!(budget_for(0), TOP_SPEED);
        assert_eq!(budget_for(200), TOP_SPEED / 10);
    }

    #[test]
    fn a_fast_script_gets_more_done_per_tick_than_a_slow_one() {
        // The tick is pinned to exactly one pass's worth, so the shares are
        // the slices themselves. With room to spare the tick goes round
        // again — that is the work-conserving test below.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: budget_for(1) + budget_for(10),
            ..TickLimits::default()
        });
        let loop_source = "repeat\n say \"x\"\nend repeat";
        spawn(&mut sched, 7, 1, loop_source);
        spawn(&mut sched, 8, 10, loop_source);

        let mut host = Recorder::default();
        // The second tick, because the first spends a statement entering the
        // loop; from then on the whole budget goes on the body.
        sched.tick(&mut host);
        host.said.clear();
        sched.tick(&mut host);

        assert_eq!(host.from(Dbref(7)).len(), budget_for(1) as usize);
        assert_eq!(host.from(Dbref(8)).len(), budget_for(10) as usize);
    }

    #[test]
    fn an_idle_tick_gives_one_script_the_whole_budget() {
        // The reason the scheduler went work-conserving: one slice per tick
        // flat left a lone script using 60 statements of a 20,000-statement
        // budget, and a board that took a thousand statements to draw took
        // seconds to appear.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: 2_000,
            ..TickLimits::default()
        });
        spawn(&mut sched, 7, 5, "repeat\n say \"x\"\nend repeat");
        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert_eq!(report.statements, 2_000, "the tick left budget unspent");
        assert_eq!(report.deferred, 1, "still ready, honestly reported");
    }

    #[test]
    fn a_contested_tick_is_shared_in_proportion_to_priority() {
        // Ten passes of 100 + 10 spend exactly 1,100: the shares stay 10:1
        // however many passes the tick makes.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: (budget_for(1) + budget_for(10)) * 10,
            ..TickLimits::default()
        });
        spawn(&mut sched, 7, 1, "repeat\n say \"x\"\nend repeat");
        spawn(&mut sched, 8, 10, "repeat\n say \"x\"\nend repeat");
        let mut host = Recorder::default();
        sched.tick(&mut host);
        // Each spends one statement of its first slice entering the loop.
        assert_eq!(host.from(Dbref(7)).len(), budget_for(1) as usize * 10 - 1);
        assert_eq!(host.from(Dbref(8)).len(), budget_for(10) as usize * 10 - 1);
    }

    #[test]
    fn a_finishing_script_frees_the_rest_of_the_tick() {
        // One says a word and is done; the other may then use everything the
        // first did not want. Nothing is held back for a script that has
        // finished.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: 500,
            ..TickLimits::default()
        });
        spawn(&mut sched, 7, 5, r#"say "a""#);
        spawn(&mut sched, 8, 5, "repeat\n say \"x\"\nend repeat");
        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert_eq!(host.from(Dbref(7)).len(), 1);
        assert_eq!(report.statements, 500);
        assert!(
            host.from(Dbref(8)).len() > budget_for(5) as usize * 2,
            "the survivor was still rationed to its slice"
        );
    }

    #[test]
    fn entering_a_loop_costs_a_statement_like_anything_else() {
        // Worth knowing: `repeat` is a statement, so the first tick of a loop
        // does one turn fewer than the ones after it.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: budget_for(1),
            ..TickLimits::default()
        });
        spawn(&mut sched, 7, 1, "repeat\n say \"x\"\nend repeat");

        let mut host = Recorder::default();
        sched.tick(&mut host);
        assert_eq!(host.from(Dbref(7)).len(), budget_for(1) as usize - 1);
    }

    // ---- Fairness: the point of the whole design ----

    #[test]
    fn a_runaway_script_does_not_starve_anyone() {
        // Pinned to one pass per tick, so each tick is the strictest case:
        // exactly one slice each, nobody able to borrow the other's share.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: budget_for(1) + budget_for(10),
            ..TickLimits::default()
        });
        // The worst case the plan names: a slowest-priority hot loop that
        // never finishes, beside a fastest-priority script that wants to run.
        spawn(&mut sched, 7, 10, "repeat\n say \"greedy\"\nend repeat");
        spawn(&mut sched, 8, 1, "repeat\n say \"patient\"\nend repeat");

        let mut host = Recorder::default();
        let ticks = 5;
        for _ in 0..ticks {
            sched.tick(&mut host);
        }

        assert!(!host.from(Dbref(8)).is_empty(), "the second script never ran");
        // Each spends one statement of its first tick entering the loop, and
        // its whole budget on every tick after that.
        assert_eq!(host.from(Dbref(8)).len(), budget_for(1) as usize * ticks - 1);
        assert_eq!(host.from(Dbref(7)).len(), budget_for(10) as usize * ticks - 1);
    }

    #[test]
    fn one_script_cannot_carry_a_tick_past_its_cap() {
        // The cap used to be checked only *between* slices, so a script could
        // take a tick past it by most of a slice. That was invisible while a
        // slice was a statement or two and became the whole point of the cap
        // once a slice was a hundred: the cap is what bounds the scheduler at
        // a couple of per cent of a core, and a bound that can be exceeded by
        // ten times is not one.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: 5,
            ..TickLimits::default()
        });
        // One script, best priority, wanting far more than the tick allows.
        spawn(&mut sched, 1, 1, "repeat\n say \"x\"\nend repeat");

        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert!(
            report.statements <= 5,
            "one slice ran {} statements in a tick capped at 5",
            report.statements
        );
    }

    #[test]
    fn a_squeezed_slice_does_not_cost_a_script_its_priority() {
        // Clamping is about this tick, not about the script: the next tick
        // hands back the whole budget its priority buys.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: 2,
            ..TickLimits::default()
        });
        spawn(&mut sched, 1, 1, "repeat\n say \"x\"\nend repeat");
        let mut host = Recorder::default();
        sched.tick(&mut host);
        // Room for exactly one full slice again: the squeeze did not shrink
        // what the script's priority buys it per turn.
        sched.limits.statements_per_tick = budget_for(1);
        host.said.clear();
        sched.tick(&mut host);
        assert_eq!(host.from(Dbref(1)).len(), budget_for(1) as usize);
    }

    #[test]
    fn every_script_gets_a_turn_before_any_gets_a_second() {
        let mut sched = Scheduler::default();
        for object in 1..=4 {
            // One statement each, at the slowest priority, so a scheduler that
            // let anyone run twice would show it immediately.
            spawn(&mut sched, object, 10, r#"say "x""#);
        }

        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert_eq!(report.ran, 4);

        let order: Vec<i64> = host.said.iter().map(|(o, _)| o.as_i64()).collect();
        assert_eq!(order, vec![1, 2, 3, 4]);
    }

    #[test]
    fn a_tick_is_bounded_however_many_scripts_are_waiting() {
        // Or a thousand ready scripts would make one tick take a thousand
        // slices, and the world would stutter however small each slice is.
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: 5,
            ..TickLimits::default()
        });
        for object in 1..=10 {
            spawn(&mut sched, object, 10, "repeat\n say \"x\"\nend repeat");
        }

        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert!(report.statements <= 5, "the tick ran past its cap");
        assert!(report.ran < 10, "every script ran despite the cap");
        assert!(report.deferred > 0);
    }

    #[test]
    fn whoever_was_passed_over_goes_first_next_tick() {
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: 2,
            ..TickLimits::default()
        });
        for object in 1..=4 {
            spawn(&mut sched, object, 10, r#"say "x""#);
        }

        let mut host = Recorder::default();
        sched.tick(&mut host);
        sched.tick(&mut host);

        // Two a tick, in order, with nobody skipped: 1, 2, then 3, 4.
        let order: Vec<i64> = host.said.iter().map(|(o, _)| o.as_i64()).collect();
        assert_eq!(order, vec![1, 2, 3, 4]);
    }

    // ---- Finishing, failing, waiting ----

    #[test]
    fn a_script_that_finishes_leaves_the_queue() {
        let mut sched = Scheduler::default();
        spawn(&mut sched, 7, 1, r#"say "once""#);

        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert_eq!(report.finished, 1);
        assert!(sched.is_empty());
        assert_eq!(host.from(Dbref(7)), vec!["once"]);
    }

    #[test]
    fn a_script_that_fails_leaves_the_queue_and_says_why() {
        let mut sched = Scheduler::default();
        let pid = spawn(&mut sched, 7, 1, "fail\nsay \"never\"");

        let mut host = Recorder::default();
        let report = sched.tick(&mut host);
        assert_eq!(report.failed, 1);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].0, pid);
        assert!(report.failures[0].1.contains("cannot be done"));
        assert!(sched.is_empty());
        assert!(host.from(Dbref(7)).is_empty());
    }

    #[test]
    fn a_sleeping_script_is_not_in_the_run_queue_at_all() {
        // A thousand sleeping scripts must cost nothing: the tick looks at the
        // front of the sleeping list, and if that one is not due, none are.
        let mut sched = Scheduler::default();
        for object in 1..=20 {
            spawn(&mut sched, object, 1, "wait 60\nsay \"later\"");
        }

        let mut host = Recorder::default();
        let start = Instant::now();
        sched.tick_at(&mut host, start);
        assert_eq!(sched.asleep(), 20);
        assert_eq!(sched.ready(), 0);

        // And a tick over them all does no work whatsoever.
        let report = sched.tick_at(&mut host, start + Duration::from_secs(1));
        assert_eq!(report.ran, 0);
        assert_eq!(report.statements, 0);
    }

    #[test]
    fn sleeping_scripts_wake_in_the_order_their_times_come() {
        let mut sched = Scheduler::default();
        spawn(&mut sched, 1, 1, "wait 30\nsay \"third\"");
        spawn(&mut sched, 2, 1, "wait 10\nsay \"first\"");
        spawn(&mut sched, 3, 1, "wait 20\nsay \"second\"");

        let mut host = Recorder::default();
        let start = Instant::now();
        sched.tick_at(&mut host, start);
        assert_eq!(sched.asleep(), 3);

        for _ in 0..3 {
            sched.tick_at(&mut host, start + Duration::from_secs(31));
        }
        let order: Vec<&str> = host.said.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(order, vec!["first", "second", "third"]);
    }

    #[test]
    fn a_sleeping_script_can_still_be_stopped() {
        let mut sched = Scheduler::default();
        let pid = spawn(&mut sched, 7, 1, "wait 600\nsay \"never\"");
        let mut host = Recorder::default();
        sched.tick(&mut host);
        assert_eq!(sched.asleep(), 1);

        assert!(sched.kill(pid));
        assert!(sched.is_empty());
    }

    #[test]
    fn a_sleeping_script_still_counts_against_its_object() {
        let mut sched = Scheduler::default();
        spawn(&mut sched, 7, 1, "wait 600\nsay \"never\"");
        let mut host = Recorder::default();
        sched.tick(&mut host);
        assert_eq!(sched.queued_for(Dbref(7)), 1);
        assert!(sched.get(1).is_some(), "a sleeping script should still be findable");
    }

    #[test]
    fn a_waiting_script_costs_nothing_until_it_is_due() {
        let mut sched = Scheduler::default();
        spawn(&mut sched, 7, 1, "wait 60\nsay \"after\"");

        let mut host = Recorder::default();
        let start = Instant::now();
        sched.tick_at(&mut host, start);
        assert!(host.from(Dbref(7)).is_empty());

        // Ticking again long before it is due does no work at all.
        let report = sched.tick_at(&mut host, start + Duration::from_secs(1));
        assert_eq!(report.ran, 0, "a sleeping script was given a slice");
        assert_eq!(report.statements, 0);
        assert_eq!(sched.len(), 1, "and it is still there, waiting");

        // And once the time has passed, it carries on where it left off.
        sched.tick_at(&mut host, start + Duration::from_secs(61));
        assert_eq!(host.from(Dbref(7)), vec!["after"]);
    }

    #[test]
    fn a_sleeping_script_does_not_hold_up_anyone_else() {
        let mut sched = Scheduler::default();
        spawn(&mut sched, 7, 1, "wait 60\nsay \"later\"");
        spawn(&mut sched, 8, 1, r#"say "now""#);

        let mut host = Recorder::default();
        let start = Instant::now();
        sched.tick_at(&mut host, start);
        sched.tick_at(&mut host, start + Duration::from_secs(1));
        assert_eq!(host.from(Dbref(8)), vec!["now"]);
    }

    // ---- Keeping the queue in hand ----

    #[test]
    fn an_object_may_not_queue_more_scripts_than_it_is_allowed() {
        let mut sched = Scheduler::new(TickLimits {
            per_object: 2,
            ..TickLimits::default()
        });
        spawn(&mut sched, 7, 1, r#"say "a""#);
        spawn(&mut sched, 7, 1, r#"say "b""#);

        let vm = vm_for(r#"say "c""#, 1);
        let refused = sched.spawn(Dbref(7), Dbref::GOD, Dbref::NOTHING, None, "test", 1, vm);
        assert_eq!(
            refused,
            Err(SpawnError::TooManyQueued {
                object: Dbref(7),
                limit: 2
            })
        );
        // Another object is unaffected: the limit is per object, not global.
        let vm = vm_for(r#"say "d""#, 1);
        assert!(sched.spawn(Dbref(8), Dbref::GOD, Dbref::NOTHING, None, "test", 1, vm).is_ok());
    }

    #[test]
    fn a_script_can_be_stopped() {
        let mut sched = Scheduler::default();
        let pid = spawn(&mut sched, 7, 1, "repeat\n say \"x\"\nend repeat");
        assert!(sched.kill(pid));
        assert!(sched.is_empty());
        assert!(!sched.kill(pid), "killing it twice should say nothing happened");
    }

    #[test]
    fn every_script_of_a_destroyed_object_can_be_stopped_at_once() {
        let mut sched = Scheduler::default();
        spawn(&mut sched, 7, 1, "repeat\n say \"x\"\nend repeat");
        spawn(&mut sched, 7, 1, "repeat\n say \"y\"\nend repeat");
        spawn(&mut sched, 8, 1, "repeat\n say \"z\"\nend repeat");

        assert_eq!(sched.kill_for(Dbref(7)), 2);
        assert_eq!(sched.len(), 1);
        assert_eq!(sched.queued_for(Dbref(7)), 0);
    }

    #[test]
    fn an_empty_queue_ticks_to_nothing() {
        let mut sched = Scheduler::default();
        let mut host = Recorder::default();
        assert_eq!(sched.tick(&mut host), Report::default());
    }

    #[test]
    fn a_process_can_be_looked_up_and_reported_on() {
        let mut sched = Scheduler::new(TickLimits {
            statements_per_tick: budget_for(3),
            ..TickLimits::default()
        });
        let pid = spawn(&mut sched, 7, 3, "repeat\n say \"x\"\nend repeat");

        let mut host = Recorder::default();
        sched.tick(&mut host);

        let process = sched.get(pid).expect("still running");
        assert_eq!(process.object, Dbref(7));
        assert_eq!(process.priority, 3);
        assert_eq!(process.event, "test");
        assert_eq!(process.statements_used(), budget_for(3) as u64);
        assert!(process.line() > 0);
        assert_eq!(process.state, State::Ready);
    }

    #[test]
    fn each_script_is_told_which_object_it_belongs_to() {
        // So `me` means the right thing in each of them.
        let mut sched = Scheduler::default();
        spawn(&mut sched, 7, 1, r#"say "from seven""#);
        spawn(&mut sched, 8, 1, r#"say "from eight""#);

        let mut host = Recorder::default();
        sched.tick(&mut host);
        assert_eq!(host.from(Dbref(7)), vec!["from seven"]);
        assert_eq!(host.from(Dbref(8)), vec!["from eight"]);
    }
}
