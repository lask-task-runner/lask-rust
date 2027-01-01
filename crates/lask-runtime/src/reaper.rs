//! The reaper: a process of its own that removes the containers of lask
//! when lask ends without doing so (spec 11.12). No process can handle the
//! signal that kills it, so the clean-up that is then left out has to be
//! done by another.
//!
//! Lask starts the reaper before its first container, and holds the end of
//! a pipe that the reaper reads. When lask ends as it should, it says so on
//! the pipe, and the reaper exits. A pipe that closes without that word
//! means that lask was killed, or left at once on a second signal: the
//! reaper then removes every container, and the networks of `egress`, that
//! are labelled as those of this process.
//!
//! It watches the process and not a run, so there is one for the process.
//! Only the program `lask` starts one, since the reaper is that program run
//! again: the tests, and a program that uses this as a library, do not.

use std::io::{self, PipeWriter, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::process::{lock, output, start};

/// The label of every container that lask starts, which names the process
/// that did.
pub const OWNER: &str = "io.lask.owner";

/// The label of the networks and the proxy of `egress` (spec 10.12), by
/// which a later lask also removes what one left.
pub const EGRESS_OWNER: &str = "io.lask.egress.owner";

/// The command of the program that is the reaper.
pub const COMMAND: &str = "__reap";

/// The name of this host.
pub fn host() -> String {
    let uname = rustix::system::uname();
    uname.nodename().to_string_lossy().into_owned()
}

/// This process, as its labels name it: `<host>:<pid>`.
pub fn owner() -> &'static str {
    static OWNER: OnceLock<String> = OnceLock::new();
    OWNER.get_or_init(|| format!("{}:{}", host(), std::process::id()))
}

/// The arguments of a `run`, with the label of this process.
pub fn labelled(mut args: Vec<String>) -> Vec<String> {
    if args.first().is_some_and(|a| a == "run") {
        let label = format!("{OWNER}={}", owner());
        args.splice(1..1, ["--label".to_string(), label]);
    }
    args
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static PIPE: Mutex<Option<PipeWriter>> = Mutex::new(None);

/// Lets this process start a reaper. Its program must answer [`COMMAND`]
/// with [`run`].
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// Starts the reaper, with the client of the engine, unless it is running.
/// One that cannot be started costs only the clean-up after a kill.
pub fn ensure(client: &Path) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let mut pipe = lock(&PIPE);
    if pipe.is_none() {
        *pipe = launch(client).ok();
    }
}

fn launch(client: &Path) -> io::Result<PipeWriter> {
    let (reader, writer) = io::pipe()?;
    let mut reaper = Command::new(std::env::current_exe()?);
    reaper
        .arg(COMMAND)
        .arg(client)
        .arg(owner())
        .stdin(reader)
        // A pipe that lask writes its result to must end when lask does.
        .stdout(Stdio::null())
        // The terminal sends its signals to a process group, and what stops
        // lask must not stop the reaper.
        .process_group(0);
    start(&mut reaper)?;
    Ok(writer)
}

/// Tells the reaper that lask has cleaned up after itself, and lets it go:
/// what every way out of lask does but an immediate one.
pub fn release() {
    if let Some(mut pipe) = lock(&PIPE).take() {
        let _gone = pipe.write_all(b"done\n");
    }
}

/// The reaper itself, given the client and the owner. It waits for its
/// input to end.
pub fn run(client: &str, owner: &str) {
    // It outlives what stops lask.
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        let _noted = signal_hook::flag::register(signal, Arc::default());
    }
    let mut said = String::new();
    let heard = io::stdin().read_to_string(&mut said);
    if heard.is_ok() && said.lines().any(|l| l == "done") {
        return;
    }
    remove_leftovers(client, owner);
}

fn remove_leftovers(client: &str, owner: &str) {
    let list = |args: &[&str], label: &str| -> Vec<String> {
        let filter = format!("label={label}={owner}");
        let listed = output(Command::new(client).args(args).args(["--filter", &filter]));
        match listed {
            Ok(listed) if listed.status.success() => String::from_utf8_lossy(&listed.stdout)
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            _ => vec![],
        }
    };
    let remove = |args: &[&str], ids: &[String]| {
        if !ids.is_empty() {
            let _gone = output(Command::new(client).args(args).args(ids));
        }
    };
    let mut containers = list(&["ps", "-aq"], OWNER);
    for proxy in list(&["ps", "-aq"], EGRESS_OWNER) {
        if !containers.contains(&proxy) {
            containers.push(proxy);
        }
    }
    remove(&["rm", "-f"], &containers);
    let networks = list(&["network", "ls", "-q"], EGRESS_OWNER);
    remove(&["network", "rm"], &networks);
}
