//! The log of commands (spec 12.3), the summary of a run (12.9) and the
//! export to a collector (12.10, 12.11).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lask_runtime::telemetry::command_log::{CommandEvent, CommandKind, command_summary};
use lask_runtime::telemetry::otlp::{
    Attr, Config, Record, Severity, Signal, Span, encode_logs, encode_spans, parse_traceparent,
    trace_id,
};
use lask_runtime::telemetry::summary::{
    CommandEnd, CommandRow, Outcome, Subject, Summary, duration_text,
};
use lask_syntax::json::Json;
use lask_syntax::number::Number;
use lask_testing::{assert_contains, assert_lacks};

/// The midnight that 2026-07-23 begins with.
fn midnight() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_784_764_800)
}

fn image() -> Json {
    Json::object([
        ("$type", Json::string("Environment")),
        ("kind", Json::string("docker")),
        (
            "params",
            Json::object([("image", Json::string("golang:1.22"))]),
        ),
    ])
}

fn event(kind: CommandKind) -> CommandEvent {
    CommandEvent {
        time: midnight() + Duration::from_millis((10 * 3600 + 15 * 60) * 1000 + 4123),
        env: "#golang:1.22".into(),
        env_json: image(),
        number: 1,
        command: "go build ./...".into(),
        kind,
        span: None,
        parent: None,
    }
}

fn line(stream: u8, text: &str) -> CommandKind {
    CommandKind::Line(stream, text.into())
}

#[track_caller]
fn check_text(kind: CommandKind, expected: &str) {
    let start = "2026-07-23T10:15:04.123Z [#golang:1.22:1] ";
    assert_eq!(event(kind).text(), format!("{start}{expected}"));
}

#[test]
fn the_line_of_a_start_has_the_command() {
    check_text(CommandKind::Start, "$ go build ./...");
}

#[test]
fn a_line_of_the_output_has_its_stream() {
    check_text(line(1, "compiling module..."), "1| compiling module...");
}

#[test]
fn a_line_of_the_error_output_has_its_stream() {
    check_text(
        line(2, "warning: unused variable"),
        "2| warning: unused variable",
    );
}

#[test]
fn the_line_of_an_exit_has_the_code() {
    check_text(CommandKind::Exit(0), "exit 0");
}

#[test]
fn a_command_that_was_stopped_is_killed() {
    check_text(CommandKind::Killed, "killed");
}

#[test]
fn the_environment_has_the_number_of_the_command() {
    let event = CommandEvent {
        number: 42,
        ..event(CommandKind::Exit(0))
    };
    assert_eq!(
        event.text(),
        "2026-07-23T10:15:04.123Z [#golang:1.22:42] exit 0"
    );
}

#[test]
fn only_the_start_has_the_command() {
    assert_lacks!(event(line(1, "x")).text(), "go build");
}

#[test]
fn a_long_command_is_cut() {
    assert_eq!(command_summary(&"x".repeat(300)).chars().count(), 256);
}

/// A field of the line that a kind of event gives.
fn field(kind: CommandKind, name: &str) -> Option<Json> {
    event(kind).json(&"t-1".into()).get(name).cloned()
}

fn text(t: &str) -> Option<Json> {
    Some(Json::string(t))
}

fn integer(n: i64) -> Option<Json> {
    Some(Json::Number(Number::from(n)))
}

#[test]
fn every_line_has_the_common_fields() {
    for kind in [CommandKind::Start, line(1, "hello"), CommandKind::Exit(0)] {
        let field = |name| field(kind.clone(), name);
        assert_eq!(field("timestamp"), text("2026-07-23T10:15:04.123Z"));
        assert_eq!(field("traceId"), text("t-1"));
        assert_eq!(field("exec"), integer(1));
        assert!(field("level").is_some());
    }
}

#[test]
fn the_object_of_a_start_has_the_command_and_the_environment() {
    let field = |name| field(CommandKind::Start, name);
    assert_eq!(field("event"), text("start"));
    assert_eq!(field("command"), text("go build ./..."));
    assert_eq!(field("env"), Some(image()));
    assert_eq!(field("level"), text("info"));
}

#[test]
fn the_object_of_a_line_has_neither() {
    let field = |name| field(line(1, "hello"), name);
    assert_eq!(field("stream"), text("1"));
    assert_eq!(field("message"), text("hello"));
    assert_eq!(field("command"), None);
    assert_eq!(field("env"), None);
}

#[test]
fn the_object_of_an_exit_has_the_code() {
    let field = |name| field(CommandKind::Exit(0), name);
    assert_eq!(field("event"), text("exit"));
    assert_eq!(field("code"), integer(0));
    assert_eq!(field("level"), text("info"));
}

#[test]
fn an_exit_that_is_no_success_is_a_warning() {
    let field = |name| field(CommandKind::Exit(7), name);
    assert_eq!(field("code"), integer(7));
    assert_eq!(field("level"), text("warn"));
}

#[test]
fn the_object_of_a_command_that_was_stopped_is_a_warning() {
    let field = |name| field(CommandKind::Killed, name);
    assert_eq!(field("event"), text("killed"));
    assert_eq!(field("level"), text("warn"));
    assert_eq!(field("code"), None);
}

#[test]
fn an_object_is_one_line() {
    let line = event(line(2, "e")).json(&"t-1".into()).to_string();
    assert_lacks!(line, "\n");
    assert!(matches!(Json::parse(&line), Ok(Json::Object(_))));
}

#[test]
fn a_duration_is_written_by_its_size() {
    let text = |seconds| duration_text(Duration::from_secs_f64(seconds));
    assert_eq!(
        [0.04, 12.44, 185.0, 3725.0].map(text),
        ["0.0s", "12.4s", "3m05s", "1h02m"]
    );
}

fn row(number: u64, command: &str, end: Option<(f64, CommandEnd)>) -> CommandRow {
    CommandRow {
        number,
        env: "#local".into(),
        env_json: Json::object::<&str>([]),
        command: command.into(),
        end: end.map(|(took, end)| (Duration::from_secs_f64(took), end)),
    }
}

fn summary(subject: Subject, outcome: Outcome, took: f64, rows: Vec<CommandRow>) -> Vec<String> {
    let summary = Summary {
        subject,
        module: "main.lask".into(),
        outcome,
        duration: Duration::from_secs_f64(took),
        commands: rows,
    };
    summary.text()
}

#[test]
fn a_summary_aligns_its_rows_and_counts_how_the_commands_ended() {
    let rows = vec![
        row(1, "make build", Some((3.1, CommandEnd::Exit(0)))),
        row(2, "npm test", Some((8.9, CommandEnd::Exit(1)))),
        row(3, "sleep 9", Some((0.2, CommandEnd::Killed))),
        row(4, "true", None),
    ];
    let deploy = Subject::Function("deploy".into());
    assert_eq!(
        summary(deploy, Outcome::Failed(1), 12.4, rows),
        [
            "summary: deploy (main.lask) failed with exit code 1 after 12.4s",
            "  #1  #local  make build  3.1s  exit 0",
            "  #2  #local  npm test    8.9s  exit 1",
            "  #3  #local  sleep 9     0.2s  killed",
            "  #4  #local  true        -     unfinished",
            "  4 commands: 1 succeeded, 1 failed, 1 killed, 1 unfinished",
        ]
    );
}

#[test]
fn a_summary_without_commands_is_one_line() {
    let npm = Subject::Command("npm".into());
    assert_eq!(
        summary(npm, Outcome::Interrupted(130), 1.0, vec![]),
        ["summary: cmd npm (main.lask) was interrupted (exit code 130) after 1.0s"]
    );
}

#[test]
fn a_command_of_many_lines_is_its_first_in_a_summary() {
    let row = row(1, "echo a\necho b", Some((0.1, CommandEnd::Exit(0))));
    let lines = summary(
        Subject::Function("f".into()),
        Outcome::Succeeded,
        1.0,
        vec![row],
    );
    assert_eq!(lines[1], "  #1  #local  echo a ...  0.1s  exit 0");
}

type Variables<'a> = &'a [(&'a str, &'a str)];

fn config(
    signal: Signal,
    option: Option<&str>,
    env: Variables,
) -> (Option<Config>, Option<String>) {
    signal.config(option, &|name| {
        let found = env.iter().find(|(k, _)| *k == name);
        found.map(|(_, v)| v.to_string())
    })
}

fn endpoint(signal: Signal, option: Option<&str>, env: Variables) -> Option<String> {
    config(signal, option, env).0.map(|c| c.endpoint)
}

const ENDPOINT: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";

#[test]
fn nothing_is_exported_unless_it_is_asked_for() {
    assert_eq!(endpoint(Signal::Traces, None, &[]), None);
}

#[test]
fn the_option_is_the_base_of_the_traces() {
    for option in ["http://c:4318", "http://c:4318/", "http://c:4318/v1/traces"] {
        let at = endpoint(Signal::Traces, Some(option), &[]);
        assert_eq!(at.as_deref(), Some("http://c:4318/v1/traces"));
    }
}

#[test]
fn the_variable_of_the_traces_is_their_whole_url() {
    let base = (ENDPOINT, "http://e:4318");
    let traces = ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://t/x");
    let at = |env: Variables| endpoint(Signal::Traces, None, env);
    assert_eq!(at(&[base]).as_deref(), Some("http://e:4318/v1/traces"));
    assert_eq!(at(&[base, traces]).as_deref(), Some("http://t/x"));
}

#[test]
fn the_variables_turn_the_export_off_but_not_the_option() {
    let base = (ENDPOINT, "http://e");
    let off = [
        ("OTEL_SDK_DISABLED", "TRUE"),
        ("OTEL_TRACES_EXPORTER", "none"),
    ];
    for off in off {
        assert_eq!(endpoint(Signal::Traces, None, &[base, off]), None);
    }
    let at = endpoint(Signal::Traces, Some("http://f"), &[off[0]]);
    assert_eq!(at.as_deref(), Some("http://f/v1/traces"));
}

#[test]
fn the_headers_the_service_and_the_resource_are_read() {
    let resource = (
        "OTEL_RESOURCE_ATTRIBUTES",
        "service.name=ci,deployment.environment=prod",
    );
    let headers = (
        "OTEL_EXPORTER_OTLP_HEADERS",
        "authorization=Basic%20abc, x-team = ops",
    );
    let read = |env: Variables| config(Signal::Traces, Some("http://c"), env).0.unwrap();
    let pair = |(k, v): (&str, &str)| (k.to_string(), v.to_string());
    let both = [headers, resource];
    let both = read(&both);
    assert_eq!(
        both.headers,
        [("authorization", "Basic abc"), ("x-team", "ops")].map(pair)
    );
    assert_eq!(both.service, "ci");
    assert_eq!(
        both.resource,
        [("deployment.environment", "prod")].map(pair)
    );
    let named = [("OTEL_SERVICE_NAME", "svc"), resource];
    let named = read(&named);
    assert_eq!(named.service, "svc");
}

const PROTOCOL: &str = "OTEL_EXPORTER_OTLP_PROTOCOL";

#[test]
fn a_protocol_other_than_json_over_http_is_warned_of() {
    let warning = |protocol| {
        let env = [(PROTOCOL, protocol)];
        config(Signal::Traces, Some("http://c"), &env).1
    };
    assert!(warning("grpc").is_some());
    assert_eq!(warning("http/json"), None);
}

#[test]
fn the_option_and_the_base_variable_are_the_base_of_the_logs() {
    let at = endpoint(Signal::Logs, Some("http://c:4318/"), &[]);
    assert_eq!(at.as_deref(), Some("http://c:4318/v1/logs"));
    let at = endpoint(Signal::Logs, None, &[(ENDPOINT, "http://e:4318")]);
    assert_eq!(at.as_deref(), Some("http://e:4318/v1/logs"));
}

#[test]
fn the_logs_have_a_url_of_their_own() {
    let own = ("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", "http://l/x");
    let traces = ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://t/x");
    let at = |env: Variables| endpoint(Signal::Logs, None, env);
    assert_eq!(at(&[own]).as_deref(), Some("http://l/x"));
    assert_eq!(at(&[traces]), None);
}

#[test]
fn the_logs_are_turned_off_by_a_variable_of_their_own() {
    let base = (ENDPOINT, "http://e");
    let at = |off| endpoint(Signal::Logs, None, &[base, (off, "none")]);
    assert_eq!(at("OTEL_LOGS_EXPORTER"), None);
    let traces = at("OTEL_TRACES_EXPORTER");
    assert_eq!(traces.as_deref(), Some("http://e/v1/logs"));
}

#[test]
fn the_logs_prefer_headers_of_their_own() {
    let env = [
        ("OTEL_EXPORTER_OTLP_HEADERS", "a=1"),
        ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", "b=2"),
    ];
    let config = config(Signal::Logs, Some("http://c"), &env).0.unwrap();
    assert_eq!(config.headers, [("b".into(), "2".into())]);
}

#[test]
fn the_warning_of_a_protocol_is_the_same_for_both_signals() {
    let warning = |signal| config(signal, Some("http://c"), &[(PROTOCOL, "grpc")]).1;
    assert_eq!(warning(Signal::Logs), warning(Signal::Traces));
}

const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const SPAN: &str = "00f067aa0ba902b7";

#[test]
fn a_trace_id_in_the_form_of_opentelemetry_stays_and_another_is_hashed() {
    assert_eq!(&*trace_id(TRACE), TRACE);
    let build = trace_id("build-42");
    assert_ne!(&*build, "build-42");
    assert_eq!(trace_id("build-42"), build);
    assert_eq!(build.len(), 32);
    let zeros = "0".repeat(32);
    assert_ne!(*trace_id(&zeros), *zeros);
}

#[test]
fn a_traceparent_has_a_trace_and_a_span() {
    let header = |span| format!("00-{TRACE}-{span}-01");
    assert_eq!(
        parse_traceparent(&header(SPAN)),
        Some((TRACE.into(), SPAN.into()))
    );
    assert_eq!(parse_traceparent(&header("0000000000000000")), None);
    assert_eq!(parse_traceparent("garbage"), None);
}

fn collector(endpoint: &str) -> Config {
    Config {
        endpoint: endpoint.into(),
        headers: vec![],
        service: "lask".into(),
        resource: vec![],
    }
}

fn encoded(span: Span) -> String {
    let collector = collector("http://c/v1/traces");
    let json = encode_spans(&collector, &TRACE.into(), "0.19.0", &[span]);
    assert!(json.get("resourceSpans").is_some());
    json.to_string()
}

fn span(name: &str, start: Duration, end: Duration) -> Span {
    Span {
        name: name.into(),
        id: SPAN.into(),
        parent: None,
        start: midnight() + start,
        end: midnight() + end,
        attrs: vec![],
        error: None,
        exception: None,
    }
}

#[test]
fn spans_are_encoded_in_the_json_of_otlp() {
    let json = encoded(Span {
        parent: Some("1111111111111111".into()),
        attrs: vec![("lask.exec", Attr::Int(3))],
        error: Some("exit 1".into()),
        ..span("build", Duration::ZERO, Duration::from_millis(1500))
    });
    for part in [
        r#""startTimeUnixNano":"1784764800000000000""#,
        r#""endTimeUnixNano":"1784764801500000000""#,
        r#""intValue":"3""#,
        r#""parentSpanId":"1111111111111111""#,
        r#""status":{"code":2,"message":"exit 1"}"#,
    ] {
        assert_contains!(json, part);
    }
}

#[test]
fn a_span_ends_at_the_next_millisecond() {
    let (start, end) = (
        Duration::from_nanos(123_400),
        Duration::from_nanos(734_352_100),
    );
    let json = encoded(span("run", start, end));
    assert_contains!(json, r#""startTimeUnixNano":"1784764800000123400""#);
    assert_contains!(json, r#""endTimeUnixNano":"1784764800735000000""#);
}

#[test]
fn records_are_encoded_in_the_json_of_otlp() {
    let record = Record {
        time: midnight(),
        severity: Severity::Warn,
        body: "exit 1".into(),
        span: SPAN.into(),
        attrs: vec![("lask.exec", Attr::Int(3))],
    };
    let collector = collector("http://c/v1/logs");
    let json = encode_logs(&collector, &TRACE.into(), "0.19.0", &[record]);
    assert!(json.get("resourceLogs").is_some());
    let json = json.to_string();
    for part in [
        r#""timeUnixNano":"1784764800000000000""#,
        r#""severityNumber":13"#,
        r#""severityText":"warn""#,
        r#""body":{"stringValue":"exit 1"}"#,
        r#""traceId":"4bf92f3577b34da6a3ce929d0e0e4736""#,
        r#""spanId":"00f067aa0ba902b7""#,
    ] {
        assert_contains!(json, part);
    }
}
