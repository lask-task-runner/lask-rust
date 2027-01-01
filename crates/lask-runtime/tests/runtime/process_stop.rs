//! Stopping a command and every process it started (spec 8.7), with real
//! processes.

use std::process::{Child, Command};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use lask_eval::task::{Abandoned, Stop, Task};
use lask_runtime::process::{self, Processes, Unwatched, Watch, live_of, stop_tree};
use lask_testing::files::TempDir;

const SECOND: Duration = Duration::from_secs(1);

fn shell(dir: &TempDir, script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]).current_dir(dir.path());
    command
}

/// The process ids a script has written to a file, once it has written so
/// many.
pub fn pids(dir: &TempDir, file: &str, count: usize) -> Vec<u32> {
    for _ in 0..400 {
        let text = std::fs::read_to_string(dir.join(file)).unwrap_or_default();
        let pids: Vec<u32> = text.lines().filter_map(|l| l.parse().ok()).collect();
        if pids.len() >= count && text.ends_with('\n') {
            return pids;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("no process ids in {file}");
}

/// Starts a script, and gives the process ids it writes to `pids`.
fn start(dir: &TempDir, script: &str, count: usize) -> (Child, Vec<u32>) {
    let child = process::start(&mut shell(dir, script)).unwrap();
    (child, pids(dir, "pids", count))
}

#[test]
fn a_process_is_stopped_with_those_it_started() {
    let dir = TempDir::new();
    let script = "sleep 30 & echo $! > pids; sleep 30 & echo $! >> pids; wait";
    let (mut child, mut pids) = start(&dir, script, 2);
    pids.push(child.id());
    stop_tree(&mut child, SECOND);
    assert!(live_of(&pids).is_empty());
}

#[test]
fn a_grandchild_is_stopped() {
    let dir = TempDir::new();
    let script = "sh -c 'sleep 30 & echo $! > pids; wait' & wait";
    let (mut child, pids) = start(&dir, script, 1);
    stop_tree(&mut child, SECOND);
    assert!(live_of(&pids).is_empty());
}

#[test]
fn what_ignores_the_request_is_killed_after_the_grace_period() {
    let dir = TempDir::new();
    let script = "sh -c 'trap \"\" TERM; echo $$ > pids; while :; do sleep 0.1; done' & wait";
    let (mut child, pids) = start(&dir, script, 1);
    let before = Instant::now();
    stop_tree(&mut child, SECOND);
    let took = before.elapsed();
    assert!(live_of(&pids).is_empty());
    assert!(took >= SECOND.mul_f32(0.9) && took < SECOND * 5, "{took:?}");
}

#[test]
fn a_process_that_has_exited_needs_no_stopping() {
    let mut child = process::start(&mut Command::new("true")).unwrap();
    child.wait().unwrap();
    stop_tree(&mut child, SECOND);
}

fn run(processes: &Processes, task: &Task, command: &mut Command) -> Result<i32, Stop> {
    let watch: Arc<dyn Watch> = Arc::new(Unwatched);
    let output = process::run(processes, task, command, None, &watch, &|| {})?;
    Ok(output.unwrap().code)
}

#[test]
fn a_command_whose_computation_is_cancelled_is_stopped() {
    let dir = TempDir::new();
    let task = Task::new();
    let signals = task.signals().clone();
    thread::scope(|scope| {
        scope.spawn(|| {
            pids(&dir, "pids", 1);
            signals.send(Abandoned::Cancelled);
        });
        let mut command = shell(&dir, "echo $$ > pids; exec sleep 30");
        let ended = run(&Processes::default(), &task, &mut command);
        assert!(matches!(ended, Err(Stop::Abandoned(_))));
    });
    assert!(live_of(&pids(&dir, "pids", 1)).is_empty());
}

#[test]
fn a_command_past_a_deadline_is_stopped_and_the_rest_goes_on() {
    let dir = TempDir::new();
    let task = Task::new();
    let mut command = shell(&dir, "echo $$ > pids; exec sleep 30");
    let half = Duration::from_millis(500);
    let ended = task.timeout(
        half,
        |_| {},
        || run(&Processes::default(), &task, &mut command),
    );
    assert!(matches!(ended, Ok(None)));
    assert!(live_of(&pids(&dir, "pids", 1)).is_empty());
}

#[test]
fn a_process_that_has_exited_is_not_live() {
    let mut child = process::start(&mut Command::new("true")).unwrap();
    child.wait().unwrap();
    assert!(live_of(&[child.id()]).is_empty());
}

#[test]
fn stopping_at_once_kills_the_processes_of_one_run() {
    let dir = TempDir::new();
    let (mine, other) = (Processes::default(), Processes::default());
    let other_task = Task::new();
    let other_signals = other_task.signals().clone();
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            let mut command = shell(&dir, "echo $$ > mine; exec sleep 30");
            run(&mine, &Task::new(), &mut command)
        });
        let dir = &dir;
        let other = &other;
        scope.spawn(move || {
            let mut command = shell(dir, "echo $$ > other; exec sleep 30");
            run(other, &other_task, &mut command)
        });
        let (mine_pids, other_pids) = (pids(dir, "mine", 1), pids(dir, "other", 1));
        mine.kill_all();
        assert_eq!(first.join().unwrap().unwrap(), -9);
        assert!(live_of(&mine_pids).is_empty());
        assert_eq!(live_of(&other_pids), other_pids);
        other_signals.send(Abandoned::Cancelled);
    });
    assert!(live_of(&pids(&dir, "other", 1)).is_empty());
}
