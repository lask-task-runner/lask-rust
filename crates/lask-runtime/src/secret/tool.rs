//! Running the command-line tool of a store: with the environment the run
//! was given, without input, and with its output kept, so that a value it
//! prints is never shown.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use lask_eval::task::Task;
use lask_eval::text::strip;

use super::Variables;
use crate::process::{self, Processes, Unwatched, Watch};

/// How long a tool is waited for: it may ask the user to unlock a store.
const PATIENCE: Duration = Duration::from_secs(60);

pub struct Done {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Done {
    pub fn is_success(&self) -> bool {
        self.code == 0
    }
}

/// A program on the `PATH` of an environment.
pub fn find(env: &Variables, name: &str) -> Option<PathBuf> {
    let path = env.get("PATH")?;
    let places = std::env::split_paths(path).filter(|dir| dir.is_absolute());
    let is_program = |path: &PathBuf| {
        let found = path.metadata();
        found.is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    places.map(|dir| dir.join(name)).find(is_program)
}

/// Runs a tool to its end. Fails when it cannot be started or takes too
/// long, and is then stopped.
pub fn run(env: &Variables, program: &Path, args: &[&str]) -> Result<Done, String> {
    let shown = program.display();
    let mut command = Command::new(program);
    command.args(args).env_clear().envs(env);
    let task = Task::new();
    let unwatched: Arc<dyn Watch> = Arc::new(Unwatched);
    let processes = Processes::default();
    let ran = task.timeout(
        PATIENCE,
        |_| {},
        || process::run(&processes, &task, &mut command, None, &unwatched, &|| {}),
    );
    match ran {
        Ok(Some(Ok(done))) => Ok(Done {
            code: done.code,
            out: String::from_utf8_lossy(&done.stdout).into_owned(),
            err: String::from_utf8_lossy(&done.stderr).into_owned(),
        }),
        Ok(Some(Err(e))) => Err(format!("cannot run {shown}: {e}")),
        // Nothing else stops a task of its own.
        Ok(None) | Err(_) => {
            let seconds = PATIENCE.as_secs();
            Err(format!("{shown} did not finish within {seconds} seconds"))
        }
    }
}

/// The first line of what a tool said that has something in it.
///
/// ```
/// use lask_runtime::secret::tool::first_line;
///
/// assert_eq!(
///     first_line("\n[ERROR] 2026/01/02 03:04:05 \"x\" isn't a vault\nmore"),
///     "[ERROR] 2026/01/02 03:04:05 \"x\" isn't a vault"
/// );
/// ```
pub fn first_line(text: &str) -> &str {
    let mut lines = text.split('\n').map(strip);
    lines.find(|l| !l.is_empty()).unwrap_or("(no message)")
}
