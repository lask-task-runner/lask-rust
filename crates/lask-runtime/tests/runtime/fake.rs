//! Stand-ins for a container engine and for what a run has.

use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use lask_eval::guard::Guard;
use lask_eval::host::{Host, Use};
use lask_eval::secrets::Secrets;
use lask_eval::task::{Evaluated, Stop, Task};
use lask_eval::value::{EnvValue, Failure, Kind, Map, MapKey, Record, Value};
use lask_runtime::container::engine::{
    Backend, BuildSpec, Client, Engine, Launch, Report, from_env,
};
use lask_runtime::container::image::Pins;
use lask_runtime::container::run::{ExecSpec, RunSpec};
use lask_runtime::environment::{Environments, Setup};
use lask_runtime::telemetry::command_log::{CommandEvent, CommandKind};
use lask_runtime::telemetry::{Observer, Observers};
use lask_syntax::code::ErrorCode;
use lask_testing::files::TempDir;

pub fn options<const N: usize>(options: [(&str, Value); N]) -> Record {
    options.into_iter().map(|(k, v)| (k.into(), v)).collect()
}

pub fn strings<const N: usize>(items: [&str; N]) -> Value {
    Value::from(items.map(Value::from).to_vec())
}

pub fn table<const N: usize>(entries: [(&str, Value); N]) -> Value {
    let entries = entries.into_iter();
    Value::from(
        entries
            .map(|(k, v)| (MapKey::String(k.into()), v))
            .collect::<Map>(),
    )
}

pub fn docker(params: Record) -> EnvValue {
    EnvValue {
        kind: Kind::Docker,
        params,
    }
}

pub fn alpine() -> EnvValue {
    docker(options([("image", "alpine:3.20".into())]))
}

/// A client of an engine that is a script: it notes its arguments and then
/// runs a piece of shell in which `$1` and so on are them.
pub struct FakeClient {
    dir: TempDir,
    engine: Engine,
}

impl FakeClient {
    pub fn new(engine: Engine, body: &str) -> FakeClient {
        let dir = TempDir::new();
        let calls = dir.write("calls", "");
        let script = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{calls}'\n{body}\n");
        // Written by another process: a file that is open for writing
        // cannot be run, and a process that another test starts just now
        // would hold on to it.
        let program = dir.join(engine.name());
        let mut write = Command::new("/bin/sh")
            .args(["-c", r#"cat > "$0" && chmod +x "$0""#, &program])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = write.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).unwrap();
        drop(stdin);
        assert!(write.wait().unwrap().success());
        FakeClient { dir, engine }
    }

    pub fn client(&self) -> Client {
        Client::at(self.engine, self.dir.join(self.engine.name()))
    }

    pub fn dir(&self) -> &TempDir {
        &self.dir
    }

    /// What it was called with, a line for each call.
    pub fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.dir.join("calls")).unwrap();
        calls.lines().map(str::to_string).collect()
    }
}

pub type Launcher = Box<dyn Fn(&RunSpec) -> io::Result<Command> + Send + Sync>;

/// An engine that runs what it is asked to run in a container on the host
/// instead, in the base directory. What reaches it is so real processes.
/// Every image is in its store.
pub struct HostBackend {
    dir: String,
    client: Client,
    launch: Launcher,
    pub stops: Mutex<Vec<String>>,
}

impl HostBackend {
    pub fn new(dir: &str) -> HostBackend {
        HostBackend::launching(
            dir,
            Box::new(|spec| {
                let mut command = Command::new(&spec.entrypoint);
                command.args(&spec.command).current_dir(&spec.base);
                Ok(command)
            }),
        )
    }

    pub fn launching(dir: &str, launch: Launcher) -> HostBackend {
        HostBackend {
            dir: dir.into(),
            client: Client::new(Engine::Docker),
            launch,
            stops: Mutex::default(),
        }
    }

    /// One whose containers are all this piece of shell.
    pub fn running(dir: &str, script: &'static str) -> HostBackend {
        HostBackend::launching(
            dir,
            Box::new(move |_| {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", script]);
                Ok(command)
            }),
        )
    }

    pub fn refusing(dir: &str) -> HostBackend {
        HostBackend::launching(dir, Box::new(|_| Err(io::Error::other("no client"))))
    }
}

impl Backend for HostBackend {
    fn engine(&self) -> Engine {
        Engine::Docker
    }
    fn daemon(&self) -> &str {
        self.client.daemon()
    }
    fn reachable(&self) -> Result<(), String> {
        Ok(())
    }
    fn has_image(&self, _image: &str) -> bool {
        true
    }
    fn repo_digests(&self, _image: &str) -> Result<Vec<String>, String> {
        unimplemented!()
    }
    fn pull(&self, _: Report, _: Option<&str>, _reference: &str) -> Result<(), String> {
        unimplemented!()
    }
    fn build(&self, _report: Report, _spec: &BuildSpec) -> Result<(), String> {
        unimplemented!()
    }
    fn run(&self, spec: &RunSpec) -> io::Result<Launch> {
        (self.launch)(spec).map(Launch::from)
    }
    fn exec(&self, spec: &ExecSpec) -> Launch {
        let mut command = Command::new(&spec.command[0]);
        command.args(&spec.command[1..]).current_dir(&self.dir);
        command.envs(spec.env.iter().cloned());
        command.into()
    }
    fn run_failure(&self, code: i32, stderr: &str) -> Option<String> {
        self.client.run_failure(code, stderr)
    }
    fn stop(&self, _grace: u64, container: &str) {
        self.stops.lock().unwrap().push(container.into());
    }
    fn client(&self, _args: &[&str]) -> Result<String, String> {
        unimplemented!()
    }
}

type Answer = dyn Fn(&[&str]) -> Result<String, String> + Send + Sync;

/// An engine whose client answers as a function says, and notes the calls.
pub struct Scripted {
    engine: Engine,
    /// Whether the image of the egress proxy is in the store.
    present: bool,
    answer: Box<Answer>,
    pub calls: Mutex<Vec<Vec<String>>>,
}

impl Scripted {
    pub fn new(
        engine: Engine,
        present: bool,
        answer: impl Fn(&[&str]) -> Result<String, String> + Send + Sync + 'static,
    ) -> Scripted {
        Scripted {
            engine,
            present,
            answer: Box::new(answer),
            calls: Mutex::default(),
        }
    }

    /// The calls that begin with some words.
    pub fn calls_of(&self, words: &[&str]) -> Vec<Vec<String>> {
        let calls = self.calls.lock().unwrap();
        let begins = |c: &&Vec<String>| c.iter().zip(words).all(|(a, b)| a == b);
        let long = calls.iter().filter(|c| c.len() >= words.len());
        long.filter(begins).cloned().collect()
    }
}

impl Backend for Scripted {
    fn engine(&self) -> Engine {
        self.engine
    }
    fn daemon(&self) -> &str {
        "the engine"
    }
    fn reachable(&self) -> Result<(), String> {
        Ok(())
    }
    fn has_image(&self, _image: &str) -> bool {
        self.present
    }
    fn repo_digests(&self, _image: &str) -> Result<Vec<String>, String> {
        unimplemented!()
    }
    fn pull(&self, _: Report, _: Option<&str>, _reference: &str) -> Result<(), String> {
        unimplemented!()
    }
    fn build(&self, _report: Report, _spec: &BuildSpec) -> Result<(), String> {
        unimplemented!()
    }
    fn run(&self, _spec: &RunSpec) -> io::Result<Launch> {
        unimplemented!()
    }
    fn exec(&self, _spec: &ExecSpec) -> Launch {
        unimplemented!()
    }
    fn run_failure(&self, _code: i32, _stderr: &str) -> Option<String> {
        None
    }
    fn stop(&self, _grace: u64, _container: &str) {}
    fn client(&self, args: &[&str]) -> Result<String, String> {
        let call = args.iter().map(|a| a.to_string()).collect();
        self.calls.lock().unwrap().push(call);
        (self.answer)(args)
    }
}

/// Keeps what it is told.
#[derive(Default)]
pub struct Recorder {
    pub commands: Mutex<Vec<CommandEvent>>,
    pub lines: Mutex<Vec<String>>,
}

impl Recorder {
    pub fn kinds(&self) -> Vec<CommandKind> {
        let commands = self.commands.lock().unwrap();
        commands.iter().map(|c| c.kind.clone()).collect()
    }

    pub fn written(&self, stream: u8) -> Vec<String> {
        let kinds = self.kinds().into_iter();
        kinds
            .filter_map(|k| match k {
                CommandKind::Line(s, line) if s == stream => Some(line),
                _ => None,
            })
            .collect()
    }
}

impl Observer for Recorder {
    fn command(&self, event: &CommandEvent) {
        self.commands.lock().unwrap().push(event.clone());
    }
    fn log(&self, _span: Option<&std::sync::Arc<str>>, message: &str) {
        self.lines.lock().unwrap().push(message.into());
    }
}

/// A run with its environments, in one directory.
pub struct Machine {
    pub host: Environments,
    pub secrets: Arc<Secrets>,
    pub guard: Guard,
}

impl Machine {
    pub fn new(base: &str, backend: Arc<dyn Backend>, pins: Pins, observers: Observers) -> Machine {
        Machine {
            host: Environments::new(Setup {
                base: base.into(),
                backend,
                pins,
                observers,
                proxy_image: "proxy:test".into(),
            }),
            secrets: Arc::default(),
            guard: Guard::default(),
        }
    }

    /// One whose programs use no container.
    pub fn local(base: &str, observers: Observers) -> Machine {
        Machine::new(base, Arc::from(from_env()), no_pins(), observers)
    }

    pub fn using<'a>(&'a self, task: &'a Task) -> Use<'a> {
        Use {
            task,
            guard: &self.guard,
            span: None,
            secrets: &self.secrets,
        }
    }

    pub fn run(&self, env: &EnvValue, command: &str) -> Evaluated<(i32, String, String)> {
        let done = self.host.run(self.using(&Task::new()), env, command)?;
        Ok((done.code, done.stdout, done.stderr))
    }

    pub fn file(&self, env: &EnvValue, op: lask_eval::host::FileOp) -> Evaluated {
        self.host.file(self.using(&Task::new()), env, op)
    }
}

pub fn no_pins() -> Pins {
    Pins::unlocked(Default::default())
}

/// The failure of a use, which did not succeed.
pub fn failure<T: std::fmt::Debug>(result: Evaluated<T>) -> Failure {
    match result {
        Err(Stop::Failed(failure)) => *failure,
        other => panic!("not a failure: {other:?}"),
    }
}

pub fn code<T: std::fmt::Debug>(result: Evaluated<T>) -> ErrorCode {
    failure(result).code.unwrap()
}
