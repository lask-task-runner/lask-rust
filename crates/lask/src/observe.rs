//! What a command that evaluates reports of itself besides its logs: the
//! summary of `--summary` (spec 12.9), and the trace and the logs that are
//! sent over OTLP (12.10, 12.11). All come from what the run tells of
//! itself, and all are finished however it ends.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::thread;
use std::time::SystemTime;

use lask_eval::events::{SpanId, TraceId, new_span_id, new_trace_id};
use lask_eval::value::{Failure, Value};
use lask_runtime::telemetry::otlp::{
    Attr, Identity, Logger, Root, Severity, Signal, Tracer, parse_traceparent, trace_id,
};
use lask_runtime::telemetry::summary::{Collector, Subject};
use lask_runtime::telemetry::{JsonLog, Lines, Observers, TextLog};
use lask_syntax::code::{AdvisoryCode, ErrorCode, Stage};
use lask_syntax::json::Json;
use lask_syntax::text::terminal_text;
use lask_syntax::token::Name;

use crate::args::Matches;
use crate::common::{Common, Exit, strings};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The trace a run is (spec 12.5), and the span it goes on.
#[derive(Clone)]
pub struct Trace {
    pub id: TraceId,
    parent: Option<SpanId>,
}

impl Trace {
    /// That of `--trace-id`, or else of `TRACEPARENT`, whose span the run
    /// then goes on, or a new one.
    pub fn of(common: &Common) -> Trace {
        if let Some(id) = &common.trace_id {
            return Trace {
                id: id.as_str().into(),
                parent: None,
            };
        }
        let header = std::env::var("TRACEPARENT").ok();
        match header.as_deref().and_then(parse_traceparent) {
            Some((id, span)) => Trace {
                id,
                parent: Some(span),
            },
            None => Trace {
                id: new_trace_id(),
                parent: None,
            },
        }
    }
}

/// The observation of a run.
pub struct Observation<'c> {
    common: &'c Common,
    pub trace: TraceId,
    /// The span of the run itself, in which its first calls are made.
    pub root: SpanId,
    /// Standard error, which every line of the run goes through.
    lines: Arc<Lines>,
    module: String,
    subject: Subject,
    /// What the run has, as the context of 12.2.
    function: Option<Name>,
    wants_summary: bool,
    collector: Arc<Collector>,
    tracer: Option<Arc<Tracer>>,
    logger: Option<Arc<Logger>>,
}

impl<'c> Observation<'c> {
    /// Begins it: the command (`run`), what it runs, the module of that,
    /// and the function as declared, if it is one.
    pub fn start(
        common: &'c Common,
        given: &Matches,
        trace: &Trace,
        verb: &str,
        subject: Subject,
        module: &str,
        function: Option<Name>,
    ) -> Observation<'c> {
        let root = new_span_id();
        let env = |name: &str| Some(std::env::var_os(name)?.to_string_lossy().into_owned());
        let endpoint = given.value("otlp-endpoint");
        let (traces, trace_warning) = Signal::Traces.config(endpoint, &env);
        let (logs, log_warning) = Signal::Logs.config(endpoint, &env);
        let identity = Identity {
            trace: trace_id(&trace.id),
            version: VERSION,
            root: root.clone(),
        };
        let (name, attr) = match &subject {
            Subject::Function(name) => (name, "lask.function"),
            Subject::Command(word) => (word, "lask.command"),
        };
        let attrs = vec![
            ("lask.module", Attr::Text(module.into())),
            (attr, Attr::Text(name.as_str().into())),
        ];
        let tracer = traces.map(|config| {
            let mut attrs = attrs.clone();
            if trace_id(&trace.id) != trace.id {
                attrs.push(("lask.trace_id", Attr::Text((&*trace.id).into())));
            }
            let run = Root {
                name: format!("lask {verb} {name}"),
                attrs,
                parent: trace.parent.clone(),
            };
            Arc::new(Tracer::start(config, identity.clone(), run))
        });
        let logger = logs.map(|config| Arc::new(Logger::start(config, identity, attrs)));
        let observation = Observation {
            common,
            trace: trace.id.clone(),
            root,
            lines: Lines::stderr(),
            module: module.into(),
            subject,
            function,
            wants_summary: given.has("summary"),
            collector: Arc::default(),
            tracer,
            logger,
        };
        let warnings: BTreeSet<String> = trace_warning.into_iter().chain(log_warning).collect();
        for warning in warnings {
            observation.warn(&warning);
        }
        observation
    }

    /// What the run tells of itself to.
    pub fn observers(&self) -> Observers {
        let mut all: Observers = vec![if self.common.log_json {
            let function = self.function.iter();
            let function = function.map(|f| ("function", Json::String(f.clone())));
            let module = [("module", Json::string(self.module.as_str()))];
            Arc::new(JsonLog {
                trace: self.trace.clone(),
                context: Json::object(module.into_iter().chain(function)),
                lines: self.lines.clone(),
            })
        } else {
            Arc::new(TextLog(self.lines.clone()))
        }];
        all.push(self.collector.clone());
        if let Some(tracer) = &self.tracer {
            all.push(tracer.clone());
        }
        if let Some(logger) = &self.logger {
            all.push(logger.clone());
        }
        all
    }

    /// A signal stopped the run.
    pub fn interrupted(&self) {
        self.collector.interrupted();
    }

    /// Writes an advisory of the run, and sends it: its text and its JSON.
    pub fn advise(&self, code: AdvisoryCode, message: &str, more: Vec<(&'static str, Json)>) {
        let text = format!("{}: {message}", code.text());
        self.lines.write(&if self.common.log_json {
            advisory_json(code, message, &self.trace, more)
        } else {
            text.clone()
        });
        if let Some(logger) = &self.logger {
            logger.diagnostic(Severity::Warn, code.text(), Stage::Runtime.text(), &text);
        }
    }

    /// Advises that the trace or the logs cannot be sent, which is not
    /// sent itself.
    fn warn(&self, message: &str) {
        let code = AdvisoryCode::ObsExport;
        self.lines.write(&if self.common.log_json {
            advisory_json(code, message, &self.trace, vec![])
        } else {
            format!("{}: {message}", code.text())
        });
    }

    /// Reports the failure that ends the run. It is masked already.
    pub fn fail(&self, failure: &Failure) -> Exit {
        if let Some(logger) = &self.logger {
            let (code, stage) = code_and_stage(failure);
            let body = failure_lines(failure).join("\n");
            logger.diagnostic(Severity::Error, code, stage.text(), &body);
        }
        report_failure(self.common, &self.trace, failure)
    }

    /// Ends it, with the exit code of the run: what was not sent is, and
    /// the summary comes last.
    pub fn finish(self, code: i32) {
        // Both are sent at once, so that the end of the run waits for
        // neither longer than its own bound.
        let logger = self.logger.clone();
        let logs = thread::spawn(move || logger.and_then(|l| l.finish()));
        let interrupted = self.collector.was_interrupted();
        let traces = self.tracer.as_ref();
        let traces = traces.and_then(|t| t.finish(code, interrupted));
        for warning in traces.into_iter().chain(logs.join().unwrap_or(None)) {
            self.warn(&warning);
        }
        if !self.wants_summary {
            return;
        }
        let summary = (self.collector).summary(self.subject.clone(), &self.module, code);
        if self.common.log_json {
            let line = summary.json(&self.trace, SystemTime::now());
            self.lines.write(&line.to_string());
        } else {
            summary
                .text()
                .iter()
                .for_each(|line| self.lines.write(line));
        }
    }
}

fn advisory_json(
    code: AdvisoryCode,
    message: &str,
    trace: &TraceId,
    more: Vec<(&'static str, Json)>,
) -> String {
    let fields = [
        ("code", Json::string(code.text())),
        ("severity", Json::string("warning")),
        ("stage", Json::string(Stage::Runtime.text())),
        ("message", Json::string(message)),
        ("traceId", Json::String(trace.clone())),
    ];
    Json::object(fields.into_iter().chain(more)).to_string()
}

/// The code of a failure, and whether it is one of the machine or of the
/// program (spec 12.2).
pub fn code_and_stage(failure: &Failure) -> (&'static str, Stage) {
    use ErrorCode::*;
    let Some(code) = failure.code else {
        return ("E-RUNTIME", Stage::Runtime);
    };
    let is_io = matches!(
        code,
        IoStdinRead
            | IoEnvResolve
            | IoImageMissing
            | IoImageDigest
            | IoCommandMissing
            | IoFs
            | IoDataDecode
    );
    (code.text(), if is_io { Stage::Io } else { Stage::Runtime })
}

/// A failure as standard error shows it, with its stack trace (12.3).
fn failure_lines(failure: &Failure) -> Vec<String> {
    let (code, _) = code_and_stage(failure);
    let mut lines = vec![format!("{code}: {}", failure.message())];
    if !failure.frames.is_empty() {
        lines.push("stack trace (innermost first):".into());
        lines.extend(failure.frames.iter().map(|f| format!("  at {f}")));
    }
    lines
}

/// Reports an uncaught failure, masked already, and gives the exit code it
/// says (spec 8.10, 11.3).
pub fn report_failure(common: &Common, trace: &TraceId, failure: &Failure) -> Exit {
    if common.log_json {
        let (code, stage) = code_and_stage(failure);
        let error = lask_eval::json::to_json(&failure.error).to_string();
        let line = Json::object([
            ("code", Json::string(code)),
            ("stage", Json::string(stage.text())),
            ("message", Json::string(failure.message())),
            ("traceId", Json::String(trace.clone())),
            ("error", Json::string(error)),
            ("frames", strings(&failure.frames)),
        ]);
        crate::common::say(&line.to_string());
    } else {
        for line in failure_lines(failure) {
            crate::common::say(&terminal_text(&line));
        }
    }
    Exit(exit_code(&failure.error))
}

/// The exit code that an error value says: its `code`, when that is an
/// integer from 1 to 255. It is read exactly, so that what is almost one is
/// none.
pub fn exit_code(error: &Value) -> i32 {
    let code = match error {
        Value::Record(fields) => match fields.get("code") {
            Some(Value::Number(n)) => n.to_i64(),
            _ => None,
        },
        _ => None,
    };
    code.filter(|c| (1..=255).contains(c))
        .map_or(1, |c| c as i32)
}
