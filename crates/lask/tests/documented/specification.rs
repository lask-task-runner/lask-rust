//! The programs of `doc/spec.md`. Each `lask` block checks on its own (spec
//! chapter 2). One that relies on context it does not show is marked `lask
//! fragment` and is left out, unless its comments name the errors it shows:
//! then those are what lask reports.

use std::collections::BTreeSet;

use lask_testing::files::{SpecBlock, spec_blocks};
use lask_testing::table::Table;

use crate::harness::*;

pub fn add(table: &mut Table) {
    let blocks = spec_blocks();
    let any = !blocks.is_empty();
    table.test("spec.md: has examples", move || assert!(any));
    for SpecBlock {
        fragment,
        line,
        section,
        source,
    } in blocks
    {
        let name = format!("spec.md:{line} {section}");
        if !fragment {
            table.test(name, move || {
                let r = project(&[("main.lask", &source)]).lask("check");
                assert_eq!(r, ran(0, "the module is valid\n", ""));
            });
            continue;
        }
        let errors = named_errors(&source);
        if !errors.is_empty() {
            table.test(name, move || {
                let r = project(&[("main.lask", &source)]).lask("check");
                assert_eq!(r.code, 1);
                let reported = r.out.lines().flat_map(|line| line.split(' ').take(2));
                let reported: BTreeSet<String> = reported.filter_map(code).collect();
                assert_eq!(reported, errors);
            });
        }
    }
}

/// The errors that comments name. An advisory is left out: it is reported
/// only for a program without errors, which such a fragment is not.
fn named_errors(source: &str) -> BTreeSet<String> {
    let comments = source.lines().filter_map(|line| line.split_once("//"));
    let words = comments.flat_map(|(_, comment)| comment.split_whitespace());
    words.filter_map(code).collect()
}

/// The error code that a word begins with.
fn code(word: &str) -> Option<String> {
    let is_code = |c: &char| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '-';
    let code: String = word.chars().take_while(is_code).collect();
    code.starts_with("E-").then_some(code)
}
