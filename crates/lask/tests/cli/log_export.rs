//! The logs of a run, exported over OTLP (spec 12.11), each record
//! with the trace and the span it belongs to (12.10).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

use crate::collector::*;

const SRC: &str = r#"token!!: String = "s3cr3t-value-123"
build() = do {
  log(concat("building with ", token))
  $[#local] sh -c "echo out #{token}; echo err 1>&2"
}
all() = do {
  build()
  "done"
}
bad() = $[#local] sh -c "exit 3"
loose(): String = do {
  h = async $[#local] sh -c "exit 4"
  "ok"
}
"#;

#[test]
fn sends_the_command_log_and_the_lines_of_log_each_with_its_span() {
    let collector = Collector::new();
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask(["run", "--otlp-endpoint", &collector.url(), "all"]);
    assert_eq!(r.code, 0);
    let (spans, logs) = (collector.spans(), collector.logs());
    // The line of `log`, from the call it was written in.
    let line = only(&logs, |l| l.body() == "building with ***");
    assert_eq!(line.text("spanId"), named(&spans, "build").text("spanId"));
    assert_eq!(line.attribute("stringValue", "lask.function"), Some("all"));
    // The lines of the command, from its span: its two outputs come through
    // two pipes, and so in either order.
    let command = only(&spans, |s| s.text("name").starts_with("$ "));
    let of_command = |l: &&Sent| l.text("spanId") == command.text("spanId");
    let lines: Vec<&Sent> = logs.iter().filter(of_command).collect();
    let [start, one, other, exit] = lines[..] else {
        panic!("{} lines", lines.len());
    };
    assert_eq!(start.body(), "$ sh -c \"echo out ***; echo err 1>&2\"");
    assert_eq!(exit.body(), "exit 0");
    let mut output = [one, other].map(|l| (l.body(), l.attribute("stringValue", "log.iostream")));
    output.sort();
    assert_eq!(
        output,
        [("err", Some("stderr")), ("out ***", Some("stdout"))]
    );
    for line in lines {
        assert_eq!(line.text("severityText"), "info");
    }
    // All are in the trace of the run, and masked as stderr is.
    for line in &logs {
        assert_eq!(line.text("traceId"), spans[0].text("traceId"));
        assert_lacks!(line.body(), "s3cr3t-value-123");
    }
}

#[test]
fn sends_the_diagnostic_a_failed_run_ends_with_and_a_failed_exit_as_a() {
    let collector = Collector::new();
    let dir = project(&[("main.lask", SRC)]);
    let r = dir
        .env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &collector.url())])
        .lask("run bad");
    assert_eq!(r.code, 3);
    let logs = collector.logs();
    let exit = only(&logs, |l| l.body() == "exit 3");
    assert_eq!(exit.text("severityText"), "warn");
    assert_eq!(exit.attribute("intValue", "process.exit.code"), Some("3"));
    let diagnostic = only(&logs, |l| l.text("severityText") == "error");
    let spans = collector.spans();
    let run = named(&spans, "lask run bad");
    assert_eq!(diagnostic.text("spanId"), run.text("spanId"));
    assert_eq!(
        diagnostic.attribute("stringValue", "lask.error.code"),
        Some("E-RUNTIME-COMMAND-NONZERO")
    );
    assert_eq!(
        diagnostic.attribute("stringValue", "lask.stage"),
        Some("runtime")
    );
    assert!((diagnostic.body()).starts_with("E-RUNTIME-COMMAND-NONZERO: "));
}

#[test]
fn sends_a_never_awaited_asyncs_advisory_as_a_warning() {
    let collector = Collector::new();
    let dir = project(&[("main.lask", SRC)]);
    dir.lask(["eval", "--otlp-endpoint", &collector.url(), "loose"]);
    let logs = collector.logs();
    let advisory = only(&logs, |l| {
        l.attribute("stringValue", "lask.error.code") == Some("W-ASYNC-UNAWAITED")
    });
    assert_eq!(advisory.text("severityText"), "warn");
    let said = "W-ASYNC-UNAWAITED: the async at main.lask:12:7 was never awaited";
    assert!(advisory.body().starts_with(said), "{}", advisory.body());
}

#[test]
fn sends_no_logs_under_otel_logs_exporter_none_and_still_the_trace() {
    let collector = Collector::new();
    let variables = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &*collector.url()),
        ("OTEL_LOGS_EXPORTER", "none"),
    ];
    project(&[("main.lask", SRC)])
        .env(&variables)
        .lask("run all");
    assert!(!collector.spans().is_empty());
    assert!(collector.logs().is_empty());
}

#[test]
fn sends_the_logs_alone_to_otel_exporter_otlp_logs_endpoint_with_its() {
    let collector = Collector::new();
    let endpoint = format!("{}/v1/logs", collector.url());
    let variables = [
        ("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", &*endpoint),
        ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", "x-token=abc"),
    ];
    project(&[("main.lask", SRC)])
        .env(&variables)
        .lask("run all");
    assert!(collector.spans().is_empty());
    assert!(!collector.logs().is_empty());
    for request in collector.requests("/v1/logs") {
        assert_eq!(request.header("x-token"), Some("abc"));
    }
}

#[test]
fn warns_when_the_logs_cannot_be_sent_and_the_run_is_unaffected() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir
        .env(&[(
            "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
            "http://127.0.0.1:9/v1/logs",
        )])
        .lask("eval all");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "\"done\"\n");
    assert_contains!(
        r.err,
        "W-OBS-EXPORT: could not send the logs to http://127.0.0.1:9/v1/logs"
    );
}
