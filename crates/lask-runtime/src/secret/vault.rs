//! The scheme `vault` (spec 9.8): HashiCorp Vault, and OpenBao, which has
//! the same HTTP API.
//!
//! A reference is `vault://<path>[?version=<n>]#<field>`, with the path as
//! `vault kv get` takes it. Whether it is on a mount of KV version 2, where
//! the API has `data/` in the path and keeps versions, is asked of the
//! server, as the CLI of Vault does.
//!
//! The configuration is in Vault's own variables, so that an environment
//! that is set up for its CLI works as it is, with `VAULT_ROLE_ID` and
//! `VAULT_SECRET_ID` for a login with AppRole.

use std::fs;
use std::path::Path;
use std::time::Duration;

use lask_eval::text::strip;
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use ureq::tls::{Certificate, PemItem, parse_pem};

use super::json::{at, fields, int_at, text_at, texts_at};
use super::{Credential, Locator, Result, Secret, SecretError, Session, Store, Variables, set};
use crate::http::{Call, Client, Response};

const PATIENCE: Duration = Duration::from_secs(10);

/// What a reference names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field<'a> {
    pub path: &'a str,
    pub version: Option<u32>,
    pub field: &'a str,
}

impl<'a> Field<'a> {
    /// ```
    /// use lask_runtime::secret::vault::Field;
    ///
    /// let parts = |body| Field::parse(body).map(|f| (f.path, f.version, f.field));
    /// assert_eq!(parts("secret/app#password"), Ok(("secret/app", None, "password")));
    /// assert_eq!(parts("secret/cert?version=3#key"), Ok(("secret/cert", Some(3), "key")));
    /// assert_eq!(
    ///     parts("secret/app").unwrap_err().message,
    ///     "malformed vault reference 'secret/app': a field is required, as in 'secret/app#field'"
    /// );
    /// ```
    pub fn parse(body: &'a str) -> Result<Field<'a>> {
        let bad = |why: &str| {
            let message = format!("malformed vault reference '{body}': {why}");
            Err(SecretError::new(ErrorCode::IoSecretRef, message))
        };
        let (place, field) = body.split_once('#').unwrap_or((body, ""));
        if field.is_empty() {
            return bad(&format!("a field is required, as in '{place}#field'"));
        }
        let (path, query) = match place.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (place, None),
        };
        if path.split('/').any(|name| ["", ".", ".."].contains(&name)) {
            return bad(
                "the path must be one or more '/'-separated names, with no leading or trailing '/'",
            );
        }
        let version = match query.map(|q| q.strip_prefix("version=")) {
            None => None,
            Some(Some(version)) if !version.contains('&') => match version.parse() {
                Ok(n) if n > 0 => Some(n),
                _ => return bad("version must be a positive integer"),
            },
            Some(_) => return bad("the only parameter a reference takes is version"),
        };
        Ok(Field {
            path,
            version,
            field,
        })
    }

    /// `?version=<n>`, or nothing for the latest.
    fn query(&self) -> String {
        let query = self.version.map(|v| format!("?version={v}"));
        query.unwrap_or_default()
    }

    fn not_found(&self, why: &str) -> SecretError {
        let message = format!("vault: '{}{}': {why}", self.path, self.query());
        SecretError::new(ErrorCode::IoSecretNotFound, message)
    }
}

enum Auth {
    /// The token, and where it is from.
    Token(String, TokenSource),
    AppRole {
        role: String,
        secret: String,
    },
}

#[derive(Clone, Copy)]
enum TokenSource {
    Variable,
    File,
}

pub struct Vault {
    address: String,
    namespace: Option<String>,
    auth: Auth,
    client: Client,
}

impl Vault {
    /// The store that the environment configures. What is wrong with that
    /// is reported before any request.
    pub fn open(env: &Variables) -> Result<Vault> {
        let bad = |why: String| {
            let message = format!("vault: {why}");
            SecretError::new(ErrorCode::IoSecretProvider, message)
        };
        let set = |name| set(env, name);
        let address = set("VAULT_ADDR").ok_or_else(|| bad("VAULT_ADDR is not set".into()))?;
        if !["http://", "https://"]
            .iter()
            .any(|s| address.starts_with(s))
        {
            return Err(bad(format!(
                "VAULT_ADDR must be an http:// or https:// URL, not '{address}'"
            )));
        }
        let token = set("VAULT_TOKEN").map(str::to_string);
        let auth = match (token, set("VAULT_ROLE_ID"), set("VAULT_SECRET_ID")) {
            (Some(token), _, _) => Auth::Token(token, TokenSource::Variable),
            (None, Some(role), Some(secret)) => Auth::AppRole {
                role: role.into(),
                secret: secret.into(),
            },
            (None, Some(_), None) => {
                let why = "VAULT_ROLE_ID is set but VAULT_SECRET_ID is not";
                return Err(bad(why.into()));
            }
            (None, None, Some(_)) => {
                let why = "VAULT_SECRET_ID is set but VAULT_ROLE_ID is not";
                return Err(bad(why.into()));
            }
            (None, None, None) => match token_file(env) {
                Some(token) => Auth::Token(token, TokenSource::File),
                None => {
                    let why = "no credentials: set VAULT_TOKEN, or VAULT_ROLE_ID and \
                               VAULT_SECRET_ID, or run `vault login`";
                    return Err(bad(why.into()));
                }
            },
        };
        let trusted = match set("VAULT_CACERT") {
            None => None,
            Some(path) => match certificates(Path::new(path)) {
                found if found.is_empty() => {
                    return Err(bad(format!(
                        "VAULT_CACERT: no certificate could be read from '{path}'"
                    )));
                }
                found => Some(found),
            },
        };
        Ok(Vault {
            address: address.trim_end_matches('/').into(),
            namespace: set("VAULT_NAMESPACE").map(str::to_string),
            auth,
            client: Client::direct(trusted),
        })
    }

    /// One request to `/v1/<path>`.
    ///
    /// No redirect is left to the client, which would follow any of them
    /// with the token. A standby node answers 307 or 308 with the address
    /// of the active one, and that one redirect is followed, as the CLI of
    /// Vault does. Any other, a second one, or one from https to http is a
    /// failure.
    fn call(
        &self,
        token: Option<&str>,
        method: &str,
        path: &str,
        body: Option<&Json>,
    ) -> Result<Reply> {
        let body = body.map(Json::to_string);
        let mut headers = Vec::new();
        let mut header = |name: &str, value: &str| headers.push((name.into(), value.into()));
        if let Some(token) = token {
            header("X-Vault-Token", token);
        }
        if let Some(namespace) = &self.namespace {
            header("X-Vault-Namespace", namespace);
        }
        if body.is_some() {
            header("Content-Type", "application/json");
        }
        let send = |url: &str| {
            self.client.send(&Call {
                method,
                url,
                headers: &headers,
                body: body.as_deref().map(str::as_bytes),
                timeout: PATIENCE,
            })
        };
        let is_redirect = |r: &Response| (300..400).contains(&r.status);
        let answer = || {
            let url = format!("{}/v1/{path}", self.address);
            let first = send(&url)?;
            if !is_redirect(&first) {
                return Ok(first);
            }
            if ![307, 308].contains(&first.status) {
                return Err(format!("refused a redirect with status {}", first.status));
            }
            let second = send(&redirect_target(&url, first.header("location"))?)?;
            match is_redirect(&second) {
                true => Err("redirected more than once".into()),
                false => Ok(second),
            }
        };
        let response = answer().map_err(|why| {
            let message = format!("vault: {}: {why}", self.address);
            SecretError::new(ErrorCode::IoSecretUnreachable, message)
        })?;
        Ok(Reply {
            status: response.status,
            body: Json::parse(&response.text()).unwrap_or(Json::Null),
        })
    }

    /// Where a path is, which the server is asked. When it does not say,
    /// for want of the permission, the path is taken as written, as the CLI
    /// of Vault does.
    fn layout<'a>(&self, token: &str, field: &Field<'a>) -> Result<Layout<'a>> {
        let about = format!("sys/internal/ui/mounts/{}", field.path);
        let layout = self.call(Some(token), "GET", &about, None).ok();
        let layout = layout.filter(|r| r.status == 200).and_then(|r| {
            let text = |path: &[&str]| text_at(&r.body, path);
            let mount = text(&["data", "path"])?;
            let is_kv2 = text(&["data", "type"]) == Some("kv")
                && text(&["data", "options", "version"]) == Some("2");
            let rest = field.path.strip_prefix(mount)?;
            is_kv2.then(|| Layout::Kv2(mount.into(), rest))
        });
        let layout = layout.unwrap_or(Layout::Plain(field.path));
        if matches!(layout, Layout::Plain(_)) && field.version.is_some() {
            let why = "is not on a KV version 2 mount, so it has no versions";
            let message = format!("vault: '{}' {why}", field.path);
            return Err(SecretError::new(ErrorCode::IoSecretRef, message));
        }
        Ok(layout)
    }

    /// Whether the version of a secret exists, from its metadata, which
    /// has no value in it.
    fn existence(&self, token: &str, field: &Field, metadata: &str) -> Result<String> {
        let reply = self.call(Some(token), "GET", metadata, None)?;
        match reply.status {
            200 => {}
            404 => return Err(field.not_found("no secret at this path")),
            // Policies often grant data/ and not metadata/.
            403 => return Ok("readable (existence not checked: no access to metadata)".into()),
            _ => return Err(reply.unexpected()),
        }
        let current = int_at(&reply.body, &["data", "current_version"]).unwrap_or(0);
        let wanted = field.version.map_or(current, i64::from);
        let version = at(&reply.body, &["data", "versions", &wanted.to_string()]);
        let is_live = |version: &Json| {
            version.get("destroyed") != Some(&Json::Bool(true))
                && text_at(version, &["deletion_time"]).is_none_or(str::is_empty)
        };
        if wanted > 0 && version.is_some_and(is_live) {
            let latest = if field.version.is_none() {
                " (latest)"
            } else {
                ""
            };
            return Ok(format!("readable, version {wanted}{latest}"));
        }
        Err(field.not_found(&format!(
            "version {wanted} does not exist or was deleted (latest {current})"
        )))
    }
}

/// The token that `vault login` leaves.
fn token_file(env: &Variables) -> Option<String> {
    let token = fs::read_to_string(Path::new(env.get("HOME")?).join(".vault-token")).ok()?;
    Some(strip(&token).to_string()).filter(|t| !t.is_empty())
}

/// The certificates in a file, or in the files of a directory.
fn certificates(path: &Path) -> Vec<Certificate<'static>> {
    let files = match fs::read_dir(path) {
        Ok(entries) => entries.flatten().map(|e| e.path()).collect(),
        Err(_) => vec![path.to_path_buf()],
    };
    let read = files.iter().filter_map(|f| fs::read(f).ok());
    let items = read.flat_map(|pem| parse_pem(&pem).collect::<Vec<_>>());
    let certificate = |item| match item {
        Ok(PemItem::Certificate(certificate)) => Some(certificate),
        _ => None,
    };
    items.filter_map(certificate).collect()
}

/// Where a redirect from a URL leads, or why it is not followed. A path is
/// taken from the origin of the URL. A redirect from https to http would
/// send the token in the clear.
///
/// ```
/// use lask_runtime::secret::vault::redirect_target;
///
/// let from = "https://standby:8200/v1/a";
/// assert_eq!(
///     redirect_target(from, Some("https://active:8200/v1/a")).unwrap(),
///     "https://active:8200/v1/a"
/// );
/// assert_eq!(
///     redirect_target("http://standby:8200/v1/a", Some("/v1/b")).unwrap(),
///     "http://standby:8200/v1/b"
/// );
/// assert_eq!(
///     redirect_target(from, Some("http://active:8200/v1/a")).unwrap_err(),
///     "refused a redirect from https to http: 'http://active:8200/v1/a'"
/// );
/// ```
pub fn redirect_target(from: &str, location: Option<&str>) -> std::result::Result<String, String> {
    let to = location.ok_or("redirected with no location")?;
    let (scheme, rest) = from.split_once("://").unwrap_or(("", from));
    if to.starts_with("http://") && scheme == "https" {
        return Err(format!("refused a redirect from https to http: '{to}'"));
    }
    if to.starts_with("https://") || to.starts_with("http://") {
        return Ok(to.into());
    }
    if to.starts_with('/') && !to.starts_with("//") {
        let host = rest.split('/').next().unwrap_or_default();
        return Ok(format!("{scheme}://{host}{to}"));
    }
    Err(format!("refused a redirect to '{to}'"))
}

struct Reply {
    status: u16,
    /// Null when it is no JSON.
    body: Json,
}

impl Reply {
    /// The errors that Vault puts in an answer, to follow a message.
    fn errors(&self) -> String {
        let errors = texts_at(&self.body, &["errors"]);
        if errors.is_empty() {
            return String::new();
        }
        let words = |e: &&str| e.split_whitespace().collect::<Vec<_>>().join(" ");
        let errors: Vec<String> = errors.iter().map(words).collect();
        format!(": {}", errors.join("; "))
    }

    fn unexpected(&self) -> SecretError {
        let (status, errors) = (self.status, self.errors());
        let message = format!("vault: unexpected response (status {status}){errors}");
        SecretError::new(ErrorCode::IoSecretUnreachable, message)
    }
}

/// Where a path is in the API.
enum Layout<'a> {
    /// On a mount of KV version 2, with the rest of the path: the API has
    /// `<mount>data/<rest>`, and the versions in `<mount>metadata/<rest>`.
    Kv2(String, &'a str),
    /// As written.
    Plain(&'a str),
}

impl Layout<'_> {
    fn data(&self) -> String {
        match self {
            Layout::Kv2(mount, rest) => format!("{mount}data/{rest}"),
            Layout::Plain(path) => path.to_string(),
        }
    }
}

fn token_of(session: &Session) -> &str {
    match &session.credential {
        Credential::Token(token) => token,
        _ => "",
    }
}

/// `<how>, ttl 59m, policies [default]`.
fn summary(how: &str, ttl: Option<i64>, policies: &[&str]) -> String {
    let ttl = match ttl {
        None => "ttl unknown".into(),
        Some(0) => "no expiry".into(),
        Some(ttl) => format!("ttl {}", duration(ttl)),
    };
    format!("{how}, {ttl}, policies [{}]", policies.join(", "))
}

/// Seconds as Vault writes a duration.
///
/// ```
/// use lask_runtime::secret::vault::duration;
///
/// assert_eq!(duration(3540), "59m");
/// assert_eq!(duration(7385), "2h3m5s");
/// ```
pub fn duration(seconds: i64) -> String {
    let parts = [
        (seconds / 3600, "h"),
        (seconds % 3600 / 60, "m"),
        (seconds % 60, "s"),
    ];
    let parts = parts.iter().filter(|(n, _)| *n > 0);
    let text: String = parts.map(|(n, unit)| format!("{n}{unit}")).collect();
    if text.is_empty() { "0s".into() } else { text }
}

fn rejected(why: String) -> SecretError {
    SecretError::new(ErrorCode::IoSecretAuth, format!("vault: {why}"))
}

impl Store for Vault {
    fn scheme(&self) -> &'static str {
        "vault"
    }

    fn target(&self) -> String {
        self.address.clone()
    }

    fn locate(&self, body: &str) -> Result<Locator> {
        let field = Field::parse(body)?;
        Ok(Locator {
            key: format!("{}{}", field.path, field.query()),
            field: field.field.into(),
            body: body.into(),
        })
    }

    /// A standby answers reads by forwarding them, so it can be reached. A
    /// server that is sealed or not initialized answers none.
    fn health(&self) -> Option<Result<String>> {
        let health = || {
            let reply = self.call(None, "GET", "sys/health", None)?;
            let version = text_at(&reply.body, &["version"]);
            let version = version.map(|v| format!(", v{v}")).unwrap_or_default();
            let down = match reply.status {
                200 => return Ok(format!("active{version}")),
                429 => return Ok(format!("standby{version}")),
                473 => return Ok(format!("performance standby{version}")),
                472 => "a disaster recovery secondary".into(),
                501 => "not initialized".into(),
                503 => "sealed".into(),
                status => format!("answering with status {status}"),
            };
            let message = format!("vault: {} is {down}", self.address);
            Err(SecretError::new(ErrorCode::IoSecretUnreachable, message))
        };
        Some(health())
    }

    fn login(&self) -> Result<Session> {
        match &self.auth {
            Auth::Token(token, source) => {
                let reply = self.call(Some(token), "GET", "auth/token/lookup-self", None)?;
                let (how, place) = match source {
                    TokenSource::Variable => ("token", "VAULT_TOKEN"),
                    TokenSource::File => ("token file", "~/.vault-token"),
                };
                match reply.status {
                    200 => Ok(Session {
                        credential: Credential::Token(token.clone()),
                        summary: summary(
                            how,
                            int_at(&reply.body, &["data", "ttl"]),
                            &texts_at(&reply.body, &["data", "policies"]),
                        ),
                    }),
                    403 => Err(rejected(format!(
                        "the token from {place} was rejected (expired or revoked?){}",
                        reply.errors()
                    ))),
                    _ => Err(reply.unexpected()),
                }
            }
            Auth::AppRole { role, secret } => {
                let login = Json::object([
                    ("role_id", Json::string(role.as_str())),
                    ("secret_id", Json::string(secret.as_str())),
                ]);
                let reply = self.call(None, "POST", "auth/approle/login", Some(&login))?;
                let token = text_at(&reply.body, &["auth", "client_token"]);
                match (reply.status, token) {
                    (200, Some(token)) => Ok(Session {
                        credential: Credential::Token(token.into()),
                        summary: summary(
                            "approle",
                            int_at(&reply.body, &["auth", "lease_duration"]),
                            &texts_at(&reply.body, &["auth", "policies"]),
                        ),
                    }),
                    (400 | 403, _) => {
                        Err(rejected(format!("AppRole login failed{}", reply.errors())))
                    }
                    _ => Err(reply.unexpected()),
                }
            }
        }
    }

    /// The capabilities of the token on the path, and for KV version 2 the
    /// metadata.
    fn probe(&self, session: &Session, locator: &Locator) -> Result<String> {
        let (token, field) = (token_of(session), Field::parse(&locator.body)?);
        let layout = self.layout(token, &field)?;
        let path = layout.data();
        let asked = Json::Array(vec![Json::string(path.as_str())]);
        let asked = Json::object([("paths", asked)]);
        let reply = self.call(Some(token), "POST", "sys/capabilities-self", Some(&asked))?;
        if reply.status != 200 {
            return Err(reply.unexpected());
        }
        let granted = texts_at(&reply.body, &[&path]);
        if !granted.iter().any(|c| ["read", "root"].contains(c)) {
            let granted = granted.join(", ");
            return Err(rejected(format!(
                "no read capability on '{path}' (capabilities: {granted})"
            )));
        }
        match layout {
            Layout::Plain(_) => Ok("readable".into()),
            Layout::Kv2(mount, rest) => {
                self.existence(token, &field, &format!("{mount}metadata/{rest}"))
            }
        }
    }

    fn read(&self, session: &Session, locator: &Locator) -> Result<Secret> {
        let (token, field) = (token_of(session), Field::parse(&locator.body)?);
        let layout = self.layout(token, &field)?;
        let path = layout.data() + &field.query();
        let reply = self.call(Some(token), "GET", &path, None)?;
        match reply.status {
            200 => {}
            404 => return Err(field.not_found("no secret at this path")),
            403 => {
                let (path, errors) = (field.path, reply.errors());
                return Err(rejected(format!(
                    "permission denied reading '{path}'{errors}"
                )));
            }
            400 => {
                let why = format!("the store refused the request{}", reply.errors());
                return Err(field.not_found(&why));
            }
            _ => return Err(reply.unexpected()),
        }
        let data: &[&str] = match layout {
            Layout::Kv2(..) => &["data", "data"],
            Layout::Plain(_) => &["data"],
        };
        let fields = at(&reply.body, data).and_then(fields);
        let lease = text_at(&reply.body, &["lease_id"]).filter(|l| !l.is_empty());
        Ok(Secret {
            fields: fields.ok_or_else(|| field.not_found("the version was deleted"))?,
            lease: lease.map(str::to_string),
        })
    }

    fn release(&self, session: &Session, lease: &str) {
        let lease = Json::object([("lease_id", Json::string(lease))]);
        // It expires on its own when it is not given back.
        let _kept = self.call(
            Some(token_of(session)),
            "PUT",
            "sys/leases/revoke",
            Some(&lease),
        );
    }
}
