//! Where a container given `egress` is placed (spec 10.12): on a network
//! with no route out, beside a proxy that is also on one with a route, and
//! that forwards only what `egress` lists.
//!
//! The networks and the proxy are made at the first use that needs them,
//! are shared by every use of the run with the same entries, and are
//! removed when it ends. They are labelled with the process that made them,
//! so that a later one can remove what it left.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use lask_check::access::EgressEntry;
use lask_eval::events::{hex, random_bytes};
use lask_eval::text::strip;
use lask_eval::value::{Failure, MapKey, Record, Value};
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;

use super::engine::{Backend, Engine};
use crate::process::{live_of, lock};
use crate::reaper::{self, EGRESS_OWNER};

/// The image of the proxy, which is in `egress-proxy/` of the repository of
/// lask. Each release names one by its digest, so that the proxy a
/// container goes through is fixed by the lask that starts it.
const RELEASED_IMAGE: &str = "ghcr.io/lask-task-runner/lask-egress-proxy@sha256:97f1181305de62395aafe7ea5f450a0d10f2e6d1176577b00f6bbe0dc8791c4d";

/// The name and the port by which every container reaches its proxy.
pub const PROXY_HOST: &str = "lask-egress-proxy";
pub const PROXY_PORT: u16 = 3128;

/// How often, 100 milliseconds apart, the proxy is asked whether it is
/// ready.
const TRIES: u32 = 100;

/// The entries of `egress` in the run options (spec 10.12), none when it is
/// not given.
pub fn entries(options: &Record) -> Result<Option<Vec<EgressEntry>>, Failure> {
    let invalid = |why: String| Failure::runtime(ErrorCode::RuntimeValue, why);
    let written = match options.get("egress") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(written)) => written,
        Some(_) => return Err(invalid("egress takes an array of <host>:<port>".into())),
    };
    let mut entries = Vec::new();
    for value in written.iter() {
        match value {
            Value::Null => {}
            Value::String(text) => entries.push(EgressEntry::parse(text).map_err(invalid)?),
            _ => {
                let why = "an entry of egress is a string, <host>:<port>";
                return Err(invalid(why.into()));
            }
        }
    }
    let is_given = |name: &&&str| match options.get(**name) {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => items.iter().any(|v| !matches!(v, Value::Null)),
        Some(_) => true,
    };
    if let Some(name) = ["network", "publish"].iter().find(is_given) {
        return Err(invalid(format!(
            "'{name}' is given with egress, which provides the network"
        )));
    }
    Ok(Some(entries))
}

/// The image of the proxy: the one that is set, as
/// `LASK_EGRESS_PROXY_IMAGE` does for a lask under development, or the one
/// of this release.
pub fn proxy_image(set: Option<&str>) -> String {
    match set.map(str::trim) {
        None | Some("") => RELEASED_IMAGE.into(),
        Some(image) => image.into(),
    }
}

/// The networks and the proxy of one `egress`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub inside: String,
    pub outside: String,
    pub proxy: String,
}

/// The placements of a run, by their entries.
pub struct Placements {
    image: String,
    made: Mutex<Made>,
}

#[derive(Default)]
struct Made {
    placements: BTreeMap<BTreeSet<String>, Arc<Placement>>,
    /// Whether what gone processes left was looked for.
    swept: bool,
}

impl Placements {
    /// None yet, of proxies of an image.
    pub fn new(image: String) -> Placements {
        Placements {
            image,
            made: Mutex::default(),
        }
    }

    /// The placement for some entries, which is made if the run has none.
    pub fn place(
        &self,
        backend: &dyn Backend,
        entries: &[EgressEntry],
    ) -> Result<Arc<Placement>, Failure> {
        let key: BTreeSet<String> = entries.iter().map(EgressEntry::to_string).collect();
        let mut made = lock(&self.made);
        if let Some(placement) = made.placements.get(&key) {
            return Ok(placement.clone());
        }
        if !std::mem::replace(&mut made.swept, true) {
            sweep(backend);
        }
        let placement = Arc::new(make(backend, &self.image, &key)?);
        made.placements.insert(key, placement.clone());
        Ok(placement)
    }

    /// Removes them all, when the run ends.
    pub fn remove(&self, backend: &dyn Backend) {
        let placements = std::mem::take(&mut lock(&self.made).placements);
        for p in placements.values() {
            remove_pieces(backend, &[&p.proxy], &[&p.inside, &p.outside]);
        }
    }
}

fn make(
    backend: &dyn Backend,
    image: &str,
    entries: &BTreeSet<String>,
) -> Result<Placement, Failure> {
    if !backend.has_image(image) {
        return Err(Failure::io(
            ErrorCode::IoImageMissing,
            format!("the egress proxy image {image} is not materialized; run 'lask sync'"),
        ));
    }
    let engine = backend.engine();
    // What this makes is removed by the reaper should lask be killed.
    reaper::ensure(engine.name().as_ref());
    let proxy = format!("lask-egress-{}", hex(&random_bytes::<6>()));
    let placement = Placement {
        inside: format!("{proxy}-in"),
        outside: format!("{proxy}-out"),
        proxy,
    };
    let Placement {
        inside,
        outside,
        proxy,
    } = &placement;
    let failed = |why: String| Failure::io(ErrorCode::IoEnvResolve, why);
    let undone = |why: String| {
        remove_pieces(backend, &[proxy], &[inside, outside]);
        failed(why)
    };

    let label = format!("{EGRESS_OWNER}={}", reaper::owner());
    let network = |args: &[&str], name: &str| {
        let args = [&["network", "create"], args, &["--label", &label, name]].concat();
        backend.client(&args)
    };
    network(&["--internal"], inside).map_err(|e| {
        failed(format!(
            "egress needs a network with no route out, which {engine} could not create: {e}"
        ))
    })?;
    network(&[], outside)
        .map_err(|e| undone(format!("cannot create the outside network of egress: {e}")))?;

    let listen = format!(":{PROXY_PORT}");
    let run = [
        "run",
        "-d",
        "--pull=never",
        "--name",
        proxy,
        "--label",
        &label,
    ];
    let mut args: Vec<String> = run.map(str::to_string).to_vec();
    args.extend(network_args(engine, inside, outside));
    args.extend([image.into(), "-listen".into(), listen]);
    args.extend(entries.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    backend
        .client(&args)
        .and_then(|_| await_ready(backend, proxy))
        .map_err(|e| undone(format!("the egress proxy did not start: {e}")))?;
    Ok(placement)
}

/// The proxy is started on both networks at once, since nerdctl cannot add
/// one later. It is found on the inside one by [`PROXY_HOST`]: an alias on
/// that network, or its host name for nerdctl, whose containers on one
/// network know each other's.
fn network_args(engine: Engine, inside: &str, outside: &str) -> Vec<String> {
    let inside = match engine {
        Engine::Docker => format!("name={inside},alias={PROXY_HOST}"),
        Engine::Podman => format!("{inside}:alias={PROXY_HOST}"),
        Engine::Nerdctl => inside.into(),
    };
    let mut args = vec!["--network", &inside, "--network", outside];
    if engine == Engine::Nerdctl {
        args.extend(["--hostname", PROXY_HOST]);
    }
    args.into_iter().map(str::to_string).collect()
}

/// Waits for the proxy to say that it listens.
fn await_ready(backend: &dyn Backend, proxy: &str) -> Result<(), String> {
    let logs = || backend.client(&["logs", proxy]);
    for _ in 0..TRIES {
        if logs().is_ok_and(|l| {
            l.lines()
                .any(|l| event(l).is_some_and(|(e, _)| e == "ready"))
        }) {
            return Ok(());
        }
        let running = backend.client(&["inspect", "--format", "{{.State.Running}}", proxy]);
        if running.is_ok_and(|r| r.trim() == "false") {
            let said = logs().unwrap_or_else(|e| e);
            return Err(format!("it exited: {}", strip(&said)));
        }
        thread::sleep(Duration::from_millis(100));
    }
    let said = logs()?;
    Err(match strip(&said) {
        "" => "it said nothing within 10 seconds".into(),
        said => format!("it said nothing within 10 seconds: {said}"),
    })
}

/// A line of the log of the proxy: what happened, and with what
/// destination.
fn event(line: &str) -> Option<(String, Option<String>)> {
    let line = Json::parse(line).ok()?;
    let text = |name: &str| line.get(name)?.as_str().map(str::to_string);
    Some((text("event")?, text("destination")))
}

impl Placement {
    /// The run options of a container beside the proxy (spec 10.12): on the
    /// inside network, with the variables that name the proxy, where the
    /// program does not set them.
    pub fn options(&self, options: &Record) -> Record {
        let url = Value::from(format!("http://{PROXY_HOST}:{PROXY_PORT}"));
        let direct = Value::from("localhost,127.0.0.1,::1");
        let mut env = lask_eval::value::Map::new();
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            env.insert(MapKey::String(name.into()), url.clone());
        }
        for name in ["NO_PROXY", "no_proxy"] {
            env.insert(MapKey::String(name.into()), direct.clone());
        }
        env.insert(MapKey::String("NODE_USE_ENV_PROXY".into()), "1".into());
        if let Some(Value::Map(own)) = options.get("env") {
            env.extend(own.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let mut options = options.clone();
        options.remove("egress");
        options.insert("network".into(), self.inside.as_str().into());
        options.insert("env".into(), env.into());
        options
    }

    /// How far the log of the proxy has come, to read what it refuses from
    /// here on.
    pub fn mark(&self, backend: &dyn Backend) -> usize {
        let logs = backend.client(&["logs", &self.proxy]);
        logs.map_or(0, |l| l.lines().count())
    }

    /// The destinations refused since a mark, each once.
    pub fn refused_since(&self, backend: &dyn Backend, mark: usize) -> Vec<String> {
        let logs = backend.client(&["logs", &self.proxy]).unwrap_or_default();
        let mut refused = Vec::new();
        for line in logs.lines().skip(mark) {
            if let Some((event, Some(destination))) = event(line)
                && event == "denied"
                && !refused.contains(&destination)
            {
                refused.push(destination);
            }
        }
        refused
    }
}

fn remove_pieces<S: AsRef<str>>(backend: &dyn Backend, containers: &[S], networks: &[S]) {
    if !containers.is_empty() {
        let mut args = vec!["rm", "--force"];
        args.extend(containers.iter().map(AsRef::as_ref));
        let _gone = backend.client(&args);
    }
    for network in networks {
        let _gone = backend.client(&["network", "rm", network.as_ref()]);
    }
}

/// Removes what a process on this host left that is gone: the proxies
/// first, and then the networks they were on.
fn sweep(backend: &dyn Backend) {
    let label = format!("label={EGRESS_OWNER}");
    let list = |args: &[&str]| backend.client(args).unwrap_or_default();
    let format = format!("{{{{.Names}}}} {{{{.Label \"{EGRESS_OWNER}\"}}}}");
    let listed = list(&["ps", "-a", "--filter", &label, "--format", &format]);
    let owned = |line: &str| {
        let (name, owner) = line.trim().split_once(' ')?;
        Some((name.to_string(), owner.trim().to_string()))
    };
    let proxies: Vec<(String, String)> = listed.lines().filter_map(owned).collect();
    // nerdctl lists no label of a network, so each is asked for its own.
    let listed = list(&["network", "ls", "--filter", &label, "--format", "{{.Name}}"]);
    let network = |name: &str| {
        let labels = list(&["network", "inspect", name, "--format", "{{json .Labels}}"]);
        let owner = Json::parse(labels.trim())
            .ok()?
            .get(EGRESS_OWNER)?
            .as_str()?
            .to_string();
        Some((name.to_string(), owner))
    };
    let names = listed.lines().map(str::trim).filter(|l| !l.is_empty());
    let networks: Vec<(String, String)> = names.filter_map(network).collect();

    let host = reaper::host();
    let pid = |owner: &str| -> Option<u32> {
        let (on, pid) = owner.rsplit_once(':')?;
        (on == host).then(|| pid.parse().ok())?
    };
    let pids = proxies.iter().chain(&networks).filter_map(|(_, o)| pid(o));
    let live = live_of(&pids.collect::<Vec<_>>());
    let is_gone = |owner: &str| pid(owner).is_some_and(|p| !live.contains(&p));
    let gone = |owned: &[(String, String)]| -> Vec<String> {
        let gone = owned.iter().filter(|(_, owner)| is_gone(owner));
        gone.map(|(name, _)| name.clone()).collect()
    };
    remove_pieces(backend, &gone(&proxies), &gone(&networks));
}
