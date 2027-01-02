//! Stopping a run of local commands on a signal (spec 11.12), and the
//! limits timeout puts on them (spec 8.7, 15.7), seen from the command
//! line against real processes.

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

/// Runs `f`, and sends it these signals once its command has made the file
/// `started`.
fn signalled(dir: &Folder, signals: &str) -> Ran {
    let run = dir.start("run f");
    wait_until(|| dir.has("started"));
    pause(300);
    run.signalled(signals)
}

/// Those of the processes that commands wrote to `pids` that there still
/// are.
fn alive(dir: &Folder) -> Vec<String> {
    let pids = lines(&dir.read("pids"));
    picked(&pids, |pid| dir.shell(&format!("kill -0 {pid}")).code == 0)
}

mod a_signal_stops_a_run_of_local_commands {
    use super::*;

    #[test]
    fn stops_the_command_and_what_it_started_runs_finally_and_exits_130_on() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = try {
  $[#local]{ sleep 30 & echo $! > pids; touch started; wait }
} finally {
  $[#local]{ touch cleaned }
}
",
        )]);
        let r = signalled(&dir, "INT");
        assert_eq!(r.code, 130);
        assert_contains!(r.err, "E-RUNTIME-INTERRUPTED");
        assert!(dir.has("cleaned"));
        assert_eq!(alive(&dir), [""; 0]);
    }

    #[test]
    fn runs_the_finally_block_of_every_computation_started_with_async_and() {
        let dir = project(&[(
            "main.lask",
            r#"part(tag: String): String = try {
  $[#local]{ sleep 30 }
} finally {
  $[#local]{ touch cleaned-#!{tag} }
}
f(): Array<String> = do {
  a = async part("a")
  b = async part("b")
  c = async $[#local]{ touch started; sleep 30 }
  all([a, b, c])
}
"#,
        )]);
        let r = signalled(&dir, "TERM");
        assert_eq!(r.code, 143);
        assert!(dir.has("cleaned-a"));
        assert!(dir.has("cleaned-b"));
        assert_lacks!(r.err, "W-ASYNC-UNAWAITED");
    }

    #[test]
    fn cancels_a_computation_nothing_awaited_and_does_not_report_it() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = do {
  h = async try { $[#local]{ sleep 30 } } finally { $[#local]{ touch cleaned } }
  $[#local]{ touch started; sleep 30 }
}
",
        )]);
        let r = signalled(&dir, "TERM");
        assert_eq!(r.code, 143);
        assert!(dir.has("cleaned"));
        assert_lacks!(r.err, "W-ASYNC-UNAWAITED");
    }

    #[test]
    fn starts_nothing_that_comes_after_the_abandonment() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = do {
  x = $[#local]{ touch started; sleep 30 }
  $[#local]{ touch next }
}
",
        )]);
        let r = signalled(&dir, "INT");
        assert_eq!(r.code, 130);
        pause(300);
        assert!(!dir.has("next"));
    }

    #[test]
    fn runs_no_catch_block_for_the_signal() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = try {
  $[#local]{ touch started; sleep 30 }
} catch (e) {
  $[#local]{ touch caught }
}
",
        )]);
        let r = signalled(&dir, "TERM");
        assert_eq!(r.code, 143);
        assert!(!dir.has("caught"));
    }

    #[test]
    fn stops_a_finally_block_at_once_on_a_second_signal_keeping_the_exit_code() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = try {
  $[#local]{ touch started; sleep 30 }
} finally {
  $[#local]{ sleep 30 & echo $! > pids; wait }
  $[#local]{ touch after }
}
",
        )]);
        let r = signalled(&dir, "INT INT");
        assert_eq!(r.code, 130);
        assert_contains!(r.err, "again: stopping at once");
        pause(300);
        assert!(!dir.has("after"));
        assert_eq!(alive(&dir), [""; 0]);
    }
}

mod what_all_and_race_cancel {
    use super::*;

    #[test]
    fn leaves_nothing_running_that_a_cancelled_computation_started_with_async() {
        let dir = project(&[(
            "main.lask",
            r"f() = all([async do {
  h = async $[#local]{ sleep 1; touch grand }
  await h
}, async $[#local]{ sleep 0.2; exit 4 }])
",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 4);
        pause(1500);
        assert!(!dir.has("grand"));
    }
}

mod timeout_on_local_commands {
    use super::*;

    #[test]
    fn stops_the_command_and_what_it_started_logs_it_as_killed_and_exits_124() {
        let dir = project(&[(
            "main.lask",
            "f(): String = timeout(0.5, \\() -> $[#local]{ sleep 30 & echo $! > pids; echo $$ >> pids; wait })\n",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 124);
        assert_contains!(r.err, "killed");
        assert_contains!(r.err, "E-RUNTIME-TIMEOUT");
        assert_eq!(alive(&dir), [""; 0]);
    }

    #[test]
    fn waits_for_the_finally_block_of_the_body_it_abandons() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = timeout(0.3, \() -> try {
  $[#local]{ sleep 30 }
} finally {
  $[#local]{ sleep 1; touch cleaned }
})
",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 124);
        assert!(dir.has("cleaned"));
    }

    #[test]
    fn kills_a_command_that_ignores_the_termination_request() {
        let dir = project(&[(
            "main.lask",
            "f(): String = timeout(0.3, \\() -> $[#local]{ trap '' TERM; echo $$ > pids; while :; do sleep 0.1; done })\n",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 124);
        assert_eq!(alive(&dir), [""; 0]);
    }

    #[test]
    fn names_the_limit_in_the_failure_a_handler_sees() {
        let dir = project(&[(
            "main.lask",
            "f(): String = try { timeout(0.2, \\() -> $[#local]{ sleep 30 }) } catch (e) { \"#{e.code} #{e.message}\" }\n",
        )]);
        let r = dir.lask("eval --output text f");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "124");
        assert_contains!(r.out, "0.2");
    }
}
