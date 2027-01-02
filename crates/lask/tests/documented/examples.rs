//! The example projects, which are what a reader copies first: each checks,
//! and the commands that the language examples tell a reader to run are
//! commands that lask accepts.
//!
//! Each is run in a copy without its own module cache, as a fresh clone is.
//! A project with dependencies is synced first, which reaches the network.

use std::process::Command;

use lask_testing::files::{names_in, root};
use lask_testing::table::Table;

use crate::harness::*;

pub fn add(table: &mut Table) {
    let projects = projects();
    let any = !projects.is_empty();
    table.test("example: has projects", move || assert!(any));
    for project in &projects {
        let path = project.clone();
        table.test(format!("check {project}"), move || checks(&path));
    }
    let mut commands = 0;
    for project in projects {
        if !project.starts_with("example/02-language/") {
            continue;
        }
        let source = lask_testing::files::read(&format!("{project}/main.lask"));
        let pure = source.contains("needs no Docker");
        for command in documented(&source) {
            commands += 1;
            let project = project.clone();
            table.test(format!("{project}: {command}"), move || {
                runs(&project, &command, pure);
            });
        }
    }
    table.test("example: documents commands", move || {
        assert!(commands > 20)
    });
}

/// The directories two levels under `example` with a `main.lask`.
fn projects() -> Vec<String> {
    let within = |path: String| {
        let whole = root().join(&path);
        let names = if whole.is_dir() {
            names_in(&whole)
        } else {
            vec![]
        };
        names.into_iter().map(move |name| format!("{path}/{name}"))
    };
    let projects = within("example".into()).flat_map(within);
    let has_main = |path: &String| root().join(path).join("main.lask").is_file();
    projects.filter(has_main).collect()
}

/// A copy of a project, with a cache of its own and an engine that is not
/// one.
fn copied(path: &str) -> (Folder, FakeEngine) {
    let engine = FakeEngine::new("docker");
    let whole = folder();
    let dir = whole.join("project");
    let copied = Command::new("cp")
        .arg("-R")
        .args([root().join(path), dir.into()])
        .status();
    assert!(copied.unwrap().success());
    let dir = whole.at("project");
    if dir.has(".lask") {
        dir.remove(".lask");
    }
    let cache = dir.join(".cache");
    (dir.on(&engine).env(&[("LASK_CACHE_DIR", &cache)]), engine)
}

fn checks(path: &str) {
    let (dir, _engine) = copied(path);
    // Only the modules are wanted here. Whether all went well is left to
    // the check: a module that was not fetched is not resolved there.
    let synced = dir.has("lask.json").then(|| dir.lask("sync"));
    let checked = dir.lask("check");
    let valid = ran(0, "the module is valid\n", "");
    assert_eq!(checked, valid, "synced: {synced:?}");
}

/// Runs a command of an example, which binds its arguments and checks. One
/// that needs a container may still fail here, where there is none.
fn runs(path: &str, command: &str, pure: bool) {
    let (dir, _engine) = copied(path);
    if dir.has("lask.json") {
        assert_eq!(dir.lask("sync").code, 0);
    }
    let args = command.strip_prefix("lask ").unwrap();
    let r = dir.shell(&format!("exec \"$0\" {args} < /dev/null"));
    if pure {
        assert_eq!(r.code, 0, "{r:?}");
    } else {
        assert!(![1, 4].contains(&r.code), "{r:?}");
    }
}

/// The commands that comments give as `lask eval ...` or `lask run ...`,
/// without the comment that follows one. A line that goes on to other
/// commands shows a failure on purpose, and is left out.
fn documented(source: &str) -> Vec<String> {
    let mut commands: Vec<String> = Vec::new();
    for line in source.lines() {
        let Some(comment) = line.trim_start().strip_prefix("//") else {
            continue;
        };
        let comment = comment.trim_start();
        let command = match comment.split_once("@example ") {
            Some((_, command)) => command,
            None => comment,
        };
        let command = command.split('#').next().unwrap().trim_end();
        let is_lask = command.starts_with("lask eval ") || command.starts_with("lask run ");
        if is_lask && !command.contains(';') && !commands.iter().any(|c| c == command) {
            commands.push(command.into());
        }
    }
    commands
}
