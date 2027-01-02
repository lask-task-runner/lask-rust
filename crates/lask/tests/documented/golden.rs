//! Whole outputs of lask, for what a reader takes in whole: help, the
//! tables of `envs`, the text of a diagnostic. A test that cares about one
//! part of an output is better off in `cli`.
//!
//! A directory of `tests/fixtures/golden` is a project and one command
//! line: `args` has the arguments, a line each, and `expected` the exit
//! code and the two outputs. The directory that the project is run in is
//! `<dir>` there.

use lask_testing::files::{names_in, read, root};
use lask_testing::table::Table;

use crate::harness::*;

const GOLDEN: &str = "tests/fixtures/golden";

pub fn add(table: &mut Table) {
    let cases = names_in(&root().join(GOLDEN));
    let any = !cases.is_empty();
    table.test("golden: holds cases", move || assert!(any));
    for name in cases {
        table.test(format!("golden: {name}"), move || check(&name));
    }
}

fn check(name: &str) {
    let case = format!("{GOLDEN}/{name}");
    let engine = FakeEngine::new("docker");
    let dir = folder().on(&engine);
    for file in names_in(&root().join(&case)) {
        if file.ends_with(".lask") {
            dir.write(&file, read(&format!("{case}/{file}")));
        }
    }
    let args = read(&format!("{case}/args"));
    let args: Vec<&str> = args.lines().filter(|arg| !arg.is_empty()).collect();
    let Ran { code, out, err } = dir.lask(args);
    let real = std::fs::canonicalize(dir.path()).unwrap();
    let hide = |text: String| {
        let text = text.replace(real.to_str().unwrap(), "<dir>");
        text.replace(dir.path(), "<dir>")
    };
    let (out, err) = (hide(out), hide(err));
    let actual = format!("exit: {code}\n--- stdout\n{out}\n--- stderr\n{err}\n");
    let expected = read(&format!("{case}/expected"));
    assert!(
        actual == expected,
        "\nexpected:\n{expected}\nactual:\n{actual}"
    );
}
