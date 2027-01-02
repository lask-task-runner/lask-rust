//! What the tests of the command line share: a project that is thrown away
//! after the test, the built lask run in it, and a stand-in for the client
//! of a container engine.

use std::io::Write;
use std::ops::Deref;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use lask_syntax::json::Json;
use lask_testing::files::TempDir;
pub use lask_testing::vault::FakeVault;

pub const LASK: &str = env!("CARGO_BIN_EXE_lask");

/// What a process came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
}

pub fn ran(code: i32, out: &str, err: &str) -> Ran {
    Ran {
        code,
        out: out.into(),
        err: err.into(),
    }
}

impl Ran {
    pub fn json(&self) -> Json {
        json(&self.out)
    }

    /// What it wrote, to either stream.
    pub fn said(&self) -> String {
        format!("{}{}", self.out, self.err)
    }
}

/// The exit code, of a process that a signal ended as a shell has it.
pub fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    (status.code()).unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Runs a command to its end, with this on its standard input.
pub fn finish(command: &mut Command, input: &[u8]) -> Ran {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let output = thread::scope(|scope| {
        scope.spawn(move || {
            // One that ends without reading all of it is none of ours.
            let _closed = stdin.write_all(input);
        });
        child.wait_with_output().unwrap()
    });
    Ran {
        code: exit_code(output.status),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// The words of a command line: a list of them, or a text that is split at
/// its spaces.
pub trait Words {
    fn words(&self) -> Vec<String>;
}

impl Words for &str {
    fn words(&self) -> Vec<String> {
        self.split_whitespace().map(str::to_string).collect()
    }
}

impl<const N: usize> Words for [&str; N] {
    fn words(&self) -> Vec<String> {
        self.iter().map(|word| word.to_string()).collect()
    }
}

impl Words for Vec<&str> {
    fn words(&self) -> Vec<String> {
        self.iter().map(|word| word.to_string()).collect()
    }
}

/// A directory of a test, with the variables that what runs in it is given.
#[derive(Clone)]
pub struct Folder {
    path: String,
    env: Vec<(String, String)>,
    /// The directory it is in, which is removed after its last use.
    _whole: Arc<TempDir>,
}

/// An empty directory.
pub fn folder() -> Folder {
    let whole = TempDir::new();
    Folder {
        path: whole.path().to_str().unwrap().into(),
        env: vec![],
        _whole: Arc::new(whole),
    }
}

/// A directory with these files.
pub fn project(files: &[(&str, &str)]) -> Folder {
    let dir = folder();
    dir.write_all(files);
    dir
}

impl Folder {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn join(&self, path: &str) -> String {
        format!("{}/{path}", self.path)
    }

    /// A directory in it, which is made if it is not there.
    pub fn at(&self, path: &str) -> Folder {
        self.make_dir(path);
        Folder {
            path: self.join(path),
            ..self.clone()
        }
    }

    pub fn write_all(&self, files: &[(&str, &str)]) {
        for (path, content) in files {
            self.write(path, content);
        }
    }

    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.join(path);
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        let path = self.join(path);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    pub fn has(&self, path: &str) -> bool {
        Path::new(&self.join(path)).exists()
    }

    pub fn make_dir(&self, path: &str) {
        fs::create_dir_all(self.join(path)).unwrap();
    }

    /// Removes a file, or a directory with what is in it.
    pub fn remove(&self, path: &str) {
        let path = self.join(path);
        if Path::new(&path).is_dir() {
            fs::remove_dir_all(path).unwrap();
        } else {
            fs::remove_file(path).unwrap();
        }
    }

    /// Makes a program of the shell in it.
    pub fn script(&self, path: &str, body: &str) {
        let path = self.join(path);
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        let whole = self._whole.path().to_str().unwrap();
        let name = path.strip_prefix(whole).unwrap();
        self._whole.script(name.trim_start_matches('/'), body);
    }

    /// With a directory in it first on the path of what runs in it.
    pub fn programs_in(&self, path: &str) -> Folder {
        let others = env::var("PATH").unwrap_or_default();
        self.env(&[("PATH", &format!("{}:{others}", self.join(path)))])
    }

    /// With these variables in the environment of what runs in it.
    pub fn env(&self, variables: &[(&str, &str)]) -> Folder {
        let mut with = self.clone();
        let variables = variables
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()));
        with.env.extend(variables);
        with
    }

    /// With the client of an engine first on its path.
    pub fn on(&self, engine: &FakeEngine) -> Folder {
        self.env(&engine.variables())
    }

    /// A program to run in it.
    pub fn command(&self, program: &str, args: impl Words) -> Command {
        let mut command = Command::new(program);
        let variables = self.env.iter().map(|(k, v)| (k, v));
        command
            .args(args.words())
            .current_dir(&self.path)
            .envs(variables);
        command
    }

    /// Runs lask in it, with nothing on its standard input.
    pub fn lask(&self, args: impl Words) -> Ran {
        self.lask_with(args, "")
    }

    pub fn lask_with(&self, args: impl Words, input: &str) -> Ran {
        finish(&mut self.command(LASK, args), input.as_bytes())
    }

    /// Runs a script of the shell, in which `$0` is lask.
    pub fn shell(&self, script: &str) -> Ran {
        finish(&mut self.command("sh", ["-c", script, LASK]), b"")
    }

    /// Runs lask on a terminal, as a person does who types a line once it
    /// has started. What the terminal shows is the output.
    ///
    /// script(1) gives the terminal, and takes its options in other ways on
    /// macOS than on Linux. The line is sent after a while, and the input
    /// kept open for longer: sent at once, its end can reach the terminal
    /// before the line does.
    pub fn lask_in_terminal(&self, args: impl Words, typed: &str) -> Ran {
        let mut words = vec![LASK.to_string()];
        words.extend(args.words());
        let words: Vec<String> = words.iter().map(|word| quoted(word)).collect();
        let command = words.join(" ");
        let on_terminal = if cfg!(target_os = "macos") {
            format!("script -q /dev/null {command}")
        } else {
            format!("script -qec {} /dev/null", quoted(&command))
        };
        let typed = quoted(typed);
        self.shell(&format!(
            "(sleep 1; printf '%s\\n' {typed}; sleep 2) | {on_terminal}"
        ))
    }

    /// Runs git in it, as nobody in particular, and gives the first line it
    /// writes.
    pub fn git(&self, args: impl Words) -> String {
        let mut words = vec!["-c", "user.email=t@example.com", "-c", "user.name=t"];
        let args = args.words();
        words.extend(args.iter().map(String::as_str));
        let ran = finish(&mut self.command("git", words), b"");
        assert_eq!(ran.code, 0, "git {args:?}: {}", ran.err);
        ran.out.lines().next().unwrap_or("").into()
    }
}

/// A word as the shell reads it back.
pub fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// A stand-in for the client of a container engine. What it knows and what
/// it was asked are files in a directory, which fake-engine.sh describes.
pub struct FakeEngine {
    name: String,
    state: Folder,
    path: String,
}

impl FakeEngine {
    /// One that lask finds by this name, and has to use. Upstream,
    /// `alpine:3.22.2` is `sha256:aaa`.
    pub fn new(name: &str) -> FakeEngine {
        let root = folder();
        let state = root.at("state");
        state.write("registry/alpine_3.22.2", "sha256:aaa");
        root.make_dir("bin");
        let script = include_str!("fake-engine.sh");
        let script = script.strip_prefix("#!/bin/sh\n").unwrap();
        root._whole.script(&format!("bin/{name}"), script);
        let path = env::var("PATH").unwrap_or_default();
        FakeEngine {
            name: name.into(),
            path: format!("{}:{path}", root.join("bin")),
            state,
        }
    }

    fn variables(&self) -> [(&str, &str); 3] {
        [
            ("PATH", &self.path),
            ("FAKE_DOCKER_STATE", self.state.path()),
            ("LASK_CONTAINER_ENGINE", &self.name),
        ]
    }

    /// Everything it was asked, in order.
    pub fn calls(&self) -> Vec<String> {
        lines(&self.read("calls"))
    }
}

impl Deref for FakeEngine {
    type Target = Folder;

    /// Its state.
    fn deref(&self) -> &Folder {
        &self.state
    }
}

pub fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// Those of some texts that are wanted.
pub fn picked(texts: &[String], wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let wanted = texts.iter().filter(|text| wanted(text));
    wanted.cloned().collect()
}

pub fn json(text: &str) -> Json {
    Json::parse(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// Each line as JSON.
pub fn json_lines(text: &str) -> Vec<Json> {
    text.lines().map(json).collect()
}

/// Whether one of some texts is this.
pub fn has(texts: &[String], text: &str) -> bool {
    texts.iter().any(|t| t == text)
}

/// The text of a field of an object, which is empty if it has none.
pub fn text<'a>(object: &'a Json, key: &str) -> &'a str {
    object.get(key).and_then(Json::as_str).unwrap_or("")
}

/// The names of the fields of an object, in order.
pub fn fields(object: &Json) -> Vec<&str> {
    object
        .as_object()
        .unwrap()
        .keys()
        .map(|key| &**key)
        .collect()
}

pub fn pause(milliseconds: u64) {
    thread::sleep(Duration::from_millis(milliseconds));
}

/// Waits until something holds, and fails if it does not for long. A
/// machine that runs every test at once can take its time.
pub fn wait_until(holds: impl Fn() -> bool) {
    let since = Instant::now();
    while !holds() {
        assert!(since.elapsed().as_secs() < 30, "timed out waiting");
        pause(50);
    }
}

/// A `lask` that was started, which goes on while the test does.
pub struct Started {
    child: Child,
    output: TempDir,
}

impl Folder {
    /// Starts lask, with nothing to read on its standard input.
    pub fn start(&self, args: impl Words) -> Started {
        let output = TempDir::new();
        let file = |name| fs::File::create(output.join(name)).unwrap();
        let child = (self.command(LASK, args))
            .stdin(Stdio::null())
            .stdout(file("out"))
            .stderr(file("err"))
            .spawn()
            .unwrap();
        Started { child, output }
    }
}

impl Started {
    /// What it wrote so far.
    pub fn out(&self) -> String {
        fs::read_to_string(self.output.join("out")).unwrap()
    }

    pub fn err(&self) -> String {
        fs::read_to_string(self.output.join("err")).unwrap()
    }

    pub fn signal(&self, name: &str) {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args(["-s", name, &pid]).status();
        assert!(sent.unwrap().success());
    }

    /// Waits for its end.
    pub fn end(mut self) -> Ran {
        let code = exit_code(self.child.wait().unwrap());
        Ran {
            code,
            out: self.out(),
            err: self.err(),
        }
    }

    /// Sends it signals, a second apart, and waits for its end.
    pub fn signalled(self, signals: &str) -> Ran {
        for name in signals.split(' ') {
            self.signal(name);
            pause(1000);
        }
        self.end()
    }
}
