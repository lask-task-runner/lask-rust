//! The threads of a run, and how they are told to stop (spec 6.3, 8.7,
//! 15.6, 15.7).
//!
//! Each computation started with `async` is a thread of its own. Nothing
//! stops a thread from outside: it is sent a signal, or passes the
//! deadline of a `timeout` it is in, and finds that at its next
//! [`Task::check`]. The evaluator checks at every expression, and every
//! wait here returns early for it. A signal is delivered once: the
//! clean-up of a `finally` runs as any other code does, until another
//! signal comes.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::value::{Failure, Value};

/// Why an evaluation ends without a value.
#[derive(Clone, Debug)]
pub enum Stop {
    /// It failed, which `try` and `recover` catch.
    Failed(Box<Failure>),
    /// It was abandoned, which nothing catches and for which `finally`
    /// blocks run (spec 8.10).
    Abandoned(Abandoned),
    /// A use was not within the constraint that covers it (spec 10.11).
    /// A program does not go on past a bug of lask, so nothing catches
    /// it.
    Missed(Box<Failure>),
    /// An evaluation of a bounded number of steps took more (10.11).
    OutOfSteps,
}

pub type Evaluated<T = Value> = Result<T, Stop>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abandoned {
    /// By `race`, `all`, or a `timeout` or an end that contains it.
    Cancelled,
    /// By the deadline of this `timeout`, which the task is inside.
    Deadline(u64),
    /// By a signal to the process (spec 11.12), with its number.
    Interrupted(i32),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Stop {
        Stop::Failed(Box::new(failure))
    }
}

impl Stop {
    pub fn failure(&self) -> Option<&Failure> {
        match self {
            Stop::Failed(f) | Stop::Missed(f) => Some(f),
            Stop::Abandoned(_) | Stop::OutOfSteps => None,
        }
    }

    /// The failure, when it is one that `try` catches.
    pub fn caught(self) -> Result<Failure, Stop> {
        match self {
            Stop::Failed(f) => Ok(*f),
            other => Err(other),
        }
    }
}

/// What is left of a lock whose holder panicked is as good as any.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What has been sent to a task, and what wakes it.
#[derive(Default)]
pub struct Signals {
    pending: AtomicBool,
    queue: Mutex<VecDeque<Abandoned>>,
    changed: Condvar,
}

impl Signals {
    pub fn send(&self, signal: Abandoned) {
        let mut queue = lock(&self.queue);
        queue.push_back(signal);
        self.pending.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    /// Have the task look again at what it waits for.
    pub fn wake(&self) {
        let _queue = lock(&self.queue);
        self.changed.notify_all();
    }
}

struct Deadline {
    id: u64,
    at: Instant,
    passed: bool,
}

/// The computation a thread runs.
pub struct Task {
    signals: Arc<Signals>,
    /// The scopes it runs inside: what it starts is a member of each.
    scopes: RefCell<Vec<Arc<Scope>>>,
    /// Those of the `timeout` bodies it is in.
    deadlines: RefCell<Vec<Deadline>>,
    /// Checks made since the clock was read.
    checks: Cell<u32>,
}

/// The computations started inside a body, which are cancelled with it.
/// Once the body is over there are none.
pub struct Scope {
    members: Mutex<Option<Vec<Handle>>>,
}

/// How many checks go by between two readings of the clock.
const CHECKS_PER_CLOCK: u32 = 64;

/// Stacks grow as evaluation goes deeper, so this is only the first.
const STACK: usize = 1 << 20;

impl Default for Task {
    fn default() -> Task {
        Task::new()
    }
}

impl Task {
    /// The task of the current thread, in no scope.
    pub fn new() -> Task {
        Task::within(Arc::default(), Vec::new())
    }

    fn within(signals: Arc<Signals>, scopes: Vec<Arc<Scope>>) -> Task {
        Task {
            signals,
            scopes: RefCell::new(scopes),
            deadlines: RefCell::default(),
            checks: Cell::new(0),
        }
    }

    pub fn signals(&self) -> &Arc<Signals> {
        &self.signals
    }

    fn signalled(&self, queue: &mut VecDeque<Abandoned>) -> Evaluated<()> {
        let signal = queue.pop_front();
        self.signals
            .pending
            .store(!queue.is_empty(), Ordering::Release);
        signal.map_or(Ok(()), |s| Err(Stop::Abandoned(s)))
    }

    /// The earliest deadline not yet passed.
    fn next_deadline(&self) -> Option<Instant> {
        let deadlines = self.deadlines.borrow();
        deadlines.iter().filter(|d| !d.passed).map(|d| d.at).min()
    }

    fn past_deadline(&self) -> Evaluated<()> {
        let now = Instant::now();
        let mut deadlines = self.deadlines.borrow_mut();
        let past = deadlines.iter_mut().filter(|d| !d.passed && d.at <= now);
        match past.min_by_key(|d| d.at) {
            Some(d) => {
                d.passed = true;
                Err(Stop::Abandoned(Abandoned::Deadline(d.id)))
            }
            None => Ok(()),
        }
    }

    /// Stop here if the task is told to.
    pub fn check(&self) -> Evaluated<()> {
        if self.signals.pending.load(Ordering::Acquire) {
            self.signalled(&mut lock(&self.signals.queue))?;
        }
        if self.deadlines.borrow().is_empty() {
            return Ok(());
        }
        let checks = self.checks.get() + 1;
        self.checks.set(checks % CHECKS_PER_CLOCK);
        if checks < CHECKS_PER_CLOCK {
            return Ok(());
        }
        self.past_deadline()
    }

    /// Wait until `ready` gives a value. What makes it ready wakes the
    /// task, with [`Signals::wake`].
    pub fn wait<T>(&self, ready: impl FnMut() -> Option<T>) -> Evaluated<T> {
        let waited = self.wait_until(None, ready)?;
        Ok(waited.expect("a wait without an end is over when it is ready"))
    }

    /// Wait until `ready` gives a value, or for so long.
    pub fn wait_for<T>(
        &self,
        time: Duration,
        ready: impl FnMut() -> Option<T>,
    ) -> Evaluated<Option<T>> {
        self.wait_until(Instant::now().checked_add(time), ready)
    }

    fn wait_until<T>(
        &self,
        end: Option<Instant>,
        mut ready: impl FnMut() -> Option<T>,
    ) -> Evaluated<Option<T>> {
        let mut queue = lock(&self.signals.queue);
        loop {
            self.signalled(&mut queue)?;
            self.past_deadline()?;
            if let Some(value) = ready() {
                return Ok(Some(value));
            }
            let now = Instant::now();
            if end.is_some_and(|end| end <= now) {
                return Ok(None);
            }
            let wake_at = self.next_deadline().into_iter().chain(end).min();
            queue = match wake_at {
                None => self
                    .signals
                    .changed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(at) => {
                    self.signals
                        .changed
                        .wait_timeout(queue, at.saturating_duration_since(now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    pub fn sleep(&self, time: Duration) -> Evaluated<()> {
        // A time past what the clock can hold does not end.
        self.wait_for(time, || None::<()>).map(|_| ())
    }

    /// Run `body` in a scope of its own.
    pub fn in_scope<T>(&self, body: impl FnOnce(&Arc<Scope>) -> T) -> T {
        let scope = Arc::new(Scope {
            members: Mutex::new(Some(Vec::new())),
        });
        self.scopes.borrow_mut().push(scope.clone());
        let result = body(&scope);
        self.scopes.borrow_mut().pop();
        *lock(&scope.members) = None;
        result
    }

    /// Cancel every computation started inside a scope, waiting for each
    /// to stop, which stops the commands it runs (spec 8.7), and give
    /// them.
    pub fn cancel_scope(&self, scope: &Scope) -> Evaluated<Vec<Handle>> {
        let members = lock(&scope.members).clone().unwrap_or_default();
        for member in members.iter().rev() {
            self.cancel(member)?;
        }
        Ok(members)
    }

    /// Run `body` for at most so long, or none when it is abandoned. What
    /// it started is then cancelled, and given to `cancelled`.
    pub fn timeout<T>(
        &self,
        time: Duration,
        cancelled: impl FnOnce(Vec<Handle>),
        body: impl FnOnce() -> Evaluated<T>,
    ) -> Evaluated<Option<T>> {
        static IDS: AtomicU64 = AtomicU64::new(0);
        self.in_scope(|scope| {
            let Some(at) = Instant::now().checked_add(time) else {
                return body().map(Some);
            };
            let id = IDS.fetch_add(1, Ordering::Relaxed);
            self.deadlines.borrow_mut().push(Deadline {
                id,
                at,
                passed: false,
            });
            let result = body();
            self.deadlines.borrow_mut().pop();
            match result {
                Err(Stop::Abandoned(Abandoned::Deadline(passed))) if passed == id => {
                    cancelled(self.cancel_scope(scope)?);
                    Ok(None)
                }
                other => other.map(Some),
            }
        })
    }

    /// Start a computation, which belongs to every scope this task is in.
    pub fn spawn(&self, body: impl FnOnce(&Task) -> Evaluated + Send + 'static) -> Handle {
        let scopes = self.scopes.borrow().clone();
        let handle = Handle(Arc::new(Computation {
            signals: Arc::default(),
            state: Mutex::default(),
        }));
        for scope in &scopes {
            if let Some(members) = &mut *lock(&scope.members) {
                members.push(handle.clone());
            }
        }
        let running = handle.clone();
        let started = std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                // Were the body to panic, what waits for it would wait forever.
                let finish = FinishOnDrop(running);
                let task = Task::within(finish.0.0.signals.clone(), scopes);
                let result = body(&task);
                finish.0.finish(result);
            });
        if let Err(e) = started {
            handle.finish(Err(Failure::io(
                lask_syntax::code::ErrorCode::IoEnvResolve,
                format!("a thread cannot be started: {e}"),
            )
            .into()));
        }
        handle
    }

    /// Wait for a computation to end.
    pub fn result(&self, handle: &Handle) -> Evaluated {
        self.first_of(std::slice::from_ref(handle))?.1
    }

    /// Wait for the first of some computations to end: which, and how.
    pub fn first_of(&self, handles: &[Handle]) -> Evaluated<(usize, Evaluated)> {
        for handle in handles {
            handle.0.notify(&self.signals);
        }
        let result = self.wait(|| {
            let ended = |(i, h): (usize, &Handle)| h.0.ended().map(|r| (i, r));
            handles.iter().enumerate().find_map(ended)
        });
        for handle in handles {
            handle.0.forget(&self.signals);
        }
        result
    }

    /// Cancel a computation and wait for it to stop. One that has ended
    /// keeps its result.
    pub fn cancel(&self, handle: &Handle) -> Evaluated<()> {
        if handle.0.ended().is_none() {
            handle.0.signals.send(Abandoned::Cancelled);
            let _ended = self.first_of(std::slice::from_ref(handle))?;
        }
        Ok(())
    }
}

/// A computation started with `async`, which runs or has ended.
#[derive(Clone)]
pub struct Handle(Arc<Computation>);

struct Computation {
    signals: Arc<Signals>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    result: Option<Evaluated>,
    /// The tasks that wait for the result.
    waiting: Vec<Arc<Signals>>,
}

struct FinishOnDrop(Handle);

impl Drop for FinishOnDrop {
    fn drop(&mut self) {
        self.0.finish(Err(Stop::Abandoned(Abandoned::Cancelled)));
    }
}

impl Computation {
    fn ended(&self) -> Option<Evaluated> {
        lock(&self.state).result.clone()
    }

    fn notify(&self, signals: &Arc<Signals>) {
        lock(&self.state).waiting.push(signals.clone());
    }

    fn forget(&self, signals: &Arc<Signals>) {
        let mut state = lock(&self.state);
        if let Some(i) = state.waiting.iter().position(|s| Arc::ptr_eq(s, signals)) {
            state.waiting.swap_remove(i);
        }
    }
}

impl Handle {
    /// The first result is the one it ended with.
    fn finish(&self, result: Evaluated) {
        let waiting = {
            let mut state = lock(&self.0.state);
            if state.result.is_some() {
                return;
            }
            state.result = Some(result);
            std::mem::take(&mut state.waiting)
        };
        for signals in waiting {
            signals.wake();
        }
    }

    /// What tells it from every other that is alive.
    pub fn address(&self) -> usize {
        Arc::as_ptr(&self.0).addr()
    }

    pub fn has_ended(&self) -> bool {
        lock(&self.0.state).result.is_some()
    }
}

impl PartialEq for Handle {
    fn eq(&self, other: &Handle) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("<async>")
    }
}
