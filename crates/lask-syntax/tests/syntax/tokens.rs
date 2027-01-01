//! How tokens are spelled, and where the parser says an error is.

use crate::build::*;
use lask_syntax::lexer::lex;
use lask_syntax::parser::parse_module;
use lask_syntax::token::{Keyword, Op, Token, without_spans};
use lask_testing::{assert_contains, assert_lacks};

/// The line, the column and the message of the first error of a module.
fn error_at(src: &str) -> (u32, u32, String) {
    let errors = parse_module("t.lask", src).unwrap_err();
    let at = errors[0].span.start().unwrap();
    (at.line, at.column, errors[0].message.clone())
}

fn place(src: &str) -> (u32, u32) {
    let (line, column, _) = error_at(src);
    (line, column)
}

/// Each token that has one spelling, and some that have a name or value.
fn fixed() -> Vec<Token> {
    use Token::{Amp, Arrow, Assign, Backslash, BangBang, Bool, Colon, Comma, DashDash, Dot};
    use Token::{Ellipsis, Kw, LBrace, LBracket, LParen, Null, Pipe, Question};
    use Token::{RBrace, RBracket, RParen, Semi};
    let mut all: Vec<Token> = Op::ALL.iter().map(|&o| Token::Op(o)).collect();
    all.extend(Keyword::ALL.iter().map(|&k| Kw(k)));
    all.extend([
        LParen, RParen, LBracket, RBracket, LBrace, RBrace, Comma, Colon, Semi, Dot, Arrow, Assign,
        Backslash, DashDash, BangBang, Ellipsis, Pipe, Amp, Question, Null,
    ]);
    all.extend([Bool(true), Bool(false), lower("go_2"), upper("Pair")]);
    all.extend([env_head("alpine:3.12"), raw_string("a b")]);
    all.extend([number("1.5"), number("42"), number("0.001")]);
    all
}

// where an error is

#[test]
fn an_error_at_the_first_token_is_at_its_start() {
    assert_eq!(place(") = 1"), (1, 1));
}

#[test]
fn an_error_in_an_empty_bracket_is_at_the_token_found() {
    assert_eq!(place("x = f(,)"), (1, 7));
    assert_eq!(place("x = [1"), (1, 7));
}

#[test]
fn an_error_after_tokens_that_were_read_is_at_the_one_that_was_not() {
    assert_eq!(place("type T = Array<String = 1"), (1, 23));
}

#[test]
fn a_token_is_reported_at_its_start_on_its_line() {
    assert_eq!(place("ab = cd\n  ]"), (2, 3));
    assert_eq!(place("ab = cd ]"), (1, 9));
}

#[test]
fn the_end_of_the_input_is_reported_at_the_end_of_the_last_token() {
    assert_eq!(place("x = f(a,\n  ef"), (2, 5));
}

#[test]
fn an_error_in_an_empty_hole_is_at_what_follows_the_string() {
    assert_eq!(place("x = \"#{}\" + 1").0, 1);
}

#[test]
fn a_later_error_is_found_from_where_parsing_went_on() {
    assert_eq!(place("a = 1\nb = 2\nc = ]"), (3, 5));
}

#[test]
fn gives_a_syntax_error_the_position_of_the_token_it_is_at() {
    assert_eq!(place("x = )"), (1, 5));
    assert_eq!(place("x = 1\ny = ]"), (2, 5));
}

#[test]
fn gives_a_syntax_error_at_the_end_of_the_input_the_end_of_the_last_token() {
    assert_eq!(place("x ="), (1, 4));
}

// how a token is written

#[test]
fn spells_a_token_so_that_it_lexes_back_to_itself() {
    for token in fixed() {
        let read = lex("t.lask", &token.render()).unwrap();
        assert_eq!(without_spans(&read), [token]);
    }
}

#[test]
fn names_a_token_in_a_syntax_error_by_its_spelling() {
    assert_contains!(error_at("x = )").2, "unexpected )");
}

#[test]
fn names_a_number_in_a_syntax_error_as_a_literal_writes_it() {
    let message = error_at("42\n").2;
    assert_contains!(message, "unexpected 42");
    assert_lacks!(message, "42.0");
}
