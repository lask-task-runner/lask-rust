//! `lask cmd`: a declared command run with its words (spec 11.8). No shell
//! is between, so a word with a space in it stays one.

use std::io::{self, BufRead, BufReader, IsTerminal};
use std::process::{Command, Stdio};
use std::sync::Arc;

use lask_check::shell::shell_words;
use lask_eval::guard::Guard;
use lask_eval::secrets::Secrets;
use lask_eval::task::{Evaluated, Stop};
use lask_eval::value::EnvValue;

use crate::container::engine::Launch;
use crate::environment::{Environments, Execution, Place, unresolved};
use crate::process::{self, Watch};
use crate::shutdown;

/// A command of `lask cmd`.
pub struct Declared<'a> {
    pub env: &'a EnvValue,
    /// The command word, which is the program.
    pub program: &'a str,
    pub args: &'a [String],
    /// Relay its standard error even to a terminal, as
    /// `--log-format json` does.
    pub relay: bool,
    /// The access constraints that cover it (10.11).
    pub guard: &'a Guard,
    pub secrets: &'a Arc<Secrets>,
}

impl Environments {
    /// Runs a declared command, and gives its exit code.
    ///
    /// Its standard output is that of lask, so that `lask cmd` can be piped
    /// as the program can. Its standard error is relayed to the log (12.3),
    /// unless all three streams are terminals: a relay by the line cannot
    /// carry a prompt, a pager or a progress bar.
    pub fn run_declared(&self, declared: &Declared) -> Evaluated<i32> {
        let terminal =
            io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal();
        let attached = terminal && !declared.relay;
        let place = Place::of(declared.env)?;
        let (shown, env_json) = place.shown();
        let mut words = vec![declared.program];
        words.extend(declared.args.iter().map(String::as_str));
        let execution = Execution {
            shared: self.shared().clone(),
            secrets: declared.secrets.clone(),
            env: shown.into(),
            env_json,
            number: 1,
            command: declared.secrets.mask(&shell_words(&words)).into(),
            span: None,
            parent: None,
        };
        let cannot = |e: io::Error| Stop::from(unresolved(format!("cannot launch command: {e}")));
        match &place {
            Place::Host | Place::Session { .. } => {
                declared.guard.check_host()?;
                let mut command = Command::new(declared.program);
                command.args(declared.args).current_dir(&self.shared().base);
                run(&execution, command.into(), attached).map_err(cannot)
            }
            Place::Container { image, options } => {
                let shared = self.shared();
                let ready = shared.ready(image, options)?;
                let mut spec = ready.spec(&shared.base, declared.program, declared.args.to_vec());
                // Its input is that of lask, whether a terminal or not.
                spec.stdin = true;
                spec.terminal = attached;
                let placed = ready.placed.as_ref().map(|(p, _)| &**p);
                execution.noting_refusals(placed, || {
                    if declared.guard.is_active() {
                        declared
                            .guard
                            .check_observed(&ready.access(shared, &spec))?;
                    }
                    let launch = shared.backend.run(&spec).map_err(cannot)?;
                    run(&execution, launch, attached).map_err(cannot)
                })
            }
        }
    }
}

fn run(execution: &Execution, mut launch: Launch, attached: bool) -> io::Result<i32> {
    let stderr = if attached {
        Stdio::inherit()
    } else {
        Stdio::piped()
    };
    launch.command.stderr(stderr);
    execution.started();
    let mut child = process::start(&mut launch.command)?;
    // Lask waits for the program to act on a signal.
    let _forwarding = shutdown::forwarding(child.id());
    if let Some(stderr) = child.stderr.take() {
        let mut stderr = BufReader::new(stderr);
        let mut line = Vec::new();
        while stderr.read_until(b'\n', &mut line)? > 0 {
            execution.line(2, String::from_utf8_lossy(&line).trim_end());
            line.clear();
        }
    }
    let code = process::exit_code(child.wait()?);
    execution.exited(code);
    Ok(code)
}
