//! What the diagnostics of refinements say (spec 4.7): the alias that a
//! value is not, with its article, the element of a variadic parameter,
//! and a function declared in a block by its name.

use lask_compile::reach::Reader;
use lask_compile::refine::check_arguments;
use lask_eval::eval::indefinite_article;
use lask_eval::value::Value;
use lask_syntax::code::ErrorCode::*;
use lask_syntax::number::Number;
use lask_testing::{assert_contains, assert_lacks};

use crate::common::{Mock, evaluate};
use crate::{compiled, errors_of};

#[track_caller]
fn articles(article: &str, names: &[&str]) {
    for name in names {
        assert_eq!(indefinite_article(name), article, "{name}");
    }
}

#[test]
fn an_before_a_vowel_letter() {
    articles(
        "an",
        &["Email", "Address", "Item", "Order", "Update", "Unknown"],
    );
    articles("a", &["Port", "Replicas", "Name"]);
}

#[test]
fn a_before_a_u_read_as_you_and_before_one_and_eu() {
    let names = [
        "Unit",
        "User",
        "Uuid",
        "Url",
        "Usage",
        "OneShot",
        "EuroPrice",
    ];
    articles("a", &names);
}

#[test]
fn a_single_capital_is_read_by_its_name() {
    articles("an", &["R", "S", "F", "X", "A"]);
    articles("a", &["B", "U", "Y"]);
}

#[test]
fn an_acronym_is_read_by_the_name_of_its_first_letter() {
    articles("an", &["SSHKey", "HTTPPort", "IPv4", "R2"]);
    articles("a", &["URL", "UUID", "JSON"]);
}

#[track_caller]
fn messages(source: &str, expected: &[&str]) {
    let errors = errors_of(source);
    let messages: Vec<&str> = errors.iter().map(|d| &*d.message).collect();
    assert_eq!(messages, expected);
}

#[test]
fn names_an_alias_with_the_article_its_name_takes() {
    messages(
        "type R = Number where it > 0\nx: R = 0\ntype URL = String where length(it) > 0\nu: URL = \"\"\n",
        &[
            "the value of 'x' is 0, which is not an R (it does not satisfy 'it > 0')",
            "the value of 'u' is \"\", which is not a URL (it does not satisfy 'length(it) > 0')",
        ],
    );
}

#[test]
fn names_an_alias_with_its_article_in_an_advisory() {
    let compiled = compiled("type R = Number where!! it > 0\nx: R = 0\n");
    let advisories = compiled.unwrap_or_else(|e| panic!("{e:?}")).core.advisories;
    let messages: Vec<&str> = advisories.iter().map(|a| &*a.message).collect();
    assert_eq!(
        messages,
        ["the value of 'x' is 0, which is not an R (it does not satisfy 'it > 0')"]
    );
}

#[test]
fn names_the_element_of_a_variadic_parameter_that_a_constant_breaks() {
    let source = "type P = Number where it > 0\nf(...ps: Array<P>): Number = size(ps)\ng(): Number = f(1, 0)\n";
    messages(
        source,
        &["parameter 'ps' of f at [1] is 0, which is not a P (it does not satisfy 'it > 0')"],
    );
    assert_eq!(errors_of(source)[0].code, TypeRefinement);
}

#[test]
fn names_the_element_of_a_variadic_parameter_not_proven() {
    let source = "type P = Number where it > 0\nf(...ps: Array<P>): Number = size(ps)\nh(n: Number): Number = f(n)\nk(n: P): Number = f(n, 1)\n";
    messages(
        source,
        &["parameter 'ps' of f at [0] is not proven to satisfy 'it > 0': it does not when n is 0"],
    );
    assert_eq!(errors_of(source)[0].code, TypeRefinementUnproven);
}

#[test]
fn names_only_the_predicates_that_a_refutation_breaks() {
    let errors = errors_of(
        "type Nat = Number where is_integer(it) && it >= 0\ntype V = Record<major: Nat, minor: Nat>\nbump(v: V): V where it.major > v.major = { major: v.major, minor: 0 }\n",
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, TypeRefinement);
    let expected = "the result of bump can never satisfy 'it.major > v.major': the check at run time fails on every way it is reached, as when v.major is ";
    assert!(
        errors[0].message.starts_with(expected),
        "{}",
        errors[0].message
    );
}

#[test]
fn names_every_predicate_of_a_refutation_that_breaks_none_alone() {
    let errors =
        errors_of("type A = Number where it > 0\ntype B = A where it < 0\nf(n: Number): B = n\n");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, TypeRefinement);
    assert_contains!(errors[0].message, "'it > 0' and 'it < 0'");
}

#[test]
fn shows_values_that_break_a_check_only_below_the_least_magnitude() {
    messages(
        "type W = Record<start: Number, end: Number> where it.start < it.end\nshift(w: W, d: Number): W = { start: w.start + d, end: w.end + d }\n",
        &[
            "the result of shift is not proven to satisfy 'it.start < it.end': it does not when d is -7e-324 and w.end is 8e-324 and w.start is 5e-324",
        ],
    );
}

#[test]
fn names_a_function_declared_in_a_block_by_its_name() {
    messages(
        "f(n: Number): Number = do {\n  g(x: Number): Number where it > 0 = x\n  g(n)\n}\n",
        &["the result of g is not proven to satisfy 'it > 0': it does not when x is 0"],
    );
}

#[test]
fn names_the_parameter_of_a_function_declared_in_a_block_by_its_name() {
    messages(
        "f(n: Number): Number = do {\n  g(x: Number, --y: Number where it > 1 = 0): Number = x\n  g(n)\n}\n",
        &["the default of parameter 'y' of g is 0, which does not satisfy 'it > 1'"],
    );
}

#[test]
fn names_the_parameter_of_a_function_declared_in_a_block_by_its_name_when_it_runs() {
    let source = "f(): Number = do {\n  g(x: Number where!! it > 0): Number = x\n  g(0)\n}\n";
    let failed = evaluate(&Mock::simple(), source, "f").unwrap_err();
    assert_eq!(failed.code, Some(RuntimeRefinement));
    assert_contains!(failed.error, "parameter 'x' of g is 0");
}

#[test]
fn reports_a_crossing_inside_a_default_once_where_the_function_is_declared() {
    let source = "type Pos = Number where it > 0\nneed(n: Pos): Number = n\nf(n: Number, --e: Number = need(n)): Number = e\ng(): Number = f(0)\n";
    messages(
        source,
        &["parameter 'n' of need is not proven to satisfy 'it > 0': it does not when n is 0"],
    );
    assert_eq!(errors_of(source)[0].code, TypeRefinementUnproven);
}

/// The value of a secret argument is in no message (spec 6.10).
#[test]
fn does_not_show_the_value_of_a_secret_argument() {
    let source = "f(k!!: String where length(it) > 3, n: Number where it > 0): Number = n\n";
    let core = compiled(source).unwrap_or_else(|e| panic!("{e:?}")).core;
    let decl = &core.decls[&("main.lask".into(), "f".into())];
    let given = [
        ("k".into(), "abc".into()),
        ("n".into(), Value::from(Number::from(0i64))),
    ];
    let messages = check_arguments(&Reader::new(&core), decl, &given);
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[0],
        "the argument 'k' does not satisfy 'length(it) > 3'"
    );
    assert_lacks!(messages[0], "abc");
    assert_contains!(messages[1], "the argument 'n' is 0");
}
