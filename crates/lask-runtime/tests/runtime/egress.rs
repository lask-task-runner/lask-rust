//! What `egress` takes, and what a container placed by it is given (spec
//! 10.12).

use lask_eval::value::{MapKey, Record, Value};
use lask_runtime::container::egress::{PROXY_HOST, PROXY_PORT, Placement, entries};
use lask_syntax::code::ErrorCode;

use crate::fake::{options, strings, table};

/// The entries of some run options as written back, or the code of why
/// they are not taken.
fn read(options: Record) -> Result<Option<Vec<String>>, ErrorCode> {
    let entries = entries(&options).map_err(|f| f.code.unwrap())?;
    Ok(entries.map(|es| es.iter().map(|e| e.to_string()).collect()))
}

fn listed<const N: usize>(entries: [&str; N]) -> Result<Option<Vec<String>>, ErrorCode> {
    Ok(Some(entries.map(str::to_string).to_vec()))
}

const INVALID: Result<Option<Vec<String>>, ErrorCode> = Err(ErrorCode::RuntimeValue);

fn one() -> (&'static str, Value) {
    ("egress", strings(["a.example:443"]))
}

#[test]
fn there_is_none_when_it_is_not_given_or_null() {
    assert_eq!(read(Record::new()), Ok(None));
    assert_eq!(read(options([("egress", Value::Null)])), Ok(None));
}

#[test]
fn each_entry_is_a_host_and_a_port() {
    let both = ["registry.npmjs.org:443", "*.github.com:443"];
    assert_eq!(read(options([("egress", strings(both))])), listed(both));
}

#[test]
fn an_empty_list_reaches_nothing() {
    assert_eq!(read(options([("egress", strings([]))])), listed([]));
}

#[test]
fn null_entries_are_dropped() {
    let given = vec![Value::Null, "a.example:443".into()];
    assert_eq!(
        read(options([("egress", given.into())])),
        listed(["a.example:443"])
    );
}

#[test]
fn an_entry_without_a_port_is_refused() {
    let given = strings(["registry.npmjs.org"]);
    assert_eq!(read(options([("egress", given)])), INVALID);
}

#[test]
fn an_entry_that_is_no_string_is_refused() {
    let given = vec![Value::int(443)];
    assert_eq!(read(options([("egress", given.into())])), INVALID);
}

#[test]
fn what_is_no_array_is_refused() {
    assert_eq!(read(options([("egress", "a.example:443".into())])), INVALID);
}

#[test]
fn a_network_beside_it_is_refused() {
    assert_eq!(read(options([one(), ("network", "host".into())])), INVALID);
}

#[test]
fn published_ports_beside_it_are_refused() {
    let publish = ("publish", strings(["8080:80"]));
    assert_eq!(read(options([one(), publish])), INVALID);
}

#[test]
fn a_network_and_ports_that_are_null_are_as_if_not_given() {
    let null = ("network", Value::Null);
    let nulls = ("publish", vec![Value::Null].into());
    assert_eq!(
        read(options([one(), null, nulls])),
        listed(["a.example:443"])
    );
}

fn placed(mut given: Record) -> Record {
    given.extend(options([one()]));
    let placement = Placement {
        inside: "lask-in".into(),
        outside: "lask-out".into(),
        proxy: "lask-proxy".into(),
    };
    placement.options(&given)
}

/// A variable that a container is given.
fn variable(options: &Record, name: &str) -> Option<String> {
    let Some(Value::Map(env)) = options.get("env") else {
        return None;
    };
    let value = env.get(&MapKey::String(name.into()))?;
    Some(value.as_text()?.to_string())
}

const PROXY: Option<&str> = Some("http://lask-egress-proxy:3128");

#[test]
fn the_container_is_on_the_inside_network_in_place_of_egress() {
    let options = placed(Record::new());
    assert_eq!(options.get("network"), Some(&"lask-in".into()));
    assert!(!options.contains_key("egress"));
}

#[test]
fn the_proxy_is_named_in_both_spellings_of_its_variables() {
    let options = placed(Record::new());
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        assert_eq!(variable(&options, name).as_deref(), PROXY, "{name}");
    }
    for name in ["NO_PROXY", "no_proxy"] {
        let direct = variable(&options, name);
        assert_eq!(direct.as_deref(), Some("localhost,127.0.0.1,::1"));
    }
    let node = variable(&options, "NODE_USE_ENV_PROXY");
    assert_eq!(node.as_deref(), Some("1"));
}

#[test]
fn a_variable_that_the_program_sets_stays() {
    let own = table([("NO_PROXY", "internal".into()), ("FOO", "bar".into())]);
    let options = placed(options([("env", own)]));
    assert_eq!(variable(&options, "NO_PROXY").as_deref(), Some("internal"));
    assert_eq!(variable(&options, "FOO").as_deref(), Some("bar"));
    assert_eq!(variable(&options, "HTTPS_PROXY").as_deref(), PROXY);
}

#[test]
fn the_other_options_stay_as_they_are() {
    let options = placed(options([("workdir", "/src".into())]));
    assert_eq!(options.get("workdir"), Some(&"/src".into()));
}

#[test]
fn every_container_reaches_the_proxy_by_one_host_and_port() {
    assert_eq!((PROXY_HOST, PROXY_PORT), ("lask-egress-proxy", 3128));
}
