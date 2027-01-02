//! What is proposed for the words typed (spec 11.7, 11.14), in a project
//! that is only in memory.

use lask::complete::{Answer, Candidate, HINT, NO_FILES, NO_SPACE, Project, complete};

struct InMemory {
    entry: &'static str,
    files: Vec<(&'static str, &'static str)>,
}

impl Project for InMemory {
    fn entry(&self) -> String {
        self.entry.into()
    }

    fn read(&self, path: &str) -> Option<String> {
        let found = self.files.iter().find(|(name, _)| *name == path);
        found.map(|(_, source)| source.to_string())
    }

    fn list(&self, dir: &str) -> Vec<(String, bool)> {
        let prefix = match dir {
            "." => String::new(),
            dir => format!("{dir}/"),
        };
        let mut entries = vec![];
        for (path, _) in &self.files {
            let Some(path) = path.strip_prefix(&prefix) else {
                continue;
            };
            let entry = match path.split_once('/') {
                Some((name, _)) => (name.to_string(), true),
                None => (path.to_string(), false),
            };
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        entries
    }
}

const MAIN: &str = r##"envs: Map<String, Environment> = { "local": #local, "docker": #alpine:3.20 }

// Build the project and publish the artifact.
//
// @param target   Build target name.
// @param out_dir  Directory the artifact is written to.
// @param publish  Whether to upload the artifact.
// @complete env @keys envs
// @complete out_dir @dir
build(target: String, --out_dir: String = "dist", --publish: Bool = false, --env: String = "local") =
  $ make #{target}

// Show the version.
show_version() = $ echo 1

// @hidden
scratch() = $ echo scratch

internal helper() = $ echo helper

// Needs an environment value, which no decoding mode can build.
on_env(e: Environment) = $[e] echo hi

// Keeps its own environment.
packaged(--env2: Environment = #local) = $[env2] echo hi

// A secret default must never be read, let alone shown.
login(--password!!: String = "hunter2") = $ echo #{password}

command { "go", "docker-compose" } on #golang:1.25
command { "mv" } on #local
import command { "npm" } from "./tools.lask"
"##;

fn files(files: &[(&'static str, &'static str)]) -> InMemory {
    InMemory {
        entry: "main.lask",
        files: files.to_vec(),
    }
}

fn answer(words: &[&str]) -> Answer {
    let project = files(&[
        ("main.lask", MAIN),
        ("ci.lask", "// Run CI.\nci_only() = $ echo ci\n"),
        (
            "lask.json",
            r#"{"dependencies":{"terraform":{"git":"https://example.com/t","rev":"v1","hash":"sha256-00"}}}"#,
        ),
        ("sub/nested.lask", "nested() = $ echo n\n"),
        ("notes.txt", "not a module"),
    ]);
    complete(&project, words)
}

fn values(answer: Answer) -> Vec<String> {
    answer.candidates.into_iter().map(|c| c.value).collect()
}

fn offered(words: &[&str]) -> Vec<String> {
    values(answer(words))
}

fn described(words: &[&str]) -> Vec<(String, String)> {
    let candidates = answer(words).candidates.into_iter();
    candidates
        .map(|c| (c.value, c.about.unwrap_or_default()))
        .collect()
}

#[track_caller]
fn has(offered: &[String], words: &[&str]) {
    for word in words {
        assert!(offered.iter().any(|o| o == word), "{word} in {offered:?}");
    }
}

#[track_caller]
fn has_not(offered: &[String], words: &[&str]) {
    for word in words {
        assert!(!offered.iter().any(|o| o == word), "{word} in {offered:?}");
    }
}

#[track_caller]
fn is(described: &[(String, String)], expected: &[(&str, &str)]) {
    let described: Vec<(&str, &str)> = described.iter().map(|(v, a)| (&**v, &**a)).collect();
    assert_eq!(described, expected);
}

mod options {
    use super::*;

    #[test]
    fn the_commands_are_offered() {
        let commands = ["run", "eval", "check", "envs", "sync", "deps", "completion"];
        has(&offered(&[""]), &commands);
    }

    #[test]
    fn the_options_of_a_command_are_offered_after_a_dash() {
        let options = ["--module", "--output", "--log-format", "--no-color"];
        has(&offered(&["check", "--"]), &options);
    }

    #[test]
    fn the_values_of_an_option_that_has_a_few_are_offered() {
        let output = offered(&["check", "--output", ""]);
        assert_eq!(output, ["text", "json", "pretty-json"]);
        assert_eq!(offered(&["check", "--log-format", ""]), ["text", "json"]);
        assert_eq!(offered(&["run", "--arg-decode", "j"]), ["json"]);
    }

    #[test]
    fn an_option_that_was_given_is_not_offered_again() {
        let options = offered(&["check", "--no-color", "--"]);
        has_not(&options, &["--no-color"]);
        has(&options, &["--module"]);
    }

    #[test]
    fn the_sources_of_deps_add_exclude_each_other() {
        let options = offered(&["deps", "add", "thing", "--git", "u", "--"]);
        has(&options, &["--rev"]);
        has_not(&options, &["--url"]);
    }

    #[test]
    fn rev_is_offered_only_with_git() {
        has_not(&offered(&["deps", "add", "thing", "--"]), &["--rev"]);
    }

    #[test]
    fn the_shells_are_offered() {
        assert_eq!(offered(&["completion", ""]), ["bash", "zsh", "fish"]);
    }

    #[test]
    fn the_dependencies_of_the_project_file_are_offered() {
        assert_eq!(offered(&["deps", "graph", ""]), ["terraform"]);
        assert_eq!(offered(&["deps", "rm", ""]), ["terraform"]);
    }
}

mod paths {
    use super::*;

    #[test]
    fn a_module_is_a_lask_file_or_in_a_directory() {
        let paths = offered(&["check", "--module", ""]);
        has(&paths, &["main.lask", "ci.lask", "sub/"]);
        has_not(&paths, &["notes.txt"]);
    }

    #[test]
    fn what_is_in_a_directory_is_offered() {
        let paths = offered(&["check", "--module", "sub/"]);
        assert_eq!(paths, ["sub/nested.lask"]);
    }

    #[test]
    fn no_space_goes_after_a_directory() {
        let answer = answer(&["check", "--module", "s"]);
        assert_eq!(answer.directive & NO_SPACE, NO_SPACE);
        assert_eq!(values(answer), ["sub/"]);
    }
}

mod functions {
    use super::*;

    #[test]
    fn the_commands_that_take_a_function_offer_them() {
        assert_eq!(offered(&["envs", "list", "b"]), ["build"]);
        assert_eq!(offered(&["sync", "--frozen", "b"]), ["build"]);
    }

    #[test]
    fn the_functions_that_can_be_called_are_offered_with_their_summaries() {
        let expected = [
            ("build", "Build the project and publish the artifact."),
            ("show-version", "Show the version."),
            ("packaged", "Keeps its own environment."),
            (
                "login",
                "A secret default must never be read, let alone shown.",
            ),
        ];
        is(&described(&["run", ""]), &expected);
    }

    #[test]
    fn what_cannot_be_called_or_is_hidden_is_not_offered() {
        let functions = offered(&["run", ""]);
        // A value, `@hidden` (spec 3.1), `internal` (spec 5), and one
        // whose positional parameter is an environment (11.2).
        let others = ["envs", "scratch", "helper", "on_env", "on-env"];
        has_not(&functions, &others);
    }

    #[test]
    fn the_functions_are_those_of_the_module_that_is_named() {
        assert_eq!(offered(&["run", "--module", "ci.lask", ""]), ["ci-only"]);
    }

    /// A shell drops a candidate that does not begin with what is typed.
    #[test]
    fn a_name_is_in_kebab_case_unless_an_underscore_is_typed() {
        assert_eq!(offered(&["run", "show-"]), ["show-version"]);
        assert_eq!(offered(&["run", "show"]), ["show-version"]);
        assert_eq!(offered(&["run", "show_"]), ["show_version"]);
        has(&offered(&["eval", ""]), &["show-version"]);
    }
}

/// What follows the name of the function is given to it (spec 11.2).
mod boundary {
    use super::*;

    #[test]
    fn the_options_are_the_parameters_of_the_function() {
        let options = offered(&["run", "build", "--"]);
        has(&options, &["--out-dir", "--publish", "--env"]);
        has_not(&options, &["--module", "--output", "--arg-decode"]);
    }

    #[test]
    fn help_is_offered_and_its_short_form_is_not() {
        let options = offered(&["run", "build", "--"]);
        has(&options, &["--help"]);
        has_not(&options, &["-h"]);
        has_not(&offered(&["run", "build", "-"]), &["-h"]);
    }

    #[test]
    fn a_keyword_parameter_is_not_offered_twice() {
        let options = offered(&["run", "build", "--out_dir", "dist", "--"]);
        has_not(&options, &["--out-dir", "--out_dir"]);
        has(&options, &["--publish"]);
    }

    #[test]
    fn a_parameter_that_is_an_environment_is_not_offered() {
        assert_eq!(offered(&["run", "packaged", "--"]), ["--help"]);
    }

    #[test]
    fn nothing_is_offered_after_two_dashes() {
        let answer = answer(&["run", "build", "--", "--"]);
        assert_eq!(answer.candidates, []);
        assert_eq!(answer.directive & NO_FILES, 0);
    }

    #[test]
    fn a_parameter_is_offered_in_kebab_case() {
        assert_eq!(offered(&["run", "build", "--out-d"]), ["--out-dir"]);
    }
}

/// The commands that `lask cmd` takes (spec 11.8).
mod commands {
    use super::*;

    #[test]
    fn the_declared_commands_are_offered_with_their_environments() {
        let expected = [
            ("go", "#golang:1.25"),
            ("docker-compose", "#golang:1.25"),
            ("mv", "#local"),
            ("npm", "from \"./tools.lask\""),
        ];
        is(&described(&["cmd", ""]), &expected);
    }

    #[test]
    fn a_dash_in_a_command_is_no_underscore() {
        assert_eq!(offered(&["cmd", "docker-"]), ["docker-compose"]);
        assert_eq!(offered(&["cmd", "docker_"]), [""; 0]);
    }

    #[test]
    fn the_options_of_cmd_come_before_the_command() {
        has(&offered(&["cmd", "--"]), &["--help", "--module"]);
    }

    /// Every word there is given to the program as it is.
    #[test]
    fn nothing_is_offered_after_the_command() {
        assert_eq!(answer(&["cmd", "go", ""]).candidates, []);
        let after_option = answer(&["cmd", "go", "test", "--"]);
        assert_eq!(after_option.candidates, []);
        assert_eq!(after_option.directive & NO_FILES, 0);
    }
}

mod arguments {
    use super::*;

    const TARGET: (&str, &str) = (HINT, "target : String - Build target name.");

    #[test]
    fn a_bool_is_true_or_false() {
        let values = offered(&["run", "build", "--publish", ""]);
        assert_eq!(values, ["true", "false"]);
    }

    #[test]
    fn the_keys_of_a_map_are_offered() {
        let values = offered(&["run", "build", "--env", ""]);
        assert_eq!(values, ["local", "docker"]);
    }

    #[test]
    fn a_directory_is_offered_where_one_is_asked_for() {
        assert_eq!(offered(&["run", "build", "--out_dir", ""]), ["sub/"]);
    }

    #[test]
    fn a_value_after_an_equals_sign_is_offered_with_its_option() {
        assert_eq!(offered(&["run", "build", "--env=d"]), ["--env=docker"]);
    }

    #[test]
    fn the_default_of_a_secret_is_not_shown() {
        let options = described(&["run", "login", "--"]);
        assert!(options.iter().any(|(name, _)| name == "--password"));
        assert!(!options.iter().any(|(_, about)| about.contains("hunter2")));
    }

    #[test]
    fn the_positional_argument_that_is_typed_is_named() {
        is(&described(&["run", "build", ""]), &[TARGET]);
    }

    #[test]
    fn a_word_after_a_flag_is_positional_unless_it_is_true_or_false() {
        let after_value = described(&["run", "build", "--publish", "true", ""]);
        is(&after_value, &[TARGET]);
        is(
            &described(&["run", "build", "--publish", "release", ""]),
            &[],
        );
    }
}

/// Functions that the entry module re-exports (spec 5).
mod reexports {
    use super::*;

    const OPS: (&str, &str) = (
        "lib/ops.lask",
        "// Deploy it.\ndeploy(--stage: String = \"dev\") = $ echo d\nrollout(target: String) = $ echo r\ninternal hidden() = $ echo s\n",
    );

    fn offered(words: &[&str]) -> Vec<String> {
        let main =
            "export { deploy, rollout as ship } from \"./lib/ops.lask\"\nlocal() = $ echo hi\n";
        values(complete(&files(&[("main.lask", main), OPS]), words))
    }

    #[test]
    fn a_function_is_offered_by_the_name_it_is_published_under() {
        let functions = offered(&["run", ""]);
        has(&functions, &["deploy", "ship", "local"]);
        has_not(&functions, &["rollout", "hidden"]);
    }

    #[test]
    fn the_parameters_of_a_function_are_offered() {
        has(&offered(&["run", "deploy", "--"]), &["--stage"]);
    }

    #[test]
    fn a_function_is_offered_from_a_module_that_does_not_parse() {
        let main = "export { deploy } from \"./lib/ops.lask\"\nf() = do {\n";
        let project = files(&[("main.lask", main), OPS]);
        has(&values(complete(&project, &["run", ""])), &["deploy"]);
    }
}

/// The entry module of the directories above (spec 11.1).
mod entry {
    use super::*;

    fn offered(words: &[&str]) -> Vec<String> {
        let project = InMemory {
            entry: "../main.lask",
            files: vec![
                ("../main.lask", "// Build it.\nbuild() = 1\n"),
                ("other.lask", "other() = 2\n"),
            ],
        };
        values(complete(&project, words))
    }

    #[test]
    fn its_functions_are_offered() {
        assert_eq!(offered(&["run", ""]), ["build"]);
    }

    #[test]
    fn a_module_that_is_named_is_read_instead() {
        assert_eq!(offered(&["run", "--module", "other.lask", ""]), ["other"]);
    }
}

mod degradation {
    use super::*;

    #[test]
    fn functions_are_found_in_a_module_that_does_not_parse() {
        let main = "deploy(--version: String = \"1\", --dry_run: Bool = false) = do {\n  $ echo #{version\n}\n\nteardown() = $ echo bye\n";
        let project = files(&[("main.lask", main)]);
        let functions = values(complete(&project, &["run", ""]));
        assert_eq!(functions, ["deploy", "teardown"]);
        let options = values(complete(&project, &["run", "deploy", "--"]));
        has(&options, &["--version", "--dry-run"]);
    }

    #[test]
    fn commands_are_found_in_a_module_that_does_not_parse() {
        let main = "command { \"go\", \"gofmt\" } on #golang:1.25\nimport command { \"npm\" } from \"tools\"\nf() = do {\n";
        let answer = complete(&files(&[("main.lask", main)]), &["cmd", ""]);
        let command = |value: &str, about: &str| Candidate {
            value: value.into(),
            about: Some(about.into()),
        };
        let expected = [
            command("go", "#golang:1.25"),
            command("gofmt", "#golang:1.25"),
            command("npm", "from \"tools\""),
        ];
        assert_eq!(answer.candidates, expected);
    }

    #[test]
    fn the_options_of_lask_are_offered_without_a_module() {
        assert_eq!(complete(&files(&[]), &["run", ""]).candidates, []);
        let options = values(complete(&files(&[]), &["check", "--"]));
        has(&options, &["--module"]);
    }
}

mod answer {
    use super::*;

    fn shown(candidates: &[(&str, Option<&str>)], directive: u8) -> String {
        let candidate = |(value, about): &(&str, Option<&str>)| Candidate {
            value: value.to_string(),
            about: about.map(str::to_string),
        };
        let candidates = candidates.iter().map(candidate).collect();
        let answer = Answer {
            candidates,
            directive,
        };
        answer.to_string()
    }

    #[test]
    fn has_a_line_for_each_candidate_and_one_for_the_directive() {
        let answer = shown(&[("a", Some("first")), ("b", None)], 6);
        assert_eq!(answer, "a\tfirst\nb\n:6\n");
    }

    #[test]
    fn leaves_out_what_would_end_a_line() {
        let answer = shown(&[("a\nb", Some("one\ttwo\nthree"))], 0);
        assert_eq!(answer, "ab\tonetwothree\n:0\n");
    }

    #[test]
    fn has_a_directive_without_candidates() {
        assert_eq!(shown(&[], 0), ":0\n");
    }
}
