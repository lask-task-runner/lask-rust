//! lask cmd (spec 11.8).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

const PROJ: &[(&str, &str)] = &[(
    "main.lask",
    r#"command { "echo", "printf", "false" } on #local

hello() = $ echo hi
"#,
)];

/// A project with these commands. Its `printf` is that of the shell: the
/// programs of that name differ in what they make of `--` and `--help`.
fn declared() -> Folder {
    let dir = project(PROJ);
    dir.script("bin/printf", "printf \"$@\"\n");
    dir.programs_in("bin")
}

#[test]
fn runs_a_declared_command_in_its_declared_environment() {
    let dir = declared();
    let r = dir.lask("cmd echo hello world");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "hello world\n");
}

#[test]
fn passes_each_argument_as_one_word_with_no_shell() {
    let dir = declared();
    let r = dir.lask(["cmd", "printf", "[%s]", "two words"]);
    assert_eq!(r.out, "[two words]");
}

#[test]
fn relays_the_programs_stderr_with_a_2_prefix() {
    let dir = declared();
    let r = dir.lask("cmd printf boom");
    assert_eq!(r.out, "boom");
}

#[test]
fn always_writes_the_start_and_exit_lines_of_12_3() {
    let dir = declared();
    let r = dir.lask("cmd echo hi");
    assert_contains!(r.err, "[#local:1] $ echo hi");
    assert_contains!(r.err, "[#local:1] exit 0");
}

#[test]
fn passes_the_programs_exit_code_through() {
    let dir = declared();
    let r = dir.lask("cmd false");
    assert_eq!(r.code, 1);
}

#[test]
fn does_not_intercept_help_after_the_command_name() {
    let dir = declared();
    let r = dir.lask("cmd printf %s --help");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "--help");
}

#[test]
fn passes_list_after_the_command_name_to_the_program() {
    let dir = declared();
    let r = dir.lask("cmd printf %s --list");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "--list");
}

#[test]
fn passes_after_the_command_name_to_the_program() {
    let dir = declared();
    let r = dir.lask("cmd printf [%s] a -- -c --");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "[a][--][-c][--]");
}

#[test]
fn reads_the_word_after_a_before_the_command_name_as_the_command() {
    let dir = declared();
    let r = dir.lask("cmd -- printf [%s] --");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "[--]");
}

#[test]
fn reports_an_unknown_command_as_a_usage_error_exit_4() {
    let dir = declared();
    let r = dir.lask("cmd nope");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "lask cmd --help");
}

#[test]
fn reports_an_option_value_the_command_line_does_not_accept_as_a_usage() {
    let dir = declared();
    let r = dir.lask("eval --stdout-encode xml f");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "E-CLI-USAGE");
    assert_contains!(r.err, "--stdout-encode");
}

#[test]
fn captures_the_whole_output_of_a_command_however_long() {
    let dir = project(&[(
        "main.lask",
        "f(): Number = length($[#local] { head -c 3000000 /dev/zero | tr -c x x })\n",
    )]);
    let r = dir.lask("eval f");
    assert_eq!(r.out, "3000000\n");
}

#[test]
fn reports_a_missing_command_name_as_a_usage_error() {
    let dir = declared();
    let r = dir.lask("cmd");
    assert_eq!(r.code, 4);
}

#[test]
fn lists_the_declared_commands_after_the_option_help_under_help() {
    let dir = declared();
    let r = dir.lask("cmd --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "--module");
    assert_contains!(r.out, "Commands in main.lask:");
    assert_contains!(r.out, "  echo    #local  local\n");
}

#[test]
fn lists_commands_as_json_under_output_json_help() {
    let dir = declared();
    let r = dir.lask("cmd --output json --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "\"name\":\"echo\"");
}

#[test]
fn still_prints_the_option_help_under_help_when_the_module_does_not_compile() {
    let dir = project(&[(
        "main.lask",
        r#"x: Number = "s"
command { "echo" } on #local
"#,
    )]);
    let r = dir.lask("cmd --help");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "--module");
    assert_lacks!(r.out, "Commands in");
}

#[test]
fn exits_1_on_a_static_error_before_running_anything() {
    let dir = project(&[(
        "main.lask",
        r#"x: Number = "s"
command { "echo" } on #local
"#,
    )]);
    let r = dir.lask("cmd echo hi");
    assert_eq!(r.code, 1);
    assert_eq!(r.out, "");
}
