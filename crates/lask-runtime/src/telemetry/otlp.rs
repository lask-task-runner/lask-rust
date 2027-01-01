//! The export of a run over OTLP/HTTP, encoded as JSON: its trace (spec
//! 12.10) and its logs (12.11).
//!
//! A run is one trace: a root span for it, and one for each call of a
//! declared function and each command. What it writes on standard error is
//! sent as log records, each with the span it belongs to. Both go out in
//! batches, every few seconds and at the end. That something could not be
//! sent is a warning, and never changes the run.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lask_eval::events::{Event, EventKind, SpanId, TraceId, hex, new_span_id};
use lask_eval::text::strip;
use lask_syntax::json::Json;
use sha2::{Digest, Sha256};

use super::Observer;
use super::command_log::{CommandEvent, CommandKind, command_summary, cut, integer};
use crate::http::{Call, Client};
use crate::process::lock;

/// Where a signal is sent, and as what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The URL it is posted to.
    pub endpoint: String,
    pub headers: Vec<(String, String)>,
    pub service: String,
    /// The attributes of the resource besides `service.name`.
    pub resource: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Traces,
    Logs,
}

impl Signal {
    /// The export of this signal that the option and the environment ask
    /// for, and a warning of what of it is not supported.
    ///
    /// `--otlp-endpoint` is a base, as `OTEL_EXPORTER_OTLP_ENDPOINT` is,
    /// and wins over the variables that turn the export off. The variable
    /// of the signal itself is its whole URL.
    pub fn config(
        self,
        option: Option<&str>,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> (Option<Config>, Option<String>) {
        let (name, path) = match self {
            Signal::Traces => ("TRACES", "/v1/traces"),
            Signal::Logs => ("LOGS", "/v1/logs"),
        };
        let set = |name: &str| {
            let value = env(name)?;
            Some(strip(&value).to_string()).filter(|v| !v.is_empty())
        };
        let own = |setting: &str| {
            set(&format!("OTEL_EXPORTER_OTLP_{name}_{setting}"))
                .or_else(|| set(&format!("OTEL_EXPORTER_OTLP_{setting}")))
        };
        let is = |name: &str, value: &str| set(name).is_some_and(|v| v.to_lowercase() == value);
        let at = |base: &str| match base.ends_with(path) {
            true => base.to_string(),
            false => format!("{}{path}", base.trim_end_matches('/')),
        };
        let endpoint = match option {
            Some(base) => Some(at(base)),
            None if is("OTEL_SDK_DISABLED", "true") => None,
            None if is(&format!("OTEL_{name}_EXPORTER"), "none") => None,
            None => set(&format!("OTEL_EXPORTER_OTLP_{name}_ENDPOINT"))
                .or_else(|| Some(at(&set("OTEL_EXPORTER_OTLP_ENDPOINT")?))),
        };
        let Some(endpoint) = endpoint else {
            return (None, None);
        };
        let pairs = |text: Option<String>| -> Vec<(String, String)> {
            let text = text.unwrap_or_default();
            let pair = |item: &str| {
                let (name, value) = item.split_once('=')?;
                let name = strip(name);
                (!name.is_empty()).then(|| (url_decoded(name), url_decoded(strip(value))))
            };
            text.split(',').filter_map(pair).collect()
        };
        let mut resource = pairs(set("OTEL_RESOURCE_ATTRIBUTES"));
        let named = resource.iter().find(|(k, _)| k == "service.name");
        let named = named.map(|(_, v)| v.clone());
        resource.retain(|(k, _)| k != "service.name");
        let config = Config {
            endpoint,
            headers: pairs(own("HEADERS")),
            service: set("OTEL_SERVICE_NAME")
                .or(named)
                .unwrap_or_else(|| "lask".into()),
            resource,
        };
        // In the same words for either signal, so that a variable both
        // read is reported once.
        let protocol = own("PROTOCOL").filter(|p| p.to_lowercase() != "http/json");
        let warning =
            protocol.map(|p| format!("OTLP protocol '{p}' is not supported; http/json is used"));
        (Some(config), warning)
    }
}

fn url_decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let digit = |b: u8| (b as char).to_digit(16);
        rest = match after {
            [a, b, after @ ..] if *first == b'%' && digit(*a).is_some() && digit(*b).is_some() => {
                let code = digit(*a).unwrap_or(0) * 16 + digit(*b).unwrap_or(0);
                bytes.push(code as u8);
                after
            }
            after => {
                bytes.push(*first);
                after
            }
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The identifier of a trace in OpenTelemetry (12.5): that of lask if it
/// has its form, and otherwise made from it, so that one always gives the
/// same.
pub fn trace_id(trace: &str) -> TraceId {
    if is_id(trace, 32) {
        trace.into()
    } else {
        hex(&Sha256::digest(trace)[..16]).into()
    }
}

fn is_id(text: &str, length: usize) -> bool {
    let is_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    text.len() == length && text.bytes().all(is_hex) && text.bytes().any(|b| b != b'0')
}

/// The trace and the parent span of a W3C `traceparent` header.
pub fn parse_traceparent(header: &str) -> Option<(TraceId, SpanId)> {
    let header = strip(header).to_lowercase();
    let parts: Vec<&str> = header.split('-').collect();
    let [version, trace, span, flags] = parts[..] else {
        return None;
    };
    let is_version = version == "00" || (is_id(version, 2) && version != "ff");
    let are_flags = flags.len() == 2 && flags.bytes().all(|b| b.is_ascii_hexdigit());
    (is_version && is_id(trace, 32) && is_id(span, 16) && are_flags)
        .then(|| (trace.into(), span.into()))
}

/// The value of an attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attr {
    Text(String),
    Int(i64),
    Bool(bool),
}

pub type Attrs = Vec<(&'static str, Attr)>;

fn text(value: impl Into<String>) -> Attr {
    Attr::Text(value.into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub name: String,
    pub id: SpanId,
    pub parent: Option<SpanId>,
    pub start: SystemTime,
    pub end: SystemTime,
    pub attrs: Attrs,
    /// Why it failed.
    pub error: Option<String>,
    /// The exception that ended it, as an event of the span.
    pub exception: Option<Attrs>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub time: SystemTime,
    pub severity: Severity,
    pub body: String,
    pub span: SpanId,
    pub attrs: Attrs,
}

fn list<T>(items: &[T], json: impl Fn(&T) -> Json) -> Json {
    Json::Array(items.iter().map(json).collect())
}

fn attrs_json<K: AsRef<str>>(attrs: &[(K, Attr)]) -> Json {
    list(attrs, |(key, value)| {
        let value = match value {
            Attr::Text(t) => ("stringValue", Json::string(t.as_str())),
            // A 64-bit integer is a string in the JSON of protobuf.
            Attr::Int(n) => ("intValue", Json::string(n.to_string())),
            Attr::Bool(b) => ("boolValue", Json::Bool(*b)),
        };
        Json::object([
            ("key", Json::string(key.as_ref())),
            ("value", Json::object([value])),
        ])
    })
}

/// Nanoseconds since 1970, as a string.
fn nanos(time: SystemTime) -> Json {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    Json::string(since.as_nanos().to_string())
}

/// The same, rounded up to the millisecond: a viewer that finds the logs of
/// a span by its time has it in milliseconds, cut down, and would miss the
/// lines of its last one. Every child still ends within its parent.
fn nanos_up(time: SystemTime) -> Json {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    Json::string((since.as_nanos().div_ceil(1_000_000) * 1_000_000).to_string())
}

/// What a batch is sent in: the resource, and the version of lask.
fn envelope(config: &Config, version: &str, names: [&'static str; 3], items: Json) -> Json {
    let [resources, scopes, name] = names;
    let mut attrs = vec![("service.name", text(&config.service))];
    attrs.extend(config.resource.iter().map(|(k, v)| (&**k, text(v))));
    let scope = Json::object([
        ("name", Json::string("lask")),
        ("version", Json::string(version)),
    ]);
    let scope = Json::object([("scope", scope), (name, items)]);
    let resource = Json::object([("attributes", attrs_json(&attrs))]);
    let resource = Json::object([("resource", resource), (scopes, Json::Array(vec![scope]))]);
    Json::object([(resources, Json::Array(vec![resource]))])
}

/// An `ExportTraceServiceRequest`.
pub fn encode_spans(config: &Config, trace: &TraceId, version: &str, spans: &[Span]) -> Json {
    let span = |span: &Span| {
        let status = span.error.as_ref().map(|message| {
            [
                ("code", integer(2)),
                ("message", Json::string(message.as_str())),
            ]
        });
        let exception = |attrs: &Attrs| {
            Json::object([
                ("timeUnixNano", nanos(span.end)),
                ("name", Json::string("exception")),
                ("attributes", attrs_json(attrs)),
            ])
        };
        let mut fields = vec![
            ("traceId", Json::String(trace.clone())),
            ("spanId", Json::String(span.id.clone())),
            ("name", Json::string(span.name.as_str())),
            // Internal: neither a client nor a server.
            ("kind", integer(1)),
            ("startTimeUnixNano", nanos(span.start)),
            ("endTimeUnixNano", nanos_up(span.end)),
            ("attributes", attrs_json(&span.attrs)),
            (
                "events",
                Json::Array(span.exception.iter().map(exception).collect()),
            ),
            ("status", Json::object(status.into_iter().flatten())),
        ];
        if let Some(parent) = &span.parent {
            fields.push(("parentSpanId", Json::String(parent.clone())));
        }
        Json::object(fields)
    };
    let names = ["resourceSpans", "scopeSpans", "spans"];
    envelope(config, version, names, list(spans, span))
}

/// An `ExportLogsServiceRequest`.
pub fn encode_logs(config: &Config, trace: &TraceId, version: &str, records: &[Record]) -> Json {
    let record = |record: &Record| {
        let (severity, name) = match record.severity {
            Severity::Info => (9, "info"),
            Severity::Warn => (13, "warn"),
            Severity::Error => (17, "error"),
        };
        Json::object([
            ("timeUnixNano", nanos(record.time)),
            ("observedTimeUnixNano", nanos(record.time)),
            ("severityNumber", integer(severity)),
            ("severityText", Json::string(name)),
            (
                "body",
                Json::object([("stringValue", Json::string(record.body.as_str()))]),
            ),
            ("attributes", attrs_json(&record.attrs)),
            ("traceId", Json::String(trace.clone())),
            ("spanId", Json::String(record.span.clone())),
        ])
    };
    let names = ["resourceLogs", "scopeLogs", "logRecords"];
    envelope(config, version, names, list(records, record))
}

/// Posts one request. Why it failed is in a few words.
fn post(config: &Config, body: &Json) -> Result<(), String> {
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    headers.extend(config.headers.iter().cloned());
    let body = body.to_string();
    let call = Call {
        method: "POST",
        url: &config.endpoint,
        headers: &headers,
        body: Some(body.as_bytes()),
        timeout: PATIENCE,
    };
    match Client::following().send(&call) {
        Ok(response) if response.is_success() => Ok(()),
        Ok(response) => Err(format!("HTTP {}", response.status)),
        Err(e) => Err(e.split_whitespace().collect::<Vec<_>>().join(" ")),
    }
}

/// How long a batch is waited with, and how long its being sent is.
const PATIENCE: Duration = Duration::from_secs(5);

/// How many items are in a batch, and how many are held unsent before the
/// next is dropped.
pub const BATCH: usize = 512;
pub const PENDING: usize = 10_000;

/// What a run is sent as.
#[derive(Clone)]
pub struct Identity {
    pub trace: TraceId,
    pub version: &'static str,
    /// The span of the run itself.
    pub root: SpanId,
}

/// Sends items in batches, from a thread of its own.
struct Exporter<T> {
    items: Sender<T>,
    state: Arc<State>,
    endpoint: String,
    over: Mutex<Receiver<()>>,
}

#[derive(Default)]
struct State {
    /// The items not taken into a batch yet.
    waiting: AtomicUsize,
    dropped: AtomicUsize,
    failure: Mutex<Option<String>>,
}

type Encode<T> = fn(&Config, &TraceId, &str, &[T]) -> Json;

impl<T: Send + 'static> Exporter<T> {
    fn start(config: Config, identity: Identity, encode: Encode<T>) -> Exporter<T> {
        let (items, received) = channel::<T>();
        let (ended, over) = channel();
        let state = Arc::new(State::default());
        let (endpoint, sending) = (config.endpoint.clone(), state.clone());
        thread::spawn(move || {
            let send = |batch: &mut Vec<T>| {
                if batch.is_empty() {
                    return;
                }
                let body = encode(&config, &identity.trace, identity.version, batch);
                // What failed is not sent again: a collector that is down
                // is not tried at the cost of the run.
                if let Err(e) = post(&config, &body) {
                    lock(&sending.failure).get_or_insert(e);
                }
                sending.waiting.fetch_sub(batch.len(), Ordering::Relaxed);
                batch.clear();
            };
            let mut batch = Vec::new();
            let mut due = std::time::Instant::now() + PATIENCE;
            loop {
                let left = due.saturating_duration_since(std::time::Instant::now());
                let next = received.recv_timeout(left);
                let goes_on = !matches!(next, Err(RecvTimeoutError::Disconnected));
                let is_due = next.is_err();
                batch.extend(next);
                if is_due || batch.len() == BATCH {
                    send(&mut batch);
                    due = std::time::Instant::now() + PATIENCE;
                }
                if !goes_on {
                    break;
                }
            }
            let _nobody = ended.send(());
        });
        Exporter {
            items,
            state,
            endpoint,
            over: Mutex::new(over),
        }
    }

    fn add(&self, item: T) {
        if self.state.waiting.load(Ordering::Relaxed) >= PENDING {
            self.state.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.state.waiting.fetch_add(1, Ordering::Relaxed);
        let _over = self.items.send(item);
    }

    /// Sends what is left, for some seconds at most, and gives the warning
    /// of what was not.
    fn finish(self, what: &str) -> Option<String> {
        drop(self.items);
        let in_time = lock(&self.over).recv_timeout(PATIENCE).is_ok();
        let failure = lock(&self.state.failure).take();
        let mut reasons: Vec<String> = failure.into_iter().collect();
        if reasons.is_empty() && !in_time {
            reasons.push("timed out".into());
        }
        match self.state.dropped.load(Ordering::Relaxed) {
            0 => {}
            n => reasons.push(format!(
                "{n} log record{} dropped, the collector not keeping up with the output",
                if n == 1 { " was" } else { "s were" }
            )),
        }
        let (endpoint, reasons) = (&self.endpoint, reasons.join("; "));
        (!reasons.is_empty()).then(|| format!("could not send the {what} to {endpoint}: {reasons}"))
    }
}

/// The span of the run.
pub struct Root {
    /// `lask run deploy`.
    pub name: String,
    pub attrs: Attrs,
    /// The span the run goes on, as `TRACEPARENT` names it.
    pub parent: Option<SpanId>,
}

/// Makes the trace of a run.
pub struct Tracer {
    identity: Identity,
    root: Root,
    start: SystemTime,
    /// What has started and not ended. A command is known by its number.
    calls: Mutex<BTreeMap<SpanId, Span>>,
    commands: Mutex<BTreeMap<u64, Span>>,
    exporter: Mutex<Option<Exporter<Span>>>,
}

impl Tracer {
    /// Starts the span of the run.
    pub fn start(config: Config, identity: Identity, root: Root) -> Tracer {
        Tracer {
            exporter: Mutex::new(Some(Exporter::start(
                config,
                identity.clone(),
                encode_spans,
            ))),
            identity,
            root,
            start: SystemTime::now(),
            calls: Mutex::default(),
            commands: Mutex::default(),
        }
    }

    fn done(&self, span: Span) {
        if let Some(exporter) = &*lock(&self.exporter) {
            exporter.add(span);
        }
    }

    /// Ends the span of the run, and every one still open with it, and
    /// sends what was not. The warning says what could not be.
    pub fn finish(&self, code: i32, interrupted: bool) -> Option<String> {
        let now = SystemTime::now();
        let calls = std::mem::take(&mut *lock(&self.calls)).into_values();
        let commands = std::mem::take(&mut *lock(&self.commands)).into_values();
        for mut span in calls.chain(commands) {
            span.end = now;
            span.attrs.push(("lask.unfinished", Attr::Bool(true)));
            span.error = Some("unfinished".into());
            self.done(span);
        }
        let error = match code {
            _ if interrupted => Some(format!("interrupted (exit code {code})")),
            0 => None,
            _ => Some(format!("exit code {code}")),
        };
        let mut attrs = self.root.attrs.clone();
        attrs.push(("process.exit.code", Attr::Int(code.into())));
        self.done(Span {
            name: self.root.name.clone(),
            id: self.identity.root.clone(),
            parent: self.root.parent.clone(),
            start: self.start,
            end: now,
            attrs,
            error,
            exception: None,
        });
        let exporter = lock(&self.exporter).take();
        exporter?.finish("trace")
    }
}

impl Observer for Tracer {
    fn reads_events(&self) -> bool {
        true
    }

    fn event(&self, event: &Event) {
        let of_function = |name: &str| event.function.get(name)?.as_str().map(str::to_string);
        let payload = || text(cut(&event.payload.to_string(), 1024));
        if event.kind == EventKind::Call {
            let name = of_function("name").unwrap_or_else(|| "function".into());
            let mut attrs = vec![("code.function.name", text(&name))];
            attrs.extend(of_function("module").map(|m| ("code.file.path", text(m))));
            attrs.extend(of_function("type").map(|t| ("lask.function.type", text(t))));
            attrs.push(("lask.args", payload()));
            let span = Span {
                name,
                id: event.span.clone(),
                parent: event.parent.clone(),
                start: event.time,
                end: event.time,
                attrs,
                error: None,
                exception: None,
            };
            lock(&self.calls).insert(event.span.clone(), span);
            return;
        }
        let Some(mut span) = lock(&self.calls).remove(&event.span) else {
            return;
        };
        span.end = event.time;
        if event.kind == EventKind::Return {
            span.attrs.push(("lask.result", payload()));
        } else {
            let error = &event.payload;
            let message = error.get("message").and_then(Json::as_str);
            let message = message.unwrap_or("failed").to_string();
            let code = error.get("code").and_then(Json::as_i64);
            span.attrs
                .extend(code.map(|c| ("lask.error.code", Attr::Int(c))));
            span.exception = Some(vec![
                ("exception.type", text("lask.Error")),
                ("exception.message", text(&message)),
            ]);
            span.error = Some(message);
        }
        self.done(span);
    }

    fn command(&self, event: &CommandEvent) {
        let (attr, error) = match &event.kind {
            CommandKind::Line(..) => return,
            CommandKind::Start => {
                let parent = event.parent.as_ref().unwrap_or(&self.identity.root);
                let command = strip(event.command.split('\n').next().unwrap_or_default());
                let span = Span {
                    name: format!("$ {}", cut(command, 60)),
                    id: event.span.clone().unwrap_or_else(new_span_id),
                    parent: Some(parent.clone()),
                    start: event.time,
                    end: event.time,
                    attrs: vec![
                        (
                            "process.command_line",
                            text(command_summary(&event.command)),
                        ),
                        ("lask.env", text(&*event.env)),
                        ("lask.exec", Attr::Int(event.number as i64)),
                    ],
                    error: None,
                    exception: None,
                };
                lock(&self.commands).insert(event.number, span);
                return;
            }
            CommandKind::Exit(code) => (
                ("process.exit.code", Attr::Int((*code).into())),
                (*code != 0).then(|| format!("exit {code}")),
            ),
            CommandKind::Killed => (("lask.killed", Attr::Bool(true)), Some("killed".into())),
        };
        let Some(mut span) = lock(&self.commands).remove(&event.number) else {
            return;
        };
        span.end = event.time;
        span.attrs.push(attr);
        span.error = error;
        self.done(span);
    }
}

/// Sends the logs of a run.
pub struct Logger {
    root: SpanId,
    /// What every line of `log` has in common (12.2).
    context: Attrs,
    /// The spans of the commands that are running: only the line of its
    /// start has that of a command.
    spans: Mutex<BTreeMap<u64, SpanId>>,
    exporter: Mutex<Option<Exporter<Record>>>,
}

impl Logger {
    pub fn start(config: Config, identity: Identity, context: Attrs) -> Logger {
        Logger {
            root: identity.root.clone(),
            context,
            spans: Mutex::default(),
            exporter: Mutex::new(Some(Exporter::start(config, identity, encode_logs))),
        }
    }

    fn record(&self, record: Record) {
        if let Some(exporter) = &*lock(&self.exporter) {
            exporter.add(record);
        }
    }

    /// A diagnostic of the end of the run, as standard error shows it.
    pub fn diagnostic(&self, severity: Severity, code: &str, stage: &str, body: &str) {
        self.record(Record {
            time: SystemTime::now(),
            severity,
            body: body.into(),
            span: self.root.clone(),
            attrs: vec![("lask.error.code", text(code)), ("lask.stage", text(stage))],
        });
    }

    /// Sends what was not. The warning says what could not be.
    pub fn finish(&self) -> Option<String> {
        let exporter = lock(&self.exporter).take();
        exporter?.finish("logs")
    }
}

impl Observer for Logger {
    fn command(&self, event: &CommandEvent) {
        let mut spans = lock(&self.spans);
        if event.kind == CommandKind::Start {
            let span = event.span.as_ref().unwrap_or(&self.root);
            spans.insert(event.number, span.clone());
        }
        let span = match event.kind {
            CommandKind::Start | CommandKind::Line(..) => spans.get(&event.number).cloned(),
            CommandKind::Exit(_) | CommandKind::Killed => spans.remove(&event.number),
        };
        let mut attrs = vec![("lask.exec", Attr::Int(event.number as i64))];
        let mut severity = Severity::Info;
        let body = match &event.kind {
            CommandKind::Start => {
                attrs.push(("lask.env", text(&*event.env)));
                attrs.push(("lask.event", text("start")));
                format!("$ {}", event.command)
            }
            CommandKind::Line(stream, line) => {
                let stream = if *stream == 1 { "stdout" } else { "stderr" };
                attrs.push(("log.iostream", text(stream)));
                line.clone()
            }
            CommandKind::Exit(code) => {
                attrs.push(("lask.event", text("exit")));
                attrs.push(("process.exit.code", Attr::Int((*code).into())));
                if *code != 0 {
                    severity = Severity::Warn;
                }
                format!("exit {code}")
            }
            CommandKind::Killed => {
                attrs.push(("lask.event", text("killed")));
                severity = Severity::Warn;
                "killed".into()
            }
        };
        self.record(Record {
            time: event.time,
            severity,
            body,
            span: span.unwrap_or_else(|| self.root.clone()),
            attrs,
        });
    }

    fn log(&self, span: Option<&SpanId>, message: &str) {
        self.record(Record {
            time: SystemTime::now(),
            severity: Severity::Info,
            body: message.into(),
            span: span.unwrap_or(&self.root).clone(),
            attrs: self.context.clone(),
        });
    }
}
