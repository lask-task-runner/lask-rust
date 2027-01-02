//! Images: pinning them with sync, building recipes, and resolving them through the lock (spec 10.3, 10.4).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

/// How many images were built.
fn builds(engine: &FakeEngine) -> usize {
    picked(&engine.calls(), |c| c.starts_with("build ")).len()
}

mod image_pinning {
    use super::*;
    const PROJ: &[(&str, &str)] = &[(
        "main.lask",
        r#"command { "cat" } on #alpine:3.22.2
hi(): String = $ cat x
"#,
    )];

    #[test]
    fn refuses_to_run_an_image_the_lock_does_not_pin_naming_sync() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-IMAGE-MISSING");
        assert_contains!(r.err, "lask sync");
    }

    #[test]
    fn pins_the_digest_on_sync_and_runs_the_pinned_image() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        assert_contains!(
            b.out,
            "#alpine:3.22.2  registry  sha256:aaa  main.lask: command cat  pulled"
        );
        assert_contains!(dir.read("lask.lock.json"), "\"digest\": \"sha256:aaa\"");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 0);
        let cs = engine.calls();
        assert!(
            picked(&cs, |c| c.starts_with("run "))
                .iter()
                .all(|c| c.contains("alpine@sha256:aaa")),
            "{:?}",
            picked(&cs, |c| c.starts_with("run "))
        );
    }

    #[test]
    fn invokes_a_function_of_a_re_exported_namespace_by_its_qualified_name() {
        let dir = project(&[
            ("main.lask", "export * as py from \"./py.lask\"\n"),
            (
                "py.lask",
                "greet(--name: String = \"x\"): String = \"hi #{name}\"\n",
            ),
        ]);
        let r = dir.lask("eval py.greet --name lask");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "hi lask");
        let h = dir.lask("run --help");
        assert_contains!(h.out, "py greet");
    }

    #[test]
    fn runs_the_commands_of_a_with_container_body_in_one_container_removed() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "main.lask",
            r##"f(): String = with_container(#alpine:3.22.2{memory: "1g"}, \(box) -> do {
  a = $[box] first
  b = $[box] second
  "#{trim(a)}, #{trim(b)}"
})
"##,
        )])
        .on(&engine);
        dir.lask("sync");
        let r = dir.lask("eval f");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "exec: first, exec: second");
        let calls = engine.calls();
        let runs = picked(&calls, |c| c.starts_with("run "));
        let [run] = &runs[..] else {
            panic!("{runs:?}");
        };
        assert_contains!(run, "--memory 1g");
        let (_, name) = run.split_once("--name ").unwrap();
        let name = name.split(' ').next().unwrap();
        let execs = picked(&calls, |c| c.starts_with("exec "));
        assert_eq!(execs.len(), 2);
        for exec in execs {
            assert_contains!(exec, format!(" {name} /bin/sh -c "));
        }
        let removed = picked(&calls, |c| c.starts_with("rm ") && c.contains(name));
        assert!(!removed.is_empty());
    }

    #[test]
    fn probes_the_declared_command_words_on_sync_and_records_them_in_the_lock() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        assert_contains!(dir.read("lask.lock.json"), "\"cat\": \"present\"");
        let b2 = dir.lask("sync --frozen");
        assert_eq!(b2.code, 0);
        let cs = engine.calls();
        assert_eq!(picked(&cs, |c| c.contains("command -v")).len(), 1);
    }

    #[test]
    fn probes_with_the_modules_directory_mounted_by_its_absolute_path_under() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "sub/main.lask",
            r#"command { "cat" } on #alpine:3.22.2
hi(): String = $ cat x
"#,
        )])
        .on(&engine);
        let b = dir.lask("sync --module sub/main.lask");
        assert_eq!(b.code, 0);
        let cs = engine.calls();
        let probes = picked(&cs, |c| c.contains("command -v"));
        assert!(!probes.is_empty(), "{probes:?}");
        assert!(
            probes.iter().all(|c| c.contains("type=bind,source=/")),
            "{probes:?}"
        );
    }

    #[test]
    fn probes_a_declaration_whose_environment_is_made_by_a_call_with_its_run() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[("main.lask", r#"tool(--image: Environment = #alpine:3.22.2): Runnable = runnable(image, env = {"TOOL_HOME": "/opt"})
command { "cat" } on tool()
command { "ls" } on #local
hi(): String = $ cat x
"#)]).on(&engine);
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        assert_contains!(dir.read("lask.lock.json"), "\"cat\": \"present\"");
        assert_lacks!(dir.read("lask.lock.json"), "\"ls\"");
        let cs = engine.calls();
        assert!(
            picked(&cs, |c| c.contains("command -v"))
                .iter()
                .all(|c| c.contains("--env TOOL_HOME")),
            "{:?}",
            picked(&cs, |c| c.contains("command -v"))
        );
    }

    #[test]
    fn refuses_to_run_a_declared_command_its_image_does_not_provide() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        engine.make_dir("missing");
        engine.write("missing/cat", "");
        let b = dir.lask("sync");
        assert_eq!(b.code, 3);
        assert_contains!(b.err, "E-IO-COMMAND-MISSING");
        assert_contains!(dir.read("lask.lock.json"), "\"cat\": \"missing\"");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-COMMAND-MISSING");
        let c = dir.lask("cmd cat x");
        assert_eq!(c.code, 3);
        let cs = engine.calls();
        assert_eq!(
            picked(&cs, |x| x.starts_with("run ") && !x.contains("command -v")),
            [""; 0]
        );
    }

    #[test]
    fn passes_env_values_to_the_container_without_putting_them_on_the_command() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[("main.lask", r#"command { "cat" } on #alpine:3.22.2{env: {"TOKEN": "s3cr3t", "EMPTY": "", "DOCKER_HOST": "tcp://x"}}
hi(): String = $ cat x
"#)]).on(&engine);
        dir.lask("sync");
        engine.write("calls", "");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 0);
        let runs = picked(&engine.calls(), |c| c.starts_with("run "));
        assert!(runs.iter().all(|c| !c.contains("s3cr3t")), "{runs:?}");
        assert!(runs.iter().all(|c| c.contains("--env TOKEN ")), "{runs:?}");
        assert!(runs.iter().all(|c| !c.contains("tcp://x")), "{runs:?}");
        assert!(runs.iter().all(|c| c.contains("--env-file ")), "{runs:?}");
        let seen = lines(&engine.read("env"));
        assert!(has(&seen, "TOKEN=s3cr3t"), "{seen:?}");
        assert!(has(&seen, "EMPTY="), "{seen:?}");
        assert!(has(&seen, "DOCKER_HOST=tcp://x"), "{seen:?}");
    }

    #[test]
    fn keeps_the_pinned_image_when_the_tag_moves_upstream() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("registry/alpine_3.22.2", "sha256:bbb");
        engine.remove("present");
        engine.write("calls", "");
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        let cs = engine.calls();
        assert_eq!(
            picked(&cs, |c| c.starts_with("pull ")),
            ["pull alpine@sha256:aaa"]
        );
        assert_contains!(dir.read("lask.lock.json"), "sha256:aaa");
    }

    #[test]
    fn reports_e_io_image_digest_when_the_pinned_image_carries_another_digest() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("present/alpine_sha256_aaa", "[\"alpine@sha256:ccc\"]");
        let b = dir.lask("sync");
        assert_eq!(b.code, 3);
        assert_contains!(b.err, "E-IO-IMAGE-DIGEST");
        assert_contains!(dir.read("lask.lock.json"), "sha256:aaa");
    }

    #[test]
    fn leaves_the_lock_as_it_was_when_an_image_fails_to_materialize() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        let pinned = dir.read("lask.lock.json");
        dir.write(
            "main.lask",
            "command { \"cat\" } on #alpine:0.0.404\nhi(): String = $ cat x\n",
        );
        let r = dir.lask("sync");
        assert_eq!(r.code, 3);
        assert_contains!(r.out, "lask.lock.json unchanged");
        assert_eq!(dir.read("lask.lock.json"), pinned);
        dir.write_all(PROJ);
        assert_eq!(dir.lask("eval hi").code, 0);
    }

    #[test]
    fn attaches_stdin_to_a_containerized_cmd_even_when_it_is_not_a_terminal() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("calls", "");
        let r = dir.lask_with("cmd cat", "hello\n");
        assert_eq!(r.code, 0);
        let runs = picked(&engine.calls(), |c| c.starts_with("run "));
        assert!(
            runs.iter().any(|c| c.contains("--entrypoint cat")),
            "{runs:?}"
        );
        assert!(
            runs.iter()
                .all(|c| c.contains(" -i ") && !c.contains(" -t ")),
            "{runs:?}"
        );
    }

    #[test]
    fn runs_with_pull_never() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("calls", "");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 0);
        let cs = engine.calls();
        assert_eq!(picked(&cs, |c| c.starts_with("pull ")), [""; 0]);
        assert!(
            picked(&cs, |c| c.starts_with("run "))
                .iter()
                .all(|c| c.contains("--pull=never")),
            "{:?}",
            picked(&cs, |c| c.starts_with("run "))
        );
    }

    #[test]
    fn materializes_only_the_images_reachable_from_the_entry_module() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[("main.lask", r#"import { tool } from "./lib.lask"
hi(): String = $[tool()] cat x
"#), ("lib.lask", r#"tool(--image: Environment = #alpine:3.22.2): Runnable = runnable(image, memory = "1g")
unused(): Environment = #busybox:1.37
"#)]).on(&engine);
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        assert_contains!(dir.read("lask.lock.json"), "alpine:3.22.2");
        assert_lacks!(dir.read("lask.lock.json"), "busybox");
        let cs = engine.calls();
        assert!(cs.iter().all(|c| !c.contains("busybox")), "{cs:?}");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 0);
    }

    #[test]
    fn materializes_the_images_of_the_functions_the_entry_module_re_exports() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[
            (
                "main.lask",
                r#"export * as lab from "./lab.lask"
export { hi } from "./one.lask"
"#,
            ),
            ("lab.lask", "up(): String = $[#alpine:3.22.2] cat x\n"),
            (
                "one.lask",
                r"hi(): String = $[#busybox:1.37] cat x
unused(): Environment = #node:24
",
            ),
        ])
        .on(&engine);
        engine.write("registry/busybox_1.37", "sha256:bbb");
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        assert_contains!(dir.read("lask.lock.json"), "alpine:3.22.2");
        assert_contains!(dir.read("lask.lock.json"), "busybox:1.37");
        assert_lacks!(dir.read("lask.lock.json"), "node:24");
        let l = dir.lask("envs list");
        assert_contains!(l.out, "#alpine:3.22.2");
        let r = dir.lask("eval lab up");
        assert_eq!(r.code, 0);
    }

    #[test]
    fn pulls_a_reference_for_each_platform_it_is_used_with() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[(
            "main.lask",
            r#"a(): String = $[#alpine:3.22.2] cat x
b(): String = $[#alpine:3.22.2(platform = "linux/amd64")] cat x
"#,
        )])
        .on(&engine);
        let b = dir.lask("sync");
        assert_eq!(b.code, 0);
        let cs = engine.calls();
        assert_eq!(
            picked(&cs, |c| c.starts_with("pull ")),
            [
                "pull alpine:3.22.2",
                "pull alpine@sha256:aaa",
                "pull --platform linux/amd64 alpine@sha256:aaa"
            ]
        );
        let r = dir.lask("eval b");
        assert_eq!(r.code, 0);
        let runs = picked(&engine.calls(), |c| c.starts_with("run "));
        assert!(
            runs.iter().any(|c| c.contains("--platform linux/amd64")),
            "{runs:?}"
        );
    }

    #[test]
    fn frozen_refuses_a_lock_that_would_change() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let f = dir.lask("sync --frozen");
        assert_eq!(f.code, 1);
        assert!(!dir.has("lask.lock.json"));
        let again = dir.lask("sync");
        assert_eq!(again.code, 0);
        assert_contains!(dir.read("lask.lock.json"), "sha256:aaa");
        let f2 = dir.lask("sync --frozen");
        assert_eq!(f2.code, 0);
    }

    #[test]
    fn drops_the_entry_of_an_image_nothing_references_any_more() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        dir.write("main.lask", "hi(): String = $[#local] echo hi\n");
        dir.lask("sync");
        assert_lacks!(dir.read("lask.lock.json"), "alpine");
    }

    #[test]
    fn lists_what_the_lock_resolves_each_environment_to_what_requires_it_and() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let unsynced = dir.lask("envs list");
        assert_eq!(unsynced.code, 0);
        assert_contains!(
            unsynced.out,
            "#alpine:3.22.2  registry  —       main.lask: command cat  not pinned (lask sync)"
        );
        dir.lask("sync");
        engine.write("calls", "");
        let synced = dir.lask("envs list");
        assert_eq!(synced.code, 0);
        assert_contains!(
            synced.out,
            "#alpine:3.22.2  registry  sha256:aaa  main.lask: command cat  present"
        );
        let cs = engine.calls();
        assert_eq!(
            picked(&cs, |c| !c.starts_with("image inspect")),
            ["version --format {{.Server.Version}}"]
        );
        engine.remove("present");
        let gone = dir.lask("envs list");
        assert_eq!(gone.code, 0);
        assert_contains!(gone.out, "missing (lask sync)");
    }

    #[test]
    fn warns_and_leaves_the_status_unknown_when_the_daemon_cannot_be_reached() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("daemon-down", "");
        let r = dir.lask("envs list");
        assert_eq!(r.code, 0);
        assert_contains!(r.err, "warning: cannot reach the Docker daemon");
        assert_contains!(r.out, "sha256:aaa  main.lask: command cat  ?");
    }

    #[test]
    fn reports_a_daemon_it_cannot_reach_not_a_missing_image() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("daemon-down", "");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-ENV-RESOLVE");
        assert_lacks!(r.err, "E-IO-IMAGE-MISSING");
    }
}

mod sync_of_one_functions_images {
    use super::*;
    const TWO: &str = r"a(): String = $[#alpine:3.22.2] cat x
via_a(): String = a()
b(): String = $[#busybox:1.37] cat x
";

    #[test]
    fn materializes_only_what_the_function_reaches_and_warns_that_the_lock() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[("main.lask", TWO)]).on(&engine);
        let s1 = dir.lask("sync via-a");
        assert_eq!(s1.code, 0);
        assert_contains!(
            s1.err,
            "out of date on images 'via-a' does not use: busybox:1.37"
        );
        let cs = engine.calls();
        assert!(cs.iter().all(|c| !c.contains("busybox")), "{cs:?}");
        assert_contains!(dir.read("lask.lock.json"), "alpine:3.22.2");
        let r = dir.lask("eval via-a");
        assert_eq!(r.code, 0);
    }

    #[test]
    fn leaves_the_entries_of_the_other_images_as_they_are() {
        let engine = FakeEngine::new("docker");
        engine.write("registry/busybox_1.37", "sha256:bbb");
        let dir = project(&[(
            "main.lask",
            r#"command { "cat" } on #busybox:1.37
a(): String = $[#alpine:3.22.2] cat x
via_a(): String = a()
b(): String = $[#busybox:1.37] cat x
"#,
        )])
        .on(&engine);
        assert_eq!(dir.lask("sync").code, 0);
        let lock = dir.read("lask.lock.json");
        assert_contains!(lock, "\"cat\": \"present\"");
        let r = dir.lask("sync a");
        assert_eq!(r.code, 0);
        assert_lacks!(r.err, "out of date");
        assert_eq!(dir.read("lask.lock.json"), lock);
        assert_eq!(dir.lask("sync --frozen a").code, 0);
    }

    #[test]
    fn keeps_the_entry_of_an_image_nothing_references_any_more_which_frozen() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[("main.lask", TWO)]).on(&engine);
        engine.write("registry/busybox_1.37", "sha256:bbb");
        dir.lask("sync");
        dir.write("main.lask", "a(): String = $[#alpine:3.22.2] cat x\n");
        let s1 = dir.lask("sync a");
        assert_eq!(s1.code, 0);
        assert_contains!(dir.read("lask.lock.json"), "busybox");
        let s2 = dir.lask("sync --frozen a");
        assert_eq!(s2.code, 1);
    }

    #[test]
    fn frozen_refuses_a_lock_behind_on_the_other_images_before_pulling() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[
            ("Dockerfile", "FROM scratch\n"),
            (
                "main.lask",
                r"a(): String = $[#alpine:3.22.2] cat x
b(): String = $[#./Dockerfile] true
",
            ),
        ])
        .on(&engine);
        dir.lask("sync");
        let ok = dir.lask("sync --frozen a");
        assert_eq!(ok.code, 0);
        dir.write(
            "Dockerfile",
            r"FROM scratch
ENV A=1
",
        );
        engine.write("calls", "");
        let f = dir.lask("sync --frozen a");
        assert_eq!(f.code, 1);
        assert_contains!(f.err, "E-MODULE-LOCK-STALE");
        assert_contains!(f.err, "Dockerfile");
        assert!(
            engine.calls().iter().all(|c| !c.starts_with("pull ")),
            "{:?}",
            engine.calls()
        );
    }

    #[test]
    fn does_not_take_a_shared_lock_entry_from_the_recipe_it_records() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[
            ("Dockerfile", "FROM scratch\nARG V\n"),
            (
                "main.lask",
                r#"a(): String = $[#./Dockerfile(build_args = { "V": "1" })] true
b(): String = $[#./Dockerfile(build_args = { "V": "2" })] true
"#,
            ),
        ])
        .on(&engine);
        dir.lask("sync");
        for args in ["sync --frozen a", "sync --frozen b"] {
            assert_eq!(dir.lask(args).code, 0, "{args}");
        }
    }

    #[test]
    fn refuses_a_function_the_command_line_cannot_call() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[("main.lask", TWO)]).on(&engine);
        let r = dir.lask("sync nope");
        assert_eq!(r.code, 4);
    }

    #[test]
    fn requires_the_egress_proxy_where_a_reachable_runnable_is_given_egress() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[
            (
                "lib.lask",
                r#"npm(): Runnable = #alpine:3.22.2{egress: ["x.com:443"]}
plain(): Environment = #alpine:3.22.2
"#,
            ),
            (
                "main.lask",
                r#"import { npm, plain } from "./lib.lask"
direct(): String = $[npm()] true
through(): String = direct()
none(): String = $[plain()] true
"#,
            ),
            (
                "unused.lask",
                r#"import { plain } from "./lib.lask"
none(): String = $[plain()] true
"#,
            ),
            (
                "cmd.lask",
                "command { \"cat\" } on #alpine:3.22.2{egress: [\"x.com:443\"]}\n",
            ),
        ])
        .on(&engine);
        let required = [
            ("direct", true),
            ("through", true),
            ("none", false),
            ("", true),
            ("--module unused.lask", false),
            ("--module cmd.lask", true),
        ];
        for (args, proxied) in required {
            let listed = dir.lask(&*format!("envs list {args}")).out;
            assert_eq!(listed.contains("lask-egress-proxy"), proxied, "{args}");
        }
    }
}

mod the_inputs_of_a_recipe {
    use super::*;
    const FILES: &[(&str, &str)] = &[
        (
            "Dockerfile",
            r"FROM alpine:3.22.2
COPY deps.lock /
",
        ),
        ("deps.lock", "one"),
        (
            "main.lask",
            r#"command { "cat" } on #./Dockerfile(inputs = ["deps.lock"])
hi(): String = $ cat /deps.lock
"#,
        ),
    ];

    #[test]
    fn is_another_image_when_an_input_changes_which_run_asks_sync_for_and_the() {
        let engine = FakeEngine::new("docker");
        let dir = project(FILES).on(&engine);
        assert_eq!(dir.lask("sync").code, 0);
        let lock = dir.read("lask.lock.json");
        dir.write("deps.lock", "two");
        let r = dir.lask("eval hi");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-IMAGE-MISSING");
        assert_contains!(r.err, "lask sync");
        // As in CI, where the lock may not change.
        assert_eq!(dir.lask("sync --frozen").code, 0);
        assert_eq!(builds(&engine), 2);
        assert_eq!(dir.read("lask.lock.json"), lock);
        assert_eq!(dir.lask("eval hi").code, 0);
        // The contents that were built before are an image still there.
        dir.write("deps.lock", "one");
        dir.lask("sync");
        assert_eq!(builds(&engine), 2);
    }

    #[test]
    fn is_not_the_image_of_another_project_with_the_same_dockerfile_and_other() {
        let engine = FakeEngine::new("docker");
        project(FILES).on(&engine).lask("sync");
        let other = project(FILES).on(&engine);
        other.write("deps.lock", "two");
        let r = other.lask("eval hi");
        assert_contains!(r.err, "E-IO-IMAGE-MISSING");
        other.lask("sync");
        assert_eq!(builds(&engine), 2);
    }

    #[test]
    fn probes_its_command_words_again_when_an_input_may_have_changed_them() {
        let engine = FakeEngine::new("docker");
        let dir = project(FILES).on(&engine);
        dir.lask("sync");
        engine.make_dir("missing");
        engine.write("missing/cat", "");
        dir.write("deps.lock", "two");
        let s2 = dir.lask("sync");
        assert_contains!(s2.err, "E-IO-COMMAND-MISSING");
    }

    #[test]
    fn gives_the_build_the_declared_files_and_nothing_else() {
        let engine = FakeEngine::new("docker");
        let dir = project(&[
            ("img/Dockerfile", "FROM alpine:3.22.2\n"),
            ("img/a", ""),
            ("img/d/b", ""),
            ("img/d/c", ""),
            ("img/.env", ""),
            (
                "main.lask",
                "a(): String = $[#./img/Dockerfile(inputs = [\"a\", \"d\"])] true\n",
            ),
        ])
        .on(&engine);
        let r = dir.lask("sync");
        assert_eq!(r.code, 0);
        assert_eq!(
            engine.read("context"),
            r"./a
./d/b
./d/c
"
        );
        dir.write("main.lask", "a(): String = $[#./img/Dockerfile] true\n");
        let r2 = dir.lask("sync");
        assert_eq!(r2.code, 0);
        assert_eq!(engine.read("context"), "");
    }

    #[test]
    fn reports_an_input_that_is_not_there() {
        let engine = FakeEngine::new("docker");
        let dir = project(FILES).on(&engine);
        dir.remove("deps.lock");
        let r = dir.lask("sync");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "cannot read the inputs of recipe 'Dockerfile'");
    }
}

mod recipes_in_an_imported_module {
    use super::*;
    const PROJ: &[(&str, &str)] = &[
        (
            "app/main.lask",
            r#"import command { "cat" } from "../tools/main.lask"
hi(): String = $ cat /greeting
"#,
        ),
        (
            "tools/main.lask",
            r#"greeter(): Environment = #./images/greeter/Dockerfile
export command { "cat" } on greeter()
"#,
        ),
        ("tools/images/greeter/Dockerfile", "FROM scratch\n"),
        ("Dockerfile", "FROM scratch\n"),
        ("main.lask", "beside = #./Dockerfile\n"),
    ];

    #[test]
    fn reads_it_from_the_tree_of_the_module_that_declares_it() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let r = dir.lask("envs list --module app/main.lask");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "../tools/images/greeter/Dockerfile  recipe  lask/");
    }

    #[test]
    fn builds_it_and_runs_the_command_in_it_from_the_importing_project() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        assert_eq!(dir.lask("sync --module app/main.lask").code, 0);
        assert_eq!(dir.lask("eval --module app/main.lask hi").code, 0);
        let runs = picked(&engine.calls(), |c| c.starts_with("run "));
        assert!(!runs.is_empty());
        assert!(runs.iter().all(|c| c.contains("lask/")), "{runs:?}");
    }

    #[test]
    fn keeps_the_path_of_a_recipe_beside_the_entry_module() {
        let engine = FakeEngine::new("docker");
        let dir = project(PROJ).on(&engine);
        let r = dir.lask("envs list");
        assert_contains!(r.out, "./Dockerfile  recipe  lask/");
        assert_lacks!(r.out, "../");
    }
}
