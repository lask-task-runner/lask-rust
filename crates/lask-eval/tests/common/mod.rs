//! Evaluating programs held in memory, with no process, file or
//! container: what answers their commands is a function.

// Each target that has this module uses a part of it.
#![allow(dead_code)]

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lask_check::elaborate::{CoreProgram, elaborate};
use lask_check::loader::{InMemory, load};
use lask_check::resolve::resolve_program;
use lask_eval::eval::{Evaluator, Run};
use lask_eval::events::SpanId;
use lask_eval::host::{Completed, FileOp, Host, Use};
use lask_eval::json::to_json;
use lask_eval::secrets::Secrets;
use lask_eval::task::{Evaluated, Stop, Task};
use lask_eval::value::{EnvValue, Failure, Value};
use lask_syntax::code::ErrorCode;
use lask_syntax::diagnostic::Diagnostic;

/// How a command that printed this on stdout ended.
pub fn prints(stdout: impl Into<String>) -> Evaluated<Completed> {
    Ok(Completed {
        code: 0,
        stdout: stdout.into(),
        stderr: String::new(),
    })
}

/// How a command that failed with this on stderr ended.
pub fn exits(code: i32, stderr: impl Into<String>) -> Evaluated<Completed> {
    Ok(Completed {
        code,
        stdout: String::new(),
        stderr: stderr.into(),
    })
}

pub type Commands = dyn Fn(Use, &str) -> Evaluated<Completed> + Send + Sync;

/// What the tests run on.
pub struct Mock {
    commands: Box<Commands>,
    /// The environment variables besides `PATH`.
    env: Vec<(&'static str, &'static str)>,
    ran: Mutex<Vec<String>>,
    logged: Mutex<Vec<String>>,
}

impl Mock {
    pub fn new(
        commands: impl Fn(Use, &str) -> Evaluated<Completed> + Send + Sync + 'static,
    ) -> Arc<Mock> {
        Mock::with_env(&[], commands)
    }

    pub fn with_env(
        env: &[(&'static str, &'static str)],
        commands: impl Fn(Use, &str) -> Evaluated<Completed> + Send + Sync + 'static,
    ) -> Arc<Mock> {
        Arc::new(Mock {
            commands: Box::new(commands),
            env: env.to_vec(),
            ran: Mutex::default(),
            logged: Mutex::default(),
        })
    }

    /// Commands that say what they do: `echo` prints its arguments,
    /// `boom` exits 7, `hang` waits until it is stopped, `unreachable`
    /// has no environment, and any other succeeds with no output.
    pub fn simple() -> Arc<Mock> {
        Mock::new(simple)
    }

    /// The commands run so far.
    pub fn ran(&self) -> Vec<String> {
        let ran = self.ran.lock().unwrap_or_else(PoisonError::into_inner);
        ran.clone()
    }

    /// The lines of the execution log.
    pub fn logged(&self) -> Vec<String> {
        let logged = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        logged.clone()
    }
}

pub fn simple(cx: Use, command: &str) -> Evaluated<Completed> {
    match command {
        "boom" => exits(7, "kaboom"),
        "hang" => hang(cx),
        "unreachable" => {
            let code = ErrorCode::IoEnvResolve;
            Err(Failure::io(code, "cannot resolve environment").into())
        }
        _ => prints(match command.strip_prefix("echo ") {
            Some(rest) => format!("{rest}\n"),
            None => String::new(),
        }),
    }
}

/// A command that waits until it is stopped, or for much longer than any
/// test does.
pub fn hang(cx: Use) -> Evaluated<Completed> {
    cx.task.sleep(Duration::from_secs(10))?;
    prints("")
}

impl Host for Mock {
    fn run(&self, cx: Use, _env: &EnvValue, command: &str) -> Evaluated<Completed> {
        self.ran.lock().unwrap().push(command.to_string());
        (self.commands)(cx, command)
    }

    /// `greeting.txt` is the one file there is.
    fn file(&self, _cx: Use, _env: &EnvValue, op: FileOp) -> Evaluated {
        Ok(match op {
            FileOp::Read("greeting.txt") => "hello\n".into(),
            FileOp::Read(path) => {
                let why = format!("no such file: '{path}'");
                return Err(Failure::io(ErrorCode::IoFs, why).into());
            }
            FileOp::Exists(path) => Value::Bool(path == "greeting.txt"),
            FileOp::ListDir(_) => Value::strings(["a.txt", "b.txt"]),
            FileOp::Glob(_) => Value::strings(["src/main.lask"]),
            FileOp::Write(..) | FileOp::Remove(_) | FileOp::MakeDir(_) => Value::Void,
        })
    }

    fn with_session(
        &self,
        _cx: Use,
        env: &EnvValue,
        body: &mut dyn FnMut(EnvValue) -> Evaluated,
    ) -> Evaluated {
        body(env.clone())
    }

    fn read_env(&self, _secrets: &Secrets, name: &str) -> Result<Option<String>, Failure> {
        if name == "PATH" {
            return Ok(Some("/usr/bin:/bin".into()));
        }
        let found = self.env.iter().find(|(n, _)| *n == name);
        Ok(found.map(|(_, value)| value.to_string()))
    }

    fn has_env(&self, name: &str) -> bool {
        name == "PATH" || self.env.iter().any(|(n, _)| *n == name)
    }

    fn log(&self, _span: Option<&SpanId>, line: &str) {
        self.logged.lock().unwrap().push(line.to_string());
    }
}

/// What an evaluation came to: the value as JSON, or how it failed.
pub type Outcome = Result<String, Failed>;

#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    /// None for what `fail` raised.
    pub code: Option<ErrorCode>,
    /// The `Error` value, as JSON.
    pub error: String,
}

pub fn failed(code: impl Into<Option<ErrorCode>>, error: &str) -> Outcome {
    let (code, error) = (code.into(), error.to_string());
    Err(Failed { code, error })
}

pub fn compile(src: &str) -> Result<CoreProgram, Vec<Diagnostic>> {
    let program = load(&InMemory::new([("main.lask", src)]), "main.lask")?;
    let (errors, scopes) = resolve_program(&program);
    if !errors.is_empty() {
        return Err(errors);
    }
    elaborate(&program, &scopes)
}

#[track_caller]
pub fn compiled(src: &str) -> CoreProgram {
    compile(src).unwrap_or_else(|ds| panic!("{src}\nis rejected: {ds:#?}"))
}

/// Evaluates a declaration of a run's main.lask; a function is called
/// with no arguments.
pub fn evaluate_in(run: Arc<Run>, name: &str) -> Outcome {
    let task = Task::new();
    let cx = Evaluator::new(&task, run);
    let value = cx.top(&("main.lask".into(), name.into()));
    let value = value.and_then(|v| match v {
        Value::Closure(_) => cx.apply(&v, Vec::new()),
        _ => Ok(v),
    });
    match value {
        Ok(v) => Ok(to_json(&v).to_string()),
        Err(Stop::Failed(f)) => Err(Failed {
            code: f.code,
            error: to_json(&f.error).to_string(),
        }),
        Err(other) => panic!("{other:?}"),
    }
}

/// Evaluates a declaration of a program of one file.
#[track_caller]
pub fn evaluate(host: &Arc<Mock>, src: &str, name: &str) -> Outcome {
    let run = Run::new(Arc::new(compiled(src)), host.clone()).with_stdin("in-data\n");
    evaluate_in(Arc::new(run), name)
}
