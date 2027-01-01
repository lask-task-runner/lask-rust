//! Resolving the references that a program reads (spec 9.8), and the
//! stores a run may use.
//!
//! A run reads each secret at most once. The first who wants it reads it,
//! and everyone else waits for the answer: every read of a dynamic secret
//! issues a new credential, and an access key must not be from another
//! lease than its secret key.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use lask_eval::secrets::Secrets;
use lask_eval::value::Failure;
use lask_syntax::code::ErrorCode;

use super::aws::{Aws, Service};
use super::keychain::{Keychain, System};
use super::one_password::OnePassword;
use super::vault::Vault;
use super::{Reference, Result, Secret, SecretError, Session, Store, Variables};
use crate::process::lock;

/// The schemes that there is a store for.
pub const SCHEMES: [&str; 5] = ["vault", "aws-sm", "aws-ssm", "op", "keychain"];

/// The schemes that `LASK_SECRETS` enables, separated by commas or spaces.
/// It is a variable so that the list is not in the repository of the
/// program.
///
/// ```
/// use std::collections::BTreeMap;
/// use lask_runtime::secret::resolver::enabled;
///
/// let env = BTreeMap::from([("LASK_SECRETS".to_string(), "vault, op".to_string())]);
/// assert_eq!(enabled(&env), ["vault", "op"]);
/// ```
pub fn enabled(env: &Variables) -> Vec<&str> {
    let list = env.get("LASK_SECRETS").map_or("", String::as_str);
    let schemes = list.split(|c: char| c == ',' || c.is_whitespace());
    schemes.filter(|s| !s.is_empty()).collect()
}

/// The store of a scheme, if it is known, enabled and configured.
pub fn open(env: &Variables, scheme: &str) -> Result<Arc<dyn Store>> {
    let refused = |why: String| Err(SecretError::new(ErrorCode::IoSecretProvider, why));
    if SCHEMES.contains(&scheme) && !enabled(env).contains(&scheme) {
        return refused(format!(
            "the secret scheme '{scheme}' is not enabled: add it to LASK_SECRETS"
        ));
    }
    Ok(match scheme {
        "vault" => Arc::new(Vault::open(env)?),
        "aws-sm" => Arc::new(Aws::open(Service::SecretsManager, env)?),
        "aws-ssm" => Arc::new(Aws::open(Service::ParameterStore, env)?),
        "op" => Arc::new(OnePassword::open(env)?),
        "keychain" => Arc::new(Keychain::open(env, System::of_this_machine())?),
        _ => {
            let known = SCHEMES.join(", ");
            return refused(format!("unknown secret scheme '{scheme}' (known: {known})"));
        }
    })
}

/// What is found out at most once for each key.
struct Once<K, T>(Mutex<BTreeMap<K, Arc<OnceLock<T>>>>);

impl<K, T> Default for Once<K, T> {
    fn default() -> Once<K, T> {
        Once(Mutex::default())
    }
}

impl<K: Ord, T: Clone> Once<K, T> {
    fn get(&self, key: K, find: impl FnOnce() -> T) -> T {
        let found = lock(&self.0).entry(key).or_default().clone();
        found.get_or_init(find).clone()
    }
}

/// The environment of a run, with what was read for its references.
pub struct Resolver {
    env: Variables,
    /// Whether it may ask a store: `lask cmd --help` does not.
    reaches: bool,
    stores: Once<String, Result<Arc<dyn Store>>>,
    sessions: Once<String, Result<Arc<Session>>>,
    reads: Once<(String, String), Result<Arc<Secret>>>,
}

impl Resolver {
    pub fn new(env: Variables) -> Resolver {
        Resolver {
            env,
            reaches: true,
            stores: Once::default(),
            sessions: Once::default(),
            reads: Once::default(),
        }
    }

    /// One that asks no store, for which every reference is a failure.
    pub fn offline(env: Variables) -> Resolver {
        Resolver {
            reaches: false,
            ..Resolver::new(env)
        }
    }

    pub fn is_set(&self, name: &str) -> bool {
        self.env.contains_key(name)
    }

    /// Whether to read a variable may have to wait for a store.
    pub fn is_reference(&self, name: &str) -> bool {
        let value = self.env.get(name);
        value.is_some_and(|v| matches!(Reference::detect(v), Some(Ok(_))))
    }

    /// A variable as a program reads it: a value as it is, and a reference
    /// resolved and noted as a secret, to be masked (spec 12.8).
    pub fn read(
        &self,
        secrets: &Secrets,
        name: &str,
    ) -> std::result::Result<Option<String>, Failure> {
        let Some(value) = self.env.get(name) else {
            return Ok(None);
        };
        let resolved = match Reference::detect(value) {
            None => return Ok(Some(value.clone())),
            Some(_) if !self.reaches => {
                let why = "is a secret reference, which is not resolved here";
                let message = format!("environment variable '{name}' {why}");
                return Err(Failure::io(ErrorCode::IoSecretProvider, message));
            }
            Some(reference) => reference.and_then(|r| self.resolve(&r)),
        };
        let resolved = resolved.map_err(|e| SecretError {
            message: format!("environment variable '{name}': {}", e.message),
            ..e
        })?;
        secrets.register(&resolved);
        Ok(Some(resolved))
    }

    /// A reference is read before anything is asked of the store, so that a
    /// malformed one is reported as such wherever the store is.
    fn resolve(&self, reference: &Reference) -> Result<String> {
        let scheme = &reference.scheme;
        let opened = || open(&self.env, scheme);
        let store = self.stores.get(scheme.clone(), opened)?;
        let locator = store.locate(&reference.body)?;
        let login = || store.login().map(Arc::new);
        let session = self.sessions.get(scheme.clone(), login)?;
        let key = (scheme.clone(), locator.key.clone());
        let read = || store.read(&session, &locator).map(Arc::new);
        let secret = self.reads.get(key, read)?;
        match secret.field(&locator.field) {
            Ok(value) => Ok(value.into()),
            Err(why) => {
                let message = format!("{reference}: {why}");
                Err(SecretError::new(ErrorCode::IoSecretNotFound, message))
            }
        }
    }
}
