//! `lask secrets` without a store to reach (spec 9.8, 11.10): which
//! variables it considers, how it reports a reference it cannot use,
//! and its exit codes. The stages against a store are checked against
//! the fake Vault in "Cli.SecretsSpec".

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

const PROGRAM: &str = r#"token(): String = get_env("SR_TOKEN")
plain(): String = get_env("SR_PLAIN")
any(name: String): String = get_env(name)
"#;

fn secrets(args: &str) -> Ran {
    let dir = project(&[("main.lask", PROGRAM)]).env(VARIABLES);
    dir.lask(&*format!("secrets {args}"))
}

/// Those of the variables that are listed.
fn listed(r: &Ran) -> Vec<&'static str> {
    let names = VARIABLES.iter().map(|(name, _)| *name);
    let mut listed: Vec<&str> = names
        .filter(|name| r.out.contains(&format!("{name} ")))
        .collect();
    listed.sort();
    listed
}

const REFERENCES: [&str; 3] = ["SR_OPEN", "SR_OTHER", "SR_TOKEN"];

/// The line of a variable.
fn line(r: &Ran, name: &str) -> String {
    let found = picked(&lines(&r.out), |line| line.contains(name));
    found.first().cloned().unwrap_or_default()
}

const VARIABLES: &[(&str, &str)] = &[
    ("SR_TOKEN", "{vault://secret/app#token}"),
    ("SR_OTHER", "{zzz://a/b#c}"),
    ("SR_OPEN", "{vault://secret/app#token"),
    ("SR_EMBEDDED", "x-{vault://secret/app#token}"),
    ("SR_PLAIN", "a-plain-value-sr"),
    ("LASK_SECRETS", ""),
];

#[test]
fn works_outside_a_project() {
    let r = folder().env(VARIABLES).lask("secrets list");
    assert_eq!(r.code, 0);
    assert_eq!(listed(&r), REFERENCES);
}

#[test]
fn lists_the_references_a_malformed_one_included_and_neither_an_embedded() {
    let r = secrets("list");
    assert_eq!(r.code, 0);
    assert_eq!(listed(&r), REFERENCES);
    assert_lacks!(r.out, "a-plain-value-sr");
}

#[test]
fn reports_a_scheme_no_store_provides_one_not_enabled_and_a_malformed() {
    let r = secrets("list");
    assert_contains!(line(&r, "SR_OTHER"), "E-IO-SECRET-PROVIDER");
    assert_contains!(line(&r, "SR_TOKEN"), "E-IO-SECRET-PROVIDER");
    assert_contains!(line(&r, "SR_TOKEN"), "LASK_SECRETS");
    assert_contains!(line(&r, "SR_OPEN"), "E-IO-SECRET-REF");
}

#[test]
fn gives_each_reference_as_json_with_its_variable_scheme_reference_status() {
    let all = secrets("list --output json").json();
    let all = all.as_array().unwrap();
    for name in REFERENCES {
        let row = all.iter().find(|row| text(row, "variable") == name);
        let row = row.unwrap();
        let mut expected = vec![
            "code",
            "message",
            "reference",
            "scheme",
            "status",
            "variable",
        ];
        if name == "SR_OPEN" {
            // A malformed reference has no scheme to give.
            expected.retain(|field| *field != "scheme");
        }
        assert_eq!(fields(row), expected);
        assert_eq!(text(row, "status"), "NG");
    }
}

#[test]
fn considers_for_a_function_only_the_variables_it_names() {
    assert_eq!(listed(&secrets("list token")), ["SR_TOKEN"]);
    let r = secrets("list plain");
    assert_eq!(r.code, 0);
    assert!(listed(&r).is_empty());
}

#[test]
fn considers_every_variable_for_a_function_that_computes_the_name_it_reads() {
    assert_eq!(listed(&secrets("list any")), REFERENCES);
}

#[test]
fn exits_4_for_a_name_that_is_not_a_function_of_the_module() {
    assert_eq!(secrets("list nope").code, 4);
}

#[test]
fn exits_3_from_check_when_a_store_is_not_available_skipping_its_references() {
    let r = secrets("check");
    assert_eq!(r.code, 3);
    assert_contains!(line(&r, "SR_TOKEN"), "skipped");
}

#[test]
fn reports_a_malformed_reference_apart_as_json_stores_and_malformed() {
    let r = secrets("check --output json");
    assert_eq!(r.code, 3);
    let checked = r.json();
    assert_eq!(fields(&checked), ["malformed", "stores"]);
    let malformed = checked.get("malformed").unwrap().as_array().unwrap();
    assert_eq!(malformed.len(), 1);
    assert_eq!(text(&malformed[0], "variable"), "SR_OPEN");
    assert_eq!(text(&malformed[0], "code"), "E-IO-SECRET-REF");
}

#[test]
fn exits_0_from_check_when_there_is_nothing_to_check() {
    let dir = project(&[]);
    let r = dir.env(&[("LASK_SECRETS", "")]).lask("secrets check");
    assert_eq!(r.code, 0);
}
