//! The log of the commands a run executes (spec 12.3): a line when one
//! starts, one for each line it writes, and one when it ends.

use std::sync::Arc;
use std::time::SystemTime;

use lask_eval::events::{SpanId, TraceId, timestamp};
use lask_syntax::json::Json;
use lask_syntax::number::Number;

#[derive(Clone, Debug, PartialEq)]
pub struct CommandEvent {
    pub time: SystemTime,
    /// The environment as a program writes it: `#local`, `#<image>`.
    pub env: Arc<str>,
    /// The environment as metadata (spec 13.1).
    pub env_json: Json,
    /// Counted from 1 in the run.
    pub number: u64,
    /// The whole command, which only the line of the start has.
    pub command: Arc<str>,
    pub kind: CommandKind,
    /// The span of the execution (12.10), and that of the call it is in.
    pub span: Option<SpanId>,
    pub parent: Option<SpanId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Start,
    /// A line it wrote, on stream 1 or 2.
    Line(u8, String),
    Exit(i32),
    /// The run was abandoned before the command had ended, and it was
    /// stopped (spec 8.7).
    Killed,
}

impl CommandEvent {
    /// `<timestamp> [<env>:<number>] <kind>`. The line of the start has the
    /// command, and the number tells which one any other belongs to.
    pub fn text(&self) -> String {
        let kind = match &self.kind {
            CommandKind::Start => format!("$ {}", command_summary(&self.command)),
            CommandKind::Line(stream, line) => format!("{stream}| {line}"),
            CommandKind::Exit(code) => format!("exit {code}"),
            CommandKind::Killed => "killed".into(),
        };
        let (time, env, number) = (timestamp(self.time), &self.env, self.number);
        format!("{time} [{env}:{number}] {kind}")
    }

    pub fn json(&self, trace: &TraceId) -> Json {
        let level = match &self.kind {
            CommandKind::Killed => "warn",
            CommandKind::Exit(code) if *code != 0 => "warn",
            _ => "info",
        };
        let mut fields = vec![
            ("timestamp", Json::string(timestamp(self.time))),
            ("level", Json::string(level)),
            ("traceId", Json::String(trace.clone())),
            ("exec", integer(self.number as i64)),
        ];
        match &self.kind {
            CommandKind::Start => {
                fields.push(("event", Json::string("start")));
                fields.push(("command", Json::string(command_summary(&self.command))));
                fields.push(("env", self.env_json.clone()));
                let ids = [("spanId", &self.span), ("parentSpanId", &self.parent)];
                let ids = ids.into_iter().filter_map(|(k, id)| Some((k, id.clone()?)));
                fields.extend(ids.map(|(k, id)| (k, Json::String(id))));
            }
            CommandKind::Line(stream, line) => {
                fields.push(("stream", Json::string(stream.to_string())));
                fields.push(("message", Json::string(line.as_str())));
            }
            CommandKind::Exit(code) => {
                fields.push(("event", Json::string("exit")));
                fields.push(("code", integer((*code).into())));
            }
            CommandKind::Killed => fields.push(("event", Json::string("killed"))),
        }
        Json::object(fields)
    }
}

pub(crate) fn integer(n: i64) -> Json {
    Json::Number(Number::from(n))
}

/// The text, or what of it is in so many characters with `...`.
pub(crate) fn cut(text: &str, length: usize) -> String {
    if text.chars().nth(length).is_none() {
        return text.into();
    }
    let kept: String = text.chars().take(length - 3).collect();
    format!("{kept}...")
}

/// A command as a log line has it.
pub fn command_summary(command: &str) -> String {
    cut(command, 256)
}
