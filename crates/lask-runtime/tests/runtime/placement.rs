//! Placing a container given `egress` (spec 10.12) by an engine whose
//! client answers from a script: what the networks and the proxy are made
//! with, how each failure on the way is reported and undone, how long the
//! proxy is waited for, and what is swept of a run that is gone.

use std::process::Command;
use std::sync::{Arc, Mutex};

use lask_check::access::EgressEntry;
use lask_eval::value::Failure;
use lask_runtime::container::egress::{Placement, Placements, proxy_image};
use lask_runtime::container::engine::Engine;
use lask_runtime::reaper;
use lask_syntax::code::ErrorCode;
use lask_testing::assert_contains;

use crate::fake::Scripted;

type Answer = Result<&'static str, &'static str>;

const READY: Answer = Ok("{\"event\":\"ready\"}\n");

/// A client that answers a call by the first rule whose words it begins
/// with, and any other with nothing.
fn scripted(engine: Engine, present: bool, script: &[(&'static str, Answer)]) -> Scripted {
    let script = script.to_vec();
    Scripted::new(engine, present, move |args| {
        let call = format!("{} ", args.join(" "));
        let rule = script
            .iter()
            .find(|(w, _)| call.starts_with(&format!("{w} ")));
        let (_, answer) = rule.unwrap_or(&("", Ok("")));
        answer.map(str::to_string).map_err(str::to_string)
    })
}

fn docker(script: &[(&'static str, Answer)]) -> Scripted {
    scripted(Engine::Docker, true, script)
}

fn placements() -> Placements {
    Placements::new("proxy:test".into())
}

fn place(
    placements: &Placements,
    backend: &Scripted,
    entries: &[&str],
) -> Result<Arc<Placement>, Failure> {
    let entries = entries.iter().map(|e| EgressEntry::parse(e).unwrap());
    placements.place(backend, &entries.collect::<Vec<_>>())
}

/// The code and the message of why a placement is not made.
fn failure(backend: &Scripted) -> (ErrorCode, String) {
    let failure = place(&placements(), backend, &["a.example:443"]).unwrap_err();
    (failure.code.unwrap(), failure.message())
}

/// The two first words of each call that removes something.
fn removals(backend: &Scripted) -> Vec<String> {
    let calls = backend.calls.lock().unwrap();
    let calls = calls.iter().map(|c| c[..2].join(" "));
    calls
        .filter(|c| c == "rm --force" || c == "network rm")
        .collect()
}

#[test]
fn what_a_gone_process_of_this_host_left_is_swept_and_the_rest_stays() {
    let mut ended = Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    let host = reaper::host();
    let gone = format!("{host}:{}", ended.id());
    let live = format!("{host}:{}", std::process::id());
    let backend = Scripted::new(Engine::Docker, false, move |args| {
        let labels = |owner: &str| format!("{{\"io.lask.egress.owner\":\"{owner}\"}}");
        Ok(match args {
            ["ps", ..] => format!(
                "lask-egress-gone {gone}\nlask-egress-live {live}\n\
                 lask-egress-far elsewhere:1\nlask-egress-odd {host}:x\n"
            ),
            ["network", "ls", ..] => {
                "lask-egress-gone-in\nlask-egress-live-in\nunlabelled\n".into()
            }
            ["network", "inspect", "lask-egress-gone-in", ..] => labels(&gone),
            ["network", "inspect", "lask-egress-live-in", ..] => labels(&live),
            ["network", "inspect", ..] => "null".into(),
            _ => String::new(),
        })
    });
    assert_eq!(failure(&backend).0, ErrorCode::IoImageMissing);
    assert_eq!(
        backend.calls_of(&["rm"]),
        [["rm", "--force", "lask-egress-gone"]]
    );
    assert_eq!(
        backend.calls_of(&["network", "rm"]),
        [["network", "rm", "lask-egress-gone-in"]]
    );
}

#[test]
fn the_image_of_the_proxy_is_the_one_set_or_that_of_the_release() {
    assert_eq!(proxy_image(Some(" proxy:dev ")), "proxy:dev");
    for none in [Some(" "), None] {
        assert_contains!(proxy_image(none), "lask-egress-proxy@sha256:");
    }
}

#[test]
fn nothing_is_made_when_the_image_of_the_proxy_is_missing() {
    let backend = scripted(Engine::Docker, false, &[("logs", READY)]);
    let why = "the egress proxy image proxy:test is not materialized; run 'lask sync'";
    assert_eq!(failure(&backend), (ErrorCode::IoImageMissing, why.into()));
    assert!(backend.calls_of(&["network", "create"]).is_empty());
    assert!(backend.calls_of(&["run"]).is_empty());
}

/// Whether some words are in a call, next to each other.
#[track_caller]
fn assert_has(call: &[String], words: &[&str]) {
    let has = call.windows(words.len()).any(|w| w == words);
    assert!(has, "{words:?} is not in {call:?}");
}

#[test]
fn docker_makes_an_internal_network_an_outside_one_and_the_proxy_on_both() {
    let backend = docker(&[("logs", READY)]);
    let entries = ["b.example:443", "a.example:80", "a.example:80"];
    let p = place(&placements(), &backend, &entries).unwrap();
    let created = backend.calls_of(&["network", "create"]);
    assert_eq!(created.len(), 2);
    assert_eq!(created[0][2], "--internal");
    assert_eq!(created[1][2], "--label");
    assert_eq!(created[0].last(), Some(&p.inside));
    assert_eq!(created[1].last(), Some(&p.outside));
    let runs = backend.calls_of(&["run"]);
    let [run] = &runs[..] else {
        panic!("not one run: {runs:?}")
    };
    assert_eq!(run[..5], ["run", "-d", "--pull=never", "--name", &p.proxy]);
    let inside = format!("name={},alias=lask-egress-proxy", p.inside);
    assert_has(run, &["--network", &inside, "--network", &p.outside]);
    // The entries once each, in order, after the image.
    let image = run.iter().position(|a| a == "proxy:test").unwrap();
    assert_eq!(
        run[image + 1..],
        ["-listen", ":3128", "a.example:80", "b.example:443"]
    );
}

#[test]
fn the_same_entries_have_one_placement() {
    let placements = placements();
    let first = place(&placements, &docker(&[("logs", READY)]), &["a.example:443"]);
    let backend = docker(&[("logs", READY)]);
    let again = place(&placements, &backend, &["a.example:443"]);
    assert_eq!(again.unwrap(), first.unwrap());
    assert!(backend.calls.lock().unwrap().is_empty());
}

#[test]
fn each_run_makes_its_own_placement() {
    let first = place(
        &placements(),
        &docker(&[("logs", READY)]),
        &["a.example:443"],
    );
    let backend = docker(&[("logs", READY)]);
    let other = place(&placements(), &backend, &["a.example:443"]);
    assert_ne!(other.unwrap(), first.unwrap());
    assert_eq!(backend.calls_of(&["run"]).len(), 1);
}

#[test]
fn podman_finds_the_proxy_by_an_alias_and_nerdctl_by_its_host_name() {
    let run = |engine| {
        let backend = scripted(engine, true, &[("logs", READY)]);
        let placement = place(&placements(), &backend, &["a.example:443"]).unwrap();
        (placement, backend.calls_of(&["run"]).concat())
    };
    let (p, call) = run(Engine::Podman);
    let inside = format!("{}:alias=lask-egress-proxy", p.inside);
    assert_has(&call, &["--network", &inside, "--network", &p.outside]);
    let (p, call) = run(Engine::Nerdctl);
    let networks = ["--network", &p.inside, "--network", &p.outside];
    assert_has(
        &call,
        &[&networks[..], &["--hostname", "lask-egress-proxy"]].concat(),
    );
}

#[test]
fn without_the_internal_network_there_is_nothing_to_undo() {
    let backend = docker(&[
        (
            "network create --internal",
            Err("rootless networks need slirp"),
        ),
        ("logs", READY),
    ]);
    let why = "egress needs a network with no route out, which docker could not create: \
               rootless networks need slirp";
    assert_eq!(failure(&backend), (ErrorCode::IoEnvResolve, why.into()));
    assert!(removals(&backend).is_empty());
}

#[test]
fn the_inside_network_is_removed_when_the_outside_one_is_not_made() {
    let backend = docker(&[
        ("network create --label", Err("address pools exhausted")),
        ("logs", READY),
    ]);
    let why = "cannot create the outside network of egress: address pools exhausted";
    assert_eq!(failure(&backend), (ErrorCode::IoEnvResolve, why.into()));
    assert_eq!(backend.calls_of(&["network", "rm"]).len(), 2);
}

#[test]
fn both_networks_are_removed_when_the_proxy_does_not_start() {
    let backend = docker(&[("run", Err("port in use")), ("logs", READY)]);
    let why = "the egress proxy did not start: port in use";
    assert_eq!(failure(&backend), (ErrorCode::IoEnvResolve, why.into()));
    assert_eq!(
        removals(&backend),
        ["rm --force", "network rm", "network rm"]
    );
}

#[test]
fn a_proxy_that_exits_is_reported_with_what_it_logged() {
    let logs = Ok("bad flag -listen\n");
    let backend = docker(&[("logs", logs), ("inspect", Ok("false\n"))]);
    let why = "the egress proxy did not start: it exited: bad flag -listen";
    assert_eq!(failure(&backend), (ErrorCode::IoEnvResolve, why.into()));
    assert_eq!(backend.calls_of(&["network", "rm"]).len(), 2);
}

#[test]
fn a_proxy_that_is_not_ready_in_ten_seconds_is_given_up() {
    let backend = docker(&[("logs", Ok("starting\n")), ("inspect", Ok("true\n"))]);
    let why = "the egress proxy did not start: it said nothing within 10 seconds: starting";
    assert_eq!(failure(&backend), (ErrorCode::IoEnvResolve, why.into()));
}

#[test]
fn each_destination_refused_since_a_mark_is_read_once() {
    let logs = Arc::new(Mutex::new(READY.unwrap().to_string()));
    let read = logs.clone();
    let backend = Scripted::new(Engine::Docker, true, move |args| {
        Ok(match args[0] {
            "logs" => read.lock().unwrap().clone(),
            _ => String::new(),
        })
    });
    let p = place(&placements(), &backend, &["good.example:443"]).unwrap();
    let mark = p.mark(&backend);
    let more = [
        r#"{"event":"denied","destination":"evil.example:443"}"#,
        "not json",
        r#"{"event":"denied","destination":"evil.example:443"}"#,
        r#"{"event":"allowed","destination":"good.example:443"}"#,
    ];
    *logs.lock().unwrap() += &more.join("\n");
    assert_eq!(p.refused_since(&backend, mark), ["evil.example:443"]);
    assert!(p.refused_since(&backend, 99).is_empty());
}

#[test]
fn the_end_of_a_run_removes_the_proxy_and_its_networks() {
    let (placements, backend) = (placements(), docker(&[("logs", READY)]));
    let p = place(&placements, &backend, &["a.example:443"]).unwrap();
    placements.remove(&backend);
    assert_eq!(backend.calls_of(&["rm"]), [["rm", "--force", &p.proxy]]);
    assert_eq!(
        backend.calls_of(&["network", "rm"]),
        [["network", "rm", &p.inside], ["network", "rm", &p.outside]]
    );
}
