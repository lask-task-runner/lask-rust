//! What the client of a container engine is given to run a container
//! (spec 10.2, 10.5). Docker, Podman and nerdctl take the same arguments.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use lask_eval::events::{hex, random_bytes};
use lask_eval::value::{MapKey, Record, Value};
use lask_syntax::token::Name;

use super::engine::Engine;
use super::mounts::{BaseMount, DEFAULT_BASE_MOUNT};

/// One run of a container.
#[derive(Clone, Debug, Default)]
pub struct RunSpec {
    /// The directory mounted as the working one (spec 10.5).
    pub base: String,
    /// For a run that may have to be stopped (8.7).
    pub name: Option<String>,
    pub image: String,
    /// The run options of the environment (10.2).
    pub options: Record,
    /// Keep the standard input attached.
    pub stdin: bool,
    /// Allocate a terminal.
    pub terminal: bool,
    pub entrypoint: String,
    pub command: Vec<String>,
    /// The mounts of the base directory, as the run options ask for them.
    pub mounts: Vec<BaseMount>,
}

/// One command run in a container that is running (spec 15.5). The run
/// options were given when it was started.
#[derive(Clone, Debug, Default)]
pub struct ExecSpec {
    pub container: String,
    pub stdin: bool,
    /// Run as this user rather than the one of the container.
    pub user: Option<String>,
    /// Variables of this command alone. They are on the command line: none
    /// is a value of the program.
    pub env: Vec<(String, String)>,
    pub command: Vec<String>,
}

impl RunSpec {
    /// The arguments of the client, with the file of the variables that
    /// [`file_env`] gives.
    ///
    /// `--mount` names the base directory rather than `-v`, whose parts
    /// are told apart by colons, which a path may have. It also refuses a
    /// source that does not exist, where `-v` would make it.
    pub fn args(&self, engine: Engine, env_file: Option<&Path>) -> Vec<String> {
        let mut args = Args::from(["run", "--rm", "--pull=never"]);
        if let Some(name) = &self.name {
            args.add(["--name", name]);
        }
        if self.stdin {
            args.add(["-i"]);
        }
        if self.terminal {
            args.add(["-t"]);
        }
        // A program that is the first process of a container has no default
        // signal handlers, so it would ignore the request to end that stops
        // an abandoned command (8.7). An init process passes it on.
        if !matches!(self.options.get("init"), Some(Value::Bool(false))) {
            args.add(["--init"]);
        }
        for mount in &self.mounts {
            if let Some(mount) = mount.arg() {
                args.add(["--mount", &mount]);
            }
        }
        args.add(["-w", base_mount(&self.options)]);
        args.add(["--entrypoint", &self.entrypoint]);
        for (name, value) in &self.options {
            option(&mut args, engine, name, value);
        }
        if let Some(file) = env_file {
            args.add(["--env-file", &file.to_string_lossy()]);
        }
        args.add([&self.image]);
        args.add(&self.command);
        args.0
    }
}

impl ExecSpec {
    pub fn args(&self) -> Vec<String> {
        let mut args = Args::from(["exec"]);
        if self.stdin {
            args.add(["-i"]);
        }
        if let Some(user) = &self.user {
            args.add(["--user", user]);
        }
        for (name, value) in &self.env {
            args.add(["--env", &format!("{name}={value}")]);
        }
        args.add([&self.container]);
        args.add(&self.command);
        args.0
    }
}

struct Args(Vec<String>);

impl<const N: usize> From<[&str; N]> for Args {
    fn from(args: [&str; N]) -> Args {
        Args(args.map(str::to_string).to_vec())
    }
}

impl Args {
    fn add<S: AsRef<str>>(&mut self, args: impl IntoIterator<Item = S>) {
        let args = args.into_iter().map(|a| a.as_ref().to_string());
        self.0.extend(args);
    }
}

/// Where the base directory is mounted, which is also the default working
/// directory (spec 10.5).
pub fn base_mount(options: &Record) -> &str {
    match options.get("base_mount") {
        Some(Value::String(target)) => target,
        _ => DEFAULT_BASE_MOUNT,
    }
}

/// What a run option adds to the arguments (spec 10.2). They come in the
/// order of their names, so that an environment always gives the same. A
/// `workdir` is thereby after the default one, and the last is taken.
fn option(args: &mut Args, engine: Engine, name: &str, value: &Value) {
    let flag = format!("--{}", name.replace('_', "-"));
    match name {
        "memory" | "memory_swap" | "memory_reservation" | "cpus" | "cpu_shares" | "cpuset_cpus"
        | "cpuset_mems" | "pids_limit" | "shm_size" | "blkio_weight" | "user" | "platform"
        | "hostname" | "network" => args.extend_with(&flag, scalar(value)),
        "workdir" => args.extend_with("-w", scalar(value)),
        "tmpfs" | "cap_drop" | "dns" | "dns_search" | "publish" => {
            args.extend_with(&flag, list(value));
        }
        "ulimits" => args.extend_with("--ulimit", list(value)),
        "volumes" => args.extend_with("--volume", list(value)),
        "add_hosts" => {
            let hosts = table(value).into_iter().map(|(k, v)| format!("{k}:{v}"));
            args.extend_with("--add-host", hosts);
        }
        // A command line is in the process list, which every user of the
        // host can read, so a variable is only named on it.
        "env" => {
            let named = table(value)
                .into_iter()
                .filter(|(k, _)| is_passed_by_name(engine, k));
            args.extend_with("--env", named.map(|(k, _)| k));
        }
        // The default of the engine is not said.
        "read_only" if matches!(value, Value::Bool(true)) => args.add([flag]),
        // The image, its recipe and where the base directory goes are used
        // before, and `init` is on unless it is turned off.
        _ => {}
    }
}

impl Args {
    fn extend_with<S: AsRef<str>>(&mut self, flag: &str, values: impl IntoIterator<Item = S>) {
        for value in values {
            self.add([flag, value.as_ref()]);
        }
    }
}

/// A value as the text a flag takes. Null leaves the option out.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.to_string()),
        Value::Number(n) => Some(n.fixed()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn list(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().filter_map(scalar).collect(),
        _ => vec![],
    }
}

fn table(value: &Value) -> Vec<(Name, String)> {
    let Value::Map(map) = value else {
        return vec![];
    };
    let entry = |(k, v): (&MapKey, &Value)| match k {
        MapKey::String(k) => Some((k.clone(), scalar(v)?)),
        MapKey::Number(_) => None,
    };
    map.iter().filter_map(entry).collect()
}

fn env(options: &Record) -> Vec<(Name, String)> {
    options.get("env").map(table).unwrap_or_default()
}

/// The variables of a container that the client takes from its own
/// environment, and has only the names of in its arguments (spec 10.2).
pub fn client_env(engine: Engine, options: &Record) -> Vec<(Name, String)> {
    let mut env = env(options);
    env.retain(|(k, _)| is_passed_by_name(engine, k));
    env
}

/// The variables that the client cannot take from its environment, since
/// it reads them itself. They are in a file that only the user can read.
pub fn file_env(engine: Engine, options: &Record) -> Vec<(Name, String)> {
    let mut env = env(options);
    env.retain(|(k, _)| !is_passed_by_name(engine, k));
    env
}

/// Whether a variable can be set in the environment of the client: not one
/// that says which engine it talks to, through which proxy, or where its
/// configuration and its state are, since the client would do something
/// else; nor one whose name has an `=` in it.
fn is_passed_by_name(engine: Engine, name: &str) -> bool {
    let upper = name.to_uppercase();
    let (prefixes, names): (&[&str], &[&str]) = match engine {
        Engine::Docker => (&["DOCKER_"], &[]),
        Engine::Podman => (
            &["CONTAINER_", "CONTAINERS_", "PODMAN_", "BUILDAH_", "XDG_"],
            &["TMPDIR", "REGISTRY_AUTH_FILE"],
        ),
        Engine::Nerdctl => (
            &["CONTAINERD_", "NERDCTL_", "BUILDKIT_", "CNI_", "XDG_"],
            &["TMPDIR"],
        ),
    };
    !name.is_empty()
        && !name.contains('=')
        && !upper.ends_with("_PROXY")
        && !["PATH", "HOME", "SSH_AUTH_SOCK"].contains(&&*upper)
        && !prefixes.iter().any(|p| upper.starts_with(p))
        && !names.contains(&&*upper)
}

/// A directory only the user can enter, which is removed in the end.
#[derive(Debug)]
pub(crate) struct PrivateDir(PathBuf);

impl PrivateDir {
    pub(crate) fn new(prefix: &str) -> io::Result<PrivateDir> {
        let name = format!("{prefix}-{}", hex(&random_bytes::<8>()));
        let path = std::env::temp_dir().join(name);
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(PrivateDir(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _gone = fs::remove_dir_all(&self.0);
    }
}

/// The file of variables that one run of the client is given.
#[derive(Debug)]
pub struct EnvFile(PrivateDir);

impl EnvFile {
    /// None when there are none to give. The file has a variable to a
    /// line, so one that a line cannot hold is refused.
    pub(crate) fn write(variables: &[(Name, String)]) -> io::Result<Option<EnvFile>> {
        if variables.is_empty() {
            return Ok(None);
        }
        let mut text = String::new();
        for (name, value) in variables {
            let broken = |t: &str| t.contains(['\n', '\r', '\0']);
            if name.is_empty() || name.contains('=') || broken(name) || broken(value) {
                return Err(io::Error::other(format!(
                    "the variable '{name}' of env is one the engine client reads itself, so it is \
                     given in a file, which cannot hold a name that is empty or has '=' or a line \
                     break, or a value with a line break"
                )));
            }
            text.push_str(&format!("{name}={value}\n"));
        }
        let file = EnvFile(PrivateDir::new("lask-env")?);
        fs::write(file.path(), text)?;
        Ok(Some(file))
    }

    pub fn path(&self) -> PathBuf {
        self.0.path().join("env")
    }
}
