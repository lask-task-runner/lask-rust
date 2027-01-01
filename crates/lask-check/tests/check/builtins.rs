//! The list of the built-in symbols.

use lask_check::builtins;

#[test]
fn every_builtin_is_documented() {
    for (name, builtin) in builtins::all() {
        assert!(!builtin.paragraphs.is_empty(), "{name}");
        assert!(builtin.section.contains('.'), "{name}");
    }
}

#[test]
fn only_stdin_is_no_function() {
    let values = builtins::all().iter().filter(|(_, b)| b.scheme().is_none());
    let values: Vec<&str> = values.map(|(n, _)| *n).collect();
    assert_eq!(values, [builtins::STDIN]);
}

#[test]
fn signatures_are_read() {
    let shown = |name: &str| builtins::scheme(name).unwrap().function_type().to_string();
    assert_eq!(shown("uuid"), "Function<String>");
    assert_eq!(
        shown("entries"),
        "Function<Map<K, T>, Array<Record<key: K, value: T>>>"
    );
    assert_eq!(
        shown("fail"),
        "Function<Record<code: Number, message: String>, T>"
    );
    let bounds = &builtins::scheme("sort_by").unwrap().bounds;
    assert_eq!(bounds["U"].to_string(), "orderable");
}
