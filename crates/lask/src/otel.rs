//! `lask otel` (spec 11.13): a viewer on this machine for the traces and
//! the logs that runs send (12.10, 12.11). It is the image of Grafana that
//! has a collector and its stores in it, run on the container engine until
//! it is stopped, and removed then.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use lask_eval::task::{Evaluated, Signals, Task};
use lask_runtime::container::engine::{Backend, from_env};
use lask_runtime::process::{self, lock};
use lask_runtime::shutdown;
use lask_syntax::code::ErrorCode;

use crate::args::Matches;
use crate::common::{Done, Exit, IO, print, say};

/// Pinned, as every image that lask runs is.
pub const IMAGE: &str = "grafana/otel-lgtm:0.41.2@sha256:79dbbe04d810bfe93fd0310610a1643ba4ed420e7432143a810e71e9cba2541e";

pub const NAME: &str = "lask-otel";

/// By which `stop` knows the viewer from another container of its name.
pub const LABEL: &str = "io.lask.server=otel";

/// What the image writes once every part of it is up. Each part writes that
/// it is up itself, before that.
const READY: &str = "LGTM stack are up and running";

const PATIENCE: Duration = Duration::from_secs(300);

fn fail(message: &str) -> Exit {
    say(&format!("{}: {message}", ErrorCode::IoEnvResolve));
    IO
}

/// The engine, which answers.
struct Engine(Box<dyn Backend>);

impl Engine {
    fn reached() -> Done<Engine> {
        let backend = from_env();
        match backend.reachable() {
            Ok(()) => Ok(Engine(backend)),
            Err(why) => Err(fail(&format!(
                "{} cannot be reached: {why}",
                backend.daemon()
            ))),
        }
    }

    fn command(&self, args: &[String]) -> Command {
        let mut command = Command::new(self.0.engine().name());
        command.args(args);
        command
    }

    /// Whether the viewer is running.
    fn is_running(&self) -> Done<bool> {
        let args = [
            "ps",
            "--filter",
            &format!("label={LABEL}"),
            "--filter",
            &format!("name=^{NAME}$"),
            "--format",
            "{{.Names}}",
        ];
        match self.0.client(&args) {
            Ok(names) => Ok(names.lines().any(|name| name.trim() == NAME)),
            Err(why) => Err(fail(&format!("cannot list the containers: {why}"))),
        }
    }

    fn stop(&self) -> Result<String, String> {
        self.0.client(&["stop", "-t", "5", NAME])
    }

    /// Pulls the image unless it is there. It is the one image that lask
    /// pulls outside of `sync`: it belongs to lask, and not to a project.
    fn ensure_image(&self) -> Done {
        if self.0.has_image(IMAGE) {
            return Ok(());
        }
        say(&format!("pulling {IMAGE}"));
        let report = |line: &str| say(&format!("  {line}"));
        let pulled = self.0.pull(&report, None, IMAGE);
        pulled.map_err(|why| fail(&format!("cannot pull {IMAGE}: {why}")))
    }
}

pub fn stop(_: &Matches) -> Done {
    let engine = Engine::reached()?;
    if !engine.is_running()? {
        say(&format!("{NAME} is not running"));
        return Ok(());
    }
    match engine.stop() {
        Ok(_) => {
            say(&format!("stopped {NAME}"));
            Ok(())
        }
        Err(why) => Err(fail(&format!("cannot stop {NAME}: {why}"))),
    }
}

/// A process of the server, as its output tells of it.
struct Watched(Arc<State>);

#[derive(Default)]
struct State {
    /// The last lines it wrote, which are shown when it does not start.
    recent: Mutex<VecDeque<String>>,
    is_ready: Mutex<bool>,
    /// Its exit code, once it is over and all it wrote is read.
    ended: Mutex<Option<i32>>,
}

impl State {
    fn read(&self, out: impl Read, signals: &Signals) {
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).into_owned();
            let is_ready = line.contains(READY);
            let mut recent = lock(&self.recent);
            recent.push_back(line);
            if recent.len() > 20 {
                recent.pop_front();
            }
            drop(recent);
            if is_ready {
                *lock(&self.is_ready) = true;
                signals.wake();
            }
        }
    }
}

impl Watched {
    fn start(mut command: Command, signals: &Arc<Signals>) -> Done<Watched> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = process::start(&mut command);
        let mut child: Child =
            child.map_err(|e| fail(&format!("the server did not start: {e}")))?;
        let state = Arc::new(State::default());
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let (signals, watched) = (signals.clone(), state.clone());
        thread::spawn(move || {
            thread::scope(|threads| {
                threads.spawn(|| stdout.map(|out| watched.read(out, &signals)));
                threads.spawn(|| stderr.map(|out| watched.read(out, &signals)));
            });
            let code = child.wait().map_or(1, process::exit_code);
            *lock(&watched.ended) = Some(code);
            signals.wake();
        });
        Ok(Watched(state))
    }

    /// Waits until the server is up. The error is that it is not, and why.
    fn ready(&self, task: &Task) -> Evaluated<Result<(), &'static str>> {
        let ready = task.wait_for(PATIENCE, || {
            let is_ready = *lock(&self.0.is_ready);
            let has_ended = lock(&self.0.ended).is_some();
            (is_ready || has_ended).then_some(is_ready)
        })?;
        Ok(match ready {
            Some(true) => Ok(()),
            Some(false) => Err("the server did not start"),
            None => Err("the server did not start within 5 minutes"),
        })
    }

    fn ended(&self, task: &Task) -> Evaluated<i32> {
        task.wait(|| *lock(&self.0.ended))
    }

    fn fail(&self, message: &str) -> Exit {
        let recent = lock(&self.0.recent);
        let recent: String = recent.iter().map(|line| format!("\n  {line}")).collect();
        let colon = if recent.is_empty() { "" } else { ":" };
        fail(&format!("{message}{colon}{recent}"))
    }
}

pub fn serve(given: &Matches) -> Done {
    let detaches = given.has("detach");
    let ui = given.number("ui-port").unwrap_or(3000);
    let otlp = given.number("otlp-port").unwrap_or(4318);
    let engine = Engine::reached()?;
    if engine.is_running()? {
        return Err(fail(&format!(
            "{NAME} is already running; `lask otel stop` stops it"
        )));
    }
    engine.ensure_image()?;
    say(&format!(
        "starting {NAME} (Grafana, Tempo and an OTLP collector)"
    ));
    let mut args: Vec<String> = vec!["run".into()];
    args.extend(detaches.then(|| "-d".into()));
    args.extend(["--rm", "--name", NAME, "--label", LABEL].map(str::to_string));
    for (port, inner) in [(ui, 3000), (otlp, 4318)] {
        args.extend(["-p".into(), format!("127.0.0.1:{port}:{inner}")]);
    }
    args.push(IMAGE.into());

    let task = Task::new();
    let _answering = shutdown::telling(task.signals());
    let stopping = || {
        say(&format!("stopping {NAME}"));
        let _gone = engine.stop();
    };
    let server = if detaches {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if let Err(why) = engine.0.client(&args) {
            let why: String = why.lines().map(|line| format!("\n  {line}")).collect();
            return Err(fail(&format!("the server did not start:{why}")));
        }
        // The container is not of this process, which follows its output
        // until it is up.
        let follow = ["logs", "-f", NAME].map(str::to_string);
        Watched::start(engine.command(&follow), task.signals())?
    } else {
        Watched::start(engine.command(&args), task.signals())?
    };
    match server.ready(&task) {
        Ok(Ok(())) => banner(ui, otlp, detaches)
            .iter()
            .for_each(|line| print(line)),
        Ok(Err(why)) => {
            let _gone = engine.stop();
            return Err(server.fail(why));
        }
        // A signal.
        Err(_) => {
            stopping();
            return Ok(());
        }
    }
    if detaches {
        return Ok(());
    }
    match server.ended(&task) {
        // `lask otel stop` ends it, as a signal does.
        Ok(0 | 143 | 137) => {
            say(&format!("stopped {NAME}"));
            Ok(())
        }
        Ok(code) => Err(server.fail(&format!("the server stopped (exit code {code})"))),
        Err(_) => {
            stopping();
            let _ended = server.ended(&task);
            Ok(())
        }
    }
}

/// What to open, where to send, and how to stop it.
fn banner(ui: i64, otlp: i64, detached: bool) -> Vec<String> {
    let otlp = format!("http://localhost:{otlp}");
    vec![
        format!("Grafana:    http://localhost:{ui}"),
        format!("OTLP/HTTP:  {otlp}"),
        String::new(),
        "The traces of lask runs:".into(),
        format!("  {}", traces_url(ui)),
        "The logs of lask runs:".into(),
        format!("  {}", logs_url(ui)),
        String::new(),
        "Send the trace of a run:".into(),
        format!("  lask run --otlp-endpoint {otlp} <function>"),
        "or of every run in this shell:".into(),
        format!("  export OTEL_EXPORTER_OTLP_ENDPOINT={otlp}"),
        String::new(),
        if detached {
            "Run `lask otel stop` to stop the server and remove it.".into()
        } else {
            "Press Ctrl-C, or run `lask otel stop`, to stop the server and remove it.".into()
        },
    ]
}

/// The traces of lask runs, in the page of Grafana that explores them.
pub fn traces_url(ui: i64) -> String {
    explore_url(
        ui,
        r#"{"a":{"datasource":"tempo","queries":[{"refId":"A","datasource":{"type":"tempo","uid":"tempo"},"queryType":"traceql","query":"{resource.service.name=\"lask\"}"}],"range":{"from":"now-1h","to":"now"}}}"#,
    )
}

/// The same of their logs.
pub fn logs_url(ui: i64) -> String {
    explore_url(
        ui,
        r#"{"a":{"datasource":"loki","queries":[{"refId":"A","datasource":{"type":"loki","uid":"loki"},"expr":"{service_name=\"lask\"}"}],"range":{"from":"now-1h","to":"now"}}}"#,
    )
}

fn explore_url(ui: i64, panes: &str) -> String {
    let encoded = panes.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
            char::from(b).to_string()
        }
        _ => format!("%{b:02X}"),
    });
    let panes: String = encoded.collect();
    format!("http://localhost:{ui}/explore?schemaVersion=1&panes={panes}")
}
