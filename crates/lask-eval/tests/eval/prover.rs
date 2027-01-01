//! The prover of refinements (spec 4.7) against evaluation: what it
//! proves holds of every value tried, and what it refutes of none. The
//! programs are random functions whose result is refined by a random
//! predicate.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lask_check::prove::{Verdict, prove_decl};
use lask_eval::eval::Run;
use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;
use lask_testing::random::{Gen, check_cases};

use crate::common::{Mock, compiled, evaluate_in};

/// What evaluating `f` at a value gave.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Holds,
    /// The check failed.
    Broken,
    /// It failed before the check.
    Unreached,
}
use Outcome::{Broken, Holds, Unreached};

/// What evaluating `f` at each of these values gives. They are compiled
/// together, and each is run on its own.
fn outcomes(src: &str, values: &[String]) -> Vec<Outcome> {
    let mut src = src.to_string();
    for (i, value) in values.iter().enumerate() {
        src += &format!("probe{i}(): Any = f({})\n", literal_of(value));
    }
    let program = Arc::new(compiled(&src));
    let host = Mock::new(|_, command| panic!("no commands: {command}"));
    let at = |i: usize| {
        let run = Arc::new(Run::new(program.clone(), host.clone()));
        match evaluate_in(run, &format!("probe{i}")) {
            Ok(_) => Holds,
            Err(f) if f.code == Some(ErrorCode::RuntimeRefinement) => Broken,
            Err(_) => Unreached,
        }
    };
    (0..values.len()).map(at).collect()
}

#[track_caller]
fn breaks(src: &str, value: String) {
    let found = outcomes(src, std::slice::from_ref(&value));
    assert_eq!(found, [Broken], "at {value}:\n{src}");
}

/// A value as it is written in a program, which has no exponents: a
/// number shown as `-2e-162` is written out in full.
fn literal_of(value: &str) -> String {
    match value.parse::<Number>() {
        Ok(n) => n.fixed(),
        Err(_) => value.to_string(),
    }
}

/// The verdict of each check in `f`.
fn verdicts(src: &str) -> Vec<Verdict> {
    let program = compiled(src);
    let f = &program.decls[&("main.lask".into(), "f".into())];
    prove_decl(&program, f)
}

fn program_of(param: &str, body: &str, predicate: &str) -> String {
    format!("type T = Number where {predicate}\nf(n: {param}): T = {body}\n")
}

fn program(body: &str, predicate: &str) -> String {
    program_of("Number", body, predicate)
}

const WHOLE: &str = "Number where is_integer(it)";

/// The one value of `n` shown for an unproven check, if it is shown
/// whole.
fn shown(verdicts: &[Verdict]) -> Option<String> {
    match verdicts {
        [Verdict::Unproven(Some(values))] => match &values[..] {
            [(name, value)] if name == "n" && !value.contains('…') => Some(value.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn unproven_at(value: &str) -> Vec<Verdict> {
    vec![Verdict::Unproven(Some(vec![("n".into(), value.into())]))]
}

/// Checks the verdict of `f` at the values tried.
fn agrees(src: &str, tried: &[String]) {
    let excluded = match verdicts(src)[..] {
        [Verdict::Proven] => Broken,
        [Verdict::Refuted] => Holds,
        _ => return,
    };
    for (value, found) in tried.iter().zip(outcomes(src, tried)) {
        assert_ne!(found, excluded, "at {value}:\n{src}");
    }
}

/// The values tried of a parameter. For any number: whole and fractional
/// ones, around the bounds the random literals name, and the least
/// magnitude of a `Number`, where arithmetic rounds to zero (spec 4.1).
/// For a whole one, whole ones.
fn samples_of(param: &str) -> Vec<String> {
    let (positive, negative) = if param == WHOLE {
        (
            "0 1 2 3 7 100 65535 65536 1000000".to_string(),
            "1 2 3 7 100".to_string(),
        )
    } else {
        let tiny = format!("0.{}5", "0".repeat(323));
        (
            format!("0 1 2 3 7 100 65535 65536 0.5 2.5 1000000 {tiny}"),
            format!("1 2 0.5 7 100 {tiny}"),
        )
    };
    let negative = negative.split(' ').map(|n| format!("0 - {n}"));
    let positive = positive.split(' ').map(str::to_string);
    positive.chain(negative).collect()
}

/// Arrays of one and of two of these values.
fn arrays_of(values: &[String]) -> Vec<String> {
    let ones = values.iter().map(|v| format!("[{v}]"));
    let others = values.iter().cycle().skip(3);
    let twos = values
        .iter()
        .zip(others)
        .map(|(v, w)| format!("[{v}, {w}]"));
    ones.chain(twos).collect()
}

// Random programs.

fn literal(g: &mut Gen) -> String {
    let literals = ["0", "1", "2", "3", "0.5", "100", "65535", "-3"];
    g.pick(&literals).to_string()
}

const COMPARISONS: [&str; 6] = [">", ">=", "<", "<=", "==", "!="];

fn comparison(g: &mut Gen, depth: usize) -> String {
    let (a, op, b) = (expr(g, depth), *g.pick(&COMPARISONS), expr(g, depth));
    format!("{a} {op} {b}")
}

fn expr(g: &mut Gen, depth: usize) -> String {
    if depth == 0 {
        return if g.chance(3, 4) {
            "n".into()
        } else {
            literal(g)
        };
    }
    let d = depth - 1;
    match g.weighted(&[2, 3, 1, 1, 1, 1, 1, 1, 1, 2]) {
        0 => expr(g, 0),
        1 => {
            let (a, op, b) = (expr(g, d), *g.pick(&["+", "-", "*"]), expr(g, d));
            format!("({a} {op} {b})")
        }
        2 => format!("({} / {})", expr(g, d), expr(g, d)),
        3 => format!("floor({})", expr(g, d)),
        4 => format!("mod({}, {})", expr(g, d), expr(g, d)),
        5 => format!("ceil({})", expr(g, d)),
        6 => format!("abs({})", expr(g, d)),
        7 => {
            let f = *g.pick(&["min", "max"]);
            format!("{f}({}, {})", expr(g, d), expr(g, d))
        }
        8 => format!("clamp({}, 1, 100)", expr(g, d)),
        _ => format!("({} ? {} : {})", comparison(g, d), expr(g, d), expr(g, d)),
    }
}

/// A predicate on `it` without a division by what may be zero, so that
/// its check fails only for the predicate not holding.
fn predicate(g: &mut Gen, depth: usize) -> String {
    if depth == 0 {
        return match g.index(5) {
            0 => format!("it {} {}", *g.pick(&COMPARISONS), literal(g)),
            1 => "floor(it) == it".into(),
            2 => "is_integer(it)".into(),
            3 => "mod(it, 2) == 0".into(),
            _ => format!(
                "mod(it, {}) == {}",
                *g.pick(&["3", "-2"]),
                *g.pick(&["0", "1", "-1"])
            ),
        };
    }
    let d = depth - 1;
    match g.weighted(&[2, 1, 1, 1]) {
        0 => predicate(g, 0),
        1 => format!("({} && {})", predicate(g, d), predicate(g, d)),
        2 => format!("({} || {})", predicate(g, d), predicate(g, d)),
        _ => format!("!({})", predicate(g, d)),
    }
}

/// A random function of one number, and what it takes.
fn function(g: &mut Gen) -> (String, &'static str) {
    let param = *g.pick(&["Number", WHOLE]);
    let (body, size) = (g.size.min(3), g.size.min(2));
    let src = program_of(param, &expr(g, body), &predicate(g, size));
    (src, param)
}

#[test]
fn proves_only_what_holds_of_every_value_and_refutes_only_what_holds_of_none() {
    check_cases(150, |g| {
        let (src, param) = function(g);
        agrees(&src, &samples_of(param));
    });
}

/// A function that builds an array from one it is given, by `map` or
/// `filter`, whose result's elements are refined.
#[test]
fn proves_only_what_holds_of_every_array_built() {
    check_cases(150, |g| {
        let (param, size) = (*g.pick(&["Number", WHOLE]), g.size.min(2));
        let built = if g.bool() {
            format!(r"map(xs, \(n) -> {})", expr(g, size))
        } else {
            format!(r"filter(xs, \(n) -> {})", comparison(g, 1))
        };
        let (not_empty, mut tried) = if g.bool() {
            (" where size(it) > 0", Vec::new())
        } else {
            ("", vec!["[]".to_string()])
        };
        tried.extend(arrays_of(&samples_of(param)));
        let src = format!(
            "type T = Number where {}\n\
             type P = {param}\n\
             type A = Array<P>{not_empty}\n\
             f(xs: A): Array<T> = {built}\n",
            predicate(g, size)
        );
        agrees(&src, &tried);
    });
}

#[test]
fn proves_of_a_reduce_only_what_holds_of_every_array_reduced() {
    const NOT_NEGATIVE: &str = "Number where it >= 0";
    const BODIES: [&str; 11] = [
        "a + n",
        "max(a, n)",
        "a * n",
        "a - n",
        "min(a, n) + 1",
        "abs(a) + abs(n)",
        "floor(a + n)",
        "a + 1",
        "n",
        "a",
        "clamp(a + n, 0, 10)",
    ];
    check_cases(200, |g| {
        let param = *g.pick(&["Number", WHOLE, NOT_NEGATIVE]);
        let size = g.size.min(2);
        let src = format!(
            "type T = Number where {}\n\
             type P = {param}\n\
             f(xs: Array<P>): T = reduce(xs, {}, \\(a, n) -> {})\n",
            predicate(g, size),
            literal(g),
            *g.pick(&BODIES)
        );
        let mut values = samples_of(param);
        values.retain(|v| param != NOT_NEGATIVE || !v.starts_with("0 - "));
        let mut tried = vec!["[]".to_string(), format!("[{}]", values[..4].join(", "))];
        tried.extend(arrays_of(&values));
        agrees(&src, &tried);
    });
}

/// A function of a string through a string or array built-in, whose
/// result is refined by a predicate that may read the string.
fn function_of_a_string(g: &mut Gen) -> String {
    let lit = |g: &mut Gen| *g.pick(&[r#""""#, r#""a""#, r#""ab""#, r#""\n""#, r#""-""#, r#"" ""#]);
    let num = |g: &mut Gen| *g.pick(&["0", "1", "2", "5", "-1", "1.5"]);
    let (result, body, predicates): (_, _, &[&str]) = match g.index(3) {
        0 => (
            "String",
            match g.index(9) {
                0 => format!("substring(n, {}, {})", num(g), num(g)),
                1 => g
                    .pick(&["trim(n)", "to_lower(n)", "to_upper(n)"])
                    .to_string(),
                2 => {
                    let of = if g.bool() { "n" } else { lit(g) };
                    format!("repeat({of}, {})", num(g))
                }
                3 => {
                    let pad = *g.pick(&["pad_start", "pad_end"]);
                    format!("{pad}(n, {}, {})", num(g), lit(g))
                }
                4 => format!("replace(n, {}, {})", lit(g), lit(g)),
                5 => format!(r##""#{{n}}{}""##, *g.pick(&["", "/..", "x"])),
                6 => format!(r#"join(split(n, ","), {})"#, lit(g)),
                7 => format!(r#"join([n, {}], ",")"#, lit(g)),
                _ => r#"join(take(split(n, "a"), 0), "x")"#.into(),
            },
            &[
                r#"!contains(it, "\n")"#,
                r#"!contains(it, "\r")"#,
                "length(it) <= length(n)",
                "contains(n, it)",
                r#"it == """#,
                "length(it) > 0",
                r#"starts_with(it, "a")"#,
                r#"ends_with(it, "a")"#,
                r#"!ends_with(it, "/..")"#,
                "it != n",
                "length(it) >= 2",
                r#"regex_full_test(it, "[ab]*")"#,
                r#"(it == "") == (n == "")"#,
            ],
        ),
        1 => (
            "Number",
            format!("index_of(n, {})", lit(g)),
            &[
                "it >= -1",
                "it >= 0",
                "it < length(n)",
                "it == 0",
                "it <= length(n)",
            ],
        ),
        _ => (
            "Array<String>",
            match g.index(5) {
                0 => format!("split(n, {})", lit(g)),
                1 => format!(r#"take(split(n, ","), {})"#, num(g)),
                2 => format!(r#"drop(split(n, ","), {})"#, num(g)),
                3 => r#"reverse(split(n, "a"))"#.into(),
                _ => r#"concat_array(split(n, ","), [""])"#.into(),
            },
            &["size(it) <= length(n) + 1", "size(it) > 0", "size(it) == 1"],
        ),
    };
    let predicate = *g.pick(predicates);
    let body = if g.bool() {
        format!(r#"!contains(n, "\n") ? {body} : {body}"#)
    } else {
        body
    };
    format!("f(n: String): {result} where {predicate} = {body}\n")
}

#[test]
fn knows_of_the_string_and_array_builtins_only_what_holds_when_run() {
    let tried = [
        r#""""#,
        r#""a""#,
        r#""ab""#,
        r#"" a ""#,
        r#""a\nb""#,
        r#""\r\n""#,
        r#""\u{df}""#,
        r#""abab""#,
        r#""-""#,
        r#""a,b""#,
        r#""x/..""#,
    ]
    .map(str::to_string);
    check_cases(300, |g| agrees(&function_of_a_string(g), &tried));
}

#[test]
fn shows_only_values_under_which_the_check_fails_when_run() {
    check_cases(150, |g| {
        let (src, _) = function(g);
        if let Some(value) = shown(&verdicts(&src)) {
            breaks(&src, value);
        }
    });
}

// Single programs.

/// Unproven, and broken at the value shown.
#[track_caller]
fn breaks_where_shown(src: &str) {
    let verdicts = verdicts(src);
    let value = shown(&verdicts).unwrap_or_else(|| panic!("{verdicts:?}"));
    breaks(src, value);
}

/// Any value shown breaks the check.
#[track_caller]
fn shows_only_broken(body: &str, predicate: &str) {
    let src = program(body, predicate);
    if let Some(value) = shown(&verdicts(&src)) {
        breaks(&src, value);
    }
}

#[track_caller]
fn proves(src: &str) {
    assert_eq!(verdicts(src), [Verdict::Proven], "{src}");
}

#[test]
fn gives_values_under_which_an_unproven_result_breaks() {
    breaks_where_shown(&program("n * 2 - 1", "it > 0"));
}

#[test]
fn shows_a_number_briefly_when_a_brief_one_breaks_it_too() {
    let src = program("n > 0 ? n * 2 - 1 : 1", "it > 0");
    assert_eq!(verdicts(&src), unproven_at("0.5"));
}

#[test]
fn shows_a_very_small_number_with_an_exponent() {
    let src = program("n > 0 ? n * n : 1", "it > 0");
    assert_eq!(verdicts(&src), unproven_at("2e-162"));
}

/// With the exact range of a `Number`, Z3 took over thirty seconds on
/// this within its resource limit.
#[test]
fn decides_a_floor_of_a_product_within_seconds() {
    let start = Instant::now();
    verdicts(&program("floor(n * n)", "floor(it) == it"));
    assert!(start.elapsed() < Duration::from_secs(10));
}

/// 1 is never odd, though some unknown quotient lets `(n + 1) / d` make it
/// so, of a divisor `d` that is 2 but not a literal: 1 is not shown. It is
/// proven since a quotient of a number by itself is known to be 1.
#[test]
fn shows_no_values_that_break_only_a_quotient_left_unknown() {
    proves(&program(
        "floor(n) == n && floor((n + 1) / (n * 0 + 2)) * 2 != n + 1 ? n : 2",
        "it != 1",
    ));
}

#[test]
fn knows_a_quotient_of_a_literal_divisor_of_twos_and_fives_exactly() {
    proves(&program(
        "floor(n) == n && floor(n / 2) * 2 != n ? n : 1",
        "it != 0",
    ));
    proves(&program_of(
        "Number where it == 100000000000000000001",
        "n / 1",
        "it == 100000000000000000001",
    ));
    proves(&program_of(
        "Number where it == 7",
        "n / 0.25 / 4",
        "it == 7",
    ));
}

#[test]
fn knows_a_quotient_of_any_other_literal_divisor_within_its_digits() {
    proves(&program_of(
        "Number where it >= 0 && it <= 100",
        "n / 3",
        "it >= 0 && it <= 34",
    ));
    proves(&program_of("Number where it > 0", "n / 3", "it >= 0"));
}

#[test]
fn shows_values_that_a_quotient_leads_to_as_division_gives_it() {
    let even = "floor(n) == n && floor(n / 2) * 2 == n ? n : 1";
    breaks_where_shown(&program(even, "it < 7"));
}

/// Z3 first finds 1 or 2, at which `1 / n * n` is 1: what division gives
/// there is told, and a divisor that rounds, as 3, is found.
#[test]
fn looks_again_for_values_when_division_is_exact_at_those_found_first() {
    let positive = "Number where is_integer(it) && it >= 1";
    breaks_where_shown(&program_of(positive, "1 / n * n", "it >= 1"));
}

/// `n / (n + 1)` is below 1, and rounds to 1 once n is 2e34 or more.
#[test]
fn shows_a_whole_number_so_large_that_a_quotient_of_it_rounds_to_1() {
    let natural = "Number where is_integer(it) && it >= 0";
    breaks_where_shown(&program_of(natural, "n / (n + 1)", "it < 1"));
}

/// `mod(n, n)` is 0, so `mod(100, 0)` fails for every n.
#[test]
fn shows_no_values_a_remainder_of_a_divisor_not_a_literal_only_seems_to_reach() {
    shows_only_broken(
        "mod(mod(floor(100), mod(n, n)), min(n, floor(1)))",
        "!(is_integer(it))",
    );
}

/// At 100 the condition holds and the division by `mod(65535, 3)`, 0,
/// fails: an unknown condition let 100 seem to reach the else.
#[test]
fn compares_values_of_more_cases_than_are_compared_case_by_case() {
    shows_only_broken(
        "((clamp(n, 1, 100) + (2 == n ? n : n)) != ((n * n) < floor(0.5) ? abs(n) : ceil(n)) ? (mod(1, n) / mod(65535, 3)) : (floor(n) / n))",
        "mod(it, 2) == 0",
    );
}

#[test]
fn shows_values_under_which_a_quotient_breaks_the_check() {
    assert_eq!(verdicts(&program("n / 2", "it > 0")), unproven_at("0"));
}

#[test]
fn proves_the_parity_of_products_of_whole_numbers() {
    for (body, predicate) in [
        ("n * n - n", "mod(it, 2) == 0"),
        (
            "(2 * n + 1) * (2 * n + 3)",
            "is_integer(it) && mod(it, 2) == 1",
        ),
        ("mod(n * n * 3 + 1, 3)", "it == 1"),
    ] {
        proves(&program_of(WHOLE, body, predicate));
    }
}

#[test]
fn proves_no_more_of_whole_numbers_than_holds_of_them() {
    for (body, predicate) in [
        ("n * n", "mod(it, 2) == 0"),
        ("mod(n, -3)", "it >= 0"),
        ("n / 2", "is_integer(it)"),
    ] {
        let src = program_of(WHOLE, body, predicate);
        assert_ne!(verdicts(&src), [Verdict::Proven], "{src}");
    }
}

#[test]
fn refutes_what_no_value_of_the_parameters_it_reads_satisfies() {
    let with = |rest: &str| {
        verdicts(&format!(
            "type Even = Number where is_integer(it) && mod(it, 2) == 0\n\
             f(a: Even{rest}): Even = a + 1\n"
        ))
    };
    assert_eq!(with(""), [Verdict::Refuted]);
    assert_eq!(with(", b: Even"), [Verdict::Refuted]);
    let third = ", b: Even, c: Number where mod(it, 3) == 1";
    assert_eq!(with(third), [Verdict::Refuted]);
    // No way reaches it: a parameter no value satisfies.
    let none = ", b: Number where it > 0 && it < 0";
    assert_eq!(with(none), [Verdict::Proven]);
}
