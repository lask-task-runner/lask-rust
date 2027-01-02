//! Hover.

use lask_testing::files::TempDir;

use crate::{hover_at, hover_text, range};

const TEXT: &str = "// Adds one.\n\
                    // Second line.\n\
                    inc(x: Number): Number = x + 1\n\
                    y = inc(2)\n";

#[track_caller]
fn shows(text: &str, line: u32, character: u32, wanted: &str) {
    let found = hover_text(text, line, character);
    assert!(found.contains(wanted), "no {wanted:?} in {found:?}");
}

#[test]
fn reads_a_position_after_an_emoji_in_utf_16_units() {
    let text = "inc(x: Number): Number = x + 1\ny = [\"😀\", inc(2)]\n";
    let found = hover_at("test.lask", text, 1, 11).unwrap();
    assert_eq!(found.range, range(1, 11, 1, 14));
}

#[test]
fn shows_the_type_of_a_function_where_it_is_used() {
    shows(TEXT, 3, 4, "inc: Function<Number, Number>");
}

#[test]
fn shows_the_comments_above_the_declaration() {
    shows(TEXT, 3, 4, "Adds one.\nSecond line.");
}

#[test]
fn shows_both_on_the_name_of_the_declaration() {
    shows(TEXT, 2, 0, "inc: Function<Number, Number>");
    shows(TEXT, 2, 0, "Adds one.");
}

#[test]
fn shows_the_type_of_a_parameter() {
    shows(TEXT, 2, 25, "x: Number");
}

const REFINED: &str = "type Pos = Number where it > 0\n\
                       limit: Pos = 3\n\
                       f(n: Pos, m: Number where it < n): Number = n + m + limit\n";

#[test]
fn shows_the_predicate_of_a_parameter_as_written() {
    shows(REFINED, 2, 48, "m: Number where it < n");
}

#[test]
fn shows_the_alias_of_a_parameter_and_its_predicate() {
    shows(REFINED, 2, 44, "n: Pos (Number where it > 0)");
}

#[test]
fn shows_the_predicate_of_a_refined_value() {
    shows(REFINED, 2, 52, "limit: Pos (Number where it > 0)");
}

#[test]
fn shows_the_predicate_on_the_name_of_the_declaration() {
    shows(REFINED, 1, 0, "limit: Pos (Number where it > 0)");
}

#[test]
fn shows_an_assumed_predicate_with_its_marks() {
    let text = "type Pos = Number where!! it > 0\n\
                limit: Pos = 3\n\
                f(m: Number where!! it < 9): Number = m + limit\n";
    shows(text, 1, 0, "limit: Pos (Number where!! it > 0)");
    shows(text, 2, 38, "m: Number where!! it < 9");
}

#[test]
fn shows_the_predicates_of_an_alias_of_an_alias_in_order() {
    let text = "type Pos = Number where!! it > 0\n\
                type Small = Pos where it < 10\n\
                limit: Small = 3\n";
    let wanted = "limit: Small (Number where!! it > 0 where it < 10)";
    shows(text, 2, 0, wanted);
}

#[test]
fn shows_the_documentation_of_a_built_in() {
    let text = "f(xs: Array<Number>) = map(xs, \\(x: Number) -> x + 1)\n";
    let wanted = "map<T, U>: Function<Array<T>, Function<T, U>, Array<U>>";
    shows(text, 0, 24, wanted);
    shows(text, 0, 24, "`map(xs, f)` applies `f`");
    shows(text, 0, 24, "spec 15.4");
}

#[test]
fn shows_the_bound_of_a_type_parameter_of_a_built_in() {
    let text = "f(xs: Array<Number>) = sort(xs)\n";
    let wanted = "sort<T: orderable>: Function<Array<T>, Array<T>>";
    shows(text, 0, 24, wanted);
}

#[test]
fn shows_the_bounds_of_the_type_parameters_of_a_declaration() {
    let text = "largest<T: orderable>(xs: Array<T>): T = xs[0]\ny = largest([1])\n";
    shows(text, 1, 5, "largest<T: orderable>");
}

#[test]
fn does_not_take_a_local_binding_for_the_built_in_it_shadows() {
    let text = "f(size: Number): Number = size\n";
    assert_eq!(hover_text(text, 0, 26), "```lask\nsize: Number\n```");
}

const SHADOW: &str = "a() = 123\n\nb() = do {\n  c = { a: 1 }\n  c.a\n}\n\nexport d = 1\n";

#[test]
fn shows_the_type_of_a_field_that_has_the_name_of_a_declaration() {
    assert_eq!(hover_text(SHADOW, 4, 4), "```lask\na: Number\n```");
}

#[test]
fn does_not_take_the_key_of_a_record_for_a_declaration() {
    assert_eq!(hover_text(SHADOW, 3, 8), "");
}

#[test]
fn shows_a_declaration_after_its_marker() {
    shows(SHADOW, 7, 7, "d: Number");
}

#[test]
fn shows_nothing_on_a_blank() {
    assert_eq!(hover_text(TEXT, 3, 1), "");
}

#[test]
fn shows_the_type_and_the_comments_of_an_imported_name() {
    let dir = TempDir::new();
    let lib = "// Doubles a number.\ndouble(n: Number): Number = n * 2\n";
    dir.write("lib.lask", lib);
    let text = "import { double } from \"./lib.lask\"\nf() = double(3)\n";
    let found = hover_at(&dir.join("main.lask"), text, 1, 6).unwrap();
    assert!(found.contents.contains("double: Function<Number, Number>"));
    assert!(found.contents.contains("Doubles a number."));
}
