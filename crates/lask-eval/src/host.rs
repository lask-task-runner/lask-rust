//! What a run asks of the machine it is on. The evaluator reaches no
//! process, file or log but through here, so that the tests run the whole
//! library without any.

use std::sync::Arc;

use crate::events::{Event, SpanId};
use crate::guard::Guard;
use crate::secrets::Secrets;
use crate::task::{Evaluated, Task};
use crate::value::{EnvValue, Failure};

/// A use of the host by the code being evaluated.
#[derive(Clone, Copy)]
pub struct Use<'a> {
    /// The computation that waits for it, which may be told to stop.
    pub task: &'a Task,
    /// The access constraints that cover it (spec 10.11), which it is
    /// held to.
    pub guard: &'a Guard,
    /// The call it is made in (spec 12.10).
    pub span: Option<&'a SpanId>,
    pub secrets: &'a Arc<Secrets>,
}

/// How a command ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Completed {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// An operation on the files of an environment (spec 15.11). Its path is
/// as the program wrote it: what it is relative to, the working directory
/// of 10.5, is known only where the environment is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileOp<'a> {
    Read(&'a str),
    Write(&'a str, &'a str),
    Exists(&'a str),
    Remove(&'a str),
    MakeDir(&'a str),
    ListDir(&'a str),
    Glob(&'a str),
}

pub trait Host: Send + Sync {
    /// Run a command in an environment (spec chapter 10).
    fn run(&self, cx: Use, env: &EnvValue, command: &str) -> Evaluated<Completed>;

    /// The value the built-in gives for an operation.
    fn file(&self, cx: Use, env: &EnvValue, op: FileOp) -> Evaluated;

    /// Keep a container of an environment for the extent of a body (spec
    /// 15.5), which is given the session. It is removed when the body is
    /// over, however it ends.
    fn with_session(
        &self,
        cx: Use,
        env: &EnvValue,
        body: &mut dyn FnMut(EnvValue) -> Evaluated,
    ) -> Evaluated;

    /// The value of an environment variable, with a secret reference in
    /// it resolved (spec 9.8).
    fn read_env(&self, secrets: &Secrets, name: &str) -> Result<Option<String>, Failure>;

    /// Whether a variable is set, whatever a reference in it names.
    fn has_env(&self, name: &str) -> bool {
        std::env::var_os(name).is_some()
    }

    /// Write a line to the execution log (spec 15.12). It is masked.
    fn log(&self, span: Option<&SpanId>, line: &str);

    /// Whether anything reads the events of a run, or the spans of what
    /// it does.
    fn is_observed(&self) -> bool {
        false
    }

    fn event(&self, _event: Event) {}
}
