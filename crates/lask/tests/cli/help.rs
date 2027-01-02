//! Help display (spec 11.6).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

const SRC: &str = r#"// Build the project.
//
// The long form of the description.
//
// @param target   Build target name.
// @param out_dir  Where the artifact goes.
// @return The artifact path.
// @example lask run build release
build(target: String, --out_dir: String = "dist"): String =
  concat(target, out_dir)

// Run the tests.
test(): String = "ok"

// Internal.
//
// @hidden
scratch(): String = "x"

deploy(host: String, --token!!: String = "s3cret"): String = concat(host, token)
"#;

#[test]
fn prints_the_signature_docs_and_defaults_on_stdout_with_exit_0() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("run build --help");
    assert_eq!(r.code, 0);
    assert_eq!(r.err, "");
    assert_contains!(r.out, "build - Build the project.");
    assert_contains!(r.out, "lask run build <target> [--out-dir <String>]");
    assert_contains!(r.out, "The long form of the description.");
    assert_contains!(r.out, "--out-dir : String = \"dist\"");
    assert_contains!(r.out, "Build target name.");
    assert_contains!(r.out, "The artifact path.");
    assert_contains!(r.out, "lask run build release");
    assert_contains!(r.out, "Defined at main.lask:9");
}

#[test]
fn names_the_invoked_subcommand_in_the_usage_line() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("eval build --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "lask eval build <target>");
}

#[test]
fn never_reveals_the_default_of_a_secret_parameter() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("run deploy --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "--token : String = <secret>");
    assert_lacks!(r.out, "s3cret");
}

#[test]
fn lists_the_modules_functions_excluding_hidden_ones() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("run --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "Functions in main.lask:");
    assert_contains!(r.out, "build   Build the project.");
    assert_contains!(r.out, "test    Run the tests.");
    assert_lacks!(r.out, "scratch");
}

#[test]
fn keeps_the_underscore_that_leads_a_name_so_that_what_it_shows_can_be() {
    let dir = project(&[(
        "main.lask",
        r#"// Build.
_build_all(--_dry_run = false, --out_dir = "dist"): String = "b #{out_dir}"
"#,
    )]);
    let l = dir.lask("run --help");
    assert_contains!(l.out, "_build-all  Build.");
    let h = dir.lask("run _build-all --help");
    assert_contains!(
        h.out,
        "lask run _build-all [--_dry-run] [--out-dir <String>]"
    );
    let r = dir.lask("eval _build-all --_dry-run --out-dir x");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "\"b x\"\n");
}

#[test]
fn shows_the_environments_a_function_uses_as_envs_list_does() {
    let dir = project(&[
        (
            "main.lask",
            r"both(): String = do {
  $[#golang:1.22] go version
  $[#./infra/builder.Dockerfile] make
  $[#local] uname
}
",
        ),
        ("infra/builder.Dockerfile", "FROM alpine:3.22.2\n"),
    ]);
    let t = dir.lask("run both --help");
    assert_contains!(
        t.out,
        r"Environments:
  #local                       local
  #./infra/builder.Dockerfile  recipe
  #golang:1.22                 registry
"
    );
    let j = dir.lask("run --output json both --help");
    assert_contains!(
        j.out,
        "\"environments\":[{\"environment\":\"#local\",\"kind\":\"local\"},{\"environment\":\"#./infra/builder.Dockerfile\",\"kind\":\"recipe\"},{\"environment\":\"#golang:1.22\",\"kind\":\"registry\"}]"
    );
}

#[test]
fn lists_functions_only_and_gives_no_help_on_a_plain_value_binding() {
    let dir = project(&[("main.lask", &*format!("out_dir = \"dist\"\n{}", SRC))]);
    let l = dir.lask("run --help");
    assert!(!l.out.contains("out_dir "), "{l:?}");
    let v = dir.lask("run out_dir --help");
    assert_eq!(v.code, 4);
    assert_contains!(v.err, "'out_dir' is a value, not a function");
}

#[test]
fn calls_functions_only_wherever_a_subcommand_takes_a_function_name() {
    let dir = project(&[(
        "main.lask",
        r#"version = "1.0"
inc = \(x: Number) -> x + 1
show(): String = version
internal hidden(): String = "h"
"#,
    )]);
    let refused = [
        ("eval version", "'version' is a value, not a function"),
        ("envs list version", "'version' is a value, not a function"),
        (
            "secrets list version",
            "'version' is a value, not a function",
        ),
        // An internal declaration is none, for envs as for run.
        ("envs list hidden", "'hidden' is internal"),
    ];
    for (args, said) in refused {
        let r = dir.lask(args);
        assert_eq!(r.code, 4, "{args}");
        assert_contains!(r.err, said);
    }
    assert_eq!(dir.lask("eval inc 2").out, "3\n");
    assert_eq!(dir.lask("eval show").out, "\"1.0\"\n");
}

#[test]
fn wins_over_argument_binding_errors() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("run build --nosuch 1 --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "lask run build <target>");
}

#[test]
fn passes_a_literal_help_to_the_function_after() {
    let dir = project(&[("main.lask", "id1(a: String): String = a\n")]);
    let r = dir.lask("eval id1 -- --help");
    assert_eq!(r, ran(0, "\"--help\"\n", ""));
}

#[test]
fn reports_an_unknown_function_as_a_usage_error_exit_4() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("run buidl --help");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "E-CLI-USAGE");
    assert_contains!(r.err, "did you mean 'build'?");
}

#[test]
fn still_prints_help_when_the_module_does_not_type_check() {
    let dir = project(&[(
        "main.lask",
        &*format!(
            r#"{}
broken(): Number = "not a number"
"#,
            SRC
        ),
    )]);
    let r = dir.lask("run build --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "lask run build <target>");
    assert_contains!(r.err, "E-TYPE");
}

#[test]
fn shows_the_annotated_types_of_a_declaration_that_does_not_elaborate() {
    let dir = project(&[(
        "main.lask",
        "bad(n: Number, ...xs: Array<String>, --k: Bool = true): String = n + nope\n",
    )]);
    let r = dir.lask("run bad --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "n : Number");
    assert_contains!(r.out, "xs : Array<String>");
    assert_contains!(r.out, "--k : Bool = true");
    assert_contains!(r.out, "Returns:\n  String");
    assert_contains!(r.err, "E-NAME-UNDEFINED");
}

#[test]
fn exits_1_when_the_module_cannot_be_parsed() {
    let dir = project(&[("main.lask", "build( = \n")]);
    let r = dir.lask("run build --help");
    assert_eq!(r.code, 1);
    assert_eq!(r.out, "");
}

#[test]
fn still_shows_the_option_help_when_the_module_cannot_be_parsed() {
    let dir = project(&[("main.lask", "build( = \n")]);
    let r = dir.lask("run --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "Usage: lask run");
    assert_lacks!(r.out, "Functions in");
}

#[test]
fn reports_the_same_information_as_json_under_output_json() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("run --output json build --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "\"kind\":\"function-help\"");
    assert_contains!(r.out, "\"name\":\"out_dir\"");
    assert_contains!(r.out, "\"kind\":\"keyword\"");
    assert_contains!(
        r.out,
        "\"returns\":{\"doc\":\"The artifact path.\",\"type\":\"String\"}"
    );
    let l = dir.lask("run --output json --help");
    assert_contains!(l.out, "\"kind\":\"function-list\"");
    assert_contains!(l.out, "\"signature\":\"test(): String\"");
}
