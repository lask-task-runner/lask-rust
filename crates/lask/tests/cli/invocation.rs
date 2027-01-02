//! The command line around a function call: the subcommands and their
//! usage errors (spec 11.1), how the words after the function name bind
//! to its parameters (11.2), what goes to each stream and the exit code
//! of each kind of failure (11.3), the help of a function as JSON (11.6),
//! and the argument vector of `cmd` (11.8).
//!
//! What "Cli.ArgumentsSpec", "Cli.HelpSpec" and "Cli.CmdSpec" already
//! check is not repeated here.

use crate::harness::*;
use lask_testing::assert_contains;

use lask_syntax::json::Json;

const PROGRAM: &str = r##"// Greet someone.
//
// @param name Who to greet.
greet(name: String, --prefix: String = "hello", --loud: Bool = false): String =
  loud ? to_upper("#{prefix} #{name}") : "#{prefix} #{name}"

sum(...xs: Array<Number>): Number = reduce(xs, 0, \(a: Number, x: Number) -> a + x)
short(--n: Number = 3): Number = n
h_param(--h: Number = 1): Number = h
maybe(--n: Number | Null = null): String = n == null ? "none" : "some"
opt(--v: Bool | Null = null): String = v == null ? "null" : (v == true ? "t" : "f")
need(--target: String): String = target
with_help(--help: String = "x"): String = help
camelCase(): String = "camel"
internal hidden_fn(): String = "hidden"
on_env(e: Environment): String = $[e] echo hi
kw_env(--e: Environment = #local): String = "default"
echo_stdin(): String = stdin
rec(): Record<b: String, a: Number> = {b: "x", a: 1}
inc = \(x: Number) -> x + 1
failing(): Number = 1 / 0
missing(): String = read_file("missing.txt", #local)
"##;

fn program() -> Folder {
    project(&[("main.lask", PROGRAM)])
}

/// Asserts what `eval` writes of the program.
fn evals(args: &str, expected: &str) {
    let r = program().lask(&*format!("eval {args}"));
    assert_eq!((r.code, r.out), (0, format!("{expected}\n")), "{args}");
}

/// Asserts that a command line is refused, saying this.
fn refused(args: &str, message: &str) {
    let r = program().lask(args);
    assert_eq!((r.code, &*r.out), (4, ""), "{args}");
    assert_contains!(r.err, message);
}

/// The help of a function, as JSON.
fn help_of(name: &str) -> Json {
    let args = format!("eval --output json {name} --help");
    program().lask(&*args).json()
}

mod subcommands_and_their_options {
    use super::*;

    #[test]
    fn reports_an_unknown_subcommand_as_a_usage_error() {
        let r = program().lask("frobnicate");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "E-CLI-USAGE");
    }

    #[test]
    fn reports_a_subcommand_group_with_no_subcommand_as_a_usage_error() {
        let r = program().lask("envs");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "E-CLI-USAGE");
        let r = program().lask("secrets");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "E-CLI-USAGE");
        let r = program().lask("envs bogus");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "E-CLI-USAGE");
    }

    #[test]
    fn lists_the_subcommands_of_a_group_given_none() {
        let r = program().lask("envs");
        assert_eq!(r.code, 4);
        assert!(
            r.err.starts_with("E-CLI-USAGE: a subcommand is needed\n"),
            "{:?}",
            r.err
        );
        assert_contains!(r.err, "Available commands:");
        assert_contains!(r.err, "  files ");
    }

    #[test]
    fn reports_a_value_outside_the_closed_set_of_output_log_format_and_arg() {
        let r = program().lask("eval --output yaml rec");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "--output");
        let r = program().lask("eval --log-format xml rec");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "--log-format");
        let r = program().lask("eval --arg-decode bytes rec");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "--arg-decode");
    }

    #[test]
    fn takes_no_arg_decode_for_cmd_whose_arguments_are_not_decoded() {
        let r = program().lask("cmd --arg-decode json echo");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "--arg-decode");
    }

    #[test]
    fn prints_the_version() {
        let r = program().lask("version");
        assert_eq!(r.code, 0);
        assert!(r.out.starts_with("lask "), "{:?}", r.out);
    }
}

mod a_function_with_a_class_bound_that_calls_itself {
    use super::*;

    #[test]
    fn runs_directly_and_through_another_function() {
        let dir = project(&[(
            "main.lask",
            r##"class shown<T> { show(x: T): String }
instance shown<Number> { show(x) = "n#{x}" }
again<T: shown>(x: T, n: Number, --seen: String = ""): String = n == 0 ? seen : again(x, n - 1, seen = concat(seen, show(x)))
ping<T: shown>(x: T, n: Number): String = n == 0 ? show(x) : pong(x, n - 1)
pong<U: shown>(y: U, n: Number): String = ping(y, n)
both(): Array<String> = [again(1, 2), ping(2, 3)]
"##,
        )]);
        let r = dir.lask("eval both");
        assert_eq!((r.code, &*r.out), (0, "[\"n1n1\",\"n2\"]\n"));
    }
}

mod the_entry_module {
    use super::*;
    const NESTED: &[(&str, &str)] = &[
        ("main.lask", "notes() = read_file(\"notes.txt\", #local)\n"),
        ("notes.txt", "from the project"),
        ("app/deep/keep", ""),
    ];

    #[test]
    fn finds_main_lask_in_the_nearest_directory_above_and_resolves_paths() {
        let dir = project(NESTED);
        let r = dir.at("app/deep").lask("eval notes");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"from the project\"\n");
    }

    #[test]
    fn names_the_module_it_found_relative_to_where_lask_runs() {
        let dir = project(NESTED);
        dir.write("main.lask", "notes(): Number = \"x\"\n");
        let r = dir.at("app/deep").lask("check");
        assert_eq!(r.code, 1);
        assert_contains!(r.out, "../../main.lask:1:");
    }

    #[test]
    fn takes_the_nearest_main_lask_when_several_directories_have_one() {
        let dir = project(NESTED);
        dir.write("app/main.lask", "notes() = \"from app\"\n");
        let r = dir.at("app/deep").lask("eval notes");
        assert_eq!(r.out, "\"from app\"\n");
    }

    #[test]
    fn does_not_look_above_for_a_module_module_names() {
        let dir = project(NESTED);
        let r = dir.at("app").lask("eval --module main.lask notes");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "E-CLI-USAGE: no such module: main.lask");
    }

    #[test]
    fn is_a_usage_error_when_no_directory_above_has_one() {
        let dir = project(&[("readme", "")]);
        let r = dir.lask("run build");
        assert_eq!(r.code, 4);
        assert_contains!(
            r.err,
            "E-CLI-USAGE: no main.lask in this directory or any directory above it"
        );
    }
}

mod the_boundary_rule {
    use super::*;

    #[test]
    fn passes_an_option_of_lask_written_after_the_function_name_to_the_function() {
        let r = program().lask("eval greet bob --output text");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "unknown keyword argument: '--output'");
    }

    #[test]
    fn reads_h_before_the_function_name_as_help() {
        let r = program().lask("eval -h greet");
        assert_eq!(r.code, 0);
        assert!(r.out.starts_with("greet - Greet someone."), "{:?}", r.out);
    }

    #[test]
    fn reads_h_after_the_function_name_as_the_short_form_of_a_parameter_h() {
        evals("h-param -h 5", "5");
    }

    #[test]
    fn reads_help_as_the_value_of_a_keyword_argument_as_help_being_a() {
        let r = program().lask("eval greet bob --prefix --help");
        assert_eq!(r.code, 0);
        assert!(r.out.starts_with("greet - "), "{:?}", r.out);
    }

    #[test]
    fn passes_every_token_after_positionally_to_a_variadic_parameter_too() {
        evals("sum 1 -- 2 -3", "0");
        refused(
            "eval greet bob -- --prefix x",
            "too many positional arguments: expected 1, got 3",
        );
    }
}

mod keyword_arguments {
    use super::*;

    #[test]
    fn takes_name_value_name_value_and_the_short_form_n_value() {
        evals("greet bob --prefix hi", "\"hi bob\"");
        evals("greet bob --prefix=hi", "\"hi bob\"");
        evals("short -n 5", "5");
        evals("short --n=5", "5");
    }

    #[test]
    fn reports_a_duplicate_keyword_argument_before_evaluation() {
        let r = program().lask("eval greet bob --prefix a --prefix b");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "duplicate keyword argument: '--prefix'");
    }

    #[test]
    fn reports_an_unknown_keyword_argument_before_evaluation() {
        let r = program().lask("eval greet bob --nope 1");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "unknown keyword argument: '--nope'");
    }

    #[test]
    fn reports_an_unknown_keyword_argument_as_unknown_when_it_ends_the_line() {
        let r = program().lask("eval greet bob -x");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "unknown keyword argument: '--x'");
        let r = program().lask("eval greet bob --prefx");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "unknown keyword argument: '--prefx'");
    }

    #[test]
    fn reports_a_keyword_argument_that_is_not_a_flag_as_needing_a_value_when() {
        let r = program().lask("eval greet bob --prefix");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "keyword argument '--prefix' needs a value");
        let r = program().lask("eval short -n");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "keyword argument '--n' needs a value");
    }

    #[test]
    fn binds_a_flag_of_type_bool_null_to_true_written_alone_and_to_null_by() {
        evals("opt", "\"null\"");
        evals("opt --v", "\"t\"");
        evals("opt --v false", "\"f\"");
        evals("opt --v=null", "\"null\"");
    }

    #[test]
    fn reads_a_word_after_a_flag_that_is_not_true_or_false_as_a_positional() {
        let r = program().lask("eval opt --v null");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "too many positional arguments");
    }

    #[test]
    fn binds_a_union_parameter_to_the_member_the_decoded_value_conforms_to() {
        evals("maybe --n 8080", "\"some\"");
        evals("maybe --n null", "\"none\"");
        refused(
            "eval --arg-decode text maybe --n 8080",
            "does not fit the parameter type",
        );
    }

    #[test]
    fn reports_an_argument_that_is_not_json_under_arg_decode_json() {
        let r = program().lask("eval --arg-decode json greet notjson");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "not valid JSON");
    }
}

mod binding {
    use super::*;

    #[test]
    fn reports_a_missing_required_keyword_argument_in_its_command_line_form() {
        let r = program().lask("eval need");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "missing keyword argument: '--target'");
    }

    #[test]
    fn reports_too_many_or_too_few_positional_arguments() {
        let r = program().lask("eval greet");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "missing positional arguments: expected 1, got 0");
        let r = program().lask("eval greet a b");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "too many positional arguments: expected 1, got 2");
    }

    #[test]
    fn collects_no_positional_argument_into_an_empty_variadic_parameter() {
        evals("sum", "0");
    }

    #[test]
    fn calls_a_value_binding_whose_value_is_a_function() {
        evals("inc 2", "3");
    }

    #[test]
    fn does_not_reach_an_internal_declaration() {
        let r = program().lask("eval hidden-fn");
        assert_eq!(r.code, 4);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "'hidden-fn' is internal");
    }

    #[test]
    fn does_not_map_a_camelcase_name_which_is_called_as_written() {
        evals("camelCase", "\"camel\"");
        refused("eval camel-case", "no such function");
    }

    #[test]
    fn refuses_a_function_with_a_positional_environment_parameter_and_an() {
        refused("eval on-env x", "Environment");
        refused("eval kw-env --e x", "cannot be set from the CLI");
        evals("kw-env", "\"default\"");
    }
}

mod standard_input {
    use super::*;

    #[test]
    fn binds_the_input_as_it_was_given_line_breaks_and_all() {
        let r = program().lask_with("eval echo-stdin", "héllo\r\nworld\n");
        assert_eq!(r.out, "\"héllo\\r\\nworld\\n\"\n");
    }

    #[test]
    fn binds_an_empty_input_as_the_empty_string() {
        let r = program().lask("eval echo-stdin");
        assert_eq!(r.out, "\"\"\n");
    }

    #[test]
    fn reports_input_that_is_not_utf_8_as_e_io_data_decode_exiting_3() {
        let r = program().shell("printf '\\377\\376' | \"$0\" eval echo-stdin");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-DATA-DECODE");
    }
}

mod standard_output {
    use super::*;

    #[test]
    fn writes_the_result_of_eval_as_compact_json_pretty_json_or_text() {
        evals("rec", r#"{"a":1,"b":"x"}"#);
        evals(
            "--output pretty-json rec",
            "{\n    \"a\": 1,\n    \"b\": \"x\"\n}",
        );
        evals("--output text greet bob", "hello bob");
    }

    #[test]
    fn writes_nothing_to_stdout_for_run_whatever_output_says() {
        let r = program().lask("run --output pretty-json rec");
        assert_eq!((r.code, &*r.out), (0, ""));
    }

    #[test]
    fn writes_the_diagnostics_of_check_as_json_under_output_json_and_pretty() {
        let dir = project(&[("main.lask", "x: Number = \"s\"\n")]);
        for args in ["check --output json", "check --output pretty-json"] {
            let r = dir.lask(args);
            assert_eq!(r.code, 1, "{args}");
            let errors = r.json();
            let codes = errors.as_array().unwrap().iter().map(|e| text(e, "code"));
            assert!(codes.eq(["E-TYPE-MISMATCH"]), "{args}");
        }
    }
}

mod exit_codes {
    use super::*;

    #[test]
    fn exits_1_for_a_static_error_2_for_a_runtime_error_3_for_an_external_i_o() {
        let source = "x: Number = \"s\"\nf(): Number = 1\n";
        assert_eq!(project(&[("main.lask", source)]).lask("run f").code, 1);
        assert_eq!(program().lask("run failing").code, 2);
        assert_eq!(program().lask("run missing").code, 3);
        assert_eq!(program().lask("run greet").code, 4);
    }

    #[test]
    fn writes_the_trace_id_it_is_given_into_every_json_line() {
        let r = program().lask("run --log-format json --trace-id trace-123 failing");
        let ls = lines(&r.err);
        assert!(!ls.is_empty());
        assert_eq!(
            picked(&ls, |l| !l.contains("\"traceId\":\"trace-123\"")),
            [""; 0]
        );
    }
}

mod the_help_of_a_function_as_json {
    use super::*;

    #[test]
    fn lists_the_functions_as_a_function_list_with_their_names_as_declared() {
        let r = program().lask("run --output json --help");
        assert_eq!(r.code, 0);
        // The help of the options is text, and comes first.
        let list = json(r.out.lines().last().unwrap());
        assert_eq!(text(&list, "kind"), "function-list");
        assert_eq!(text(&list, "module"), "main.lask");
        let functions = list.get("functions").unwrap().as_array().unwrap();
        let names: Vec<&str> = functions.iter().map(|f| text(f, "name")).collect();
        assert!(names.contains(&"kw_env"), "{names:?}");
        assert!(!names.contains(&"hidden_fn"), "{names:?}");
        for function in functions {
            assert_eq!(fields(function), ["name", "signature", "summary"]);
        }
    }

    #[test]
    fn marks_a_required_keyword_parameter_and_a_variadic_one() {
        for (name, kind, required) in [("need", "keyword", true), ("sum", "variadic", false)] {
            let help = help_of(name);
            let [param] = help.get("params").unwrap().as_array().unwrap() else {
                panic!("{help}");
            };
            assert_eq!(text(param, "kind"), kind);
            assert_eq!(param.get("required"), Some(&Json::Bool(required)));
            assert_eq!(param.get("default"), Some(&Json::Null));
        }
    }

    #[test]
    fn carries_confirm_as_null_when_nothing_asks_for_confirmation_and_empty() {
        let help = help_of("need");
        assert_eq!(help.get("confirm"), Some(&Json::Null));
        assert_eq!(help.get("environments"), Some(&Json::Array(vec![])));
        assert_eq!(help.get("examples"), Some(&Json::Array(vec![])));
    }
}

mod a_keyword_parameter_named_help {
    use super::*;

    #[test]
    fn is_bound_only_by_help_value_help_alone_showing_the_help_and_is_advised() {
        evals("with-help --help=y", "\"y\"");
        let r = program().lask("eval with-help --help");
        assert!(r.out.starts_with("with-help"), "{}", r.out);
        let c = program().lask("check");
        assert_eq!(c.code, 0);
        assert_contains!(c.said(), "W-CLI-PARAM-SHADOWED");
    }

    #[test]
    fn is_not_offered_by_completion_as_help_which_shows_the_help() {
        let r = program().lask("__complete -- run with-help --");
        let names = r.out.lines().map(|line| line.split('\t').next().unwrap());
        assert_eq!(names.filter(|name| *name == "--help").count(), 1);
    }
}

mod the_argument_vector_of_cmd {
    use super::*;
    const WORDS: &[(&str, &str)] = &[(
        "main.lask",
        r#"command { "echo", "my_tool" } on #local
internal command { "printf" } on #local
"#,
    )];

    #[test]
    fn resolves_a_command_word_by_exact_text_without_the_to_mapping() {
        let dir = project(WORDS);
        let r = dir.lask("cmd my-tool");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "lask cmd --help");
    }

    #[test]
    fn runs_an_internal_command_word_of_the_module() {
        let dir = project(WORDS);
        let r = dir.lask(["cmd", "printf", "%s|", "a b", "c"]);
        assert_eq!((r.code, &*r.out), (0, "a b|c|"));
    }

    #[test]
    fn passes_an_option_of_lask_after_the_command_word_to_the_program() {
        let dir = project(WORDS);
        let r = dir.lask("cmd echo --module x");
        assert_eq!((r.code, &*r.out), (0, "--module x\n"));
    }

    #[test]
    fn records_the_argument_vector_on_the_start_line_so_that_one_argument_is() {
        let dir = project(WORDS);
        let start = |args: &[&str]| {
            let r = dir.lask([&["cmd", "echo"], args].concat());
            let (_, started) = r.err.split_once("] $ ").unwrap();
            started.lines().next().unwrap().to_string()
        };
        assert_eq!(start(&["a b"]), "echo 'a b'");
        assert_eq!(start(&["a", "b"]), "echo a b");
    }
}
