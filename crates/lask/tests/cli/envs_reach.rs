//! How `lask envs commands` finds the environment of each command
//! (spec 11.4): through local bindings, keyword defaults, sessions,
//! values bound at the top level and choices, and `(dynamic)` where a
//! caller supplies it.
//! {-# LANGUAGE OverloadedStrings #-}

use crate::harness::*;

/// Asserts that `envs commands` lists a command of `f` under an
/// environment with this in its name.
fn assert_listed(source: &str, environment: &str) {
    let engine = FakeEngine::new("docker");
    let dir = project(&[("main.lask", source)]).on(&engine);
    let r = dir.lask("envs commands --output json");
    assert_eq!(r.code, 0, "{}", r.err);
    let listed = r.json().as_array().unwrap().iter().any(|row| {
        let commands = row.get("commands").unwrap().as_array().unwrap();
        text(row, "environment").contains(environment)
            && commands.iter().any(|c| text(c, "declaration") == "f")
    });
    assert!(listed, "{environment}: {}", r.out);
}

#[test]
fn follows_a_local_binding() {
    assert_listed(
        "f(): String = do {\n  e = #alpine:3.22.2\n  $[e] true\n}\n",
        "alpine:3.22.2",
    );
}

#[test]
fn follows_a_value_bound_at_the_top_level() {
    assert_listed(
        "box = #alpine:3.22.2\nf(): String = $[box] true\n",
        "alpine:3.22.2",
    );
}

#[test]
fn follows_both_branches_of_a_choice() {
    let source = "f(c: Bool): String = $[c ? #alpine:3.22.2 : #busybox:1.37] true\n";
    assert_listed(source, "alpine:3.22.2");
    assert_listed(source, "busybox:1.37");
}

#[test]
fn follows_the_default_of_a_keyword_parameter() {
    assert_listed(
        "f(--env: Runnable = runnable(#alpine:3.22.2)): String = $[env] true\n",
        "alpine:3.22.2",
    );
}

#[test]
fn follows_the_session_with_container_gives_its_body() {
    assert_listed(
        "f(): String = with_container(#alpine:3.22.2, \\(box: Runnable): String -> $[box]{ true })\n",
        "alpine:3.22.2",
    );
}

#[test]
fn lists_a_command_whose_environment_a_caller_supplies_as_dynamic() {
    assert_listed("f(env: Runnable): String = $[env] true\n", "dynamic");
}

#[test]
fn lists_a_command_inside_a_lambda() {
    assert_listed(
        "f(): Array<String> = map([1], \\(x: Number): String -> $[#alpine:3.22.2]{ true })\n",
        "alpine:3.22.2",
    );
}
