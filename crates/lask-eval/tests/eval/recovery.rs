//! Failure and recovery: how a failure becomes an `Error` value and
//! propagates (spec 8.10), `try`, `catch` and `finally` on the paths that
//! are not abandonment (6.9, 8.10), and the functions that retry and wait
//! (15.7), with the lines they write to the execution log (12.2).
//!
//! Delays are 0 wherever the waiting itself is not the point, so that no
//! test waits but those about timing, and those only bound how long a
//! wait takes from below.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

use lask_eval::host::{Completed, Use};
use lask_eval::task::Evaluated;
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use lask_testing::{assert_contains, assert_lacks};

use crate::common::{Mock, Outcome, evaluate, exits, failed, hang, prints};

/// What a run of `f` came to.
struct Ran {
    outcome: Outcome,
    /// The commands it ran, in order.
    ran: Vec<String>,
    /// The lines it wrote to the execution log.
    logged: Vec<String>,
}

impl Ran {
    fn code(&self) -> Option<ErrorCode> {
        self.outcome.as_ref().unwrap_err().code
    }
}

/// Commands by their first word:
///
/// - `ok X` prints X;
/// - `exit N` exits N, printing `exit N` to stderr;
/// - `codes A B ...` exits with the next of its codes at each call, the
///   last one again once they run out, and prints `ok` for a 0;
/// - `count` prints how many times it has been run;
/// - `hang` waits until it is stopped, and `hang_once` only the first
///   time it is run.
///
/// Any other succeeds with no output. `n` is how many times this command
/// has been run.
fn scripted(cx: Use, command: &str, n: usize) -> Evaluated<Completed> {
    let exit = |code: &str| exits(code.parse().unwrap(), format!("exit {code}"));
    match *command.split(' ').collect::<Vec<_>>() {
        ["ok", x] => prints(x),
        ["exit", code] => exit(code),
        ["codes", ref codes @ ..] => match codes[(n - 1).min(codes.len() - 1)] {
            "0" => prints("ok"),
            code => exit(code),
        },
        ["count"] => prints(n.to_string()),
        ["hang"] => hang(cx),
        ["hang_once"] if n == 1 => hang(cx),
        ["hang_once"] => prints("ok"),
        _ => prints(""),
    }
}

/// Evaluates `f` of a program.
fn run(src: &str) -> Ran {
    let calls = Mutex::new(BTreeMap::<String, usize>::new());
    let host = Mock::new(move |cx, command| {
        let n = {
            let mut calls = calls.lock().unwrap();
            let n = calls.entry(command.to_string()).or_default();
            *n += 1;
            *n
        };
        scripted(cx, command, n)
    });
    let outcome = evaluate(&host, src, "f");
    Ran {
        outcome,
        ran: host.ran(),
        logged: host.logged(),
    }
}

fn eval(expression: &str) -> Ran {
    run(&format!("f() = {expression}\n"))
}

/// The same, and how many seconds it took.
fn timed(expression: &str) -> (Ran, f64) {
    let start = Instant::now();
    let ran = eval(expression);
    (ran, start.elapsed().as_secs_f64())
}

#[track_caller]
fn evals_to(expression: &str, value: &str) {
    assert_eq!(eval(expression).outcome.unwrap(), value, "{expression}");
}

#[track_caller]
fn fails(expression: &str, code: ErrorCode) {
    assert_eq!(eval(expression).code(), Some(code), "{expression}");
}

/// Bodies that fail in each way a failure can come about (spec 8.10), the
/// code they fail with, and the `Error` value it becomes.
const FAILURES: [(&str, Option<ErrorCode>, &str); 10] = [
    (
        "$[#local]{exit 7}",
        Some(ErrorCode::RuntimeCommandNonzero),
        r#"{"code":7,"message":"exit 7"}"#,
    ),
    (
        r#"fail(error(42, "mine"))"#,
        None,
        r#"{"code":42,"message":"mine"}"#,
    ),
    (
        r#"fail(error(300, "out of range"))"#,
        None,
        r#"{"code":300,"message":"out of range"}"#,
    ),
    (
        r#"fail(error(1.5, "not an integer"))"#,
        None,
        r#"{"code":1.5,"message":"not an integer"}"#,
    ),
    (
        "to_string(1 / 0)",
        Some(ErrorCode::RuntimeDivByZero),
        r#"{"code":2,"message":"division by zero"}"#,
    ),
    (
        "to_string([1][5])",
        Some(ErrorCode::RuntimeAccess),
        r#"{"code":2,"message":"array index out of range: 5 (length 1)"}"#,
    ),
    (
        "to_json(backoff_fixed(0 - 1, 1))",
        Some(ErrorCode::RuntimeValue),
        r#"{"code":2,"message":"backoff_fixed takes a finite, non-negative delay, not -1"}"#,
    ),
    (
        r#"read_file("missing.txt", #local)"#,
        Some(ErrorCode::IoFs),
        r#"{"code":3,"message":"no such file: 'missing.txt'"}"#,
    ),
    (
        r"timeout(0.05, \() -> $[#local]{hang})",
        Some(ErrorCode::RuntimeTimeout),
        r#"{"code":124,"message":"timed out after 0.05s"}"#,
    ),
    (
        r"to_string(until([0], \(v: Number) -> v > 1, \() -> 1))",
        Some(ErrorCode::RuntimeUntilExhausted),
        r#"{"code":124,"message":"condition not met after 2 checks; last value: 1"}"#,
    ),
];

/// A body as a function of no arguments. The result type is written,
/// since the body of a lambda does not take it from the call.
fn body(b: &str) -> String {
    format!(r"\(): String -> {b}")
}

/// A failure of each way, uncaught, as the handler of `recover` is given
/// it, and as `retry` and `retry_if` re-raise it.
#[test]
fn each_failure_propagates_as_its_error() {
    for (b, code, error) in FAILURES {
        let r = run(&format!("f(): String = {b}\n"));
        assert_eq!(r.outcome, failed(code, error), "{b}");
    }
}

#[test]
fn recover_gives_its_handler_the_error_of_each_failure() {
    for (b, _, error) in FAILURES {
        let handler = r"\(e: Error) -> to_json(e)";
        let r = eval(&format!("recover({}, {handler})", body(b)));
        assert_eq!(r.outcome.unwrap(), Json::string(error).to_string(), "{b}");
    }
}

#[test]
fn re_raises_each_failure_once_the_delays_run_out() {
    for (b, code, error) in FAILURES {
        let r = eval(&format!("retry([0], {})", body(b)));
        assert_eq!(r.outcome, failed(code, error), "{b}");
    }
}

#[test]
fn re_raises_each_failure_that_retry_if_declines() {
    for (b, code, error) in FAILURES {
        let declines = r"\(e: Error) -> false";
        let r = eval(&format!("retry_if([0, 0], {declines}, {})", body(b)));
        assert_eq!(r.outcome, failed(code, error), "{b}");
    }
}

#[test]
fn rejects_a_strategy_outside_its_domain() {
    for strategy in [
        "backoff_fixed(1, 0 - 1)",
        "backoff_fixed(1, 0.5)",
        "backoff_linear(0 - 1, 1, 1)",
        "backoff_linear(1, 0 - 1, 1)",
        "backoff_linear(1, 1, 0 - 1)",
        "backoff_linear(1, 1, 2.5)",
        "backoff_exponential(0 - 1, 2, 1)",
        "backoff_exponential(1, 0 - 2, 1)",
        "backoff_exponential(1, 2, 0 - 1)",
        "backoff_exponential(1, 2, 0.5)",
    ] {
        fails(&format!("to_json({strategy})"), ErrorCode::RuntimeValue);
    }
}

#[test]
fn makes_one_attempt_more_than_there_are_delays() {
    for n in 0..4 {
        let delays = vec!["0"; n].join(", ");
        for expression in [
            format!(r"retry([{delays}], \() -> $[#local]{{exit 7}})"),
            format!(r"retry_if([{delays}], \(e: Error) -> true, \() -> $[#local]{{exit 7}})"),
            format!(r"until([{delays}], \(v: String) -> false, \() -> $[#local]{{count}})"),
        ] {
            assert_eq!(eval(&expression).ran.len(), n + 1, "{expression}");
        }
    }
}

// the Error value of a failure (spec 8.10)

#[test]
fn keeps_a_code_that_is_not_an_exit_code_as_it_is_when_caught() {
    evals_to(
        r#"try { fail(error(0, "zero")) } catch (e) { e.code }"#,
        "0",
    );
    evals_to(
        r#"try { fail(error(0 - 3, "negative")) } catch (e) { e.code }"#,
        "-3",
    );
}

#[test]
fn makes_error_code_message_the_record_code_message() {
    evals_to(r#"error(3, "m") == {code: 3, message: "m"}"#, "true");
}

// recover (spec 8.10)

#[test]
fn returns_the_bodys_value_and_does_not_evaluate_the_handler() {
    let r = eval(r"recover(\() -> $[#local]{ok body}, \(e: Error) -> $[#local]{ok handler})");
    assert_eq!(r.outcome.unwrap(), r#""body""#);
    assert_eq!(r.ran, ["ok body"]);
}

#[test]
fn returns_the_handlers_value_when_the_body_fails() {
    let r = eval(r"recover(\() -> $[#local]{exit 7}, \(e: Error) -> $[#local]{ok handler})");
    assert_eq!(r.outcome.unwrap(), r#""handler""#);
    assert_eq!(r.ran, ["exit 7", "ok handler"]);
}

#[test]
fn lets_a_failure_of_the_handler_propagate_without_catching_it_again() {
    let r = eval(r"recover(\() -> $[#local]{exit 7}, \(e: Error) -> $[#local]{exit 8})");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":8,"message":"exit 8"}"#
        )
    );
    assert_eq!(r.ran, ["exit 7", "exit 8"]);
}

#[test]
fn lets_an_enclosing_recover_catch_the_failure_of_a_handler() {
    evals_to(
        r#"recover(\() -> recover(\(): Number -> fail(error(1, "a")), \(e: Error): Number -> fail(error(e.code + 1, "b"))), \(e: Error) -> e.code)"#,
        "2",
    );
}

#[test]
fn re_raises_with_fail_the_error_it_was_given_unchanged() {
    assert_eq!(
        eval(r"recover(\() -> $[#local]{exit 7}, \(e: Error): String -> fail(e))").outcome,
        failed(None, r#"{"code":7,"message":"exit 7"}"#)
    );
}

// try and catch (spec 6.9, 8.10)

#[test]
fn does_not_catch_a_failure_of_its_own_catch_block() {
    let r = eval("try { $[#local]{exit 7} } catch (e) { $[#local]{exit 8} }");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":8,"message":"exit 8"}"#
        )
    );
    assert_eq!(r.ran, ["exit 7", "exit 8"]);
}

#[test]
fn binds_the_error_of_the_failure_to_the_name_of_the_catch() {
    evals_to(
        r##"try { $[#local]{exit 7} } catch (e) { "#{e.code}: #{e.message}" }"##,
        r#""7: exit 7""#,
    );
}

// try and finally, on success and failure (spec 6.9, 8.10)

#[test]
fn runs_the_finally_block_once_after_a_body_that_succeeds_and_returns_the() {
    let r = eval("try { $[#local]{ok body} } finally { $[#local]{ok finally} }");
    assert_eq!(r.outcome.unwrap(), r#""body""#);
    assert_eq!(r.ran, ["ok body", "ok finally"]);
}

#[test]
fn runs_the_finally_block_once_after_a_body_that_fails_and_propagates_the() {
    let r = eval("try { $[#local]{exit 7} } finally { $[#local]{ok finally} }");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":7,"message":"exit 7"}"#
        )
    );
    assert_eq!(r.ran, ["exit 7", "ok finally"]);
}

#[test]
fn propagates_a_failure_of_the_finally_block_after_a_body_that_succeeds() {
    let r = eval("try { $[#local]{ok body} } finally { $[#local]{exit 9} }");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":9,"message":"exit 9"}"#
        )
    );
    assert_eq!(r.ran, ["ok body", "exit 9"]);
}

#[test]
fn propagates_a_failure_of_the_finally_block_in_place_of_the_bodys() {
    let r = eval("try { $[#local]{exit 7} } finally { $[#local]{exit 9} }");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":9,"message":"exit 9"}"#
        )
    );
    assert_eq!(r.ran, ["exit 7", "exit 9"]);
}

#[test]
fn behaves_as_the_expansion_through_recover_that_6_9_gives_it() {
    // The same Error and the same commands; the `fail(e)` of the expansion
    // re-raises without the diagnostic code of the original failure.
    let bodies = [
        "$[#local]{ok body}",
        "$[#local]{exit 7}",
        r#"fail(error(300, "m"))"#,
    ];
    for b in bodies {
        for f in ["$[#local]{ok finally}", "$[#local]{exit 9}"] {
            let sugar = run(&format!("f(): String = try {{ {b} }} finally {{ {f} }}"));
            let expanded = run(&format!(
                "f(): String = do {{
  v = recover({}, \\(e: Error): String -> do {{
    {f}
    fail(e)
  }})
  {f}
  v
}}",
                body(b)
            ));
            let seen = |r: Ran| (r.outcome.map_err(|f| f.error), r.ran);
            assert_eq!(seen(sugar), seen(expanded));
        }
    }
}

// try, catch and finally together (spec 6.9, 8.10)

#[test]
fn runs_only_the_body_and_the_finally_block_when_the_body_succeeds() {
    let r = eval(
        "try { $[#local]{ok body} } catch (e) { $[#local]{ok handler} } finally { $[#local]{ok finally} }",
    );
    assert_eq!(r.outcome.unwrap(), r#""body""#);
    assert_eq!(r.ran, ["ok body", "ok finally"]);
}

#[test]
fn returns_the_catch_blocks_value_the_finally_block_run_once_after_it() {
    let r = eval(
        "try { $[#local]{exit 7} } catch (e) { $[#local]{ok handler} } finally { $[#local]{ok finally} }",
    );
    assert_eq!(r.outcome.unwrap(), r#""handler""#);
    assert_eq!(r.ran, ["exit 7", "ok handler", "ok finally"]);
}

#[test]
fn propagates_a_failure_of_the_catch_block_the_finally_block_run_once() {
    let r = eval(
        "try { $[#local]{exit 7} } catch (e) { $[#local]{exit 8} } finally { $[#local]{ok finally} }",
    );
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":8,"message":"exit 8"}"#
        )
    );
    assert_eq!(r.ran, ["exit 7", "exit 8", "ok finally"]);
}

#[test]
fn does_not_catch_a_failure_of_the_finally_block_in_its_own_catch_block() {
    let r = eval(
        "try { $[#local]{ok body} } catch (e) { $[#local]{ok handler} } finally { $[#local]{exit 9} }",
    );
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":9,"message":"exit 9"}"#
        )
    );
    assert_eq!(r.ran, ["ok body", "exit 9"]);
}

#[test]
fn runs_the_finally_block_of_each_attempt_a_retry_makes() {
    let r =
        eval(r"retry([0, 0], \() -> try { $[#local]{exit 7} } finally { $[#local]{ok finally} })");
    assert_eq!(r.ran, ["exit 7", "ok finally"].repeat(3));
}

#[test]
fn runs_the_finally_block_once_around_a_timeout_that_fails() {
    let r =
        eval(r"try { timeout(0.05, \() -> $[#local]{hang}) } finally { $[#local]{ok finally} }");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeTimeout,
            r#"{"code":124,"message":"timed out after 0.05s"}"#
        )
    );
    assert_eq!(r.ran, ["hang", "ok finally"]);
}

// strategies (spec 15.7)

#[test]
fn builds_each_strategy_count_delays_long() {
    evals_to("backoff_fixed(0.5, 2)", "[0.5,0.5]");
    evals_to("backoff_linear(1, 0.5, 3)", "[1,1.5,2]");
    evals_to("backoff_linear(0, 0, 2)", "[0,0]");
    evals_to("backoff_exponential(2, 0, 3)", "[2,0,0]");
    evals_to("backoff_exponential(3, 1, 2)", "[3,3]");
    evals_to("backoff_exponential(1, 2, 0)", "[]");
    evals_to("backoff_linear(1, 2, 0)", "[]");
}

#[test]
fn rejects_a_linear_strategy_growing_past_a_representable_delay() {
    fails(
        "to_json(backoff_linear(pow(10, 308), pow(10, 308), 2))",
        ErrorCode::RuntimeValue,
    );
}

#[test]
fn accepts_an_exponential_strategy_of_zeros_which_grows_past_nothing() {
    evals_to("backoff_exponential(0, pow(10, 300), 3)", "[0,0,0]");
}

#[test]
fn accepts_an_exponential_strategy_whose_delays_are_representable_though_a() {
    evals_to(
        "size(backoff_exponential(pow(10, 0 - 300), pow(10, 200), 3))",
        "3",
    );
}

#[test]
fn accepts_a_count_of_up_to_1000000() {
    evals_to("size(backoff_fixed(0, 1000000))", "1000000");
}

#[test]
fn rejects_a_count_above_1000000_saying_so() {
    let r = eval("backoff_fixed(0, 1000001)");
    assert_eq!(r.code(), Some(ErrorCode::RuntimeValue));
    let error = r.outcome.unwrap_err().error;
    assert_contains!(error, "takes a count of at most 1000000, not 1000001");
}

// the number of attempts (spec 15.7)

#[test]
fn stops_at_the_attempt_that_succeeds_and_returns_its_value() {
    let r = eval(r"retry([0, 0, 0, 0], \() -> $[#local]{codes 7 7 0})");
    assert_eq!(r.outcome.unwrap(), r#""ok""#);
    assert_eq!(r.ran.len(), 3);
}

#[test]
fn checks_a_strategy_before_the_first_attempt_whatever_the_attempts_would() {
    for expression in [
        r"retry([0, 0 - 1], \() -> $[#local]{ok body})",
        r#"retry_if([0 - 1], \(e: Error) -> $[#local]{ok when} == "when", \() -> $[#local]{exit 7})"#,
        r"until([0, 0 - 1], \(v: String) -> true, \() -> $[#local]{ok body})",
    ] {
        let r = eval(expression);
        assert_eq!(r.code(), Some(ErrorCode::RuntimeValue));
        assert!(r.ran.is_empty(), "{:?}", r.ran);
    }
}

// the predicate of retry_if (spec 15.7)

#[test]
fn is_given_the_error_of_the_failure() {
    let r = eval(
        r#"retry_if([0], \(e: Error) -> e.code == 7 && e.message == "exit 7", \() -> $[#local]{codes 7 0})"#,
    );
    assert_eq!(r.outcome.unwrap(), r#""ok""#);
}

#[test]
fn stops_at_the_first_failure_it_declines_which_is_re_raised() {
    let r = eval(r"retry_if([0, 0, 0], \(e: Error) -> e.code == 7, \() -> $[#local]{codes 7 8 0})");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":8,"message":"exit 8"}"#
        )
    );
    assert_eq!(r.ran.len(), 2);
}

#[test]
fn propagates_its_own_failure_in_place_of_the_bodys_without_retrying() {
    let r = eval(
        r#"retry_if([0, 0], \(e: Error): Bool -> fail(error(9, "when")), \() -> $[#local]{exit 7})"#,
    );
    assert_eq!(r.outcome, failed(None, r#"{"code":9,"message":"when"}"#));
    assert_eq!(r.ran, ["exit 7"]);
}

// until (spec 15.7)

#[test]
fn checks_at_once_without_a_delay_and_returns_the_value_accepted() {
    let (r, seconds) = timed(r#"until([5], \(v: String) -> v == "1", \() -> $[#local]{count})"#);
    assert_eq!(r.outcome.unwrap(), r#""1""#);
    assert!(seconds < 4.0, "{seconds}");
}

#[test]
fn gives_the_condition_each_value_and_returns_the_first_it_accepts() {
    let r = eval(r#"until([0, 0, 0, 0], \(v: String) -> v == "3", \() -> $[#local]{count})"#);
    assert_eq!(r.outcome.unwrap(), r#""3""#);
    assert_eq!(r.ran.len(), 3);
}

#[test]
fn fails_with_code_124_the_number_of_checks_and_the_last_value_once_the() {
    assert_eq!(
        eval(r"until([0, 0], \(v: String) -> false, \() -> $[#local]{count})").outcome,
        failed(
            ErrorCode::RuntimeUntilExhausted,
            r#"{"code":124,"message":"condition not met after 3 checks; last value: \"3\""}"#
        )
    );
}

#[test]
fn masks_a_secret_in_the_last_value_it_names() {
    let r = eval(
        r#"until([], \(v: String) -> false, \() -> mark_secret("recovery-spec-secret-value"))"#,
    );
    assert_lacks!(r.outcome.unwrap_err().error, "recovery-spec-secret-value");
}

#[test]
fn lets_a_failure_of_the_body_propagate_unchanged_without_checking_again() {
    let r = eval(r"until([0, 0], \(v: String) -> false, \() -> $[#local]{exit 7})");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":7,"message":"exit 7"}"#
        )
    );
    assert_eq!(r.ran.len(), 1);
}

#[test]
fn lets_a_failure_of_the_condition_propagate_without_checking_again() {
    let r = eval(
        r#"until([0, 0], \(v: String): Bool -> fail(error(9, "done")), \() -> $[#local]{count})"#,
    );
    assert_eq!(r.outcome, failed(None, r#"{"code":9,"message":"done"}"#));
    assert_eq!(r.ran.len(), 1);
}

// timeout (spec 15.7)

#[test]
fn rejects_a_limit_that_is_not_positive_before_running_the_body() {
    for limit in ["0", "0 - 1", "0 - 0.5"] {
        let r = eval(&format!(r"timeout({limit}, \() -> $[#local]{{ok body}})"));
        assert_eq!(r.code(), Some(ErrorCode::RuntimeValue));
        assert!(r.ran.is_empty(), "{:?}", r.ran);
    }
}

#[test]
fn accepts_a_fraction_of_a_second() {
    evals_to(r"timeout(2.5, \() -> $[#local]{ok body})", r#""body""#);
}

#[test]
fn returns_the_bodys_own_failure_when_it_fails_in_time_even_one_of_code_124() {
    assert_eq!(
        eval(r"timeout(5, \() -> $[#local]{exit 7})").outcome,
        failed(
            ErrorCode::RuntimeCommandNonzero,
            r#"{"code":7,"message":"exit 7"}"#
        )
    );
    assert_eq!(
        eval(r#"timeout(5, \(): String -> fail(error(124, "mine")))"#).outcome,
        failed(None, r#"{"code":124,"message":"mine"}"#)
    );
}

#[test]
fn is_the_inner_limit_that_passes_first_when_the_inner_one_is_shorter() {
    assert_eq!(
        eval(r"timeout(5, \() -> timeout(0.05, \() -> $[#local]{hang}))").outcome,
        failed(
            ErrorCode::RuntimeTimeout,
            r#"{"code":124,"message":"timed out after 0.05s"}"#
        )
    );
}

#[test]
fn is_the_outer_limit_that_passes_first_when_the_outer_one_is_shorter() {
    assert_eq!(
        eval(r"timeout(0.05, \() -> timeout(5, \() -> $[#local]{hang}))").outcome,
        failed(
            ErrorCode::RuntimeTimeout,
            r#"{"code":124,"message":"timed out after 0.05s"}"#
        )
    );
}

#[test]
fn abandons_an_inner_try_along_with_the_rest_of_the_body() {
    assert_eq!(eval(r#"timeout(0.1, \() -> try { timeout(5, \() -> $[#local]{hang}) } catch (e) { "caught" })"#).outcome, failed(ErrorCode::RuntimeTimeout, r#"{"code":124,"message":"timed out after 0.1s"}"#));
}

#[test]
fn raises_an_inner_timeout_as_a_failure_a_try_in_the_outer_body_catches() {
    evals_to(
        r#"timeout(5, \() -> try { timeout(0.05, \() -> $[#local]{hang}) } catch (e) { "caught #{e.code}" })"#,
        r#""caught 124""#,
    );
}

// timeout composed with retrying and waiting (spec 15.7)

#[test]
fn bounds_each_attempt_when_it_is_inside_the_retry() {
    let r = eval(r"retry([0, 0], \() -> timeout(0.05, \() -> $[#local]{hang}))");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeTimeout,
            r#"{"code":124,"message":"timed out after 0.05s"}"#
        )
    );
    assert_eq!(r.ran, ["hang", "hang", "hang"]);
}

#[test]
fn lets_a_later_attempt_succeed_after_an_attempt_that_timed_out() {
    let r = eval(r"retry([0], \() -> timeout(0.05, \() -> $[#local]{hang_once}))");
    assert_eq!(r.outcome.unwrap(), r#""ok""#);
    assert_eq!(r.ran, ["hang_once", "hang_once"]);
}

#[test]
fn bounds_every_attempt_and_every_delay_together_when_it_is_around_the() {
    let (r, seconds) = timed(r"timeout(0.2, \() -> retry([5, 5], \() -> $[#local]{exit 7}))");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeTimeout,
            r#"{"code":124,"message":"timed out after 0.2s"}"#
        )
    );
    assert_eq!(r.ran, ["exit 7"]);
    assert!(seconds < 4.0, "{seconds}");
}

#[test]
fn gives_up_on_an_until_with_code_124_of_the_timeout_not_of_until() {
    let (r, seconds) =
        timed(r"timeout(0.2, \() -> until([5], \(v: String) -> false, \() -> $[#local]{count}))");
    assert_eq!(
        r.outcome,
        failed(
            ErrorCode::RuntimeTimeout,
            r#"{"code":124,"message":"timed out after 0.2s"}"#
        )
    );
    assert!(seconds < 4.0, "{seconds}");
}

#[test]
fn is_not_retried_by_until_whose_bodys_failure_propagates() {
    let r =
        eval(r"until([0, 0], \(v: String) -> true, \() -> timeout(0.05, \() -> $[#local]{hang}))");
    assert_eq!(r.code(), Some(ErrorCode::RuntimeTimeout));
    assert_eq!(r.ran, ["hang"]);
}

// waiting for the delays (spec 15.7)

#[test]
fn waits_for_each_delay_between_attempts() {
    let (r, seconds) = timed(r"retry([0.1, 0.1], \() -> $[#local]{exit 7})");
    assert_eq!(r.ran.len(), 3);
    assert!(seconds >= 0.2, "{seconds}");
}

#[test]
fn waits_for_each_delay_between_checks() {
    let (r, seconds) = timed(r"until([0.1, 0.1], \(v: String) -> false, \() -> $[#local]{count})");
    assert_eq!(r.ran.len(), 3);
    assert!(seconds >= 0.2, "{seconds}");
}

// the execution log of retrying and waiting (spec 12.2, 15.7)

#[test]
fn writes_one_line_for_each_retry_naming_the_attempt_the_code_and_the_delay() {
    let r = eval(r"retry([0.01, 0.02], \() -> $[#local]{exit 7})");
    let [first, second] = &*r.logged else {
        panic!("{:?}", r.logged);
    };
    for (line, attempt, delay) in [(first, "1", "0.01s"), (second, "2", "0.02s")] {
        assert_contains!(line, format!("attempt {attempt}"));
        assert_contains!(line, "code 7");
        assert_contains!(line, delay);
    }
}

#[test]
fn writes_no_line_for_the_attempt_that_succeeds_or_for_the_last_one() {
    let logged = |expression| eval(expression).logged.len();
    assert_eq!(logged(r"retry([0, 0, 0], \() -> $[#local]{codes 7 0})"), 1);
    assert_eq!(logged(r"retry([0], \() -> $[#local]{exit 7})"), 1);
}

#[test]
fn writes_no_line_for_a_failure_retry_if_declines() {
    let r = eval(r"retry_if([0, 0], \(e: Error) -> false, \() -> $[#local]{exit 7})");
    assert!(r.logged.is_empty(), "{:?}", r.logged);
}

#[test]
fn writes_one_line_for_each_miss_of_until_that_a_delay_follows() {
    let logged = |condition: &str| {
        let count = r"\() -> $[#local]{count}";
        let logged = eval(&format!("until([0, 0], {condition}, {count})")).logged;
        logged.len()
    };
    assert_eq!(logged(r#"\(v: String) -> v == "3""#), 2);
    assert_eq!(logged(r"\(v: String) -> true"), 0);
}
