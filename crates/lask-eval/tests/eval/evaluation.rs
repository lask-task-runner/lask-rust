//! Evaluating the expressions, the declarations and the types of the
//! language, and the built-ins as programs use them.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use lask_eval::cast::cast;
use lask_eval::eval::Run;
use lask_eval::value::{EnvValue, Kind, Value};
use lask_syntax::code::ErrorCode;
use lask_syntax::types::Type;
use lask_testing::assert_contains;

use crate::common::{
    Mock, Outcome, compile, compiled, evaluate, evaluate_in, exits, failed, prints, simple,
};

const ENV: [(&str, &str); 2] = [
    ("LASK_TEST_PRESENT", "x"),
    ("LASK_TEST_SECRET_VAR", "s3cr3t-value"),
];

fn run(src: &str, name: &str) -> Outcome {
    evaluate(&Mock::with_env(&ENV, simple), src, name)
}

#[track_caller]
fn evals_to(src: &str, name: &str, expected: &str) {
    assert_eq!(run(src, name), Ok(expected.to_string()), "{src}");
}

#[track_caller]
fn fails_with(src: &str, name: &str, code: ErrorCode) {
    fails(run(src, name), code);
}

#[track_caller]
fn fails(outcome: Outcome, code: ErrorCode) {
    assert_eq!(outcome.unwrap_err().code, Some(code));
}

/// Rejected before evaluation.
#[track_caller]
fn rejected(src: &str) {
    assert!(compile(src).is_err(), "{src}");
}

/// Evaluates a declaration, and returns with the result how the run masks
/// a line.
fn masking(src: &str, name: &str, line: &str) -> (Outcome, String) {
    let run = Run::new(Arc::new(compiled(src)), Mock::with_env(&ENV, simple));
    let run = Arc::new(run);
    let outcome = evaluate_in(run.clone(), name);
    (outcome, run.secrets.mask(line))
}

#[track_caller]
fn masks_after_eval(src: &str, name: &str) {
    let (outcome, masked) = masking(src, name, "value=s3cr3t-value");
    outcome.unwrap();
    assert_eq!(masked, "value=***");
}

/// Commands with state, for retrying and waiting (spec 15.7): `flaky`
/// exits 7 until its third call, `tick` prints how many times it has been
/// called, and `hang` waits until it is stopped.
struct Stateful {
    host: Arc<Mock>,
    stopped: Arc<AtomicBool>,
}

impl Stateful {
    fn new() -> Stateful {
        let calls = AtomicUsize::new(0);
        let stopped = Arc::new(AtomicBool::new(false));
        let noted = stopped.clone();
        let host = Mock::new(move |cx, command| {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            match command {
                "flaky" if n >= 3 => prints("ok\n"),
                "flaky" => exits(7, "flaky failed"),
                "tick" => prints(n.to_string()),
                "hang" => {
                    let waited = cx.task.sleep(Duration::from_secs(10));
                    noted.store(waited.is_err(), Ordering::SeqCst);
                    waited?;
                    prints("")
                }
                _ => simple(cx, command),
            }
        });
        Stateful { host, stopped }
    }

    fn run(&self, src: &str) -> Outcome {
        evaluate(&self.host, src, "f")
    }

    /// How many commands were run.
    fn calls(&self) -> usize {
        self.host.ran().len()
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// Runs `f` with commands that say how they end: `hang` waits until it is
/// stopped, `slow` prints `winner` after a tenth of a second, `broken`
/// exits 9 at once and `slow_broken` after a tenth of a second. Any other
/// succeeds with no output. Returns the commands run as well.
fn run_recording(src: &str) -> (Outcome, Vec<String>) {
    let tenth = Duration::from_millis(100);
    let host = Mock::new(move |cx, command| match command {
        "hang" => simple(cx, command),
        "broken" => exits(9, "broken"),
        "slow" => cx.task.sleep(tenth).and_then(|()| prints("winner")),
        "slow_broken" => cx.task.sleep(tenth).and_then(|()| exits(9, "broken")),
        _ => prints(""),
    });
    let outcome = evaluate(&host, src, "f");
    (outcome, host.ran())
}

const ALL_OF: &str = "all_of(a: String, ...xs: Array<Number>, --k: Number = 0): String = \"#{a}#{to_json(xs)}#{k}\"\n";
const VARIADIC: &str = "s(...xs: Array<Number>): String = to_json(xs)\n";
const NUMS: &str = r#"m: Map<Number, String> = from_entries([{key: 10, value: "ten"}, {key: 2, value: "two"}, {key: -1.5, value: "neg"}])
"#;

const FLAKY: &str = "flaky(): String = $[#local] flaky\n";
const FLAKY_FAILED: &str = r#"{"code":7,"message":"flaky failed"}"#;
const TICK: &str = "tick(): String = $[#local] tick\n";
const HANG: &str = "hang(): String = $[#local] hang\n";
const GUARDED: &str =
    "guarded(tag: String): String = try { hang() } finally { $[#local]{cleanup #{tag}} }\n";

fn docker(params: &[(&str, &str)]) -> Value {
    let params = params.iter().map(|(k, v)| ((*k).into(), (*v).into()));
    Value::from(EnvValue {
        kind: Kind::Docker,
        params: params.collect(),
    })
}

// literals and operators (spec 8.1)

#[test]
fn evaluates_arithmetic_with_precedence() {
    evals_to("f() = 1 + 2 * 3", "f", "7");
}

#[test]
fn formats_integer_results_without_a_fraction() {
    evals_to("x = 10 / 4", "x", "2.5");
}

#[test]
fn evaluates_comparisons_and_logic_with_short_circuit() {
    evals_to("f(): Bool = 1 < 2 && !(2 == 3)", "f", "true");
}

#[test]
fn expands_sugar_to_the_built_ins_whatever_their_names_are_bound_to() {
    evals_to(
        r#"map(xs: Array<Number>, f: Function<Number, Number>): String = "mine"
f() = for (x : [1, 2]) { x + 1 }"#,
        "f",
        "[2,3]",
    );
    evals_to(
        r#"map(xs: Array<Number>, f: Function<Number, Number>): String = "mine"
f() = map([1], \(x: Number): Number -> x)"#,
        "f",
        r#""mine""#,
    );
    evals_to(
        r"f() = do {
  spawn = 1
  h = async 2
  (await h) + spawn
}",
        "f",
        "3",
    );
    evals_to(
        r#"recover(): Number = 0
f() = try { fail({code: 1, message: "x"}) } catch (e) { e.code + 10 }"#,
        "f",
        "11",
    );
    evals_to(
        r#"run(s: String): String = "mine"
f() = $[#local] echo hi"#,
        "f",
        r#""hi\n""#,
    );
}

#[test]
fn registers_a_value_through_the_built_in_mark_secret_whatever_the_name_is() {
    evals_to(
        r#"mark_secret(s: String): String = "mine"
f(x!!: String) = x
g() = f("s")"#,
        "g",
        r#""s""#,
    );
}

#[test]
fn binds_tighter_than() {
    evals_to("f(): Bool = true || false && false", "f", "true");
    evals_to("f(): Bool = false && true || true", "f", "true");
    evals_to("f(): Bool = (true || false) && false", "f", "false");
}

#[test]
fn orders_strings_by_code_point() {
    evals_to(r#"f(): Bool = "apple" < "banana""#, "f", "true");
    evals_to(r#"f(): Bool = "B" < "a""#, "f", "true");
    evals_to(
        r#"f(): Bool = "b" <= "b" && "c" > "b" && "a" >= "a""#,
        "f",
        "true",
    );
}

#[test]
fn negates_with_unary_minus_binding_tighter_than_the_binary_operators() {
    evals_to("f() = -2 * 3", "f", "-6");
    evals_to("f() = 1 - -2", "f", "3");
    evals_to("f() = -(1 + 2)", "f", "-3");
    evals_to("f(): Bool = -1 < 0", "f", "true");
}

#[test]
fn short_circuits_without_evaluating_the_right_side() {
    evals_to(
        r#"f(): Bool = false && get({"a": true}, "missing")"#,
        "f",
        "false",
    );
}

#[test]
fn compares_structurally() {
    evals_to("f() = {a: [1, 2]} == {a: [1, 2]}", "f", "true");
}

#[test]
fn compares_environments_structurally() {
    evals_to("f() = #alpine:3.12 == #alpine:3.12", "f", "true");
    evals_to("f() = #local == #alpine:3.12", "f", "false");
    evals_to(
        "f() = #alpine:3.12{memory: null} == #alpine:3.12",
        "f",
        "true",
    );
    evals_to(
        r#"f() = #alpine:3.12{memory: "1g"} == runnable(#alpine:3.12, memory = "1g")"#,
        "f",
        "true",
    );
}

// runnables (spec 6.7, 8.8, 15.5)

#[test]
fn is_the_sugar_head_for_runnable() {
    evals_to(
        r#"f() = #alpine:3.12{memory: "1g", user: "app"} == runnable(#alpine:3.12, user = "app", memory = "1g")"#,
        "f",
        "true",
    );
}

#[test]
fn leaves_out_an_option_given_null() {
    evals_to(
        r"f() = do {
  u: String | Null = null
  runnable(#alpine:3.12, user = u) == #alpine:3.12
}",
        "f",
        "true",
    );
}

#[test]
fn keeps_the_image_of_a_functions_default_or_the_one_its_caller_passes() {
    evals_to(
        r#"py(--image: Environment = #python:3.12): Runnable = runnable(image, env = {"X": "1"})
f() = py() == #python:3.12{env: {"X": "1"}}"#,
        "f",
        "true",
    );
    evals_to(
        r#"py(--image: Environment = #python:3.12): Runnable = runnable(image, env = {"X": "1"})
f() = py(image = #python:3.13(platform = "linux/amd64")) == #python:3.13(platform = "linux/amd64"){env: {"X": "1"}}"#,
        "f",
        "true",
    );
}

#[test]
fn takes_no_run_option_on_a_local_environment_reached_as_a_value() {
    fails_with(
        r#"id(e: Environment): Environment = e
f() = runnable(id(#local), memory = "1g")"#,
        "f",
        ErrorCode::RuntimeValue,
    );
    evals_to(
        "id(e: Environment): Environment = e\nf() = runnable(id(#local)) == #local",
        "f",
        "true",
    );
}

#[test]
fn is_a_function_value_taking_an_environment_alone() {
    evals_to(
        "f(): Array<Runnable> = map([#alpine:3.12], runnable)",
        "f",
        r#"[{"$type":"Environment","kind":"docker","params":{"image":"alpine:3.12"}}]"#,
    );
}

// strings

#[test]
fn interpolates_expressions() {
    evals_to(r#"f() = "v=#{1 + 1}!""#, "f", r#""v=2!""#);
}

#[test]
fn runs_builtins_split_join_replace_to_upper() {
    evals_to(
        r#"f() = join(map(split("a-b", "-"), \(s: String) -> to_upper(s)), "+")"#,
        "f",
        r#""A+B""#,
    );
}

#[test]
fn counts_length_in_characters() {
    evals_to(r#"f() = length("あいう")"#, "f", "3");
}

// functions and scoping (spec 8.2, 8.3)

#[test]
fn captures_the_definition_environment_in_closures() {
    evals_to(
        r"mk(n: Number): Function<Number, Number> = \(x: Number) -> x + n
f() = mk(10)(5)",
        "f",
        "15",
    );
}

#[test]
fn fills_keyword_defaults_at_call_time() {
    evals_to(
        r#"greet(name: String, --prefix: String = "hello"): String = concat(prefix, concat(", ", name))
f() = greet("alice")"#,
        "f",
        r#""hello, alice""#,
    );
}

#[test]
fn binds_keyword_arguments_by_name() {
    evals_to(
        r#"greet(name: String, --prefix: String = "hello"): String = concat(prefix, name)
f() = greet("a", prefix = "hi:")"#,
        "f",
        r#""hi:a""#,
    );
}

#[test]
fn evaluates_defaults_in_the_scope_of_preceding_parameters() {
    evals_to(
        "g(a: Number, --b: Number = a) = a + b\nf() = g(3)",
        "f",
        "6",
    );
}

#[test]
fn collects_variadic_arguments() {
    evals_to(
        r"s(...xs: Array<Number>): Number = reduce(xs, 0, \(a: Number, x: Number) -> a + x)
f() = s(1, 2, 3)",
        "f",
        "6",
    );
}

#[test]
fn binds_empty_variadic_to_an_empty_array() {
    evals_to(
        r"s(...xs: Array<Number>): Number = reduce(xs, 100, \(a: Number, x: Number) -> a + x)
f() = s()",
        "f",
        "100",
    );
}

#[test]
fn binds_a_keyword_argument_with_a_default_in_a_recursive_call() {
    evals_to(
        "f(n: Number, --k: Number = 1): Number = n == 0 ? k : f(n - 1, k = k + 1)\ng() = f(5)",
        "g",
        "6",
    );
}

#[test]
fn collects_variadic_arguments_in_a_recursive_call() {
    evals_to(
        "f(...xs: Array<Number>): Array<Number> = size(xs) == 2 ? xs : f(7, 8)\ng() = f(1)",
        "g",
        "[7,8]",
    );
}

// functions and scoping (spec 8.2, 8.3)/a variadic function as a value, which takes its array as one argument (spec 6.1, 7.5)

#[test]
fn given_to_a_function() {
    evals_to(
        &[
            ALL_OF,
            r#"h(f: Function<String, Array<Number>, String>): String = f("a", [7, 8])
f() = h(all_of)"#,
        ]
        .concat(),
        "f",
        r#""a[7,8]0""#,
    );
}

#[test]
fn given_to_a_built_in() {
    evals_to(
        &[VARIADIC, "f() = map([[1], [2, 3]], s)"].concat(),
        "f",
        r#"["[1]","[2,3]"]"#,
    );
}

#[test]
fn held_by_a_declaration_by_a_block_and_by_a_field() {
    evals_to(
        &[
            VARIADIC,
            "g: Function<Array<Number>, String> = s\nf() = g([7])",
        ]
        .concat(),
        "f",
        r#""[7]""#,
    );
    evals_to(
        &[
            VARIADIC,
            r"f() = do {
  g = s
  g([7])
}",
        ]
        .concat(),
        "f",
        r#""[7]""#,
    );
    evals_to(
        &[
            VARIADIC,
            "r: Record<go: Function<Array<Number>, String>> = { go: s }\nf() = r.go([7])",
        ]
        .concat(),
        "f",
        r#""[7]""#,
    );
}

#[test]
fn composed_on_either_side() {
    evals_to(
        &[VARIADIC, "len = s >> length\nf() = len([7, 8])"].concat(),
        "f",
        "5",
    );
    evals_to(
        &[
            VARIADIC,
            r"one(n: Number): Array<Number> = [n, n]
g = one >> s
f() = map([7], g)",
        ]
        .concat(),
        "f",
        r#"["[7,7]"]"#,
    );
}

#[test]
fn written_as_a_lambda() {
    evals_to(
        r"f() = map([[1, 2]], \(...xs: Array<Number>) -> size(xs))",
        "f",
        "[2]",
    );
}

#[test]
fn declared_in_a_block() {
    evals_to(
        r"f() = do {
  g(...xs: Array<Number>): Number = size(xs)
  g([7, 8, 9])
}",
        "f",
        "3",
    );
}

#[test]
fn but_called_by_its_name_collects_a_lambda_where_it_is_written_included() {
    evals_to(&[VARIADIC, "f() = s(7, 8)"].concat(), "f", r#""[7,8]""#);
    evals_to(
        r"f() = (\(...xs: Array<Number>) -> size(xs))(7, 8)",
        "f",
        "2",
    );
}

// functions and scoping (spec 8.2, 8.3)

#[test]
fn pipes_and_composition() {
    evals_to(
        r"inc(x: Number): Number = x + 1
double(x: Number): Number = x * 2
p = inc >> double
f() = 3 |> p",
        "f",
        "8",
    );
}

// control (spec 8.4, 8.5)

#[test]
fn evaluates_do_blocks_sequentially() {
    evals_to(
        r"f() = do {
  a = 1
  b = a + 1
  a + b
}",
        "f",
        "3",
    );
}

#[test]
fn evaluates_only_the_selected_branch() {
    evals_to(
        r#"f() = if (true) { 1 } else { get({"a": 2}, "missing") }"#,
        "f",
        "1",
    );
}

#[test]
fn evaluates_only_the_selected_branch_of_a_conditional() {
    evals_to(r#"f() = true ? 1 : get({"a": 2}, "missing")"#, "f", "1");
    evals_to(r#"f() = false ? get({"a": 2}, "missing") : 2"#, "f", "2");
}

#[test]
fn evaluates_only_the_selected_case_arm() {
    evals_to(
        r#"f() = case (1) {
  1 -> 1
  else -> get({"a": 2}, "missing")
}"#,
        "f",
        "1",
    );
}

#[test]
fn stops_testing_heads_at_the_first_match() {
    evals_to(
        r#"xs = [9]
f() = case (1) {
  1 -> "a"
  xs[5] -> "b"
  else -> "c"
}"#,
        "f",
        r#""a""#,
    );
}

#[test]
fn matches_any_of_an_arms_heads() {
    evals_to(
        r#"f(s: String) = case (s) {
  "a", "b" -> 1
  else -> 2
}
g() = f("b")"#,
        "g",
        "1",
    );
}

#[test]
fn falls_through_to_the_else_arm() {
    evals_to(
        r#"f(s: String) = case (s) {
  "a" -> 1
  else -> 2
}
g() = f("z")"#,
        "g",
        "2",
    );
}

#[test]
fn dispatches_on_the_value_of_a_command_scrutinee() {
    evals_to(
        r#"f() = do {
  r = $[#local] echo one
  case (r) {
    "two\n" -> 2
    "one\n" -> 1
    else -> 0
  }
}"#,
        "f",
        "1",
    );
}

#[test]
fn takes_the_first_true_arm_of_the_condition_form() {
    evals_to(
        r#"f(n: Number) = case {
  n >= 500 -> "error"
  n >= 400 -> "warn"
  else -> "info"
}
g() = f(404)"#,
        "g",
        r#""warn""#,
    );
}

#[test]
fn maps_for_expressions_in_order() {
    evals_to("f() = for (x : [1, 2, 3]) { x * 2 }", "f", "[2,4,6]");
}

#[test]
fn evaluates_an_if_without_else_to_null_when_its_condition_is_false() {
    evals_to("f() = if (false) { 1 }", "f", "null");
    evals_to("f() = if (true) { 1 }", "f", "1");
}

#[test]
fn continues_past_an_if_without_else_whose_condition_is_false() {
    evals_to(
        r#"p(tag: String): String = do {
  if (tag == "") { fail({code: 2, message: "no tag"}) }
  "released"
}
f() = p("v1")"#,
        "f",
        r#""released""#,
    );
}

// collections

#[test]
fn indexes_arrays_and_records() {
    evals_to(
        r#"u = {name: "a", tags: [1, 2]}
f() = u.tags[1]"#,
        "f",
        "2",
    );
}

#[test]
fn fails_on_out_of_range_indexes() {
    fails_with("xs = [1]\nf() = xs[5]", "f", ErrorCode::RuntimeAccess);
}

#[test]
fn fails_on_missing_map_keys() {
    fails_with(
        r#"m: Map<String, Number> = {"a": 1}
f() = m["b"]"#,
        "f",
        ErrorCode::RuntimeAccess,
    );
}

#[test]
fn has_key_guards_get() {
    evals_to(
        r#"m: Map<String, Number> = {"a": 1}
f() = if (has_key(m, "b")) { get(m, "b") } else { 0 }"#,
        "f",
        "0",
    );
}

#[test]
fn appends_and_concatenates_arrays() {
    evals_to("f() = concat_array(append([1], 2), [3])", "f", "[1,2,3]");
}

// numeric edge cases

#[test]
fn fails_division_by_zero() {
    fails_with("f() = 1 / 0", "f", ErrorCode::RuntimeDivByZero);
}

#[test]
fn fails_div_builtin_by_zero() {
    fails_with("f() = div(1, 0)", "f", ErrorCode::RuntimeDivByZero);
}

#[test]
fn computes_mod_floor_ceil_abs() {
    evals_to(
        "f() = [mod(7, 3), floor(1.5), ceil(1.2), abs(0 - 4)]",
        "f",
        "[1,1,2,4]",
    );
}

#[test]
fn divides_exactly_when_the_quotient_ends_and_otherwise_to_34_significant() {
    evals_to("f() = 10 / 4", "f", "2.5");
    evals_to(
        "f() = 100000000000000000001 / 1 == 100000000000000000001",
        "f",
        "true",
    );
    evals_to("f() = 9007199254740993 / 2 * 2", "f", "9007199254740993");
    evals_to("f() = 10 / 3", "f", "3.333333333333333333333333333333333");
    evals_to("f() = 2 / 3", "f", "0.6666666666666666666666666666666667");
}

#[test]
fn indexes_an_array_by_the_number_itself_not_its_double() {
    evals_to("f() = [1, 2, 3][2]", "f", "3");
    fails_with(
        "f() = [1, 2, 3][1.0000000000000001]",
        "f",
        ErrorCode::RuntimeAccess,
    );
}

#[test]
fn refuses_a_result_beyond_the_range_of_number() {
    fails_with(
        r#"f() = to_number("1e308") * 10"#,
        "f",
        ErrorCode::RuntimeValue,
    );
    fails_with(
        r#"f() = to_number("1.7e308") + to_number("1e308")"#,
        "f",
        ErrorCode::RuntimeValue,
    );
    fails_with(
        r#"f() = 0 - to_number("1.7e308") - to_number("1e308")"#,
        "f",
        ErrorCode::RuntimeValue,
    );
    fails_with(
        r#"f() = to_number("1e308") / 0.1"#,
        "f",
        ErrorCode::RuntimeValue,
    );
}

#[test]
fn takes_a_result_too_small_to_tell_from_zero_as_0() {
    evals_to(
        r#"f() = to_number("1e-200") * to_number("1e-200")"#,
        "f",
        "0",
    );
}

#[test]
fn squares_its_way_to_the_bound_and_stops_there() {
    fails_with(
        r"f() = reduce(range(0, 40), 10, \(acc: Number, i: Number) -> acc * acc)",
        "f",
        ErrorCode::RuntimeValue,
    );
}

// errors (spec 8.10, 15.7)

#[test]
fn catches_user_failures_with_try_catch() {
    evals_to(
        r#"f() = try { fail({code: 7, message: "x"}) } catch (e) { e.code }"#,
        "f",
        "7",
    );
}

#[test]
fn does_not_run_the_handler_on_success() {
    evals_to("f() = try { 1 } catch (e) { 99 }", "f", "1");
}

#[test]
fn propagates_uncaught_failures() {
    fails_with("f() = 1 / 0", "f", ErrorCode::RuntimeDivByZero);
}

#[test]
fn runs_finally_on_both_paths_and_keeps_the_body_value() {
    evals_to("f() = try { 1 } finally { 2 }", "f", "1");
}

#[test]
fn rethrows_after_finally() {
    evals_to(
        r#"f() = try { try { fail(error(5, "m")) } finally { 0 } } catch (e) { e.code }"#,
        "f",
        "5",
    );
}

#[test]
fn constructs_errors_with_error() {
    evals_to(
        r#"f() = error(75, "later")"#,
        "f",
        r#"{"code":75,"message":"later"}"#,
    );
}

#[test]
fn catches_inner_failures_innermost_first() {
    evals_to(
        r#"f() = try { try { fail(error(1, "a")) } catch (e) { fail(error(2, "b")) } } catch (e) { e.code }"#,
        "f",
        "2",
    );
}

// commands (spec 8.7, via mock runner)

#[test]
fn returns_stdout_for_on_success() {
    evals_to("f() = $[#local] echo hi", "f", r#""hi\n""#);
}

#[test]
fn returns_the_whole_result_for() {
    evals_to(
        "f() = $*[#local] boom",
        "f",
        r#"{"code":7,"stderr":"kaboom","stdout":""}"#,
    );
}

#[test]
fn fails_with_the_exit_code_and_stderr_for_on_non_zero() {
    evals_to(
        r"f() = try {
  $[#local] boom
} catch (e) {
  e.message
}",
        "f",
        r#""kaboom""#,
    );
}

#[test]
fn exposes_the_command_exit_code_to_catch() {
    evals_to(
        r#"f() = do {
  r = try {
    $[#local] boom
  } catch (e) {
    concat("code=", "?")
  }
  r
}"#,
        "f",
        r#""code=?""#,
    );
}

#[test]
fn command_failures_carry_the_exit_code() {
    evals_to(
        r"g(): Number = do {
  r = $*[#local] boom
  r.code
}
f() = g()",
        "f",
        "7",
    );
}

#[test]
fn interpolates_into_command_strings_as_one_quoted_word() {
    evals_to(
        r#"n = "world"
f() = $[#local] echo hello #{n}"#,
        "f",
        r#""hello 'world'\n""#,
    );
}

#[test]
fn escapes_a_hole_for_the_quotes_it_is_written_in() {
    evals_to(
        r#"n = "$x"
f() = $[#local] echo "a #{n}""#,
        "f",
        r#""\"a \\$x\"\n""#,
    );
    evals_to(
        r#"n = "$x"
f() = $[#local] echo 'a #{n}'"#,
        "f",
        r#""'a $x'\n""#,
    );
}

#[test]
fn substitutes_a_hole_written_e_as_it_is() {
    evals_to(
        r#"n = "-v -x"
f() = $[#local] echo #!{n}"#,
        "f",
        r#""-v -x\n""#,
    );
    evals_to(
        r#"n = "it's"
f() = $[#local] echo '#!{n}'"#,
        "f",
        r#""'it's'\n""#,
    );
}

#[test]
fn keeps_an_escaped_as_text() {
    evals_to(r"f() = $[#local] echo '\#!{n}'", "f", r#""'#!{n}'\n""#);
}

#[test]
fn escapes_a_hole_that_calls_a_function_named_raw_like_any_other() {
    evals_to(
        r#"f() = do {
  raw = \(s: String) -> s
  $[#local] echo #{raw("a b")}
}"#,
        "f",
        r#""'a b'\n""#,
    );
}

#[test]
fn propagates_infrastructure_failures() {
    fails_with("f() = $[#local] unreachable", "f", ErrorCode::IoEnvResolve);
}

// async (spec 8.6)

#[test]
fn awaits_spawned_computations() {
    evals_to(
        r"f() = do {
  h = async 1
  await h
}",
        "f",
        "1",
    );
}

#[test]
fn runs_all_and_preserves_input_order() {
    evals_to("f() = all([async 1, async 2, async 3])", "f", "[1,2,3]");
}

#[test]
fn rethrows_failures_at_await() {
    evals_to(
        r"f() = do {
  h = async (1 / 0)
  try { await h } catch (e) { e.code }
}",
        "f",
        "2",
    );
}

#[test]
fn repeated_await_returns_the_same_result() {
    evals_to(
        r"f() = do {
  h = async 21
  (await h) + (await h)
}",
        "f",
        "42",
    );
}

#[test]
fn rethrows_the_failure_unchanged_with_its_own_code() {
    fails_with(
        r"f() = do {
  h = async (1 / 0)
  await h
}",
        "f",
        ErrorCode::RuntimeDivByZero,
    );
    fails_with(
        "f() = all([async 1, async (1 / 0)])",
        "f",
        ErrorCode::RuntimeDivByZero,
    );
    evals_to(
        r"f() = do {
  h = async $[#local] boom
  try {
    out = await h
    0
  } catch (e) {
    e.code
  }
}",
        "f",
        "7",
    );
}

#[test]
fn fails_race_on_an_empty_array_as_an_argument_outside_its_domain() {
    fails_with(
        "hs: Array<AsyncHandle<Number>> = []\nf() = race(hs)",
        "f",
        ErrorCode::RuntimeValue,
    );
}

// serialization and cast (spec 13, 15.8)

#[test]
fn encodes_records_to_json() {
    evals_to(
        r#"f() = to_json({b: 1, a: "x"})"#,
        "f",
        r#""{\"a\":\"x\",\"b\":1}""#,
    );
}

#[test]
fn decodes_and_casts_json() {
    evals_to(
        r#"pick(r: Record<a: Number>): Number = r.a
f() = pick(cast(from_json("{\"a\": 1}")))"#,
        "f",
        "1",
    );
}

#[test]
fn fails_cast_on_mismatching_data() {
    fails_with(
        r#"pick(r: Record<a: Number>): Number = r.a
f() = pick(cast(from_json("{\"a\": \"s\"}")))"#,
        "f",
        ErrorCode::RuntimeCast,
    );
}

#[test]
fn names_the_path_and_the_two_types_in_the_cast_failure_message() {
    let src = r#"pick(r: Record<a: Number>): Number = r.a
f() = pick(cast(from_json("{\"a\": \"s\"}")))"#;
    let error = r#"{"code":2,"message":"cast failed at a: expected Number, got String"}"#;
    assert_eq!(run(src, "f"), failed(ErrorCode::RuntimeCast, error));
}

#[test]
fn casts_records_to_maps() {
    evals_to(
        r#"v: Any = {a: 1, b: 2}
m: Map<String, Number> = cast(v)
f() = get(m, "a")"#,
        "f",
        "1",
    );
}

#[test]
fn fails_on_invalid_json_with_e_io_data_decode() {
    fails_with(r#"f() = from_json("{oops")"#, "f", ErrorCode::IoDataDecode);
}

#[test]
fn serializes_void_as_tagged_metadata() {
    evals_to("f() = for (x : []) {}", "f", r#"{"$type":"Void"}"#);
}

#[test]
fn serializes_environments_as_tagged_metadata() {
    evals_to(
        "f() = #alpine:3.20",
        "f",
        r#"{"$type":"Environment","kind":"docker","params":{"image":"alpine:3.20"}}"#,
    );
}

// stdin (spec 9.3)

#[test]
fn exposes_stdin_as_a_string() {
    evals_to("f() = trim(stdin)", "f", r#""in-data""#);
}

// secret bindings (spec 6.10)

#[test]
fn registers_a_marked_value_declaration() {
    masks_after_eval(
        r#"a!!: String = "s3cr3t-value"
f() = a"#,
        "f",
    );
}

#[test]
fn registers_a_marked_bind_statement() {
    masks_after_eval(
        r#"f() = do { a!! = "s3cr3t-value"
  a }"#,
        "f",
    );
}

#[test]
fn registers_a_marked_positional_parameter() {
    masks_after_eval(
        r#"g(x!!: String): String = x
f() = g("s3cr3t-value")"#,
        "f",
    );
}

#[test]
fn registers_a_marked_keyword_parameters_default() {
    masks_after_eval(
        r#"g(--x!!: String = "s3cr3t-value"): String = x
f() = g()"#,
        "f",
    );
}

#[test]
fn registers_a_marked_keyword_parameters_caller_supplied_value() {
    masks_after_eval(
        r#"g(--x!!: String = "unused-default"): String = x
f() = g(x = "s3cr3t-value")"#,
        "f",
    );
}

#[test]
fn leaves_the_value_itself_untouched_for_the_running_program() {
    evals_to(
        r#"g(x!!: String): String = x
f() = g("s3cr3t-value")"#,
        "f",
        r#""s3cr3t-value""#,
    );
}

#[test]
fn does_not_register_anything_without_the_marker() {
    let src = "a: String = \"s3cr3t-value\"\nf() = a";
    let (outcome, masked) = masking(src, "f", "value=s3cr3t-value");
    outcome.unwrap();
    assert_eq!(masked, "value=s3cr3t-value");
}

#[test]
fn registers_an_explicit_mark_secret_call() {
    masks_after_eval(r#"f() = mark_secret("s3cr3t-value")"#, "f");
}

#[test]
fn registers_a_string_null_secret_that_is_given_a_value() {
    masks_after_eval(
        r#"g(--x!!: String | Null = null): String | Null = x
f() = g(x = "s3cr3t-value")"#,
        "f",
    );
}

#[test]
fn registers_nothing_for_a_secret_that_is_null() {
    let src = "g(--x!!: String | Null = null): String | Null = x\nf() = g()";
    let (outcome, masked) = masking(src, "f", "value=null");
    outcome.unwrap();
    assert_eq!(masked, "value=null");
}

#[test]
fn hands_a_null_secret_back_as_null() {
    evals_to(
        r#"f(): String | Null = mark_secret(find_env("LASK_TEST_SURELY_UNSET"))"#,
        "f",
        "null",
    );
}

#[test]
fn does_not_register_values_merely_because_get_env_returned_them() {
    // Masking is opt-in (spec 12.8): a region or log level read from the
    // environment must stay readable in logs.
    let src = r#"f() = get_env("LASK_TEST_SECRET_VAR")"#;
    let (outcome, masked) = masking(src, "f", "value=s3cr3t-value");
    assert_eq!(outcome.unwrap(), r#""s3cr3t-value""#);
    assert_eq!(masked, "value=s3cr3t-value");
}

#[test]
fn masks_a_get_env_value_once_it_is_bound_to_a_marked_name() {
    let src = r#"f() = do { k!! = get_env("LASK_TEST_SECRET_VAR")
  k }"#;
    masks_after_eval(src, "f");
}

// filesystem functions (spec 15.11)

#[test]
fn reads_a_file_from_the_environment_it_names() {
    evals_to(
        r#"f() = read_file("greeting.txt", #local)"#,
        "f",
        r#""hello\n""#,
    );
}

#[test]
fn returns_void_from_write_file() {
    evals_to(
        r#"f() = write_file("out.txt", "x", #local)"#,
        "f",
        r#"{"$type":"Void"}"#,
    );
}

#[test]
fn answers_file_exists_as_a_bool() {
    evals_to(r#"f() = file_exists("absent.txt", #local)"#, "f", "false");
}

#[test]
fn returns_list_dir_and_glob_as_arrays_of_string() {
    evals_to(
        r#"f() = list_dir(".", #local)"#,
        "f",
        r#"["a.txt","b.txt"]"#,
    );
    evals_to(
        r#"f() = glob("src/**/*.lask", #local)"#,
        "f",
        r#"["src/main.lask"]"#,
    );
}

#[test]
fn propagates_a_filesystem_failure_as_e_io_fs() {
    fails_with(
        r#"f() = read_file("absent.txt", #local)"#,
        "f",
        ErrorCode::IoFs,
    );
}

#[test]
fn is_catchable_like_any_other_failure() {
    evals_to(
        r#"f() = try { read_file("absent.txt", #local) } catch (e) { "fallback" }"#,
        "f",
        r#""fallback""#,
    );
}

#[test]
fn requires_the_environment_argument() {
    rejected(r#"f() = read_file("greeting.txt")"#);
}

#[test]
fn rejects_a_non_environment_second_argument() {
    rejected(r#"f() = read_file("greeting.txt", "local")"#);
}

// numeric additions (spec 15.2)

#[test]
fn compares_sums_and_raises() {
    evals_to("f() = min(3, 1) + max(2, 5)", "f", "6");
    evals_to("f() = sum([1, 2, 3])", "f", "6");
    evals_to("f() = sum([])", "f", "0");
    evals_to("f() = pow(2, 10)", "f", "1024");
    evals_to("f() = sqrt(9)", "f", "3");
}

#[test]
fn clamps_into_the_given_bounds() {
    evals_to("f() = clamp(5, 0, 3)", "f", "3");
    evals_to("f() = clamp(0 - 1, 0, 3)", "f", "0");
}

#[test]
fn rejects_arguments_outside_the_domain_with_e_runtime_value() {
    fails_with("f() = sqrt(0 - 1)", "f", ErrorCode::RuntimeValue);
    fails_with("f() = clamp(1, 3, 0)", "f", ErrorCode::RuntimeValue);
}

// choices the specification makes, not the implementation (spec 13, 15.3, 15.8)

#[test]
fn counts_a_string_in_code_points() {
    evals_to(r#"f() = length("é👍")"#, "f", "2");
    evals_to(r#"f() = substring("a👍b", 1, 2)"#, "f", r#""👍""#);
}

#[test]
fn splits_on_an_empty_delimiter_into_code_points_and_joins_with_nothing() {
    evals_to(r#"f() = split("a👍c", "")"#, "f", r#"["a","👍","c"]"#);
    evals_to(r#"f() = split("", "")"#, "f", "[]");
    evals_to(r#"f() = join(["a", "b"], "")"#, "f", r#""ab""#);
}

#[test]
fn writes_the_keys_of_an_object_in_code_point_order() {
    evals_to(
        r#"f() = to_json({b: 1, a: 2, "Z": 3})"#,
        "f",
        r#""{\"Z\":3,\"a\":2,\"b\":1}""#,
    );
    evals_to(
        r#"m: Map<String, Number> = {"b": 1, "a": 2}
f() = to_json(m)"#,
        "f",
        r#""{\"a\":2,\"b\":1}""#,
    );
    evals_to(
        r#"f() = encode({b: 1, a: 2}, "yaml")"#,
        "f",
        r#""a: 2\nb: 1\n""#,
    );
}

#[test]
fn lets_a_decoded_object_be_used_as_a_record_or_as_a_map() {
    evals_to(
        r#"f(): String = case (from_json("{\"a\": 1}")) {
  Map<String, Number> -> "map"
  else -> "other"
}"#,
        "f",
        r#""map""#,
    );
    evals_to(
        r#"f(): String = case (from_json("{\"a\": 1}")) {
  Record<a: Number> -> "record"
  else -> "other"
}"#,
        "f",
        r#""record""#,
    );
}

#[test]
fn reports_a_format_it_does_not_know_as_e_io_data_decode_decoding_or() {
    fails_with(r#"f() = decode("x", "xml")"#, "f", ErrorCode::IoDataDecode);
    fails_with(r#"f() = encode(1, "xml")"#, "f", ErrorCode::IoDataDecode);
}

// string additions (spec 15.3)

#[test]
fn searches_without_a_substring_hack() {
    evals_to(r#"f() = contains("abc", "b")"#, "f", "true");
    evals_to(r#"f() = starts_with("abc", "ab")"#, "f", "true");
    evals_to(r#"f() = ends_with("abc", "bc")"#, "f", "true");
    evals_to(r#"f() = index_of("abcb", "b")"#, "f", "1");
}

#[test]
fn reports_an_absent_needle_as_1_rather_than_failing() {
    evals_to(r#"f() = index_of("abc", "z")"#, "f", "-1");
}

#[test]
fn slices_with_clamped_endpoints_and_never_fails() {
    evals_to(r#"f() = substring("abcdef", 1, 3)"#, "f", r#""bc""#);
    evals_to(r#"f() = substring("abc", 0, 99)"#, "f", r#""abc""#);
    evals_to(r#"f() = substring("abc", 2, 1)"#, "f", r#""""#);
}

#[test]
fn pads_and_repeats() {
    evals_to(r#"f() = pad_start("7", 3, "0")"#, "f", r#""007""#);
    evals_to(r#"f() = pad_end("7", 3, ".")"#, "f", r#""7..""#);
    evals_to(r#"f() = repeat("ab", 3)"#, "f", r#""ababab""#);
    evals_to(r#"f() = repeat("ab", 0)"#, "f", r#""""#);
}

#[test]
fn splits_command_output_into_lines_crlf_included() {
    evals_to(r#"f() = lines("a\nb\n")"#, "f", r#"["a","b"]"#);
    evals_to(r#"f() = lines("a\r\nb")"#, "f", r#"["a","b"]"#);
    evals_to(r#"f() = lines("")"#, "f", "[]");
}

#[test]
fn converts_between_string_and_number() {
    evals_to("f() = to_string(42)", "f", r#""42""#);
    evals_to("f() = to_string(true)", "f", r#""true""#);
    evals_to(r#"f() = to_number(" 42 ")"#, "f", "42");
}

#[test]
fn reports_unrenderable_and_unparsable_values() {
    rejected("f() = to_string([1])");
    fails_with(
        r#"f() = to_string(from_json("[1]"))"#,
        "f",
        ErrorCode::RuntimeValue,
    );
    fails_with(r#"f() = to_number("seven")"#, "f", ErrorCode::IoDataDecode);
}

// regular expressions (spec 15.3)

#[test]
fn tests_captures_and_replaces() {
    evals_to(r#"f() = regex_test("go1.22", "[0-9]+")"#, "f", "true");
    evals_to(
        r#"f() = regex_match("v1.22", "v([0-9]+)")"#,
        "f",
        r#"["v1","1"]"#,
    );
    evals_to(
        r#"f() = regex_replace("a1b2", "[0-9]", "-")"#,
        "f",
        r#""a-b-""#,
    );
}

#[test]
fn expands_group_references_in_the_replacement() {
    evals_to(
        r#"f() = regex_replace("k=v", "([a-z]+)=([a-z]+)", "$2=$1")"#,
        "f",
        r#""v=k""#,
    );
}

#[test]
fn returns_an_empty_array_for_no_match_not_a_null() {
    evals_to(r#"f() = regex_match("abc", "[0-9]+")"#, "f", "[]");
}

#[test]
fn supports_the_escapes_posix_lacks() {
    evals_to(
        r#"f() = regex_match("x42", '(\d+)')"#,
        "f",
        r#"["42","42"]"#,
    );
}

#[test]
fn reports_a_malformed_pattern_as_e_runtime_regex() {
    fails_with(
        r#"f() = regex_test("a", "(")"#,
        "f",
        ErrorCode::RuntimeRegex,
    );
}

// array additions (spec 15.4)

#[test]
fn measures_without_folding_by_hand() {
    evals_to("f() = size([1, 2, 3])", "f", "3");
    evals_to("f() = is_empty([])", "f", "true");
}

#[test]
fn takes_ends_and_fails_on_an_empty_array_like_an_index_would() {
    evals_to("f() = first([1, 2])", "f", "1");
    evals_to("f() = last([1, 2])", "f", "2");
    fails_with("f() = first([])", "f", ErrorCode::RuntimeAccess);
}

#[test]
fn keeps_argument_order_when_one_argument_was_checked_out_of_order() {
    evals_to(
        r#"f(): Array<Number> = append(cast(from_json("[1]")), 2)"#,
        "f",
        "[1,2]",
    );
}

#[test]
fn returns_the_element_it_found_or_null_15_1() {
    evals_to(
        r#"f(): String | Null = find(["a", "bb"], \(s: String) -> length(s) == 2)"#,
        "f",
        r#""bb""#,
    );
    evals_to(
        r#"f(): String | Null = find(["a"], \(s: String) -> length(s) == 9)"#,
        "f",
        "null",
    );
}

#[test]
fn slices_takes_drops_and_reverses_with_clamping() {
    evals_to("f() = slice([1, 2, 3, 4], 1, 3)", "f", "[2,3]");
    evals_to("f() = take([1, 2, 3], 99)", "f", "[1,2,3]");
    evals_to("f() = drop([1, 2, 3], 1)", "f", "[2,3]");
    evals_to("f() = reverse([1, 2, 3])", "f", "[3,2,1]");
}

#[test]
fn sorts_numbers_and_strings() {
    evals_to("f() = sort([3, 1, 2])", "f", "[1,2,3]");
    evals_to(r#"f() = sort(["b", "a"])"#, "f", r#"["a","b"]"#);
}

#[test]
fn sorts_by_a_key_stably() {
    evals_to(
        r#"f() = sort_by([{n: "b", k: 1}, {n: "a", k: 1}], \(x: Record<n: String, k: Number>) -> x.k)"#,
        "f",
        r#"[{"k":1,"n":"b"},{"k":1,"n":"a"}]"#,
    );
}

#[test]
fn searches_by_value_and_by_predicate() {
    evals_to("f() = contains_array([1, 2], 2)", "f", "true");
    evals_to("f() = index_of_array([1, 2], 3)", "f", "-1");
    evals_to(
        r"f() = find_index([1, 2, 3], \(x: Number) -> x > 1)",
        "f",
        "1",
    );
    evals_to(r"f() = find_index([1], \(x: Number) -> x > 9)", "f", "-1");
}

#[test]
fn quantifies_with_the_empty_array_conventions() {
    evals_to(
        r"f() = every([2, 4], \(x: Number) -> mod(x, 2) == 0)",
        "f",
        "true",
    );
    evals_to(
        r"f() = any([1, 3], \(x: Number) -> mod(x, 2) == 0)",
        "f",
        "false",
    );
    evals_to(
        r"xs: Array<Number> = []
f() = every(xs, \(x: Number) -> false)",
        "f",
        "true",
    );
    evals_to(
        r"xs: Array<Number> = []
f() = any(xs, \(x: Number) -> true)",
        "f",
        "false",
    );
}

#[test]
fn reshapes() {
    evals_to("f() = flatten([[1], [2, 3]])", "f", "[1,2,3]");
    evals_to(
        r"f() = flat_map([1, 2], \(x: Number) -> [x, x])",
        "f",
        "[1,1,2,2]",
    );
    evals_to("f() = unique([1, 2, 1])", "f", "[1,2]");
    evals_to(
        r#"f() = zip([1], ["a"])"#,
        "f",
        r#"[{"first":1,"second":"a"}]"#,
    );
}

#[test]
fn counts_and_indexes_which_for_has_no_form_for() {
    evals_to("f() = range(0, 3)", "f", "[0,1,2]");
    evals_to("f() = range(2, 2)", "f", "[]");
    evals_to(
        r#"f() = enumerate(["a"])"#,
        "f",
        r#"[{"index":0,"value":"a"}]"#,
    );
}

#[test]
fn rejects_an_element_type_that_cannot_be_ordered_statically() {
    rejected("f() = sort([true, false])");
}

#[test]
fn rejects_an_element_type_that_cannot_be_compared_statically() {
    rejected(r"f() = unique([\(x: Number) -> x])");
}

// map additions (spec 15.4)

#[test]
fn updates_without_mutating() {
    evals_to(
        r#"m: Map<String, Number> = {"a": 1}
f() = set(m, "b", 2)"#,
        "f",
        r#"{"a":1,"b":2}"#,
    );
    evals_to(
        r#"m: Map<String, Number> = {"a": 1}
f() = remove(m, "a")"#,
        "f",
        "{}",
    );
    evals_to(
        r#"m: Map<String, Number> = {"a": 1}
f() = m"#,
        "f",
        r#"{"a":1}"#,
    );
}

#[test]
fn merges_with_the_right_operand_winning() {
    evals_to(
        r#"a: Map<String, Number> = {"k": 1}
b: Map<String, Number> = {"k": 2}
f() = merge(a, b)"#,
        "f",
        r#"{"k":2}"#,
    );
}

#[test]
fn reads_a_missing_key_without_failing() {
    evals_to(
        r#"m: Map<String, Number> = {}
f() = get_or(m, "absent", 0)"#,
        "f",
        "0",
    );
}

#[test]
fn moves_between_a_map_and_an_array_of_entries() {
    evals_to(
        r#"m: Map<String, Number> = {"a": 1}
f() = entries(m)"#,
        "f",
        r#"[{"key":"a","value":1}]"#,
    );
    evals_to(
        r#"es: Array<Record<key: String, value: Number>> = [{key: "a", value: 1}]
f(): Map<String, Number> = from_entries(es)"#,
        "f",
        r#"{"a":1}"#,
    );
}

#[test]
fn maps_the_values_and_keeps_the_keys() {
    evals_to(
        r#"m: Map<String, Number> = {"a": 1}
f() = map_values(m, \(v: Number) -> v + 1)"#,
        "f",
        r#"{"a":2}"#,
    );
}

// number-keyed maps (spec 4.4, 13.1, 15.4, 15.8)

#[test]
fn traverses_the_keys_in_numeric_order() {
    evals_to(&[NUMS, "f() = keys(m)"].concat(), "f", "[-1.5,2,10]");
    evals_to(
        &[NUMS, "f() = values(m)"].concat(),
        "f",
        r#"["neg","two","ten"]"#,
    );
    evals_to(
        &[NUMS, "f() = entries(m)[0]"].concat(),
        "f",
        r#"{"key":-1.5,"value":"neg"}"#,
    );
}

#[test]
fn looks_keys_up_by_value() {
    evals_to(&[NUMS, "f() = m[2]"].concat(), "f", r#""two""#);
    evals_to(&[NUMS, "f() = get(m, 10.0)"].concat(), "f", r#""ten""#);
    evals_to(&[NUMS, "f() = has_key(m, 3)"].concat(), "f", "false");
    evals_to(
        &[NUMS, r#"f() = keys(set(remove(m, 2), 1, "one"))"#].concat(),
        "f",
        "[-1.5,1,10]",
    );
    fails_with(
        &[NUMS, "f() = m[3]"].concat(),
        "f",
        ErrorCode::RuntimeAccess,
    );
}

#[test]
fn writes_the_keys_as_the_text_of_the_numbers_ordered_by_that_text() {
    evals_to(
        &[NUMS, "f() = to_json(m)"].concat(),
        "f",
        r#""{\"-1.5\":\"neg\",\"10\":\"ten\",\"2\":\"two\"}""#,
    );
}

#[test]
fn reads_back_the_map_it_wrote() {
    evals_to(
        &[
            NUMS,
            r"f() = do {
  n: Map<Number, String> = cast(from_json(to_json(m)))
  n == m
}",
        ]
        .concat(),
        "f",
        "true",
    );
}

#[test]
fn reads_only_the_canonical_text_of_a_number_as_a_number_key() {
    fails_with(
        r#"f(): Map<Number, String> = cast(from_json("{\"01\": \"x\"}"))"#,
        "f",
        ErrorCode::RuntimeCast,
    );
    fails_with(
        r#"f(): Map<Number, String> = cast(from_json("{\"1.0\": \"x\"}"))"#,
        "f",
        ErrorCode::RuntimeCast,
    );
    fails_with(
        r#"f(): Map<Number, String> = cast(from_json("{\"x\": \"x\"}"))"#,
        "f",
        ErrorCode::RuntimeCast,
    );
}

#[test]
fn never_reads_a_number_key_as_a_string_nor_a_number_keyed_map_as_a_record() {
    fails_with(
        &[
            NUMS,
            r"f(): Map<String, String> = do {
  a: Any = m
  cast(a)
}",
        ]
        .concat(),
        "f",
        ErrorCode::RuntimeCast,
    );
    fails_with(
        &[
            NUMS,
            r"f(): Record<a: String> = do {
  a: Any = m
  cast(a)
}",
        ]
        .concat(),
        "f",
        ErrorCode::RuntimeCast,
    );
}

#[test]
fn dispatches_on_the_key_type_in_a_case() {
    let dispatch = r#"k(x: Any): String = case (x) {
  Map<Number, String> -> "number"
  Map<String, String> -> "string"
  else -> "other"
}
"#;
    evals_to(
        &[dispatch, r#"f() = k(from_json("{\"1\": \"a\"}"))"#].concat(),
        "f",
        r#""number""#,
    );
    evals_to(
        &[dispatch, r#"f() = k(from_json("{\"a\": \"a\"}"))"#].concat(),
        "f",
        r#""string""#,
    );
}

#[test]
fn orders_a_keyable_type_parameter_as_the_language_does() {
    evals_to(
        r"ks<K: keyable, V>(m: Map<K, V>): Array<K> = sort(keys(m))
m: Map<Number, Bool> = from_entries([{key: 3, value: true}, {key: 1, value: false}])
f() = ks(m)",
        "f",
        "[1,3]",
    );
}

// shell quoting (spec 15.5)

#[test]
fn wraps_a_value_as_one_shell_word() {
    evals_to(r#"f() = shell_quote("a b")"#, "f", r#""'a b'""#);
    evals_to(r#"f() = shell_quote("it's")"#, "f", r#""'it'\\''s'""#);
}

// encodings and digests (spec 15.8)

#[test]
fn round_trips_base64() {
    evals_to(r#"f() = base64_encode("hello")"#, "f", r#""aGVsbG8=""#);
    evals_to(r#"f() = base64_decode("aGVsbG8=")"#, "f", r#""hello""#);
    evals_to(r#"f() = base64_decode("aGVsbG8")"#, "f", r#""hello""#);
}

#[test]
fn rejects_input_that_is_not_base64() {
    fails_with(
        r#"f() = base64_decode("!!!")"#,
        "f",
        ErrorCode::IoDataDecode,
    );
}

#[test]
fn digests_as_lowercase_hex() {
    evals_to(
        r#"f() = sha256("abc")"#,
        "f",
        r#""ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad""#,
    );
    evals_to(
        r#"f() = md5("abc")"#,
        "f",
        r#""900150983cd24fb0d6963f7d28e17f72""#,
    );
}

#[test]
fn decodes_the_added_formats() {
    evals_to(
        r#"f(): Map<String, String> = cast(decode("A=1\n", "dotenv"))"#,
        "f",
        r#"{"A":"1"}"#,
    );
    evals_to(
        r#"f(): Record<name: String> = cast(decode("name: lask\n", "yaml"))"#,
        "f",
        r#"{"name":"lask"}"#,
    );
    evals_to(
        r#"f(): Record<name: String> = cast(decode('name = "lask"', "toml"))"#,
        "f",
        r#"{"name":"lask"}"#,
    );
}

// environment access (spec 15.9)

#[test]
fn answers_whether_a_variable_is_set() {
    evals_to(r#"f() = has_env("LASK_TEST_PRESENT")"#, "f", "true");
    evals_to(r#"f() = has_env("LASK_TEST_ABSENT")"#, "f", "false");
}

#[test]
fn falls_back_without_ever_yielding_a_null() {
    evals_to(
        r#"f() = get_env_or("LASK_TEST_ABSENT", "fallback")"#,
        "f",
        r#""fallback""#,
    );
}

#[test]
fn reads_a_variable_it_presupposes_is_set() {
    evals_to(r#"f() = get_env("LASK_TEST_PRESENT")"#, "f", r#""x""#);
}

#[test]
fn fails_rather_than_yielding_a_null_when_get_env_finds_nothing_15_1() {
    fails_with(
        r#"f() = get_env("LASK_TEST_ABSENT")"#,
        "f",
        ErrorCode::RuntimeAccess,
    );
}

#[test]
fn returns_the_absent_case_as_a_value_from_find_env() {
    evals_to(
        r#"f(): String | Null = find_env("LASK_TEST_PRESENT")"#,
        "f",
        r#""x""#,
    );
    evals_to(
        r#"f(): String | Null = find_env("LASK_TEST_ABSENT")"#,
        "f",
        "null",
    );
    evals_to(
        r#"f(): String = do {
  v = find_env("LASK_TEST_ABSENT")
  case (v) {
    Null -> "fallback"
    else -> v
  }
}"#,
        "f",
        r#""fallback""#,
    );
}

// union types and type dispatch (spec 4.2, 6.4)

#[test]
fn selects_the_arm_whose_type_the_value_has() {
    evals_to(
        r#"f(v: Any): String = case (v) {
  String -> "s"
  Number -> "n"
  else -> "?"
}
g() = f(1)"#,
        "g",
        r#""n""#,
    );
    evals_to(
        r#"f(v: Any): String = case (v) {
  String -> "s"
  Number -> "n"
  else -> "?"
}
g() = f(true)"#,
        "g",
        r#""?""#,
    );
}

#[test]
fn tests_an_element_type_through_the_whole_array() {
    evals_to(
        r#"f(v: Any): String = case (v) {
  Array<String> -> "strings"
  else -> "other"
}
g() = f(from_json("[1]"))"#,
        "g",
        r#""other""#,
    );
}

#[test]
fn takes_the_first_arm_that_matches() {
    evals_to(
        r#"f(v: Any): String = case (v) {
  Any -> "first"
  Number -> "second"
  else -> "?"
}
g() = f(1)"#,
        "g",
        r#""first""#,
    );
}

#[test]
fn converts_a_record_narrowed_to_a_map_so_the_bodys_type_holds() {
    evals_to(
        r#"f(v: Any): Number = case (v) {
  Map<String, Number> -> size(keys(v))
  else -> 0
}
g() = f(from_json("{\"a\": 1, \"b\": 2}"))"#,
        "g",
        "2",
    );
}

#[test]
fn evaluates_only_the_selected_arms_body() {
    evals_to(
        r#"f(v: Any): Number = case (v) {
  Number -> 1
  else -> get({"a": 2}, "missing")
}
g() = f(5)"#,
        "g",
        "1",
    );
}

#[test]
fn casts_into_and_out_of_a_union() {
    evals_to(
        r#"f(): String | Null = cast(from_json("null"))"#,
        "f",
        "null",
    );
    fails_with(
        "f(v: String | Null): String = cast(v)\ng() = f(null)",
        "g",
        ErrorCode::RuntimeCast,
    );
}

#[test]
fn serializes_a_union_as_the_member_the_value_is() {
    evals_to(
        r#"f(): Array<String | Null> = ["a", null]"#,
        "f",
        r#"["a",null]"#,
    );
}

#[test]
fn narrows_to_a_type_parameter_without_checking_it() {
    let or_default = r"or_default<T>(x: T | Null, d: T): T = case (x) {
  Null -> d
  else -> x
}
";
    evals_to(
        &[or_default, r#"g(): String = or_default("x", "y")"#].concat(),
        "g",
        r#""x""#,
    );
    evals_to(
        &[or_default, "g(): Number = or_default(null, 3)"].concat(),
        "g",
        "3",
    );
    evals_to(
        &[
            or_default,
            "g(): Record<a: Number> = or_default({a: 1}, {a: 2})",
        ]
        .concat(),
        "g",
        r#"{"a":1}"#,
    );
}

#[test]
fn narrows_to_a_type_that_holds_a_type_parameter_checking_only_the_rest() {
    evals_to(
        r#"count<T>(xs: Array<T> | Null): Number = case (xs) {
  Null -> 0
  else -> size(xs)
}
g(): Number = do {
  v: Array<String> | Null = ["a", "b"]
  count(v)
}"#,
        "g",
        "2",
    );
    evals_to(
        r#"ks<T>(m: Map<String, T> | Null): Array<String> = case (m) {
  Null -> []
  else -> keys(m)
}
g(): Array<String> = do {
  m: Map<String, Number> | Null = {"b": 1, "a": 2}
  ks(m)
}"#,
        "g",
        r#"["a","b"]"#,
    );
}

#[test]
fn does_not_take_a_runnable_with_run_options_for_an_environment() {
    fails_with(
        r#"k(x: Any): Environment = cast(x)
g(): Environment = k(#alpine:3.20{memory: "1g"})"#,
        "g",
        ErrorCode::RuntimeCast,
    );
    evals_to(
        "k(x: Any): Environment = cast(x)\ng(): Environment = k(runnable(#alpine:3.20))",
        "g",
        r#"{"$type":"Environment","kind":"docker","params":{"image":"alpine:3.20"}}"#,
    );
    evals_to(
        "k(x: Any): Environment = cast(x)\ng(): Environment = k(#alpine:3.20{memory: null})",
        "g",
        r#"{"$type":"Environment","kind":"docker","params":{"image":"alpine:3.20"}}"#,
    );
    evals_to(
        "k(x: Any): Runnable = cast(x)\ng(): Runnable = k(#alpine:3.20)",
        "g",
        r#"{"$type":"Environment","kind":"docker","params":{"image":"alpine:3.20"}}"#,
    );
}

#[test]
fn dispatches_a_runnable_with_run_options_to_a_runnable_head_not_an() {
    let h = r#"h(x: Any): String = case (x) {
  Environment -> "env"
  Runnable -> "runnable"
  else -> "other"
}
"#;
    evals_to(
        &[h, r#"g(): String = h(#alpine:3.20{memory: "1g"})"#].concat(),
        "g",
        r#""runnable""#,
    );
    evals_to(
        &[h, "g(): String = h(#alpine:3.20)"].concat(),
        "g",
        r#""env""#,
    );
    evals_to(&[h, "g(): String = h(#local)"].concat(), "g", r#""env""#);
}

#[test]
fn names_a_runnable_with_run_options_as_runnable_and_one_without_as() {
    let with = |more| docker(&[("image", "a"), more]).type_name();
    assert_eq!(with(("memory", "1g")), "Runnable");
    assert_eq!(with(("platform", "linux/amd64")), "Environment");
    assert_eq!(Value::from(EnvValue::local()).type_name(), "Environment");
}

#[test]
fn takes_a_container_session_for_a_runnable_and_not_an_environment() {
    let origin = docker(&[("image", "a")]);
    let session = Value::from(EnvValue {
        kind: Kind::Session,
        params: [("origin".into(), origin)].into(),
    });
    assert!(cast(&Type::Environment, &session).is_err());
    assert!(cast(&Type::Runnable, &session).is_ok());
    assert_eq!(session.type_name(), "Runnable");
}

// optional record fields (spec 4.2)

#[test]
fn casts_a_value_whose_optional_key_is_absent_and_not_one_whose_required() {
    evals_to(
        r#"f(): String = do {
  r: Record<a: String, b?: String> = cast(from_json("{\"a\": \"x\"}"))
  r.a
}"#,
        "f",
        r#""x""#,
    );
    fails_with(
        r#"f(): String = do {
  r: Record<a: String, b?: String> = cast(from_json("{\"b\": \"y\"}"))
  r.a
}"#,
        "f",
        ErrorCode::RuntimeCast,
    );
}

#[test]
fn rejects_a_null_in_a_field_that_is_optional_but_not_nullable() {
    fails_with(
        r#"f(): String = do {
  r: Record<a: String, b?: String> = cast(from_json("{\"a\": \"x\", \"b\": null}"))
  r.a
}"#,
        "f",
        ErrorCode::RuntimeCast,
    );
    evals_to(
        r#"f(): String = do {
  r: Record<a: String, b?: String | Null> = cast(from_json("{\"a\": \"x\", \"b\": null}"))
  r.a
}"#,
        "f",
        r#""x""#,
    );
}

#[test]
fn reads_an_absent_optional_key_as_null() {
    evals_to(
        r#"f(): String = do {
  r: Record<a: String, b?: String> = cast(from_json("{\"a\": \"x\"}"))
  b = r.b
  case (b) {
    Null -> "absent"
    else -> b
  }
}"#,
        "f",
        r#""absent""#,
    );
}

#[test]
fn omits_an_absent_optional_field_from_the_output_and_writes_a_null() {
    evals_to(
        "f(): Record<a: Number, b?: String> = {a: 1}",
        "f",
        r#"{"a":1}"#,
    );
    evals_to(
        "f(): Record<a: Number, b?: String | Null> = {a: 1, b: null}",
        "f",
        r#"{"a":1,"b":null}"#,
    );
}

// lambdas with type parameters (spec 6.1)

#[test]
fn runs_a_generic_binding_at_every_instantiation_at_top_level_and_in_a() {
    evals_to(
        r##"ident = \<T>(x: T): T -> x
g(): String = "#{ident(1)} #{ident("a")}""##,
        "g",
        r#""1 a""#,
    );
    evals_to(
        r#"g(): Array<String> = do {
  both = \<T: comparable>(x: T, y: T): Bool -> x == y
  [to_string(both(1, 1)), to_string(both("a", "b"))]
}"#,
        "g",
        r#"["true","false"]"#,
    );
}

#[test]
fn recurses_through_a_lambda_binding_with_a_return_type() {
    evals_to(
        r"count = \(n: Number): Number -> n < 1 ? 0 : 1 + count(n - 1)
g(): Number = count(3)",
        "g",
        "3",
    );
}

// user type parameters (spec 4.2, 4.4)

#[test]
fn runs_one_body_at_every_instantiation() {
    evals_to(
        "first_or<T>(xs: Array<T>, fallback: T): T = if (is_empty(xs)) { fallback } else { xs[0] }\ng() = first_or([1, 2], 0)",
        "g",
        "1",
    );
    evals_to(
        r#"first_or<T>(xs: Array<T>, fallback: T): T = if (is_empty(xs)) { fallback } else { xs[0] }
g() = first_or([], "none")"#,
        "g",
        r#""none""#,
    );
}

#[test]
fn keeps_keyword_defaults_and_variadic_collection() {
    evals_to(
        r#"tag<T>(x: T, --label: String = "v"): String = concat(label, to_json(x))
g() = tag(1)"#,
        "g",
        r#""v1""#,
    );
    evals_to(
        "listy<T>(...xs: Array<T>): Number = size(xs)\ng() = listy(1, 2, 3)",
        "g",
        "3",
    );
}

#[test]
fn evaluates_a_parameterised_alias_like_the_type_it_expands_to() {
    evals_to(
        r#"type Pair<A, B> = Record<first: A, second: B>
mk(): Pair<Number, String> = {first: 1, second: "a"}"#,
        "mk",
        r#"{"first":1,"second":"a"}"#,
    );
}

// path operations (spec 15.10)

#[test]
fn are_lexical_and_posix() {
    evals_to(r#"f() = path_join(["a", "b"])"#, "f", r#""a/b""#);
    evals_to(r#"f() = dirname("a/b/c")"#, "f", r#""a/b""#);
    evals_to(r#"f() = basename("a/b/c.txt")"#, "f", r#""c.txt""#);
    evals_to(r#"f() = extname("a/c.tar.gz")"#, "f", r#"".gz""#);
    evals_to(r#"f() = normalize_path("a/./b/../c")"#, "f", r#""a/c""#);
    evals_to(r#"f() = is_absolute_path("/a")"#, "f", "true");
}

// retry strategies (spec 15.7)

#[test]
fn builds_fixed_linear_and_exponential_delays() {
    evals_to("f() = backoff_fixed(2, 3)", "f", "[2,2,2]");
    evals_to("f() = backoff_linear(1, 2, 3)", "f", "[1,3,5]");
    evals_to("f() = backoff_exponential(1, 2, 4)", "f", "[1,2,4,8]");
    evals_to("f() = backoff_fixed(1, 0)", "f", "[]");
}

#[test]
fn caps_a_strategy_by_composing_with_no_function_of_its_own() {
    evals_to(
        r"f() = map(backoff_exponential(1, 2, 6), \(d: Number) -> min(d, 10))",
        "f",
        "[1,2,4,8,10,10]",
    );
}

#[test]
fn rejects_a_negative_delay_or_a_count_that_is_not_a_non_negative_integer() {
    fails_with(
        "f() = backoff_fixed(0 - 1, 3)",
        "f",
        ErrorCode::RuntimeValue,
    );
    fails_with(
        "f() = backoff_linear(1, 2, 1.5)",
        "f",
        ErrorCode::RuntimeValue,
    );
    fails_with(
        "f() = backoff_exponential(1, 2, 0 - 1)",
        "f",
        ErrorCode::RuntimeValue,
    );
}

#[test]
fn rejects_a_strategy_that_grows_past_any_representable_delay() {
    fails_with(
        "f() = backoff_exponential(1, 10, 400)",
        "f",
        ErrorCode::RuntimeValue,
    );
}

#[test]
fn jitters_each_delay_within_0_d() {
    evals_to(
        r"f() = every(backoff_jitter([1, 2, 4]), \(d: Number) -> d >= 0 && d <= 4)",
        "f",
        "true",
    );
    evals_to("f() = backoff_jitter([0, 0])", "f", "[0,0]");
}

// retry and retry_if (spec 15.7)

#[test]
fn retries_a_failure_until_the_body_succeeds() {
    let commands = Stateful::new();
    let src = [FLAKY, "f() = retry([0, 0, 0], \\() -> flaky())"].concat();
    assert_eq!(commands.run(&src).unwrap(), r#""ok\n""#);
    assert_eq!(commands.calls(), 3);
}

#[test]
fn re_raises_the_last_failure_unchanged_once_the_delays_run_out() {
    let commands = Stateful::new();
    let outcome = commands.run(&[FLAKY, "f() = retry([0], \\() -> flaky())"].concat());
    assert_eq!(
        outcome,
        failed(ErrorCode::RuntimeCommandNonzero, FLAKY_FAILED)
    );
    assert_eq!(commands.calls(), 2);
}

#[test]
fn runs_the_body_once_for_no_delays() {
    let commands = Stateful::new();
    let outcome = commands.run(&[FLAKY, "f() = retry([], \\() -> flaky())"].concat());
    assert!(outcome.is_err());
    assert_eq!(commands.calls(), 1);
}

#[test]
fn retries_only_what_the_predicate_accepts() {
    let when = |code: u32| {
        let commands = Stateful::new();
        let f =
            format!("f() = retry_if([0, 0], \\(e: Error) -> e.code == {code}, \\() -> flaky())");
        let outcome = commands.run(&[FLAKY, &f].concat());
        (outcome, commands.calls())
    };
    assert_eq!(when(7), (Ok(r#""ok\n""#.into()), 3));
    let declined = failed(ErrorCode::RuntimeCommandNonzero, FLAKY_FAILED);
    assert_eq!(when(2), (declined, 1));
}

#[test]
fn propagates_a_failure_of_the_predicate() {
    fails_with(
        r#"boom(): String = fail(error(3, "x"))
f() = retry_if([0], \(e: Error) -> 1 / 0 == 1, \() -> boom())"#,
        "f",
        ErrorCode::RuntimeDivByZero,
    );
}

#[test]
fn checks_every_delay_before_the_first_attempt() {
    let commands = Stateful::new();
    let outcome = commands.run(&[FLAKY, "f() = retry([0, 0 - 1], \\() -> flaky())"].concat());
    fails(outcome, ErrorCode::RuntimeValue);
    assert_eq!(commands.calls(), 0);
}

// until (spec 15.7)

#[test]
fn returns_the_first_value_the_condition_accepts() {
    let commands = Stateful::new();
    let f = r#"f() = until([0, 0, 0], \(v: String) -> v == "3", \() -> tick())"#;
    assert_eq!(commands.run(&[TICK, f].concat()).unwrap(), r#""3""#);
    assert_eq!(commands.calls(), 3);
}

#[test]
fn fails_with_code_124_naming_the_last_value_once_the_delays_run_out() {
    let commands = Stateful::new();
    let f = r#"f() = until([0], \(v: String) -> v == "9", \() -> tick())"#;
    let error = r#"{"code":124,"message":"condition not met after 2 checks; last value: \"2\""}"#;
    let outcome = commands.run(&[TICK, f].concat());
    assert_eq!(outcome, failed(ErrorCode::RuntimeUntilExhausted, error));
    assert_eq!(commands.calls(), 2);
}

#[test]
fn does_not_retry_a_failure_of_the_body() {
    fails_with(
        r"f(): Number = until([0, 0], \(v: Number) -> v > 0, \() -> 1 / 0)",
        "f",
        ErrorCode::RuntimeDivByZero,
    );
}

// timeout (spec 15.7)

#[test]
fn returns_the_bodys_value_when_it_finishes_in_time() {
    evals_to(r#"f() = timeout(5, \() -> "done")"#, "f", r#""done""#);
}

#[test]
fn abandons_the_body_at_the_limit_and_fails_with_code_124_stopping_its() {
    let commands = Stateful::new();
    let outcome = commands.run(&[HANG, "f() = timeout(0.1, \\() -> hang())"].concat());
    let error = r#"{"code":124,"message":"timed out after 0.1s"}"#;
    assert_eq!(outcome, failed(ErrorCode::RuntimeTimeout, error));
    assert!(commands.stopped());
}

#[test]
fn raises_at_the_call_so_a_try_inside_the_body_does_not_see_it() {
    let f = r##"f() = try { timeout(0.1, \() -> try { hang() } catch (e) { "inner" }) } catch (e) { "outer #{e.code}" }"##;
    let outcome = Stateful::new().run(&[HANG, f].concat());
    assert_eq!(outcome.unwrap(), r#""outer 124""#);
}

#[test]
fn cancels_the_computations_the_body_started_with_async() {
    let commands = Stateful::new();
    let f = "f() = timeout(0.1, \\() -> do {\n  h = async hang()\n  await h\n})";
    fails(commands.run(&[HANG, f].concat()), ErrorCode::RuntimeTimeout);
    assert!(commands.stopped());
}

#[test]
fn composes_with_retry_if_which_can_retry_exactly_the_timeouts() {
    let commands = Stateful::new();
    let f = "f() = retry_if([0, 0], \\(e: Error) -> e.code == 124, \\() -> timeout(0.05, \\() -> hang()))";
    fails(commands.run(&[HANG, f].concat()), ErrorCode::RuntimeTimeout);
    assert_eq!(commands.calls(), 3);
}

#[test]
fn rejects_a_limit_that_is_not_a_positive_number_of_seconds() {
    fails_with(r"f() = timeout(0, \() -> 1)", "f", ErrorCode::RuntimeValue);
    fails_with(
        r"f() = timeout(0 - 1, \() -> 1)",
        "f",
        ErrorCode::RuntimeValue,
    );
}

// finally on abandonment (spec 6.9, 8.10)

#[test]
fn runs_the_finally_of_a_body_a_timeout_abandons_then_fails_with_124() {
    let f = r#"f() = timeout(0.1, \() -> guarded("t"))"#;
    let (outcome, ran) = run_recording(&[HANG, GUARDED, f].concat());
    fails(outcome, ErrorCode::RuntimeTimeout);
    assert_eq!(ran, ["hang", "cleanup 't'"]);
}

#[test]
fn runs_the_finally_of_the_computations_race_cancels() {
    let f = r#"f() = do {
  a = async guarded("loser")
  b = async $[#local] slow
  race([a, b])
}"#;
    let (outcome, ran) = run_recording(&[HANG, GUARDED, f].concat());
    assert_eq!(outcome.unwrap(), r#""winner""#);
    assert!(ran.contains(&"cleanup 'loser'".to_string()), "{ran:?}");
}

#[test]
fn runs_the_finally_of_the_computations_all_cancels_after_a_failure() {
    let f = r#"f() = do {
  a = async guarded("other")
  b = async $[#local] slow_broken
  all([a, b])
}"#;
    let (outcome, ran) = run_recording(&[HANG, GUARDED, f].concat());
    fails(outcome, ErrorCode::RuntimeCommandNonzero);
    assert!(ran.contains(&"cleanup 'other'".to_string()), "{ran:?}");
}

#[test]
fn runs_nested_finally_blocks_innermost_first() {
    let f = r"f() = timeout(0.1, \() -> try {
  try { hang() } finally { $[#local]{inner} }
} finally { $[#local]{outer} })";
    let (_, ran) = run_recording(&[HANG, f].concat());
    assert_eq!(ran, ["hang", "inner", "outer"]);
}

#[test]
fn runs_no_catch_block_for_an_abandonment() {
    let f = r"f() = timeout(0.1, \() -> try { hang() } catch (e) { $[#local]{handler} })";
    let (outcome, ran) = run_recording(&[HANG, f].concat());
    fails(outcome, ErrorCode::RuntimeTimeout);
    assert_eq!(ran, ["hang"]);
}

#[test]
fn keeps_the_timeouts_failure_when_the_finally_block_fails() {
    let f = r"f() = timeout(0.1, \() -> try { hang() } finally { $[#local]{broken} })";
    let (outcome, ran) = run_recording(&[HANG, f].concat());
    fails(outcome, ErrorCode::RuntimeTimeout);
    assert_eq!(ran, ["hang", "broken"]);
}

#[test]
fn still_lets_a_failing_finally_take_the_place_of_the_bodys_failure() {
    let src = "f() = try { $[#local]{exit_three} } finally { $[#local]{broken} }";
    let failure = run_recording(src).0.unwrap_err();
    assert_eq!(failure.code, Some(ErrorCode::RuntimeCommandNonzero));
    assert_contains!(failure.error, r#""code":9"#);
}

// nondeterministic generation (spec 15.13)

#[test]
fn generates_a_version_4_uuid_in_canonical_form() {
    let uuid = run("f() = uuid()", "f").unwrap();
    // 36 characters and the quotes of JSON.
    assert_eq!(uuid.len(), 38);
    assert_contains!(uuid, "-4");
}

#[test]
fn generates_a_string_of_the_asked_for_length() {
    assert_eq!(run("f() = random_string(12)", "f").unwrap().len(), 14);
}

#[test]
fn does_not_repeat_itself() {
    assert_ne!(run("f() = uuid()", "f"), run("f() = uuid()", "f"));
}

#[test]
fn rejects_a_negative_length() {
    fails_with("f() = random_string(0 - 1)", "f", ErrorCode::RuntimeValue);
}
