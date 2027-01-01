//! Documentation comments (spec 3.1): the block above a declaration and
//! the tags read from it.

use lask_syntax::doc::{Doc, block_above};
use lask_syntax::lexer::lex_with_comments;

/// The documentation block of the declaration that starts on a line.
fn block_at(src: &str, line: u32) -> Option<String> {
    let (_, comments) = lex_with_comments("test.lask", src).unwrap();
    block_above(src, &comments, line)
}

/// Pairs of texts, to compare with literals.
fn pairs(of: &[(String, String)]) -> Vec<(&str, &str)> {
    of.iter().map(|(a, b)| (&**a, &**b)).collect()
}

// docBlockAbove

#[test]
fn takes_the_contiguous_line_comments_directly_above_the_declaration() {
    let src = r"// first
// second
build() = 1
";
    assert_eq!(block_at(src, 3).as_deref(), Some("first\nsecond"));
}

#[test]
fn stops_at_a_blank_line() {
    let src = r"// unrelated

// attached
build() = 1
";
    assert_eq!(block_at(src, 4).as_deref(), Some("attached"));
}

#[test]
fn stops_at_a_line_of_code() {
    let src = r"// on other
other() = 1
build() = 1
";
    assert_eq!(block_at(src, 3).as_deref(), None);
}

#[test]
fn returns_nothing_when_there_is_no_comment_above() {
    assert_eq!(block_at("build() = 1\n", 1).as_deref(), None);
}

#[test]
fn strips_block_comment_markers_including_multi_line_ones() {
    let src = r"/* first
   second */
build() = 1
";
    assert_eq!(block_at(src, 3).as_deref(), Some("first\n   second"));
}

// parseDoc

#[test]
fn takes_the_first_paragraph_as_the_summary_collapsed_to_one_line() {
    let doc = Doc::parse(
        r"Build the
project.

More prose.",
    );
    assert_eq!(doc.summary.as_deref(), Some("Build the project."));
    assert_eq!(doc.description.as_deref(), Some("More prose."));
}

#[test]
fn has_no_description_when_the_comment_is_a_summary_only() {
    let doc = Doc::parse("Build the project.");
    assert_eq!(doc.summary.as_deref(), Some("Build the project."));
    assert_eq!(doc.description.as_deref(), None);
}

#[test]
fn ends_the_description_at_the_first_tag_line() {
    let doc = Doc::parse(
        r"Summary.

Prose.

@param a first",
    );
    assert_eq!(doc.description.as_deref(), Some("Prose."));
    assert_eq!(pairs(&doc.params), vec![("a", "first")]);
}

#[test]
fn maps_kebab_case_parameter_names_to_snake_case() {
    assert_eq!(
        pairs(
            &Doc::parse(
                r"S.

@param out-dir where to write"
            )
            .params
        ),
        vec![("out_dir", "where to write")]
    );
}

#[test]
fn keeps_parameters_in_order_of_appearance() {
    assert_eq!(
        pairs(
            &Doc::parse(
                r"S.

@param a one
@param b two"
            )
            .params
        ),
        vec![("a", "one"), ("b", "two")]
    );
}

#[test]
fn continues_a_tag_on_the_following_unprefixed_lines() {
    assert_eq!(
        pairs(
            &Doc::parse(
                r"S.

@param a first
  and more
@param b two"
            )
            .params
        ),
        vec![("a", "first\n  and more"), ("b", "two")]
    );
}

#[test]
fn collects_every_example_in_order() {
    assert_eq!(
        Doc::parse(
            r"S.

@example lask run a
@example lask run b"
        )
        .examples,
        vec!["lask run a", "lask run b"]
    );
}

#[test]
fn reads_return_and_hidden() {
    let doc = Doc::parse(
        r"S.

@return the path
@hidden",
    );
    assert_eq!(doc.returns.as_deref(), Some("the path"));
    assert!(doc.hidden);
}

#[test]
fn is_not_hidden_without_the_tag() {
    assert!(!Doc::parse("S.").hidden);
}

#[test]
fn carries_an_unknown_tag_through_into_the_description() {
    let doc = Doc::parse(
        r"Summary.

Prose.

@since 0.3.0",
    );
    assert_eq!(
        doc.description.as_deref(),
        Some(
            r"Prose.

@since 0.3.0"
        )
    );
}

#[test]
fn yields_an_empty_doc_for_empty_text() {
    assert_eq!(Doc::parse(""), Doc::default());
}
