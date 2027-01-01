//! The store `vault` (spec 9.8, 11.10) with a server that gives the answers
//! of each test: the configuration that is refused before any request, and
//! how each answer is read.

use std::collections::BTreeMap;

use lask_runtime::secret::vault::Vault;
use lask_runtime::secret::{Credential, Result, SecretError, Session, Store};
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use lask_testing::files::TempDir;
use lask_testing::server::{Reply, Server};
use lask_testing::{assert_contains, assert_lacks};

use crate::secret_tools::{code, env, probe, read};

/// What is answered to `<method> <path>`: a status, a body and a location.
#[derive(Clone)]
struct Answer(u16, &'static str, Option<&'static str>);

fn answer(status: u16, body: &'static str) -> Answer {
    Answer(status, body, None)
}

fn redirect(status: u16, location: &'static str) -> Answer {
    Answer(status, "{}", Some(location))
}

/// Answers by the script, and anything else with 404.
fn script<const N: usize>(answers: [(&'static str, Answer); N]) -> Server {
    let answers = BTreeMap::from(answers);
    Server::start(move |request| {
        let path = request.target.strip_prefix("/v1/").unwrap();
        let key = format!("{} {path}", request.method);
        let missing = answer(404, "{}");
        let Answer(status, body, location) = answers.get(&*key).unwrap_or(&missing);
        let reply = Reply::json(*status, &Json::parse(body).unwrap());
        match location {
            Some(location) => reply.with("Location", *location),
            None => reply,
        }
    })
}

fn vault<const N: usize>(server: &Server, variables: [(&str, &str); N]) -> Vault {
    let mut env = env(variables);
    env.insert("VAULT_ADDR".into(), server.address());
    Vault::open(&env).unwrap()
}

fn with_token(server: &Server) -> Vault {
    vault(server, [("VAULT_TOKEN", "t")])
}

fn with_role(server: &Server) -> Vault {
    vault(server, [("VAULT_ROLE_ID", "r"), ("VAULT_SECRET_ID", "s")])
}

fn session() -> Session {
    Session {
        credential: Credential::Token("t".into()),
        summary: String::new(),
    }
}

fn error<T>(code: ErrorCode, message: impl Into<String>) -> Result<T> {
    Err(SecretError::new(code, message))
}

/// What a configuration is refused with.
fn refused<const N: usize>(variables: [(&str, &str); N]) -> SecretError {
    Vault::open(&env(variables)).err().unwrap()
}

fn misconfigured(why: &str) -> SecretError {
    SecretError::new(ErrorCode::IoSecretProvider, format!("vault: {why}"))
}

#[test]
fn an_address_that_is_no_url_is_refused() {
    let address = ("VAULT_ADDR", "vault.example.com:8200");
    assert_eq!(
        refused([address, ("VAULT_TOKEN", "t")]),
        misconfigured(
            "VAULT_ADDR must be an http:// or https:// URL, not 'vault.example.com:8200'"
        )
    );
}

#[test]
fn either_half_of_an_approle_is_refused() {
    let refused = |half| refused([("VAULT_ADDR", "http://v"), half, ("HOME", "/nonexistent")]);
    assert_eq!(
        refused(("VAULT_ROLE_ID", "r")),
        misconfigured("VAULT_ROLE_ID is set but VAULT_SECRET_ID is not")
    );
    assert_eq!(
        refused(("VAULT_SECRET_ID", "s")),
        misconfigured("VAULT_SECRET_ID is set but VAULT_ROLE_ID is not")
    );
}

#[test]
fn an_empty_token_is_no_credential() {
    let home = TempDir::new();
    home.write(".vault-token", "  \n");
    let variables = [
        ("VAULT_ADDR", "http://v"),
        ("HOME", &home.join("")),
        ("VAULT_TOKEN", ""),
    ];
    let refused = refused(variables);
    assert_eq!(refused.code, ErrorCode::IoSecretProvider);
    assert_contains!(refused.message, "no credentials");
}

#[test]
fn a_certificate_that_cannot_be_read_is_refused() {
    let dir = TempDir::new();
    let file = dir.write("ca.pem", "not a certificate\n");
    let address = ("VAULT_ADDR", "https://v:8200");
    let why = format!("VAULT_CACERT: no certificate could be read from '{file}'");
    assert_eq!(
        refused([address, ("VAULT_TOKEN", "t"), ("VAULT_CACERT", &file)]),
        misconfigured(&why)
    );
}

#[test]
fn slashes_at_the_end_of_the_address_are_dropped() {
    let address = ("VAULT_ADDR", "https://vault.example.com:8200//");
    let vault = Vault::open(&env([address, ("VAULT_TOKEN", "t")])).unwrap();
    assert_eq!(vault.target(), "https://vault.example.com:8200");
    assert_eq!(vault.scheme(), "vault");
}

#[test]
fn the_namespace_is_sent_with_a_request() {
    let server = script([("GET sys/health", answer(200, "{}"))]);
    let namespace = ("VAULT_NAMESPACE", "team");
    let vault = vault(&server, [("VAULT_TOKEN", "t"), namespace]);
    assert_eq!(vault.health().unwrap(), Ok("active".into()));
    let seen = server.seen();
    assert_eq!(seen[0].header("x-vault-namespace"), Some("team"));
}

#[test]
fn a_server_that_answers_reads_is_told_from_one_that_cannot() {
    for (status, expected) in [
        (200, Ok("active, v1.21.0")),
        (429, Ok("standby, v1.21.0")),
        (473, Ok("performance standby, v1.21.0")),
        (472, Err("is a disaster recovery secondary")),
        (501, Err("is not initialized")),
        (503, Err("is sealed")),
        (500, Err("is answering with status 500")),
    ] {
        let health = answer(status, r#"{"version": "1.21.0"}"#);
        let server = script([("GET sys/health", health)]);
        let health = with_token(&server).health().unwrap();
        let expected = match expected {
            Ok(health) => Ok(health.to_string()),
            Err(why) => {
                let why = format!("vault: {} {why}", server.address());
                error(ErrorCode::IoSecretUnreachable, why)
            }
        };
        assert_eq!(health, expected);
    }
}

const LOGIN: &str = "POST auth/approle/login";
const LOOKUP: &str = "GET auth/token/lookup-self";

/// What a login gives a check to report.
fn login(vault: &Vault) -> Result<String> {
    vault.login().map(|session| session.summary)
}

#[test]
fn a_login_with_approle_is_reported_by_its_lease_and_policies() {
    let body =
        r#"{"auth": {"client_token": "issued", "lease_duration": 7385, "policies": ["default"]}}"#;
    let server = script([(LOGIN, answer(200, body))]);
    let session = with_role(&server).login().ok().unwrap();
    assert_eq!(session.summary, "approle, ttl 2h3m5s, policies [default]");
    assert!(session.credential == Credential::Token("issued".into()));
}

#[test]
fn a_login_with_approle_that_is_refused_has_the_errors_of_vault() {
    for status in [400, 403] {
        let body = r#"{"errors": ["invalid  role\nID"]}"#;
        let server = script([(LOGIN, answer(status, body))]);
        assert_eq!(
            login(&with_role(&server)),
            error(
                ErrorCode::IoSecretAuth,
                "vault: AppRole login failed: invalid role ID"
            )
        );
    }
}

fn unexpected<T>(why: &str) -> Result<T> {
    let message = format!("vault: unexpected response {why}");
    error(ErrorCode::IoSecretUnreachable, message)
}

#[test]
fn a_login_without_a_token_or_with_another_status_is_unexpected() {
    let server = script([(LOGIN, answer(200, "{}"))]);
    assert_eq!(login(&with_role(&server)), unexpected("(status 200)"));
    let body = r#"{"errors": ["internal error"]}"#;
    let server = script([(LOOKUP, answer(500, body))]);
    assert_eq!(
        login(&with_token(&server)),
        unexpected("(status 500): internal error")
    );
}

#[test]
fn a_token_of_the_file_that_is_rejected_is_reported_as_such() {
    let home = TempDir::new();
    home.write(".vault-token", "from-file\n");
    let body = r#"{"errors": ["permission denied"]}"#;
    let server = script([(LOOKUP, answer(403, body))]);
    let why = "vault: the token from ~/.vault-token was rejected (expired or revoked?): permission denied";
    assert_eq!(
        login(&vault(&server, [("HOME", &home.join(""))])),
        error(ErrorCode::IoSecretAuth, why)
    );
}

#[test]
fn a_token_without_a_ttl_or_policies_is_reported() {
    let server = script([(LOOKUP, answer(200, r#"{"data": {}}"#))]);
    assert_eq!(
        login(&with_token(&server)),
        Ok("token, ttl unknown, policies []".into())
    );
}

#[test]
fn a_redirect_that_is_not_that_of_a_standby_is_refused() {
    for (answer, why) in [
        (
            redirect(302, "/v1/sys/health"),
            "refused a redirect with status 302",
        ),
        (answer(307, "{}"), "redirected with no location"),
        (
            redirect(307, "ftp://elsewhere/"),
            "refused a redirect to 'ftp://elsewhere/'",
        ),
        (
            redirect(308, "//elsewhere/v1/sys/health"),
            "refused a redirect to '//elsewhere/v1/sys/health'",
        ),
    ] {
        let server = script([("GET sys/health", answer)]);
        let why = format!("vault: {}: {why}", server.address());
        assert_eq!(
            with_token(&server).health().unwrap(),
            error(ErrorCode::IoSecretUnreachable, why)
        );
    }
}

#[test]
fn the_one_redirect_of_a_standby_is_followed_and_a_second_is_refused() {
    let server = script([
        ("GET sys/health", redirect(307, "/v1/active/sys/health")),
        ("GET active/sys/health", answer(200, "{}")),
    ]);
    let health = with_token(&server).health().unwrap();
    assert_eq!(health, Ok("active".into()));
    let seen: Vec<String> = server.seen().into_iter().map(|r| r.target).collect();
    assert_eq!(seen, ["/v1/sys/health", "/v1/active/sys/health"]);

    let server = script([
        ("GET sys/health", redirect(307, "/v1/again")),
        ("GET again", redirect(308, "/v1/sys/health")),
    ]);
    let health = with_token(&server).health().unwrap();
    let why = format!("vault: {}: redirected more than once", server.address());
    assert_eq!(health, error(ErrorCode::IoSecretUnreachable, why));
}

#[test]
fn a_server_that_cannot_be_connected_to_is_unreachable() {
    let address = ("VAULT_ADDR", "http://127.0.0.1:1");
    let vault = Vault::open(&env([address, ("VAULT_TOKEN", "t")])).unwrap();
    let health = code(vault.health().unwrap());
    assert_eq!(health, Some(ErrorCode::IoSecretUnreachable));
}

const KV2: (&str, Answer) = (
    "GET sys/internal/ui/mounts/secret/app",
    Answer(
        200,
        r#"{"data": {"path": "secret/", "type": "kv", "options": {"version": "2"}}}"#,
        None,
    ),
);
const CAPABILITIES: &str = "POST sys/capabilities-self";

#[test]
fn capabilities_that_are_not_given_are_unexpected() {
    let boom = answer(500, r#"{"errors": ["boom"]}"#);
    let server = script([KV2, (CAPABILITIES, boom)]);
    assert_eq!(
        probe(&with_token(&server), &session(), "secret/app#password"),
        unexpected("(status 500): boom")
    );
}

#[test]
fn a_path_on_another_mount_is_readable_without_metadata() {
    let root = answer(200, r#"{"kv1/db": ["root"]}"#);
    let server = script([(CAPABILITIES, root)]);
    let probed = probe(&with_token(&server), &session(), "kv1/db#url");
    assert_eq!(probed, Ok("readable".into()));
    for request in server.seen() {
        assert_lacks!(request.target, "kv1/metadata/db");
    }
}

#[test]
fn the_metadata_tell_which_version_there_is() {
    let granted = (
        CAPABILITIES,
        answer(200, r#"{"secret/data/app": ["read"]}"#),
    );
    let metadata = |answer| ("GET secret/metadata/app", answer);
    let versions = answer(
        200,
        r#"{"data": {"current_version": 3, "versions": {
            "1": {"deletion_time": "", "destroyed": false},
            "2": {"deletion_time": "2026-01-01T00:00:00Z", "destroyed": false},
            "3": {"deletion_time": "", "destroyed": true}
        }}}"#,
    );
    let server = script([KV2, granted.clone(), metadata(versions)]);
    let probe = |server, body| probe(&with_token(server), &session(), body);
    let missing = |why| error(ErrorCode::IoSecretNotFound, why);
    assert_eq!(
        probe(&server, "secret/app?version=1#password"),
        Ok("readable, version 1".into())
    );
    assert_eq!(
        probe(&server, "secret/app?version=2#password"),
        missing(
            "vault: 'secret/app?version=2': version 2 does not exist or was deleted (latest 3)"
        )
    );
    assert_eq!(
        probe(&server, "secret/app#password"),
        missing("vault: 'secret/app': version 3 does not exist or was deleted (latest 3)")
    );
    let server = script([KV2, granted.clone()]);
    assert_eq!(
        probe(&server, "secret/app#password"),
        missing("vault: 'secret/app': no secret at this path")
    );
    let server = script([KV2, granted, metadata(answer(500, "{}"))]);
    assert_eq!(
        probe(&server, "secret/app#password"),
        unexpected("(status 500)")
    );
}

#[test]
fn each_reason_not_to_read_is_named_in_its_own_way() {
    for (answer, expected) in [
        (
            answer(404, "{}"),
            error(
                ErrorCode::IoSecretNotFound,
                "vault: 'secret/app': no secret at this path",
            ),
        ),
        (
            answer(400, r#"{"errors": ["bad path"]}"#),
            error(
                ErrorCode::IoSecretNotFound,
                "vault: 'secret/app': the store refused the request: bad path",
            ),
        ),
        (
            answer(403, r#"{"errors": ["permission denied"]}"#),
            error(
                ErrorCode::IoSecretAuth,
                "vault: permission denied reading 'secret/app': permission denied",
            ),
        ),
        (
            answer(200, r#"{"data": {"data": null}}"#),
            error(
                ErrorCode::IoSecretNotFound,
                "vault: 'secret/app': the version was deleted",
            ),
        ),
        (answer(502, "{}"), unexpected("(status 502)")),
    ] {
        let server = script([KV2, ("GET secret/data/app", answer)]);
        let read = read(&with_token(&server), &session(), "secret/app#password");
        assert_eq!(read, expected);
    }
}

#[test]
fn a_field_that_is_no_string_is_json_and_a_null_one_is_none() {
    let body = r#"{"lease_id": "dyn/x/L1", "data": {"n": 1, "o": {"a": true}, "gone": null}}"#;
    let server = script([("GET dyn/x", answer(200, body))]);
    let vault = with_token(&server);
    let locator = vault.locate("dyn/x#n").unwrap();
    let secret = vault.read(&session(), &locator).ok().unwrap();
    let fields = [("n", "1"), ("o", r#"{"a":true}"#)];
    assert_eq!(
        secret.fields,
        fields.map(|(k, v)| (k.into(), v.into())).into()
    );
    assert_eq!(secret.lease.as_deref(), Some("dyn/x/L1"));
}

#[test]
fn a_version_where_the_store_keeps_none_is_refused() {
    let server = script([]);
    let why = "vault: 'kv1/db' is not on a KV version 2 mount, so it has no versions";
    assert_eq!(
        read(&with_token(&server), &session(), "kv1/db?version=2#url"),
        error(ErrorCode::IoSecretRef, why)
    );
}
