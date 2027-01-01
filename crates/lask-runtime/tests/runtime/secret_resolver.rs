//! Secret references (spec 9.8) as a program reads them, with a Vault that
//! behaves as one does.

use std::sync::Arc;
use std::thread;

use lask_eval::secrets::Secrets;
use lask_eval::value::Failure;
use lask_runtime::secret::resolver::{enabled, open};
use lask_runtime::secret::vault::{Field, redirect_target};
use lask_runtime::secret::{Reference, Resolver, Variables};
use lask_syntax::code::ErrorCode;
use lask_testing::{assert_contains, files::TempDir, vault::FakeVault};

use crate::secret_tools::{code, env};

#[test]
fn an_ordinary_value_is_no_reference() {
    for value in ["abc", "", "{\"a\": 1}", "x-{vault://a#b}"] {
        assert_eq!(Reference::detect(value), None);
    }
}

#[test]
fn a_whole_value_in_braces_is_a_reference() {
    let expected = Reference {
        scheme: "vault".into(),
        body: "secret/app#password".into(),
    };
    let found = Reference::detect("{vault://secret/app#password}");
    assert_eq!(found, Some(Ok(expected)));
}

#[test]
fn a_reference_that_does_not_end_is_malformed_and_no_value() {
    for value in ["{vault://secret/app#password", "{vault://a#b}tail"] {
        let found = Reference::detect(value).unwrap();
        assert_eq!(code(found), Some(ErrorCode::IoSecretRef));
    }
}

#[test]
fn a_vault_reference_has_a_path_maybe_a_version_and_a_field() {
    let parts = |body| {
        let field = Field::parse(body).unwrap();
        (field.path, field.version, field.field)
    };
    assert_eq!(
        parts("secret/app#password"),
        ("secret/app", None, "password")
    );
    assert_eq!(
        parts("secret/cert?version=3#key"),
        ("secret/cert", Some(3), "key")
    );
}

#[test]
fn a_vault_reference_that_could_be_read_in_two_ways_is_refused() {
    for body in [
        "secret/app",
        "secret/app#",
        "/secret/app#k",
        "secret//app#k",
        "secret/app?version=0#k",
        "secret/app?v=1#k",
        "secret/../app#k",
    ] {
        let found = code(Field::parse(body));
        assert_eq!(found, Some(ErrorCode::IoSecretRef), "{body}");
    }
}

#[test]
fn the_stores_are_enabled_by_a_variable() {
    assert_eq!(
        enabled(&env([("LASK_SECRETS", "vault, op")])),
        ["vault", "op"]
    );
}

type Read = Result<Option<String>, Failure>;

/// The variable `X` of an environment, as a program reads it.
fn read(env: Variables) -> Read {
    Resolver::new(env).read(&Secrets::default(), "X")
}

fn value(value: &str) -> Option<String> {
    Some(value.into())
}

#[track_caller]
fn fails(read: Read, code: ErrorCode) -> String {
    let failure = read.unwrap_err();
    assert_eq!(failure.code, Some(code), "{}", failure.message());
    failure.message()
}

const PASSWORD: (&str, &str) = ("X", "{vault://secret/app#password}");

#[test]
fn a_scheme_that_is_not_known_or_not_enabled_is_refused() {
    let unknown = env([("LASK_SECRETS", "gcp"), ("X", "{gcp://a/b}")]);
    fails(read(unknown), ErrorCode::IoSecretProvider);
    fails(read(env([PASSWORD])), ErrorCode::IoSecretProvider);
}

#[test]
fn a_vault_without_an_address_or_credentials_is_refused() {
    let enabled = ("LASK_SECRETS", "vault");
    fails(read(env([enabled, PASSWORD])), ErrorCode::IoSecretProvider);
    let address = ("VAULT_ADDR", "http://127.0.0.1:1");
    let without = env([enabled, address, PASSWORD]);
    fails(read(without), ErrorCode::IoSecretProvider);
}

/// An environment for a Vault, with the variables given. `HOME` is
/// nowhere, so that the token of who runs the tests is not found.
fn with<const N: usize>(vault: &FakeVault, variables: [(&str, &str); N]) -> Variables {
    let address = vault.address();
    let mut all = env([
        ("LASK_SECRETS", "vault"),
        ("VAULT_ADDR", &address),
        ("HOME", "/nonexistent"),
    ]);
    all.extend(env(variables));
    all
}

const ROOT: (&str, &str) = ("VAULT_TOKEN", "root");

/// Reads a value with the token that may do anything.
fn as_root(vault: &FakeVault, value: &str) -> Read {
    read(with(vault, [ROOT, ("X", value)]))
}

#[test]
fn an_ordinary_value_is_read_without_the_store() {
    let vault = FakeVault::new();
    assert_eq!(as_root(&vault, "plain").unwrap(), value("plain"));
    assert!(vault.requests().is_empty());
}

#[test]
fn the_latest_version_is_read_or_the_one_named() {
    let vault = FakeVault::new();
    let read = |reference| as_root(&vault, reference).unwrap();
    assert_eq!(read("{vault://secret/app#password}"), value("v2pass"));
    let first = "{vault://secret/app?version=1#password}";
    assert_eq!(read(first), value("s3cr3t"));
}

#[test]
fn a_path_on_another_mount_is_read_as_written() {
    let read = as_root(&FakeVault::new(), "{vault://kv1/db#url}");
    assert_eq!(read.unwrap(), value("postgres://db"));
}

#[test]
fn a_version_on_a_mount_that_keeps_none_is_refused() {
    let read = as_root(&FakeVault::new(), "{vault://kv1/db?version=2#url}");
    fails(read, ErrorCode::IoSecretRef);
}

#[test]
fn a_secret_is_read_once_so_that_its_fields_agree() {
    let vault = FakeVault::new();
    let resolver = Arc::new(Resolver::new(with(
        &vault,
        [
            ROOT,
            ("AK", "{vault://aws/creds/deploy#access_key}"),
            ("SK", "{vault://aws/creds/deploy#secret_key}"),
        ],
    )));
    thread::scope(|scope| {
        for (name, expected) in [("AK", "AK1"), ("SK", "SK1")].repeat(5) {
            let resolver = &resolver;
            scope.spawn(move || {
                let read = resolver.read(&Secrets::default(), name);
                assert_eq!(read.unwrap(), value(expected));
            });
        }
    });
    assert_eq!(vault.count("GET aws/creds/deploy"), 1);
    assert_eq!(vault.count("GET auth/token/lookup-self"), 1);
}

#[test]
fn a_resolved_value_is_masked_from_then_on() {
    let (vault, secrets) = (FakeVault::new(), Secrets::default());
    let resolver = Resolver::new(with(&vault, [ROOT, PASSWORD]));
    resolver.read(&secrets, "X").unwrap();
    assert_eq!(secrets.mask("echo v2pass"), "echo ***");
}

#[test]
fn a_missing_field_path_or_version_is_named() {
    let vault = FakeVault::new();
    let missing = |reference| fails(as_root(&vault, reference), ErrorCode::IoSecretNotFound);
    let field = missing("{vault://secret/app#nope}");
    assert_contains!(field, "fields: password, user");
    missing("{vault://secret/nope#k}");
    missing("{vault://secret/app?version=9#password}");
}

#[test]
fn a_token_that_is_rejected_or_may_not_read_is_reported() {
    let vault = FakeVault::new();
    let rejected = with(&vault, [("VAULT_TOKEN", "nope"), PASSWORD]);
    fails(read(rejected), ErrorCode::IoSecretAuth);
    let url = ("X", "{vault://kv1/db#url}");
    let forbidden = with(&vault, [("VAULT_TOKEN", "limited"), url]);
    fails(read(forbidden), ErrorCode::IoSecretAuth);
}

#[test]
fn a_login_with_approle_gives_the_token() {
    let vault = FakeVault::new();
    let login = |secret| {
        let role = ("VAULT_ROLE_ID", "role");
        read(with(&vault, [role, ("VAULT_SECRET_ID", secret), PASSWORD]))
    };
    assert_eq!(login("secret").unwrap(), value("v2pass"));
    fails(login("wrong"), ErrorCode::IoSecretAuth);
}

#[test]
fn the_token_that_vault_login_leaves_is_used() {
    let (vault, home) = (FakeVault::new(), TempDir::new());
    home.write(".vault-token", "root\n");
    let read = read(with(&vault, [("HOME", &home.join("")), PASSWORD]));
    assert_eq!(read.unwrap(), value("v2pass"));
}

fn unreachable<const N: usize>(variables: [(&str, &str); N]) -> Read {
    let mut all = env([
        ("LASK_SECRETS", "vault"),
        ("VAULT_ADDR", "http://127.0.0.1:1"),
        ROOT,
    ]);
    all.extend(env(variables));
    read(all)
}

#[test]
fn a_store_that_is_not_there_or_sealed_is_reported() {
    fails(unreachable([PASSWORD]), ErrorCode::IoSecretUnreachable);
    let vault = FakeVault::new();
    vault.seal();
    let sealed = as_root(&vault, PASSWORD.1);
    fails(sealed, ErrorCode::IoSecretUnreachable);
}

#[test]
fn a_malformed_reference_is_reported_before_the_store_is_asked() {
    let read = unreachable([("X", "{vault://secret/app}")]);
    fails(read, ErrorCode::IoSecretRef);
}

#[test]
fn the_redirect_of_a_standby_is_followed_to_the_active_node() {
    let (active, standby) = (FakeVault::new(), FakeVault::new());
    standby.redirect(307, &active.address());
    assert_eq!(as_root(&standby, PASSWORD.1).unwrap(), value("v2pass"));
    assert!(active.tokens().contains(&"root".to_string()));
}

#[test]
fn the_token_is_not_sent_where_another_redirect_points() {
    let (elsewhere, vault) = (FakeVault::new(), FakeVault::new());
    vault.redirect(302, &elsewhere.address());
    let read = as_root(&vault, PASSWORD.1);
    fails(read, ErrorCode::IoSecretUnreachable);
    assert!(elsewhere.tokens().is_empty());
}

#[test]
fn a_redirect_to_a_path_stays_at_the_origin_and_none_leaves_https() {
    let from = "https://standby:8200/v1/a";
    let to = |from, to| redirect_target(from, to).ok();
    let active = "https://active:8200/v1/a";
    assert_eq!(to(from, Some(active)).as_deref(), Some(active));
    assert_eq!(
        to("http://standby:8200/v1/a", Some("/v1/b")).as_deref(),
        Some("http://standby:8200/v1/b")
    );
    for refused in [
        Some("http://active:8200/v1/a"),
        Some("//evil/v1/a"),
        Some("ftp://active/v1/a"),
        None,
    ] {
        assert_eq!(to(from, refused), None);
    }
}

#[test]
fn no_more_than_one_redirect_is_followed() {
    let (elsewhere, second, first) = (FakeVault::new(), FakeVault::new(), FakeVault::new());
    first.redirect(307, &second.address());
    second.redirect(307, &elsewhere.address());
    let read = as_root(&first, PASSWORD.1);
    fails(read, ErrorCode::IoSecretUnreachable);
    assert!(elsewhere.tokens().is_empty());
}

#[test]
fn a_check_reads_nothing_and_gives_back_what_a_read_issued() {
    let vault = FakeVault::new();
    let store = open(&with(&vault, [ROOT]), "vault").unwrap();
    assert_eq!(store.health().unwrap(), Ok("active, v1.20.4".into()));
    let session = store.login().ok().unwrap();
    assert_eq!(session.summary, "token, no expiry, policies [root]");
    let keys = store.locate("aws/creds/deploy#access_key").unwrap();
    store.probe(&session, &keys).unwrap();
    assert_eq!(vault.count("GET aws/creds/deploy"), 0);
    let first = store.locate("secret/app?version=1#password").unwrap();
    let probed = store.probe(&session, &first);
    assert_eq!(probed, Ok("readable, version 1".into()));
    let secret = store.read(&session, &keys).ok().unwrap();
    assert_eq!(secret.lease.as_deref(), Some("aws/creds/deploy/L1"));
    store.release(&session, "aws/creds/deploy/L1");
    assert_eq!(vault.revoked(), ["aws/creds/deploy/L1"]);
}
