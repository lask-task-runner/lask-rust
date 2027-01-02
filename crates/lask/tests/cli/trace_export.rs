//! The trace of a run, exported over OTLP (spec 12.10), and the span
//! identifiers of the JSON Lines it is read off (12.3, 13.3).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

use crate::collector::*;
use lask_syntax::json::Json;

/// Runs a function of the program, with what is sent going to a collector.
fn traced(variables: &[(&str, &str)], args: &str) -> (Ran, Collector) {
    let collector = Collector::new();
    let dir = project(&[("main.lask", SRC)]).env(variables);
    let args = args.replace("URL", &collector.url());
    (dir.lask(&*args), collector)
}

const SRC: &str = r#"token!!: String = "s3cr3t-value-123"
build() = $[#local] echo built #{token}
all() = do {
  build()
  a = async build()
  await(a)
}
bad() = $[#local] sh -c "exit 3"
"#;
const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

#[test]
fn sends_a_span_for_the_run_each_call_and_each_command_nested_as_they_ran() {
    let (r, collector) = traced(&[], "run --otlp-endpoint URL all");
    assert_eq!(r.code, 0);
    let spans = collector.spans();
    let root = named(&spans, "lask run all");
    assert_eq!(root.text("parentSpanId"), "");
    assert_eq!(root.attribute("stringValue", "lask.function"), Some("all"));
    let all = named(&spans, "all");
    assert_eq!(all.text("parentSpanId"), root.text("spanId"));
    let builds = spans.iter().filter(|s| s.text("name") == "build");
    let mut builds: Vec<&str> = builds
        .map(|build| {
            assert_eq!(build.text("parentSpanId"), all.text("spanId"));
            build.text("spanId")
        })
        .collect();
    let commands = spans.iter().filter(|s| s.text("name").starts_with("$ "));
    let mut ran_in: Vec<&str> = commands
        .map(|command| {
            let line = command.attribute("stringValue", "process.command_line");
            assert_contains!(line.unwrap(), "***");
            command.text("parentSpanId")
        })
        .collect();
    builds.sort();
    ran_in.sort();
    assert_eq!(builds.len(), 2);
    assert_eq!(ran_in, builds);
    for span in &spans {
        assert_eq!(span.text("traceId"), root.text("traceId"));
    }
    // What is exported is masked as stderr is.
    for request in collector.requests("/v1/traces") {
        assert_lacks!(request.body, "s3cr3t-value-123");
    }
}

#[test]
fn marks_a_failed_run_call_and_command_as_errors_and_keeps_the_exit_code() {
    let collector = Collector::new();
    let dir = project(&[("main.lask", SRC)]);
    let r = dir
        .env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &collector.url())])
        .lask("run bad");
    assert_eq!(r.code, 3);
    let spans = collector.spans();
    for name in ["lask run bad", "bad", "$ sh -c \"exit 3\""] {
        assert!(named(&spans, name).failed(), "{name}");
    }
    let root = named(&spans, "lask run bad");
    assert_eq!(root.attribute("intValue", "process.exit.code"), Some("3"));
}

#[test]
fn continues_the_trace_of_traceparent_which_also_names_the_runs_trace() {
    let (r, collector) = traced(
        &[("TRACEPARENT", TRACEPARENT)],
        "run --log-format json --otlp-endpoint URL all",
    );
    assert_eq!(r.code, 0);
    let spans = collector.spans();
    for span in &spans {
        assert_eq!(span.text("traceId"), "4bf92f3577b34da6a3ce929d0e0e4736");
    }
    let root = named(&spans, "lask run all");
    assert_eq!(root.text("parentSpanId"), "00f067aa0ba902b7");
    assert_contains!(r.err, r#""traceId":"4bf92f3577b34da6a3ce929d0e0e4736""#);
}

#[test]
fn maps_a_trace_id_that_is_not_a_trace_id_and_keeps_it_as_an_attribute() {
    let (_, collector) = traced(&[], "run --trace-id build-42 --otlp-endpoint URL all");
    let spans = collector.spans();
    let root = named(&spans, "lask run all");
    assert_eq!(
        root.attribute("stringValue", "lask.trace_id"),
        Some("build-42")
    );
    assert_eq!(root.text("traceId").len(), 32);
}

#[test]
fn sends_the_headers_of_otel_exporter_otlp_headers() {
    let (_, collector) = traced(
        &[("OTEL_EXPORTER_OTLP_HEADERS", "x-token=abc%3D")],
        "run --otlp-endpoint URL all",
    );
    let requests = collector.requests("/v1/traces");
    assert!(!requests.is_empty());
    for request in requests {
        assert_eq!(request.header("x-token"), Some("abc="));
    }
}

#[test]
fn warns_when_the_trace_cannot_be_sent_and_the_run_is_unaffected() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("eval --otlp-endpoint http://127.0.0.1:9 all");
    assert_eq!(r.code, 0);
    assert_contains!(
        r.err,
        "W-OBS-EXPORT: could not send the trace to http://127.0.0.1:9/v1/traces"
    );
}

#[test]
fn puts_the_span_ids_on_the_events_and_the_start_lines_of_the_json_lines() {
    let r = project(&[("main.lask", SRC)]).lask("run --log-format json all");
    assert_eq!(r.code, 0);
    let events = json_lines(&r.err);
    let calls = |name: &str| -> Vec<&Json> {
        let of = |e: &&Json| {
            text(e, "kind") == "call" && e.get("function").is_some_and(|f| text(f, "name") == name)
        };
        events.iter().filter(of).collect()
    };
    let [all] = calls("all")[..] else {
        panic!("{}", r.err);
    };
    // The span of the run is the parent of the first call.
    assert_ne!(text(all, "parentSpanId"), "");
    let builds = calls("build");
    assert_eq!(builds.len(), 2);
    for build in &builds {
        assert_eq!(text(build, "parentSpanId"), text(all, "spanId"));
    }
    let starts = events.iter().filter(|e| text(e, "event") == "start");
    let mut ran_in: Vec<&str> = starts
        .map(|start| {
            assert_ne!(text(start, "spanId"), "");
            text(start, "parentSpanId")
        })
        .collect();
    let mut builds: Vec<&str> = builds.iter().map(|build| text(build, "spanId")).collect();
    builds.sort();
    ran_in.sort();
    assert_eq!(ran_in, builds);
}
