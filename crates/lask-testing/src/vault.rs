//! A stand-in for what the scheme `vault` uses of the API of Vault (spec
//! 9.8).
//!
//! It has:
//!
//! - `secret/`, a mount of KV version 2, where `secret/app` has version 1
//!   (`password=s3cr3t`) and version 2 (`password=v2pass`), both with
//!   `user=admin`;
//! - `kv1/`, a mount of KV version 1, where `kv1/db` has `url`;
//! - `aws/creds/deploy`, a dynamic secret: every read issues another
//!   `access_key` and `secret_key` under another lease.
//!
//! The token `root` may do anything, and `limited` may read `secret/app`
//! and nothing else, not even its metadata. A login with AppRole, of the
//! role `role` with the secret `secret`, issues `limited`.

use std::sync::{Arc, Mutex};

use lask_syntax::json::Json;
use lask_syntax::number::Number;

use crate::server::{Reply, Request, Server};

pub struct FakeVault {
    server: Server,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    sealed: bool,
    issued: u32,
    redirect: Option<(u16, String)>,
}

impl FakeVault {
    #[allow(clippy::new_without_default)]
    pub fn new() -> FakeVault {
        let state: Arc<Mutex<State>> = Arc::default();
        let used = state.clone();
        let answer = move |request: &Request| answer(&mut used.lock().unwrap(), request);
        FakeVault {
            server: Server::start(answer),
            state,
        }
    }

    pub fn address(&self) -> String {
        self.server.address()
    }

    pub fn seal(&self) {
        self.state.lock().unwrap().sealed = true;
    }

    /// Answers every request with a status, and with a location of a base
    /// and the path of the request, as a standby node would, or a hostile
    /// server.
    pub fn redirect(&self, status: u16, base: &str) {
        self.state.lock().unwrap().redirect = Some((status, base.into()));
    }

    /// The requests so far, as `<method> <path>`, with the path after
    /// `/v1/`.
    pub fn requests(&self) -> Vec<String> {
        let requests = self.server.seen().into_iter();
        let request = |r: Request| format!("{} {}", r.method, path(&r));
        requests.map(request).collect()
    }

    /// How many requests begin with something.
    pub fn count(&self, prefix: &str) -> usize {
        let requests = self.requests().into_iter();
        requests.filter(|r| r.starts_with(prefix)).count()
    }

    /// The tokens it was given, in order.
    pub fn tokens(&self) -> Vec<String> {
        let requests = self.server.seen().into_iter();
        let token = |r: Request| r.header("x-vault-token").map(str::to_string);
        requests.filter_map(token).collect()
    }

    /// The leases that were given back, in order.
    pub fn revoked(&self) -> Vec<String> {
        let requests = self.server.seen().into_iter();
        let revoked = requests.filter(|r| path(r) == "sys/leases/revoke");
        revoked.filter_map(|r| field(&r, "lease_id")).collect()
    }
}

fn path(request: &Request) -> &str {
    let target = &request.target;
    target.strip_prefix("/v1/").unwrap_or(target)
}

fn field(request: &Request, name: &str) -> Option<String> {
    let body = Json::parse(&request.body).ok()?;
    Some(body.get(name)?.as_str()?.to_string())
}

fn texts<const N: usize>(items: [&str; N]) -> Json {
    Json::Array(items.map(Json::string).to_vec())
}

fn int(n: i64) -> Json {
    Json::Number(Number::from(n))
}

fn ok<const N: usize>(fields: [(&str, Json); N]) -> Reply {
    Reply::json(200, &Json::object(fields))
}

fn errors<const N: usize>(status: u16, errors: [&str; N]) -> Reply {
    Reply::json(status, &Json::object([("errors", texts(errors))]))
}

fn answer(state: &mut State, request: &Request) -> Reply {
    if let Some((status, base)) = &state.redirect {
        return Reply::new(*status, "").with("Location", format!("{base}{}", request.target));
    }
    let (method, path) = (&*request.method, path(request));
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    if (method, path) == ("GET", "sys/health") {
        let fields = [
            ("sealed", Json::Bool(state.sealed)),
            ("version", Json::string("1.20.4")),
        ];
        return Reply {
            status: if state.sealed { 503 } else { 200 },
            ..ok(fields)
        };
    }
    if state.sealed {
        return errors(503, ["Vault is sealed"]);
    }
    let token = request.header("x-vault-token");
    let (root, limited) = (token == Some("root"), token == Some("limited"));
    let denied = || errors(403, ["permission denied"]);
    match (method, path) {
        ("GET", "auth/token/lookup-self") => {
            let (ttl, policies) = match (root, limited) {
                (true, _) => (0, texts(["root"])),
                (_, true) => (3600, texts(["default", "limited"])),
                _ => return errors(403, ["permission denied", "invalid token"]),
            };
            let data = Json::object([("ttl", int(ttl)), ("policies", policies)]);
            return ok([("data", data)]);
        }
        ("POST", "auth/approle/login") => {
            let given = ["role_id", "secret_id"].map(|name| field(request, name));
            if given != [Some("role".into()), Some("secret".into())] {
                return errors(400, ["invalid role or secret ID"]);
            }
            let auth = Json::object([
                ("client_token", Json::string("limited")),
                ("lease_duration", int(3600)),
                ("policies", texts(["default", "limited"])),
            ]);
            return ok([("auth", auth)]);
        }
        _ if !root && !limited => return denied(),
        ("GET", _) => {
            if let Some(path) = path.strip_prefix("sys/internal/ui/mounts/") {
                return mount_of(path).unwrap_or_else(denied);
            }
        }
        ("POST", "sys/capabilities-self") => {
            let asked = Json::parse(&request.body).unwrap();
            let paths = asked.get("paths").and_then(Json::as_array);
            let paths = paths.unwrap_or_default().iter().filter_map(Json::as_str);
            let granted = |path: &str| match path {
                _ if root => "root",
                "secret/data/app" => "read",
                _ => "deny",
            };
            let granted = paths.map(|p| (p, texts([granted(p)])));
            return Reply::json(200, &Json::object(granted));
        }
        ("PUT", "sys/leases/revoke") => return Reply::new(204, ""),
        _ => {}
    }
    match (method, path) {
        ("GET", "secret/data/app") => match query {
            "version=1" => app("s3cr3t", 1),
            "" | "version=2" => app("v2pass", 2),
            _ => errors(404, []),
        },
        ("GET", _) if limited => denied(),
        ("GET", "secret/metadata/app") => {
            let kept = Json::object([
                ("deletion_time", Json::string("")),
                ("destroyed", Json::Bool(false)),
            ]);
            let versions = Json::object([("1", kept.clone()), ("2", kept)]);
            let data = Json::object([("current_version", int(2)), ("versions", versions)]);
            ok([("data", data)])
        }
        ("GET", "kv1/db") => {
            let url = ("url", Json::string("postgres://db"));
            ok([("data", Json::object([url]))])
        }
        ("GET", "aws/creds/deploy") => {
            state.issued += 1;
            let n = state.issued;
            let text = |t: &str| Json::string(format!("{t}{n}"));
            let keys = [("access_key", text("AK")), ("secret_key", text("SK"))];
            ok([
                ("lease_id", text("aws/creds/deploy/L")),
                ("data", Json::object(keys)),
            ])
        }
        _ => errors(404, []),
    }
}

fn mount_of(path: &str) -> Option<Reply> {
    let mounts = [
        ("secret/", "kv", Some("2")),
        ("kv1/", "kv", None),
        ("aws/", "aws", None),
    ];
    let (mount, kind, version) = mounts.iter().find(|(m, ..)| path.starts_with(m))?;
    let options = version.map(|v| Json::object([("version", Json::string(v))]));
    let data = Json::object([
        ("path", Json::string(*mount)),
        ("type", Json::string(*kind)),
        ("options", options.unwrap_or(Json::Null)),
    ]);
    Some(ok([("data", data)]))
}

fn app(password: &str, version: i64) -> Reply {
    let fields = Json::object([
        ("password", Json::string(password)),
        ("user", Json::string("admin")),
    ]);
    let metadata = Json::object([("version", int(version))]);
    ok([
        ("lease_id", Json::string("")),
        (
            "data",
            Json::object([("data", fields), ("metadata", metadata)]),
        ),
    ])
}
