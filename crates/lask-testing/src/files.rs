//! The files of this repository that tests read.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, process};

/// The root of this repository.
pub fn root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).unwrap().to_path_buf()
}

/// Reads a file by its path from the root of this repository.
pub fn read(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The `.lask` files under a directory, by their paths from the root of
/// this repository, in order. Directories whose name starts with a dot
/// are left out.
pub fn lask_files(dir: &str) -> Vec<String> {
    let mut found = Vec::new();
    collect(&root(), dir, &mut found);
    found
}

fn collect(root: &Path, dir: &str, found: &mut Vec<String>) {
    for name in names_in(&root.join(dir)) {
        let path = format!("{dir}/{name}");
        if root.join(&path).is_dir() {
            if !name.starts_with('.') {
                collect(root, &path, found);
            }
        } else if name.ends_with(".lask") {
            found.push(path);
        }
    }
}

/// The names in a directory, in order.
pub fn names_in(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A `lask` code block of `doc/spec.md`.
#[derive(Clone, Debug)]
pub struct SpecBlock {
    /// Marked `lask fragment`: it relies on context it does not show.
    pub fragment: bool,
    /// The line of its fence.
    pub line: usize,
    /// The heading above it, as written.
    pub section: String,
    pub source: String,
}

/// The `lask` code blocks of the specification.
pub fn spec_blocks() -> Vec<SpecBlock> {
    let text = read("doc/spec.md");
    let mut lines = text.lines().enumerate();
    let mut section = String::new();
    let mut blocks = Vec::new();
    while let Some((i, line)) = lines.next() {
        if line.starts_with('#') {
            section = line.to_string();
        }
        let fence = line.trim();
        if !fence.starts_with("```") {
            continue;
        }
        // Every block is taken whole, so that a `#` comment of a shell
        // example is not taken for a heading.
        let body = lines.by_ref().map(|(_, l)| l);
        let body: Vec<&str> = body.take_while(|l| l.trim() != "```").collect();
        if fence == "```lask" || fence == "```lask fragment" {
            blocks.push(SpecBlock {
                fragment: fence != "```lask",
                line: i + 1,
                section: section.clone(),
                source: dedent(&body),
            });
        }
    }
    blocks
}

/// A block inside a list item is indented with it.
fn dedent(lines: &[&str]) -> String {
    let indent = |l: &&str| l.len() - l.trim_start_matches(' ').len();
    let written = lines.iter().filter(|l| !l.trim().is_empty());
    let indent = written.map(indent).min().unwrap_or(0);
    let mut out = String::new();
    for line in lines {
        out.push_str(line.get(indent..).unwrap_or(""));
        out.push('\n');
    }
    out
}

/// An empty directory for one test, removed with what is in it when the
/// test is over.
#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    #[allow(clippy::new_without_default)]
    pub fn new() -> TempDir {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lask-test-{}-{n}", process::id());
        // Without a link in it, as the paths that programs report are.
        let parent = std::env::temp_dir().canonicalize().unwrap();
        let path = parent.join(name);
        fs::create_dir(&path).unwrap();
        TempDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The path of something in it.
    pub fn join(&self, path: &str) -> String {
        self.0.join(path).to_str().unwrap().to_string()
    }

    /// Writes a file, and makes the directories it is in.
    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) -> String {
        let at = self.0.join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, content).unwrap();
        self.join(path)
    }

    /// Writes a script of the shell, which can be run.
    ///
    /// Another process writes it: a file that is open for writing cannot
    /// be run, and a process that another test starts just now would hold
    /// on to it.
    pub fn script(&self, name: &str, body: &str) -> String {
        let program = self.join(name);
        let mut write = process::Command::new("/bin/sh")
            .args(["-c", r#"cat > "$0" && chmod +x "$0""#, &program])
            .stdin(process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = write.stdin.take().unwrap();
        write!(stdin, "#!/bin/sh\n{body}").unwrap();
        drop(stdin);
        assert!(write.wait().unwrap().success());
        program
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // What a test made unreadable stays behind.
        let _ = fs::remove_dir_all(&self.0);
    }
}
