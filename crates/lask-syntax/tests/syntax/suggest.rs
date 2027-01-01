//! Which names are suggested for one that is not found (spec 14.3).

use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::span::Span;
use lask_syntax::suggest::{edit_distance, suggest};

fn undefined() -> Diagnostic {
    let message = "undefined name: 'helo'";
    Diagnostic::new(ErrorCode::NameUndefined, Stage::Static, Span::NONE, message)
}

// edit distance

#[test]
fn counts_a_swapped_pair_as_one_edit() {
    assert_eq!(edit_distance("hlelo", "hello"), 1);
}

#[test]
fn counts_insertions_deletions_and_substitutions() {
    assert_eq!(edit_distance("kitten", "sitting"), 3);
    assert_eq!(edit_distance("", "abc"), 3);
    assert_eq!(edit_distance("abc", ""), 3);
    assert_eq!(edit_distance("same", "same"), 0);
}

// choosing candidates

#[test]
fn keeps_candidates_within_a_third_of_the_length() {
    assert_eq!(
        suggest("helo", ["hello", "help", "world"]),
        ["hello", "help"]
    );
    assert!(suggest("ab", ["abcd"]).is_empty());
}

#[test]
fn sorts_by_distance_then_by_name_and_shows_at_most_three() {
    let pool = ["abcdxx", "abcdex", "abcdeg", "abcdeh", "abcdei"];
    assert_eq!(suggest("abcdef", pool), ["abcdeg", "abcdeh", "abcdei"]);
}

#[test]
fn ignores_case_and_takes_a_dash_for_an_underscore() {
    assert_eq!(suggest("cowsay-hello", ["cowsay_hello"]), ["cowsay_hello"]);
    assert_eq!(suggest("Hello", ["hello"]), ["hello"]);
}

#[test]
fn never_suggests_the_name_itself() {
    assert!(suggest("hello", ["hello"]).is_empty());
}

// rendering

#[test]
fn adds_a_note_after_the_others() {
    let d = undefined().note("first").suggesting("helo", ["hello"]);
    assert_eq!(
        d.to_string(),
        "(no location): E-NAME-UNDEFINED [static]: undefined name: 'helo'\n  note: first\n  note: did you mean 'hello'?"
    );
}

#[test]
fn lists_several_candidates() {
    let d = undefined().suggesting("d", ["a", "b", "c"]);
    assert_eq!(
        d.to_string(),
        "(no location): E-NAME-UNDEFINED [static]: undefined name: 'helo'\n  note: did you mean 'a', 'b' or 'c'?"
    );
}
