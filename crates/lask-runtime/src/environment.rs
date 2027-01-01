//! Running commands in environments (spec chapter 10): the host, and
//! containers through the client of an engine.
//!
//! What an environment value names is resolved just before a command runs
//! (10.4). What the command writes is its result, as it wrote it, and is
//! also relayed line by line to the log (12.3), where it is masked.

use std::collections::BTreeMap;
use std::io;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::SystemTime;

use lask_check::access::{AccessSet, EgressEntry};
use lask_compile::image::{Recipe, default_context, recipe_inputs};
use lask_eval::events::{Event, SpanId, new_span_id};
use lask_eval::guard::{Placed, observed_access};
use lask_eval::host::{Completed, FileOp, Host, Use};
use lask_eval::json::env_json;
use lask_eval::secrets::Secrets;
use lask_eval::task::{Evaluated, Stop, Task};
use lask_eval::text::strip;
use lask_eval::value::{EnvValue, Failure, Kind, MapKey, Record, Value};
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;

use crate::container::egress::{self, Placement, Placements};
use crate::container::engine::{Backend, Launch};
use crate::container::image::{Pins, absent_image, recipe_tag};
use crate::container::mounts::{
    BaseMount, MountError, base_mounts, runtime_host_paths, with_volumes,
};
use crate::container::run::{ExecSpec, RunSpec};
use crate::process::{self, GRACE, Processes, Watch, lock, new_container_name};
use crate::secret::Resolver;
use crate::telemetry::command_log::{CommandEvent, CommandKind};
use crate::telemetry::{Observer, Observers};

pub(crate) fn unresolved(why: impl Into<String>) -> Failure {
    Failure::io(ErrorCode::IoEnvResolve, why.into())
}

/// Where a command runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Host,
    Container {
        image: Image,
        options: Record,
    },
    /// The container that a `with_container` keeps (spec 15.5), and the
    /// environment it was started on.
    Session {
        container: Arc<str>,
        origin: Arc<EnvValue>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Image {
    Registry(Arc<str>),
    Recipe(Recipe),
}

impl Place {
    /// Where an environment value says (spec 10.4). The options of a recipe
    /// that go into its image are not among those of a run, but for the
    /// platform, which both are for.
    pub fn of(env: &EnvValue) -> Result<Place, Failure> {
        let text = |name: &str| env.text(name).filter(|t| !t.is_empty()).cloned();
        let without = |names: &[&str]| {
            let mut options = env.params.clone();
            options.retain(|k, _| !names.contains(&&**k));
            options
        };
        match env.kind {
            Kind::Local => Ok(Place::Host),
            Kind::Session => match (env.text("container"), env.params.get("origin")) {
                (Some(container), Some(Value::Env(origin))) => Ok(Place::Session {
                    container: container.clone(),
                    origin: origin.clone(),
                }),
                _ => Err(unresolved(
                    "internal: a container session without its container",
                )),
            },
            Kind::Docker => {
                if let Some(image) = text("image") {
                    return Ok(Place::Container {
                        image: Image::Registry(image),
                        options: without(&["image"]),
                    });
                }
                let dockerfile = text("dockerfile").ok_or_else(|| {
                    unresolved("docker environment requires an image reference or a recipe")
                })?;
                let recipe = Recipe {
                    context: text("context").unwrap_or_else(|| default_context(&dockerfile)),
                    dockerfile,
                    inputs: match env.params.get("inputs") {
                        Some(Value::Array(inputs)) => {
                            recipe_inputs(inputs.iter().filter_map(Value::as_text))
                        }
                        _ => vec![],
                    },
                    build_args: match env.params.get("build_args") {
                        Some(Value::Map(args)) => args.iter().filter_map(build_arg).collect(),
                        _ => vec![],
                    },
                    platform: text("platform"),
                    network: env.text("build_network").cloned(),
                };
                Ok(Place::Container {
                    image: Image::Recipe(recipe),
                    options: without(&["dockerfile", "context", "inputs", "build_network"]),
                })
            }
        }
    }

    /// The environment as the log has it (spec 12.3): as a program writes
    /// it, `#local`, `#<image>` or `#./<Dockerfile>`, and as metadata
    /// (13.1). For a command in a session it is that of the session, whose
    /// image runs it.
    pub fn shown(&self) -> (String, Json) {
        let (summary, params) = match self {
            Place::Host => ("#local".into(), None),
            Place::Session { origin, .. } => {
                return Place::of(origin).map_or_else(|_| Place::Host.shown(), |p| p.shown());
            }
            Place::Container { image, options } => {
                let (summary, name, source) = match image {
                    Image::Registry(image) => (format!("#{image}"), "image", image),
                    Image::Recipe(recipe) => {
                        let file = &recipe.dockerfile;
                        (format!("#{}", recipe_source(file)), "dockerfile", file)
                    }
                };
                let mut params = options.clone();
                params.insert(name.into(), source.clone().into());
                (summary, Some(params))
            }
        };
        let env = match params {
            None => EnvValue::local(),
            Some(params) => EnvValue {
                kind: Kind::Docker,
                params,
            },
        };
        (summary, env_json(&env))
    }
}

fn build_arg((name, value): (&MapKey, &Value)) -> Option<(Arc<str>, Arc<str>)> {
    match (name, value) {
        (MapKey::String(name), Value::String(value)) => Some((name.clone(), value.clone())),
        _ => None,
    }
}

/// The path of a recipe as a head writes it (spec 6.7). That of a cached
/// dependency outside the project is absolute, which no head could name.
pub fn recipe_source(dockerfile: &str) -> String {
    if dockerfile.starts_with('/') {
        dockerfile.into()
    } else {
        format!("./{dockerfile}")
    }
}

/// What a run has to reach its environments with.
pub struct Setup {
    /// The base directory of the program, absolute.
    pub base: String,
    pub backend: Arc<dyn Backend>,
    pub pins: Pins,
    pub observers: Observers,
    /// The image of the egress proxy.
    pub proxy_image: String,
    /// The environment that the program reads.
    pub variables: Resolver,
}

/// The environments of one run. Nothing in it is shared with another run.
#[derive(Clone)]
pub struct Environments(Arc<Shared>);

pub(crate) struct Shared {
    pub(crate) base: String,
    pub(crate) backend: Arc<dyn Backend>,
    pins: Pins,
    observers: Observers,
    processes: Arc<Processes>,
    /// The containers of the sessions whose body has not returned, with
    /// what each was given (spec 10.11). A session can outlive its body, so
    /// a command in one that is not here fails as closed.
    sessions: Mutex<BTreeMap<String, Result<AccessSet, String>>>,
    placements: Placements,
    variables: Arc<Resolver>,
    /// How many commands were started.
    commands: AtomicU64,
}

/// An image that is there, with the run options as the client is to have
/// them.
pub(crate) struct Ready {
    image: String,
    options: Record,
    mounts: Vec<BaseMount>,
    pub(crate) placed: Option<(Arc<Placement>, Vec<EgressEntry>)>,
}

impl Ready {
    /// A run of a program in the image.
    pub(crate) fn spec(&self, base: &str, entrypoint: &str, command: Vec<String>) -> RunSpec {
        RunSpec {
            base: base.into(),
            image: self.image.clone(),
            options: self.options.clone(),
            entrypoint: entrypoint.into(),
            command,
            mounts: self.mounts.clone(),
            ..RunSpec::default()
        }
    }

    /// What the container is given, as the arguments of the client say
    /// (spec 10.11).
    pub(crate) fn access(&self, shared: &Shared, spec: &RunSpec) -> Result<AccessSet, String> {
        let placed: Option<Placed> = self.placed.as_ref().map(|(p, entries)| {
            let inside: String = p.inside.clone();
            (inside, entries.clone())
        });
        let absent = spec.mounts.iter().filter_map(|m| match m {
            BaseMount::Absent(path) => Some(path.clone()),
            _ => None,
        });
        let args = spec.args(shared.backend.engine(), None);
        observed_access(
            &spec.base,
            placed.as_ref(),
            &absent.collect::<Vec<_>>(),
            &args,
        )
    }
}

impl Shared {
    /// The image an environment runs in, which is neither pulled nor built
    /// here (spec 10.3), and what it is mounted and placed with.
    pub(crate) fn ready(&self, image: &Image, options: &Record) -> Result<Ready, Failure> {
        let backend = &*self.backend;
        let image = match image {
            Image::Registry(reference) => self.pins.resolve(backend, reference)?,
            Image::Recipe(recipe) => {
                let missing = |why| Failure::io(ErrorCode::IoImageMissing, why);
                let tag = recipe_tag(&self.base, recipe).map_err(missing)?;
                if !backend.has_image(&tag) {
                    let why = format!(
                        "image for recipe '{}' is not materialized; run 'lask sync'",
                        recipe.dockerfile
                    );
                    return Err(absent_image(backend, why));
                }
                tag
            }
        };
        let refused = |e| match e {
            MountError::Invalid(why) => Failure::runtime(ErrorCode::RuntimeValue, why),
            MountError::Unresolved(why) => unresolved(why),
        };
        let options = with_volumes(&self.base, options, &runtime_host_paths()).map_err(refused)?;
        let mounts = base_mounts(&self.base, &options).map_err(refused)?;
        let (options, placed) = match egress::entries(&options)? {
            None => (options, None),
            Some(entries) => {
                let placement = self.placements.place(backend, &entries)?;
                (placement.options(&options), Some((placement, entries)))
            }
        };
        Ok(Ready {
            image,
            options,
            mounts,
            placed,
        })
    }

    pub(crate) fn tell(&self, tell: impl Fn(&dyn Observer)) {
        for observer in &self.observers {
            tell(&**observer);
        }
    }

    fn is_open(&self, session: &str) -> bool {
        lock(&self.sessions).contains_key(session)
    }

    /// Stops an abandoned command in a session (spec 8.7): every process
    /// with its marker is asked to end, and those still there after the
    /// grace period are killed. The container is that of the session, and
    /// stays. It is done as root, which can read the environment of every
    /// process.
    fn stop_in_session(&self, session: &str, marker: &str) {
        // The environment of a process is read whole, without the NULs that
        // separate it, so a marker is found as a part of it. They are of
        // one length, so none is found in another.
        const SCRIPT: &str = r#"procs() { for d in /proc/[0-9]*; do case "$(cat "$d/environ")" in *"$1"*) printf '%s ' "${d#/proc/}";; esac; done; }
p=$(procs "$1" 2>/dev/null); [ -n "$p" ] || exit 0
kill -TERM $p 2>/dev/null
i=0
while [ "$i" -lt "$2" ]; do sleep 1; p=$(procs "$1" 2>/dev/null); [ -n "$p" ] || exit 0; i=$((i + 1)); done
kill -KILL $p 2>/dev/null
exit 0
"#;
        let marker = format!("{MARKER}={marker}");
        let grace = GRACE.as_secs().to_string();
        let command = ["/bin/sh", "-c", SCRIPT, "sh", &marker, &grace];
        let mut stop = self.backend.exec(&ExecSpec {
            container: session.into(),
            user: Some("0".into()),
            command: command.map(str::to_string).to_vec(),
            ..ExecSpec::default()
        });
        let _gone = process::output(&mut stop.command);
    }
}

/// The variable that marks the processes of one command in a session. A
/// process has it from the one that started it, so it finds every process
/// of the command, none of which is under the client on the host.
const MARKER: &str = "LASK_SESSION_EXEC";

/// What the container of a session writes once it has started.
const SESSION_READY: &str = "lask-session-ready";

/// The arguments of a shell that reads its command from its standard
/// input, to the end, and runs it with that input empty, as that of a
/// command is (spec 10.2). The command is so in no process list, neither as
/// an argument of the client on the host nor of the shell in the container.
/// Only builtins of the shell read it, so an image needs nothing beyond
/// `/bin/sh`.
fn command_from_stdin() -> Vec<String> {
    let script = r#"lask_command=
while IFS= read -r lask_line || [ -n "$lask_line" ]; do lask_command="$lask_command$lask_line
"; done
unset lask_line
exec </dev/null
eval "$lask_command""#;
    vec!["-c".into(), script.into()]
}

/// Does what may wait for an engine, for a computation that may be
/// abandoned: it then goes on without the answer.
fn off_thread<T: Send + 'static>(
    task: &Task,
    work: impl FnOnce() -> T + Send + 'static,
) -> Evaluated<T> {
    let answer = Arc::new(Mutex::new(None));
    let (given, signals) = (answer.clone(), task.signals().clone());
    thread::spawn(move || {
        let done = work();
        *lock(&given) = Some(done);
        signals.wake();
    });
    task.wait(|| lock(&answer).take())
}

/// A command being run, as the log tells of it.
pub(crate) struct Execution {
    pub(crate) shared: Arc<Shared>,
    pub(crate) secrets: Arc<Secrets>,
    pub(crate) env: Arc<str>,
    pub(crate) env_json: Json,
    pub(crate) number: u64,
    /// Masked with what was known when it began (spec 12.8).
    pub(crate) command: Arc<str>,
    pub(crate) span: Option<SpanId>,
    pub(crate) parent: Option<SpanId>,
}

impl Execution {
    pub(crate) fn tell(&self, kind: CommandKind) {
        let event = CommandEvent {
            time: SystemTime::now(),
            env: self.env.clone(),
            env_json: self.secrets.mask_json(&self.env_json),
            number: self.number,
            command: self.command.clone(),
            kind,
            span: self.span.clone(),
            parent: self.parent.clone(),
        };
        self.shared.tell(|o| o.command(&event));
    }

    /// Runs a command, and logs each destination that the egress proxy
    /// refused while it ran (spec 10.12), whether it succeeded or not.
    pub(crate) fn noting_refusals<T>(
        &self,
        placed: Option<&Placement>,
        run: impl FnOnce() -> Evaluated<T>,
    ) -> Evaluated<T> {
        let backend = &*self.shared.backend;
        let mark = placed.map(|p| (p, p.mark(backend)));
        let result = run();
        if let (Some((placement, mark)), Ok(_) | Err(Stop::Failed(_))) = (mark, &result) {
            for destination in placement.refused_since(backend, mark) {
                self.line(2, &format!("egress denied: {destination}"));
            }
        }
        result
    }
}

impl Watch for Execution {
    fn started(&self) {
        self.tell(CommandKind::Start);
    }
    fn line(&self, stream: u8, line: &str) {
        self.tell(CommandKind::Line(stream, self.secrets.mask(line)));
    }
    fn exited(&self, code: i32) {
        self.tell(CommandKind::Exit(code));
    }
    fn killed(&self) {
        self.tell(CommandKind::Killed);
    }
}

fn decoded(code: i32, output: process::Output) -> Result<Completed, Failure> {
    let text = |bytes: Vec<u8>, stream: &str| {
        String::from_utf8(bytes).map_err(|_| {
            unresolved(format!(
                "the command wrote bytes that are not valid UTF-8 to its standard {stream}"
            ))
        })
    };
    Ok(Completed {
        code,
        stdout: text(output.stdout, "output")?,
        stderr: text(output.stderr, "error")?,
    })
}

fn session_closed() -> Failure {
    Failure::runtime(
        ErrorCode::RuntimeSessionClosed,
        "the container of this with_container has been removed: its body has returned, so a \
         command cannot run in it any more",
    )
}

impl Environments {
    pub fn new(setup: Setup) -> Environments {
        Environments(Arc::new(Shared {
            base: setup.base,
            backend: setup.backend,
            pins: setup.pins,
            observers: setup.observers,
            processes: Arc::default(),
            sessions: Mutex::default(),
            placements: Placements::new(setup.proxy_image),
            variables: Arc::new(setup.variables),
            commands: AtomicU64::new(0),
        }))
    }

    /// The processes of the run, to stop them at once.
    pub fn processes(&self) -> &Arc<Processes> {
        &self.0.processes
    }

    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.0
    }

    /// Removes what the run left outside this process: the networks and
    /// the proxies of egress. What a run that is killed leaves is removed
    /// by the reaper.
    pub fn end(&self) {
        self.0.placements.remove(&*self.0.backend);
    }

    /// The image of an environment, without waiting for the engine once the
    /// task is told to stop.
    fn ready(&self, task: &Task, image: &Image, options: &Record) -> Evaluated<Ready> {
        let (shared, image, options) = (self.0.clone(), image.clone(), options.clone());
        Ok(off_thread(task, move || shared.ready(&image, &options))??)
    }

    /// Runs something in the container of a session, if it is open. It
    /// fails as closed when the session ends while it runs, since the
    /// container went with it.
    fn in_session<T>(
        &self,
        cx: Use,
        session: &str,
        run: impl FnOnce(&str) -> Evaluated<T>,
    ) -> Evaluated<T> {
        let access = lock(&self.0.sessions).get(session).cloned();
        let access = access.ok_or_else(session_closed)?;
        cx.guard.check_observed(&access)?;
        let result = run(&new_container_name());
        match result {
            Ok(_) | Err(Stop::Failed(_)) if !self.0.is_open(session) => {
                Err(session_closed().into())
            }
            result => result,
        }
    }

    /// The client process of a container run, once what it is given was
    /// held to the constraints that cover the use (spec 10.11).
    fn launch(&self, cx: Use, ready: &Ready, spec: &RunSpec) -> Evaluated<io::Result<Launch>> {
        if cx.guard.is_active() {
            cx.guard.check_observed(&ready.access(&self.0, spec))?;
        }
        Ok(self.0.backend.run(spec))
    }

    /// How a file operation reaches the files of its environment.
    pub(crate) fn quietly(
        &self,
        cx: Use,
        at: &At,
        command: &str,
        input: Option<&str>,
    ) -> Evaluated<process::Output> {
        let backend = &*self.0.backend;
        let shell = vec!["-c".to_string(), command.to_string()];
        let cannot = |e: io::Error| unresolved(format!("cannot launch {}: {e}", backend.engine()));
        let run = |mut launch: Launch, stop: &dyn Fn()| {
            let watch: Arc<dyn Watch> = Arc::new(process::Unwatched);
            let command = &mut launch.command;
            process::run(&self.0.processes, cx.task, command, input, &watch, stop)
        };
        match at {
            At::Session(session, marker) => {
                let launch = backend.exec(&exec_marked(session, marker, input.is_some(), shell));
                let stop = || self.0.stop_in_session(session, marker);
                Ok(run(launch, &stop)?.map_err(cannot)?)
            }
            At::Container(ready) => {
                let mut spec = ready.spec(&self.0.base, "/bin/sh", shell);
                let name = new_container_name();
                spec.name = Some(name.clone());
                spec.stdin = input.is_some();
                let launch = self.launch(cx, ready, &spec)?.map_err(cannot)?;
                let stop = || backend.stop(GRACE.as_secs(), &name);
                let output = run(launch, &stop)?.map_err(cannot)?;
                let stderr = String::from_utf8_lossy(&output.stderr);
                match backend.run_failure(output.code, &stderr) {
                    Some(why) => Err(unresolved(why).into()),
                    None => Ok(output),
                }
            }
        }
    }
}

/// The container a file operation is in.
pub(crate) enum At {
    Session(Arc<str>, String),
    Container(Ready),
}

/// A command of the shell of a session, marked as that command's.
fn exec_marked(session: &str, marker: &str, stdin: bool, args: Vec<String>) -> ExecSpec {
    let mut command = vec!["/bin/sh".to_string()];
    command.extend(args);
    ExecSpec {
        container: session.into(),
        stdin,
        user: None,
        env: vec![(MARKER.into(), marker.into())],
        command,
    }
}

impl Host for Environments {
    fn run(&self, cx: Use, env: &EnvValue, command: &str) -> Evaluated<Completed> {
        let place = Place::of(env)?;
        let shared = &self.0;
        let (shown, env_json) = place.shown();
        let execution = Arc::new(Execution {
            shared: shared.clone(),
            secrets: cx.secrets.clone(),
            env: shown.into(),
            env_json,
            number: shared.commands.fetch_add(1, Ordering::Relaxed) + 1,
            command: cx.secrets.mask(command).into(),
            span: Some(new_span_id()),
            parent: cx.span.cloned(),
        });
        let cannot = |e: io::Error| unresolved(format!("cannot launch command: {e}"));
        let run = |mut launch: Launch, input: Option<&str>, stop: &dyn Fn()| {
            let watch: Arc<dyn Watch> = execution.clone();
            let command = &mut launch.command;
            let output = process::run(&shared.processes, cx.task, command, input, &watch, stop)?;
            Ok::<_, Stop>(output.map_err(cannot)?)
        };
        match &place {
            Place::Host => {
                cx.guard.check_host()?;
                let mut shell = Command::new("/bin/sh");
                shell.args(["-c", command]).current_dir(&shared.base);
                let output = run(shell.into(), None, &|| {})?;
                Ok(decoded(output.code, output)?)
            }
            Place::Session { container, .. } => self.in_session(cx, container, |marker| {
                let spec = exec_marked(container, marker, true, command_from_stdin());
                let stop = || shared.stop_in_session(container, marker);
                // No exit code is that of the engine: the container is
                // known to be running, and one that stops ends the session.
                let output = run(shared.backend.exec(&spec), Some(command), &stop)?;
                Ok(decoded(output.code, output)?)
            }),
            Place::Container { image, options } => {
                let ready = self.ready(cx.task, image, options)?;
                let name = new_container_name();
                let mut spec = ready.spec(&shared.base, "/bin/sh", command_from_stdin());
                spec.name = Some(name.clone());
                spec.stdin = true;
                let placed = ready.placed.as_ref().map(|(p, _)| &**p);
                execution.noting_refusals(placed, || {
                    let launch = self.launch(cx, &ready, &spec)?.map_err(cannot)?;
                    let stop = || shared.backend.stop(GRACE.as_secs(), &name);
                    let output = run(launch, Some(command), &stop)?;
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    match shared.backend.run_failure(output.code, &stderr) {
                        Some(why) => Err(unresolved(why).into()),
                        None => Ok(decoded(output.code, output)?),
                    }
                })
            }
        }
    }

    /// The files are those of the environment that is given: of the host,
    /// or of the container, where the base directory is mounted as it is
    /// for a command (10.5). Nothing is logged, since this is no command of
    /// the program.
    fn file(&self, cx: Use, env: &EnvValue, op: FileOp) -> Evaluated {
        let place = Place::of(env)?;
        let (shown, _) = place.shown();
        match &place {
            Place::Host => {
                cx.guard.check_host()?;
                Ok(crate::files::on_host(&self.0.base, &shown, op)?)
            }
            Place::Session { container, .. } => self.in_session(cx, container, |marker| {
                let at = At::Session(container.clone(), marker.into());
                crate::files::in_container(&shown, op, |c, input| self.quietly(cx, &at, c, input))
            }),
            Place::Container { image, options } => {
                let at = At::Container(self.ready(cx.task, image, options)?);
                crate::files::in_container(&shown, op, |c, input| self.quietly(cx, &at, c, input))
            }
        }
    }

    /// The container runs a shell that reads its standard input to the end,
    /// and lask holds the other end. The container ends when that closes,
    /// however lask exits, so a session never outlives its run.
    fn with_session(
        &self,
        cx: Use,
        env: &EnvValue,
        body: &mut dyn FnMut(EnvValue) -> Evaluated,
    ) -> Evaluated {
        let place = Place::of(env)?;
        // The host keeps its state already, and a session is one.
        let Place::Container { image, options } = &place else {
            return body(env.clone());
        };
        let shared = &self.0;
        let backend = &*shared.backend;
        let ready = self.ready(cx.task, image, options)?;
        let name = new_container_name();
        let script = format!("echo {SESSION_READY}; while read -r _; do :; done");
        let mut spec = ready.spec(&shared.base, "/bin/sh", vec!["-c".into(), script]);
        spec.name = Some(name.clone());
        spec.stdin = true;
        // Each command in the session is held to this as well (10.11).
        let access = ready.access(shared, &spec);
        cx.guard.check_observed(&access)?;

        let cannot = |e: io::Error| unresolved(format!("cannot launch {}: {e}", backend.engine()));
        let mut launch = backend.run(&spec).map_err(cannot)?;
        launch
            .command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut client = process::start(&mut launch.command).map_err(cannot)?;
        lock(&shared.sessions).insert(name.clone(), access);
        let started = session_started(cx.task, backend, &mut client);
        // The client has read its variables once the container is up.
        drop(launch.env_file);
        let result = started.and_then(|()| {
            let (shown, _) = place.shown();
            self.log(
                cx.span,
                &format!("container {name} started on {shown} for with_container"),
            );
            body(EnvValue {
                kind: Kind::Session,
                params: Record::from([
                    ("container".into(), name.as_str().into()),
                    ("origin".into(), env.clone().into()),
                ]),
            })
        });
        // Closed before the container is removed, so that a command which
        // that stops fails as closed.
        lock(&shared.sessions).remove(&name);
        drop(client.stdin.take());
        backend.stop(0, &name);
        process::stop_tree(&mut client, GRACE);
        self.log(
            cx.span,
            &format!("container {name} of with_container removed"),
        );
        result
    }

    fn read_env(&self, cx: Use, name: &str) -> Evaluated<Option<String>> {
        let variables = &self.0.variables;
        if !variables.is_reference(name) {
            return Ok(variables.read(cx.secrets, name)?);
        }
        let (variables, secrets, name) = (variables.clone(), cx.secrets.clone(), name.to_string());
        Ok(off_thread(cx.task, move || {
            variables.read(&secrets, &name)
        })??)
    }

    fn has_env(&self, name: &str) -> bool {
        self.0.variables.is_set(name)
    }

    fn log(&self, span: Option<&SpanId>, line: &str) {
        self.0.tell(|o| o.log(span, line));
    }

    fn is_observed(&self) -> bool {
        self.0.observers.iter().any(|o| o.reads_events())
    }

    fn event(&self, event: Event) {
        self.0.tell(|o| o.event(&event));
    }
}

/// Waits for the container of a session to say that it runs, or says why it
/// does not.
fn session_started(
    task: &Task,
    backend: &dyn Backend,
    client: &mut std::process::Child,
) -> Evaluated<()> {
    let read = |pipe: Option<Box<dyn io::Read + Send>>| {
        process::Reading::start(pipe, task.signals(), process::Unfollowed)
    };
    let stdout = read(client.stdout.take().map(|p| Box::new(p) as _));
    let stderr = read(client.stderr.take().map(|p| Box::new(p) as _));
    let first = task.wait(|| stdout.first_line())?;
    if strip(&first) == SESSION_READY {
        return Ok(());
    }
    let status = process::exit(task, client)?;
    task.wait(|| stderr.is_over().then_some(()))?;
    let code = status.map_or(1, process::exit_code);
    let stderr = String::from_utf8_lossy(&stderr.take()).into_owned();
    let why = backend.run_failure(code, &stderr).unwrap_or_else(|| {
        format!(
            "the container of with_container did not start: {}",
            strip(&stderr)
        )
    });
    Err(unresolved(why).into())
}
