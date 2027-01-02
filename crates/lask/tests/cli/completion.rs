//! Shell completion through the binary (spec 11.7).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

/// The options that a command takes, of those the completion offers after
/// it.
fn offered(path: &str) -> Vec<String> {
    let mut words = vec!["__complete", "--"];
    words.extend(path.split(' '));
    words.push("--");
    let offered = folder().lask(words).out;
    let options = offered.lines().filter(|line| line.starts_with("--"));
    let mut options: Vec<String> = options
        .map(|line| {
            line.split('\t')
                .next()
                .unwrap()
                .trim_end_matches('=')
                .into()
        })
        .collect();
    options.sort();
    options
}

const SRC: &str = r#"// Build it.
build(target: String, --out_dir: String = "dist") = $ echo #{target}
// @hidden
scratch() = $ echo x
"#;

#[test]
fn completes_the_modules_functions_and_only_the_callable_ones() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask(["__complete", "--", "run", ""]);
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "build\tBuild it.\n:4\n");
}

#[test]
fn hands_the_functions_own_parameters_over_after_the_function_name() {
    let dir = project(&[("main.lask", SRC)]);
    let r = dir.lask("__complete -- run build --");
    assert_contains!(r.out, "--out-dir");
    assert_lacks!(r.out, "--module");
}

#[test]
fn always_exits_0_and_stays_silent_whatever_the_module_is_in() {
    let projects: [&[(&str, &str)]; 3] = [
        &[("main.lask", SRC)],
        &[("main.lask", "build( = oops\n")],
        &[("other.lask", "x() = 1\n")],
    ];
    let requests = [
        vec!["__complete", "--", "run", ""],
        vec!["__complete", "--", "check", "--module", ""],
        vec!["__complete", "--"],
        vec!["__complete"],
        vec!["__complete", "--", "no-such-command", "--", "-"],
    ];
    for files in projects {
        let dir = project(files);
        for request in &requests {
            let r = dir.lask(request.clone());
            assert_eq!((r.code, &*r.err), (0, ""), "{request:?}");
        }
    }
}

#[test]
fn prints_a_script_for_each_shell() {
    for shell in ["bash", "zsh", "fish"] {
        let r = folder().lask(["completion", shell]);
        assert_eq!(r.code, 0, "{shell}");
        assert_contains!(r.out, "__complete");
    }
}

#[test]
fn rejects_a_shell_it_has_no_script_for() {
    let dir = project(&[]);
    let r = dir.lask("completion tcsh");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "E-CLI-USAGE");
}

#[test]
fn offers_the_same_options_the_parser_accepts() {
    for path in [
        "lsp serve",
        "check",
        "fmt",
        "run",
        "eval",
        "repl",
        "envs list",
        "sync",
        "version",
        "completion",
        "deps list",
        "deps graph",
        "deps add",
        "deps rm",
        "cmd",
    ] {
        let mut offered = offered(path);
        if path == "deps add" {
            // Only a repository has revisions.
            assert!(!offered.contains(&"--rev".into()));
            offered.extend(self::offered("deps add --git url"));
            offered.sort();
            offered.dedup();
        }
        // What the usage of the command says that it takes.
        let help = project(&[("main.lask", SRC)])
            .lask(&*format!("{path} --help"))
            .out;
        let words = help.split(|c: char| !(c.is_alphanumeric() || c == '-'));
        let mut taken: Vec<&str> = words
            .filter(|word| word.starts_with("--") && word.len() > 2)
            .collect();
        taken.sort();
        taken.dedup();
        assert_eq!(offered, taken, "{path}");
    }
}
