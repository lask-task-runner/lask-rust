//! Calling functions from the command line: arguments, their types and names, standard input, and suggestions (spec 11.2).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

mod hostile_arguments {
    use super::*;
    const PROJ: &[(&str, &str)] = &[(
        "main.lask",
        r"a(r: Record<a: Number>): Number = r.a
boom(x: String): Void = fail(error(3, x))
",
    )];

    #[test]
    fn refuses_json_that_has_a_key_twice_decoded_as_json_or_auto() {
        let dir = project(PROJ);
        for mode in ["json", "auto"] {
            let r = dir.lask(["eval", "--arg-decode", mode, "a", "{\"a\":1,\"a\":99}"]);
            assert_eq!((r.code, &*r.out), (4, ""));
            assert_contains!(r.err, "has an object with the key 'a' more than once");
        }
    }

    #[test]
    fn writes_no_control_character_of_an_argument_to_the_terminal() {
        let dir = project(PROJ);
        let r = dir.lask(["run", "boom", "real\rfake\u{1b}]0;title\u{7}\u{1b}[31m!"]);
        assert_eq!(r.code, 3);
        assert_eq!(
            lines(&r.err)[..1],
            ["E-RUNTIME: real\\rfake\\x1b]0;title\\x07!"]
        );
        let u = dir.lask("run no\u{1b}[2Jsuch");
        assert_eq!(u.code, 4);
        assert_contains!(u.err, "no such function: 'no\\x1b[2Jsuch'");
        let j = dir.lask(["run", "--log-format", "json", "boom", "a\rb"]);
        assert_contains!(j.err, "\"message\":\"a\\rb\"");
    }

    #[test]
    fn ends_on_a_module_without_an_end() {
        let dir = folder();
        for args in ["check --module /dev/zero", "run --module /dev/zero --help"] {
            let r = dir.lask(args);
            assert_contains!(r.said(), "longer than the 16 Mi characters");
        }
    }
}

mod generic_functions_from_the_cli {
    use super::*;
    const PROJ: &[(&str, &str)] = &[(
        "main.lask",
        "first_or<T>(xs: Array<T>, fallback: T): T = if (is_empty(xs)) { fallback } else { xs[0] }\n",
    )];

    #[test]
    fn instantiates_every_unbounded_type_parameter_at_any() {
        let dir = project(PROJ);
        let r = dir.lask("eval first_or [1,2] 0");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "1\n");
        let r2 = dir.lask(["eval", "first_or", "[]", "\"none\""]);
        assert_eq!(r2.code, 0);
        assert_eq!(r2.out, "\"none\"\n");
    }

    #[test]
    fn shows_the_type_parameters_where_it_describes_the_declaration() {
        let dir = project(PROJ);
        let r = dir.lask("run first_or --help");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "first-or<T>");
        assert_contains!(r.out, "lask run first-or <xs> <fallback>");
    }
}

mod bounded_type_parameters_from_the_cli {
    use super::*;
    const PROJ: &[(&str, &str)] = &[(
        "main.lask",
        r#"largest<T: orderable>(xs: Array<T>): T = last(sort(xs))
label<T: Number | String>(x: T): String = "value: #{x}"
"#,
    )];

    #[test]
    fn instantiates_a_named_bound_from_the_decoded_arguments() {
        let dir = project(PROJ);
        let r = dir.lask("eval largest [3,1,2]");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "3\n");
        let again = dir.lask(["eval", "largest", "[\"b\",\"a\"]"]);
        assert_eq!(again.out, "\"b\"\n");
    }

    #[test]
    fn refuses_arguments_outside_the_bound_or_disagreeing_on_the_type() {
        let dir = project(PROJ);
        let r = dir.lask("eval largest [true,false]");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "the arguments make T Bool, which is not orderable");
        let m = dir.lask(["eval", "largest", "[1,\"a\"]"]);
        assert_eq!(m.code, 4);
        assert_contains!(m.err, "more than one type");
    }

    #[test]
    fn reads_a_number_keyed_map_from_the_canonical_text_of_its_keys() {
        let dir = project(&[(
            "main.lask",
            r"total(m: Map<Number, Number>): Number = reduce(keys(m), 0, \(a, k) -> a + k * m[k])
ks<K: keyable, V>(m: Map<K, V>): Array<K> = keys(m)
",
        )]);
        let r = dir.lask(["eval", "total", "{\"1\": 2, \"3\": 4}"]);
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "14\n");
        let bad = dir.lask(["eval", "total", "{\"01\": 2}"]);
        assert_eq!(bad.code, 4);
        assert_contains!(bad.err, "expected Map<Number, Number>");
        let k = dir.lask(["eval", "ks", "{\"b\": 1, \"a\": 2}"]);
        assert_eq!(k.code, 0);
        assert_eq!(k.out, "[\"a\",\"b\"]\n");
    }

    #[test]
    fn decodes_a_type_bounded_parameter_against_its_bound() {
        let dir = project(PROJ);
        let r = dir.lask("eval label 5");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"value: 5\"\n");
    }

    #[test]
    fn shows_the_bounds_where_it_describes_the_declaration() {
        let dir = project(PROJ);
        let r = dir.lask("run --help");
        assert_contains!(r.out, "largest<T: orderable>");
        assert_contains!(r.out, "label<T: Number | String>");
    }
}

mod functions_with_inferred_parameter_types_from_the_cli {
    use super::*;
    const PROJ: &[(&str, &str)] = &[(
        "main.lask",
        r#"tag(version) = "v#{version}"
inc(n) = n + 1
ident(x) = x
"#,
    )];

    #[test]
    fn takes_the_text_as_written_for_an_inferred_bounded_type_parameter() {
        let dir = project(PROJ);
        let r = dir.lask("eval tag 1.0");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"v1.0\"\n");
    }

    #[test]
    fn decodes_a_parameter_at_the_type_inferred_for_it() {
        let dir = project(PROJ);
        let r = dir.lask("eval inc 41");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "42\n");
        let bad = dir.lask("eval inc x");
        assert_eq!(bad.code, 4);
    }

    #[test]
    fn instantiates_an_inferred_unbounded_type_parameter_at_any() {
        let dir = project(PROJ);
        let r = dir.lask("eval ident [1,2]");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "[1,2]\n");
    }

    #[test]
    fn shows_the_inferred_type_parameters_where_it_describes_the_declaration() {
        let dir = project(PROJ);
        let r = dir.lask("run --help");
        assert_contains!(r.out, "tag<T: stringifiable>");
        assert_contains!(r.out, "ident<T>");
        assert_lacks!(r.out, "%");
    }
}

mod re_exported_functions_from_the_cli {
    use super::*;
    const PROJ: &[(&str, &str)] = &[
        (
            "main.lask",
            r#"export { greet, greet as hello } from "./lib.lask"
own(): String = "own"
"#,
        ),
        (
            "lib.lask",
            r#"// Greets someone.
//
// @param name  Who to greet.
greet(--name: String = "World"): String = "hello #{name}"

internal secret(): String = "s"
"#,
        ),
    ];

    #[test]
    fn invokes_a_re_exported_function_keyword_arguments_included() {
        let dir = project(PROJ);
        let r = dir.lask("eval greet --name Lask");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"hello Lask\"\n");
    }

    #[test]
    fn invokes_it_under_the_name_a_renaming_re_export_publishes() {
        let dir = project(PROJ);
        let r = dir.lask("eval hello");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"hello World\"\n");
    }

    #[test]
    fn does_not_reach_what_the_module_does_not_publish() {
        let dir = project(PROJ);
        let r = dir.lask("eval secret");
        assert_eq!(r.code, 4);
    }

    #[test]
    fn describes_it_from_the_file_that_declares_it() {
        let dir = project(PROJ);
        let r = dir.lask("run hello --help");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "Greets someone.");
        assert_contains!(r.out, "Who to greet.");
        assert_contains!(r.out, "lask run hello");
        assert_contains!(r.out, "lib.lask");
    }

    #[test]
    fn lists_it_among_the_modules_functions() {
        let dir = project(PROJ);
        let r = dir.lask("run --help");
        assert_eq!(r.code, 0);
        for part in ["greet", "hello", "own"] {
            assert_contains!(r.out, part);
        }
        assert_lacks!(r.out, "secret");
    }
}

mod spec_16_1_minimal_program {
    use super::*;

    #[test]
    fn eval_prints_the_json_result_run_prints_nothing() {
        let dir = project(&[("main.lask", "hello() = \"hello, lask\"\n")]);
        let e = dir.lask("eval hello");
        assert_eq!(e, ran(0, "\"hello, lask\"\n", ""));
        let r = dir.lask("run hello");
        assert_eq!(r, ran(0, "", ""));
    }
}

mod spec_16_2_arguments {
    use super::*;
    const SRC: &str = r#"greet(name: String, --prefix: String = "hello"): String =
  concat(prefix, concat(", ", name))
add(x: Number, y: Number): Number = x + y
"#;

    #[test]
    fn binds_positional_and_keyword_arguments_with_auto_decode() {
        let dir = project(&[("main.lask", SRC)]);
        let g = dir.lask("eval greet alice --prefix hi");
        assert_eq!(g, ran(0, "\"hi, alice\"\n", ""));
        let a = dir.lask("eval add 1 2");
        assert_eq!(a, ran(0, "3\n", ""));
    }

    #[test]
    fn reports_missing_positionals_as_usage_errors_exit_4() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval add 1");
        assert_eq!(r.code, 4);
    }

    #[test]
    fn binds_a_negative_single_digit_number_positionally() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval add -1 -12");
        assert_eq!(r, ran(0, "-13\n", ""));
    }

    #[test]
    fn binds_every_token_after_positionally_dashes_included() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval greet --prefix hi -- -x");
        assert_eq!(r, ran(0, "\"hi, -x\"\n", ""));
        let k = dir.lask("eval greet -- --prefix");
        assert_eq!(k, ran(0, "\"hello, --prefix\"\n", ""));
    }

    #[test]
    fn reports_an_argument_that_does_not_fit_its_parameter_type_in_the_users() {
        let dir = project(&[("main.lask", "f(n: Number): Number = n\n")]);
        let r = dir.lask("eval f abc");
        assert_eq!(r.code, 4);
        assert_eq!(
            r.err,
            "E-CLI-USAGE: argument 'abc' does not fit the parameter type: expected Number, got String\n"
        );
    }

    #[test]
    fn reports_a_keyword_argument_that_does_not_fit_its_parameter_type_in_the() {
        let dir = project(&[("main.lask", "g(--n: Number = 1): Number = n\n")]);
        let r = dir.lask("eval g --n abc");
        assert_eq!(r.code, 4);
        assert_eq!(
            r.err,
            "E-CLI-USAGE: keyword argument '--n' 'abc' does not fit the parameter type: expected Number, got String\n"
        );
    }

    #[test]
    fn points_at_the_offending_field_when_the_mismatch_is_nested() {
        let dir = project(&[("main.lask", "h(r: Record<a: String>): String = r.a\n")]);
        let r = dir.lask(["eval", "h", "{\"a\": 1}"]);
        assert_eq!(r.code, 4);
        assert_eq!(
            r.err,
            "E-CLI-USAGE: argument '{\"a\": 1}' does not fit the parameter type at a: expected String, got Number\n"
        );
    }

    #[test]
    fn arg_decode_text_keeps_arguments_as_strings() {
        let dir = project(&[("main.lask", "id2(x: String): String = x\n")]);
        let r = dir.lask("eval --arg-decode text id2 5");
        assert_eq!(r, ran(0, "\"5\"\n", ""));
    }

    #[test]
    fn auto_decode_prefers_string_for_a_string_typed_keyword_parameter() {
        let dir = project(&[(
            "main.lask",
            "show(--access_key_id: String = \"default\"): String = access_key_id\n",
        )]);
        let digits = dir.lask("eval show --access-key-id 123456789012");
        assert_eq!(digits, ran(0, "\"123456789012\"\n", ""));
        let bool_like = dir.lask("eval show --access-key-id true");
        assert_eq!(bool_like, ran(0, "\"true\"\n", ""));
    }

    #[test]
    fn auto_decode_prefers_string_for_a_string_typed_positional_parameter() {
        let dir = project(&[("main.lask", "id3(x: String): String = x\n")]);
        let r = dir.lask("eval id3 123456789012");
        assert_eq!(r, ran(0, "\"123456789012\"\n", ""));
    }

    #[test]
    fn auto_decode_prefers_string_for_a_marked_secret_keyword_parameter() {
        let dir = project(&[(
            "main.lask",
            "show(--access_key_id!!: String = \"default\"): String = access_key_id\n",
        )]);
        let r = dir.lask("eval show --access-key-id 123456789012");
        assert_eq!(r, ran(0, "\"123456789012\"\n", ""));
    }
}

mod required_keyword_arguments_and_flags {
    use super::*;
    const SRC: &str = r##"deploy(name: String, --target: String, --dry_run: Bool = false, --force: Bool | Null = null, --n = 1): String =
  "#{name} #{target} #{dry_run} #{force == true} #{n}"
tags(...xs: Array<String>, --all: Bool = false): String = "#{join(xs, ",")} #{all}"
"##;

    #[test]
    fn binds_a_required_keyword_argument_and_refuses_a_call_without_it() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval deploy a --target prod");
        assert_eq!(r, ran(0, "\"a prod false false 1\"\n", ""));
        let m = dir.lask("eval deploy a");
        assert_eq!(
            m,
            ran(4, "", "E-CLI-USAGE: missing keyword argument: '--target'\n")
        );
    }

    #[test]
    fn binds_true_to_a_bool_keyword_argument_written_without_a_value() {
        let dir = project(&[("main.lask", SRC)]);
        let end = dir.lask("eval deploy a --target prod --dry-run");
        assert_eq!(end, ran(0, "\"a prod true false 1\"\n", ""));
        let leading = dir.lask("eval deploy --dry-run a --target prod --force");
        assert_eq!(leading, ran(0, "\"a prod true true 1\"\n", ""));
        let text = dir.lask("eval --arg-decode text deploy a --target prod --dry-run");
        assert_eq!(text, ran(0, "\"a prod true false 1\"\n", ""));
    }

    #[test]
    fn still_takes_true_or_false_after_a_bool_keyword_argument_as_its_value() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval deploy a --dry-run true --force false --target prod");
        assert_eq!(r, ran(0, "\"a prod true false 1\"\n", ""));
        let e = dir.lask("eval deploy a --dry-run=false --target=prod");
        assert_eq!(e, ran(0, "\"a prod false false 1\"\n", ""));
    }

    #[test]
    fn leaves_any_other_word_after_a_flag_to_the_positional_arguments() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval tags --all x y");
        assert_eq!(r, ran(0, "\"x,y true\"\n", ""));
    }

    #[test]
    fn marks_required_keyword_parameters_and_flags_in_the_help() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval deploy --help");
        assert_contains!(
            r.out,
            "lask eval deploy <name> --target <String> [--dry-run] [--force] [--n <Number>]"
        );
        assert_contains!(r.out, "--target : String  (required)");
        let j = dir.lask("eval --output json deploy --help");
        assert_contains!(j.out, "\"name\":\"target\",\"required\":true");
    }
}

mod spec_16_3_function_values {
    use super::*;
    const SRC: &str = r"inc(x: Number): Number = x + 1
double(x: Number): Number = x * 2
incThenDouble = inc >> double
";

    #[test]
    fn calls_function_valued_declarations_positionally() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval incThenDouble 3");
        assert_eq!(r, ran(0, "8\n", ""));
    }
}

mod kebab_case_name_mapping {
    use super::*;

    #[test]
    fn maps_function_and_keyword_names() {
        let dir = project(&[(
            "main.lask",
            "show_version(--out_dir: String = \".\"): String = out_dir\n",
        )]);
        let r = dir.lask("eval show-version --out-dir /tmp");
        assert_eq!(r, ran(0, "\"/tmp\"\n", ""));
    }
}

mod stdin {
    use super::*;

    #[test]
    fn does_not_wait_on_an_open_stdin_for_a_function_that_cannot_refer_to_it() {
        let dir = project(&[(
            "main.lask",
            "hello(): String = \"hi\"\nshout(): String = to_upper(stdin)\n",
        )]);
        // The shell holds the other end open for longer than it takes.
        let since = std::time::Instant::now();
        let r = dir.shell("mkfifo in; exec 3<>in; exec \"$0\" eval hello < in");
        assert_eq!(r, ran(0, "\"hi\"\n", ""));
        assert!(since.elapsed().as_secs() < 10);
    }

    #[test]
    fn still_reads_stdin_to_the_end_for_a_function_that_refers_to_it_through() {
        let dir = project(&[(
            "main.lask",
            r"shout(): String = upper()
upper(): String = to_upper(stdin)
",
        )]);
        let r = dir.lask_with("eval shout", "abc");
        assert_eq!(r, ran(0, "\"ABC\"\n", ""));
    }

    #[test]
    fn binds_stdin_as_a_string() {
        let dir = project(&[("main.lask", "shout(): String = to_upper(trim(stdin))\n")]);
        let r = dir.lask_with("eval shout", "  hello  \n");
        assert_eq!(r, ran(0, "\"HELLO\"\n", ""));
    }
}

mod did_you_mean_on_the_command_line {
    use super::*;
    const SRC: &str = r#"command { "python" } on #local
cowsay_hello(--dry_run: Bool = false): Bool = dry_run
"#;

    #[test]
    fn suggests_a_function_in_its_cli_form() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("run cowsay-helo");
        assert_eq!(r.code, 4);
        assert_eq!(
            r.err,
            r"E-CLI-USAGE: no such function: 'cowsay-helo'
  note: did you mean 'cowsay-hello'?
"
        );
        let j = dir.lask("run --log-format json cowsay-helo");
        assert_contains!(j.err, "\"suggestions\":[\"cowsay-hello\"]");
    }

    #[test]
    fn suggests_a_keyword_option_in_its_cli_form() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval cowsay-hello --dry-rnu=true");
        assert_eq!(r.code, 4);
        assert_eq!(
            r.err,
            r"E-CLI-USAGE: unknown keyword argument: '--dry-rnu'
  note: did you mean '--dry-run'?
"
        );
    }

    #[test]
    fn suggests_a_command_word() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("cmd pyhton");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "did you mean 'python'?");
    }
}
