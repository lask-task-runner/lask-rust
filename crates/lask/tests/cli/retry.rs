//! Failures as the process ends with them, and retrying and waiting
//! with real commands: the exit code an uncaught 'Error' gives
//! (spec 8.10, 11.3), the masking of its message (12.8), the lines a
//! retry writes to the execution log (12.2, 15.7), and the stopping of
//! a command a `timeout` abandons (15.7).
//!
//! The waits are fractions of a second, and a bound on how long a run
//! takes is only there to tell a stopped command from one that ran to
//! its end, several seconds later.

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

use lask_syntax::json::Json;
use std::time::Instant;

const PROGRAM: &[(&str, &str)] = &[(
    "main.lask",
    r##"code(n: Number): Number = fail(error(n, "code #{n}"))
exit_seven(): String = $[#local] sh -c 'echo nope >&2; exit 7'
retried(): String = retry([0.01, 0.02], \() -> exit_seven())
declined(): String = retry_if([0, 0], \(e: Error) -> e.code == 2, \() -> exit_seven())
polled(): String = until([0, 0], \(v: String) -> v == "ready", \() -> $[#local]{echo waiting})
slow(): String = $[#local] sleep 5
limited(): String = timeout(0.2, \() -> slow())
per_attempt(): String = retry([0], \() -> timeout(0.2, \() -> slow()))
divided(): Number = 1 / 0
missing(): String = read_file("missing.txt", #local)
leaked(--token!!: String): Number = fail(error(3, "token #{token} rejected"))
faithful(--token!!: String): String = try { fail(error(3, "token #{token} rejected")) } catch (e) { e.message }
"##,
)];

fn run(args: &str) -> Ran {
    project(PROGRAM).lask(args)
}

/// Asserts the exit code of `code(n)`, which fails with the code `n`.
fn assert_exits(code: &str, expected: i32) {
    let r = run(&format!("run code {code}"));
    assert_eq!(r.code, expected);
    assert_contains!(r.err, format!("code {code}"));
}

/// The lines of its log with this in them.
fn logged(r: &Ran, part: &str) -> Vec<String> {
    picked(&lines(&r.err), |line| line.contains(part))
}

mod the_exit_code_of_an_uncaught_error {
    use super::*;

    #[test]
    fn exits_1_for_the_code_1() {
        assert_exits("1", 1);
    }

    #[test]
    fn exits_42_for_the_code_42() {
        assert_exits("42", 42);
    }

    #[test]
    fn exits_255_for_the_code_255() {
        assert_exits("255", 255);
    }

    #[test]
    fn exits_1_for_the_code_0() {
        assert_exits("0", 1);
    }

    #[test]
    fn exits_1_for_a_negative_code() {
        assert_exits("-3", 1);
    }

    #[test]
    fn exits_1_for_the_code_1_5() {
        assert_exits("1.5", 1);
    }

    #[test]
    fn exits_1_for_the_code_256() {
        assert_exits("256", 1);
    }

    #[test]
    fn exits_1_for_the_code_18446744073709551623() {
        assert_exits("18446744073709551623", 1);
    }

    #[test]
    fn exits_1_for_a_code_that_is_not_an_integer_however_close_to_one() {
        assert_eq!(run("run code 7.0000000000000001").code, 1);
    }

    #[test]
    fn exits_2_for_a_runtime_error_and_3_for_an_external_i_o_error() {
        let r = run("run divided");
        assert_eq!(r.code, 2);
        assert_contains!(r.err, "E-RUNTIME-DIV-BY-ZERO");
        let r = run("run missing");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-FS");
    }
}

mod the_code_a_retry_re_raises {
    use super::*;

    #[test]
    fn exits_with_the_commands_code_once_the_delays_run_out() {
        let r = run("run retried");
        assert_eq!(r.code, 7);
        assert_contains!(r.err, "E-RUNTIME-COMMAND-NONZERO: nope");
    }

    #[test]
    fn exits_with_the_commands_code_when_retry_if_declines_the_failure() {
        let r = run("run declined");
        assert_eq!(r.code, 7);
        assert_eq!(logged(&r, " $ sh -c").len(), 1);
    }

    #[test]
    fn exits_124_when_the_delays_of_until_run_out() {
        let r = run("run polled");
        assert_eq!(r.code, 124);
        assert_contains!(
            r.err,
            "E-RUNTIME-UNTIL-EXHAUSTED: condition not met after 3 checks"
        );
    }
}

mod the_message_of_an_uncaught_error {
    use super::*;

    #[test]
    fn masks_a_secret_in_the_diagnostic() {
        let r = run("run leaked --token recovery-e2e-token");
        assert_eq!(r.code, 3);
        assert_lacks!(r.err, "recovery-e2e-token");
        assert_contains!(r.err, "token *** rejected");
    }

    #[test]
    fn leaves_the_message_alone_as_the_program_sees_it() {
        let r = run("eval faithful --token recovery-e2e-token");
        assert_eq!(r.out, "\"token recovery-e2e-token rejected\"\n");
    }
}

mod the_execution_log_of_a_retry {
    use super::*;

    #[test]
    fn writes_one_line_for_each_retry_at_info_naming_the_attempt_the_code_and() {
        let retries = logged(&run("run retried"), "retry:");
        let expected = [
            ["attempt 1 of 3", "in 0.01s"],
            ["attempt 2 of 3", "in 0.02s"],
        ];
        assert_eq!(retries.len(), expected.len());
        for (line, [attempt, delay]) in retries.iter().zip(expected) {
            for part in [" info ", "code 7", attempt, delay] {
                assert_contains!(line, part);
            }
        }
    }

    #[test]
    fn writes_one_line_for_each_miss_of_until_that_a_delay_follows() {
        assert_eq!(logged(&run("run polled"), "until:").len(), 2);
    }

    #[test]
    fn writes_the_lines_in_json_with_the_fields_12_2_requires() {
        let r = run("run --log-format json retried");
        let logged = (r.err.lines()).filter_map(|line| Json::parse(line).ok());
        let retries: Vec<Json> = logged
            .filter(|line| text(line, "message").starts_with("retry:"))
            .collect();
        assert_eq!(retries.len(), 2);
        for line in &retries {
            assert_eq!(text(line, "level"), "info");
            for key in ["timestamp", "traceId"] {
                assert!(line.get(key).is_some(), "{key}: {line}");
            }
            assert_eq!(text(line.get("context").unwrap(), "function"), "retried");
        }
    }
}

mod timeout_with_real_commands {
    use super::*;

    #[test]
    fn stops_the_command_at_the_limit_and_exits_124() {
        let since = Instant::now();
        let r = run("run limited");
        assert_eq!(r.code, 124);
        assert_contains!(r.err, "E-RUNTIME-TIMEOUT: timed out after 0.2s");
        assert_contains!(r.err, "] killed");
        assert!(since.elapsed().as_secs_f64() < 4.5);
    }

    #[test]
    fn bounds_each_attempt_when_it_is_inside_a_retry() {
        let since = Instant::now();
        let r = run("run per_attempt");
        assert_eq!(r.code, 124);
        assert_eq!(logged(&r, " $ sleep 5").len(), 2);
        assert_eq!(logged(&r, "] killed").len(), 2);
        assert_eq!(
            logged(&r, "retry: attempt 1 of 2 failed with code 124").len(),
            1
        );
        assert!(since.elapsed().as_secs() < 9);
    }
}
