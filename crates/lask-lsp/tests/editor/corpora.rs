//! What holds at every position and every stage of writing of the sources
//! that an editor passes through.

use std::collections::BTreeSet;

use lask_lsp::{definitions, document_symbols, references, signature_help};
use lask_testing::files::read;

use crate::{ask, at, completion_at, end_of, labels, offered};

/// Every position of a text, one past each line included.
fn positions(text: &str) -> Vec<(u32, u32)> {
    let lines = (0..).zip(text.split('\n'));
    let columns = |l: &str| 0..=l.encode_utf16().count() as u32;
    lines
        .flat_map(|(n, l)| columns(l).map(move |c| (n, c)))
        .collect()
}

/// The beginnings of a text, each some characters longer.
fn beginnings(text: &str, step: usize) -> Vec<String> {
    let length = text.chars().count();
    (0..=length)
        .step_by(step)
        .map(|n| text.chars().take(n).collect())
        .collect()
}

fn answers_everywhere(text: &str) {
    for (line, character) in positions(text) {
        let here = at(line, character);
        ask("test.lask", text, |c, d| {
            definitions(c, d, here);
            references(c, d, here, true);
            signature_help(c, d, here);
        });
    }
    for typed in beginnings(text, 7) {
        let (line, character) = end_of(&typed);
        ask("test.lask", &typed, |c, d| {
            document_symbols(c, d);
            signature_help(c, d, at(line, character));
            definitions(c, d, at(line, character));
        });
    }
}

#[track_caller]
fn assert_distinct(labels: &[String], place: &str) {
    let distinct: BTreeSet<&String> = labels.iter().collect();
    assert_eq!(distinct.len(), labels.len(), "{place}: {labels:?}");
}

/// Each label is there once, and is sorted by a rank and the label.
fn offers_in_order_everywhere(text: &str) {
    for (line, character) in positions(text) {
        let items = completion_at("test.lask", text, line, character);
        let labels: Vec<String> = items.iter().map(|i| i.label.to_string()).collect();
        assert_distinct(&labels, &format!("{line}:{character}"));
        for item in &items {
            let (rank, label) = item.sort_text.split_once('-').unwrap();
            assert!(rank.parse::<u8>().is_ok(), "{item:?}");
            assert_eq!(label, &*item.label);
        }
    }
}

/// What is offered for the value of a new binding at the end of a text, of
/// which something is typed.
fn while_typing(path: &str, text: &str, typed: &str) -> Vec<String> {
    let text = format!("{text}\nscratch = {typed}");
    let (line, character) = end_of(&text);
    labels(path, &text, line, character)
}

fn offers_while_typing(path: &str, text: &str, name: &str) {
    for typed in &beginnings(name, 1)[1..] {
        let found = while_typing(path, text, typed);
        let offered = found.iter().any(|l| l == name);
        assert!(offered, "no {name} after {typed} in {path}");
    }
}

/// An editor keeps one answer for the whole word, so that it must not
/// change while the word grows.
fn offers_the_same_while_typing(text: &str, names: &[&str]) {
    let sorted = |typed: &str| {
        let mut found = while_typing("test.lask", text, typed);
        found.sort();
        found
    };
    let nothing_typed = sorted("");
    for name in names {
        for typed in &beginnings(name, 1)[1..] {
            assert_eq!(sorted(typed), nothing_typed, "after {typed}");
        }
    }
}

fn completes_every_beginning(text: &str) {
    for typed in beginnings(text, 3) {
        let (line, character) = end_of(&typed);
        assert_distinct(&offered(&typed, line, character), &typed);
    }
}

/// The tests of a source with the top-level names that it has.
macro_rules! source {
    ($name:ident, $text:expr, $names:expr) => {
        mod $name {
            use super::*;

            const TEXT: &str = $text;
            const NAMES: &[&str] = $names;

            #[test]
            fn answers_everywhere() {
                super::answers_everywhere(TEXT);
            }

            #[test]
            fn offers_in_order_everywhere() {
                super::offers_in_order_everywhere(TEXT);
            }

            #[test]
            fn offers_its_names_while_typing() {
                for name in NAMES {
                    offers_while_typing("test.lask", TEXT, name);
                }
            }

            #[test]
            fn offers_the_same_while_typing() {
                super::offers_the_same_while_typing(TEXT, NAMES);
            }

            #[test]
            fn completes_every_beginning() {
                super::completes_every_beginning(TEXT);
            }
        }
    };
}

source!(
    a_valid_module,
    "inc(x: Number): Number = x + 1\ntotal = inc(1)\n",
    &["inc", "total"]
);
source!(
    a_do_block,
    "run() = do {\n  a = 1\n  b = a + 1\n  b\n}\n",
    &["run"]
);
source!(
    a_module_with_a_syntax_error,
    "inc(x: Number) = x + 1\nbroken(\ntotal = 2\n",
    &["inc", "total"]
);
source!(
    an_unclosed_block,
    "inc(x: Number) = x + 1\nrun() = do {\n  a = 1\n",
    &["inc", "run"]
);
source!(
    crlf_line_endings,
    "inc(x: Number) = x + 1\r\ntotal = inc(1)\r\n",
    &["inc", "total"]
);
source!(
    japanese_comments_and_strings,
    "// 日本語のコメント\ngreet() = \"こんにちは\"\n",
    &["greet"]
);
source!(
    an_unresolved_import,
    "import * as m from \"./missing.lask\"\ninc(x: Number) = x + 1\n",
    &["inc"]
);

/// Offers a name of a file of this repository while it is typed there.
fn offers_in_file(path: &str, name: &str) {
    offers_while_typing(path, &read(path), name);
}

#[test]
fn offers_the_names_of_the_tasks_of_a_project() {
    offers_in_file("tests/fixtures/project/tasks/test.lask", "doctest");
}

#[test]
fn offers_the_names_of_an_example() {
    offers_in_file(
        "example/01-projects/01-hello-world/main.lask",
        "cowsay_hello",
    );
}

/// Its import does not resolve unless the dependency was fetched, which is
/// the very state to cover.
#[test]
fn offers_the_names_of_a_module_whose_dependency_is_missing() {
    offers_in_file("example/02-language/09-dependencies/main.lask", "status");
}
