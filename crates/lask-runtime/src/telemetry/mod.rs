//! What a run tells of itself while it goes (spec chapter 12).

pub mod command_log;
pub mod otlp;
pub mod summary;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lask_eval::events::{Event, SpanId, TraceId, timestamp};
use lask_syntax::json::Json;

use crate::process::lock;
use command_log::CommandEvent;

/// What is told of a run as it goes. Everything is masked before it is
/// told (spec 12.8). It comes from every thread of the run.
pub trait Observer: Send + Sync {
    /// Something of a command (12.3).
    fn command(&self, _event: &CommandEvent) {}

    /// Something of a call of a declared function (12.5).
    fn event(&self, _event: &Event) {}

    /// A line of the built-in `log` (15.12), with the call it was written
    /// in.
    fn log(&self, _span: Option<&SpanId>, _message: &str) {}

    /// Whether it makes anything of the events of calls.
    fn reads_events(&self) -> bool {
        false
    }
}

pub type Observers = Vec<Arc<dyn Observer>>;

/// Writes whole lines, one at a time, whichever thread they come from.
pub struct Lines(Mutex<Box<dyn Write + Send>>);

impl Lines {
    pub fn new(out: impl Write + Send + 'static) -> Arc<Lines> {
        Arc::new(Lines(Mutex::new(Box::new(out))))
    }

    pub fn stderr() -> Arc<Lines> {
        Lines::new(io::stderr())
    }

    pub fn write(&self, line: &str) {
        let mut out = lock(&self.0);
        // A run does not fail because nobody reads its log.
        let _closed = out
            .write_all(format!("{line}\n").as_bytes())
            .and_then(|()| out.flush());
    }
}

/// The logs of a run as text (spec 12.2, 12.3).
pub struct TextLog(pub Arc<Lines>);

impl Observer for TextLog {
    fn command(&self, event: &CommandEvent) {
        self.0.write(&event.text());
    }

    fn log(&self, _span: Option<&SpanId>, message: &str) {
        self.0.write(&log_text(SystemTime::now(), message));
    }
}

pub fn log_text(time: SystemTime, message: &str) -> String {
    format!("{} info {message}", timestamp(time))
}

/// The logs of a run as JSON Lines (spec 12.2, 12.3).
pub struct JsonLog {
    pub trace: TraceId,
    /// What every line of `log` has in common: the module and the function
    /// that were called.
    pub context: Json,
    pub lines: Arc<Lines>,
}

impl Observer for JsonLog {
    fn command(&self, event: &CommandEvent) {
        self.lines.write(&event.json(&self.trace).to_string());
    }

    fn reads_events(&self) -> bool {
        true
    }

    fn event(&self, event: &Event) {
        self.lines.write(&event.to_json().to_string());
    }

    fn log(&self, _span: Option<&SpanId>, message: &str) {
        let line = Json::object([
            ("timestamp", Json::string(timestamp(SystemTime::now()))),
            ("level", Json::string("info")),
            ("traceId", Json::String(self.trace.clone())),
            ("message", Json::string(message)),
            ("context", self.context.clone()),
        ]);
        self.lines.write(&line.to_string());
    }
}
