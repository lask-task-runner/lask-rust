//! The container engines lask drives (spec 10.10).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

const PROJ: &[(&str, &str)] = &[(
    "main.lask",
    r#"command { "cat" } on #alpine:3.22.2
hi(): String = $ cat x
"#,
)];

#[test]
fn pulls_a_short_name_on_podman_as_the_docker_hub_name_and_runs_the_pinned() {
    let engine = FakeEngine::new("podman");
    let dir = project(PROJ).on(&engine);
    let b = dir.lask("sync");
    assert_eq!(b.code, 0);
    assert_contains!(
        b.out,
        "#alpine:3.22.2  registry  sha256:aaa  main.lask: command cat  pulled"
    );
    let cs = engine.calls();
    assert_eq!(
        picked(&cs, |c| c.starts_with("pull ")),
        [
            "pull docker.io/library/alpine:3.22.2",
            "pull docker.io/library/alpine@sha256:aaa"
        ]
    );
    let r = dir.lask("eval hi");
    assert_eq!(r.code, 0);
    let runs = picked(&engine.calls(), |c| c.starts_with("run "));
    assert!(!runs.is_empty(), "{runs:?}");
    assert!(
        runs.iter().all(|c| c.contains("alpine@sha256:aaa")),
        "{runs:?}"
    );
}

#[test]
fn asks_podman_and_nerdctl_for_the_engines_information_to_tell_whether_it() {
    for (engine, daemon) in [("podman", "Podman"), ("nerdctl", "containerd (nerdctl)")] {
        let engine = FakeEngine::new(engine);
        let dir = project(PROJ).on(&engine);
        dir.lask("sync");
        engine.write("calls", "");
        let r = dir.lask("envs list");
        assert_eq!(r.code, 0);
        let cs = engine.calls();
        assert!(
            picked(&cs, |c| !c.starts_with("image inspect"))
                .iter()
                .all(|c| c.starts_with("info ")),
            "{:?}",
            picked(&cs, |c| !c.starts_with("image inspect"))
        );
        engine.write("daemon-down", "");
        let down = dir.lask("envs list");
        assert_contains!(down.err, format!("warning: cannot reach {daemon}"));
    }
}

#[test]
fn tells_nerdctls_own_failure_from_the_commands_exit_code() {
    let engine = FakeEngine::new("nerdctl");
    let dir = project(PROJ).on(&engine);
    dir.lask("sync");
    engine.write("run-exit", "1");
    engine.write(
        "run-fails",
        "time=\"2026-01-01T00:00:00Z\" level=fatal msg=\"failed to mount: \\\"/work\\\"\"\n",
    );
    let infra = dir.lask("eval hi");
    assert_eq!(infra.code, 3);
    assert_contains!(infra.err, "E-IO-ENV-RESOLVE");
    assert_contains!(infra.err, "failed to mount: \"/work\"");
    engine.write("run-fails", "cat: x: No such file or directory\n");
    let own = dir.lask("eval hi");
    assert_eq!(own.code, 1);
    assert_lacks!(own.err, "E-IO-ENV-RESOLVE");
}

#[test]
fn takes_dockers_exit_code_125_as_its_own_failure() {
    let engine = FakeEngine::new("docker");
    let dir = project(PROJ).on(&engine);
    dir.lask("sync");
    engine.write("run-exit", "125");
    engine.write(
        "run-fails",
        "docker: Error response from daemon: invalid mount config\n",
    );
    let r = dir.lask("eval hi");
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "E-IO-ENV-RESOLVE");
    assert_contains!(r.err, "invalid mount config");
}

#[test]
fn reports_an_engine_lask_container_engine_does_not_know_when_a_container() {
    let engine = FakeEngine::new("docker");
    let dir = project(PROJ).on(&engine);
    dir.lask("sync");
    let r = dir.env(&[("LASK_CONTAINER_ENGINE", "lxc")]).lask("eval hi");
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "E-IO-ENV-RESOLVE");
    assert_contains!(
        r.err,
        "LASK_CONTAINER_ENGINE is 'lxc', which is none of docker, podman, nerdctl"
    );
}
