//! What a position sees: local bindings and the call it sits in.

use crate::build::*;
use lask_syntax::ast::*;
use lask_syntax::number::Number;
use lask_syntax::parser::{parse_expr, parse_module};
use lask_syntax::scope::{Place, child_exprs, enclosing_call, locals_at, param_defaults};
use lask_syntax::span::Pos;

fn parsed(lines: &[&str]) -> Module {
    parse_module("test.lask", &lines.join("\n")).unwrap()
}

fn at(line: u32, column: u32) -> Place<'static> {
    Place {
        file: "test.lask",
        pos: Pos::new(line, column),
    }
}

/// The children of an expression, without their spans.
fn children(src: &str) -> Vec<ExprKind> {
    let e = parse_expr("test.lask", src).unwrap();
    let children = child_exprs(&e).into_iter();
    children
        .map(|c| (*c.without_spans().kind).clone())
        .collect()
}

fn names(names: Vec<lask_syntax::token::Name>) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn locals(line: u32, column: u32) -> Vec<String> {
    let scoped = parsed(&[
        "f(a, --k = 1) = do {",
        "  b = a",
        "  g = \\(c) -> c",
        "  for (x: [b]) { x }",
        "  try { b } catch (e) { e }",
        "}",
        "y = 1",
        "h(a) = \\(a) -> a",
    ]);
    names(locals_at(&scoped, at(line, column)))
}

/// The callee of the call a position is in.
fn call_at(line: u32, column: u32) -> Option<String> {
    let calls = parsed(&["x = tf.init(a, g(b))", "y = f(g(1)(2))"]);
    enclosing_call(&calls, at(line, column)).map(|c| c.callee.join("."))
}

// localsAt

#[test]
fn sees_the_parameters_of_the_function_and_not_a_binding_in_its_own_right() {
    assert_eq!(locals(2, 7), vec!["a", "k"]);
}

#[test]
fn lists_the_innermost_bindings_first_lambda_parameters_then_do_bindings() {
    assert_eq!(locals(3, 15), vec!["c", "b", "a", "k"]);
}

#[test]
fn sees_a_do_binding_only_in_the_statements_after_it() {
    assert_eq!(locals(4, 12), vec!["b", "g", "a", "k"]);
    assert_eq!(locals(5, 9), vec!["b", "g", "a", "k"]);
}

#[test]
fn sees_a_for_variable_in_the_loops_block_and_not_in_what_it_iterates_over() {
    assert_eq!(locals(4, 18), vec!["x", "b", "g", "a", "k"]);
}

#[test]
fn sees_a_catch_variable_in_its_handler() {
    assert_eq!(locals(5, 25), vec!["e", "b", "g", "a", "k"]);
}

#[test]
fn lists_a_shadowed_name_once() {
    assert_eq!(locals(8, 16), vec!["a"]);
}

#[test]
fn sees_nothing_outside_a_function() {
    assert!(locals(7, 5).is_empty());
}

#[test]
fn sees_nothing_in_another_file_and_matches_a_path_however_it_is_spelt() {
    let m = parsed(&["f(a) = a"]);
    let in_file = |file| names(locals_at(&m, Place { file, ..at(1, 8) }));
    assert!(in_file("other.lask").is_empty());
    assert_eq!(in_file("./test.lask"), ["a"]);
}

#[test]
fn takes_the_end_of_a_span_as_outside_it() {
    let m = parsed(&["f(a) = a"]);
    assert_eq!(names(locals_at(&m, at(1, 8))), ["a"]);
    assert!(locals_at(&m, at(1, 9)).is_empty());
}

// enclosingCall

#[test]
fn names_the_callee_dotted_of_the_call_whose_arguments_the_position_is_in() {
    assert_eq!(call_at(1, 13).as_deref(), Some("tf.init"));
    assert_eq!(call_at(1, 15).as_deref(), Some("tf.init"));
}

#[test]
fn names_the_innermost_call() {
    assert_eq!(call_at(1, 18).as_deref(), Some("g"));
}

#[test]
fn names_no_call_in_its_callee() {
    assert_eq!(call_at(1, 8), None);
    assert_eq!(call_at(1, 1), None);
}

#[test]
fn skips_a_call_whose_callee_is_no_dotted_name() {
    assert_eq!(call_at(2, 12).as_deref(), Some("f"));
}

// enclosingCallArgs

#[test]
fn gives_the_keyword_arguments_the_call_already_binds_but_the_one_the() {
    let m = parsed(&["x = f(a = 1, 2, b = 3)"]);
    let keywords = |column| names(enclosing_call(&m, at(1, column)).unwrap().keywords);
    assert_eq!(keywords(15), ["a", "b"]);
    assert_eq!(keywords(11), ["b"]);
}

// childExprs

#[test]
fn gives_a_call_its_callee_and_arguments() {
    assert_eq!(
        children("f(1, k = 2)"),
        vec![
            ExprKind::Var("f".into()),
            ExprKind::Number(Number::new(1, 0)),
            ExprKind::Number(Number::new(2, 0))
        ]
    );
}

#[test]
fn gives_the_expressions_of_the_blocks_of_if_do_and_try() {
    assert_eq!(
        children("if (c) { a } else { b }"),
        vec![
            ExprKind::Var("c".into()),
            ExprKind::Var("a".into()),
            ExprKind::Var("b".into())
        ]
    );
    assert_eq!(
        children("do { a = 1; a }"),
        vec![
            ExprKind::Number(Number::new(1, 0)),
            ExprKind::Var("a".into())
        ]
    );
    assert_eq!(
        children("try { a } catch (e) { b } finally { c }"),
        vec![
            ExprKind::Var("a".into()),
            ExprKind::Var("b".into()),
            ExprKind::Var("c".into())
        ]
    );
}

#[test]
fn gives_the_holes_of_a_string_and_the_environment_and_holes_of_a_command() {
    assert_eq!(
        children("\"x#{a}y#{b}\""),
        vec![ExprKind::Var("a".into()), ExprKind::Var("b".into())]
    );
    assert_eq!(
        children("$[#local] echo #{a}"),
        vec![environment("local", None, None), ExprKind::Var("a".into())]
    );
}

#[test]
fn gives_the_arguments_and_run_options_of_an_environment_expression() {
    assert_eq!(
        children("#img(1){user: u}"),
        vec![
            ExprKind::Number(Number::new(1, 0)),
            ExprKind::Var("u".into())
        ]
    );
}

#[test]
fn gives_a_case_its_scrutinee_and_its_value_heads_and_bodies_and_no_type() {
    assert_eq!(
        children("case (s) { 1 -> a; Null -> b; else -> c }"),
        vec![
            ExprKind::Var("s".into()),
            ExprKind::Number(Number::new(1, 0)),
            ExprKind::Var("a".into()),
            ExprKind::Var("b".into()),
            ExprKind::Var("c".into())
        ]
    );
}

#[test]
fn gives_a_lambda_its_parameter_defaults_then_its_body() {
    assert_eq!(
        children("\\(x, --k = d) -> x"),
        vec![ExprKind::Var("d".into()), ExprKind::Var("x".into())]
    );
}

#[test]
fn gives_a_leaf_nothing() {
    assert!(children("x").is_empty());
}

// paramDefaults

#[test]
fn gives_the_defaults_of_the_keyword_parameters() {
    let m = parsed(&["f(a, --k = 1, --r) = a"]).without_spans();
    let [
        Decl {
            kind: DeclKind::Function(f),
            ..
        },
    ] = &m.decls[..]
    else {
        panic!("{m:?}");
    };
    assert_eq!(param_defaults(&f.params).collect::<Vec<_>>(), [&num(1)]);
}
