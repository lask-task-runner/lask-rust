//! The patterns of `glob` (spec 15.11).

use lask_runtime::glob::{matches, root};

#[track_caller]
fn check(cases: &[(&str, &str, bool)]) {
    for (pattern, path, expected) in cases {
        assert_eq!(matches(pattern, path), *expected, "{pattern} on {path}");
    }
}

#[test]
fn a_star_matches_within_one_component() {
    check(&[
        ("*.lask", "main.lask", true),
        ("src/*.hs", "src/Main.hs", true),
    ]);
}

#[test]
fn a_star_does_not_cross_a_separator() {
    check(&[
        ("*.hs", "src/Main.hs", false),
        ("src/*.hs", "src/a/Main.hs", false),
    ]);
}

#[test]
fn a_question_mark_is_one_character() {
    check(&[
        ("a?.txt", "ab.txt", true),
        ("a?.txt", "a.txt", false),
        ("a?b", "a/b", false),
    ]);
}

#[test]
fn a_class_has_characters_and_ranges() {
    check(&[
        ("[abc].txt", "b.txt", true),
        ("[a-c].txt", "c.txt", true),
        ("[a-c].txt", "d.txt", false),
    ]);
}

#[test]
fn a_class_is_negated_with_either_mark() {
    check(&[("[!a].txt", "b.txt", true), ("[^a].txt", "a.txt", false)]);
}

#[test]
fn a_class_that_does_not_end_is_a_bracket() {
    check(&[("[ab", "[ab", true)]);
}

#[test]
fn two_stars_match_any_number_of_components() {
    check(&[
        ("src/**/*.lask", "src/main.lask", true),
        ("src/**/*.lask", "src/a/b/main.lask", true),
    ]);
}

#[test]
fn two_stars_match_nothing_outside_their_root() {
    check(&[("src/**/*.lask", "test/a/main.lask", false)]);
}

#[test]
fn two_stars_are_a_whole_component() {
    check(&[("**", "a/b/c", true)]);
}

#[test]
fn stars_do_not_match_a_name_that_begins_with_a_dot() {
    check(&[
        ("*", ".env", false),
        ("**/*.lask", ".hidden/main.lask", false),
    ]);
}

#[test]
fn a_pattern_that_says_so_matches_a_name_with_a_dot() {
    check(&[(".*", ".env", true), (".git/**", ".git/config", true)]);
}

#[test]
fn the_root_is_the_components_that_are_no_patterns() {
    assert_eq!(root("src/lib/*.lask"), "src/lib");
    assert_eq!(root("src/**/*.lask"), "src");
}

#[test]
fn the_root_is_empty_when_the_first_component_is_a_pattern() {
    assert_eq!(root("*.lask"), "");
    assert_eq!(root("**/a.lask"), "");
}

#[test]
fn the_root_does_not_have_the_last_component() {
    assert_eq!(root("src/main.lask"), "src");
}
