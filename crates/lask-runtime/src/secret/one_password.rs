//! The scheme `op` (spec 9.8): 1Password, through its CLI.
//!
//! A reference is one of 1Password in braces: `{op://vault/item/field}` is
//! read as `op read op://vault/item/field` reads it. The CLI is given the
//! environment of the run, and so signs in as it does on its own: with
//! `OP_SERVICE_ACCOUNT_TOKEN`, through a Connect server with
//! `OP_CONNECT_HOST` and `OP_CONNECT_TOKEN`, or through the 1Password app.

use std::path::PathBuf;

use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;

use super::json::text_at;
use super::tool::{self, Done, first_line};
use super::{
    Credential, Locator, Result, Secret, SecretError, Session, Store, Variables, WHOLE, set,
};

/// What a reference names, for the check. The CLI reads the rest of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field<'a> {
    pub vault: &'a str,
    pub item: &'a str,
    /// With its section, if it is in one.
    pub field: &'a str,
}

impl<'a> Field<'a> {
    /// `vault/item/[section/]field`, with the parameters that 1Password
    /// takes, such as `?attribute=otp`.
    ///
    /// ```
    /// use lask_runtime::secret::one_password::Field;
    ///
    /// let parts = |body| Field::parse(body).map(|f| [f.vault, f.item, f.field]);
    /// assert_eq!(parts("Private/GitHub/token"), Ok(["Private", "GitHub", "token"]));
    /// assert_eq!(
    ///     parts("Private/db/admin/password?attribute=value"),
    ///     Ok(["Private", "db", "admin/password"])
    /// );
    /// assert_eq!(
    ///     parts("Private/GitHub").unwrap_err().message,
    ///     "malformed op reference 'Private/GitHub': it must be vault/item/field or vault/item/section/field"
    /// );
    /// ```
    pub fn parse(body: &'a str) -> Result<Field<'a>> {
        let path = body.split('?').next().unwrap_or_default();
        let names = path.split('/').filter(|name| !name.is_empty()).count();
        let mut parts = path.splitn(3, '/');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(vault), Some(item), Some(field))
                if (3..=4).contains(&names) && names == path.split('/').count() =>
            {
                Ok(Field { vault, item, field })
            }
            _ => {
                let why = "it must be vault/item/field or vault/item/section/field";
                let message = format!("malformed op reference '{body}': {why}");
                Err(SecretError::new(ErrorCode::IoSecretRef, message))
            }
        }
    }
}

enum Mode {
    ServiceAccount,
    Connect(String),
    App,
}

pub struct OnePassword {
    env: Variables,
    program: PathBuf,
    mode: Mode,
}

impl OnePassword {
    pub fn open(env: &Variables) -> Result<OnePassword> {
        let bad = |why: &str| SecretError::new(ErrorCode::IoSecretProvider, format!("op: {why}"));
        let program =
            tool::find(env, "op").ok_or_else(|| bad("'op' (the 1Password CLI) is not on PATH"))?;
        let mode = match (set(env, "OP_CONNECT_HOST"), set(env, "OP_CONNECT_TOKEN")) {
            (Some(host), Some(_)) => Mode::Connect(host.into()),
            (Some(_), None) => {
                return Err(bad("OP_CONNECT_HOST is set but OP_CONNECT_TOKEN is not"));
            }
            (None, Some(_)) => {
                return Err(bad("OP_CONNECT_TOKEN is set but OP_CONNECT_HOST is not"));
            }
            (None, None) if set(env, "OP_SERVICE_ACCOUNT_TOKEN").is_some() => Mode::ServiceAccount,
            (None, None) => Mode::App,
        };
        Ok(OnePassword {
            env: env.clone(),
            program,
            mode,
        })
    }

    fn op(&self, args: &[&str]) -> Result<Done> {
        let done = tool::run(&self.env, &self.program, args);
        done.map_err(|e| unreachable(&e))
    }

    /// What `op` gives, which has to succeed.
    fn ask(&self, args: &[&str]) -> Result<String> {
        let done = self.op(args)?;
        if done.is_success() {
            Ok(done.out)
        } else {
            Err(classify(&done.err))
        }
    }
}

fn unreachable(why: &str) -> SecretError {
    SecretError::new(ErrorCode::IoSecretUnreachable, format!("op: {why}"))
}

/// What a failure of `op` is, by what it said.
///
/// ```
/// use lask_runtime::secret::one_password::classify;
/// use lask_syntax::code::ErrorCode;
///
/// let missing = "[ERROR] 2026/01/02 03:04:05 \"Nope\" isn't a vault in this account. Specify the vault with its ID or name.";
/// assert_eq!(classify(missing).code, ErrorCode::IoSecretNotFound);
/// let signed_out = "[ERROR] 2026/01/02 03:04:05 You are not currently signed in. Please run `op signin --help` for instructions";
/// assert_eq!(
///     classify(signed_out).message,
///     "op: You are not currently signed in. Please run `op signin --help` for instructions"
/// );
/// ```
pub fn classify(said: &str) -> SecretError {
    let line = first_line(said);
    let words: Vec<&str> = line.split_whitespace().collect();
    let message = match words[..] {
        ["[ERROR]", _, _, ref message @ ..] if !message.is_empty() => message.join(" "),
        _ => line.to_string(),
    };
    let lower = message.to_lowercase();
    let has = |signs: &[&str]| signs.iter().any(|s| lower.contains(s));
    let code = if has(&[
        "isn't a vault",
        "isn't an item",
        "isn't a field",
        "does not have a field",
        "could not find",
        "no item found",
        "not found",
    ]) {
        ErrorCode::IoSecretNotFound
    } else if has(&["invalid secret reference", "invalid character"]) {
        ErrorCode::IoSecretRef
    } else if has(&[
        "signed in",
        "sign in",
        "signin",
        "unauthorized",
        "authoriz",
        "authenticat",
        "token",
        "forbidden",
        "permission",
        "expired",
        "locked",
    ]) {
        ErrorCode::IoSecretAuth
    } else {
        ErrorCode::IoSecretUnreachable
    };
    SecretError::new(code, format!("op: {message}"))
}

impl Store for OnePassword {
    fn scheme(&self) -> &'static str {
        "op"
    }

    fn target(&self) -> String {
        match &self.mode {
            Mode::ServiceAccount => "1Password service account (op)".into(),
            Mode::Connect(host) => format!("1Password Connect {host} (op)"),
            Mode::App => "1Password (op)".into(),
        }
    }

    fn locate(&self, body: &str) -> Result<Locator> {
        Field::parse(body)?;
        Ok(Locator {
            key: body.into(),
            field: WHOLE.into(),
            body: body.into(),
        })
    }

    fn login(&self) -> Result<Session> {
        let whoami = || self.op(&["whoami", "--format", "json"]);
        let who = |how: &str, out: &str| {
            let json = Json::parse(out).unwrap_or(Json::Null);
            let parts = [
                Some(how),
                text_at(&json, &["url"]),
                text_at(&json, &["email"]),
            ];
            let parts = parts.into_iter().flatten().filter(|p| !p.is_empty());
            parts.collect::<Vec<_>>().join(", ")
        };
        let summary = match self.mode {
            // A Connect server has no account to ask for.
            Mode::Connect(_) => "Connect token (OP_CONNECT_TOKEN)".into(),
            Mode::ServiceAccount => who(
                "service account",
                &self.ask(&["whoami", "--format", "json"])?,
            ),
            // Through the app, the CLI has no session until its first
            // request asks for one, so this is not a login that failed.
            Mode::App => match whoami()? {
                done if done.is_success() => who("signed in", &done.out),
                _ => "no session yet: the 1Password app is asked on the first read".into(),
            },
        };
        Ok(Session {
            credential: Credential::None,
            summary,
        })
    }

    /// Looks for the item in the list of the vault, which has no fields.
    fn probe(&self, _session: &Session, locator: &Locator) -> Result<String> {
        let Field { vault, item, .. } = Field::parse(&locator.body)?;
        let out = self.ask(&["item", "list", "--vault", vault, "--format", "json"])?;
        let items = Json::parse(&out).ok();
        let items = items.as_ref().and_then(Json::as_array);
        let items = items.ok_or_else(|| unreachable("op item list: unexpected output"))?;
        let is = |found: &Json| {
            ["id", "title"]
                .iter()
                .any(|k| text_at(found, &[k]) == Some(item))
        };
        if items.iter().any(is) {
            return Ok("item found (field not checked)".into());
        }
        let message = format!("op: no item '{item}' in vault '{vault}'");
        Err(SecretError::new(ErrorCode::IoSecretNotFound, message))
    }

    fn read(&self, _session: &Session, locator: &Locator) -> Result<Secret> {
        let reference = format!("op://{}", locator.body);
        let value = self.ask(&["read", "--no-newline", &reference])?;
        Ok(Secret::whole(value))
    }
}
