//! What holds of every source: a module the parser reads back from its
//! printed form, and an answer, in time, to text that is no program.

use std::time::{Duration, Instant};

use lask_syntax::ast::{EraseSpans, Module};
use lask_syntax::code::Stage;
use lask_syntax::lexer::lex_with_comments;
use lask_syntax::parser::parse_module;
use lask_syntax::printer::{FormatError, format_source};
use lask_testing::random::check;
use lask_testing::syntax_gen::{module, mutation, noise, render_module};

/// A source takes milliseconds; this only bounds a loop.
const LIMIT: Duration = Duration::from_secs(2);

fn parsed(src: &str) -> Module {
    match parse_module("gen.lask", src) {
        Ok(m) => m.without_spans(),
        Err(ds) => panic!("{ds:?}\n{src}"),
    }
}

/// The lexer and the parser answer, in time: with a module, or with
/// syntax diagnostics. The formatter answers too, and a module that
/// parses it formats, to a fixed point.
fn answers(src: &str) {
    let start = Instant::now();
    let _ = lex_with_comments("noise.lask", src);
    let formatted = format_source("noise.lask", src);
    match parse_module("noise.lask", src) {
        Err(ds) => {
            assert!(!ds.is_empty(), "{src:?}");
            assert!(ds.iter().all(|d| d.stage == Stage::Syntax), "{ds:?}");
            assert!(
                matches!(formatted, Err(FormatError::Syntax(_))),
                "formatted a module that does not parse: {src:?}"
            );
        }
        Ok(_) => {
            let out = formatted.unwrap();
            assert_eq!(format_source("noise.lask", &out).unwrap(), out, "{src:?}");
        }
    }
    assert!(start.elapsed() < LIMIT, "{src:?}");
}

// a generated module

#[test]
fn parses_back_from_its_printed_source() {
    check(|g| {
        let m = module(g);
        assert_eq!(parsed(&render_module(&m)), m);
    });
}

#[test]
fn is_formatted_to_a_source_that_parses_back_to_it() {
    check(|g| {
        let m = module(g);
        let out = format_source("gen.lask", &render_module(&m)).unwrap();
        assert_eq!(parsed(&out), m, "{out}");
    });
}

/// `lask fmt` writes what `format_source` returns.
#[test]
fn is_formatted_to_a_fixed_point() {
    check(|g| {
        let out = format_source("gen.lask", &render_module(&module(g))).unwrap();
        assert_eq!(format_source("gen.lask", &out).unwrap(), out);
    });
}

// text that is not quite a program

#[test]
fn arbitrary_text_is_answered() {
    check(|g| answers(&noise(g)));
}

/// A module with tokens deleted, duplicated, swapped or put in.
#[test]
fn a_mutated_module_is_answered() {
    check(|g| {
        let src = render_module(&module(g));
        answers(&mutation(g, &src));
    });
}

// a unicode escape (spec 3)

fn rejected(src: &str) {
    assert!(parse_module("t.lask", src).is_err(), "{src}");
}

#[test]
fn answers_a_code_point_past_any_machine_integer() {
    answers(r#"x = "\u{8000000000000000}""#);
}

#[test]
fn rejects_a_code_point_that_would_wrap_around_back_into_range() {
    rejected(r#"x = "\u{10000000000000041}""#);
}

#[test]
fn rejects_a_code_point_past_the_last_and_a_surrogate() {
    rejected(r#"x = "\u{110000}""#);
    rejected(r#"x = "\u{D800}""#);
    rejected(r#"x = "\u{DFFF}""#);
}

#[test]
fn reads_the_characters_around_the_surrogates() {
    assert!(parse_module("t.lask", r#"x = "\u{D7FF}\u{E000}\u{10FFFF}""#).is_ok());
}

// a wide character or a tab (spec 11.11, 14)

/// The printer copies a literal by its span, which must count a wide
/// character as one column.
#[test]
fn is_kept_in_a_literal_that_more_of_the_line_follows() {
    for src in [
        "x = ['日']\n",
        "x = { \"a\": '\"😀', \"b\": null }\n",
        "x = ['\t', 1]\n",
    ] {
        assert_eq!(format_source("t.lask", src).unwrap(), src);
    }
}
