//! Where a correction is offered for a name that did not resolve (spec
//! 14.3). How the candidates are chosen is tested in `lask-syntax`.

use lask_syntax::code::ErrorCode;

use crate::support::{Files, elab};

/// The suggestions of each diagnostic of a program.
#[track_caller]
fn suggestions(files: Files, expected: &[(ErrorCode, &[&str])]) {
    let found = elab(files).err().unwrap_or_default();
    let found: Vec<(ErrorCode, Vec<&str>)> = found
        .iter()
        .map(|d| (d.code, d.suggestions.iter().map(|s| &**s).collect()))
        .collect();
    let expected: Vec<_> = expected.iter().map(|(c, s)| (*c, s.to_vec())).collect();
    assert_eq!(found, expected);
}

#[track_caller]
fn suggests(src: &str, code: ErrorCode, expected: &[&str]) {
    suggestions(&[("main.lask", src)], &[(code, expected)]);
}

// where suggestions are offered

#[test]
fn an_undefined_name_top_level_declarations() {
    suggests(
        r#"hello = "hi"
main() = helo"#,
        ErrorCode::NameUndefined,
        &["hello"],
    );
}

#[test]
fn an_undefined_name_locals_and_parameters() {
    suggestions(
        &[(
            "main.lask",
            r"f(count: Number) = do {
  total = 1
  cuont + totl
}",
        )],
        &[
            (ErrorCode::NameUndefined, &["count"][..]),
            (ErrorCode::NameUndefined, &["total"][..]),
        ],
    );
}

#[test]
fn an_undefined_name_builtins() {
    suggests(
        "main() = lenght([1])",
        ErrorCode::NameUndefined,
        &["length"],
    );
}

#[test]
fn an_undefined_name_imported_names() {
    suggestions(
        &[
            (
                "main.lask",
                r#"import { python_version } from "./tools.lask"
main() = python_versoin()"#,
            ),
            ("tools.lask", r#"python_version() = "3""#),
        ],
        &[(ErrorCode::NameUndefined, &["python_version"][..])],
    );
}

#[test]
fn a_member_of_a_namespace_import() {
    suggestions(
        &[
            (
                "main.lask",
                r#"import * as tools from "./tools.lask"
main() = tools.pyhton()"#,
            ),
            (
                "tools.lask",
                r#"python() = "3"
internal pythno() = "2""#,
            ),
        ],
        &[(ErrorCode::NameUndefined, &["python"][..])],
    );
}

#[test]
fn a_name_a_named_import_asks_for() {
    suggestions(
        &[
            (
                "main.lask",
                r#"import { pyhton } from "./tools.lask"
main() = 1"#,
            ),
            ("tools.lask", r#"python() = "3""#),
        ],
        &[(ErrorCode::NameUndefined, &["python"][..])],
    );
}

#[test]
fn an_undefined_type_aliases_and_builtin_types() {
    suggests(r#"x: Strng = "a""#, ErrorCode::NameUndefined, &["String"]);
    suggests(
        r#"type Config = Record<name: String>
y: Confg = {name: "a"}"#,
        ErrorCode::NameUndefined,
        &["Config"],
    );
}

#[test]
fn a_command_word_that_is_not_declared() {
    suggests(
        r#"command { "python" } on #local
main() = $ pyhton -V"#,
        ErrorCode::TypeCommandNoEnv,
        &["python"],
    );
}

#[test]
fn an_unknown_keyword_argument() {
    suggests(
        "hello(--dry_run: Bool = false) = 1\nmain() = hello(dry_rnu = true)",
        ErrorCode::TypeKeyword,
        &["dry_run"],
    );
}

#[test]
fn a_record_field() {
    suggests(
        r#"main() = do {
  r = {name: "a", age: 3}
  r.nmae
}"#,
        ErrorCode::TypeAccess,
        &["name"],
    );
    suggests(
        r#"main() = do {
  r = {name: "a", age: 3}
  r["nmae"]
}"#,
        ErrorCode::TypeAccess,
        &["name"],
    );
}

#[test]
fn an_unknown_image_or_run_option() {
    suggests(
        r#"main() = #alpine:3.20(platfrom = "x")"#,
        ErrorCode::TypeEnvConstruct,
        &["platform"],
    );
    suggests(
        r#"main() = #alpine:3.20{memroy: "4g"}"#,
        ErrorCode::TypeEnvConstruct,
        &["memory"],
    );
}

#[test]
fn nothing_when_no_name_is_close() {
    suggests("main() = zzzzzz", ErrorCode::NameUndefined, &[]);
}

#[test]
fn several_candidates_closest_first_then_by_name() {
    suggests(
        r"x = ma([1], \(v: Number) -> v)",
        ErrorCode::NameUndefined,
        &["map", "max"],
    );
}

#[test]
fn an_undefined_name_the_reserved_identifier_stdin() {
    suggests("f() = stdn", ErrorCode::NameUndefined, &["stdin"]);
}

#[test]
fn an_undefined_type_built_in_type_aliases() {
    suggests(
        r#"x: Eror = {code: 1, message: "a"}"#,
        ErrorCode::NameUndefined,
        &["Error"],
    );
}

#[test]
fn a_qualified_type_the_public_type_aliases_of_the_namespaces_module() {
    suggestions(
        &[
            (
                "main.lask",
                r#"import * as m from "./lib.lask"
x: m.Confg = {name: "a"}"#,
            ),
            (
                "lib.lask",
                "type Config = Record<name: String>\ninternal type Confgi = Number",
            ),
        ],
        &[(ErrorCode::NameUndefined, &["Config"][..])],
    );
}

#[test]
fn a_command_word_an_import_asks_for_the_modules_exported_words() {
    suggestions(
        &[
            (
                "main.lask",
                r#"import command { "pyhton" } from "./lib.lask"
x = 1"#,
            ),
            ("lib.lask", r#"command { "python" } on #local"#),
        ],
        &[(ErrorCode::NameUndefined, &["python"][..])],
    );
}

#[test]
fn a_member_of_a_re_exported_namespace_and_a_namespace_of_a_module() {
    const LIB: [(&str, &str); 2] = [
        ("lib.lask", r#"export * as ns from "./inner.lask""#),
        ("inner.lask", "hello() = 1"),
    ];
    suggestions(
        &[
            (
                "main.lask",
                r#"import * as m from "./lib.lask"
x = m.ns.helo()"#,
            ),
            LIB[0],
            LIB[1],
        ],
        &[(ErrorCode::NameUndefined, &["hello"][..])],
    );
    suggestions(
        &[
            (
                "main.lask",
                r#"import * as m from "./lib.lask"
x = m.nss.hello()"#,
            ),
            LIB[0],
            LIB[1],
        ],
        &[(ErrorCode::NameUndefined, &["ns"][..])],
    );
}

#[test]
fn a_keyword_argument_of_a_function_reached_through_a_namespace() {
    suggestions(
        &[
            (
                "main.lask",
                r#"import * as m from "./lib.lask"
x = m.greet("a", prefx = "yo")"#,
            ),
            (
                "lib.lask",
                r#"greet(name: String, --prefix: String = "hi") = concat(prefix, name)"#,
            ),
        ],
        &[(ErrorCode::TypeKeyword, &["prefix"][..])],
    );
}

#[test]
fn an_optional_record_field() {
    suggests(
        "r: Record<name?: String> = {}\nx = r.nmae",
        ErrorCode::TypeAccess,
        &["name"],
    );
}
