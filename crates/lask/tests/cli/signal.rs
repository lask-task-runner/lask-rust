//! Stopping a run on a signal, and removing what a killed one left
//! (spec 11.12), against the fake container engine.

use crate::harness::*;
use lask_testing::assert_contains;

/// The command of the clean-up sleeps for as long as no other process of
/// the machine is likely to, so that the one that is looked for is it.
const SLOW_CLEANUP: &[(&str, &str)] = &[(
    "main.lask",
    "long(): String = try {
  $[#alpine:3.22.2] sleep 30
} finally {
  $[#local] sleep 20.0417
}
",
)];

/// Runs `long`, and sends it these signals once its container has started.
fn signalled_container(dir: &Folder, engine: &FakeEngine, signals: &str) -> Ran {
    dir.lask("sync");
    let run = dir.start("run long");
    wait_until(|| {
        engine
            .calls()
            .iter()
            .any(|c| c.starts_with("run ") && !c.contains("command -v"))
    });
    // It has started once that is recorded, and lask is to be waiting for
    // it.
    pause(300);
    run.signalled(signals)
}

/// Whether the reaper asked the engine to remove what an invocation left.
/// It is a process of its own, which lask starts on its way out.
fn reaped(engine: &FakeEngine) -> bool {
    engine
        .calls()
        .iter()
        .any(|c| c.contains("rm -f lask-left-behind"))
}

const PROJECT: &[(&str, &str)] = &[(
    "main.lask",
    r"long(): String = try {
  $[#alpine:3.22.2] sleep 30
} finally {
  $[#local] touch cleaned
}
",
)];

#[test]
fn labels_every_container_with_the_invocation_that_started_it() {
    let engine = FakeEngine::new("docker");
    let dir = project(&[("main.lask", "f(): String = $[#alpine:3.22.2] echo hi\n")]).on(&engine);
    dir.lask("sync");
    let r = dir.lask("run f");
    assert_eq!(r.code, 0);
    let cs = engine.calls();
    assert!(
        picked(&cs, |c| c.starts_with("run "))
            .iter()
            .all(|c| c.contains("--label io.lask.owner=")),
        "{:?}",
        picked(&cs, |c| c.starts_with("run "))
    );
}

#[test]
fn runs_the_finally_blocks_on_sigterm_and_exits_143_leaving_nothing_to_the() {
    let engine = FakeEngine::new("docker");
    let dir = project(PROJECT).on(&engine);
    let r = signalled_container(&dir, &engine, "TERM");
    assert_eq!(r.code, 143);
    assert_contains!(r.err, "E-RUNTIME-INTERRUPTED");
    assert_eq!(dir.read("cleaned"), "");
    pause(500);
    assert!(!reaped(&engine));
}

#[test]
fn runs_the_finally_blocks_on_sigint_and_exits_130() {
    let engine = FakeEngine::new("docker");
    let dir = project(PROJECT).on(&engine);
    let r = signalled_container(&dir, &engine, "INT");
    assert_eq!(r.code, 130);
    assert_eq!(dir.read("cleaned"), "");
}

#[test]
fn stops_at_once_on_a_second_signal_and_the_reaper_removes_the_containers() {
    let engine = FakeEngine::new("docker");
    let dir = project(SLOW_CLEANUP).on(&engine);
    let r = signalled_container(&dir, &engine, "TERM TERM");
    assert_eq!(r.code, 143);
    assert_contains!(r.err, "again: stopping at once");
    wait_until(|| reaped(&engine));
    // The command of the clean-up is stopped with lask, not left behind.
    let left = dir.shell("pgrep -f 'slee[p] 20.0417' || true");
    assert_eq!(left.out, "");
}

#[test]
fn has_the_reaper_remove_the_containers_of_an_invocation_killed_with() {
    let engine = FakeEngine::new("docker");
    let dir = project(PROJECT).on(&engine);
    // 9 is the signal that ended it.
    assert_eq!(signalled_container(&dir, &engine, "KILL").code, 128 + 9);
    wait_until(|| reaped(&engine));
}

#[test]
fn passes_sigterm_on_to_the_program_cmd_runs() {
    let dir = project(&[("main.lask", "internal command { \"sh\" } on #local\n")]);
    let trap = "trap \"echo got-TERM; exit 7\" TERM; touch started; sleep 30 & wait";
    let run = dir.start(["cmd", "sh", "-c", trap]);
    wait_until(|| dir.has("started"));
    pause(300);
    run.signal("TERM");
    let r = run.end();
    assert_eq!(r.code, 7);
    assert_contains!(r.out, "got-TERM");
}
