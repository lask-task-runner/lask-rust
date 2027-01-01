//! Every independent error is reported, and none that only follows from
//! another (spec 14.3).

use lask_check::loader::InMemory;
use lask_compile::compile;
use lask_syntax::code::ErrorCode::{self, *};

/// The file, line and code of each error, in the order reported.
fn errors_in(files: &[(&str, &str)]) -> Vec<(String, u32, ErrorCode)> {
    let errors = compile(&InMemory::new(files.iter().copied()), "main.lask").err();
    let errors = errors.unwrap_or_default().into_iter();
    errors
        .map(|d| {
            let (file, at) = (d.span.file().unwrap(), d.span.start().unwrap());
            (file.to_string(), at.line, d.code)
        })
        .collect()
}

#[track_caller]
fn reports(source: &str, expected: &[(u32, ErrorCode)]) {
    let errors = errors_in(&[("main.lask", source)]).into_iter();
    let errors: Vec<(u32, ErrorCode)> = errors.map(|(_, line, code)| (line, code)).collect();
    assert_eq!(errors, expected);
}

fn in_files(expected: &[(&str, u32, ErrorCode)]) -> Vec<(String, u32, ErrorCode)> {
    let expected = expected.iter();
    expected.map(|(f, l, c)| (f.to_string(), *l, *c)).collect()
}

// Type errors.

#[test]
fn in_each_declaration() {
    reports(
        "a(): Number = \"s\"\nb(): String = 1\n",
        &[(1, TypeMismatch), (2, TypeMismatch)],
    );
}

#[test]
fn only_the_first_within_a_declaration() {
    reports(
        "a(): Number = do {\n  x: Number = \"s\"\n  y: String = 1\n  x\n}\n",
        &[(2, TypeMismatch)],
    );
}

#[test]
fn a_use_of_a_failed_declaration_is_checked_against_its_annotations() {
    reports(
        "a(): Number = \"s\"\nb() = a() + 1\nc(): String = a()\n",
        &[(1, TypeMismatch), (3, TypeMismatch)],
    );
}

#[test]
fn a_failed_declaration_keeps_keyword_parameters_its_annotations_say_all_of() {
    reports(
        "f(x: Number, --k: String = \"a\"): Number = \"s\"\ng() = f(1, k = \"b\")\nh(): String = f(2)\n",
        &[(1, TypeMismatch), (3, TypeMismatch)],
    );
}

#[test]
fn nothing_more_about_a_failed_declaration_without_a_return_type() {
    reports(
        "a() = 1 + \"s\"\nb(): String = a()\nc(): String = 1\n",
        &[(1, TypeMismatch), (3, TypeMismatch)],
    );
}

#[test]
fn nothing_more_about_a_failed_declaration_with_an_unannotated_keyword_parameter() {
    reports(
        "f(--k = \"a\"): Number = \"s\"\ng(): String = f(k = \"b\")\n",
        &[(1, TypeMismatch)],
    );
}

#[test]
fn nothing_more_about_a_failed_type_alias() {
    reports(
        "type P = Record<a: Number, a: String>\nx: P = { a: 1 }\ny: String = 1\n",
        &[(1, TypeFieldDuplicate), (3, TypeMismatch)],
    );
}

#[test]
fn nothing_more_about_a_command_whose_declaration_failed() {
    reports(
        "command { \"go\" } on 1\ng() = $ go build\nh(): String = 1\n",
        &[(1, TypeCommandEnv), (3, TypeMismatch)],
    );
}

#[test]
fn an_error_that_a_recursive_reference_causes_is_kept() {
    reports("a() = b()\nb() = a()\n", &[(1, TypeMismatch)]);
}

#[test]
fn of_every_module_in_file_order() {
    let errors = errors_in(&[
        (
            "main.lask",
            "import { f, g } from \"./lib.lask\"\nx(): String = f()\ny() = g()\n",
        ),
        (
            "lib.lask",
            "export f(): Number = \"s\"\nexport g() = 1 + \"s\"\n",
        ),
    ]);
    let expected = in_files(&[
        ("lib.lask", 1, TypeMismatch),
        ("lib.lask", 2, TypeMismatch),
        ("main.lask", 2, TypeMismatch),
    ]);
    assert_eq!(errors, expected);
}

// Name errors.

#[test]
fn declarations_without_a_name_error_are_type_checked() {
    reports(
        "a() = nope\nb(): String = 1\nc() = undefined_too\n",
        &[(1, NameUndefined), (2, TypeMismatch), (3, NameUndefined)],
    );
}

#[test]
fn nothing_more_about_a_declaration_with_a_name_error() {
    reports("a() = nope\nb(): String = a()\n", &[(1, NameUndefined)]);
}

#[test]
fn nothing_more_about_a_name_that_an_import_could_not_bind() {
    let errors = errors_in(&[
        (
            "main.lask",
            "import { nope, ok } from \"./lib.lask\"\nx() = nope()\ny(): String = ok()\n",
        ),
        ("lib.lask", "export ok(): Number = 1\n"),
    ]);
    let expected = in_files(&[
        ("main.lask", 1, NameUndefined),
        ("main.lask", 3, TypeMismatch),
    ]);
    assert_eq!(errors, expected);
}

#[test]
fn nothing_more_about_a_type_alias_with_a_name_error() {
    reports(
        "type T = Nope\nx: T = 1\ny: String = 1\n",
        &[(1, NameUndefined), (3, TypeMismatch)],
    );
}

// Syntax errors.

#[test]
fn a_syntax_error_in_each_declaration_and_nothing_of_the_later_stages() {
    reports(
        "a = 1 2\nb: String = 1\nc = = 4\nd = 5\n",
        &[(1, SyntaxUnexpectedToken), (3, SyntaxUnexpectedToken)],
    );
}

#[test]
fn only_the_first_lexical_error() {
    reports("a = 1 @ 2\nb = 3 @ 4\n", &[(1, SyntaxUnexpectedToken)]);
}

#[test]
fn goes_on_at_the_next_declaration_after_a_bracket_never_closed() {
    reports(
        "a() = (1 +\nb(): String = 1\nc() = ]\n",
        &[(2, SyntaxUnexpectedToken), (3, SyntaxUnexpectedToken)],
    );
}
