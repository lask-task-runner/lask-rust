//! A literal that a joined string ends with, begins with or contains,
//! stated part by part, against the strings themselves: Z3 finds the
//! statement true of the parts exactly when the joined string has the
//! literal there.

use lask_check::prover::affix::{Part, contains, ends_with, starts_with};
use lask_check::prover::smt::string;
use lask_check::prover::{Answer, solve};
use lask_testing::random::{Gen, check_cases};

/// A text of few letters, so that one literal and another often overlap.
fn text(g: &mut Gen, longest: usize) -> String {
    let letters = g.many(0, longest, |g| *g.pick(&['a', '/', '.']));
    letters.into_iter().collect()
}

/// Each part is a literal, or a term pinned to its string; the statement
/// is asked to be true of the pins, and false.
fn agrees(state: fn(&str, &[Part]) -> String, holds: fn(&str, &str) -> bool) {
    check_cases(300, |g| {
        let needle = text(g, 4);
        let (mut joined, mut parts, mut pins) = (String::new(), vec![], String::new());
        for i in 0..g.index(5) {
            let part = text(g, 3);
            joined += &part;
            if g.bool() {
                parts.push(Part::Literal(part));
            } else {
                let pinned = string(&part);
                pins += &format!("(declare-fun |p{i}| () String)\n(assert (= |p{i}| {pinned}))\n");
                parts.push(Part::Term(format!("|p{i}|")));
            }
        }
        let statement = state(&needle, &parts);
        let can_be = |s: &str| matches!(solve(&format!("{pins}(assert {s})"), &[]), Answer::Sat(_));
        let found = (can_be(&statement), can_be(&format!("(not {statement})")));
        let expected = holds(&joined, &needle);
        assert_eq!(
            found,
            (expected, !expected),
            "{needle:?} {joined:?}: {statement}"
        );
    });
}

#[test]
fn ends_with_a_literal_exactly_when_the_joined_string_does() {
    agrees(ends_with, |joined, needle| joined.ends_with(needle));
}

#[test]
fn begins_with_a_literal_exactly_when_the_joined_string_does() {
    agrees(starts_with, |joined, needle| joined.starts_with(needle));
}

#[test]
fn contains_a_literal_exactly_when_the_joined_string_does() {
    agrees(contains, |joined, needle| joined.contains(needle));
}
