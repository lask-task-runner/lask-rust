//! Concurrency seen from the command line: cancellation and failures nobody awaited (spec 6.3, 8.7, 15.6).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

mod stopping_the_commands_race_cancels {
    use super::*;

    #[test]
    fn stops_the_losing_command_and_what_it_started_and_logs_it_as_killed() {
        let dir = project(&[(
            "main.lask",
            "slow(): String = $[#local] echo $$ > pids; sleep 30 & echo $! >> pids; wait
fast(): String = $[#local] sleep 1; echo fast
f(): String = race([async slow(), async fast()])
",
        )]);
        let r = dir.lask("eval f");
        assert_eq!((r.code, &*r.out), (0, "\"fast\\n\"\n"));
        assert_contains!(r.err, "killed");
        let pids = lines(&dir.read("pids"));
        assert_eq!(pids.len(), 2);
        for pid in pids {
            let alive = dir.shell(&format!("kill -0 {pid}"));
            assert_ne!(alive.code, 0, "{pid}");
        }
    }

    #[test]
    fn stops_the_losing_container_through_the_daemon_by_its_name() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "main.lask",
            "slow(): String = $[#alpine:3.22.2] sleep 30
fast(): String = $[#local] sleep 1; echo fast
f(): String = race([async slow(), async fast()])
",
        )])
        .on(&engine);
        dir.lask("sync");
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        let calls = engine.calls();
        let named = calls.iter().filter(|c| c.starts_with("run "));
        let named = named.filter_map(|c| c.split_once(" --name "));
        let names: Vec<&str> = named.map(|(_, c)| c.split(' ').next().unwrap()).collect();
        let [name] = names[..] else {
            panic!("{names:?}");
        };
        assert!(has(&calls, &format!("stop -t 3 {name}")), "{calls:?}");
        assert!(has(&calls, &format!("rm --force {name}")), "{calls:?}");
    }
}

mod stopping_the_commands_all_cancels_when_one_fails {
    use super::*;

    #[test]
    fn fails_at_the_first_failure_wherever_it_is_and_stops_the_rest() {
        let dir = project(&[(
            "main.lask",
            r"slow() = $[#local] sleep 3; touch marker
quick() = $[#local] sleep 0.5; exit 7
f() = all([async slow(), async quick()])
",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 7);
        assert_contains!(r.err, "killed");
        assert_lacks!(r.err, "W-ASYNC-UNAWAITED");
        pause(4000);
        assert!(!dir.has("marker"));
    }
}

mod never_awaited_async {
    use super::*;

    #[test]
    fn runs_it_to_completion_and_reports_it_keeping_the_exit_code() {
        let dir = project(&[(
            "main.lask",
            r#"f(): String = do {
  h = async $[#local] sh -c 'sleep 1; echo done > side.txt'
  "ok"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"ok\"\n");
        assert_contains!(
            r.err,
            "W-ASYNC-UNAWAITED: the async at main.lask:2:7 was never awaited"
        );
        assert_contains!(r.err, "and completed");
        assert_eq!(dir.read("side.txt"), "done\n");
    }

    #[test]
    fn fails_the_run_with_its_failure_and_prints_no_result() {
        let dir = project(&[(
            "main.lask",
            r#"f(): String = do {
  h = async $[#local] exit 3
  "ok"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 3);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "failed with E-RUNTIME-COMMAND-NONZERO (exit code 3)");
        assert_contains!(r.err, "\nE-RUNTIME-COMMAND-NONZERO: ");
    }

    #[test]
    fn fails_the_run_with_the_first_failure_in_the_order_the_computations() {
        let dir = project(&[(
            "main.lask",
            r#"f(): String = do {
  a = async $[#local] sh -c 'sleep 1; exit 4'
  b = async $[#local] exit 6
  "ok"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 4);
    }

    #[test]
    fn leaves_the_run_as_it_is_when_the_failure_is_caught_where_it_starts() {
        let dir = project(&[(
            "main.lask",
            r#"f(): String = do {
  h = async try { $[#local] { exit 3 } } catch (e) { null }
  "ok"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"ok\"\n");
    }

    #[test]
    fn reports_it_when_the_function_itself_fails_which_keeps_its_own_exit_code() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = do {
  h = async $[#local] echo side
  $[#local] exit 5
}
",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 5);
        assert_contains!(r.err, "W-ASYNC-UNAWAITED: the async at main.lask:2:7");
    }

    #[test]
    fn does_not_report_a_handle_consumed_by_await_all_race_or_another_function() {
        let dir = project(&[(
            "main.lask",
            r#"wait(h: AsyncHandle<String>): String = await h
f(): String = do {
  a = async "a"
  b = async "b"
  c = async "c"
  d = async "d"
  e = async "e"
  x = await a
  ys = all([b, c])
  z = race([d])
  w = wait(e)
  "ok"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r, ran(0, "\"ok\"\n", ""));
    }

    #[test]
    fn does_not_report_the_rest_of_an_all_whose_first_handle_failed() {
        let dir = project(&[(
            "main.lask",
            r"f(): Array<String> = do {
  a = async $[#local] exit 4
  b = async $[#local] echo b
  all([a, b])
}
",
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 4);
        assert_lacks!(r.err, "W-ASYNC-UNAWAITED");
    }

    #[test]
    fn reports_it_as_a_json_lines_warning_under_log_format_json() {
        let dir = project(&[(
            "main.lask",
            r#"f(): String = do {
  h = async $[#local] exit 3
  "ok"
}
"#,
        )]);
        let r = dir.lask("eval --log-format json f");
        assert_eq!(r.code, 3);
        let warnings = picked(&lines(&r.err), |l| l.contains("W-ASYNC-UNAWAITED"));
        assert_eq!(warnings.len(), 1);
        for field in [
            "\"severity\":\"warning\"",
            "\"stage\":\"runtime\"",
            "\"location\":{\"column\":7,\"file\":\"main.lask\",\"line\":2}",
            "\"failure\":{\"code\":\"E-RUNTIME-COMMAND-NONZERO\"",
        ] {
            assert_contains!(warnings.concat(), field);
        }
    }
}
