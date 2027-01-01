//! The stores `aws-sm` and `aws-ssm` (spec 9.8, 11.10) with a server that
//! gives the answers of each test: where the credentials are from, and how
//! each answer is read.

use std::collections::BTreeMap;

use lask_eval::secrets::Secrets;
use lask_runtime::secret::aws::{Aws, Field, Service};
use lask_runtime::secret::{Resolver, Result, SecretError, Store, Variables};
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use lask_testing::server::{Reply, Request, Server};
use lask_testing::{assert_contains, files::TempDir};

use crate::secret_tools::{code, env, probe, read, whole};

/// What a request asks for: the target of the JSON protocol, the action of
/// STS, or the method and the path of anything else.
fn action(request: &Request) -> String {
    if let Some(target) = request.header("x-amz-target") {
        return target.into();
    }
    let action = request
        .body
        .split('&')
        .find_map(|p| p.strip_prefix("Action="));
    match action {
        Some(action) => format!("sts:{action}"),
        None => format!("{} {}", request.method, request.target),
    }
}

/// Who the credentials are, whatever they are.
const CALLER: &str = "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::123456789012:user/ci</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>";

/// Answers each action by the script, and anything else with 404.
fn script<const N: usize>(answers: [(&'static str, u16, &'static str); N]) -> Server {
    let answers = answers.map(|(action, status, body)| (action.to_string(), (status, body)));
    let mut answers = BTreeMap::from(answers);
    answers
        .entry("sts:GetCallerIdentity".into())
        .or_insert((200, CALLER));
    Server::start(move |request| {
        let answer = answers.get(&action(request));
        let (status, body) = answer.copied().unwrap_or((404, "{}"));
        Reply::new(status, body)
    })
}

const NOWHERE: (&str, &str) = ("HOME", "/nonexistent");
const REGION: (&str, &str) = ("AWS_REGION", "eu-west-1");
const KEYS: [(&str, &str); 2] = [
    ("AWS_ACCESS_KEY_ID", "AKID"),
    ("AWS_SECRET_ACCESS_KEY", "secret"),
];

/// An environment that has the address of a server.
fn at<const N: usize>(server: &Server, variables: [(&str, &str); N]) -> Variables {
    let mut all = env(variables);
    all.insert("AWS_ENDPOINT_URL".into(), server.address());
    all
}

fn with_keys(server: &Server) -> Variables {
    at(server, [KEYS[0], KEYS[1], REGION, NOWHERE])
}

fn secrets(env: &Variables) -> Aws {
    Aws::open(Service::SecretsManager, env).unwrap()
}

fn parameters(env: &Variables) -> Aws {
    Aws::open(Service::ParameterStore, env).unwrap()
}

fn error<T>(code: ErrorCode, message: &str) -> Result<T> {
    Err(SecretError::new(code, message))
}

fn read_in(store: &Aws, body: &str) -> Result<BTreeMap<String, String>> {
    read(store, &store.login().ok().unwrap(), body)
}

fn probe_in(store: &Aws, body: &str) -> Result<String> {
    probe(store, &store.login().ok().unwrap(), body)
}

/// The request for an action.
fn seen(server: &Server, wanted: &str) -> Request {
    let seen = server.seen().into_iter();
    seen.rev().find(|r| action(r) == wanted).unwrap()
}

#[test]
fn a_reference_has_a_name_one_version_and_maybe_a_field() {
    let arn = "arn:aws:secretsmanager:us-east-1:1:secret:db-AbCdEf";
    let body = format!("{arn}?version-id=v1#user");
    let secret = Field::parse(Service::SecretsManager, &body).unwrap();
    assert_eq!(secret.id, arn);
    assert_eq!(secret.version, Some(("version-id", "v1")));
    assert_eq!(secret.field, "user");
    let parameter = Field::parse(Service::ParameterStore, "/app/token?label=prod").unwrap();
    assert_eq!(parameter.id, "/app/token");
    assert_eq!(parameter.version, Some(("label", "prod")));
    assert_eq!(parameter.field, "");
}

#[test]
fn a_reference_that_could_be_read_in_two_ways_is_refused() {
    let secrets = [
        "",
        "#f",
        "db#",
        "db?version-stage=",
        "db?version-stage=A&version-id=b",
        "db?label=x",
    ];
    for body in secrets {
        let found = code(Field::parse(Service::SecretsManager, body));
        assert_eq!(found, Some(ErrorCode::IoSecretRef), "{body}");
    }
    for body in [
        "/p?version=0",
        "/p?version=-1",
        "/p?version-stage=AWSCURRENT",
    ] {
        let found = code(Field::parse(Service::ParameterStore, body));
        assert_eq!(found, Some(ErrorCode::IoSecretRef), "{body}");
    }
}

/// What a configuration is refused with.
fn refused<const N: usize>(variables: [(&str, &str); N]) -> SecretError {
    let opened = Aws::open(Service::SecretsManager, &env(variables));
    opened.err().unwrap()
}

fn misconfigured(why: &str) -> SecretError {
    SecretError::new(ErrorCode::IoSecretProvider, format!("aws-sm: {why}"))
}

#[test]
fn a_region_is_needed() {
    assert_eq!(
        refused([KEYS[0], KEYS[1], NOWHERE]),
        misconfigured("no region: set AWS_REGION, or a region in the profile")
    );
}

#[test]
fn credentials_that_are_not_whole_are_refused() {
    let refused = |variable| refused([variable, REGION, NOWHERE]);
    assert_eq!(
        refused(KEYS[0]),
        misconfigured("AWS_ACCESS_KEY_ID is set but AWS_SECRET_ACCESS_KEY is not")
    );
    assert_eq!(
        refused(("AWS_WEB_IDENTITY_TOKEN_FILE", "/t")),
        misconfigured("AWS_WEB_IDENTITY_TOKEN_FILE is set but AWS_ROLE_ARN is not")
    );
    assert_eq!(
        refused(("AWS_PROFILE", "nope")),
        misconfigured("no profile 'nope' in the shared config or credentials file")
    );
}

const SSO: &str = "[profile sso]\nsso_session = corp\nregion = eu-west-1\n";

#[test]
fn a_profile_that_signs_in_through_the_cli_needs_it() {
    let home = TempDir::new();
    let config = home.write("config", SSO);
    let path = home.join("");
    assert_eq!(
        refused([
            ("AWS_CONFIG_FILE", &config),
            ("AWS_PROFILE", "sso"),
            ("HOME", &path),
            ("PATH", &path)
        ]),
        misconfigured(
            "profile 'sso' signs in through the AWS CLI (aws configure export-credentials), and 'aws' is not on PATH"
        )
    );
}

#[test]
fn no_credentials_are_refused_when_there_is_no_instance_to_ask() {
    let disabled = ("AWS_EC2_METADATA_DISABLED", "true");
    let refused = refused([REGION, disabled, NOWHERE]);
    assert_eq!(refused.code, ErrorCode::IoSecretProvider);
}

#[test]
fn the_address_is_that_of_the_region_or_the_one_given() {
    let china = ("AWS_REGION", "cn-north-1");
    assert_eq!(
        secrets(&env([KEYS[0], KEYS[1], china, NOWHERE])).target(),
        "https://secretsmanager.cn-north-1.amazonaws.com.cn"
    );
    let region = ("AWS_DEFAULT_REGION", "us-east-2");
    let given = ("AWS_ENDPOINT_URL_SSM", "http://localhost:4566/");
    let store = parameters(&env([KEYS[0], KEYS[1], region, given, NOWHERE]));
    assert_eq!(store.target(), "http://localhost:4566");
    assert_eq!(store.scheme(), "aws-ssm");
}

/// What a login gives a check to report.
fn login(env: &Variables) -> Result<String> {
    secrets(env).login().map(|session| session.summary)
}

/// That for the caller, whose credentials are from somewhere.
fn caller(how: &str) -> Result<String> {
    Ok(format!("{how}, arn:aws:iam::123456789012:user/ci"))
}

#[test]
fn a_login_is_signed_with_the_keys_and_says_who_they_are() {
    let server = script([]);
    let mut env = with_keys(&server);
    env.insert("AWS_SESSION_TOKEN".into(), "tok".into());
    assert_eq!(login(&env), caller("environment"));
    let request = &server.seen()[0];
    let authorization = request.header("authorization").unwrap();
    assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKID/"));
    assert_contains!(authorization, "/eu-west-1/sts/aws4_request");
    assert_eq!(request.header("x-amz-security-token"), Some("tok"));
}

#[test]
fn credentials_that_sts_rejects_are_reported() {
    let body = "<ErrorResponse><Error><Code>ExpiredToken</Code><Message>The security token included in the request is expired</Message></Error></ErrorResponse>";
    let server = script([("sts:GetCallerIdentity", 403, body)]);
    let why = "aws-sm: STS: ExpiredToken: The security token included in the request is expired";
    assert_eq!(
        login(&with_keys(&server)),
        error(ErrorCode::IoSecretAuth, why)
    );
}

#[test]
fn a_profile_has_its_keys_in_one_file_and_its_region_in_another() {
    let (home, server) = (TempDir::new(), script([]));
    let keys = "[dev]\naws_access_key_id = AKDEV\naws_secret_access_key = s\n";
    let credentials = home.write("credentials", keys);
    let config = home.write("config", "[profile dev]\nregion = ap-northeast-1\n");
    let env = at(
        &server,
        [
            ("AWS_SHARED_CREDENTIALS_FILE", &credentials),
            ("AWS_CONFIG_FILE", &config),
            ("AWS_PROFILE", "dev"),
            NOWHERE,
        ],
    );
    assert_eq!(login(&env), caller("profile dev"));
}

#[test]
fn a_profile_may_have_a_command_that_prints_its_credentials() {
    let (home, server) = (TempDir::new(), script([]));
    let config = r#"[default]
region = eu-west-1
credential_process = printf '{"Version":1,"AccessKeyId":"AKPROC","SecretAccessKey":"s","SessionToken":"st"}'
[profile broken]
region = eu-west-1
credential_process = sh -c 'echo expired >&2; exit 1'
"#;
    let config = home.write("config", config);
    let mut env = at(&server, [("AWS_CONFIG_FILE", &config), NOWHERE]);
    let how = "credential_process of profile 'default'";
    assert_eq!(login(&env), caller(how));
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("x-amz-security-token"), Some("st"));
    env.insert("AWS_PROFILE".into(), "broken".into());
    let why = "aws-sm: credential_process of profile 'broken' failed: expired";
    assert_eq!(login(&env), error(ErrorCode::IoSecretAuth, why));
}

#[test]
fn the_cli_is_asked_for_the_credentials_of_a_profile_with_sso() {
    let (home, server) = (TempDir::new(), script([]));
    let config = home.write("config", SSO);
    let aws = r#"[ "$*" = 'configure export-credentials --profile sso --format process' ] || exit 2
echo '{"Version":1,"AccessKeyId":"AKSSO","SecretAccessKey":"s"}'
"#;
    home.script("aws", aws);
    let env = at(
        &server,
        [
            ("AWS_CONFIG_FILE", &config),
            ("AWS_PROFILE", "sso"),
            ("PATH", &home.join("")),
            NOWHERE,
        ],
    );
    let how = "profile 'sso' (aws configure export-credentials)";
    assert_eq!(login(&env), caller(how));
}

#[test]
fn a_web_identity_is_exchanged_for_credentials_without_a_signature() {
    let (home, assume) = (TempDir::new(), "sts:AssumeRoleWithWebIdentity");
    let body = "<R><Credentials><AccessKeyId>AKWEB</AccessKeyId><SecretAccessKey>s</SecretAccessKey><SessionToken>web+tok</SessionToken></Credentials></R>";
    let server = script([(assume, 200, body)]);
    let token = home.write("token", "jwt\n");
    let env = at(
        &server,
        [
            ("AWS_WEB_IDENTITY_TOKEN_FILE", &token),
            ("AWS_ROLE_ARN", "arn:aws:iam::1:role/ci"),
            REGION,
            NOWHERE,
        ],
    );
    assert_eq!(login(&env), caller("web identity, arn:aws:iam::1:role/ci"));
    let [assume, identity] = &server.seen()[..] else {
        panic!("not two requests")
    };
    assert_eq!(assume.header("authorization"), None);
    assert_contains!(assume.body, "WebIdentityToken=jwt");
    assert_eq!(identity.header("x-amz-security-token"), Some("web+tok"));
}

#[test]
fn a_container_is_given_credentials_for_its_token() {
    let body = r#"{"AccessKeyId": "AKECS", "SecretAccessKey": "s", "Token": "t"}"#;
    let server = script([("GET /creds", 200, body)]);
    let url = format!("{}/creds", server.address());
    let env = at(
        &server,
        [
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", &url),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "Bearer x"),
            REGION,
            NOWHERE,
        ],
    );
    assert_eq!(login(&env), caller("the container credentials endpoint"));
    assert_eq!(server.seen()[0].header("authorization"), Some("Bearer x"));
}

#[test]
fn an_instance_is_given_the_credentials_of_its_role() {
    let role = "GET /latest/meta-data/iam/security-credentials/web-role";
    let keys = r#"{"AccessKeyId": "AKEC2", "SecretAccessKey": "s", "Token": "t"}"#;
    let roles = "GET /latest/meta-data/iam/security-credentials/";
    let server = script([
        ("PUT /latest/api/token", 200, "imds-token"),
        (roles, 200, "web-role\n"),
        (role, 200, keys),
    ]);
    let endpoint = "AWS_EC2_METADATA_SERVICE_ENDPOINT";
    let here = at(&server, [(endpoint, &server.address()), REGION, NOWHERE]);
    assert_eq!(login(&here), caller("the instance metadata service"));
    for request in &server.seen()[1..3] {
        let token = request.header("x-aws-ec2-metadata-token");
        assert_eq!(token, Some("imds-token"));
    }
    let nowhere = env([(endpoint, "http://127.0.0.1:1"), REGION, NOWHERE]);
    let why = "aws-sm: no credentials: none in the environment or the shared files, and no instance metadata service answered";
    assert_eq!(login(&nowhere), error(ErrorCode::IoSecretAuth, why));
}

const GET: &str = "secretsmanager.GetSecretValue";

fn body_of(server: &Server, action: &str) -> Json {
    Json::parse(&seen(server, action).body).unwrap()
}

#[test]
fn a_secret_is_its_value_and_each_key_when_it_is_an_object() {
    let body = r#"{"SecretString": "{\"user\":\"app\",\"port\":5432,\"none\":null}"}"#;
    let server = script([(GET, 200, body)]);
    let store = secrets(&with_keys(&server));
    let fields = read_in(&store, "prod/db?version-stage=AWSPREVIOUS#user").unwrap();
    let expected = [
        ("", r#"{"user":"app","port":5432,"none":null}"#),
        ("port", "5432"),
        ("user", "app"),
    ];
    assert_eq!(fields, expected.map(|(k, v)| (k.into(), v.into())).into());
    let asked = r#"{"SecretId": "prod/db", "VersionStage": "AWSPREVIOUS"}"#;
    assert_eq!(body_of(&server, GET), Json::parse(asked).unwrap());
}

#[test]
fn a_binary_secret_is_its_base64() {
    let server = script([(GET, 200, r#"{"SecretBinary": "AAEC"}"#)]);
    let store = secrets(&with_keys(&server));
    assert_eq!(read_in(&store, "bin"), whole("AAEC"));
}

#[test]
fn a_secret_named_by_an_arn_is_read_in_its_region() {
    let server = script([(GET, 200, r#"{"SecretString": "v"}"#)]);
    let arn = "arn:aws:secretsmanager:ap-south-1:1:secret:db-AbCdEf";
    read_in(&secrets(&with_keys(&server)), arn).unwrap();
    let request = seen(&server, GET);
    let authorization = request.header("authorization").unwrap();
    assert_contains!(authorization, "/ap-south-1/secretsmanager/aws4_request");
}

#[test]
fn each_refusal_of_a_service_is_named_in_its_own_way() {
    for (status, body, code, why) in [
        (
            400,
            r#"{"__type": "com.amazonaws.secretsmanager#ResourceNotFoundException", "message": "Secrets Manager can't find the specified secret."}"#,
            ErrorCode::IoSecretNotFound,
            "aws-sm: 'prod/db': ResourceNotFoundException: Secrets Manager can't find the specified secret.",
        ),
        (
            400,
            r#"{"__type": "com.amazonaws.secretsmanager#AccessDeniedException", "message": "not authorized"}"#,
            ErrorCode::IoSecretAuth,
            "aws-sm: 'prod/db': AccessDeniedException: not authorized",
        ),
        (
            500,
            r#"{"__type": "com.amazonaws.secretsmanager#InternalServiceError", "message": "boom"}"#,
            ErrorCode::IoSecretUnreachable,
            "aws-sm: unexpected response (status 500): InternalServiceError: boom",
        ),
    ] {
        let server = script([(GET, status, body)]);
        let store = secrets(&with_keys(&server));
        assert_eq!(read_in(&store, "prod/db#user"), error(code, why));
    }
}

#[test]
fn a_parameter_is_read_decrypted_at_its_version() {
    let get = "AmazonSSM.GetParameter";
    let body = r#"{"Parameter": {"Value": "s3cret", "Type": "SecureString"}}"#;
    let server = script([(get, 200, body)]);
    let store = parameters(&with_keys(&server));
    assert_eq!(read_in(&store, "/app/token?version=3"), whole("s3cret"));
    let asked = r#"{"Name": "/app/token:3", "WithDecryption": true}"#;
    assert_eq!(body_of(&server, get), Json::parse(asked).unwrap());
}

const DESCRIBE: &str = "secretsmanager.DescribeSecret";

#[test]
fn a_version_is_looked_for_in_the_description() {
    let body = r#"{"VersionIdsToStages": {"v1": ["AWSCURRENT"], "v0": ["AWSPREVIOUS"]}}"#;
    let server = script([(DESCRIBE, 200, body)]);
    let store = secrets(&with_keys(&server));
    assert_eq!(
        probe_in(&store, "prod/db#user"),
        Ok("found, version stage AWSCURRENT (read permission not checked)".into())
    );
    assert_eq!(
        probe_in(&store, "prod/db?version-id=v0"),
        Ok("found, version v0 (read permission not checked)".into())
    );
    let why = "aws-sm: 'prod/db?version-stage=OLD': no version has the stage 'OLD'";
    assert_eq!(
        probe_in(&store, "prod/db?version-stage=OLD"),
        error(ErrorCode::IoSecretNotFound, why)
    );
    assert!(server.seen().iter().all(|r| action(r) != GET));
}

#[test]
fn a_secret_to_be_deleted_is_missing_and_one_not_to_be_described_unchecked() {
    let body = r#"{"VersionIdsToStages": {"v1": ["AWSCURRENT"]}, "DeletedDate": 1}"#;
    let server = script([(DESCRIBE, 200, body)]);
    let deleted = probe_in(&secrets(&with_keys(&server)), "prod/db");
    assert_eq!(code(deleted), Some(ErrorCode::IoSecretNotFound));
    let denied = r#"{"__type": "x#AccessDeniedException", "message": "no"}"#;
    let server = script([(DESCRIBE, 400, denied)]);
    assert_eq!(
        probe_in(&secrets(&with_keys(&server)), "prod/db"),
        Ok("existence not checked: no permission to describe it".into())
    );
}

#[test]
fn a_parameter_is_looked_for_in_the_descriptions() {
    let body = r#"{"Parameters": [{"Name": "/app/token", "Type": "SecureString", "Version": 2}]}"#;
    let server = script([("AmazonSSM.DescribeParameters", 200, body)]);
    let store = parameters(&with_keys(&server));
    assert_eq!(
        probe_in(&store, "/app/token"),
        Ok("found, SecureString, latest version 2 (read permission not checked)".into())
    );
    let why = "aws-ssm: '/app/token?version=3': version 3 does not exist (latest 2)";
    assert_eq!(
        probe_in(&store, "/app/token?version=3"),
        error(ErrorCode::IoSecretNotFound, why)
    );
}

#[test]
fn the_fields_of_one_secret_are_from_one_read() {
    let body = r#"{"SecretString": "{\"user\":\"app\",\"password\":\"pw\"}"}"#;
    let server = script([(GET, 200, body)]);
    let mut env = with_keys(&server);
    env.extend(crate::secret_tools::env([
        ("LASK_SECRETS", "aws-sm"),
        ("U", "{aws-sm://prod/db#user}"),
        ("P", "{aws-sm://prod/db#password}"),
        ("W", "{aws-sm://prod/db}"),
    ]));
    let resolver = Resolver::new(env);
    let read = |name| resolver.read(&Secrets::default(), name).unwrap().unwrap();
    assert_eq!(
        ["U", "P", "W"].map(read),
        ["app", "pw", r#"{"user":"app","password":"pw"}"#]
    );
    let seen = server.seen();
    assert_eq!(seen.iter().filter(|r| action(r) == GET).count(), 1);
}
