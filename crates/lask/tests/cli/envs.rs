//! The fields of the `envs` listings as JSON, their ordering and
//! counting lines, and the exit codes of `envs` (spec 11.4). The
//! container engine is the fake one of "Support.Harness".
//!
//! The text tables are compared whole in test/e2e/golden; the statuses
//! of `envs list` against a daemon are in "Cli.ImagesSpec".

use crate::harness::*;
use lask_testing::assert_contains;

use lask_syntax::json::Json;

const PROGRAM: &[(&str, &str)] = &[(
    "main.lask",
    r#"alpine = #alpine:3.22.2
deploy(): String = $[#local] echo deploy
build(): String = $[alpine] make build
again(): String = $[#alpine:3.22.2] make again
multi(--image: Environment = #alpine:3.22.2): String = $[image] npm test
show(e: Environment): String = $[e] cat x
both(): String = do {
  deploy()
  build()
}
v = "1"
"#,
)];

/// The rows that a command of `envs` gives as JSON.
fn rows_in(dir: &Folder, args: &str) -> Vec<Json> {
    let r = dir.lask(&*format!("envs {args} --output json"));
    assert_eq!(r.code, 0, "{}", r.err);
    r.json().as_array().unwrap().to_vec()
}

fn rows(args: &str) -> Vec<Json> {
    let engine = FakeEngine::new("docker");
    rows_in(&project(PROGRAM).on(&engine), args)
}

/// Each row's text of one field.
fn column<'a>(rows: &'a [Json], key: &str) -> Vec<&'a str> {
    rows.iter().map(|row| text(row, key)).collect()
}

/// The row of an environment.
fn row<'a>(rows: &'a [Json], environment: &str) -> &'a Json {
    let of = |row: &&Json| text(row, "environment") == environment;
    rows.iter().find(of).unwrap()
}

fn assert_fields(rows: &[Json], names: &str) {
    assert!(!rows.is_empty());
    for row in rows {
        assert_eq!(fields(row).join(" "), names);
    }
}

/// The commands of every environment.
fn commands() -> Vec<Json> {
    let of = |row: &Json| row.get("commands").unwrap().as_array().unwrap().to_vec();
    rows("commands").iter().flat_map(of).collect()
}

fn command<'a>(commands: &'a [Json], run: &str) -> &'a Json {
    let of = |c: &&Json| text(c, "command") == run;
    commands.iter().find(of).unwrap()
}

mod envs_list {
    use super::*;

    #[test]
    fn gives_each_environment_as_an_object_of_environment_kind_pinned_required() {
        let rows = rows("list");
        assert_fields(&rows, "environment kind pinned required_by status");
        assert_eq!(column(&rows, "environment"), ["#local", "#alpine:3.22.2"]);
        assert_eq!(column(&rows, "kind"), ["local", "registry"]);
    }

    #[test]
    fn gives_every_place_that_requires_an_environment_in_full_where_the_table() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROGRAM).on(&engine);
        assert_eq!(
            row(&rows_in(&dir, "list"), "#alpine:3.22.2").get("required_by"),
            Some(&json(
                r#"["main.lask: again", "main.lask: alpine", "main.lask: multi (default --image)"]"#
            ))
        );
        let table = lines(&dir.lask("envs list").out);
        let shown = picked(&table, |l| l.starts_with("#alpine:3.22.2"));
        assert!(!shown.is_empty());
        assert!(shown.iter().all(|l| l.contains("1 more")), "{shown:?}");
    }

    #[test]
    fn gives_the_pinned_digest_in_full_and_null_before_the_lock_pins_it() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROGRAM).on(&engine);
        let before = rows_in(&dir, "list");
        assert_eq!(
            row(&before, "#alpine:3.22.2").get("pinned"),
            Some(&Json::Null)
        );
        dir.lask("sync");
        let after = rows_in(&dir, "list");
        // In full: the table shortens the digest.
        let pinned = text(row(&after, "#alpine:3.22.2"), "pinned");
        assert!(pinned.ends_with("@sha256:aaa"), "{pinned}");
        assert_eq!(column(&after, "status"), ["ok", "present"]);
    }

    #[test]
    fn ends_the_table_with_a_line_counting_the_environments_by_kind_and_by() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "main.lask",
            r#"alpine = #alpine:3.22.2
deploy(): String = $[#local] echo deploy
build(): String = $[alpine] make build
again(): String = $[#alpine:3.22.2] make again
multi(--image: Environment = #alpine:3.22.2): String = $[image] npm test
show(e: Environment): String = $[e] cat x
both(): String = do {
  deploy()
  build()
}
v = "1"
"#,
        )])
        .on(&engine);
        let r = dir.lask("envs list");
        assert!(
            r.out
                .lines()
                .last()
                .unwrap()
                .starts_with("2 environments (1 local, 1 registry): 1 ok, 1 not pinned"),
            "{:?}",
            r.out.lines().last().unwrap()
        );
    }

    #[test]
    fn limits_the_list_to_the_call_graph_of_the_function_by_its_command_line() {
        let rows = rows("list both");
        assert_eq!(column(&rows, "environment"), ["#local", "#alpine:3.22.2"]);
        let required = |i: usize| rows[i].get("required_by");
        assert_eq!(required(0), Some(&json(r#"["main.lask: deploy"]"#)));
        assert_eq!(required(1), Some(&json(r#"["main.lask: alpine"]"#)));
    }

    #[test]
    fn exits_4_for_a_name_that_is_not_a_function_and_1_for_a_module_that_does() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROGRAM).on(&engine);
        for args in ["envs list nope", "envs list v", "envs commands nope"] {
            assert_eq!(dir.lask(args).code, 4, "{args}");
        }
        let broken = project(&[("main.lask", "x: Number = \"s\"\n")]).on(&engine);
        assert_eq!(broken.lask("envs list").code, 1);
    }
}

mod envs_commands {
    use super::*;

    #[test]
    fn gives_each_environment_as_environment_kind_programs_and_commands() {
        let rows = rows("commands");
        assert_fields(&rows, "commands environment kind programs");
        assert_eq!(
            column(&rows, "environment"),
            ["#local", "#alpine:3.22.2", "(dynamic)"]
        );
        assert_eq!(column(&rows, "kind"), ["local", "registry", "dynamic"]);
    }

    #[test]
    fn gives_each_command_its_text_programs_place_declaration_and_the() {
        let commands = commands();
        assert_fields(&commands, "command declaration line module programs via");
        let build = command(&commands, "make build");
        assert_eq!(text(build, "declaration"), "build");
        assert_eq!(text(build, "via"), "alpine");
        let deploy = command(&commands, "echo deploy");
        assert_eq!(deploy.get("via"), Some(&Json::Null));
        let show = command(&commands, "cat x");
        assert_eq!(text(show, "module"), "main.lask");
        assert_eq!(show.get("line"), Some(&json("6")));
    }

    #[test]
    fn lists_a_command_whose_environment_a_parameter_gives_under_dynamic_and() {
        let rows = rows("commands");
        let programs = |environment: &str| {
            let programs = row(&rows, environment).get("programs").unwrap();
            column(programs.as_array().unwrap(), "program").join(" ")
        };
        assert_eq!(programs("(dynamic)"), "cat npm");
        assert_eq!(programs("#alpine:3.22.2"), "make npm");
    }

    #[test]
    fn gives_the_same_json_with_verbose() {
        assert_eq!(rows("commands --verbose"), rows("commands"));
    }

    #[test]
    fn contacts_no_container_engine() {
        let engine = FakeEngine::new("docker");
        engine.write("calls", "");
        project(PROGRAM).on(&engine).lask("envs commands");
        assert!(engine.calls().is_empty());
    }
}

mod envs_files_network_access_and_secrets {
    use super::*;

    #[test]
    fn gives_each_row_of_files_as_environment_kind_check_required_by_and_files() {
        let rows = rows("files");
        assert_fields(&rows, "check environment files kind required_by");
        assert_eq!(
            row(&rows, "#local").get("files"),
            Some(&json(
                r#"[{"access": "rw", "source": "(host)", "target": "/"}]"#
            ))
        );
    }

    #[test]
    fn gives_each_row_of_network_as_environment_kind_check_required_by_and() {
        let rows = rows("network");
        assert_fields(&rows, "check environment kind network required_by");
        let network = |environment: &str| row(&rows, environment).get("network").unwrap();
        let host = network("#local");
        assert_eq!(
            fields(host),
            ["class", "egress", "inbound", "name", "name_resolution"]
        );
        assert_eq!(text(host, "class"), "host");
        assert_eq!(text(network("#alpine:3.22.2"), "class"), "default");
        let unknown = network("(dynamic)");
        assert_eq!(text(unknown, "class"), "dynamic");
        assert_eq!(unknown.get("inbound"), Some(&Json::Null));
        assert_eq!(unknown.get("name_resolution"), Some(&Json::Null));
    }

    #[test]
    fn gives_each_row_of_access_as_files_and_network_both() {
        let rows = rows("access");
        assert_fields(&rows, "check environment files kind network required_by");
        // No constraint covers any use: null, for the — of the table.
        for row in &rows {
            assert_eq!(row.get("check"), Some(&Json::Null));
        }
    }

    #[test]
    fn states_for_a_function_the_constraint_it_is_checked_against_before_the() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "main.lask",
            r#"alpine = #alpine:3.22.2
deploy(): String = $[#local] echo deploy
build(): String = $[alpine] make build
again(): String = $[#alpine:3.22.2] make again
multi(--image: Environment = #alpine:3.22.2): String = $[image] npm test
show(e: Environment): String = $[e] cat x
both(): String = do {
  deploy()
  build()
}
v = "1"
"#,
        )])
        .on(&engine);
        let r = dir.lask("envs access both");
        assert_eq!(r.code, 0);
        assert_eq!(lines(&r.out)[..1], ["within: none"]);
    }

    #[test]
    fn says_so_when_no_secret_is_given_to_an_environment_and_gives_an_empty() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "main.lask",
            r#"alpine = #alpine:3.22.2
deploy(): String = $[#local] echo deploy
build(): String = $[alpine] make build
again(): String = $[#alpine:3.22.2] make again
multi(--image: Environment = #alpine:3.22.2): String = $[image] npm test
show(e: Environment): String = $[e] cat x
both(): String = do {
  deploy()
  build()
}
v = "1"
"#,
        )])
        .on(&engine);
        let r = dir.lask("envs secrets");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "no secrets");
        let j = dir.lask("envs secrets --output json");
        assert_eq!((j.code, &*j.out), (0, "[]\n"));
    }
}
