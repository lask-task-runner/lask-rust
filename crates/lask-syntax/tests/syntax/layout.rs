//! The newline rules over tokens written out by hand. `lexer` checks the
//! same rules through the lexer.

use crate::build::*;
use lask_syntax::layout::layout;
use lask_syntax::token::{Keyword, Op, Token, without_spans};
use lask_testing::random::{Gen, check};

const NL: Token = Token::Newline;

fn lay(tokens: Vec<Token>) -> Vec<Token> {
    without_spans(&layout(tokens.into_iter().map(spanned).collect()))
}

fn a() -> Token {
    lower("a")
}

fn b() -> Token {
    lower("b")
}

fn w() -> Token {
    lower("where")
}

fn it() -> Token {
    lower("it")
}

/// The newline between the two lines is kept.
#[track_caller]
fn kept(xs: Vec<Token>, ys: Vec<Token>) {
    let src = [xs, vec![NL], ys].concat();
    assert_eq!(lay(src.clone()), src);
}

/// The newline between the two lines is dropped: they are one.
#[track_caller]
fn dropped(xs: Vec<Token>, ys: Vec<Token>) {
    let src = [xs.clone(), vec![NL], ys.clone()].concat();
    assert_eq!(lay(src), [xs, ys].concat());
}

/// Tokens that layout treats in every way it can: openers, closers, the
/// tokens that continue a line, and others.
fn tokens(g: &mut Gen) -> Vec<Token> {
    use Keyword::*;
    use Token::Newline as Nl;
    use Token::{Arrow, Assign, Colon, Comma, Kw, Question, Semi};
    use Token::{LBrace, LBracket, LParen, RBrace, RBracket, RParen};
    let mut all = vec![Nl, Nl, Nl, a(), b(), upper("T"), number("1")];
    all.extend([Assign, Comma, Colon, Question, Arrow, Semi]);
    all.extend([LParen, RParen, LBracket, RBracket, LBrace, RBrace]);
    all.extend([Do, Try, Finally, Else, Catch, Case, If].map(Kw));
    all.extend(Op::ALL.iter().map(|&o| Token::Op(o)));
    g.list(|g| g.pick(&all).clone())
}

// Layout: terminating newlines

#[test]
fn keeps_a_newline_between_two_statements() {
    kept(vec![a()], vec![b()]);
}

#[test]
fn collapses_a_run_of_newlines_into_one() {
    assert_eq!(lay(vec![a(), NL, NL, NL, b()]), vec![a(), NL, b()]);
}

#[test]
fn drops_the_newlines_at_the_start_and_end_of_the_input() {
    assert_eq!(lay(vec![NL, NL, a(), NL, NL]), vec![a()]);
}

#[test]
fn keeps_a_newline_before_a_or_which_start_a_new_statement() {
    kept(vec![a()], vec![Token::LParen, b(), Token::RParen]);
    kept(vec![a()], vec![Token::LBracket, b(), Token::RBracket]);
}

#[test]
fn keeps_a_newline_before_a_unary_which_is_no_binary_operator() {
    kept(vec![a()], vec![Token::Op(Op::Not), b()]);
}

// Layout: continuation (spec 6.5)

#[test]
fn drops_a_newline_after_and_every_operator() {
    use Token::{Arrow, Assign, Colon, Comma, Question};
    for t in [Assign, Comma, Colon, Question, Arrow] {
        dropped(vec![a(), t], vec![b()]);
    }
    for &o in Op::ALL {
        dropped(vec![a(), Token::Op(o)], vec![b()]);
    }
}

#[test]
fn drops_a_newline_before_a_binary_operator_else_catch_and_finally() {
    for &o in Op::ALL.iter().filter(|&&o| o != Op::Not) {
        dropped(vec![a()], vec![Token::Op(o), b()]);
    }
    let words = [Keyword::Else, Keyword::Catch, Keyword::Finally].map(Token::Kw);
    for t in [Token::Question, Token::Colon].into_iter().chain(words) {
        dropped(vec![a()], vec![t, b()]);
    }
}

#[test]
fn drops_a_newline_after_after_a_blocks_and_before_a() {
    dropped(vec![a(), Token::Semi], vec![b()]);
    dropped(
        vec![Token::Kw(Keyword::Do), Token::LBrace],
        vec![a(), Token::RBrace],
    );
    dropped(
        vec![Token::Kw(Keyword::Do), Token::LBrace, a()],
        vec![Token::RBrace],
    );
}

// Layout: brackets

#[test]
fn drops_the_newlines_inside_and() {
    assert_eq!(
        lay(vec![Token::LParen, a(), NL, b(), Token::RParen, NL, a()]),
        vec![Token::LParen, a(), b(), Token::RParen, NL, a()]
    );
    assert_eq!(
        lay(vec![
            Token::LBracket,
            a(),
            NL,
            b(),
            Token::RBracket,
            NL,
            a()
        ]),
        vec![Token::LBracket, a(), b(), Token::RBracket, NL, a()]
    );
}

#[test]
fn drops_the_newlines_inside_the_braces_of_an_object() {
    assert_eq!(
        lay(vec![
            a(),
            Token::Assign,
            Token::LBrace,
            a(),
            NL,
            b(),
            Token::RBrace,
            NL,
            b()
        ]),
        vec![
            a(),
            Token::Assign,
            Token::LBrace,
            a(),
            b(),
            Token::RBrace,
            NL,
            b()
        ]
    );
}

#[test]
fn keeps_the_newlines_inside_a_block_whose_follows_do_try_finally_else() {
    use Keyword::{Case, Do, Else, Finally, If, Try};
    let condition = vec![Token::Kw(If), Token::LParen, a(), Token::RParen];
    let words = [Do, Try, Finally, Else, Case].map(|k| vec![Token::Kw(k)]);
    for opener in words.into_iter().chain([condition]) {
        let src = [opener, vec![Token::LBrace, a(), NL, b(), Token::RBrace]].concat();
        assert_eq!(lay(src.clone()), src);
    }
}

#[test]
fn keeps_the_newlines_of_a_block_inside_parentheses() {
    assert_eq!(
        lay(vec![
            Token::LParen,
            Token::Kw(Keyword::Do),
            Token::LBrace,
            a(),
            NL,
            b(),
            Token::RBrace,
            Token::RParen
        ]),
        vec![
            Token::LParen,
            Token::Kw(Keyword::Do),
            Token::LBrace,
            a(),
            NL,
            b(),
            Token::RBrace,
            Token::RParen
        ]
    );
}

#[test]
fn drops_the_newlines_in_parentheses_inside_a_block() {
    assert_eq!(
        lay(vec![
            Token::Kw(Keyword::Do),
            Token::LBrace,
            Token::LParen,
            a(),
            NL,
            b(),
            Token::RParen,
            NL,
            a(),
            Token::RBrace
        ]),
        vec![
            Token::Kw(Keyword::Do),
            Token::LBrace,
            Token::LParen,
            a(),
            b(),
            Token::RParen,
            NL,
            a(),
            Token::RBrace
        ]
    );
}

// Layout: closing angles

#[test]
fn keeps_a_newline_after_a_or_that_closes_a_type_argument_list() {
    kept(
        vec![
            a(),
            Token::Colon,
            upper("Array"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::Gt),
        ],
        vec![b()],
    );
    kept(
        vec![
            a(),
            Token::Colon,
            upper("Array"),
            Token::Op(Op::Lt),
            upper("Array"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::CompR),
        ],
        vec![b()],
    );
    kept(
        vec![upper("Record"), Token::Op(Op::Lt), Token::Op(Op::Gt)],
        vec![b()],
    );
}

#[test]
fn drops_a_newline_after_a_that_compares() {
    dropped(vec![a(), Token::Op(Op::Gt)], vec![b()]);
}

#[test]
fn drops_a_newline_after_whose_half_continues_the_line() {
    dropped(
        vec![a(), Token::Colon, upper("T"), Token::Op(Op::Ge)],
        vec![b()],
    );
}

// Layout: the where of a refinement (spec 4.7)

#[test]
fn drops_a_newline_before_a_where_that_follows_a_type() {
    dropped(
        vec![upper("Number")],
        vec![w(), it(), Token::Op(Op::Gt), number("0")],
    );
    dropped(
        vec![
            upper("Array"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::Gt),
        ],
        vec![w(), it(), Token::Op(Op::Gt), number("0")],
    );
    dropped(
        vec![upper("Number")],
        vec![w(), Token::LParen, it(), Token::RParen],
    );
}

#[test]
fn drops_a_newline_after_a_where_that_follows_a_type() {
    dropped(
        vec![upper("Number"), w()],
        vec![it(), Token::Op(Op::Gt), number("0")],
    );
    dropped(
        vec![
            upper("Array"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::Gt),
            w(),
        ],
        vec![it()],
    );
}

#[test]
fn keeps_a_newline_before_a_value_named_where() {
    kept(vec![upper("Number")], vec![w(), Token::Assign, number("1")]);
    kept(
        vec![upper("Number")],
        vec![w(), Token::Colon, upper("Number")],
    );
    kept(vec![a()], vec![w(), Token::LParen, b(), Token::RParen]);
}

#[test]
fn keeps_a_newline_after_where_read_as_a_name() {
    kept(vec![a(), Token::Assign, w()], vec![b()]);
    kept(vec![a(), Token::Op(Op::Gt), w()], vec![b()]);
}

#[test]
fn drops_a_newline_before_the_where_of_an_assumed_refinement() {
    dropped(
        vec![upper("Number")],
        vec![w(), Token::BangBang, it(), Token::Op(Op::Gt), number("0")],
    );
    dropped(
        vec![
            upper("Array"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::Gt),
        ],
        vec![w(), Token::BangBang, it()],
    );
}

#[test]
fn drops_a_newline_after_the_where_of_an_assumed_refinement() {
    dropped(
        vec![upper("Number"), w(), Token::BangBang],
        vec![it(), Token::Op(Op::Gt), number("0")],
    );
    dropped(
        vec![
            upper("Array"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::Gt),
            w(),
            Token::BangBang,
        ],
        vec![it()],
    );
}

#[test]
fn drops_a_newline_between_where_and_its() {
    dropped(vec![upper("Number"), w()], vec![Token::BangBang, it()]);
}

#[test]
fn keeps_a_newline_before_a_secret_value_named_where() {
    kept(
        vec![upper("Number")],
        vec![w(), Token::BangBang, Token::Assign, number("1")],
    );
    kept(
        vec![upper("Number")],
        vec![w(), Token::BangBang, Token::Colon, upper("Number")],
    );
}

#[test]
fn keeps_a_newline_after_a_that_does_not_follow_a_refinements_where() {
    kept(vec![a(), Token::BangBang], vec![b()]);
}

// Layout: any token list

#[test]
fn keeps_every_token_but_newlines_in_order() {
    let without = |ts: Vec<Token>| -> Vec<Token> { ts.into_iter().filter(|t| *t != NL).collect() };
    check(|g| {
        let ts = tokens(g);
        assert_eq!(without(lay(ts.clone())), without(ts));
    });
}

#[test]
fn leaves_no_newline_at_either_end_and_none_next_to_another() {
    check(|g| {
        let out = lay(tokens(g));
        assert_ne!(out.first(), Some(&NL));
        assert_ne!(out.last(), Some(&NL));
        assert!(!out.windows(2).any(|w| w[0] == NL && w[1] == NL), "{out:?}");
    });
}

#[test]
fn changes_nothing_the_second_time() {
    check(|g| {
        let once = lay(tokens(g));
        assert_eq!(lay(once.clone()), once);
    });
}
