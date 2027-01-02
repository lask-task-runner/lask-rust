//! Runs two builds of lask on the same input and reports where they differ.
//!
//! ```text
//! compare REFERENCE THIS WORK MODULES [FILTER]
//! ```
//!
//! WORK is a directory for what is run, and MODULES one with the
//! `lask-module-*` repositories. FILTER is a part of the name of the
//! projects to compare. `scripts/compare.sh` calls it.
//!
//! Each project is copied, and both programs are run on the copy in turn
//! with the same command lines, in the same place. The container engine is
//! a script that writes down how it is called, and the programs that tasks
//! run on the host are others; neither reaches anything outside.
//!
//! What has to be equal is the exit code, the standard output, the files of
//! the project, the calls of the engine, and the logs and errors with
//! their codes and places. The wording of errors may differ, and how often
//! it does is reported.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lask_syntax::json::Json;
use lask_testing::files::{lask_files, root, spec_blocks};

const USAGE: &str = "usage: compare REFERENCE THIS WORK MODULES [FILTER]";

/// What tasks may run on the host as it is. Any other program is one that
/// says how it was called, or is not there.
const TOOLS: &[&str] = &[
    "sh", "bash", "cat", "tr", "sed", "grep", "cksum", "cut", "touch", "mkdir", "find", "sort",
    "sleep", "printf", "echo", "env", "true", "false", "head", "tail", "wc", "ls", "dirname",
    "basename", "awk", "test", "pwd", "seq", "uniq",
];
const SAY_HOW_CALLED: &[&str] = &[
    "git",
    "gh",
    "curl",
    "make",
    "npm",
    "npx",
    "node",
    "go",
    "cargo",
    "python3",
    "aws",
    "kubectl",
    "terraform",
    "tofu",
    "cosign",
    "helm",
    "open",
    "ssh",
    "tar",
    "psql",
];

/// How long a command line may take. What serves until it is told to stop
/// is equal in that it does not end.
const PATIENCE: Duration = Duration::from_secs(30);

const NO_END: &str = "no end";

struct Project {
    name: String,
    /// What is copied: a directory, or one module with what it holds.
    source: Source,
    /// The module that is checked, by its path in it.
    module: String,
    /// Command lines to run besides.
    lines: Vec<Vec<String>>,
    /// Which part of its functions is called, of how many: a module with
    /// many is a project several times, which run at once.
    part: (usize, usize),
}

enum Source {
    Directory(PathBuf),
    Module(String),
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [reference, this, work, modules, filter @ ..] = &args[..] else {
        panic!("{USAGE}");
    };
    let filter = filter.first().map_or("", String::as_str);
    let binaries = [reference, this].map(|b| fs::canonicalize(b).expect(b));
    let work = PathBuf::from(work);
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).unwrap();
    let work = fs::canonicalize(work).unwrap();
    let bin = tools(&work);

    let mut projects = projects(Path::new(modules));
    projects.retain(|p| p.name.contains(filter));
    let found = Mutex::new(Found::default());
    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism().map_or(4, |n| n.get());
    thread::scope(|scope| {
        for worker in 0..workers {
            let (projects, found, next, bin, binaries) =
                (&projects, &found, &next, &bin, &binaries);
            let place = work.join(format!("w{worker}"));
            scope.spawn(move || {
                while let Some(project) = projects.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut runner = Runner {
                        place: &place,
                        bin,
                        binaries,
                        project,
                        found: Found::default(),
                    };
                    runner.compare();
                    let of_project = runner.found;
                    found.lock().unwrap().add(of_project);
                }
            });
        }
    });
    let found = found.into_inner().unwrap();
    println!(
        "{} modules, {} command lines: {} differ, {} differ in wording, {} vary in the reference \
         itself",
        projects.iter().filter(|p| p.part.0 == 0).count(),
        found.lines,
        found.differences.len(),
        found.wording.len(),
        found.varying.len(),
    );
    println!(
        "{} accepted by both, {} refused by both, {} functions evaluated, {} calls of the \
         engine, {} command lines without an end",
        found.accepted, found.refused, found.functions, found.calls, found.endless
    );
    let file = |name: &str, lines: &[String]| {
        let path = work.join(name);
        fs::write(&path, lines.join("\n")).unwrap();
        println!("  {}", path.display());
    };
    file("wording.txt", &found.wording);
    file("varying.txt", &found.varying);
    file("refused.txt", &found.refusals);
    for difference in &found.differences {
        println!("\n{difference}");
    }
    std::process::exit(i32::from(!found.differences.is_empty()));
}

#[derive(Default)]
struct Found {
    lines: usize,
    accepted: usize,
    refused: usize,
    functions: usize,
    calls: usize,
    endless: usize,
    differences: Vec<String>,
    wording: Vec<String>,
    varying: Vec<String>,
    /// The directories with a program that both refuse.
    refusals: Vec<String>,
}

impl Found {
    fn add(&mut self, other: Found) {
        self.lines += other.lines;
        self.accepted += other.accepted;
        self.refused += other.refused;
        self.functions += other.functions;
        self.calls += other.calls;
        self.endless += other.endless;
        self.differences.extend(other.differences);
        self.wording.extend(other.wording);
        self.varying.extend(other.varying);
        self.refusals.extend(other.refusals);
    }
}

// What is compared -----------------------------------------------------------

fn projects(modules: &Path) -> Vec<Project> {
    let mut projects = vec![];
    corpus(&mut projects);
    golden(&mut projects);
    for dir in ["example/01-projects", "example/02-language"] {
        for path in directories(&root().join(dir)) {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            whole(&format!("{dir}/{name}"), &path, &[], &mut projects);
        }
    }
    for path in directories(modules) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        whole(&name, &path, &[], &mut projects);
    }
    for block in spec_blocks() {
        projects.push(Project {
            name: format!("spec.md:{}", block.line),
            source: Source::Module(block.source),
            module: "main.lask".into(),
            lines: vec![],
            part: (0, 1),
        });
    }
    projects
}

fn directories(of: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(of).unwrap_or_else(|e| panic!("{}: {e}", of.display()));
    let mut paths: Vec<PathBuf> = entries.map(|e| e.unwrap().path()).collect();
    paths.retain(|p| p.is_dir());
    paths.sort();
    paths
}

/// A module that stands alone is a project, and so is a directory with a
/// `main.lask`, of which every module is checked.
fn corpus(projects: &mut Vec<Project>) {
    const CORPUS: &str = "tests/fixtures/corpus/";
    let files = lask_files(CORPUS.trim_end_matches('/'));
    for file in &files {
        let (dir, name) = file.rsplit_once('/').unwrap();
        if !files.contains(&format!("{dir}/main.lask")) {
            projects.push(Project {
                name: format!("corpus/{}", &file[CORPUS.len()..]),
                source: Source::Module(lask_testing::files::read(file)),
                module: "main.lask".into(),
                lines: vec![],
                part: (0, 1),
            });
        } else if name == "main.lask" {
            let name = format!("corpus/{}", &dir[CORPUS.len()..]);
            whole(&name, &root().join(dir), &[], projects);
        }
    }
}

fn golden(projects: &mut Vec<Project>) {
    for dir in directories(&root().join("tests/fixtures/golden")) {
        let args = fs::read_to_string(dir.join("args")).unwrap();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        whole(&format!("golden/{name}"), &dir, &[words(&args)], projects);
    }
}

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_string).collect()
}

/// Each module of a directory, which are compared apart.
fn whole(name: &str, dir: &Path, lines: &[Vec<String>], projects: &mut Vec<Project>) {
    let mut modules = vec![];
    modules_in(dir, "", &mut modules);
    for module in modules {
        let is_main = module == "main.lask";
        let source = fs::read_to_string(dir.join(&module)).unwrap();
        let functions = source.lines().filter(|l| {
            let name = l.split(['(', '<']).next().unwrap_or_default();
            name != *l && !name.is_empty() && !name.contains([' ', '/', '}'])
        });
        let parts = functions.count() / 12 + 1;
        for part in 0..parts {
            projects.push(Project {
                name: if is_main {
                    name.into()
                } else {
                    format!("{name}/{module}")
                },
                source: Source::Directory(dir.into()),
                module: module.clone(),
                lines: if is_main { lines.to_vec() } else { vec![] },
                part: (part, parts),
            });
        }
    }
}

fn modules_in(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap().map(Result::unwrap) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{prefix}{name}");
        if entry.path().is_dir() {
            modules_in(&entry.path(), &format!("{path}/"), out);
        } else if name.ends_with(".lask") {
            out.push(path);
        }
    }
}

// Running --------------------------------------------------------------------

/// The directories of the programs that are found: that of the tasks, and
/// one that has the tools a fetch needs as well.
fn tools(work: &Path) -> PathBuf {
    let bin = work.join("bin");
    fs::create_dir_all(&bin).unwrap();
    for tool in TOOLS {
        let of = |dir: &str| Path::new(dir).join(tool);
        let found = ["/bin", "/usr/bin"].map(of);
        if let Some(path) = found.iter().find(|p| p.exists()) {
            symlink(path, bin.join(tool)).unwrap();
        }
    }
    let scripts = root().join("scripts/compare");
    let engines = work.join("engines");
    fs::create_dir_all(&engines).unwrap();
    for engine in ["docker", "podman", "nerdctl"] {
        for dir in [&bin, &engines] {
            symlink(scripts.join("engine.sh"), dir.join(engine)).unwrap();
        }
    }
    for program in SAY_HOW_CALLED {
        symlink(scripts.join("program.sh"), bin.join(program)).unwrap();
    }
    bin
}

/// What came of a command line.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Outcome {
    exit: String,
    stdout: String,
    /// The logs and errors, without their times and what they are called
    /// at random.
    events: String,
    calls: String,
    files: BTreeMap<String, String>,
    /// The messages of errors, and lines that are no JSON.
    wording: String,
}

impl Outcome {
    fn is_as(&self, other: &Outcome) -> bool {
        let wording = String::new();
        let plain = |o: &Outcome| Outcome {
            wording: wording.clone(),
            ..o.clone()
        };
        plain(self) == plain(other)
    }

    fn difference(&self, other: &Outcome) -> String {
        let mut out = vec![];
        let mut part = |name: &str, a: &str, b: &str| {
            if a != b {
                out.push(format!("  {name}:\n{}", changed_lines(a, b)));
            }
        };
        part("exit", &self.exit, &other.exit);
        part("stdout", &self.stdout, &other.stdout);
        part("events", &self.events, &other.events);
        part("engine", &self.calls, &other.calls);
        let paths = self.files.keys().chain(other.files.keys());
        let paths: std::collections::BTreeSet<&String> = paths.collect();
        for path in paths {
            let of = |o: &Outcome| o.files.get(path).cloned().unwrap_or("(none)".into());
            part(path, &of(self), &of(other));
        }
        part("wording", &self.wording, &other.wording);
        out.join("\n")
    }
}

/// The lines of each that the other has not, or not as often.
fn changed_lines(a: &str, b: &str) -> String {
    let (left, right): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let cut = |line: &str| line.chars().take(600).collect::<String>();
    let only = |of: &[&str], other: &[&str], mark: char| -> Vec<String> {
        let count = |lines: &[&str], line: &str| lines.iter().filter(|l| **l == line).count();
        let mut once = std::collections::BTreeSet::new();
        let lines = of
            .iter()
            .filter(|l| count(of, l) > count(other, l) && once.insert(**l));
        let lines = lines.map(|l| format!("    {mark} {}", cut(l)));
        lines.take(8).collect()
    };
    let mut out = only(&left, &right, '<');
    out.extend(only(&right, &left, '>'));
    if out.is_empty() {
        out.push("    (the same lines in another order)".into());
    }
    out.join("\n")
}

struct Runner<'a> {
    place: &'a Path,
    bin: &'a Path,
    binaries: &'a [PathBuf; 2],
    project: &'a Project,
    found: Found,
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

impl Runner<'_> {
    fn compare(&mut self) {
        let _ = fs::remove_dir_all(self.place);
        fs::create_dir_all(self.place.join("cache")).unwrap();
        let project = self.project;
        let is_first = project.part.0 == 0;
        for line in project.lines.iter().filter(|_| is_first) {
            self.both(line);
        }
        if is_first && project.module == "main.lask" {
            self.locks();
        } else if self.has("lask.json") {
            // What the module imports has to be there.
            self.prepare();
            self.run(0, &strings(&["sync", "--frozen"]));
        }
        let module = &*project.module;
        // Before the options: a `--help` ends what is read.
        let named = |line: &[&str]| -> Vec<String> {
            let mut line = strings(line);
            let options = line.iter().position(|w| w.starts_with('-'));
            let at = options.unwrap_or(line.len());
            line.splice(at..at, strings(&["--module", module]));
            line
        };
        let list = named(&["run", "--output", "json", "--help"]);
        // The functions come after the help of `run` itself.
        let last = |listed: Outcome| listed.stdout.lines().last().unwrap_or_default().to_string();
        if !is_first {
            self.prepare();
            let listed = last(self.run(0, &list));
            self.functions(module, &listed);
            let _ = fs::remove_dir_all(self.place);
            return;
        }
        let checked = self.both(&named(&["check", "--output", "json"]));
        self.both(&strings(&["fmt", "--check", module]));
        if checked.exit == "0" {
            self.found.accepted += 1;
            for line in [
                &["check"][..],
                &["envs", "list", "--output", "json"],
                &["envs", "commands", "--output", "json"],
                &["envs", "access", "--output", "json"],
                &["envs", "secrets", "--output", "json"],
                &["cmd", "--output", "json", "--help"],
            ] {
                self.both(&named(line));
            }
            let listed = last(self.both(&list));
            self.functions(module, &listed);
        } else {
            self.found.refused += 1;
            if matches!(project.source, Source::Directory(_)) {
                self.found.refusals.push(project.name.clone());
            }
        }
        let _ = fs::remove_dir_all(self.place);
    }

    /// Whether the modules of the project start tasks that run at once.
    fn is_concurrent(&self) -> bool {
        match &self.project.source {
            Source::Module(source) => source.contains("async"),
            Source::Directory(_) => {
                let mut files = BTreeMap::new();
                files_in(&self.place.join("project"), "", &mut files);
                let mut modules = files.iter().filter(|(path, _)| path.ends_with(".lask"));
                modules.any(|(_, source)| source.contains("async"))
            }
        }
    }

    fn has(&self, name: &str) -> bool {
        match &self.project.source {
            Source::Directory(dir) => dir.join(name).exists(),
            Source::Module(_) => false,
        }
    }

    /// The lock file, which the two write alike, and each accepts that of
    /// the other. One of the project, which the reference wrote, is accepted
    /// as well.
    fn locks(&mut self) {
        if self.has("lask.json") {
            self.both(&strings(&["deps", "list", "--output", "json"]));
            self.both(&strings(&["deps", "graph", "--output", "json"]));
        }
        if self.has("lask.lock.json") {
            self.both(&strings(&[
                "sync",
                "--frozen",
                "--log-format",
                "json",
                "--output",
                "json",
            ]));
        }
        let line = strings(&["sync", "--log-format", "json", "--output", "json"]);
        let written = self.both(&line);
        let Some(lock) = written.files.get("lask.lock.json").cloned() else {
            return;
        };
        let frozen = strings(&["sync", "--frozen", "--log-format", "json"]);
        for binary in 0..2 {
            let place = self.prepare();
            fs::write(place.join("lask.lock.json"), &lock).unwrap();
            let outcome = self.run(binary, &frozen);
            if outcome.exit != "0" && written.exit == "0" {
                let name = ["the reference", "this"][binary];
                self.found.differences.push(format!(
                    "{}: {name} does not accept the lock file\n{}{}",
                    self.project.name, outcome.events, outcome.wording
                ));
            }
        }
    }

    /// Evaluates each function with arguments made for its parameters.
    fn functions(&mut self, module: &str, listed: &str) {
        let Ok(listed) = Json::parse(listed) else {
            return;
        };
        let (part, parts) = self.project.part;
        let functions = array(field(&listed, "functions")).iter().enumerate();
        for (_, function) in functions.filter(|(i, _)| i % parts == part) {
            let name = text(field(function, "name")).replace('.', " ");
            let name = words(&name);
            let of = |line: &[&str]| {
                let mut line = strings(line);
                line.extend(strings(&["--module", module]));
                line.extend(name.iter().cloned());
                line
            };
            let mut help = of(&["run", "--output", "json"]);
            help.push("--help".into());
            let help = self.both(&help);
            let Ok(help) = Json::parse(&help.stdout) else {
                continue;
            };
            self.found.functions += 1;
            let (mut positional, mut keywords) = (vec![], vec![]);
            for param in array(field(&help, "params")) {
                let value = argument(text(field(param, "type")));
                match text(field(param, "kind")) {
                    "keyword" => {
                        let name = text(field(param, "name"));
                        keywords.push(format!("--{name}={value}"));
                    }
                    "variadic" => positional.extend(["1".to_string(), "2".to_string()]),
                    _ => positional.push(value),
                }
            }
            let eval = of(&["eval", "--log-format", "json", "--output", "json"]);
            let with = |line: &[String], more: &[&[String]]| {
                let more = more.iter().flat_map(|m| m.iter().cloned());
                line.iter().cloned().chain(more).collect::<Vec<String>>()
            };
            self.both(&with(&eval, &[&positional]));
            if let Source::Module(_) = self.project.source {
                let in_text = of(&["eval", "--log-format", "json"]);
                self.both(&with(&in_text, &[&positional]));
            }
            if !keywords.is_empty() {
                self.both(&with(&eval, &[&positional, &keywords]));
            }
            if !positional.is_empty() {
                self.both(&eval);
                self.both(&with(&eval, &[&positional, &strings(&["more"])]));
            }
        }
    }

    /// Runs a command line with both. Returns what came of it in the
    /// reference.
    fn both(&mut self, line: &[String]) -> Outcome {
        self.found.lines += 1;
        self.prepare();
        let reference = self.run(0, line);
        self.prepare();
        let this = self.run(1, line);
        self.found.calls += reference.calls.lines().count();
        self.found.endless += usize::from(reference.exit == NO_END && this.exit == NO_END);
        let name = || format!("{}: lask {}", self.project.name, line.join(" "));
        if !reference.is_as(&this) {
            // What the reference itself does in several ways, as tasks that
            // run at once or what is made at random, this may do as well.
            let mut seen = vec![reference.clone()];
            let is_concurrent = line[0] == "sync" || self.is_concurrent();
            if !(is_concurrent && in_order(&reference).is_as(&in_order(&this))) {
                for _ in 0..6 {
                    self.prepare();
                    seen.push(self.run(0, line));
                }
            }
            let report = format!("{}\n{}", name(), reference.difference(&this));
            let mut is_seen = seen.len() == 1 || is_one_of(&seen, &this, is_concurrent);
            // Of tasks that run at once, how far one gets before another
            // fails is a matter of chance: what either does is looked for
            // among what the other does. What is always different stays so.
            for _ in 0..20 {
                if is_seen || !is_concurrent {
                    break;
                }
                self.prepare();
                seen.push(self.run(0, line));
                self.prepare();
                is_seen = is_one_of(&seen, &self.run(1, line), is_concurrent);
            }
            if is_seen {
                self.found.varying.push(report);
            } else {
                self.found.differences.push(report);
            }
        } else if reference.wording != this.wording {
            let report = format!("{}\n{}", name(), reference.difference(&this));
            self.found.wording.push(report);
        }
        reference
    }

    /// Makes the copy of the project anew. Returns where it is.
    fn prepare(&self) -> PathBuf {
        for part in ["project", "state", "home", "tmp"] {
            let _ = fs::remove_dir_all(self.place.join(part));
            fs::create_dir_all(self.place.join(part)).unwrap();
        }
        let place = self.place.join("project");
        match &self.project.source {
            Source::Module(source) => fs::write(place.join("main.lask"), source).unwrap(),
            Source::Directory(dir) => copy(dir, &place),
        }
        // The dependencies are those of the directory of the module that is
        // named, and one that others import has none of its own: it is run
        // with those of the project.
        let beside = place.join(&self.project.module);
        for file in ["lask.json", "lask.lock.json"] {
            let (from, to) = (place.join(file), beside.with_file_name(file));
            if from.exists() && !to.exists() {
                fs::copy(from, to).unwrap();
            }
        }
        place
    }

    fn run(&self, binary: usize, line: &[String]) -> Outcome {
        let of = |name: &str| self.place.join(name);
        if line[0] == "sync" {
            // Each fetches for itself, and not what the other has.
            let _ = fs::remove_dir_all(of("cache"));
        }
        // Only what fetches dependencies has the real tools.
        let fetches = ["sync", "deps"].contains(&&*line[0]);
        let path = match fetches {
            // The engine comes first, as `/usr/bin` may have a real one.
            true => format!(
                "{}:/usr/bin:/bin:{}",
                self.bin.with_file_name("engines").display(),
                self.bin.display()
            ),
            false => self.bin.display().to_string(),
        };
        let proxy = "http://127.0.0.1:9";
        let file = |name: &str| File::create(of(name)).unwrap();
        let mut command = Command::new(&self.binaries[binary]);
        command
            .args(line)
            .current_dir(of("project"))
            .env_clear()
            .env("PATH", path)
            .env("HOME", of("home"))
            .env("TMPDIR", of("tmp"))
            .env("USER", "someone")
            .env("LANG", "en_US.UTF-8")
            .env("LASK_CACHE_DIR", of("cache"))
            .env("FAKE_DOCKER_STATE", of("state"))
            .env(
                "FAKE_ENGINE",
                root().join("crates/lask/tests/cli/fake-engine.sh"),
            )
            .stdin(Stdio::null())
            .stdout(file("stdout"))
            .stderr(file("stderr"));
        if !fetches {
            for name in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
                command.env(name, proxy);
            }
        }
        let mut child = command.spawn().unwrap();
        let start = Instant::now();
        let exit = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code().map_or("signal".into(), |c| c.to_string());
            }
            if start.elapsed() > PATIENCE {
                let _ = child.kill();
                let _ = child.wait();
                break NO_END.into();
            }
            thread::sleep(Duration::from_millis(3));
        };
        let read = |name: &str| {
            let bytes = fs::read(of(name)).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            text.replace(&*self.place.to_string_lossy(), "WORK")
        };
        let (events, mut wording) = events(&read("stderr"));
        let stdout = report(&read("stdout"), &mut wording);
        let mut files = BTreeMap::new();
        files_in(&of("project"), "", &mut files);
        Outcome {
            exit,
            stdout,
            events,
            calls: steady(&read("state/calls")),
            files,
            wording,
        }
    }
}

/// An outcome with the lines that tasks write at once in one order, and
/// each once: how far those that are stopped come, when one of them fails,
/// is a matter of time.
fn in_order(outcome: &Outcome) -> Outcome {
    let sorted = |text: &str| {
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        lines.dedup();
        lines.join("\n")
    };
    Outcome {
        events: sorted(&outcome.events),
        calls: sorted(&outcome.calls),
        ..outcome.clone()
    }
}

/// Whether an outcome is as those of the reference, which may differ from
/// each other in some words: then those words may be any.
fn is_one_of(seen: &[Outcome], this: &Outcome, is_concurrent: bool) -> bool {
    let of = |o: &Outcome| match is_concurrent {
        true => in_order(o),
        false => o.clone(),
    };
    let (seen, this): (Vec<Outcome>, Outcome) = (seen.iter().map(of).collect(), of(this));
    if seen.iter().any(|o| o.is_as(&this)) {
        return true;
    }
    let fits = |part: fn(&Outcome) -> &str| {
        let words = |text: &str| -> Vec<String> {
            let words = text.split(|c: char| !c.is_alphanumeric());
            words.map(str::to_string).collect()
        };
        let seen: Vec<Vec<String>> = seen.iter().map(|o| words(part(o))).collect();
        let this = words(part(&this));
        seen.iter().all(|s| s.len() == this.len())
            && (0..this.len()).all(|i| {
                let varies = seen.iter().any(|s| s[i] != seen[0][i]);
                varies || seen[0][i] == this[i]
            })
    };
    let files = seen.iter().any(|o| o.files == this.files);
    files && fits(|o| &o.exit) && fits(|o| &o.stdout) && fits(|o| &o.events) && fits(|o| &o.calls)
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let name = entry.file_name();
        if [".git", ".lask", "node_modules"]
            .iter()
            .any(|n| name == **n)
        {
            continue;
        }
        let (path, target) = (entry.path(), to.join(&name));
        if path.is_symlink() {
            symlink(fs::read_link(&path).unwrap(), &target).unwrap();
        } else if path.is_dir() {
            copy(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

fn files_in(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.path().is_symlink() {
            out.insert(path, "(link)".into());
        } else if entry.path().is_dir() {
            files_in(&entry.path(), &format!("{path}/"), out);
        } else {
            let content = fs::read(entry.path()).unwrap_or_default();
            out.insert(path, String::from_utf8_lossy(&content).into_owned());
        }
    }
}

// Reading what was written ---------------------------------------------------

fn field<'j>(of: &'j Json, name: &str) -> &'j Json {
    let Json::Object(fields) = of else {
        return &Json::Null;
    };
    fields.get(name).unwrap_or(&Json::Null)
}

fn array(of: &Json) -> &[Json] {
    match of {
        Json::Array(items) => items,
        _ => &[],
    }
}

fn text(of: &Json) -> &str {
    match of {
        Json::String(text) => text,
        _ => "",
    }
}

/// An argument for a parameter of a type. It need not fit: what does not
/// is refused by both.
fn argument(ty: &str) -> String {
    let first = ty.split(" | ").next().unwrap_or(ty);
    let literal = first.strip_prefix('"').and_then(|t| t.split('"').next());
    match literal {
        Some(literal) => literal.into(),
        None if first.starts_with("Number") => "1".into(),
        None if first.starts_with("Bool") => "true".into(),
        None if first.starts_with("Array<String") => r#"["a","b"]"#.into(),
        None if first.starts_with("Array<Number") => "[1,2]".into(),
        None if first.starts_with("Array") => "[]".into(),
        None if first.starts_with("Map<String, String") => r#"{"k":"v"}"#.into(),
        None if first.starts_with("Map") || first.starts_with("Record") => "{}".into(),
        _ => "x".into(),
    }
}

/// The standard error as JSON Lines: what has to be equal, and what is
/// wording.
fn events(stderr: &str) -> (String, String) {
    let (mut events, mut wording) = (String::new(), String::new());
    // The two streams of a command are two pipes: which of two lines that
    // it writes at once is read first is a matter of chance, so between
    // other events, those of the one come before those of the other.
    let mut on_stderr = String::new();
    for line in stderr.lines() {
        let Ok(mut event @ Json::Object(_)) = Json::parse(line) else {
            wording += &format!("{line}\n");
            continue;
        };
        plain(&mut event, &mut wording);
        let line = format!("{}\n", steady(&event.to_string()));
        match text(field(&event, "stream")) {
            "1" => events += &line,
            "2" => on_stderr += &line,
            _ => {
                events += &std::mem::take(&mut on_stderr);
                events += &line;
            }
        }
    }
    (events + &on_stderr, wording)
}

/// The report of a command, without how long it took. The messages of the
/// errors in it are added to the wording.
fn report(stdout: &str, wording: &mut String) -> String {
    match Json::parse(stdout) {
        Ok(mut json) => {
            plain(&mut json, wording);
            steady(&json.to_string())
        }
        Err(_) => steady(stdout),
    }
}

/// Takes out of a document what may differ.
fn plain(json: &mut Json, wording: &mut String) {
    match json {
        Json::Object(fields) => {
            let is_error = fields.contains_key("stage") && fields.contains_key("code");
            fields.retain(|key, value| {
                let is_wording = is_error && ["message", "notes", "suggestions"].contains(&&**key);
                if is_wording {
                    wording.push_str(&format!("{key}: {value}\n"));
                }
                let varies = [
                    "timestamp",
                    "traceId",
                    "spanId",
                    "parentSpanId",
                    "durationMs",
                    "seconds",
                ];
                !is_wording && !varies.contains(&&**key)
            });
            fields.values_mut().for_each(|value| plain(value, wording));
        }
        Json::Array(items) => items.iter_mut().for_each(|item| plain(item, wording)),
        // Why a text is no JSON, each library says in its own words, which
        // a program can have as a value. An error is also written as JSON
        // in a string.
        Json::String(text) => {
            const INVALID: &str = "invalid JSON: ";
            if let Ok(mut inner @ Json::Object(_)) = Json::parse(text) {
                plain(&mut inner, wording);
                *text = inner.to_string().into();
            } else if let Some(at) = text.find(INVALID) {
                let (before, why) = text.split_at(at + INVALID.len());
                wording.push_str(&format!("{why}\n"));
                *text = before.into();
            } else if let Some(known) = with_known_reason(text) {
                wording.push_str(&format!("{text}\n"));
                *text = known.into();
            }
        }
        _ => {}
    }
}

/// An error of the operating system in the words that both have for it.
/// Haskell says `<why>: <path>: <function>: <kind> (<reason>)`, and Rust
/// `<why>: <reason> (os error 2)`.
fn with_known_reason(text: &str) -> Option<String> {
    if let Some((before, _)) = text.split_once(" (os error ") {
        return Some(before.into());
    }
    let parts: Vec<&str> = text.split(": ").collect();
    let is_function = |part: &str| part.ends_with("File") && !part.contains([' ', '/']);
    let [why @ .., _path, function, kind] = &parts[..] else {
        return None;
    };
    let reason = kind.strip_suffix(')')?.split_once(" (")?.1;
    is_function(function).then(|| [why, &[reason]].concat().join(": "))
}

/// A text with what is called at random, or after the process, replaced.
fn steady(text: &str) -> String {
    const OWNER: &str = "io.lask.owner=";
    // The machine and the process, up to the next space.
    let mut parts = text.split(OWNER);
    let mut named = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let end = part.find([' ', '\n']).unwrap_or(part.len());
        named += &format!("{OWNER}ID{}", &part[end..]);
    }
    let is_digit = |c: char| c.is_ascii_hexdigit();
    let mut out = String::new();
    let mut rest = &named[..];
    while let Some(at) = rest.find(is_digit) {
        let (before, from) = rest.split_at(at);
        let end = from.find(|c| !is_digit(c)).unwrap_or(from.len());
        let (word, after) = from.split_at(end);
        let is_random = [16, 32].contains(&word.len()) && word.contains(|c: char| c.is_numeric());
        out.push_str(before);
        out.push_str(if is_random { "ID" } else { word });
        rest = after;
    }
    out + rest
}
