//! Command execution logs, log, and observability (spec 12, 13.3, 15.12).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

/// The lines of the summary that ends a log.
fn summary(r: &Ran) -> Vec<String> {
    let lines = r.err.lines().map(str::to_string);
    lines
        .skip_while(|line| !line.starts_with("summary: "))
        .collect()
}

mod command_execution_logs {
    use super::*;
    const SRC: &str = "f() = $*[#local] sh -lc \"echo out; echo err 1>&2\"\n";

    #[test]
    fn relays_child_output_to_stderr_in_the_text_format() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("run f");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "");
        assert_contains!(r.err, "[#local:1] $ sh -lc");
        assert_contains!(r.err, "[#local:1] 1| out");
        assert_contains!(r.err, "[#local:1] 2| err");
        assert_contains!(r.err, "[#local:1] exit 0");
    }

    #[test]
    fn keeps_stdout_clean_only_the_eval_result() {
        let dir = project(&[(
            "main.lask",
            r"f() = do {
  v = $[#local] echo value
  trim(v)
}
",
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"value\"\n");
        assert_contains!(r.err, "1| value");
    }

    #[test]
    fn emits_json_lines_with_stream_event_fields_under_log_format_json() {
        let args = "run --log-format json --trace-id t-9 f";
        let r = project(&[("main.lask", SRC)]).lask(args);
        assert_eq!(r.code, 0);
        for part in [
            r#""event":"start""#,
            r#""stream":"1""#,
            r#""stream":"2""#,
            r#""event":"exit""#,
            r#""code":0"#,
            r#""exec":1"#,
            r#""traceId":"t-9""#,
        ] {
            assert_contains!(r.err, part);
        }
        // The command is on the line of the start only.
        for line in json_lines(&r.err) {
            if text(&line, "event") == "start" {
                assert!(line.get("command").is_some(), "{line}");
            }
            if line.get("stream").is_some() {
                assert!(line.get("command").is_none(), "{line}");
            }
        }
    }

    #[test]
    fn logs_exit_with_level_warn_on_non_zero_codes() {
        let dir = project(&[("main.lask", "f() = $*[#local] sh -lc \"exit 3\"\n")]);
        let r = dir.lask("run --log-format json f");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "\"code\":3");
        assert_contains!(r.err, "\"level\":\"warn\"");
    }

    #[test]
    fn reports_static_errors_as_json_lines_on_stderr() {
        let source = "x: Number = \"s\"\ny: Number = true\nf() = 1\n";
        let r = project(&[("main.lask", source)]).lask("run --log-format json f");
        assert_eq!(r.code, 1);
        assert!(!json_lines(&r.err).is_empty());
        assert_contains!(r.err, "\"stage\":\"static\"");
    }
}

mod log {
    use super::*;

    #[test]
    fn writes_to_stderr_leaving_stdout_to_the_result_alone_9_5() {
        let dir = project(&[(
            "main.lask",
            r#"f() = do {
  log("building")
  "done"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"done\"\n");
        assert_contains!(r.err, "building");
    }

    #[test]
    fn carries_a_level_and_a_message_as_json_under_log_format_json_12_2() {
        let dir = project(&[(
            "main.lask",
            r#"f() = do {
  log("building")
  "done"
}
"#,
        )]);
        let r = dir.lask("eval --log-format json f");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "\"level\":\"info\"");
        assert_contains!(r.err, "\"message\":\"building\"");
    }

    #[test]
    fn masks_a_registered_secret_12_8() {
        let dir = project(&[(
            "main.lask",
            r#"f() = do {
  token!! = "s3cret"
  log(concat("using ", token))
  "done"
}
"#,
        )]);
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        assert_lacks!(r.err, "s3cret");
    }
    const LEAKY: &str = r#"use(t: String): String = t
leak(--token!!: String = "s3cr3t-value"): String = do {
  use(token)
  $[#local] sh -c "echo #{token} >&2; exit 1"
}
caught(--token!!: String = "s3cr3t-value"): String = try {
  $[#local] sh -c "echo #{token} >&2; exit 1"
} catch (e) {
  e.message
}
"#;

    #[test]
    fn masks_a_secret_a_failed_command_printed_in_the_final_diagnostic_12_8() {
        let dir = project(&[("main.lask", LEAKY)]);
        let r = dir.lask("run leak");
        assert_eq!(r.code, 1);
        assert_contains!(r.err, "E-RUNTIME-COMMAND-NONZERO: ***");
        assert_lacks!(r.err, "s3cr3t");
    }

    #[test]
    fn masks_secrets_in_execution_events_and_json_diagnostics_12_6_12_8() {
        let dir = project(&[("main.lask", LEAKY)]);
        let r = dir.lask("run --log-format json leak");
        assert_eq!(r.code, 1);
        assert_contains!(r.err, "\"kind\":\"call\"");
        assert_contains!(r.err, "\"code\":\"E-RUNTIME-COMMAND-NONZERO\"");
        assert_lacks!(r.err, "s3cr3t");
    }

    #[test]
    fn leaves_a_caught_error_value_unmasked_for_the_program_12_8() {
        let dir = project(&[("main.lask", LEAKY)]);
        let r = dir.lask("eval caught");
        assert_eq!(r.code, 0);
        assert_eq!(r.out, "\"s3cr3t-value\\n\"\n");
    }
}

mod observability {
    use super::*;
    const SRC: &str = r#"inner(): Number = fail({code: 9, message: "deep"})
outer(): Number = inner()
"#;

    #[test]
    fn prints_a_stack_trace_for_uncaught_failures() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("run outer");
        assert_eq!(r.code, 9);
        assert_contains!(
            r.err,
            r"  at inner (main.lask:1:19)
  at outer (main.lask:2:19)
"
        );
    }

    #[test]
    fn puts_in_each_frame_where_in_its_function_the_failure_was_and_names() {
        let dir = project(&[(
            "main.lask",
            r"ratio(a: Number, b: Number) = a / b
halves(xs: Array<Number>) = map(xs, \(x: Number) -> ratio(x, 0))
late() = do {
  h = async halves([1])
  await h
}
",
        )]);
        let r = dir.lask("run late");
        assert_eq!(r.code, 2);
        assert_contains!(
            r.err,
            r"  at ratio (main.lask:1:31)
  at lambda (main.lask:2:53)
  at halves (main.lask:2:29)
  at async (main.lask:4:13)
  at late (main.lask:5:3)
"
        );
    }

    #[test]
    fn emits_call_return_events_with_the_given_trace_id() {
        let dir = project(&[("main.lask", "f(x: Number): Number = x + 1\n")]);
        let r = dir.lask("eval --log-format json --trace-id t-1 f 41");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "\"kind\":\"call\"");
        assert_contains!(r.err, "\"kind\":\"return\"");
        assert_contains!(r.err, "\"traceId\":\"t-1\"");
        assert_contains!(r.err, "\"name\":\"f\"");
    }

    #[test]
    fn emits_a_failevent_even_when_the_failure_is_caught_12_5() {
        let dir = project(&[(
            "main.lask",
            r#"boom(): Number = fail({code: 5, message: "m"})
f(): Number = try {
  boom()
} catch (e) {
  0
}
"#,
        )]);
        let r = dir.lask("eval --log-format json f");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "\"kind\":\"fail\"");
    }
}

mod run_summary {
    use super::*;
    const SRC: &str = r#"build() = $[#local] echo built
both() = do {
  build()
  a = async $[#local] echo a
  await(a)
}
bad() = do {
  build()
  $[#local] sh -c "exit 3"
}
"#;

    #[test]
    fn ends_a_run_with_one_row_per_command_under_summary() {
        let r = project(&[("main.lask", SRC)]).lask("run --summary both");
        assert_eq!(r.code, 0);
        let summary = summary(&r);
        let [header, first, second, total] = &summary[..] else {
            panic!("{}", r.err);
        };
        assert!(header.starts_with("summary: both (main.lask) succeeded after "));
        assert!(first.starts_with("  #1  #local"));
        assert!(second.starts_with("  #2  #local"));
        assert!(total.starts_with("  2 commands"));
        assert_contains!(first, "exit 0");
        assert_contains!(second, "exit 0");
        assert_contains!(total, "2 succeeded");
    }

    #[test]
    fn writes_no_summary_without_the_option() {
        let r = project(&[("main.lask", SRC)]).lask("run both");
        assert!(summary(&r).is_empty());
    }

    #[test]
    fn writes_it_after_the_failure_and_keeps_the_exit_code() {
        let r = project(&[("main.lask", SRC)]).lask("run --summary bad");
        assert_eq!(r.code, 3);
        let summary = summary(&r);
        let [header, first, second, total] = &summary[..] else {
            panic!("{}", r.err);
        };
        assert!(header.starts_with("summary: bad (main.lask) failed with exit code 3 after "));
        assert_contains!(first, "#local");
        assert_contains!(second, "#local");
        assert_eq!(total, "  2 commands: 1 succeeded, 1 failed");
        // The failure is reported before the summary, which is the end.
        assert_contains!(r.err, "E-RUNTIME-COMMAND-NONZERO");
        assert!(r.err.trim_end().ends_with("1 failed"));
    }

    #[test]
    fn is_one_json_line_with_a_summary_field_under_log_format_json() {
        let dir = project(&[("main.lask", SRC)]);
        let r = dir.lask("eval --summary --log-format json --trace-id t-s both");
        assert_eq!(r.code, 0);
        let last = r.err.lines().last().unwrap();
        assert_contains!(last, "\"summary\":{");
        assert_contains!(last, "\"outcome\":\"succeeded\"");
        assert_contains!(last, "\"function\":\"both\"");
        assert_contains!(last, "\"traceId\":\"t-s\"");
        assert_contains!(last, "\"end\":\"exit\"");
    }

    #[test]
    fn summarizes_a_declared_command_run_by_cmd() {
        let source = "command { \"false\" } on #local\n";
        let r = project(&[("main.lask", source)]).lask("cmd --summary false");
        assert_eq!(r.code, 1);
        let header = "summary: cmd false (main.lask) failed with exit code 1 after ";
        assert!(summary(&r)[0].starts_with(header), "{}", r.err);
    }
}
