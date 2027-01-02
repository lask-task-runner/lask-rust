//! What a signal to lask does (spec 11.12, 11.8).
//!
//! The first SIGINT or SIGTERM abandons the evaluation of `run` or `eval`,
//! as a `timeout` abandons its body: its commands are stopped and its
//! `finally` blocks run. A second one stops at once, and the reaper then
//! removes the containers.

use std::io;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use lask_eval::task::{Abandoned, Signals};
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator;

use crate::process::{Processes, lock};

/// What is done with the next signal.
#[derive(Clone)]
enum Answer {
    /// What is done where nothing handles it.
    Default,
    /// The computation is told to stop, and the next one stops lask.
    Abandon(Arc<Signals>, Arc<Processes>),
    Exit(Arc<Processes>),
    /// The computation is told, and lask says and does nothing more.
    Tell(Arc<Signals>),
    /// SIGTERM is passed on to this process. SIGINT, the terminal has sent
    /// it as well.
    Forward(Pid),
}

static ANSWER: Mutex<Answer> = Mutex::new(Answer::Default);

/// An answer that holds until this is dropped.
pub struct Answering(Answer);

impl Answering {
    fn with(answer: Answer) -> Answering {
        static HANDLED: OnceLock<io::Result<()>> = OnceLock::new();
        // Without a thread to handle them, signals do what they do.
        let _handled = HANDLED.get_or_init(handle);
        Answering(std::mem::replace(&mut *lock(&ANSWER), answer))
    }
}

impl Drop for Answering {
    fn drop(&mut self) {
        *lock(&ANSWER) = std::mem::replace(&mut self.0, Answer::Default);
    }
}

/// Has the first signal abandon a computation, which is sent
/// [`Abandoned::Interrupted`], and the second stop lask at once, with the
/// processes of the run.
pub fn abandoning(signals: &Arc<Signals>, processes: &Arc<Processes>) -> Answering {
    Answering::with(Answer::Abandon(signals.clone(), processes.clone()))
}

/// Has each signal abandon a computation, which answers it itself.
pub fn telling(signals: &Arc<Signals>) -> Answering {
    Answering::with(Answer::Tell(signals.clone()))
}

/// Has SIGTERM go to a process instead, as `cmd` does for the program it
/// runs.
pub fn forwarding(pid: u32) -> Option<Answering> {
    let pid = Pid::from_raw(i32::try_from(pid).ok()?)?;
    Some(Answering::with(Answer::Forward(pid)))
}

fn handle() -> io::Result<()> {
    let mut signals = iterator::Signals::new([SIGINT, SIGTERM])?;
    thread::Builder::new().spawn(move || {
        for signal in signals.forever() {
            answer(signal);
        }
    })?;
    Ok(())
}

pub fn name(signal: i32) -> &'static str {
    match signal {
        SIGINT => "SIGINT",
        SIGTERM => "SIGTERM",
        _ => "signal",
    }
}

fn answer(signal: i32) {
    let mut answer = lock(&ANSWER);
    let name = name(signal);
    match answer.clone() {
        Answer::Default => {
            let _ends = signal_hook::low_level::emulate_default_handler(signal);
        }
        Answer::Abandon(signals, processes) => {
            eprintln!(
                "lask: received {name}: stopping; finally blocks run first. Send it again to stop \
                 at once."
            );
            *answer = Answer::Exit(processes);
            signals.send(Abandoned::Interrupted(signal));
        }
        Answer::Tell(signals) => signals.send(Abandoned::Interrupted(signal)),
        Answer::Exit(processes) => {
            eprintln!("lask: received {name} again: stopping at once");
            processes.kill_all();
            signal_hook::low_level::exit(128 + signal);
        }
        Answer::Forward(pid) if signal == SIGTERM => {
            let _gone = kill_process(pid, Signal::TERM);
        }
        Answer::Forward(_) => {}
    }
}
