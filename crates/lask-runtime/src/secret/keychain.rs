//! The scheme `keychain` (spec 9.8): the keychain of the user, on macOS
//! through `security`, and elsewhere the Secret Service (GNOME Keyring,
//! KWallet) through `secret-tool`.
//!
//! `keychain://<service>[?account=<account>]` names a generic password, in
//! the Secret Service by its attributes `service` and `account`, as
//! `secret-tool store` is given them. An item has one value and no fields.

use std::path::PathBuf;

use lask_eval::text::strip;
use lask_syntax::code::ErrorCode;

use super::tool::{self, Done, first_line};
use super::{Credential, Locator, Result, Secret, SecretError, Session, Store, Variables, WHOLE};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item<'a> {
    pub service: &'a str,
    pub account: Option<&'a str>,
}

impl<'a> Item<'a> {
    /// ```
    /// use lask_runtime::secret::keychain::Item;
    ///
    /// let parts = |body| Item::parse(body).map(|i| (i.service, i.account));
    /// assert_eq!(parts("github.com"), Ok(("github.com", None)));
    /// assert_eq!(parts("deploy/api?account=ci"), Ok(("deploy/api", Some("ci"))));
    /// assert_eq!(
    ///     parts("x?user=ci").unwrap_err().message,
    ///     "malformed keychain reference 'x?user=ci': the only parameter a reference takes is account"
    /// );
    /// ```
    pub fn parse(body: &'a str) -> Result<Item<'a>> {
        let bad = |why: &str| {
            let message = format!("malformed keychain reference '{body}': {why}");
            Err(SecretError::new(ErrorCode::IoSecretRef, message))
        };
        let (service, query) = match body.split_once('?') {
            Some((service, query)) => (service, Some(query)),
            None => (body, None),
        };
        if service.is_empty() {
            return bad("the service is empty");
        }
        let account = match query.map(|q| q.strip_prefix("account=")) {
            None => None,
            Some(Some("")) => return bad("the account is empty"),
            Some(Some(account)) if !account.contains('&') => Some(account),
            Some(_) => return bad("the only parameter a reference takes is account"),
        };
        Ok(Item { service, account })
    }

    fn args(&self, service: &'a str, account: &'a str) -> Vec<&'a str> {
        let account = self.account.map(|a| [account, a]);
        let service = [service, self.service].into_iter();
        service.chain(account.into_iter().flatten()).collect()
    }
}

impl std::fmt::Display for Item<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "service '{}'", self.service)?;
        match self.account {
            Some(account) => write!(f, ", account '{account}'"),
            None => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    MacOs,
    SecretService,
}

impl System {
    pub fn of_this_machine() -> System {
        match cfg!(target_os = "macos") {
            true => System::MacOs,
            false => System::SecretService,
        }
    }
}

pub struct Keychain {
    env: Variables,
    system: System,
    program: PathBuf,
}

impl Keychain {
    pub fn open(env: &Variables, system: System) -> Result<Keychain> {
        let name = match system {
            System::MacOs => "security",
            System::SecretService => "secret-tool",
        };
        let program = tool::find(env, name).ok_or_else(|| {
            let message = format!("keychain: '{name}' is not on PATH");
            SecretError::new(ErrorCode::IoSecretProvider, message)
        })?;
        Ok(Keychain {
            env: env.clone(),
            system,
            program,
        })
    }

    fn run(&self, item: &Item, args: &[&str]) -> Result<Done> {
        let done = tool::run(&self.env, &self.program, args).map_err(|e| unreachable(&e))?;
        if done.is_success() {
            return Ok(done);
        }
        let missing = || {
            let message = format!("keychain: {item}: no such item");
            SecretError::new(ErrorCode::IoSecretNotFound, message)
        };
        let said = first_line(&done.err);
        Err(match self.system {
            // errSecItemNotFound
            System::MacOs if done.code == 44 => missing(),
            System::MacOs => {
                let message = format!("keychain: {item}: {said}");
                SecretError::new(ErrorCode::IoSecretAuth, message)
            }
            System::SecretService if strip(&done.err).is_empty() => missing(),
            System::SecretService => unreachable(said),
        })
    }
}

fn unreachable(why: &str) -> SecretError {
    SecretError::new(ErrorCode::IoSecretUnreachable, format!("keychain: {why}"))
}

impl Store for Keychain {
    fn scheme(&self) -> &'static str {
        "keychain"
    }

    fn target(&self) -> String {
        match self.system {
            System::MacOs => "macOS keychain (security)".into(),
            System::SecretService => "Secret Service (secret-tool)".into(),
        }
    }

    fn locate(&self, body: &str) -> Result<Locator> {
        Item::parse(body)?;
        Ok(Locator {
            key: body.into(),
            field: WHOLE.into(),
            body: body.into(),
        })
    }

    fn login(&self) -> Result<Session> {
        Ok(Session {
            credential: Credential::None,
            summary: "no login: the keychains of the current user".into(),
        })
    }

    fn probe(&self, _session: &Session, locator: &Locator) -> Result<String> {
        let item = Item::parse(&locator.body)?;
        if self.system == System::SecretService {
            let why =
                "existence not checked: secret-tool cannot look an item up without reading it";
            return Ok(why.into());
        }
        // Without -w, security prints the attributes of the item and not
        // its data, and asks for no access to it.
        let args = [&["find-generic-password"], &item.args("-s", "-a")[..]].concat();
        self.run(&item, &args)?;
        Ok("found".into())
    }

    fn read(&self, _session: &Session, locator: &Locator) -> Result<Secret> {
        let item = Item::parse(&locator.body)?;
        let args = match self.system {
            System::MacOs => {
                let item = item.args("-s", "-a");
                [&["find-generic-password"], &item[..], &["-w"]].concat()
            }
            System::SecretService => [&["lookup"], &item.args("service", "account")[..]].concat(),
        };
        let out = self.run(&item, &args)?.out;
        // The newline is the tool's and not the value's.
        Ok(Secret::whole(out.strip_suffix('\n').unwrap_or(&out)))
    }
}
