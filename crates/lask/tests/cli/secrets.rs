//! Secret references on the command line (spec 9.8, 11.10).

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

/// The project, with the references in the environment and a token for the
/// store.
fn with_vault(vault: &FakeVault, token: &str) -> Folder {
    project(PROJ).env(REFS).env(&[
        ("LASK_SECRETS", "vault"),
        ("VAULT_ADDR", &vault.address()),
        ("VAULT_TOKEN", token),
    ])
}

const PROJ: &[(&str, &str)] = &[(
    "main.lask",
    r#"command { "echo" } on #local
show(): String = $ echo "pw #{get_env("PW")}"
pw(): String = get_env("PW")
deploy(--key!!: String = get_env("AK")): String = key
"#,
)];
const REFS: &[(&str, &str)] = &[
    ("PW", "{vault://secret/app#password}"),
    ("AK", "{vault://aws/creds/deploy#access_key}"),
    ("DB", "{vault://kv1/db#url}"),
];

#[test]
fn resolves_a_reference_where_the_program_reads_it_and_masks_the_value() {
    let vault = FakeVault::new();
    let dir = with_vault(&vault, "root");
    let e = dir.lask("eval pw");
    assert_eq!(e.code, 0);
    assert_eq!(e.out, "\"v2pass\"\n");
    let r = dir.lask("run show");
    assert_eq!(r.code, 0);
    assert_contains!(r.err, "pw ***");
    assert_lacks!(r.err, "v2pass");
}

#[test]
fn runs_the_same_program_with_the_value_itself_in_the_environment() {
    let dir = project(PROJ);
    let r = dir
        .env(&[("PW", "plain"), ("LASK_SECRETS", "")])
        .lask("eval pw");
    assert_eq!(r.code, 0);
    assert_eq!(r.out, "\"plain\"\n");
}

#[test]
fn lists_references_without_reaching_a_store() {
    let dir = project(PROJ).env(REFS).env(&[
        ("OP", "{op://vault/item/field}"),
        ("LASK_SECRETS", "vault"),
        ("VAULT_ADDR", "http://127.0.0.1:1"),
        ("VAULT_TOKEN", "root"),
    ]);
    let r = dir.lask("secrets list");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "PW");
    assert_contains!(r.out, "secret/app#password");
    assert_contains!(r.out, "E-IO-SECRET-PROVIDER");
    let scoped = dir.lask("secrets list deploy");
    assert_contains!(scoped.out, "AK");
    assert_lacks!(scoped.out, "PW");
}

#[test]
fn checks_each_stage_without_reading_a_value_and_exits_0_when_all_pass() {
    let vault = FakeVault::new();
    let r = with_vault(&vault, "root").lask("secrets check");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "active, v1.20.4");
    assert_contains!(r.out, "readable, version 2 (latest) (value not read)");
    assert_eq!(vault.count("GET aws/creds/deploy"), 0);
}

#[test]
fn reads_and_gives_back_a_dynamic_secret_with_read() {
    let vault = FakeVault::new();
    let r = with_vault(&vault, "root").lask("secrets check --read deploy");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "lease revoked");
    assert_lacks!(r.out, "AK1");
    assert_eq!(vault.revoked(), ["aws/creds/deploy/L1"]);
}

#[test]
fn exits_3_and_names_what_failed_in_text_and_json() {
    let vault = FakeVault::new();
    let limited = with_vault(&vault, "limited");
    let r = limited.lask("secrets check");
    assert_eq!(r.code, 3);
    assert_contains!(r.out, "E-IO-SECRET-AUTH");
    let r = limited.lask("secrets check --output json");
    assert_eq!(r.code, 3);
    assert_contains!(r.out, "\"code\":\"E-IO-SECRET-AUTH\"");
    let r = with_vault(&vault, "nope").lask("secrets check");
    assert_eq!(r.code, 3);
    assert_contains!(r.out, "not checked: the store is not available");
}

#[test]
fn resolves_a_store_spoken_to_through_its_cli_the_same_way_and_masks_the() {
    let dir = project(PROJ);
    dir.script(
    "bin/op",
    r#"[ "$1 $2 $3" = 'read --no-newline op://Private/db/password' ] && printf 'op-pass' && exit 0
echo '[ERROR] 2026/01/01 00:00:00 "Work" isn'\''t a vault in this account' >&2
exit 1
"#,
);
    let dir = dir.programs_in("bin").env(&[("LASK_SECRETS", "op")]);
    let r = dir
        .env(&[("PW", "{op://Private/db/password}")])
        .lask("run show");
    assert_eq!(r.code, 0);
    assert_contains!(r.err, "pw ***");
    assert_lacks!(r.err, "op-pass");
    let r = dir
        .env(&[("PW", "{op://Work/db/password}")])
        .lask("eval pw");
    assert_eq!(r.code, 3);
    assert_contains!(
        r.err,
        "E-IO-SECRET-NOT-FOUND: environment variable 'PW': op: \"Work\" isn't a vault in this account"
    );
}
