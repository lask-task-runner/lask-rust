//! Asynchrony and cancellation (spec 6.3, 6.9, 8.6, 8.7, 8.10, 15.6,
//! 15.7), with commands that record what was started, finished and
//! stopped.
//!
//! A computation that fails at once can fail before the others have
//! started their commands, leaving nothing to stop and no `finally` block
//! entered. The ones that fail here first wait a tenth of a second, so
//! that what `race` and `all` do to the others is seen.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lask_eval::host::{Completed, Use};
use lask_eval::task::Evaluated;
use lask_syntax::code::ErrorCode;

use crate::common::{Mock, Outcome, evaluate, exits, prints};

/// What an evaluation did.
struct Ends {
    outcome: Outcome,
    /// What its commands recorded.
    seen: Vec<String>,
    seconds: f64,
}

impl Ends {
    #[track_caller]
    fn value(&self) -> &str {
        self.outcome.as_ref().unwrap()
    }

    fn code(&self) -> Option<ErrorCode> {
        self.outcome.as_ref().unwrap_err().code
    }

    /// The `code` of the error value.
    #[track_caller]
    fn error_code(&self) -> &str {
        let error = &self.outcome.as_ref().unwrap_err().error;
        let code = error.strip_prefix(r#"{"code":"#).unwrap();
        code.split(',').next().unwrap()
    }

    fn count(&self, event: &str) -> usize {
        self.seen.iter().filter(|e| *e == event).count()
    }
}

/// Runs a command of a script:
///
/// - `wait S TAG` records `start TAG`, waits S seconds and records `end
///   TAG`, printing TAG; stopped before then, it records `stop TAG`.
/// - `exit N TAG` records TAG and exits N.
/// - `note TAG` records TAG and prints it.
fn scripted(cx: Use, command: &str, seen: &Mutex<Vec<String>>) -> Evaluated<Completed> {
    let record = |event: String| seen.lock().unwrap().push(event);
    match *command.split(' ').collect::<Vec<_>>() {
        ["wait", seconds, tag] => {
            record(format!("start {tag}"));
            let time = Duration::from_secs_f64(seconds.parse().unwrap());
            let waited = cx.task.sleep(time);
            let how = if waited.is_ok() { "end" } else { "stop" };
            record(format!("{how} {tag}"));
            waited.and_then(|()| prints(tag))
        }
        ["exit", code, tag] => {
            record(tag.to_string());
            exits(code.parse().unwrap(), tag)
        }
        ["note", tag] => {
            record(tag.to_string());
            prints(tag)
        }
        _ => panic!("no such command: {command}"),
    }
}

fn eval(src: &str) -> Ends {
    settled_after(src, Duration::ZERO)
}

/// The same, and what was recorded a while after it ended, to see that
/// nothing it abandoned goes on.
fn eval_settled(src: &str) -> Ends {
    settled_after(src, Duration::from_millis(600))
}

fn settled_after(src: &str, time: Duration) -> Ends {
    let seen = Arc::new(Mutex::default());
    let record = seen.clone();
    let host = Mock::new(move |cx, command| scripted(cx, command, &record));
    let start = Instant::now();
    let outcome = evaluate(&host, src, "f");
    let seconds = start.elapsed().as_secs_f64();
    thread::sleep(time);
    let seen = seen.lock().unwrap().clone();
    Ends {
        outcome,
        seen,
        seconds,
    }
}

// race (spec 15.6)

#[test]
fn returns_the_first_to_finish_wherever_it_stands_and_stops_the_others() {
    let ends = eval("f() = race([async $[#local]{wait 2 slow}, async $[#local]{wait 0.05 fast}])");
    assert_eq!(ends.value(), r#""fast""#);
    assert_eq!(ends.count("stop slow"), 1);
    assert_eq!(ends.count("end slow"), 0);
}

#[test]
fn fails_with_a_failure_that_comes_first_unchanged() {
    let ends = eval(
        r"f() = race([async $[#local]{wait 2 slow}, async do {
  w = $[#local]{wait 0.1 settle}
  $[#local]{exit 5 bad}
}])",
    );
    assert_eq!(ends.code(), Some(ErrorCode::RuntimeCommandNonzero));
    assert_eq!(ends.error_code(), "5");
    assert_eq!(ends.count("stop slow"), 1);
}

#[test]
fn returns_the_result_of_a_single_handle() {
    let ends = eval("f() = race([async $[#local]{note only}])");
    assert_eq!(ends.value(), r#""only""#);
}

#[test]
fn returns_once_the_finally_blocks_of_the_others_have_ended() {
    let ends = eval(
        "f() = race([async try { $[#local]{wait 2 loser} } finally { $[#local]{wait 0.2 cleanup} }, async $[#local]{wait 0.05 fast}])",
    );
    assert_eq!(ends.value(), r#""fast""#);
    assert_eq!(ends.count("end cleanup"), 1);
}

#[test]
fn lets_nothing_a_loser_would_have_done_next_happen() {
    let ends = eval_settled(
        r"f() = race([async do {
  x = $[#local]{wait 0.3 first}
  $[#local]{note after}
}, async $[#local]{wait 0.05 fast}])",
    );
    assert_eq!(ends.value(), r#""fast""#);
    assert_eq!(ends.count("after"), 0);
}

#[test]
fn stops_what_a_loser_started_with_async() {
    let ends = eval_settled(
        r"f() = race([async do {
  h = async $[#local]{wait 0.4 grand}
  await h
}, async $[#local]{wait 0.05 fast}])",
    );
    assert_eq!(ends.value(), r#""fast""#);
    assert_eq!(ends.count("end grand"), 0);
}

// all (spec 15.6)

#[test]
fn returns_the_results_in_the_order_of_the_handles_not_of_finishing() {
    let ends = eval("f() = all([async $[#local]{wait 0.2 a}, async $[#local]{wait 0.05 b}])");
    assert_eq!(ends.value(), r#"["a","b"]"#);
}

#[test]
fn runs_the_computations_at_the_same_time() {
    let ends = eval(
        "f() = all([async $[#local]{wait 0.4 a}, async $[#local]{wait 0.4 b}, async $[#local]{wait 0.4 c}])",
    );
    assert_eq!(ends.value(), r#"["a","b","c"]"#);
    assert!(ends.seconds < 1.1, "{}", ends.seconds);
}

#[test]
fn fails_at_the_first_failure_in_time_wherever_it_stands_and_stops_the_rest() {
    let ends = eval(
        r"f() = all([async $[#local]{wait 2 slow}, async do {
  w = $[#local]{wait 0.1 settle}
  $[#local]{exit 4 bad}
}])",
    );
    assert_eq!(ends.error_code(), "4");
    assert_eq!(ends.count("stop slow"), 1);
    assert!(ends.seconds < 1.5, "{}", ends.seconds);
}

#[test]
fn fails_with_the_failure_that_came_first_when_several_fail() {
    let ends = eval(
        r"f() = all([async do {
  x = $[#local]{wait 0.2 x}
  $[#local]{exit 3 late}
}, async $[#local]{exit 4 early}])",
    );
    assert_eq!(ends.error_code(), "4");
}

#[test]
fn all_returns_once_the_finally_blocks_of_the_others_have_ended() {
    let ends = eval(
        r"f() = all([async try { $[#local]{wait 2 other} } finally { $[#local]{wait 0.2 cleanup} }, async do {
  w = $[#local]{wait 0.1 settle}
  $[#local]{exit 4 bad}
}])",
    );
    assert_eq!(ends.error_code(), "4");
    assert_eq!(ends.count("end cleanup"), 1);
}

#[test]
fn stops_what_the_others_started_with_async_leaving_none_running() {
    let ends = eval_settled(
        r"f() = all([async do {
  h = async $[#local]{wait 0.4 grand}
  await h
}, async do {
  w = $[#local]{wait 0.1 settle}
  $[#local]{exit 4 bad}
}])",
    );
    assert_eq!(ends.error_code(), "4");
    assert_eq!(ends.count("end grand"), 0);
}

#[test]
fn is_the_empty_array_for_no_handles() {
    let ends = eval("hs: Array<AsyncHandle<Number>> = []\nf() = all(hs)");
    assert_eq!(ends.value(), "[]");
}

#[test]
fn reads_a_handle_given_twice_or_already_awaited_as_await_does() {
    let ends = eval(
        r"f() = do {
  h = async $[#local]{note once}
  x = await h
  all([h, h])
}",
    );
    assert_eq!(ends.value(), r#"["once","once"]"#);
    assert_eq!(ends.count("once"), 1);
}

// await (spec 6.3, 8.6)

#[test]
fn re_raises_the_same_failure_every_time() {
    let ends = eval(
        r"f() = do {
  h = async $[#local]{exit 6 bad}
  a = try {
    x = await h
    0
  } catch (e) { e.code }
  b = try {
    y = await h
    0
  } catch (e) { e.code }
  a + b
}",
    );
    assert_eq!(ends.value(), "12");
    assert_eq!(ends.count("bad"), 1);
}

#[test]
fn starts_the_computation_without_waiting_for_it() {
    let ends = eval(
        r"f() = do {
  h = async $[#local]{wait 0.2 bg}
  x = $[#local]{note caller}
  await h
}",
    );
    assert_eq!(ends.value(), r#""bg""#);
    let before_end = ends.seen.split(|e| e == "end bg").next().unwrap();
    assert!(before_end.contains(&"caller".to_string()));
}

// timeout and the finally blocks it abandons (spec 8.10, 15.7)

#[test]
fn waits_for_the_finally_block_of_the_body_it_abandons_past_its_limit() {
    let ends = eval(
        r"f() = timeout(0.1, \() -> try { $[#local]{wait 2 body} } finally { $[#local]{wait 0.3 cleanup} })",
    );
    assert_eq!(ends.code(), Some(ErrorCode::RuntimeTimeout));
    assert_eq!(
        ends.seen,
        ["start body", "stop body", "start cleanup", "end cleanup"]
    );
    assert!(ends.seconds >= 0.4, "{}", ends.seconds);
}

#[test]
fn abandons_a_finally_block_already_running_at_the_limit_and_does_not() {
    let ends = eval(
        r"f() = timeout(0.1, \() -> try { $[#local]{note body} } finally { $[#local]{wait 2 cleanup} })",
    );
    assert_eq!(ends.code(), Some(ErrorCode::RuntimeTimeout));
    assert_eq!(ends.seen, ["body", "start cleanup", "stop cleanup"]);
}

#[test]
fn lets_an_enclosing_timeout_abandon_the_finally_block_an_inner_one_waits() {
    let ends = eval(
        r"f() = timeout(0.3, \() -> timeout(0.05, \() -> try { $[#local]{wait 5 body} } finally { $[#local]{wait 5 cleanup} }))",
    );
    assert_eq!(ends.code(), Some(ErrorCode::RuntimeTimeout));
    assert_eq!(ends.count("stop cleanup"), 1);
    assert!(ends.seconds < 2.0, "{}", ends.seconds);
}

#[test]
fn stops_what_the_body_started_with_async_and_left_running() {
    let ends = eval_settled(
        r"f() = timeout(0.1, \() -> do {
  h = async $[#local]{wait 0.5 bg}
  $[#local]{wait 2 body}
})",
    );
    assert_eq!(ends.code(), Some(ErrorCode::RuntimeTimeout));
    assert_eq!(ends.count("stop bg"), 1);
    assert_eq!(ends.count("end bg"), 0);
}

#[test]
fn runs_the_finally_block_of_a_computation_the_body_started() {
    let ends = eval(
        r"f() = timeout(0.1, \() -> do {
  h = async try { $[#local]{wait 2 bg} } finally { $[#local]{note fin} }
  await h
})",
    );
    assert_eq!(ends.code(), Some(ErrorCode::RuntimeTimeout));
    assert_eq!(ends.count("fin"), 1);
}

#[test]
fn leaves_alone_what_a_body_that_ends_in_time_started() {
    let ends = eval_settled(
        r#"f() = timeout(2, \() -> do {
  h = async $[#local]{wait 0.2 bg}
  "ok"
})"#,
    );
    assert_eq!(ends.value(), r#""ok""#);
    assert_eq!(ends.count("end bg"), 1);
}

// finally runs exactly once (spec 6.9, 8.10)

#[test]
fn on_success() {
    let ends = eval("f() = try { $[#local]{note body} } finally { $[#local]{note fin} }");
    assert_eq!(ends.value(), r#""body""#);
    assert_eq!(ends.seen, ["body", "fin"]);
}

#[test]
fn on_failure_which_goes_on() {
    let ends = eval("f() = try { $[#local]{exit 3 body} } finally { $[#local]{note fin} }");
    assert_eq!(ends.error_code(), "3");
    assert_eq!(ends.seen, ["body", "fin"]);
}

#[test]
fn after_the_catch_block_with_catch_and_finally_both_given() {
    let ends = eval(
        "f() = try { $[#local]{exit 3 body} } catch (e) { $[#local]{note handler} } finally { $[#local]{note fin} }",
    );
    assert_eq!(ends.value(), r#""handler""#);
    assert_eq!(ends.seen, ["body", "handler", "fin"]);
}

#[test]
fn after_a_catch_block_that_fails_whose_failure_goes_on() {
    let ends = eval(
        "f() = try { $[#local]{exit 3 body} } catch (e) { $[#local]{exit 8 handler} } finally { $[#local]{note fin} }",
    );
    assert_eq!(ends.error_code(), "8");
    assert_eq!(ends.seen, ["body", "handler", "fin"]);
}

#[test]
fn innermost_first_when_a_failure_crosses_several() {
    let ends = eval(
        r"f() = try {
  try { $[#local]{exit 3 body} } finally { $[#local]{note inner} }
} finally { $[#local]{note outer} }",
    );
    assert_eq!(ends.error_code(), "3");
    assert_eq!(ends.seen, ["body", "inner", "outer"]);
}

// sequencing (spec 8.4, 8.5, 8.10)

#[test]
fn runs_the_statements_of_a_do_block_in_order_stopping_at_a_failure() {
    let ends = eval(
        r"f() = do {
  a = $[#local]{note one}
  b = $[#local]{exit 2 two}
  $[#local]{note three}
}",
    );
    assert_eq!(ends.error_code(), "2");
    assert_eq!(ends.seen, ["one", "two"]);
}

#[test]
fn stops_map_at_the_first_failure() {
    let ends = eval(
        r"f() = map([\() -> $[#local]{note a}, \() -> $[#local]{exit 5 b}, \() -> $[#local]{note c}], \(g: Function<String>) -> g())",
    );
    assert_eq!(ends.error_code(), "5");
    assert_eq!(ends.seen, ["a", "b"]);
}

#[test]
fn evaluates_only_the_branch_taken() {
    let ends = eval("f() = if (1 < 2) { $[#local]{note yes} } else { $[#local]{note no} }");
    assert_eq!(ends.value(), r#""yes""#);
    assert_eq!(ends.seen, ["yes"]);
}
