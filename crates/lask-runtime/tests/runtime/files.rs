//! The functions on files (spec 15.11), on the host.

use lask_eval::host::FileOp;
use lask_eval::task::Evaluated;
use lask_eval::value::{EnvValue, Value};
use lask_syntax::code::ErrorCode;
use lask_testing::files::TempDir;

use crate::fake::{Machine, code, strings};

struct Project {
    dir: TempDir,
    machine: Machine,
}

impl Project {
    fn new() -> Project {
        let dir = TempDir::new();
        let machine = Machine::local(&dir.join(""), vec![]);
        Project { dir, machine }
    }

    fn run(&self, op: FileOp) -> Evaluated {
        self.machine.file(&EnvValue::local(), op)
    }

    #[track_caller]
    fn done(&self, op: FileOp) {
        // Void is equal to nothing, not even to itself.
        assert!(matches!(self.run(op), Ok(Value::Void)));
    }

    #[track_caller]
    fn refused(&self, op: FileOp) {
        assert_eq!(code(self.run(op)), ErrorCode::IoFs);
    }
}

#[test]
fn a_file_is_written_and_read_back() {
    let p = Project::new();
    p.done(FileOp::Write("note.txt", "hello\n"));
    assert_eq!(p.run(FileOp::Read("note.txt")).unwrap(), "hello\n".into());
}

#[test]
fn a_relative_path_is_in_the_base_directory() {
    let p = Project::new();
    p.done(FileOp::Write("note.txt", "x"));
    assert!(p.dir.path().join("note.txt").exists());
}

#[test]
fn a_file_that_is_missing_cannot_be_read() {
    Project::new().refused(FileOp::Read("absent.txt"));
}

#[test]
fn whether_a_file_exists_is_no_failure() {
    let p = Project::new();
    let exists = |path| p.run(FileOp::Exists(path)).unwrap();
    assert_eq!(exists("absent.txt"), false.into());
    p.done(FileOp::Write("there.txt", "x"));
    assert_eq!(exists("there.txt"), true.into());
}

#[test]
fn make_dir_makes_the_directories_that_write_file_needs() {
    let p = Project::new();
    p.refused(FileOp::Write("sub/deep/note.txt", "x"));
    p.done(FileOp::MakeDir("sub/deep"));
    p.done(FileOp::Write("sub/deep/note.txt", "x"));
}

#[test]
fn to_remove_what_is_absent_succeeds() {
    let p = Project::new();
    p.done(FileOp::Write("gone.txt", "x"));
    p.done(FileOp::Remove("gone.txt"));
    p.done(FileOp::Remove("gone.txt"));
    assert_eq!(p.run(FileOp::Exists("gone.txt")).unwrap(), false.into());
}

#[test]
fn a_directory_is_not_removed() {
    let p = Project::new();
    p.done(FileOp::MakeDir("adir"));
    p.refused(FileOp::Remove("adir"));
}

#[test]
fn a_directory_is_listed_in_order() {
    let p = Project::new();
    p.done(FileOp::MakeDir("d"));
    for name in ["d/c.txt", "d/a.txt", "d/b.txt"] {
        p.done(FileOp::Write(name, "x"));
    }
    assert_eq!(
        p.run(FileOp::ListDir("d")).unwrap(),
        strings(["a.txt", "b.txt", "c.txt"])
    );
}

#[test]
fn a_file_cannot_be_listed() {
    let p = Project::new();
    p.done(FileOp::Write("afile", "x"));
    p.refused(FileOp::ListDir("afile"));
}

#[test]
fn a_pattern_goes_through_directories_but_not_hidden_ones() {
    let p = Project::new();
    for name in [
        "src/main.lask",
        "src/lib/util.lask",
        "src/notes.md",
        ".git/config.lask",
    ] {
        p.dir.write(name, "x");
    }
    let found = strings(["src/lib/util.lask", "src/main.lask"]);
    assert_eq!(p.run(FileOp::Glob("src/**/*.lask")).unwrap(), found);
    assert_eq!(p.run(FileOp::Glob("**/*.lask")).unwrap(), found);
}

#[test]
fn a_pattern_that_matches_nothing_gives_an_empty_array() {
    let p = Project::new();
    for pattern in ["nowhere/*.lask", "*.absent"] {
        assert_eq!(p.run(FileOp::Glob(pattern)).unwrap(), strings([]));
    }
}
