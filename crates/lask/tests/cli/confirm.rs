//! Confirmation before a task runs (spec 5, 11.2).

use crate::harness::*;
use lask_testing::assert_contains;

const PROJ: &[(&str, &str)] = &[
    (
        "main.lask",
        r#"deploy(--env: String = "staging"): String = $[#local] touch deployed-#{env} && echo #{env}
destroy(): String = $[#local] touch destroyed && echo gone
release(): String = deploy(env = "prod")
"#,
    ),
    (
        "lask.json",
        "{\"confirm\": {\"deploy\": {\"when\": {\"env\": [\"prod\"]}}, \"destroy\": {}}}",
    ),
];

#[test]
fn refuses_without_a_terminal_before_anything_runs() {
    let dir = project(PROJ);
    let r = dir.lask("run destroy");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "E-CLI-NOT-CONFIRMED");
    assert_contains!(r.err, "--confirm");
    assert!(!dir.has("destroyed"));
}

#[test]
fn runs_with_confirm_and_when_no_condition_holds() {
    let dir = project(PROJ);
    let confirmed = dir.lask("run --confirm destroy");
    assert_eq!(confirmed.code, 0);
    assert!(dir.has("destroyed"));
    let staging = dir.lask("run deploy");
    assert_eq!(staging.code, 0);
    let prod = dir.lask("run deploy --env prod");
    assert_eq!(prod.code, 4);
}

#[test]
fn asks_only_about_the_function_the_cli_calls() {
    let dir = project(PROJ);
    let r = dir.lask("run release");
    assert_eq!(r.code, 0);
    assert!(dir.has("deployed-prod"));
}

#[test]
fn accepts_only_a_typed_confirmation_under_lask_confirm_tty() {
    let dir = project(PROJ);
    let r = dir
        .env(&[("LASK_CONFIRM", "tty")])
        .lask("run --confirm destroy");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "E-CLI-USAGE");
    assert!(!dir.has("destroyed"));
    let bad = dir.env(&[("LASK_CONFIRM", "yes")]).lask("run deploy");
    assert_eq!(bad.code, 4);
}

#[test]
fn asks_at_a_terminal_and_runs_only_on_the_phrase() {
    let dir = project(PROJ);
    let typed_right = dir.lask_in_terminal("run deploy --env prod", "prod");
    assert_contains!(typed_right.out, "deploy will run with env=prod.");
    assert_contains!(typed_right.out, "Type 'prod' to continue");
    assert_eq!(typed_right.code, 0);
    assert!(dir.has("deployed-prod"));
    let typed_wrong = dir.lask_in_terminal("run destroy", "yes");
    assert_eq!(typed_wrong.code, 4);
    assert_contains!(typed_wrong.out, "E-CLI-NOT-CONFIRMED");
    assert!(!dir.has("destroyed"));
}

#[test]
fn shows_the_requirement_in_help() {
    let dir = project(PROJ);
    let r = dir.lask("run deploy --help");
    assert_contains!(r.out, "Confirmation:");
    assert_contains!(r.out, "requires confirmation when env is prod");
}

#[test]
fn is_checked_by_lask_check_pointing_into_lask_json() {
    let dir = project(&[
        (
            "main.lask",
            "deploy(--env: String = \"staging\"): String = env\n",
        ),
        (
            "lask.json",
            r#"{
  "confirm": {
    "deploi": {}
  }
}"#,
        ),
    ]);
    let r = dir.lask("check");
    assert_eq!(r.code, 1);
    assert_contains!(r.out, "lask.json:3:5: E-MODULE-CONFIRM-TARGET");
    assert_contains!(r.out, "did you mean 'deploy'");
    let typo = project(&[
        ("main.lask", "a(): String = \"a\"\n"),
        ("lask.json", "{\"confrim\": {}}"),
    ])
    .lask("check");
    assert_eq!(typo.code, 1);
    assert_contains!(typo.out, "unknown key: 'confrim'");
}
