//! `lask repl` driven through its standard input (spec 11.9): what an
//! expression, a declaration and a session command each do, and how a
//! session ends. Reloading is covered in process by
//! "Language.Lask.ReplSpec"; here once, with the module edited while the
//! session runs.

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

/// A session in a project, in which these lines are typed.
fn session(input: &str) -> Ran {
    project(&[("main.lask", PROGRAM)]).lask_with("repl", input)
}

/// What a session printed: its output without the prompts, which a terminal
/// has on the same lines, and without the line it begins with.
fn printed(r: &Ran) -> Vec<&str> {
    let parts = r.out.lines().skip(1).flat_map(|line| line.split("lask> "));
    parts.filter(|part| !part.is_empty()).collect()
}

/// A session in a directory with no `main.lask` at first, which is written
/// a second later.
fn reloading(dir: &Folder, first: &str, then: &str) -> Ran {
    let (first, then) = (quoted(first), quoted(then));
    dir.shell(&format!(
        "{{ printf %s {first}; sleep 1; \
         echo 'size(): Number = 5' > main.lask; printf %s {then}; }} | \"$0\" repl"
    ))
}

const PROGRAM: &str = "size(): Number = 3\n";

#[test]
fn prints_the_value_of_an_expression_and_keeps_a_declaration() {
    let r = session("size() + 1\ndouble(n: Number): Number = n * 2\ndouble(size())\n");
    assert_eq!(r.code, 0);
    assert_eq!(printed(&r), ["4", "6"]);
}

#[test]
fn reports_a_declaration_that_does_not_compile_and_leaves_the_session_as() {
    let r = session("bad(): Number = \"s\"\nbad()\nbad(): Number = 7\nbad()\n");
    assert_contains!(r.said(), "E-TYPE-MISMATCH");
    assert_contains!(r.said(), "E-NAME-UNDEFINED");
    assert!(printed(&r).contains(&"7"));
}

#[test]
fn reports_a_declaration_of_a_name_the_module_has_and_keeps_the_modules() {
    let r = session("size(): Number = 9\nsize()\n");
    assert_contains!(r.said(), "E-NAME-DUPLICATE");
    assert!(printed(&r).contains(&"3"));
}

#[test]
fn reports_an_unknown_session_command_as_such_never_as_code() {
    let r = session(":foo\nsize()\n");
    assert_contains!(r.said(), "unknown command ':foo'");
    assert_lacks!(r.said(), "E-SYNTAX");
    assert!(printed(&r).contains(&"3"));
}

#[test]
fn lists_its_commands_at_help() {
    let r = session(":help\nsize()\n");
    assert_contains!(r.said(), ":reload, :r");
    assert!(printed(&r).contains(&"3"));
}

#[test]
fn places_an_error_in_what_was_typed_by_the_input_not_the_module() {
    let r = project(&[("main.lask", PROGRAM)]).lask_with(
        "repl",
        r#"twice(n: Number): Number = n + "x"
size() + "y"
"#,
    );
    assert_contains!(
        format!("{}{}", r.out, r.err),
        "<repl>:1:32-1:35: E-TYPE-MISMATCH"
    );
    assert_contains!(
        format!("{}{}", r.out, r.err),
        "<repl>:1:10-1:13: E-TYPE-MISMATCH"
    );
    assert_lacks!(format!("{}{}", r.out, r.err), "main.lask:");
}

#[test]
fn refuses_arguments_to_a_session_command_and_goes_on() {
    let r = session(":q now\nsize()\n");
    assert_contains!(r.said(), "takes no arguments");
    assert!(printed(&r).contains(&"3"));
}

#[test]
fn ends_the_session_at_quit_q_and_exit_reading_nothing_after_it() {
    for quit in [":quit", ":q", ":exit"] {
        let r = session(&format!("{quit}\nsize() + 100\n"));
        assert_eq!(r.code, 0, "{quit}");
        assert_lacks!(r.said(), "103");
    }
}

#[test]
fn ends_the_session_at_the_end_of_its_input_exiting_0() {
    let r = project(&[("main.lask", PROGRAM)]).lask_with("repl", "");
    assert_eq!(r.code, 0);
}

#[test]
fn runs_a_command_logging_it_on_stderr() {
    let r = session("$[#local] echo hi\n");
    assert!(printed(&r).contains(&"\"hi\\n\""), "{}", r.out);
    assert_contains!(r.err, "] $ echo hi");
}

#[test]
fn picks_up_the_module_as_edited_at_reload_re_applying_what_was_typed() {
    let r = reloading(
        &project(&[("main.lask", PROGRAM)]),
        "double(n: Number): Number = n * 2\ndouble(size())\n",
        ":r\ndouble(size())\n",
    );
    assert_contains!(r.out, "1 REPL declaration re-applied");
    assert_eq!(
        picked(
            &printed(&r)
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>(),
            |p| { p == "6" || p == "10" }
        ),
        ["6", "10"]
    );
}

mod without_a_main_lask {
    use super::*;

    #[test]
    fn starts_from_an_empty_module_saying_so() {
        let input = "double(n: Number): Number = n * 2\ndouble(21)\ntriple(1)\n";
        let r = folder().lask_with("repl", input);
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "No main.lask here: starting from an empty module");
        assert!(printed(&r).contains(&"42"));
        assert_contains!(r.said(), "E-NAME-UNDEFINED");
    }

    #[test]
    fn reads_main_lask_at_reload_once_it_is_written_re_applying_what_was_typed() {
        let r = reloading(
            &folder(),
            "double(n: Number): Number = n * 2\n:r\n",
            ":r\ndouble(size())\n",
        );
        assert_contains!(r.out, "main.lask not found; the previous session is kept");
        assert_contains!(r.out, "1 REPL declaration re-applied");
        assert!(printed(&r).contains(&"10"));
    }

    #[test]
    fn is_still_a_usage_error_when_module_names_no_file() {
        let dir = project(&[("readme", "")]);
        let r = dir.lask("repl --module nope.lask");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "E-CLI-USAGE: no such module: nope.lask");
    }
}

#[test]
fn gives_no_stdin_a_reference_typed_at_the_prompt_is_an_undefined_name() {
    let r = session("length(stdin)\necho(): String = stdin\necho()\nsize()\n");
    assert_contains!(r.said(), "E-NAME-UNDEFINED");
    assert!(!printed(&r).contains(&"0"));
    assert!(printed(&r).contains(&"3"));
}

#[test]
fn loads_a_module_that_names_stdin_which_reads_the_empty_string_there() {
    let dir = project(&[("main.lask", "lines(): Number = length(stdin)\n")]);
    let r = dir.lask_with("repl", "lines() + 1\n");
    assert_lacks!(r.said(), "E-NAME-UNDEFINED");
    assert_eq!(printed(&r), ["1"]);
}

#[test]
fn names_a_number_it_did_not_expect_as_it_was_typed() {
    let r = project(&[("main.lask", PROGRAM)]).lask_with("repl", "42 +\n");
    assert_contains!(format!("{}{}", r.out, r.err), "E-SYNTAX-UNEXPECTED-TOKEN");
    assert_lacks!(format!("{}{}", r.out, r.err), "42.0");
}
