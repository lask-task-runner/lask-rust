//! The data formats by themselves (spec 13.1, 15.8).

use std::fmt::Debug;

use lask_eval::format::{decode, encode};
use lask_eval::value::{Failure, Value};
use lask_syntax::code::ErrorCode;

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::record(fields)
}

fn array<const N: usize>(items: [Value; N]) -> Value {
    Value::from(items.to_vec())
}

fn number(text: &str) -> Value {
    Value::Number(text.parse().unwrap())
}

/// A value written in a format and read back.
fn round_trip(format: &str, value: &Value) -> Result<Value, Failure> {
    decode(format, &encode(format, value)?)
}

#[track_caller]
fn refuses<T: Debug>(result: Result<T, Failure>, code: ErrorCode) {
    assert_eq!(result.unwrap_err().code, Some(code));
}

// json (spec 13.1, 15.8)

#[test]
fn refuses_an_object_that_has_a_key_twice_at_any_depth() {
    for text in [
        r#"{"a":1,"a":1}"#,
        r#"[0,{"b":{"c":[],"d":{},"c":2}}]"#,
        r#"{"a":{"x":1},"\u0061":2}"#,
    ] {
        refuses(decode("json", text), ErrorCode::IoDataDecode);
    }
}

#[test]
fn takes_the_same_key_in_different_objects() {
    assert_eq!(
        decode("json", r#"{"a":{"a":1},"b":[{"a":2},{"a":3}]}"#).unwrap(),
        object([
            ("a", object([("a", number("1"))])),
            (
                "b",
                array([object([("a", number("2"))]), object([("a", number("3"))])])
            )
        ])
    );
}

// yaml (spec 15.8)

#[test]
fn decodes_scalars_by_the_same_rules_as_json() {
    assert_eq!(
        decode(
            "yaml",
            r"name: lask
port: 8080
debug: true
"
        )
        .unwrap(),
        object([
            ("name", "lask".into()),
            ("port", number("8080")),
            ("debug", Value::Bool(true))
        ])
    );
}

#[test]
fn decodes_nested_structure() {
    assert_eq!(
        decode(
            "yaml",
            r"outer:
  inner:
    - 1
    - 2
"
        )
        .unwrap(),
        object([(
            "outer",
            object([("inner", array([number("1"), number("2")]))])
        )])
    );
}

#[test]
fn round_trips_through_encode() {
    let v = object([("a", "x".into()), ("b", number("2"))]);
    assert_eq!(round_trip("yaml", &v).unwrap(), v);
}

#[test]
fn reports_malformed_input_as_e_io_data_decode() {
    refuses(
        decode(
            "yaml",
            r"a:
- b
  c: d
",
        ),
        ErrorCode::IoDataDecode,
    );
}

// toml

#[test]
fn decodes_a_table() {
    assert_eq!(
        decode(
            "toml",
            r#"name = "lask"
port = 8080
"#
        )
        .unwrap(),
        object([("name", "lask".into()), ("port", number("8080"))])
    );
}

#[test]
fn decodes_a_nested_table_and_an_array() {
    assert_eq!(
        decode(
            "toml",
            r#"[server]
hosts = ["a", "b"]
"#
        )
        .unwrap(),
        object([(
            "server",
            object([("hosts", array(["a".into(), "b".into()]))])
        )])
    );
}

#[test]
fn toml_round_trips_through_encode() {
    let v = object([("name", "lask".into()), ("port", number("8080"))]);
    assert_eq!(round_trip("toml", &v).unwrap(), v);
}

#[test]
fn writes_a_whole_number_of_64_bits_exactly_past_what_a_double_holds() {
    let v = object([("id", number("9007199254740993")), ("ratio", number("0.5"))]);
    assert_eq!(round_trip("toml", &v).unwrap(), v);
}

#[test]
fn refuses_a_top_level_that_is_not_an_object() {
    refuses(
        encode("toml", &array([number("1")])),
        ErrorCode::RuntimeValue,
    );
}

#[test]
fn toml_reports_malformed_input_as_e_io_data_decode() {
    refuses(decode("toml", "= 1\n"), ErrorCode::IoDataDecode);
}

// csv

#[test]
fn uses_the_first_row_as_the_header_and_every_value_as_a_string() {
    assert_eq!(
        decode(
            "csv",
            r"name,port
lask,8080
"
        )
        .unwrap(),
        array([object([("name", "lask".into()), ("port", "8080".into())])])
    );
}

#[test]
fn honours_quoted_cells_containing_separators_and_newlines() {
    assert_eq!(
        decode(
            "csv",
            r#"a,b
"x,y","line1
line2"
"#
        )
        .unwrap(),
        array([object([("a", "x,y".into()), ("b", "line1\nline2".into())])])
    );
}

#[test]
fn unescapes_a_doubled_quote() {
    assert_eq!(
        decode(
            "csv",
            r#"a
"say ""hi"""
"#
        )
        .unwrap(),
        array([object([("a", r#"say "hi""#.into())])])
    );
}

#[test]
fn encodes_with_a_header_and_quotes_what_needs_it() {
    assert_eq!(
        encode(
            "csv",
            &array([object([("a", "x,y".into()), ("b", number("1"))])])
        )
        .unwrap(),
        r#"a,b
"x,y",1
"#
    );
}

#[test]
fn refuses_rows_whose_fields_disagree() {
    refuses(
        encode(
            "csv",
            &array([object([("a", "1".into())]), object([("b", "2".into())])]),
        ),
        ErrorCode::RuntimeValue,
    );
}

#[test]
fn decodes_empty_input_as_an_empty_array() {
    assert_eq!(decode("csv", "").unwrap(), array([]));
}

// dotenv

#[test]
fn decodes_name_value_lines() {
    assert_eq!(
        decode(
            "dotenv",
            r"A=1
B=two
"
        )
        .unwrap(),
        object([("A", "1".into()), ("B", "two".into())])
    );
}

#[test]
fn ignores_blank_lines_and_comments() {
    assert_eq!(
        decode(
            "dotenv",
            r"
# a comment
A=1
"
        )
        .unwrap(),
        object([("A", "1".into())])
    );
}

#[test]
fn strips_one_layer_of_quoting() {
    assert_eq!(
        decode(
            "dotenv",
            r#"A="a b"
B='c d'
"#
        )
        .unwrap(),
        object([("A", "a b".into()), ("B", "c d".into())])
    );
}

#[test]
fn keeps_a_value_containing_intact() {
    assert_eq!(
        decode("dotenv", "URL=postgres://h/db?a=b\n").unwrap(),
        object([("URL", "postgres://h/db?a=b".into())])
    );
}

#[test]
fn encodes_quoting_a_value_that_needs_it() {
    assert_eq!(
        encode("dotenv", &object([("A", "a b".into()), ("B", "c".into())])).unwrap(),
        r"A='a b'
B=c
"
    );
}

#[test]
fn refuses_a_non_string_value() {
    refuses(
        encode("dotenv", &object([("A", number("1"))])),
        ErrorCode::RuntimeValue,
    );
}

// unsupported formats

#[test]
fn are_rejected_by_both_directions() {
    refuses(encode("xml", &object([])), ErrorCode::IoDataDecode);
    refuses(decode("xml", "<a/>"), ErrorCode::IoDataDecode);
}
