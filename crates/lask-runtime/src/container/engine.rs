//! The container engine that container environments run on (spec 10.10):
//! what lask asks of it, and the command line clients that answer. Nothing
//! else in lask names an engine.
//!
//! Docker, Podman and nerdctl have clients with the same arguments, and
//! where the three differ is here: how a client is asked whether its engine
//! answers, how a build reports its steps, how a short image name is read,
//! and how a failure of the engine is told from that of the command.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;

use lask_check::paths::join;
use lask_eval::text::strip;
use lask_syntax::json::Json;

use super::run::{EnvFile, ExecSpec, RunSpec, client_env, file_env};
use crate::process::{self, lock};
use crate::reaper;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Docker,
    Podman,
    Nerdctl,
}

impl Engine {
    /// In the order they are looked for.
    pub const ALL: [Engine; 3] = [Engine::Docker, Engine::Podman, Engine::Nerdctl];

    /// Its name, which its client has too.
    pub fn name(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::Podman => "podman",
            Engine::Nerdctl => "nerdctl",
        }
    }

    pub fn parse(name: &str) -> Option<Engine> {
        let name = name.trim().to_lowercase();
        Engine::ALL.into_iter().find(|e| e.name() == name)
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A recipe to build (spec 10.3).
#[derive(Clone, Debug)]
pub struct BuildSpec {
    pub dockerfile: String,
    pub context: String,
    /// What to call the image.
    pub tag: String,
    pub args: Vec<(String, String)>,
    pub platform: Option<String>,
    /// Build with no network.
    pub offline: bool,
}

/// What is told of an operation as it goes: `layers 4/9`.
pub type Report<'a> = &'a (dyn Fn(&str) + Sync);

/// A client process ready to start, and the file it reads its variables
/// from, which is removed with this.
pub struct Launch {
    pub command: Command,
    pub env_file: Option<EnvFile>,
}

impl From<Command> for Launch {
    fn from(command: Command) -> Launch {
        Launch {
            command,
            env_file: None,
        }
    }
}

/// What lask asks of a container engine. Why something failed is as the
/// engine put it, in short.
pub trait Backend: Send + Sync {
    fn engine(&self) -> Engine;

    /// The engine, as a message names it: `the Docker daemon`.
    fn daemon(&self) -> &str;

    /// Whether the engine answers.
    fn reachable(&self) -> Result<(), String>;

    /// Whether an image is in the store of the engine.
    fn has_image(&self, image: &str) -> bool;

    /// The digests the engine has on record for an image, each with the
    /// repository it is in.
    fn repo_digests(&self, image: &str) -> Result<Vec<String>, String>;

    fn pull(&self, report: Report, platform: Option<&str>, reference: &str) -> Result<(), String>;

    /// Builds a recipe, and reports each step as it starts.
    fn build(&self, report: Report, spec: &BuildSpec) -> Result<(), String>;

    /// The client process that runs a container.
    fn run(&self, spec: &RunSpec) -> io::Result<Launch>;

    /// The client process that runs a command in a running container.
    fn exec(&self, spec: &ExecSpec) -> Launch;

    /// The failure of the engine itself, by which a container never ran, as
    /// its exit code and standard error show it.
    fn run_failure(&self, code: i32, stderr: &str) -> Option<String>;

    /// Stops and removes a container, which is killed after so many
    /// seconds.
    fn stop(&self, grace: u64, container: &str);

    /// Runs the client to its end: what it wrote. For what has no operation
    /// here, such as the networks of egress (10.12).
    fn client(&self, args: &[&str]) -> Result<String, String>;
}

/// The backend for the engine that is named, as `LASK_CONTAINER_ENGINE`
/// does, or otherwise the first whose client is on the path. It is Docker
/// when none is, whose absence the first operation reports. A name that is
/// of no engine is a failure of every operation, so a program that runs
/// nothing in a container is not stopped by it.
pub fn choose(named: Option<&str>, path: Option<&OsStr>) -> Box<dyn Backend> {
    if let Some(name) = named.filter(|n| !n.trim().is_empty()) {
        return match Engine::parse(name) {
            Some(engine) => Box::new(Client::new(engine)),
            None => Box::new(Unusable(format!(
                "LASK_CONTAINER_ENGINE is '{}', which is none of docker, podman, nerdctl",
                name.trim()
            ))),
        };
    }
    let installed = |engine: &Engine| {
        let mut dirs = path.iter().flat_map(std::env::split_paths);
        dirs.any(|dir| is_program(&dir.join(engine.name())))
    };
    let engine = Engine::ALL.into_iter().find(installed);
    Box::new(Client::new(engine.unwrap_or(Engine::Docker)))
}

/// The backend the environment of lask chooses.
pub fn from_env() -> Box<dyn Backend> {
    let named = std::env::var("LASK_CONTAINER_ENGINE").ok();
    choose(named.as_deref(), std::env::var_os("PATH").as_deref())
}

fn is_program(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Fails every operation for one reason.
struct Unusable(String);

impl Unusable {
    /// A process that fails as an engine does.
    fn refusal(&self) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", r#"echo "$0" >&2; exit 125"#, &self.0]);
        command
    }
}

impl Backend for Unusable {
    fn engine(&self) -> Engine {
        Engine::Docker
    }
    fn daemon(&self) -> &str {
        "a container engine"
    }
    fn reachable(&self) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn has_image(&self, _image: &str) -> bool {
        false
    }
    fn repo_digests(&self, _image: &str) -> Result<Vec<String>, String> {
        Err(self.0.clone())
    }
    fn pull(&self, _: Report, _: Option<&str>, _reference: &str) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn build(&self, _report: Report, _spec: &BuildSpec) -> Result<(), String> {
        Err(self.0.clone())
    }
    fn run(&self, _spec: &RunSpec) -> io::Result<Launch> {
        Ok(self.refusal().into())
    }
    fn exec(&self, _spec: &ExecSpec) -> Launch {
        self.refusal().into()
    }
    fn run_failure(&self, _code: i32, _stderr: &str) -> Option<String> {
        Some(self.0.clone())
    }
    fn stop(&self, _grace: u64, _container: &str) {}
    fn client(&self, _args: &[&str]) -> Result<String, String> {
        Err(self.0.clone())
    }
}

/// The client of an engine, run as a process.
pub struct Client {
    engine: Engine,
    program: PathBuf,
}

impl Client {
    pub fn new(engine: Engine) -> Client {
        Client::at(engine, engine.name())
    }

    /// The client at a path, rather than the one of its name.
    pub fn at(engine: Engine, program: impl Into<PathBuf>) -> Client {
        Client {
            engine,
            program: program.into(),
        }
    }

    fn command<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Command {
        let mut command = Command::new(&self.program);
        command.args(args);
        command
    }

    /// The images in nerdctl's store that a reference names, each with the
    /// digest it was pulled by. What it has in common with Docker does not
    /// find a reference with a digest, as a pinned image is named, so the
    /// store is read in the form of nerdctl, where a reference to nothing
    /// is an empty answer.
    fn native_images(&self, reference: &str) -> Result<Vec<(String, String)>, String> {
        let format = "{{.Image.Name}} {{.Image.Target.Digest}}";
        let listed = self.client(&[
            "image",
            "inspect",
            "--mode=native",
            "--format",
            format,
            reference,
        ])?;
        let image = |line: &str| {
            let (name, digest) = line.trim().split_once(' ')?;
            Some((name.to_string(), digest.trim().to_string()))
        };
        Ok(listed.lines().filter_map(image).collect())
    }

    /// Runs the client, and hands on each line it writes.
    fn stream(
        &self,
        what: &str,
        args: Vec<String>,
        on_line: &(dyn Fn(&str) + Sync),
    ) -> Result<(), String> {
        let mut command = self.command(args);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let cannot = |e: io::Error| format!("cannot run {} {what}: {e}", self.engine);
        let mut child = process::start(&mut command).map_err(cannot)?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let mut written = Vec::new();
        thread::scope(|scope| {
            scope.spawn(|| stdout.into_iter().for_each(|out| each_line(out, on_line)));
            let keep = Mutex::new(&mut written);
            stderr.into_iter().for_each(|err| {
                each_line(err, &|line| {
                    lock(&keep).push(line.to_string());
                    on_line(line);
                });
            });
        });
        if child.wait().map_err(cannot)?.success() {
            return Ok(());
        }
        // The end of it says why.
        let end = &written[written.len().saturating_sub(20)..];
        let lines = end.iter().filter(|l| !l.trim().is_empty());
        let lines = lines.map(|l| fatal_message(l).unwrap_or_else(|| l.clone()));
        Err(lines.collect::<Vec<_>>().join("\n").trim().to_string())
    }
}

fn each_line(stream: impl Read, on_line: &(dyn Fn(&str) + Sync)) {
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    while stream.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let text = String::from_utf8_lossy(&line);
        on_line(text.trim_end_matches('\n').trim_end_matches('\r'));
        line.clear();
    }
}

impl Backend for Client {
    fn engine(&self) -> Engine {
        self.engine
    }

    fn daemon(&self) -> &str {
        match self.engine {
            Engine::Docker => "the Docker daemon",
            Engine::Podman => "Podman",
            Engine::Nerdctl => "containerd (nerdctl)",
        }
    }

    /// The client of Docker answers its own version without a daemon, so it
    /// is asked for that of the daemon. The others are asked for what they
    /// know of the engine.
    fn reachable(&self) -> Result<(), String> {
        let asked = match self.engine {
            Engine::Docker => ["version", "--format", "{{.Server.Version}}"],
            Engine::Podman => ["info", "--format", "{{.Host.Arch}}"],
            Engine::Nerdctl => ["info", "--format", "{{.ServerVersion}}"],
        };
        self.client(&asked).map(drop)
    }

    fn has_image(&self, image: &str) -> bool {
        match self.engine {
            Engine::Nerdctl => self.native_images(image).is_ok_and(|i| !i.is_empty()),
            _ => self.client(&["image", "inspect", image]).is_ok(),
        }
    }

    fn repo_digests(&self, image: &str) -> Result<Vec<String>, String> {
        if self.engine == Engine::Nerdctl {
            let images = self.native_images(image)?.into_iter();
            let digest = |(name, digest): (String, String)| {
                format!("{}@{digest}", super::image::repository_of(&name))
            };
            return Ok(images.map(digest).collect());
        }
        let format = "{{json .RepoDigests}}";
        let written = self.client(&["image", "inspect", "--format", format, image])?;
        let digests = match Json::parse(written.trim()) {
            // Podman writes null for an image that has none.
            Ok(Json::Null) => Some(vec![]),
            Ok(Json::Array(digests)) => digests
                .iter()
                .map(|d| d.as_str().map(str::to_string))
                .collect(),
            _ => None,
        };
        digests.ok_or_else(|| format!("unreadable repository digests for '{image}'"))
    }

    /// Docker and nerdctl read a short name as one on Docker Hub. Podman
    /// has a configuration for them, which may name other registries or
    /// refuse to choose, so it is given the name Docker would read. In the
    /// store, a short name still finds the image.
    fn pull(&self, report: Report, platform: Option<&str>, reference: &str) -> Result<(), String> {
        let mut args = vec!["pull".to_string()];
        if let Some(platform) = platform {
            args.extend(["--platform".into(), platform.into()]);
        }
        args.push(match self.engine {
            Engine::Podman => docker_hub_name(reference),
            _ => reference.into(),
        });
        // Docker reports each layer as `<id>: Pull complete`. The others
        // report nothing that is read here.
        let layers = Mutex::new(BTreeMap::<String, bool>::new());
        self.stream("pull", args, &|line| {
            let Some((layer, status)) = line.split_once(": ") else {
                return;
            };
            let is_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
            if self.engine == Engine::Docker && layer.len() == 12 && layer.bytes().all(is_hex) {
                let mut layers = lock(&layers);
                *layers.entry(layer.into()).or_default() |=
                    ["Pull complete", "Already exists"].contains(&status);
                let done = layers.values().filter(|done| **done).count();
                report(&format!("layers {done}/{}", layers.len()));
            }
        })
    }

    /// Docker and nerdctl report a step as `#7 [3/6] RUN apk add ...`, and
    /// Podman, which has no such option, as `STEP 3/6: RUN apk add ...`.
    fn build(&self, report: Report, spec: &BuildSpec) -> Result<(), String> {
        let mut args = vec!["build".to_string()];
        if self.engine != Engine::Podman {
            args.push("--progress=plain".into());
        }
        args.extend(["-f".into(), spec.dockerfile.clone()]);
        args.extend(["-t".into(), spec.tag.clone()]);
        if let Some(platform) = &spec.platform {
            args.extend(["--platform".into(), platform.clone()]);
        }
        if spec.offline {
            args.extend(["--network".into(), "none".into()]);
        }
        let mut build_args = spec.args.clone();
        build_args.sort();
        for (name, value) in build_args {
            args.extend(["--build-arg".into(), format!("{name}={value}")]);
        }
        args.push(spec.context.clone());
        self.stream("build", args, &|line| {
            if let Some((number, step)) = line.split_once(" [")
                && number.starts_with('#')
            {
                report(format!("[{step}").trim());
            } else if let Some((n, step)) =
                line.strip_prefix("STEP ").and_then(|l| l.split_once(": "))
            {
                report(&format!("[{n}] {step}"));
            }
        })
    }

    fn run(&self, spec: &RunSpec) -> io::Result<Launch> {
        let env_file = EnvFile::write(&file_env(self.engine, &spec.options))?;
        // The reaper removes the container should lask be killed (11.12).
        reaper::ensure(&self.program);
        let path = env_file.as_ref().map(EnvFile::path);
        let args = reaper::labelled(spec.args(self.engine, path.as_deref()));
        let mut command = self.command(args);
        for (name, value) in client_env(self.engine, &spec.options) {
            command.env(&*name, value);
        }
        Ok(Launch { command, env_file })
    }

    fn exec(&self, spec: &ExecSpec) -> Launch {
        self.command(spec.args()).into()
    }

    /// Docker and Podman exit 125 when they could not run the container,
    /// which is not taken to be the code of a command. nerdctl exits 1, as
    /// a command may, and the last thing it logs is a fatal error.
    fn run_failure(&self, code: i32, stderr: &str) -> Option<String> {
        match self.engine {
            Engine::Nerdctl if code != 0 => {
                let last = stderr.lines().rev().map(strip).find(|l| !l.is_empty());
                fatal_message(last?)
            }
            Engine::Nerdctl => None,
            _ => (code == 125).then(|| strip(stderr).to_string()),
        }
    }

    fn stop(&self, grace: u64, container: &str) {
        let _gone = self.client(&["stop", "-t", &grace.to_string(), container]);
        let _gone = self.client(&["rm", "--force", container]);
    }

    fn client(&self, args: &[&str]) -> Result<String, String> {
        let output = process::output(&mut self.command(args))
            .map_err(|e| format!("cannot run {}: {e}", self.engine))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.lines().map(str::trim).find(|l| !l.is_empty());
        Err(match first {
            Some(line) => fatal_message(line).unwrap_or_else(|| line.into()),
            None => format!("{} failed", self.engine),
        })
    }
}

/// The message of a line that nerdctl logs on a fatal error.
///
/// ```
/// use lask_runtime::container::engine::fatal_message;
/// assert_eq!(
///     fatal_message(r#"time="..." level=fatal msg="image not available: \"x\"""#).unwrap(),
///     r#"image not available: "x""#
/// );
/// ```
pub fn fatal_message(line: &str) -> Option<String> {
    let (_, message) = line.split_once("level=fatal msg=")?;
    Some(match Json::parse(message) {
        Ok(Json::String(message)) => message.to_string(),
        _ => message.into(),
    })
}

/// A reference as Docker reads it: a short name is on Docker Hub, and one
/// of a single component is an official image there.
fn docker_hub_name(reference: &str) -> String {
    match reference.split_once('/') {
        None => join("docker.io/library", reference),
        Some((host, _)) if host.contains(['.', ':']) || host == "localhost" => reference.into(),
        Some(_) => join("docker.io", reference),
    }
}
