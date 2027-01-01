//! The stores that are reached through their own command-line tools (spec
//! 9.8, 11.10), each with a script in the place of the tool that answers as
//! it does.

use std::collections::BTreeMap;

use lask_eval::secrets::Secrets;
use lask_runtime::secret::keychain::{Item, Keychain, System};
use lask_runtime::secret::one_password::{Field, OnePassword};
use lask_runtime::secret::{Credential, Resolver, Result, SecretError, Session, Store, Variables};
use lask_syntax::code::ErrorCode;
use lask_testing::files::TempDir;

/// An environment with some variables.
pub fn env<const N: usize>(variables: [(&str, &str); N]) -> Variables {
    variables.map(|(k, v)| (k.into(), v.into())).into()
}

/// The fields of a secret that is a value.
pub fn whole(value: &str) -> Result<BTreeMap<String, String>> {
    Ok([(String::new(), value.into())].into())
}

/// Reads what a reference names, with all its fields.
pub fn read(store: &dyn Store, session: &Session, body: &str) -> Result<BTreeMap<String, String>> {
    let locator = store.locate(body).unwrap();
    Ok(store.read(session, &locator)?.fields)
}

pub fn probe(store: &dyn Store, session: &Session, body: &str) -> Result<String> {
    store.probe(session, &store.locate(body).unwrap())
}

/// The session of a store whose tool knows who reads.
fn session() -> Session {
    Session {
        credential: Credential::None,
        summary: String::new(),
    }
}

pub fn code<T>(result: Result<T>) -> Option<ErrorCode> {
    result.err().map(|e| e.code)
}

fn message<T>(result: Result<T>) -> Option<String> {
    result.err().map(|e| e.message)
}

/// A directory with a script in it that notes its arguments and goes on.
struct Tool {
    dir: TempDir,
}

impl Tool {
    fn new(name: &str, body: &str) -> Tool {
        let dir = TempDir::new();
        let calls = dir.join("calls");
        dir.script(name, &format!("echo \"$*\" >> '{calls}'\n{body}"));
        Tool { dir }
    }

    fn path(&self) -> String {
        self.dir.join("")
    }

    fn calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.dir.join("calls")).unwrap();
        calls.lines().map(str::to_string).collect()
    }
}

const OP: &str = r#"case "$1" in
  whoami)
    if [ -n "$OP_SERVICE_ACCOUNT_TOKEN" ]; then echo '{"url":"team.1password.com","user_type":"SERVICE_ACCOUNT"}'; exit 0; fi
    echo '[ERROR] 2026/01/01 00:00:00 account is not signed in' >&2; exit 1;;
  read)
    if [ "$3" = 'op://Private/GitHub/token' ]; then printf 'ghp_x'; exit 0; fi
    if [ "$3" = 'op://Private/GitHub/missing' ]; then echo "[ERROR] 2026/01/01 00:00:00 could not read secret '$3': item 'Private/GitHub' does not have a field 'missing'" >&2; exit 1; fi
    echo "[ERROR] 2026/01/01 00:00:00 could not read secret '$3': error initializing client: You are not currently signed in." >&2; exit 1;;
  item)
    if [ "$4" = Private ]; then echo '[{"id":"abc123","title":"GitHub"}]'; exit 0; fi
    echo "[ERROR] 2026/01/01 00:00:00 \"$4\" isn't a vault in this account. Specify the vault with its ID or name." >&2; exit 1;;
esac
exit 2
"#;

fn op<const N: usize>(tool: &Tool, variables: [(&str, &str); N]) -> OnePassword {
    let mut env = env(variables);
    env.insert("PATH".into(), tool.path());
    OnePassword::open(&env).unwrap()
}

#[test]
fn op_takes_the_references_of_1password() {
    let parts = |body| {
        let field = Field::parse(body).unwrap();
        [field.vault, field.item, field.field]
    };
    assert_eq!(
        parts("Private/GitHub/token"),
        ["Private", "GitHub", "token"]
    );
    assert_eq!(
        parts("Private/db/admin/password?attribute=otp"),
        ["Private", "db", "admin/password"]
    );
    for wrong in ["Private", "Private/GitHub", "a/b/c/d/e", "a//c"] {
        assert_eq!(code(Field::parse(wrong)), Some(ErrorCode::IoSecretRef));
    }
}

#[test]
fn op_has_to_be_on_the_path_and_connect_configured_as_a_whole() {
    let absent = OnePassword::open(&env([("PATH", "/nonexistent")]));
    assert_eq!(
        message(absent).as_deref(),
        Some("op: 'op' (the 1Password CLI) is not on PATH")
    );
    let tool = Tool::new("op", OP);
    let half = env([("PATH", &tool.path()), ("OP_CONNECT_HOST", "http://c")]);
    assert_eq!(
        message(OnePassword::open(&half)).as_deref(),
        Some("op: OP_CONNECT_HOST is set but OP_CONNECT_TOKEN is not")
    );
}

#[test]
fn op_names_how_it_signs_in() {
    let tool = Tool::new("op", OP);
    let account = op(&tool, [("OP_SERVICE_ACCOUNT_TOKEN", "ops_x")]);
    assert_eq!(account.target(), "1Password service account (op)");
    let summary = |store: &OnePassword| store.login().map(|s| s.summary);
    assert_eq!(
        summary(&account),
        Ok("service account, team.1password.com".into())
    );
    let host = ("OP_CONNECT_HOST", "http://connect:8080");
    let connect = op(&tool, [host, ("OP_CONNECT_TOKEN", "t")]);
    assert_eq!(
        connect.target(),
        "1Password Connect http://connect:8080 (op)"
    );
    assert_eq!(
        summary(&connect),
        Ok("Connect token (OP_CONNECT_TOKEN)".into())
    );
}

#[test]
fn a_login_through_the_app_is_not_refused_before_the_app_is_asked() {
    let tool = Tool::new("op", OP);
    let login = op(&tool, []).login().map(|s| s.summary);
    let why = "no session yet: the 1Password app is asked on the first read";
    assert_eq!(login, Ok(why.into()));
    let refuses = "echo '[ERROR] 2026/01/01 00:00:00 invalid service account token' >&2; exit 1";
    let tool = Tool::new("op", refuses);
    let login = op(&tool, [("OP_SERVICE_ACCOUNT_TOKEN", "bad")]).login();
    assert_eq!(code(login), Some(ErrorCode::IoSecretAuth));
}

#[test]
fn op_reads_without_a_newline_at_the_end() {
    let tool = Tool::new("op", OP);
    let value = read(&op(&tool, []), &session(), "Private/GitHub/token");
    assert_eq!(value, whole("ghp_x"));
    assert_eq!(
        tool.calls(),
        ["read --no-newline op://Private/GitHub/token"]
    );
}

#[test]
fn a_missing_field_is_told_from_no_session_by_what_op_says() {
    let tool = Tool::new("op", OP);
    let read = |body| code(read(&op(&tool, []), &session(), body));
    assert_eq!(
        read("Private/GitHub/missing"),
        Some(ErrorCode::IoSecretNotFound)
    );
    assert_eq!(read("Work/GitHub/token"), Some(ErrorCode::IoSecretAuth));
}

#[test]
fn an_item_is_looked_for_in_the_list_of_its_vault() {
    let tool = Tool::new("op", OP);
    let probe = |body| probe(&op(&tool, []), &session(), body);
    for found in ["Private/GitHub/token", "Private/abc123/token"] {
        assert_eq!(probe(found), Ok("item found (field not checked)".into()));
    }
    let missing = |why: &str| Err(SecretError::new(ErrorCode::IoSecretNotFound, why));
    assert_eq!(
        probe("Private/GitLab/token"),
        missing("op: no item 'GitLab' in vault 'Private'")
    );
    assert_eq!(
        probe("Nope/GitHub/token"),
        missing(
            "op: \"Nope\" isn't a vault in this account. Specify the vault with its ID or name."
        )
    );
    assert!(tool.calls().iter().all(|call| !call.starts_with("read")));
}

#[test]
fn a_program_reads_a_reference_to_1password() {
    let tool = Tool::new("op", OP);
    let resolver = Resolver::new(env([
        ("PATH", &tool.path()),
        ("LASK_SECRETS", "op"),
        ("GH", "{op://Private/GitHub/token}"),
    ]));
    let value = resolver.read(&Secrets::default(), "GH").unwrap();
    assert_eq!(value.as_deref(), Some("ghp_x"));
}

const SECURITY: &str = r#"case "$3" in
  github.com) case "$*" in *-w) echo 'pw-1';; *) echo 'keychain: "/x/login.keychain-db"';; esac; exit 0;;
  locked) echo 'security: SecKeychainSearchCopyNext: User interaction is not allowed.' >&2; exit 36;;
esac
echo 'security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.' >&2
exit 44
"#;

fn keychain(tool: &Tool, system: System) -> Keychain {
    Keychain::open(&env([("PATH", &tool.path())]), system).unwrap()
}

#[test]
fn a_keychain_reference_has_a_service_and_maybe_an_account() {
    let item = Item::parse("github.com?account=me").unwrap();
    assert_eq!((item.service, item.account), ("github.com", Some("me")));
    for wrong in ["?account=me", "s?account=", "s?user=me", "s?account=a&b=c"] {
        assert_eq!(code(Item::parse(wrong)), Some(ErrorCode::IoSecretRef));
    }
}

#[test]
fn security_has_to_be_on_the_path() {
    let absent = Keychain::open(&env([("PATH", "/nonexistent")]), System::MacOs);
    assert_eq!(
        message(absent).as_deref(),
        Some("keychain: 'security' is not on PATH")
    );
}

#[test]
fn a_password_is_read_without_the_newline_of_security() {
    let tool = Tool::new("security", SECURITY);
    let mac = keychain(&tool, System::MacOs);
    assert_eq!(mac.target(), "macOS keychain (security)");
    let value = read(&mac, &session(), "github.com?account=me");
    assert_eq!(value, whole("pw-1"));
    assert_eq!(
        tool.calls(),
        ["find-generic-password -s github.com -a me -w"]
    );
}

#[test]
fn security_is_asked_for_an_item_without_its_data() {
    let tool = Tool::new("security", SECURITY);
    let mac = keychain(&tool, System::MacOs);
    assert_eq!(probe(&mac, &session(), "github.com"), Ok("found".into()));
    assert_eq!(tool.calls(), ["find-generic-password -s github.com"]);
}

#[test]
fn a_missing_item_is_told_from_a_keychain_that_refuses() {
    let tool = Tool::new("security", SECURITY);
    let mac = keychain(&tool, System::MacOs);
    let why = "keychain: service 'gone': no such item";
    assert_eq!(
        read(&mac, &session(), "gone"),
        Err(SecretError::new(ErrorCode::IoSecretNotFound, why))
    );
    let locked = code(read(&mac, &session(), "locked"));
    assert_eq!(locked, Some(ErrorCode::IoSecretAuth));
}

const SECRET_TOOL: &str = r#"if [ "$*" = 'lookup service github.com account ci' ]; then printf 'pw-2'; exit 0; fi
if [ "$3" = nobus ]; then echo 'secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY' >&2; fi
exit 1
"#;

#[test]
fn the_secret_service_is_asked_by_the_service_and_the_account() {
    let tool = Tool::new("secret-tool", SECRET_TOOL);
    let linux = keychain(&tool, System::SecretService);
    assert_eq!(linux.target(), "Secret Service (secret-tool)");
    let value = read(&linux, &session(), "github.com?account=ci");
    assert_eq!(value, whole("pw-2"));
}

#[test]
fn a_missing_item_is_told_from_a_secret_service_that_is_not_there() {
    let tool = Tool::new("secret-tool", SECRET_TOOL);
    let linux = keychain(&tool, System::SecretService);
    let gone = code(read(&linux, &session(), "gone"));
    assert_eq!(gone, Some(ErrorCode::IoSecretNotFound));
    let why = "keychain: secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY";
    assert_eq!(
        read(&linux, &session(), "nobus"),
        Err(SecretError::new(ErrorCode::IoSecretUnreachable, why))
    );
}

#[test]
fn the_secret_service_cannot_look_an_item_up_without_reading_it() {
    let tool = Tool::new("secret-tool", SECRET_TOOL);
    let linux = keychain(&tool, System::SecretService);
    let why = "existence not checked: secret-tool cannot look an item up without reading it";
    assert_eq!(probe(&linux, &session(), "github.com"), Ok(why.into()));
}
