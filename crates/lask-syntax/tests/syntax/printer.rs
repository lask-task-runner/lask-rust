//! Formatting.

use lask_syntax::printer::{FormatError, format_source};

fn fmt(lines: &[&str]) -> Result<String, FormatError> {
    format_source("test.lask", &(lines.join("\n") + "\n"))
}

/// The source is formatted to `expected`, which is formatted already.
#[track_caller]
fn formats_to(src: &[&str], expected: &[&str]) {
    let text = expected.join("\n") + "\n";
    assert_eq!(fmt(src).unwrap(), text);
    assert_eq!(fmt(expected).unwrap(), text);
}

/// The source is formatted already.
#[track_caller]
fn unchanged(src: &[&str]) {
    formats_to(src, src);
}

// spacing

#[test]
fn normalizes_the_space_between_tokens() {
    formats_to(
        &[
            "f(  x :String,--y:Number=1 ):String=x",
            "z=[1,2 ,3]",
            "r : Record<a:String, b ? :Number> = {a:\"x\" , \"b-c\" : 2}",
        ],
        &[
            "f(x: String, --y: Number = 1): String = x",
            "z = [1, 2, 3]",
            "r: Record<a: String, b?: Number> = { a: \"x\", \"b-c\": 2 }",
        ],
    );
}

#[test]
fn keeps_unary_minus_apart_from_a_minus_it_applies_to() {
    formats_to(
        &["a=-1", "b=- -1", "c=1- -x", "d=-(1+2)"],
        &["a = -1", "b = - -1", "c = 1 - -x", "d = -(1 + 2)"],
    );
}

#[test]
fn pads_the_braces_of_record_literals_imports_command_words_and() {
    formats_to(
        &[
            "import {a,b as c} from \"./lib\"",
            "command {\"go\"} on #golang:1.25{env:{}}",
            "o = {k:1}",
        ],
        &[
            "import { a, b as c } from \"./lib\"",
            "command { \"go\" } on #golang:1.25{ env: {} }",
            "o = { k: 1 }",
        ],
    );
}

#[test]
fn keeps_the_export_and_internal_markers() {
    unchanged(&[
        "export x = 1",
        "internal y = 2",
        "internal command { \"go\" } on #local",
        "export command { \"npm\" } on #local",
        "export { a } from \"./lib\"",
    ]);
}

#[test]
fn puts_each_member_of_a_class_and_an_instance_on_its_own_line() {
    formats_to(
        &[
            "class ord<T:comparable> {",
            "  compare(a:T, b:T):Number",
            "  lt(a:T,b:T):Bool=compare(a,b)<0",
            "}",
            "instance ord<Number> { compare(a,b)=a-b }",
            "f<T:m.ord>(x:T)=x",
        ],
        &[
            "class ord<T: comparable> {",
            "  compare(a: T, b: T): Number",
            "  lt(a: T, b: T): Bool = compare(a, b) < 0",
            "}",
            "instance ord<Number> {",
            "  compare(a, b) = a - b",
            "}",
            "f<T: m.ord>(x: T) = x",
        ],
    );
}

#[test]
fn keeps_the_type_parameters_of_a_parametric_instance() {
    formats_to(
        &["instance<T:orderable> orderable<Array<T>> { compare(a,b)=0 }"],
        &[
            "instance<T: orderable> orderable<Array<T>> {",
            "  compare(a, b) = 0",
            "}",
        ],
    );
}

#[test]
fn keeps_the_type_parameters_of_a_lambda() {
    formats_to(
        &["ident = \\<T>(x:T):T->x"],
        &["ident = \\<T>(x: T): T -> x"],
    );
}

#[test]
fn keeps_how_literals_are_spelt() {
    unchanged(&["x = ['raw \\n', \"a\\tb #{1.50}\", 1.50, 007]"]);
}

#[test]
fn keeps_parentheses_and_never_writes_for_two() {
    formats_to(
        &["a = (1 + 2) * ((3))", "b = ! !true", "c = (f)(1).x"],
        &["a = (1 + 2) * ((3))", "b = ! !true", "c = (f)(1).x"],
    );
}

// line breaks

#[test]
fn puts_every_statement_of_a_block_on_its_own_line() {
    formats_to(
        &["f() = do { a = 1; b = 2;  a }"],
        &["f() = do {", "  a = 1", "  b = 2", "  a", "}"],
    );
}

#[test]
fn keeps_a_one_statement_block_on_one_line_when_the_source_does() {
    unchanged(&["f(x: Bool) = if (x) { 1 } else { 2 }"]);
}

#[test]
fn joins_else_catch_and_finally_to_the_closing_brace() {
    formats_to(
        &["f(x: Bool) = if (x) {", "  1", "}", "else {", "  2", "}"],
        &["f(x: Bool) = if (x) {", "  1", "} else {", "  2", "}"],
    );
}

#[test]
fn breaks_a_refinement_before_and_after_its_where_where_the_source_does() {
    unchanged(&[
        "type Config = Record<kind: String, path: String>",
        "  where it.kind == \"file\"",
        "    && length(it.path) > 0",
        "type Positive = Number where",
        "  it > 0",
        "type Small = Number where it < 10",
    ]);
    formats_to(
        &["type Small = Number", "    where   it < 10"],
        &["type Small = Number", "  where it < 10"],
    );
}

#[test]
fn keeps_where_and_breaks_an_assumed_refinement_where_the_source_does() {
    unchanged(&[
        "type Config = Record<kind: String, path: String>",
        "  where!! it.kind == \"file\"",
        "    && length(it.path) > 0",
        "type Positive = Number where!!",
        "  it > 0",
        "type Small = Number where!! it < 10",
        "f(x: Number where!! it > 0, --n: Number where!! it > 1 = 2): Number where!! it > 0 = x",
    ]);
    formats_to(
        &["type Small = Number", "    where!!   it < 10"],
        &["type Small = Number", "  where!! it < 10"],
    );
}

#[test]
fn writes_where_with_a_space_as_where() {
    formats_to(
        &["type Small = Number where !! it < 10"],
        &["type Small = Number where!! it < 10"],
    );
}

#[test]
fn breaks_a_list_where_the_source_breaks_it() {
    unchanged(&[
        "x = run(image,",
        "  env = {},",
        "  init = true",
        ")",
        "y = [",
        "  1, 2,",
        "  3",
        "]",
        "z = f(1, do {",
        "  2",
        "})",
    ]);
}

#[test]
fn indents_a_lists_items() {
    formats_to(&["x = [", "1,", "        2]"], &["x = [", "  1,", "  2]"]);
}

#[test]
fn keeps_a_break_after_and_around_an_operator() {
    unchanged(&[
        "x =",
        "  1",
        "y = a",
        "  |> b",
        "  |> c",
        "z(): String =",
        "  a",
        "  |> b",
        "w = c",
        "  ? 1",
        "  : 2",
    ]);
}

#[test]
fn leaves_a_pipeline_that_starts_a_statement_where_it_starts() {
    unchanged(&[
        "f() = do {",
        "  xs",
        "  |> sort",
        "  |> \\(ys: Array<String>) -> map(ys, g)",
        "  |> unique",
        "}",
    ]);
}

#[test]
fn keeps_one_blank_line_of_several() {
    formats_to(
        &["a = 1", "", "", "", "b = 2", "c = 3"],
        &["a = 1", "", "b = 2", "c = 3"],
    );
}

#[test]
fn keeps_the_case_arms_the_source_lines_up_lined_up_and_lines_up_no_others() {
    unchanged(&[
        "f(x: Any) = case (x) {",
        "  Null   -> 1",
        "  String -> 2",
        "  else   -> 3",
        "}",
    ]);
    formats_to(
        &[
            "f(x: Any) = case (x) {",
            "  Null -> 1",
            "  String  -> 2",
            "}",
        ],
        &[
            "f(x: Any) = case (x) {",
            "  Null -> 1",
            "  String -> 2",
            "}",
        ],
    );
}

// comments

#[test]
fn keeps_comments_above_and_beside_declarations_statements_and_items() {
    unchanged(&[
        "// header",
        "",
        "// doc",
        "// @param x  the x",
        "f(x: Number) = do { // the body",
        "  // before",
        "  y = x // beside",
        "  /* block */",
        "  [",
        "    1, // one",
        "    2  // two",
        "    // the end",
        "  ]",
        "}",
        "// trailing",
    ]);
}

#[test]
fn keeps_the_space_before_a_comment_that_ends_a_line() {
    unchanged(&[
        "f() = do {",
        "  a = 1      // one",
        "  bb = 22    // two",
        "  a",
        "}",
    ]);
}

#[test]
fn copies_an_item_whose_comment_has_no_place_of_its_own_as_written() {
    formats_to(
        &["x  = // why", "    1", "y  =  2"],
        &["x  = // why", "    1", "y = 2"],
    );
}

// commands

#[test]
fn copies_the_command_string_as_written() {
    unchanged(&["f() = $[#local]   echo  'a  b'   #{1}  // not a comment"]);
}

#[test]
fn formats_the_environment_of_a_command() {
    formats_to(
        &["f() = $*[ #alpine:3.22.2{network:\"none\"} ] echo hi"],
        &["f() = $*[#alpine:3.22.2{ network: \"none\" }] echo hi"],
    );
}

#[test]
fn formats_the_holes_of_a_command_and_leaves_the_text_around_them() {
    formats_to(
        &["f(xs: Array<String>) = $ echo  #{ xs|>join(\" \") }  #!{xs[0]}"],
        &["f(xs: Array<String>) = $ echo  #{xs |> join(\" \")}  #!{xs[0]}"],
    );
}

#[test]
fn copies_a_hole_whose_formatting_would_break_its_line() {
    unchanged(&["x = $ echo #{try { 1 } finally { null; null }}"]);
}

#[test]
fn keeps_a_commands_line_to_itself() {
    unchanged(&["xs = [", "  $ ls", "]"]);
}

#[test]
fn lets_a_braced_command_share_its_line_with_one_space_inside_its_braces() {
    unchanged(&["xs = [${ ls }, $[#local] { pwd } |> trim]"]);
    formats_to(
        &["xs = [  ${ls}  ,${  pwd   }]"],
        &["xs = [${ ls }, ${ pwd }]"],
    );
}

#[test]
fn pads_a_braced_command_that_starts_or_ends_with_a_hole() {
    formats_to(
        &[
            "f(c: String) = ${#{c}}",
            "g(c: String) = ${echo #{${echo #{c}}}}",
        ],
        &[
            "f(c: String) = ${ #{c} }",
            "g(c: String) = ${ echo #{${ echo #{c} }} }",
        ],
    );
}

#[test]
fn counts_the_braces_in_a_braced_command_and_pads_only_its_own() {
    formats_to(
        &["f() = ${awk '{print $1}' f}", "g() = ${echo \\}}"],
        &["f() = ${ awk '{print $1}' f }", "g() = ${ echo \\} }"],
    );
}

#[test]
fn leaves_the_braces_of_a_braced_command_that_ends_in_an_escaped_space() {
    unchanged(&["f() = ${echo a\\ }"]);
}

#[test]
fn puts_a_command_string_written_after_its_head_one_level_deeper() {
    formats_to(
        &["f() = $[#local]", "        ls -l"],
        &["f() = $[#local]", "  ls -l"],
    );
    formats_to(
        &[
            "g() = do {",
            "  x = $2   ",
            "      echo #{ 1 } \\",
            "  b",
            "  x",
            "}",
        ],
        &[
            "g() = do {",
            "  x = $2",
            "    echo #{1} \\",
            "  b",
            "  x",
            "}",
        ],
    );
}

#[test]
fn copies_the_lines_of_a_braced_command_as_written() {
    unchanged(&["f() = ${", "  ls |", "    sort", "} |> trim"]);
}

// trailing commas and signature lines

#[test]
fn keeps_a_trailing_comma_before_a_closing_bracket_on_its_own_line_and() {
    unchanged(&["xs = [", "  1,", "  2,", "]"]);
    formats_to(
        &["xs = [1, 2,]", "f(a: Number,) = g(a,)"],
        &["xs = [1, 2]", "f(a: Number) = g(a)"],
    );
    unchanged(&["type R = Record<", "  a: Number,", ">"]);
}

#[test]
fn keeps_a_within_and_an_that_begin_a_line() {
    unchanged(&["f(): Number", "  within { outbound: false }", "  = 1"]);
    formats_to(
        &[
            "f(v: Number): Number",
            "      where it > v",
            "    =   v + 1",
        ],
        &["f(v: Number): Number", "  where it > v", "  = v + 1"],
    );
    unchanged(&["x: Number", "  within { outbound: false } =", "  1"]);
}

// errors

#[test]
fn reports_a_syntax_error_instead_of_formatting() {
    assert!(matches!(fmt(&["x = "]), Err(FormatError::Syntax(_))));
}

// comments the formatter moves (spec 11.11)

/// A call whose last argument is a lambda opening a block, with a
/// comment after the brace.
const LAMBDA_ARGUMENT: &str = "f() = g(1, \\(x) -> do {  // note\n  x\n})\n";

#[test]
fn keeps_a_trailing_comment_on_the_line_of_the_lambda_it_follows() {
    let out = format_source("main.lask", LAMBDA_ARGUMENT).unwrap();
    assert_eq!(out, LAMBDA_ARGUMENT);
}

#[test]
fn formats_that_call_to_a_fixed_point() {
    let once = format_source("main.lask", LAMBDA_ARGUMENT).unwrap();
    assert_eq!(format_source("main.lask", &once).unwrap(), once);
}
