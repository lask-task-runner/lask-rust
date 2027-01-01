//! The lexer, and the newline rules through it.

use crate::build::*;
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::lexer::{lex, lex_layout};
use lask_syntax::span::Span;
use lask_syntax::token::{CmdStream, Keyword, Op, Token, without_spans};

/// The tokens of a source, newlines included, without spans.
fn lexed(src: &str) -> Result<Vec<Token>, Diagnostic> {
    lex("test.lask", src).map(|ts| without_spans(&ts))
}

/// The same after the newline rules.
fn laid(src: &str) -> Result<Vec<Token>, Diagnostic> {
    lex_layout("test.lask", src).map(|ts| without_spans(&ts))
}

// basic tokens

#[test]
fn lexes_a_simple_declaration() {
    assert_eq!(
        lexed("a = 1"),
        Ok(vec![lower("a"), Token::Assign, number("1")])
    );
}

#[test]
fn lexes_numbers_with_fraction() {
    assert_eq!(lexed("1.5"), Ok(vec![number("1.5")]));
}

#[test]
fn does_not_take_an_accessor_dot_into_a_number() {
    assert_eq!(
        lexed("1.foo"),
        Ok(vec![number("1"), Token::Dot, lower("foo")])
    );
}

#[test]
fn counts_a_column_in_characters_a_tab_or_a_wide_character_being_one() {
    let tokens = lex("test.lask", "'字\t😀' x").unwrap();
    let spans: Vec<Span> = tokens.into_iter().map(|t| t.span).collect();
    let at = |from, to| Span::new("test.lask", 1, from, 1, to);
    assert_eq!(spans, vec![at(1, 6), at(7, 8)]);
}

#[test]
fn refuses_a_number_literal_beyond_the_range_of_number() {
    assert!(lexed(&"9".repeat(309)).is_err());
    let largest = "9".repeat(308);
    assert_eq!(lexed(&largest), Ok(vec![number(&largest)]));
}

#[test]
fn reports_a_literal_beyond_the_range_where_it_starts() {
    let src = format!("x = {}", "1".repeat(400));
    let err = lex("test.lask", &src).unwrap_err();
    assert_eq!(err.span, Span::new("test.lask", 1, 5, 1, 5));
}

#[test]
fn reads_a_literal_too_small_to_tell_from_zero_as_0() {
    assert_eq!(
        lexed(&format!("0.{}1", "0".repeat(400))),
        Ok(vec![number("0")])
    );
}

#[test]
fn has_no_signed_numbers_leading_minus_is_an_operator() {
    assert_eq!(lexed("-1"), Ok(vec![Token::Op(Op::Sub), number("1")]));
}

#[test]
fn lexes_identifiers_with_underscores_and_digits() {
    assert_eq!(lexed("show_version2"), Ok(vec![lower("show_version2")]));
}

#[test]
fn distinguishes_upper_identifiers() {
    assert_eq!(lexed("Number x"), Ok(vec![upper("Number"), lower("x")]));
}

#[test]
fn lexes_keywords_not_identifiers() {
    assert_eq!(
        lexed(
            "if else case do type import export internal from as async await for return try catch finally"
        ),
        Ok([
            Keyword::If,
            Keyword::Else,
            Keyword::Case,
            Keyword::Do,
            Keyword::Type,
            Keyword::Import,
            Keyword::Export,
            Keyword::Internal,
            Keyword::From,
            Keyword::As,
            Keyword::Async,
            Keyword::Await,
            Keyword::For,
            Keyword::Return,
            Keyword::Try,
            Keyword::Catch,
            Keyword::Finally
        ]
        .map(Token::Kw)
        .to_vec())
    );
}

#[test]
fn keywords_are_matched_whole_word_only() {
    assert_eq!(
        lexed("iffy forx exported internals"),
        Ok(vec![
            lower("iffy"),
            lower("forx"),
            lower("exported"),
            lower("internals")
        ])
    );
}

#[test]
fn does_not_lex_case_inside_a_longer_identifier() {
    assert_eq!(
        lexed("cases lower_case"),
        Ok(vec![lower("cases"), lower("lower_case")])
    );
}

#[test]
fn lexes_literal_keywords() {
    assert_eq!(
        lexed("true false null"),
        Ok(vec![Token::Bool(true), Token::Bool(false), Token::Null])
    );
}

// comments

#[test]
fn skips_line_comments_up_to_the_newline() {
    assert_eq!(
        laid("a = 1 // comment\nb = 2"),
        Ok(vec![
            lower("a"),
            Token::Assign,
            number("1"),
            Token::Newline,
            lower("b"),
            Token::Assign,
            number("2")
        ])
    );
}

#[test]
fn skips_nested_block_comments() {
    assert_eq!(
        lexed("a /* x /* y */ z */ b"),
        Ok(vec![lower("a"), lower("b")])
    );
}

#[test]
fn fails_on_unterminated_block_comments() {
    assert!(lexed("/* /* */").is_err());
}

// operators and punctuation

#[test]
fn lexes_all_binary_operators() {
    assert_eq!(
        lexed("* / + - == != < <= > >= && || |> <| >> <<"),
        Ok([
            Op::Mul,
            Op::Div,
            Op::Add,
            Op::Sub,
            Op::Eq,
            Op::Ne,
            Op::Lt,
            Op::Le,
            Op::Gt,
            Op::Ge,
            Op::And,
            Op::Or,
            Op::PipeR,
            Op::PipeL,
            Op::CompR,
            Op::CompL
        ]
        .map(Token::Op)
        .to_vec())
    );
}

#[test]
fn lexes_a_b_as_subtraction() {
    assert_eq!(
        lexed("a-b"),
        Ok(vec![lower("a"), Token::Op(Op::Sub), lower("b")])
    );
}

#[test]
fn lexes_as_the_keyword_parameter_marker() {
    assert_eq!(lexed("--name"), Ok(vec![Token::DashDash, lower("name")]));
}

#[test]
fn lexes_arrow_and_lambda_tokens() {
    assert_eq!(
        lexed("\\(...xs) -> xs"),
        Ok(vec![
            Token::Backslash,
            Token::LParen,
            Token::Ellipsis,
            lower("xs"),
            Token::RParen,
            Token::Arrow,
            lower("xs")
        ])
    );
}

// strings

#[test]
fn lexes_raw_strings_without_escape_processing() {
    assert_eq!(lexed("'a\\nb'"), Ok(vec![raw_string("a\\nb")]));
}

#[test]
fn allows_newlines_inside_raw_strings() {
    assert_eq!(lexed("'a\nb'"), Ok(vec![raw_string("a\nb")]));
}

#[test]
fn lexes_interpreted_strings_with_escapes() {
    assert_eq!(
        lexed("\"a\\n\\t\\\"b\\\\\""),
        Ok(vec![Token::Str(vec![chunk("a\n\t\"b\\")])])
    );
}

#[test]
fn supports_unicode_escapes() {
    assert_eq!(lexed("\"\\u{41}\""), Ok(vec![Token::Str(vec![chunk("A")])]));
}

#[test]
fn rejects_unknown_escapes() {
    assert!(lexed("\"\\q\"").is_err());
}

#[test]
fn lexes_interpolation_as_a_nested_token_stream() {
    assert_eq!(
        lexed("\"x#{a + 1}y\""),
        Ok(vec![Token::Str(vec![
            chunk("x"),
            hole(vec![lower("a"), Token::Op(Op::Add), number("1")]),
            chunk("y")
        ])])
    );
}

#[test]
fn handles_nested_braces_inside_interpolation() {
    assert_eq!(
        lexed("\"#{ {a: 1}.a }\""),
        Ok(vec![Token::Str(vec![hole(vec![
            Token::LBrace,
            lower("a"),
            Token::Colon,
            number("1"),
            Token::RBrace,
            Token::Dot,
            lower("a")
        ])])])
    );
}

#[test]
fn treats_a_lone_in_a_string_as_literal() {
    assert_eq!(lexed("\"a#b\""), Ok(vec![Token::Str(vec![chunk("a#b")])]));
}

#[test]
fn rejects_raw_newline_in_interpreted_strings() {
    assert!(lexed("\"a\nb\"").is_err());
}

// environment heads

#[test]
fn lexes_simple_environment_heads() {
    assert_eq!(lexed("#local"), Ok(vec![env_head("local")]));
}

#[test]
fn lexes_docker_image_references() {
    assert_eq!(lexed("#alpine:3.12"), Ok(vec![env_head("alpine:3.12")]));
}

#[test]
fn lexes_digest_references_with() {
    assert_eq!(
        lexed("#ubuntu@sha256:abc"),
        Ok(vec![env_head("ubuntu@sha256:abc")])
    );
}

#[test]
fn terminates_at_a_non_env_character_longest_match() {
    assert_eq!(
        lexed("[#alpine:3.12]"),
        Ok(vec![
            Token::LBracket,
            env_head("alpine:3.12"),
            Token::RBracket
        ])
    );
}

#[test]
fn rejects_a_bare() {
    assert!(lexed("# ").is_err());
}

// command expressions

#[test]
fn lexes_with_stdout_stream_by_default() {
    assert_eq!(
        lexed("$ echo hi"),
        Ok(vec![command(CmdStream::Out, None, vec![chunk("echo hi")])])
    );
}

#[test]
fn lexes_explicit_stream_selectors() {
    assert_eq!(
        lexed("$1 ls"),
        Ok(vec![command(CmdStream::Out, None, vec![chunk("ls")])])
    );
    assert_eq!(
        lexed("$2 ls"),
        Ok(vec![command(CmdStream::Err, None, vec![chunk("ls")])])
    );
    assert_eq!(
        lexed("$* ls"),
        Ok(vec![command(CmdStream::All, None, vec![chunk("ls")])])
    );
}

#[test]
fn captures_the_environment_token_stream() {
    assert_eq!(
        lexed("$[#alpine:3.12] uname -a"),
        Ok(vec![command(
            CmdStream::Out,
            Some(vec![env_head("alpine:3.12")]),
            vec![chunk("uname -a")]
        )])
    );
}

#[test]
fn captures_interpolation_inside_command_strings() {
    assert_eq!(
        lexed("$ echo #{name} done"),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo "), hole(vec![lower("name")]), chunk(" done")]
        )])
    );
}

#[test]
fn escapes_literal_in_command_strings() {
    assert_eq!(
        lexed("$ echo \\#{x}"),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo #{x}")]
        )])
    );
}

#[test]
fn captures_a_hole_the_shell_parses_inside_command_strings() {
    assert_eq!(
        lexed("$ go build #!{flags} ."),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![
                chunk("go build "),
                raw_hole(vec![lower("flags")]),
                chunk(" .")
            ]
        )])
    );
}

#[test]
fn command_expressions_escapes_literal_in_command_strings() {
    assert_eq!(
        lexed("$ echo \\#!{x}"),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo #!{x}")]
        )])
    );
}

#[test]
fn keeps_literal_text_in_an_ordinary_string() {
    assert_eq!(
        lexed("\"#!{x}\""),
        Ok(vec![Token::Str(vec![chunk("#!{x}")])])
    );
}

#[test]
fn keeps_a_shebang_in_a_command_literal() {
    assert_eq!(
        lexed("$ echo '#!/bin/sh'"),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo '#!/bin/sh'")]
        )])
    );
}

#[test]
fn treats_a_lone_in_commands_as_literal() {
    assert_eq!(
        lexed("$ echo a#b"),
        Ok(vec![command(CmdStream::Out, None, vec![chunk("echo a#b")])])
    );
}

#[test]
fn joins_continuation_lines_with_backslash_newline() {
    assert_eq!(
        lexed("$ echo a\\\nb"),
        Ok(vec![command(CmdStream::Out, None, vec![chunk("echo ab")])])
    );
}

#[test]
fn trims_outer_whitespace_but_keeps_inner_whitespace() {
    assert_eq!(
        lexed("$   echo   a   "),
        Ok(vec![command(CmdStream::Out, None, vec![chunk("echo   a")])])
    );
}

#[test]
fn keeps_a_trailing_space_written_after_a_backslash() {
    assert_eq!(
        lexed("$ echo a\\ "),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo a\\ ")]
        )])
    );
    assert_eq!(
        lexed("$ echo a\\   "),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo a\\ ")]
        )])
    );
    assert_eq!(
        lexed("$ echo a\\\\ "),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo a\\\\")]
        )])
    );
}

#[test]
fn terminates_the_command_string_at_the_newline() {
    assert_eq!(
        laid("v = $ ls\nv"),
        Ok(vec![
            lower("v"),
            Token::Assign,
            command(CmdStream::Out, None, vec![chunk("ls")]),
            Token::Newline,
            lower("v")
        ])
    );
}

#[test]
fn keeps_shell_syntax_unescaped() {
    assert_eq!(
        lexed("$ ls | grep 'x; y'"),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("ls | grep 'x; y'")]
        )])
    );
}

#[test]
fn takes_the_command_string_from_the_next_line_when_the_head_ends_its_line() {
    assert_eq!(
        laid(
            r"v = $[#local]
  ls -l
v"
        ),
        Ok(vec![
            lower("v"),
            Token::Assign,
            command(
                CmdStream::Out,
                Some(vec![env_head("local")]),
                vec![chunk("ls -l")]
            ),
            Token::Newline,
            lower("v")
        ])
    );
    assert_eq!(
        lexed("$*  \r\n\tls"),
        Ok(vec![command(CmdStream::All, None, vec![chunk("ls")])])
    );
    assert_eq!(
        lexed(
            r"  $
    echo a\
  b"
        ),
        Ok(vec![command(
            CmdStream::Out,
            None,
            vec![chunk("echo a  b")]
        )])
    );
}

#[test]
fn rejects_an_empty_command_string() {
    assert!(lexed("$").is_err());
    assert!(lexed("v = $[#local]\nls").is_err());
    assert!(lexed("  $\n  ls").is_err());
    assert!(
        lexed(
            r"$

  ls"
        )
        .is_err()
    );
    assert!(
        lexed(
            r"$
   
  ls"
        )
        .is_err()
    );
}

#[test]
fn does_not_take_a_spaced_as_environment() {
    assert_eq!(
        lexed("$ [ls]"),
        Ok(vec![command(CmdStream::Out, None, vec![chunk("[ls]")])])
    );
}

// braced command expressions (spec 6.6)

#[test]
fn ends_the_command_string_at_its_closing_brace() {
    assert_eq!(
        lexed("${uname -s} |> trim"),
        Ok(vec![
            braced_command(CmdStream::Out, None, vec![chunk("uname -s")]),
            Token::Op(Op::PipeR),
            lower("trim")
        ])
    );
}

#[test]
fn takes_a_brace_after_whitespace_after_a_stream_and_after_an_environment() {
    assert_eq!(
        lexed("$ { ls }"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("ls")]
        )])
    );
    assert_eq!(
        lexed("$*{ls}"),
        Ok(vec![braced_command(
            CmdStream::All,
            None,
            vec![chunk("ls")]
        )])
    );
    assert_eq!(
        lexed("$2 {ls}"),
        Ok(vec![braced_command(
            CmdStream::Err,
            None,
            vec![chunk("ls")]
        )])
    );
    assert_eq!(
        lexed("$[#local] {ls}"),
        Ok(vec![braced_command(
            CmdStream::Out,
            Some(vec![env_head("local")]),
            vec![chunk("ls")]
        )])
    );
}

#[test]
fn counts_the_braces_inside_it_whatever_the_quoting() {
    assert_eq!(
        lexed("${echo '{\"a\": {\"b\": 1}}'}"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("echo '{\"a\": {\"b\": 1}}'")]
        )])
    );
    assert_eq!(
        lexed("${awk '{print $1}' f}, x"),
        Ok(vec![
            braced_command(CmdStream::Out, None, vec![chunk("awk '{print $1}' f")]),
            Token::Comma,
            lower("x")
        ])
    );
}

#[test]
fn keeps_a_backslashed_brace_as_written_and_does_not_count_it() {
    assert_eq!(
        lexed("${echo \\} \\{}"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("echo \\} \\{")]
        )])
    );
}

#[test]
fn captures_holes_whose_braces_are_their_own() {
    assert_eq!(
        lexed("${echo #{x}}"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("echo "), hole(vec![lower("x")])]
        )])
    );
}

#[test]
fn keeps_newlines_inside_and_trims_whitespace_at_both_ends() {
    assert_eq!(
        lexed(
            r"${
  a |
    b
}"
        ),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("a |\n    b")]
        )])
    );
}

#[test]
fn braced_command_expressions_keeps_a_trailing_space_written_after_a() {
    assert_eq!(
        lexed("${echo a\\ }"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("echo a\\ ")]
        )])
    );
    assert_eq!(
        lexed("${ echo a\\  \n}"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("echo a\\ ")]
        )])
    );
    assert_eq!(
        lexed("${echo a\\\\ }"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("echo a\\\\")]
        )])
    );
}

#[test]
fn reads_crlf_line_ends_as_newlines() {
    assert_eq!(
        lexed("${a |\r\n b}"),
        Ok(vec![braced_command(
            CmdStream::Out,
            None,
            vec![chunk("a |\n b")]
        )])
    );
}

#[test]
fn rejects_an_empty_or_unclosed_braced_command() {
    assert!(lexed("${ }").is_err());
    assert!(lexed("${ls").is_err());
    assert!(lexed("${ls {a}").is_err());
}

// layout: continuation rules (spec 6.5)

#[test]
fn continues_a_top_level_signature_on_a_line_leading_within_or() {
    assert_eq!(
        laid(
            r"f(): N
  within X
  = 1"
        ),
        Ok(vec![
            lower("f"),
            Token::LParen,
            Token::RParen,
            Token::Colon,
            upper("N"),
            lower("within"),
            upper("X"),
            Token::Assign,
            number("1")
        ])
    );
    assert_eq!(
        laid("x: N where it > 0\n  = 1"),
        Ok(vec![
            lower("x"),
            Token::Colon,
            upper("N"),
            lower("where"),
            lower("it"),
            Token::Op(Op::Gt),
            number("0"),
            Token::Assign,
            number("1")
        ])
    );
}

#[test]
fn does_not_continue_a_declaration_that_is_complete_or_has_no() {
    assert_eq!(
        laid("x = 1\nwithin X"),
        Ok(vec![
            lower("x"),
            Token::Assign,
            number("1"),
            Token::Newline,
            lower("within"),
            upper("X")
        ])
    );
    assert_eq!(
        laid(
            r"class c<T> {
}
within X"
        ),
        Ok(vec![
            lower("class"),
            lower("c"),
            Token::Op(Op::Lt),
            upper("T"),
            Token::Op(Op::Gt),
            Token::LBrace,
            Token::RBrace,
            Token::Newline,
            lower("within"),
            upper("X")
        ])
    );
    assert_eq!(
        laid(
            r"f() = do {
  g()
  within(1)
}"
        ),
        Ok(vec![
            lower("f"),
            Token::LParen,
            Token::RParen,
            Token::Assign,
            Token::Kw(Keyword::Do),
            Token::LBrace,
            lower("g"),
            Token::LParen,
            Token::RParen,
            Token::Newline,
            lower("within"),
            Token::LParen,
            number("1"),
            Token::RParen,
            Token::RBrace
        ])
    );
}

#[test]
fn ends_a_type_at_a_closing_angle_after_a_trailing_comma() {
    assert_eq!(
        laid(
            r"type R = Record<
  a: N,
>
x = 1"
        ),
        Ok(vec![
            Token::Kw(Keyword::Type),
            upper("R"),
            Token::Assign,
            upper("Record"),
            Token::Op(Op::Lt),
            lower("a"),
            Token::Colon,
            upper("N"),
            Token::Comma,
            Token::Op(Op::Gt),
            Token::Newline,
            lower("x"),
            Token::Assign,
            number("1")
        ])
    );
}

#[test]
fn keeps_newlines_between_top_level_declarations() {
    assert_eq!(
        laid("a = 1\nb = 2"),
        Ok(vec![
            lower("a"),
            Token::Assign,
            number("1"),
            Token::Newline,
            lower("b"),
            Token::Assign,
            number("2")
        ])
    );
}

#[test]
fn collapses_blank_lines() {
    assert_eq!(
        laid(
            r"a = 1


b = 2"
        ),
        Ok(vec![
            lower("a"),
            Token::Assign,
            number("1"),
            Token::Newline,
            lower("b"),
            Token::Assign,
            number("2")
        ])
    );
}

#[test]
fn continues_after_a_trailing() {
    assert_eq!(
        laid("x =\n  1"),
        Ok(vec![lower("x"), Token::Assign, number("1")])
    );
}

#[test]
fn continues_after_a_trailing_binary_operator() {
    assert_eq!(
        laid("x = 1 +\n  2"),
        Ok(vec![
            lower("x"),
            Token::Assign,
            number("1"),
            Token::Op(Op::Add),
            number("2")
        ])
    );
}

#[test]
fn continues_after_a_trailing_comma_inside_parens() {
    assert_eq!(
        laid("f(1,\n  2)"),
        Ok(vec![
            lower("f"),
            Token::LParen,
            number("1"),
            Token::Comma,
            number("2"),
            Token::RParen
        ])
    );
}

#[test]
fn continues_when_the_next_line_starts_with_a_binary_operator() {
    assert_eq!(
        laid("xs\n  |> f"),
        Ok(vec![lower("xs"), Token::Op(Op::PipeR), lower("f")])
    );
}

#[test]
fn continues_before_else() {
    assert_eq!(
        laid("if (a) { 1 }\nelse { 2 }"),
        Ok(vec![
            Token::Kw(Keyword::If),
            Token::LParen,
            lower("a"),
            Token::RParen,
            Token::LBrace,
            number("1"),
            Token::RBrace,
            Token::Kw(Keyword::Else),
            Token::LBrace,
            number("2"),
            Token::RBrace
        ])
    );
}

#[test]
fn continues_before_and_after_the_and_of_a_conditional() {
    assert_eq!(
        laid(
            r"x = c
  ? 1
  : 2"
        ),
        Ok(vec![
            lower("x"),
            Token::Assign,
            lower("c"),
            Token::Question,
            number("1"),
            Token::Colon,
            number("2")
        ])
    );
    assert_eq!(
        laid(
            r"x = c ?
  1 :
  2"
        ),
        Ok(vec![
            lower("x"),
            Token::Assign,
            lower("c"),
            Token::Question,
            number("1"),
            Token::Colon,
            number("2")
        ])
    );
}

#[test]
fn continues_before_catch_and_finally() {
    assert_eq!(
        laid(
            r"try { a }
catch (e) { b }
finally { c }"
        ),
        Ok(vec![
            Token::Kw(Keyword::Try),
            Token::LBrace,
            lower("a"),
            Token::RBrace,
            Token::Kw(Keyword::Catch),
            Token::LParen,
            lower("e"),
            Token::RParen,
            Token::LBrace,
            lower("b"),
            Token::RBrace,
            Token::Kw(Keyword::Finally),
            Token::LBrace,
            lower("c"),
            Token::RBrace
        ])
    );
}

#[test]
fn drops_newlines_inside_parens_brackets_and_object_braces() {
    assert_eq!(
        laid(
            r"h = {
  a: 1,
  b: [
    2
  ]
}"
        ),
        Ok(vec![
            lower("h"),
            Token::Assign,
            Token::LBrace,
            lower("a"),
            Token::Colon,
            number("1"),
            Token::Comma,
            lower("b"),
            Token::Colon,
            Token::LBracket,
            number("2"),
            Token::RBracket,
            Token::RBrace
        ])
    );
}

#[test]
fn keeps_newlines_between_statements_inside_do_blocks() {
    assert_eq!(
        laid(
            r"f() = do {
  a = 1
  a
}"
        ),
        Ok(vec![
            lower("f"),
            Token::LParen,
            Token::RParen,
            Token::Assign,
            Token::Kw(Keyword::Do),
            Token::LBrace,
            lower("a"),
            Token::Assign,
            number("1"),
            Token::Newline,
            lower("a"),
            Token::RBrace
        ])
    );
}

#[test]
fn keeps_newlines_inside_if_blocks_block_braces_not_object_braces() {
    assert_eq!(
        laid(
            r"if (c) {
  a = 1
  a
} else { 2 }"
        ),
        Ok(vec![
            Token::Kw(Keyword::If),
            Token::LParen,
            lower("c"),
            Token::RParen,
            Token::LBrace,
            lower("a"),
            Token::Assign,
            number("1"),
            Token::Newline,
            lower("a"),
            Token::RBrace,
            Token::Kw(Keyword::Else),
            Token::LBrace,
            number("2"),
            Token::RBrace
        ])
    );
}

#[test]
fn keeps_newlines_between_case_arms() {
    assert_eq!(
        laid(
            r"case (x) {
  1 -> a
  2 -> b
}"
        ),
        Ok(vec![
            Token::Kw(Keyword::Case),
            Token::LParen,
            lower("x"),
            Token::RParen,
            Token::LBrace,
            number("1"),
            Token::Arrow,
            lower("a"),
            Token::Newline,
            number("2"),
            Token::Arrow,
            lower("b"),
            Token::RBrace
        ])
    );
}

#[test]
fn opens_a_block_for_the_condition_form_of_case() {
    assert_eq!(
        laid(
            r"case {
  c -> a
  d -> b
}"
        ),
        Ok(vec![
            Token::Kw(Keyword::Case),
            Token::LBrace,
            lower("c"),
            Token::Arrow,
            lower("a"),
            Token::Newline,
            lower("d"),
            Token::Arrow,
            lower("b"),
            Token::RBrace
        ])
    );
}

#[test]
fn still_drops_the_newline_before_an_else_arm() {
    assert_eq!(
        laid(
            r"case (x) {
  1 -> a
  else -> b
}"
        ),
        Ok(vec![
            Token::Kw(Keyword::Case),
            Token::LParen,
            lower("x"),
            Token::RParen,
            Token::LBrace,
            number("1"),
            Token::Arrow,
            lower("a"),
            Token::Kw(Keyword::Else),
            Token::Arrow,
            lower("b"),
            Token::RBrace
        ])
    );
}

#[test]
fn does_not_continue_onto_a_leading_new_statement_instead() {
    assert_eq!(
        laid("a = f\n(1)"),
        Ok(vec![
            lower("a"),
            Token::Assign,
            lower("f"),
            Token::Newline,
            Token::LParen,
            number("1"),
            Token::RParen
        ])
    );
}

#[test]
fn layout_continuation_rules_does_not_continue_onto_a_leading_new() {
    assert_eq!(
        laid("a = f\n[1]"),
        Ok(vec![
            lower("a"),
            Token::Assign,
            lower("f"),
            Token::Newline,
            Token::LBracket,
            number("1"),
            Token::RBracket
        ])
    );
}

#[test]
fn drops_leading_and_trailing_newlines_of_the_file() {
    assert_eq!(
        laid(
            r"

a = 1

"
        ),
        Ok(vec![lower("a"), Token::Assign, number("1")])
    );
}

#[test]
fn command_terminating_newline_also_terminates_the_statement() {
    assert_eq!(
        laid(
            r"f() = do {
  v = $ git --version
  v
}"
        ),
        Ok(vec![
            lower("f"),
            Token::LParen,
            Token::RParen,
            Token::Assign,
            Token::Kw(Keyword::Do),
            Token::LBrace,
            lower("v"),
            Token::Assign,
            command(CmdStream::Out, None, vec![chunk("git --version")]),
            Token::Newline,
            lower("v"),
            Token::RBrace
        ])
    );
}

#[test]
fn a_command_can_be_continued_by_a_next_line_pipe() {
    assert_eq!(
        laid("v = $ git --version\n  |> trim"),
        Ok(vec![
            lower("v"),
            Token::Assign,
            command(CmdStream::Out, None, vec![chunk("git --version")]),
            Token::Op(Op::PipeR),
            lower("trim")
        ])
    );
}

#[test]
fn keyword_import_braces_are_continuation_regions() {
    assert_eq!(
        laid(
            r#"import {
  a,
  b
} from "lib.lask""#
        ),
        Ok(vec![
            Token::Kw(Keyword::Import),
            Token::LBrace,
            lower("a"),
            Token::Comma,
            lower("b"),
            Token::RBrace,
            Token::Kw(Keyword::From),
            Token::Str(vec![chunk("lib.lask")])
        ])
    );
}
