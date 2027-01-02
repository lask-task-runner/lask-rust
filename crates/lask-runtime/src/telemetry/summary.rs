//! The summary of a run that `--summary` asks for (spec 12.9): what ran,
//! how it ended and how long it took, and a row for each command.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use lask_eval::events::{TraceId, timestamp};
use lask_eval::text::strip;
use lask_syntax::json::Json;

use super::Observer;
use super::command_log::{CommandEvent, CommandKind, cut, integer};
use crate::process::lock;

/// What the command line ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    /// The function that `run` or `eval` called.
    Function(String),
    /// The command word of `cmd`.
    Command(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed(i32),
    /// Stopped by a signal (11.12), with the exit code it gave.
    Interrupted(i32),
}

impl Outcome {
    pub fn of(interrupted: bool, code: i32) -> Outcome {
        match code {
            0 => Outcome::Succeeded,
            _ if interrupted => Outcome::Interrupted(code),
            _ => Outcome::Failed(code),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandEnd {
    Exit(i32),
    Killed,
}

#[derive(Clone, Debug)]
pub struct CommandRow {
    pub number: u64,
    pub env: String,
    pub env_json: Json,
    pub command: String,
    /// None when the log has no end of it.
    pub end: Option<(Duration, CommandEnd)>,
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub subject: Subject,
    pub module: String,
    pub outcome: Outcome,
    pub duration: Duration,
    pub commands: Vec<CommandRow>,
}

/// Collects the summary from the log of the commands, so that it has what
/// the log had.
pub struct Collector {
    start: Instant,
    rows: Mutex<BTreeMap<u64, (SystemTime, CommandRow)>>,
    interrupted: AtomicBool,
}

impl Default for Collector {
    fn default() -> Collector {
        Collector {
            start: Instant::now(),
            rows: Mutex::default(),
            interrupted: AtomicBool::new(false),
        }
    }
}

impl Collector {
    /// A signal stopped the run, whatever code it ends with.
    pub fn interrupted(&self) {
        self.interrupted.store(true, Ordering::Relaxed);
    }

    pub fn was_interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Relaxed)
    }

    pub fn summary(&self, subject: Subject, module: &str, code: i32) -> Summary {
        let rows = lock(&self.rows);
        Summary {
            subject,
            module: module.into(),
            outcome: Outcome::of(self.was_interrupted(), code),
            duration: self.start.elapsed(),
            commands: rows.values().map(|(_, row)| row.clone()).collect(),
        }
    }
}

impl Observer for Collector {
    fn command(&self, event: &CommandEvent) {
        let mut rows = lock(&self.rows);
        let end = match event.kind {
            CommandKind::Line(..) => return,
            CommandKind::Start => {
                let row = CommandRow {
                    number: event.number,
                    env: event.env.to_string(),
                    env_json: event.env_json.clone(),
                    command: event.command.to_string(),
                    end: None,
                };
                rows.insert(event.number, (event.time, row));
                return;
            }
            CommandKind::Exit(code) => CommandEnd::Exit(code),
            CommandKind::Killed => CommandEnd::Killed,
        };
        if let Some((start, row)) = rows.get_mut(&event.number) {
            let took = event.time.duration_since(*start).unwrap_or_default();
            row.end = Some((took, end));
        }
    }
}

/// `0.4s`, `12.4s`, `3m05s`, `1h02m`.
pub fn duration_text(time: Duration) -> String {
    let seconds = time.as_secs();
    match seconds {
        0..60 => format!("{:.1}s", time.as_secs_f64()),
        60..3600 => format!("{}m{:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h{:02}m", seconds / 3600, seconds % 3600 / 60),
    }
}

impl Summary {
    /// A line for the run, a row for each command, and a count of how they
    /// ended.
    pub fn text(&self) -> Vec<String> {
        let subject = match &self.subject {
            Subject::Function(name) => name.clone(),
            Subject::Command(word) => format!("cmd {word}"),
        };
        let outcome = match self.outcome {
            Outcome::Succeeded => "succeeded".into(),
            Outcome::Failed(code) => format!("failed with exit code {code}"),
            Outcome::Interrupted(code) => format!("was interrupted (exit code {code})"),
        };
        let (module, duration) = (&self.module, duration_text(self.duration));
        let mut lines = vec![format!(
            "summary: {subject} ({module}) {outcome} after {duration}"
        )];
        if self.commands.is_empty() {
            return lines;
        }
        let rows: Vec<[String; 5]> = self.commands.iter().map(CommandRow::cells).collect();
        let length = |cell: &String| cell.chars().count();
        let widths: [usize; 5] =
            std::array::from_fn(|i| rows.iter().map(|r| length(&r[i])).max().unwrap_or(0));
        for row in &rows {
            let cells = row.iter().zip(widths);
            let line: String = cells
                .map(|(cell, width)| format!("  {cell:width$}"))
                .collect();
            lines.push(line.trim_end().into());
        }
        lines.push(format!("  {}", self.counts()));
        lines
    }

    fn counts(&self) -> String {
        let count = |is: &dyn Fn(Option<CommandEnd>) -> bool| {
            let ends = self.commands.iter().map(|r| r.end.map(|(_, e)| e));
            ends.filter(|e| is(*e)).count()
        };
        let counts = [
            (count(&|e| e == Some(CommandEnd::Exit(0))), "succeeded"),
            (
                count(&|e| matches!(e, Some(CommandEnd::Exit(c)) if c != 0)),
                "failed",
            ),
            (count(&|e| e == Some(CommandEnd::Killed)), "killed"),
            (count(&|e| e.is_none()), "unfinished"),
        ];
        let counts = counts.iter().filter(|(n, _)| *n > 0);
        let counts: Vec<String> = counts.map(|(n, what)| format!("{n} {what}")).collect();
        let total = self.commands.len();
        let commands = if total == 1 { "command" } else { "commands" };
        format!("{total} {commands}: {}", counts.join(", "))
    }

    /// One line of JSON, told from the others by its field `summary`.
    pub fn json(&self, trace: &TraceId, now: SystemTime) -> Json {
        let (outcome, code) = match self.outcome {
            Outcome::Succeeded => ("succeeded", 0),
            Outcome::Failed(code) => ("failed", code),
            Outcome::Interrupted(code) => ("interrupted", code),
        };
        let subject = match &self.subject {
            Subject::Function(name) => ("function", Json::string(name.as_str())),
            Subject::Command(word) => ("command", Json::string(word.as_str())),
        };
        let level = if code == 0 { "info" } else { "warn" };
        Json::object([
            ("timestamp", Json::string(timestamp(now))),
            ("level", Json::string(level)),
            ("traceId", Json::String(trace.clone())),
            (
                "summary",
                Json::object([
                    ("module", Json::string(self.module.as_str())),
                    subject,
                    ("outcome", Json::string(outcome)),
                    ("exitCode", integer(code.into())),
                    ("durationMs", milliseconds(self.duration)),
                    (
                        "commands",
                        Json::Array(self.commands.iter().map(CommandRow::json).collect()),
                    ),
                ]),
            ),
        ])
    }
}

impl CommandRow {
    fn cells(&self) -> [String; 5] {
        let took = match self.end {
            Some((took, _)) => duration_text(took),
            None => "-".into(),
        };
        let end = match self.end {
            Some((_, CommandEnd::Exit(code))) => format!("exit {code}"),
            Some((_, CommandEnd::Killed)) => "killed".into(),
            None => "unfinished".into(),
        };
        let number = format!("#{}", self.number);
        [
            number,
            self.env.clone(),
            first_line(&self.command),
            took,
            end,
        ]
    }

    fn json(&self) -> Json {
        let mut fields = vec![
            ("exec", integer(self.number as i64)),
            ("env", self.env_json.clone()),
            ("command", Json::string(self.command.as_str())),
        ];
        match self.end {
            Some((took, end)) => {
                fields.push(("durationMs", milliseconds(took)));
                match end {
                    CommandEnd::Exit(code) => {
                        fields.push(("end", Json::string("exit")));
                        fields.push(("code", integer(code.into())));
                    }
                    CommandEnd::Killed => fields.push(("end", Json::string("killed"))),
                }
            }
            None => fields.push(("end", Json::Null)),
        }
        Json::object(fields)
    }
}

fn milliseconds(time: Duration) -> Json {
    integer((time.as_secs_f64() * 1000.0).round() as i64)
}

/// A command as a row can hold it. The log has it in full.
fn first_line(command: &str) -> String {
    let command = strip(command);
    let first = command.split('\n').next().unwrap_or_default();
    let short = cut(first, 60);
    if first.len() == command.len() || short.ends_with("...") {
        short
    } else {
        format!("{short} ...")
    }
}
