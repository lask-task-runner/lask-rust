//! The reaper on its own (spec 11.12): `lask __reap <client> <owner>`
//! run as an invocation runs it, with its stdin the pipe the invocation
//! holds, against a client that answers as it is told. "Cli.SignalSpec"
//! has an invocation start it and be killed.

use crate::harness::*;

/// What an engine says of the owner `h:1`.
const LEFTOVERS: &str = r#"case "$*" in
  'ps -aq --filter label=io.lask.owner=h:1') echo c1; echo shared ;;
  'ps -aq --filter label=io.lask.egress.owner=h:1') echo shared; echo proxy1 ;;
  'network ls -q --filter label=io.lask.egress.owner=h:1') echo n-in; echo n-out ;;
esac
"#;

/// A directory with a client of an engine in it, which notes what it is
/// asked and then does this.
fn client(body: &str) -> Folder {
    let dir = project(&[("calls", "")]);
    let calls = quoted(&dir.join("calls"));
    let script = format!("printf '%s\\n' \"$*\" >> {calls}\n{body}\n");
    dir.script("docker", &script);
    dir
}

/// Runs the reaper of `h:1`, which lask told this before it ended.
fn reap(dir: &Folder, said: &str) -> Ran {
    dir.lask_with(["__reap", &dir.join("docker"), "h:1"], said)
}

#[test]
fn removes_the_containers_the_proxy_and_the_networks_of_an_owner_whose() {
    let dir = client(LEFTOVERS);
    assert_eq!(reap(&dir, ""), ran(0, "", ""));
    assert_eq!(
        dir.read("calls"),
        "ps -aq --filter label=io.lask.owner=h:1
ps -aq --filter label=io.lask.egress.owner=h:1
rm -f c1 shared proxy1
network ls -q --filter label=io.lask.egress.owner=h:1
network rm n-in n-out
"
    );
}

#[test]
fn removes_nothing_when_the_invocation_said_it_was_done_whatever_else_it() {
    let dir = client(LEFTOVERS);
    assert_eq!(reap(&dir, "partial\ndone\n").code, 0);
    assert_eq!(dir.read("calls"), "");
}

#[test]
fn asks_for_the_owners_containers_and_networks_and_removes_nothing_when() {
    let dir = client("");
    assert_eq!(reap(&dir, "not done\n").code, 0);
    assert_eq!(
        dir.read("calls"),
        "ps -aq --filter label=io.lask.owner=h:1
ps -aq --filter label=io.lask.egress.owner=h:1
network ls -q --filter label=io.lask.egress.owner=h:1
"
    );
}

#[test]
fn takes_a_client_that_fails_or_that_is_not_there_as_having_nothing_to() {
    let dir = client("echo c1; exit 1");
    assert_eq!(reap(&dir, "").code, 0);
    assert_eq!(lines(&dir.read("calls")).len(), 3);
    let dir = folder();
    let r = dir.lask(["__reap", &dir.join("no-such-client"), "h:1"]);
    assert_eq!((r.code, &*r.err), (0, ""));
}

#[test]
fn does_nothing_given_other_than_a_client_and_an_owner() {
    let dir = client(LEFTOVERS);
    let r = dir.lask(["__reap", &dir.join("docker")]);
    assert_eq!(r, ran(0, "", ""));
    assert_eq!(dir.read("calls"), "");
}
