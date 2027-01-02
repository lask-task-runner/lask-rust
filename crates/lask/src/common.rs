//! What the commands share: the common options, how a command ends, and how
//! what went wrong is reported (spec 11.1, 11.3, 14.3).

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

use lask_check::deps::lock::{LOCK_FILE, LockFile};
use lask_check::loader::Files;
use lask_check::paths::{collapse, directory};
use lask_compile::{Compiled, compile};
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::{Diagnostic, did_you_mean};
use lask_syntax::json::Json;
use lask_syntax::span::Span;
use lask_syntax::text::terminal_text;

use crate::args::Matches;

/// The exit code of a command that is over, what it had to say being
/// written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit(pub i32);

pub type Done<T = ()> = Result<T, Exit>;

pub const INVALID: Exit = Exit(1);
pub const IO: Exit = Exit(3);
pub const USAGE: Exit = Exit(4);

/// What standard output is written in (spec 11.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
    PrettyJson,
}

/// The options that every command on a project takes.
#[derive(Clone, Debug)]
pub struct Common {
    /// The path of the entry module.
    pub module: String,
    /// Whether `--module` named it.
    pub module_given: bool,
    /// What `--output` says. Without it, each command has its own default.
    pub output: Option<Format>,
    /// `--log-format json`: what goes to standard error is JSON Lines
    /// (spec 12.2).
    pub log_json: bool,
    pub trace_id: Option<String>,
    pub no_color: bool,
}

/// The entry module of a project, without `--module`.
pub const ENTRY: &str = "main.lask";

/// The entry module: in the current directory, or in the nearest one above
/// that has it, so that a task can be run from anywhere in its project.
/// The path is relative, as are those of the diagnostics then.
pub fn locate_entry() -> String {
    let Ok(here) = std::env::current_dir() else {
        return ENTRY.into();
    };
    let found = (here.ancestors()).position(|dir| is_source(&dir.join(ENTRY)));
    format!("{}{ENTRY}", "../".repeat(found.unwrap_or(0)))
}

/// Whether a module may be read from a path: a pipe or a device may be one
/// too, and only a directory is not.
pub fn is_source(path: &Path) -> bool {
    path.metadata().is_ok_and(|found| !found.is_dir())
}

impl Common {
    pub fn new(given: &Matches) -> Common {
        let module = given.value("module");
        Common {
            module: module.map_or_else(locate_entry, str::to_string),
            module_given: module.is_some(),
            output: given.value("output").map(|name| match name {
                "json" => Format::Json,
                "pretty-json" => Format::PrettyJson,
                _ => Format::Text,
            }),
            log_json: given.value("log-format") == Some("json"),
            trace_id: given.value("trace-id").map(str::to_string),
            no_color: given.has("no-color"),
        }
    }

    /// The options of a command that reads the entry module, which has to
    /// be there (spec 11.1).
    pub fn with_entry(given: &Matches) -> Done<Common> {
        let common = Common::new(given);
        common.require_entry()?;
        Ok(common)
    }

    pub fn require_entry(&self) -> Done {
        if is_source(Path::new(&self.module)) {
            return Ok(());
        }
        Err(self.usage_error(&if self.module_given {
            format!("no such module: {}", self.module)
        } else {
            format!(
                "no {ENTRY} in this directory or any directory above it; a Lask project is a \
                 directory with a {ENTRY} file, and --module names another entry module"
            )
        }))
    }

    /// The directory of the project, which has the entry module.
    pub fn base(&self) -> String {
        directory(&collapse(&self.module)).into()
    }

    pub fn format_or(&self, default: Format) -> Format {
        self.output.unwrap_or(default)
    }

    /// Whether a report that is text by default is JSON.
    pub fn json(&self) -> bool {
        self.format_or(Format::Text) != Format::Text
    }

    pub fn print_json(&self, json: &Json) {
        print(&match self.output {
            Some(Format::PrettyJson) => json.pretty(),
            _ => json.to_string(),
        });
    }

    /// Whether to color what goes to a stream.
    pub fn colors(&self, stream: &impl IsTerminal) -> bool {
        let refused = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        stream.is_terminal() && !self.no_color && !refused
    }

    pub fn compile(&self) -> Done<Compiled> {
        compile(&Files, &self.module).map_err(|errors| self.refuse(&errors))
    }

    /// Reports the errors of a program.
    pub fn refuse(&self, errors: &[Diagnostic]) -> Exit {
        say(&self.diagnostics(errors));
        INVALID
    }

    /// Diagnostics as standard error has them: JSON Lines, or text.
    pub fn diagnostics(&self, errors: &[Diagnostic]) -> String {
        if !self.log_json {
            return diagnostics_text(errors);
        }
        let lines: Vec<String> = errors
            .iter()
            .map(|d| diagnostic_json(d).to_string())
            .collect();
        lines.join("\n")
    }

    /// Reports what is wrong with a command line (spec 11.3).
    pub fn usage_error(&self, message: &str) -> Exit {
        self.usage_error_near(message, &[])
    }

    /// The same of a misspelt name, with the names close to it.
    pub fn usage_error_near(&self, message: &str, near: &[String]) -> Exit {
        let code = ErrorCode::CliUsage.text();
        if self.log_json {
            let mut fields = coded(ErrorCode::CliUsage, message);
            if !near.is_empty() {
                fields.push(("suggestions", strings(near)));
            }
            say(&Json::object(fields).to_string());
        } else {
            let note = did_you_mean(near).map_or(String::new(), |n| format!("\n  note: {n}"));
            say(&terminal_text(&format!("{code}: {message}{note}")));
        }
        USAGE
    }

    /// Reports an error that has no place in a program.
    pub fn error(&self, code: ErrorCode, message: &str, exit: Exit) -> Exit {
        if self.log_json {
            say(&Json::object(coded(code, message)).to_string());
        } else {
            say(&terminal_text(&format!("{code}: {message}")));
        }
        exit
    }

    pub fn lock(&self) -> Done<LockFile> {
        let path = lask_check::paths::join(&self.base(), LOCK_FILE);
        match LockFile::load(&path) {
            Ok(Some(lock)) => Ok(lock),
            Ok(None) => Err(self.error(
                ErrorCode::ModuleLockStale,
                "no lock file; run 'lask sync'",
                INVALID,
            )),
            Err(d) => Err(self.refuse(&[d])),
        }
    }
}

fn coded(code: ErrorCode, message: &str) -> Vec<(&'static str, Json)> {
    vec![
        ("code", Json::string(code.text())),
        ("message", Json::string(message)),
    ]
}

/// An error of the machine lask runs on.
pub fn io_error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(ErrorCode::IoEnvResolve, Stage::Io, Span::NONE, message)
}

/// At most so many errors are shown a reader. JSON has every one.
const SHOWN: usize = 50;

pub fn diagnostics_text(errors: &[Diagnostic]) -> String {
    let (shown, hidden) = errors.split_at(errors.len().min(SHOWN));
    let mut lines: Vec<String> = shown.iter().map(Diagnostic::to_string).collect();
    match hidden.len() {
        0 => {}
        1 => lines.push("... and 1 more error".into()),
        n => lines.push(format!("... and {n} more errors")),
    }
    terminal_text(&lines.join("\n"))
}

pub fn location_json(span: &Span) -> Option<Json> {
    let (file, at) = span.file().zip(span.start())?;
    Some(Json::object([
        ("file", Json::String(file.clone())),
        ("line", integer(at.line)),
        ("column", integer(at.column)),
    ]))
}

pub fn diagnostic_json(d: &Diagnostic) -> Json {
    let mut fields = coded(d.code, &d.message);
    fields.push(("stage", Json::string(d.stage.text())));
    fields.extend(location_json(&d.span).map(|l| ("location", l)));
    let texts = [("expected", &d.expected), ("actual", &d.actual)];
    fields.extend(
        texts
            .into_iter()
            .filter_map(|(k, v)| Some((k, Json::string(v.as_deref()?)))),
    );
    for (key, all) in [("notes", &d.notes), ("suggestions", &d.suggestions)] {
        if !all.is_empty() {
            fields.push((key, strings(all)));
        }
    }
    Json::object(fields)
}

// JSON ----------------------------------------------------------------------

pub fn integer(n: impl Into<i64>) -> Json {
    Json::Number(n.into().into())
}

pub fn strings<S: AsRef<str>>(all: impl IntoIterator<Item = S>) -> Json {
    Json::Array(all.into_iter().map(|s| Json::string(s.as_ref())).collect())
}

pub fn or_null(text: Option<impl AsRef<str>>) -> Json {
    text.map_or(Json::Null, |t| Json::string(t.as_ref()))
}

// Streams -------------------------------------------------------------------

/// Writes a line to standard output. That nobody reads it is no failure.
pub fn print(text: &str) {
    write(&mut io::stdout().lock(), &format!("{text}\n"));
}

/// Writes a line to standard error.
pub fn say(text: &str) {
    write(&mut io::stderr().lock(), &format!("{text}\n"));
}

pub fn write(out: &mut impl Write, text: &str) {
    let _closed = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// Writes a file of the project.
pub fn save(common: &Common, path: &str, text: &str) -> Done {
    fs::write(path, text).map_err(|e| {
        let message = format!("cannot write {path}: {e}");
        common.error(ErrorCode::IoFs, &message, IO)
    })
}

/// `1 module`, `2 modules`.
pub fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}
