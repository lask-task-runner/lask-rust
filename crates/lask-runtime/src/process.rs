//! The processes of commands, and how one that is abandoned is stopped
//! (spec 8.7).
//!
//! A command keeps the process group of lask, so that a password prompt
//! read from the terminal and Ctrl-C behave as they do for any child. What
//! is to be stopped is found by walking the process tree instead. A
//! container is stopped through its engine, since stopping the client that
//! runs it leaves it running.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use lask_eval::events::{hex, random_bytes};
use lask_eval::task::{Evaluated, Signals, Task};
use rustix::process::{Pid, Signal, kill_process};

/// How long a stopped command is given to exit on its own before it is
/// killed.
pub const GRACE: Duration = Duration::from_secs(3);

/// What is left of a lock whose holder panicked is as good as any.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a process. One at a time: where a pipe is made and then marked
/// not to be inherited, as on macOS, a process started in between would
/// hold on to it, and what reads it would wait for that process too.
pub fn start(command: &mut Command) -> io::Result<Child> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE);
    command.spawn()
}

/// Runs a process to its end with nothing on its standard input.
pub fn output(command: &mut Command) -> io::Result<std::process::Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    start(command)?.wait_with_output()
}

/// The processes of one run that are running.
#[derive(Default)]
pub struct Processes(Mutex<Running>);

#[derive(Default)]
struct Running {
    /// Lask is about to exit at once: no other is started.
    stopping: bool,
    roots: BTreeSet<u32>,
}

impl Processes {
    fn start(&self, command: &mut Command) -> io::Result<Started<'_>> {
        let mut running = lock(&self.0);
        if running.stopping {
            return Err(io::Error::other("lask is stopping"));
        }
        let child = start(command)?;
        running.roots.insert(child.id());
        Ok(Started {
            child,
            processes: self,
        })
    }

    /// Kills every one, and every process they started, at once, and
    /// starts no other: what lask does when it stops without its clean-up
    /// (spec 11.12). A container is not stopped by killing its client; the
    /// reaper removes it.
    pub fn kill_all(&self) {
        let mut running = lock(&self.0);
        running.stopping = true;
        let trees = running.roots.iter().flat_map(|root| tree(*root));
        signal(Signal::KILL, &trees.collect::<Vec<_>>());
    }
}

/// A process that is among the running ones until it has ended.
struct Started<'p> {
    child: Child,
    processes: &'p Processes,
}

impl Drop for Started<'_> {
    fn drop(&mut self) {
        lock(&self.processes.0).roots.remove(&self.child.id());
    }
}

/// What a command wrote, and how it ended.
#[derive(Debug)]
pub struct Output {
    /// The exit code, or the number of the signal that ended it, negated.
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(1))
}

/// What is told of a command as it runs, from the threads that read what
/// it writes.
pub trait Watch: Send + Sync {
    fn started(&self) {}
    /// A line of stream 1 or 2, without its end.
    fn line(&self, _stream: u8, _line: &str) {}
    fn exited(&self, _code: i32) {}
    /// It was abandoned, and has been stopped.
    fn killed(&self) {}
}

/// Nobody watches.
pub struct Unwatched;
impl Watch for Unwatched {}

/// Runs a command to its end, for a computation that may be abandoned. The
/// command is then stopped, with everything it started, after `stop`,
/// which ends the container it runs.
pub fn run(
    processes: &Processes,
    task: &Task,
    command: &mut Command,
    input: Option<&str>,
    watch: &Arc<dyn Watch>,
    stop: &dyn Fn(),
) -> Evaluated<io::Result<Output>> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut process = match processes.start(command) {
        Ok(process) => process,
        Err(e) => return Ok(Err(e)),
    };
    watch.started();
    feed(&mut process.child, input);
    let (stdout, stderr) = (process.child.stdout.take(), process.child.stderr.take());
    let muted = Arc::new(Mutex::new(false));
    let read = |stream: u8, pipe: Option<Box<dyn Read + Send>>| {
        let lines = Lines {
            stream,
            watch: watch.clone(),
            muted: muted.clone(),
            pending: Vec::new(),
        };
        Reading::start(pipe, task.signals(), lines)
    };
    let stdout = read(1, stdout.map(|p| Box::new(p) as _));
    let stderr = read(2, stderr.map(|p| Box::new(p) as _));
    let ended = task
        .wait(|| (stdout.is_over() && stderr.is_over()).then_some(()))
        .and_then(|()| exit(task, &mut process.child));
    match ended {
        Ok(Ok(status)) => {
            let code = exit_code(status);
            watch.exited(code);
            Ok(Ok(Output {
                code,
                stdout: stdout.take(),
                stderr: stderr.take(),
            }))
        }
        Ok(Err(e)) => Ok(Err(e)),
        Err(abandoned) => {
            *lock(&muted) = true;
            stop();
            stop_tree(&mut process.child, GRACE);
            watch.killed();
            Err(abandoned)
        }
    }
}

/// Gives a process its standard input and ends it, from a thread of its
/// own: a process may write before it has read all of it. One that reads
/// no further leaves a broken pipe, which its exit code reports.
fn feed(child: &mut Child, input: Option<&str>) {
    let Some(mut stdin) = child.stdin.take() else {
        return;
    };
    if let Some(input) = input.filter(|i| !i.is_empty()) {
        let input = input.to_string();
        thread::spawn(move || {
            let _broken = stdin.write_all(input.as_bytes());
        });
    }
}

/// Waits for a process that has closed its streams. It is then about to
/// exit, as a rule.
pub(crate) fn exit(task: &Task, child: &mut Child) -> Evaluated<io::Result<ExitStatus>> {
    let mut pause = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Ok(status)),
            Ok(None) => {}
            Err(e) => return Ok(Err(e)),
        }
        task.sleep(pause)?;
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

/// A stream being read to its end by a thread.
pub(crate) struct Reading(Arc<Mutex<Stream>>);

#[derive(Default)]
struct Stream {
    bytes: Vec<u8>,
    over: bool,
}

/// What is done with a stream as it is read.
pub(crate) trait Follow: Send {
    fn chunk(&mut self, chunk: &[u8]);
    fn end(&mut self) {}
}

impl Reading {
    pub(crate) fn start(
        pipe: Option<Box<dyn Read + Send>>,
        signals: &Arc<Signals>,
        mut follow: impl Follow + 'static,
    ) -> Reading {
        let state = Arc::new(Mutex::new(Stream::default()));
        let (reading, signals) = (state.clone(), signals.clone());
        thread::spawn(move || {
            let mut chunk = [0; 32 * 1024];
            let mut pipe = pipe;
            while let Some(pipe) = &mut pipe {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        follow.chunk(&chunk[..n]);
                        lock(&reading).bytes.extend_from_slice(&chunk[..n]);
                        signals.wake();
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            follow.end();
            lock(&reading).over = true;
            signals.wake();
        });
        Reading(state)
    }

    pub(crate) fn is_over(&self) -> bool {
        lock(&self.0).over
    }

    /// What was read so far.
    pub(crate) fn take(&self) -> Vec<u8> {
        std::mem::take(&mut lock(&self.0).bytes)
    }

    /// The first line, or what there is when the stream is over.
    pub(crate) fn first_line(&self) -> Option<String> {
        let state = lock(&self.0);
        let end = state.bytes.iter().position(|b| *b == b'\n');
        match end {
            None if !state.over => None,
            end => {
                let line = &state.bytes[..end.unwrap_or(state.bytes.len())];
                Some(String::from_utf8_lossy(line).into_owned())
            }
        }
    }
}

/// Nothing is done with it until it is over.
pub(crate) struct Unfollowed;
impl Follow for Unfollowed {
    fn chunk(&mut self, _chunk: &[u8]) {}
}

/// Hands each line on as soon as it is whole.
struct Lines {
    stream: u8,
    watch: Arc<dyn Watch>,
    muted: Arc<Mutex<bool>>,
    pending: Vec<u8>,
}

impl Lines {
    fn tell(&mut self) {
        let line = std::mem::take(&mut self.pending);
        let muted = lock(&self.muted);
        if !*muted {
            let line = String::from_utf8_lossy(&line);
            self.watch.line(self.stream, line.trim_end_matches('\r'));
        }
    }
}

impl Follow for Lines {
    fn chunk(&mut self, chunk: &[u8]) {
        let mut rest = chunk;
        while let Some(at) = rest.iter().position(|b| *b == b'\n') {
            self.pending.extend_from_slice(&rest[..at]);
            self.tell();
            rest = &rest[at + 1..];
        }
        self.pending.extend_from_slice(rest);
    }

    fn end(&mut self) {
        if !self.pending.is_empty() {
            self.tell();
        }
    }
}

/// Stops a process and every process it started: a request to end first,
/// then, for what is still there after the grace period, a kill. Returns
/// once the process has been reaped.
pub fn stop_tree(child: &mut Child, grace: Duration) {
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    // The tree is read before anything is signalled: once a parent is
    // gone, its children can no longer be found under it.
    let tree = tree(child.id());
    signal(Signal::TERM, &tree);
    let end = Instant::now() + grace;
    let mut live = tree;
    while !live.is_empty() && Instant::now() < end {
        // The child itself is gone once it is reaped.
        let _reaped = child.try_wait();
        live = live_of(&live);
        if !live.is_empty() {
            thread::sleep(Duration::from_millis(50));
        }
    }
    signal(Signal::KILL, &live);
    let _reaped = child.wait();
}

/// A name for one run of a container, by which it can be stopped.
pub fn new_container_name() -> String {
    format!("lask-{}", hex(&random_bytes::<8>()))
}

/// A process and everything it started, as the process table has them. If
/// the table cannot be read, the process alone.
fn tree(root: u32) -> Vec<u32> {
    match table() {
        Some(table) => reachable(&table, &[root]),
        None => vec![root],
    }
}

/// Which of some processes still exist, with any they started since.
pub fn live_of(pids: &[u32]) -> Vec<u32> {
    let Some(table) = table() else {
        return pids.to_vec();
    };
    let present = pids.iter().copied().filter(|p| table.contains_key(p));
    reachable(&table, &present.collect::<Vec<_>>())
}

/// Every process with its parent.
fn table() -> Option<BTreeMap<u32, u32>> {
    let listed = output(Command::new("ps").args(["-A", "-o", "pid=", "-o", "ppid="])).ok()?;
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let row = |line: &str| {
        let (pid, parent) = line.trim().split_once(char::is_whitespace)?;
        Some((pid.parse().ok()?, parent.trim().parse().ok()?))
    };
    Some(listed.lines().filter_map(row).collect())
}

fn reachable(table: &BTreeMap<u32, u32>, roots: &[u32]) -> Vec<u32> {
    let mut found: Vec<u32> = roots.to_vec();
    let mut at = 0;
    while let Some(&parent) = found.get(at) {
        for (pid, of) in table {
            if *of == parent && !found.contains(pid) {
                found.push(*pid);
            }
        }
        at += 1;
    }
    found
}

fn signal(signal: Signal, pids: &[u32]) {
    for pid in pids {
        if let Some(pid) = i32::try_from(*pid).ok().and_then(Pid::from_raw) {
            // One that is already gone is what stopping it wants.
            let _gone = kill_process(pid, signal);
        }
    }
}
