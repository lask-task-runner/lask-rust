//! Secret references (spec 9.8): a variable of the environment whose whole
//! value is `{scheme://reference}` names a secret in a store, and is
//! resolved when a program reads the variable.
//!
//! What a store does is divided as `lask secrets check` (11.10) goes
//! through it, so that the check is written once for every scheme.

pub mod aws;
mod json;
pub mod keychain;
pub mod one_password;
pub mod resolver;
pub mod tool;
pub mod vault;

use std::collections::BTreeMap;

use lask_eval::value::Failure;
use lask_syntax::code::ErrorCode;

pub use resolver::Resolver;

/// The variables of the environment a run is given.
pub type Variables = BTreeMap<String, String>;

/// A variable that is set and not empty.
pub fn set<'a>(env: &'a Variables, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str).filter(|v| !v.is_empty())
}

/// What went wrong at a store (spec 14.6). The message names what was asked
/// for, and never a value or a credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretError {
    pub code: ErrorCode,
    pub message: String,
}

impl SecretError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> SecretError {
        SecretError {
            code,
            message: message.into(),
        }
    }
}

impl From<SecretError> for Failure {
    fn from(e: SecretError) -> Failure {
        Failure::io(e.code, e.message)
    }
}

pub type Result<T> = std::result::Result<T, SecretError>;

/// A reference as written, split at its scheme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub scheme: String,
    pub body: String,
}

impl std::fmt::Display for Reference {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}://{}", self.scheme, self.body)
    }
}

impl Reference {
    /// The reference that the value of a variable is, if it is one. A value
    /// that begins as one and is not well formed is an error: a mistyped
    /// reference must never be handed on as a password.
    ///
    /// ```
    /// use lask_runtime::secret::Reference;
    /// use lask_syntax::code::ErrorCode;
    ///
    /// assert_eq!(Reference::detect("abc"), None);
    /// let found = Reference::detect("{vault://secret/app#key}").unwrap().unwrap();
    /// assert_eq!((&*found.scheme, &*found.body), ("vault", "secret/app#key"));
    /// let open = Reference::detect("{vault://secret/app#key").unwrap();
    /// assert_eq!(open.unwrap_err().code, ErrorCode::IoSecretRef);
    /// assert_eq!(Reference::detect("{\"json\": 1}"), None);
    /// ```
    pub fn detect(value: &str) -> Option<Result<Reference>> {
        let (scheme, rest) = value.strip_prefix('{')?.split_once("://")?;
        let is_scheme = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c);
        if !scheme.starts_with(|c: char| c.is_ascii_lowercase()) || !scheme.chars().all(is_scheme) {
            return None;
        }
        Some(match rest.strip_suffix('}') {
            Some(body) if !body.is_empty() => Ok(Reference {
                scheme: scheme.into(),
                body: body.into(),
            }),
            _ => Err(SecretError::new(
                ErrorCode::IoSecretRef,
                format!(
                    "a secret reference must have the form {{{scheme}://...}}, with nothing \
                     after the closing brace"
                ),
            )),
        })
    }
}

/// The field that a reference without `#field` names: the whole value. A
/// store whose values may be JSON objects has the value under this name
/// and, when it is an object, each of its keys under its own.
pub const WHOLE: &str = "";

/// A reference to a store, as the store read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locator {
    /// What one read of the store gives. Two references with the same key
    /// are answered by the same read, so that the fields of a dynamic
    /// secret come from one lease (spec 9.8).
    pub key: String,
    pub field: String,
    /// The reference as written, without its scheme.
    pub body: String,
}

/// What a store accepted as who reads it.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub credential: Credential,
    /// What `lask secrets check` reports of it.
    pub summary: String,
}

/// What a store wants to see with each request. It has no `Debug`, so that
/// it is not printed.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// The tool of the store knows it.
    None,
    Token(String),
    Keys(aws::Keys),
}

/// What one read of a store gave.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret {
    pub fields: BTreeMap<String, String>,
    /// The lease that a dynamic secret was issued under.
    pub lease: Option<String>,
}

impl Secret {
    /// One that is a value without fields.
    pub fn whole(value: impl Into<String>) -> Secret {
        Secret {
            fields: BTreeMap::from([(WHOLE.into(), value.into())]),
            lease: None,
        }
    }

    /// The value of a field, or why there is none.
    ///
    /// ```
    /// use lask_runtime::secret::Secret;
    ///
    /// let mut secret = Secret::whole("plain");
    /// assert_eq!(secret.field("").unwrap(), "plain");
    /// assert_eq!(
    ///     secret.field("user").unwrap_err(),
    ///     "no field 'user': the value is not a JSON object"
    /// );
    /// secret.fields.insert("pass".into(), "p".into());
    /// assert_eq!(secret.field("user").unwrap_err(), "no field 'user' (fields: pass)");
    /// ```
    pub fn field(&self, name: &str) -> std::result::Result<&str, String> {
        if let Some(value) = self.fields.get(name) {
            return Ok(value);
        }
        let named: Vec<&str> = self.fields.keys().map(String::as_str).collect();
        Err(match named[..] {
            [WHOLE] => format!("no field '{name}': the value is not a JSON object"),
            [WHOLE, ref named @ ..] | ref named => {
                format!("no field '{name}' (fields: {})", named.join(", "))
            }
        })
    }
}

/// One store. Each function is a stage of `lask secrets check`. A run uses
/// `locate`, `login` and `read` only.
pub trait Store: Send + Sync {
    fn scheme(&self) -> &'static str;

    /// What it talks to, such as the address of a server.
    fn target(&self) -> String;

    fn locate(&self, body: &str) -> Result<Locator>;

    /// Whether it can be reached, without credentials. None when the store
    /// has no such notion.
    fn health(&self) -> Option<Result<String>> {
        None
    }

    fn login(&self) -> Result<Session>;

    /// Whether a reference can be read, without reading it: to read a
    /// dynamic secret issues a credential.
    fn probe(&self, session: &Session, locator: &Locator) -> Result<String>;

    /// Reads all the fields of what the key of a locator names.
    fn read(&self, session: &Session, locator: &Locator) -> Result<Secret>;

    /// Gives back the lease of something that was read only to check it.
    fn release(&self, _session: &Session, _lease: &str) {}
}
