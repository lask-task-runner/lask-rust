//! The schemes `aws-sm` and `aws-ssm` (spec 9.8): AWS Secrets Manager, and
//! the Parameter Store of AWS Systems Manager, over HTTP.
//!
//! The configuration and the credentials are in AWS's own variables and
//! files, so that an environment that is set up for its CLI works as it is.

mod signature;
mod source;

use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use lask_eval::text::strip;
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use ureq::http::Uri;

use super::json::{fields, int_at, items_at, text_at, texts_at};
use super::tool::{self, first_line};
use super::{
    Credential, Locator, Result, Secret, SecretError, Session, Store, Variables, WHOLE, set,
};
use crate::http::{Call, Client, Response};
pub use signature::{Keys, Request, sign};
use source::Source;
pub use source::parse_ini;

const PATIENCE: Duration = Duration::from_secs(10);

/// The metadata services are local: they answer at once, or there is none.
const LOCAL_PATIENCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    SecretsManager,
    ParameterStore,
}

impl Service {
    fn scheme(self) -> &'static str {
        match self {
            Service::SecretsManager => "aws-sm",
            Service::ParameterStore => "aws-ssm",
        }
    }

    fn endpoint(self) -> Endpoint {
        match self {
            Service::SecretsManager => {
                Endpoint("secretsmanager", "AWS_ENDPOINT_URL_SECRETS_MANAGER")
            }
            Service::ParameterStore => Endpoint("ssm", "AWS_ENDPOINT_URL_SSM"),
        }
    }

    /// What the names of its actions begin with.
    fn target(self) -> &'static str {
        match self {
            Service::SecretsManager => "secretsmanager",
            Service::ParameterStore => "AmazonSSM",
        }
    }
}

/// A name of AWS for a service, which requests are signed for and its host
/// begins with, and the variable that gives it another address.
#[derive(Clone, Copy)]
struct Endpoint(&'static str, &'static str);

const STS: Endpoint = Endpoint("sts", "AWS_ENDPOINT_URL_STS");

/// What a reference names: a secret or a parameter, which version of it,
/// and a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field<'a> {
    pub id: &'a str,
    /// The one parameter of the reference, by its name.
    pub version: Option<(&'a str, &'a str)>,
    pub field: &'a str,
}

impl<'a> Field<'a> {
    /// For Secrets Manager
    /// `<secret-id>[?version-stage=<stage>|?version-id=<id>][#<field>]`,
    /// where the id is a name or an ARN, and for the Parameter Store
    /// `<name>[?version=<n>|?label=<label>][#<field>]`.
    ///
    /// ```
    /// use lask_runtime::secret::aws::{Field, Service};
    ///
    /// let secret = |body| Field::parse(Service::SecretsManager, body);
    /// let parts = |body| secret(body).map(|f| (f.id, f.version, f.field));
    /// assert_eq!(parts("prod/db#password"), Ok(("prod/db", None, "password")));
    /// assert_eq!(
    ///     parts("prod/api-key?version-stage=AWSPREVIOUS"),
    ///     Ok(("prod/api-key", Some(("version-stage", "AWSPREVIOUS")), ""))
    /// );
    /// assert_eq!(
    ///     secret("db?version=2").unwrap_err().message,
    ///     "malformed aws-sm reference 'db?version=2': the parameters a reference takes are version-stage and version-id, one of them"
    /// );
    ///
    /// let parameter = |body| Field::parse(Service::ParameterStore, body);
    /// let found = parameter("/prod/db/password?version=3").unwrap();
    /// assert_eq!((found.id, found.version), ("/prod/db/password", Some(("version", "3"))));
    /// assert_eq!(
    ///     parameter("/p?version=x").unwrap_err().message,
    ///     "malformed aws-ssm reference '/p?version=x': version must be a positive integer"
    /// );
    /// ```
    pub fn parse(service: Service, body: &'a str) -> Result<Field<'a>> {
        let bad = |why: &str| {
            let scheme = service.scheme();
            let message = format!("malformed {scheme} reference '{body}': {why}");
            Err(SecretError::new(ErrorCode::IoSecretRef, message))
        };
        let (place, field) = match body.split_once('#') {
            Some((_, "")) => return bad("the field after '#' is empty"),
            Some((place, field)) => (place, field),
            None => (body, WHOLE),
        };
        let (id, query) = match place.split_once('?') {
            Some((id, query)) => (id, Some(query)),
            None => (place, None),
        };
        if id.is_empty() {
            return bad("the name is empty");
        }
        let parameters = match service {
            Service::SecretsManager => ["version-stage", "version-id"],
            Service::ParameterStore => ["version", "label"],
        };
        let version = match query.map(|q| q.split_once('=')) {
            None => None,
            Some(Some((name, value)))
                if parameters.contains(&name) && !value.is_empty() && !value.contains('&') =>
            {
                Some((name, value))
            }
            Some(_) => {
                let names = parameters.join(" and ");
                return bad(&format!(
                    "the parameters a reference takes are {names}, one of them"
                ));
            }
        };
        if let Some(("version", number)) = version {
            let is_number = number.bytes().all(|b| b.is_ascii_digit());
            if !is_number || number.bytes().all(|b| b == b'0') {
                return bad("version must be a positive integer");
            }
        }
        Ok(Field { id, version, field })
    }

    /// The reference without its field.
    fn key(&self) -> String {
        match self.version {
            Some((name, value)) => format!("{}?{name}={value}", self.id),
            None => self.id.into(),
        }
    }

    /// The region of an ARN.
    fn region(&self) -> Option<&'a str> {
        let parts: Vec<&str> = self.id.split(':').collect();
        let ["arn", _, _, region, _, ..] = parts[..] else {
            return None;
        };
        let is_part = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        (!region.is_empty() && region.bytes().all(is_part)).then_some(region)
    }
}

pub struct Aws {
    service: Service,
    env: Variables,
    region: String,
    source: Source,
    client: Client,
}

/// What a service said was wrong.
struct Refusal {
    status: u16,
    kind: String,
    message: String,
}

impl Refusal {
    fn is_denial(&self) -> bool {
        self.status == 403 || ["AccessDeniedException", "AccessDenied"].contains(&&*self.kind)
    }
}

impl Aws {
    /// The store that the environment configures. What is wrong with that
    /// is reported before any request.
    pub fn open(service: Service, env: &Variables) -> Result<Aws> {
        let (region, source) = source::find(env).map_err(|why| {
            let message = format!("{}: {why}", service.scheme());
            SecretError::new(ErrorCode::IoSecretProvider, message)
        })?;
        Ok(Aws {
            service,
            env: env.clone(),
            region,
            source,
            client: Client::direct(None),
        })
    }

    fn error(&self, code: ErrorCode, why: impl std::fmt::Display) -> SecretError {
        SecretError::new(code, format!("{}: {why}", self.service.scheme()))
    }

    fn rejected(&self, why: impl std::fmt::Display) -> SecretError {
        self.error(ErrorCode::IoSecretAuth, why)
    }

    /// The address of a service, unless the environment gives one, as the
    /// SDKs of AWS take it.
    fn address(&self, Endpoint(name, variable): Endpoint, region: &str) -> String {
        let given = set(&self.env, variable).or(set(&self.env, "AWS_ENDPOINT_URL"));
        match given {
            Some(url) => url.trim_end_matches('/').into(),
            None => {
                let china = if region.starts_with("cn-") { ".cn" } else { "" };
                format!("https://{name}.{region}.amazonaws.com{china}")
            }
        }
    }

    /// Posts something, signed if keys are given.
    fn post(
        &self,
        endpoint: Endpoint,
        region: &str,
        keys: Option<&Keys>,
        headers: Vec<(String, String)>,
        payload: &str,
    ) -> Result<Response> {
        let url = self.address(endpoint, region);
        let unreachable =
            |why: String| self.error(ErrorCode::IoSecretUnreachable, format!("{url}: {why}"));
        let uri: Uri = url.parse().map_err(|e| unreachable(format!("{e}")))?;
        let host = uri.host().unwrap_or_default();
        let host = match (uri.scheme_str(), uri.port_u16()) {
            (Some("https"), Some(443)) | (Some("http"), Some(80)) | (_, None) => host.to_string(),
            (_, Some(port)) => format!("{host}:{port}"),
        };
        let mut headers = headers;
        if let Some(keys) = keys {
            let request = Request {
                method: "POST",
                host: &host,
                path: uri.path(),
                headers: &headers,
                payload: payload.as_bytes(),
            };
            headers.extend(sign(keys, region, endpoint.0, SystemTime::now(), &request));
        }
        headers.push(("host".into(), host));
        let call = Call {
            method: "POST",
            url: &url,
            headers: &headers,
            body: Some(payload.as_bytes()),
            timeout: PATIENCE,
        };
        self.client.send(&call).map_err(unreachable)
    }

    /// An action of the service. What it refuses is told apart from there
    /// being no answer.
    fn ask(
        &self,
        session: &Session,
        field: &Field,
        action: &str,
        body: Json,
    ) -> Result<std::result::Result<Json, Refusal>> {
        let Credential::Keys(keys) = &session.credential else {
            return Err(self.rejected("no credentials"));
        };
        let region = field.region().unwrap_or(&self.region);
        let target = format!("{}.{action}", self.service.target());
        let headers = vec![
            (
                "content-type".to_string(),
                "application/x-amz-json-1.1".to_string(),
            ),
            ("x-amz-target".to_string(), target),
        ];
        let endpoint = self.service.endpoint();
        let answer = self.post(endpoint, region, Some(keys), headers, &body.to_string())?;
        let json = Json::parse(&answer.text());
        if answer.status == 200 {
            return Ok(json.map_err(|_| Refusal {
                status: 200,
                kind: "UnexpectedResponse".into(),
                message: "the response is not JSON".into(),
            }));
        }
        let json = json.unwrap_or(Json::Null);
        let text = |name| text_at(&json, &[name]);
        let kind = text("__type").unwrap_or_default();
        let message = text("message").or(text("Message")).unwrap_or_default();
        Ok(Err(Refusal {
            status: answer.status,
            kind: kind.rsplit('#').next().unwrap_or_default().into(),
            message: message.into(),
        }))
    }

    /// What a refusal is for a program.
    fn refused(&self, what: &str, refusal: &Refusal) -> SecretError {
        let Refusal {
            status,
            kind,
            message,
        } = refusal;
        let mut detail = String::new();
        for part in [kind, message].into_iter().filter(|p| !p.is_empty()) {
            let _infallible = write!(detail, ": {part}");
        }
        match &**kind {
            "ResourceNotFoundException"
            | "ParameterNotFound"
            | "ParameterVersionNotFound"
            | "ParameterVersionLabelNotFound"
            | "InvalidRequestException"
            | "ValidationException"
            | "InvalidKeyId" => self.error(ErrorCode::IoSecretNotFound, format!("{what}{detail}")),
            "AccessDeniedException"
            | "AccessDenied"
            | "UnrecognizedClientException"
            | "InvalidClientTokenId"
            | "InvalidSignatureException"
            | "SignatureDoesNotMatch"
            | "IncompleteSignature"
            | "MissingAuthenticationToken"
            | "ExpiredTokenException"
            | "ExpiredToken"
            | "DecryptionFailure"
            | "KMSAccessDeniedException"
            | "KMSInvalidStateException" => self.rejected(format!("{what}{detail}")),
            _ if *status == 403 => self.rejected(format!("{what}{detail}")),
            _ => self.error(
                ErrorCode::IoSecretUnreachable,
                format!("unexpected response (status {status}){detail}"),
            ),
        }
    }

    /// An action of STS, which answers in XML.
    fn ask_sts(&self, keys: Option<&Keys>, parameters: &[(&str, &str)]) -> Result<String> {
        let mut form = String::new();
        for (name, value) in parameters {
            let _infallible = write!(form, "{name}={}&", url_encode(value));
        }
        form += "Version=2011-06-15";
        let kind = "application/x-www-form-urlencoded; charset=utf-8";
        let headers = vec![("content-type".to_string(), kind.to_string())];
        let answer = self.post(STS, &self.region, keys, headers, &form)?;
        let document = answer.text();
        if answer.status == 200 {
            return Ok(document);
        }
        Err(self.refused_by_sts(answer.status, &document))
    }

    fn refused_by_sts(&self, status: u16, document: &str) -> SecretError {
        let text = |tag| xml_text(tag, document).unwrap_or_default();
        let (kind, message) = (text("Code"), text("Message"));
        let refusal = Refusal {
            status,
            kind,
            message,
        };
        self.refused("STS", &refusal)
    }

    /// The keys from their source, and a word of where from.
    fn keys(&self) -> Result<(Keys, String)> {
        match &self.source {
            Source::Known { how, keys } => Ok((keys.clone(), how.clone())),
            Source::Process { profile, command } => {
                let what = format!("credential_process of profile '{profile}'");
                self.keys_of_tool(what, Path::new("/bin/sh"), &["-c", command])
            }
            Source::Export { aws, profile } => {
                let what = format!("profile '{profile}' (aws configure export-credentials)");
                let args = [
                    "configure",
                    "export-credentials",
                    "--profile",
                    profile,
                    "--format",
                    "process",
                ];
                self.keys_of_tool(what, aws, &args)
            }
            Source::WebIdentity {
                token_file,
                role,
                session,
            } => {
                let token = fs::read_to_string(token_file).map_err(|_| {
                    let file = token_file.display();
                    self.rejected(format!("AWS_WEB_IDENTITY_TOKEN_FILE: no file '{file}'"))
                })?;
                let document = self.ask_sts(
                    None,
                    &[
                        ("Action", "AssumeRoleWithWebIdentity"),
                        ("RoleArn", role),
                        ("RoleSessionName", session),
                        ("WebIdentityToken", strip(&token)),
                    ],
                )?;
                let text = |tag| xml_text(tag, &document);
                let (Some(id), Some(secret)) = (text("AccessKeyId"), text("SecretAccessKey"))
                else {
                    return Err(self.refused_by_sts(200, &document));
                };
                let token = text("SessionToken");
                Ok((Keys { id, secret, token }, format!("web identity, {role}")))
            }
            Source::Container { url, token } => {
                let header = |t: &String| ("Authorization".to_string(), t.clone());
                let headers: Vec<_> = token.iter().map(header).collect();
                self.keys_at("the container credentials endpoint", url, &headers)
            }
            Source::Instance { endpoint } => self.keys_of_instance(endpoint),
        }
    }

    fn keys_of_tool(&self, what: String, program: &Path, args: &[&str]) -> Result<(Keys, String)> {
        let done = tool::run(&self.env, program, args)
            .map_err(|why| self.rejected(format!("{what}: {why}")))?;
        if !done.is_success() {
            let why = first_line(&done.err);
            return Err(self.rejected(format!("{what} failed: {why}")));
        }
        self.keys_in(&what, &done.out)
    }

    fn keys_in(&self, what: &str, json: &str) -> Result<(Keys, String)> {
        let json = Json::parse(json).unwrap_or(Json::Null);
        let text = |name| text_at(&json, &[name]).map(str::to_string);
        let (Some(id), Some(secret)) = (text("AccessKeyId"), text("SecretAccessKey")) else {
            return Err(self.rejected(format!("{what}: no credentials in its answer")));
        };
        let token = text("SessionToken").or_else(|| text("Token"));
        Ok((Keys { id, secret, token }, what.into()))
    }

    fn local(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
    ) -> Option<(u16, String)> {
        let call = Call {
            method,
            url,
            headers,
            body: None,
            timeout: LOCAL_PATIENCE,
        };
        let answer = self.client.send(&call).ok()?;
        Some((answer.status, answer.text()))
    }

    fn keys_at(
        &self,
        what: &str,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<(Keys, String)> {
        match self.local("GET", url, headers) {
            Some((200, body)) => self.keys_in(what, &body),
            Some((status, _)) => Err(self.rejected(format!("{url} answered with status {status}"))),
            None => {
                let why = format!("{url} did not answer");
                Err(self.error(ErrorCode::IoSecretUnreachable, why))
            }
        }
    }

    fn keys_of_instance(&self, endpoint: &str) -> Result<(Keys, String)> {
        let name = "X-aws-ec2-metadata-token";
        let seconds = (format!("{name}-ttl-seconds"), "300".to_string());
        let token = self.local("PUT", &format!("{endpoint}/latest/api/token"), &[seconds]);
        let (_, token) = token.ok_or_else(|| {
            self.rejected(
                "no credentials: none in the environment or the shared files, and no instance \
                 metadata service answered",
            )
        })?;
        let headers = [(name.to_string(), token)];
        let roles = format!("{endpoint}/latest/meta-data/iam/security-credentials/");
        let found = self.local("GET", &roles, &headers);
        let found = found.filter(|(status, _)| *status == 200);
        let role = found
            .as_ref()
            .and_then(|(_, r)| r.lines().find(|l| !l.is_empty()));
        let role = role.ok_or_else(|| {
            self.rejected("the instance metadata service has no role for this instance")
        })?;
        let url = format!("{roles}{}", strip(role));
        self.keys_at("the instance metadata service", &url, &headers)
    }

    fn probe_parameter(&self, session: &Session, field: &Field) -> Result<String> {
        let text = |t: &str| Json::string(t);
        let filter = Json::object([
            ("Key", text("Name")),
            ("Option", text("Equals")),
            ("Values", Json::Array(vec![text(field.id)])),
        ]);
        let asked = Json::object([("ParameterFilters", Json::Array(vec![filter]))]);
        let found = match self.ask(session, field, "DescribeParameters", asked)? {
            Ok(found) => found,
            Err(refusal) => return self.undescribed(field, &refusal),
        };
        let Some(parameter) = items_at(&found, &["Parameters"]).first() else {
            return Err(self.not_found(field, "no such parameter"));
        };
        let kind = text_at(parameter, &["Type"]).unwrap_or("?");
        let Some(latest) = int_at(parameter, &["Version"]) else {
            return Ok(format!("found, {kind}{UNCHECKED}"));
        };
        if let Some(("version", wanted)) = field.version
            && wanted.parse().unwrap_or(i64::MAX) > latest
        {
            let why = format!("version {wanted} does not exist (latest {latest})");
            return Err(self.not_found(field, &why));
        }
        Ok(format!("found, {kind}, latest version {latest}{UNCHECKED}"))
    }

    fn probe_secret(&self, session: &Session, field: &Field) -> Result<String> {
        let asked = Json::object([("SecretId", Json::string(field.id))]);
        let found = match self.ask(session, field, "DescribeSecret", asked)? {
            Ok(found) => found,
            Err(refusal) => return self.undescribed(field, &refusal),
        };
        if found.get("DeletedDate").is_some() {
            return Err(self.not_found(field, "the secret is scheduled for deletion"));
        }
        let none = Json::Null;
        let versions = found.get("VersionIdsToStages").unwrap_or(&none);
        match field.version {
            Some(("version-id", id)) => match versions.get(id) {
                Some(_) => Ok(format!("found, version {id}{UNCHECKED}")),
                None => Err(self.not_found(field, &format!("no version '{id}'"))),
            },
            stage => {
                let (_, stage) = stage.unwrap_or(("version-stage", "AWSCURRENT"));
                let mut stages = versions.as_object().into_iter().flatten();
                if stages.any(|(_, stages)| texts_at(stages, &[]).contains(&stage)) {
                    return Ok(format!("found, version stage {stage}{UNCHECKED}"));
                }
                let why = format!("no version has the stage '{stage}'");
                Err(self.not_found(field, &why))
            }
        }
    }

    fn not_found(&self, field: &Field, why: &str) -> SecretError {
        let message = format!("'{}': {why}", field.key());
        self.error(ErrorCode::IoSecretNotFound, message)
    }

    /// To describe is granted apart from to read.
    fn undescribed(&self, field: &Field, refusal: &Refusal) -> Result<String> {
        if refusal.is_denial() {
            return Ok("existence not checked: no permission to describe it".into());
        }
        Err(self.refused(&format!("'{}'", field.key()), refusal))
    }
}

const UNCHECKED: &str = " (read permission not checked)";

/// The text of the first element with a tag.
///
/// ```
/// use lask_runtime::secret::aws::xml_text;
///
/// let document = "<R><Arn>arn:aws:iam::1:user/a&amp;b</Arn></R>";
/// assert_eq!(xml_text("Arn", document).as_deref(), Some("arn:aws:iam::1:user/a&b"));
/// ```
pub fn xml_text(tag: &str, document: &str) -> Option<String> {
    let (_, rest) = document.split_once(&format!("<{tag}>"))?;
    let (text, _) = rest.split_once(&format!("</{tag}>"))?;
    let entities = [
        ("&apos;", "'"),
        ("&quot;", "\""),
        ("&gt;", ">"),
        ("&lt;", "<"),
        ("&amp;", "&"),
    ];
    let unescape = |text: String, (entity, c): (&str, &str)| text.replace(entity, c);
    Some(entities.into_iter().fold(text.into(), unescape))
}

fn url_encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(byte.into());
        } else {
            let _infallible = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// A value, and when it is a JSON object each of its keys.
fn with_fields(value: &str) -> Secret {
    let keys = Json::parse(value).ok().and_then(|json| fields(&json));
    let mut secret = Secret::whole(value);
    let keys = keys.unwrap_or_default().into_iter();
    secret.fields.extend(keys.filter(|(name, _)| name != WHOLE));
    secret
}

impl Store for Aws {
    fn scheme(&self) -> &'static str {
        self.service.scheme()
    }

    fn target(&self) -> String {
        self.address(self.service.endpoint(), &self.region)
    }

    fn locate(&self, body: &str) -> Result<Locator> {
        let field = Field::parse(self.service, body)?;
        Ok(Locator {
            key: field.key(),
            field: field.field.into(),
            body: body.into(),
        })
    }

    /// Asks STS who the credentials are, which any may.
    fn login(&self) -> Result<Session> {
        let (keys, how) = self.keys()?;
        let who = self.ask_sts(Some(&keys), &[("Action", "GetCallerIdentity")])?;
        let arn = xml_text("Arn", &who).ok_or_else(|| self.refused_by_sts(200, &who))?;
        Ok(Session {
            credential: Credential::Keys(keys),
            summary: format!("{how}, {arn}"),
        })
    }

    /// Asks for the description, which has no value in it.
    fn probe(&self, session: &Session, locator: &Locator) -> Result<String> {
        let field = Field::parse(self.service, &locator.body)?;
        match self.service {
            Service::SecretsManager => self.probe_secret(session, &field),
            Service::ParameterStore => self.probe_parameter(session, &field),
        }
    }

    fn read(&self, session: &Session, locator: &Locator) -> Result<Secret> {
        let field = Field::parse(self.service, &locator.body)?;
        let text = |t: &str| Json::string(t);
        let (action, asked) = match self.service {
            Service::SecretsManager => {
                let mut asked = vec![("SecretId", text(field.id))];
                asked.extend(field.version.map(|(name, value)| match name {
                    "version-id" => ("VersionId", text(value)),
                    _ => ("VersionStage", text(value)),
                }));
                ("GetSecretValue", asked)
            }
            Service::ParameterStore => {
                let name = match field.version {
                    Some((_, version)) => format!("{}:{version}", field.id),
                    None => field.id.into(),
                };
                let decrypted = ("WithDecryption", Json::Bool(true));
                ("GetParameter", vec![("Name", text(&name)), decrypted])
            }
        };
        let answer = self.ask(session, &field, action, Json::object(asked))?;
        let quoted = format!("'{}'", field.key());
        let answer = answer.map_err(|refusal| self.refused(&quoted, &refusal))?;
        let secret = match self.service {
            Service::SecretsManager => {
                let text = text_at(&answer, &["SecretString"]).map(with_fields);
                // One that is not text is given as the API gives it, in
                // base64.
                let binary = || text_at(&answer, &["SecretBinary"]).map(Secret::whole);
                text.or_else(binary)
            }
            Service::ParameterStore => text_at(&answer, &["Parameter", "Value"]).map(with_fields),
        };
        secret.ok_or_else(|| {
            let why = format!("{quoted}: the response has no value");
            self.error(ErrorCode::IoSecretUnreachable, why)
        })
    }
}
