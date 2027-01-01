//! The operations on paths by themselves (spec 15.10).

use lask_eval::path::{basename, dirname, extname, is_absolute, join, normalize};

// path_join (spec 15.10)

#[test]
fn joins_with_a_single_separator() {
    assert_eq!(join(["a", "b", "c"]), "a/b/c");
    assert_eq!(join(["a/", "b"]), "a/b");
}

#[test]
fn drops_empty_parts() {
    assert_eq!(join(["a", "", "b"]), "a/b");
    assert_eq!(join([""; 0]), "");
}

#[test]
fn lets_an_absolute_part_discard_what_came_before() {
    assert_eq!(join(["a", "/etc", "hosts"]), "/etc/hosts");
}

#[test]
fn normalizes_the_result() {
    assert_eq!(join(["a", "b/..", "c"]), "a/c");
}

// dirname

#[test]
fn returns_the_parent() {
    assert_eq!(dirname("a/b/c"), "a/b");
    assert_eq!(dirname("/a/b"), "/a");
}

#[test]
fn returns_when_there_is_no_separator() {
    assert_eq!(dirname("main.lask"), ".");
}

#[test]
fn returns_for_a_child_of_the_root() {
    assert_eq!(dirname("/main.lask"), "/");
}

#[test]
fn ignores_trailing_separators() {
    assert_eq!(dirname("a/b/"), "a");
}

// basename

#[test]
fn returns_the_final_component() {
    assert_eq!(basename("a/b/c.txt"), "c.txt");
    assert_eq!(basename("c.txt"), "c.txt");
}

#[test]
fn basename_ignores_trailing_separators() {
    assert_eq!(basename("a/b/"), "b");
}

// extname

#[test]
fn returns_the_final_extension_with_its_dot() {
    assert_eq!(extname("a/b/c.tar.gz"), ".gz");
    assert_eq!(extname("main.lask"), ".lask");
}

#[test]
fn is_empty_without_an_extension() {
    assert_eq!(extname("Makefile"), "");
    assert_eq!(extname("a/b"), "");
}

#[test]
fn treats_a_dotfile_as_having_no_extension() {
    assert_eq!(extname(".env"), "");
}

// normalize_path

#[test]
fn collapses_separators_and_dot_components() {
    assert_eq!(normalize("a//b/./c"), "a/b/c");
    assert_eq!(normalize("./a"), "a");
}

#[test]
fn resolves_lexically() {
    assert_eq!(normalize("a/b/../c"), "a/c");
    assert_eq!(normalize("/a/b/../../c"), "/c");
}

#[test]
fn keeps_a_leading_of_a_relative_path() {
    assert_eq!(normalize("../a"), "../a");
}

#[test]
fn cannot_ascend_past_the_root() {
    assert_eq!(normalize("/../a"), "/a");
}

#[test]
fn keeps_the_root_and_the_current_directory_representable() {
    assert_eq!(normalize("/"), "/");
    assert_eq!(normalize("."), ".");
}

// is_absolute_path

#[test]
fn is_true_only_for_a_leading_separator() {
    assert!(is_absolute("/a"));
    assert!(!is_absolute("a"));
}
