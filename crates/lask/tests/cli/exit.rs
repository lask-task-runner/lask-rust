//! Exit codes and the encodings of what a run writes (spec 11.3, 13.1).

use crate::harness::*;
use lask_testing::assert_contains;

mod exit_codes {
    use super::*;

    #[test]
    fn passes_command_exit_codes_through() {
        let dir = project(&[("main.lask", "f() = $[#local] exit 42\n")]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 42);
        assert_contains!(r.err, "E-RUNTIME-COMMAND-NONZERO");
    }

    #[test]
    fn says_what_happened_when_a_failed_command_wrote_nothing_to_stderr() {
        let dir = project(&[(
            "main.lask",
            r#"lint() = $[#local] echo 'app.py:1: unused import'; exit 3
caught(): String = try { lint() } catch (e) { "[#{e.message}]" }
"#,
        )]);
        let r = dir.lask("run lint");
        assert_eq!(r.code, 3);
        assert_contains!(
            r.err,
            "E-RUNTIME-COMMAND-NONZERO: the command exited with code 3 and wrote nothing to stderr"
        );
        let c = dir.lask("eval caught");
        assert_eq!(c.out, "\"[]\"\n");
    }

    #[test]
    fn passes_a_commands_exit_code_through_await() {
        let dir = project(&[(
            "main.lask",
            r"f(): String = do {
  h = async $[#local] exit 75
  await h
}
",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 75);
        assert_contains!(r.err, "E-RUNTIME-COMMAND-NONZERO");
    }

    #[test]
    fn uses_the_error_code_of_uncaught_fail() {
        let dir = project(&[(
            "main.lask",
            "f(): Number = fail({code: 75, message: \"retry later\"})\n",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 75);
        assert_contains!(r.err, "retry later");
    }

    #[test]
    fn normalizes_out_of_range_codes_to_1() {
        let dir = project(&[(
            "main.lask",
            "f(): Number = fail({code: 0, message: \"zero\"})\n",
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 1);
    }

    #[test]
    fn exits_0_when_the_failure_is_caught() {
        let dir = project(&[(
            "main.lask",
            r#"f(): Number = try {
  fail({code: 75, message: "m"})
} catch (e) {
  e.code
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r, ran(0, "75\n", ""));
    }

    #[test]
    fn exits_1_on_static_errors_without_evaluating() {
        let dir = project(&[(
            "main.lask",
            r#"x: Number = "s"
f() = $[#local] echo should-not-run
"#,
        )]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 1);
    }

    #[test]
    fn exits_4_on_unknown_functions() {
        let dir = project(&[("main.lask", "a = 1\n")]);
        let r = dir.lask("run nope");
        assert_eq!(r.code, 4);
    }
}

mod output_encodings {
    use super::*;

    #[test]
    fn encodes_records_as_json_by_default() {
        let dir = project(&[("main.lask", "u() = {name: \"a\", age: 20}\n")]);
        let r = dir.lask("eval u");
        assert_eq!(r, ran(0, "{\"age\":20,\"name\":\"a\"}\n", ""));
    }

    #[test]
    fn keeps_stdout_and_stderr_formats_apart() {
        let dir = project(&[(
            "main.lask",
            r#"f(): Record<a: Number> = do {
  log("hi")
  {a: 1}
}
"#,
        )]);
        let r = dir.lask("eval --log-format json --output pretty-json f");
        assert_eq!(r.code, 0);
        assert_eq!(
            r.out,
            r#"{
    "a": 1
}
"#
        );
        assert_contains!(r.err, "\"message\":\"hi\"");
        let c = dir.lask("check --output pretty-json");
        assert_eq!(c.out, "[]\n");
        let old = dir.lask("eval --format json f");
        assert_ne!(old.code, 0);
        let enc = dir.lask("eval --stdout-encode text f");
        assert_ne!(enc.code, 0);
    }

    #[test]
    fn prints_raw_text_with_output_text() {
        let dir = project(&[("main.lask", "s() = \"plain\"\n")]);
        let r = dir.lask("eval --output text s");
        assert_eq!(r, ran(0, "plain\n", ""));
    }

    #[test]
    fn prints_void_as_nothing() {
        let dir = project(&[("main.lask", "f() = for (x : []) {}\n")]);
        let r = dir.lask("eval f");
        assert_eq!(r, ran(0, "", ""));
    }
}
