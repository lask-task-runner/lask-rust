//! What `lask sync` reports while it runs (spec 11.7, "Progress and
//! the summary"): JSON Lines events under `--log-format json`,
//! timestamped lines when stderr is not a terminal, and a line redrawn
//! in place on one.

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

use lask_syntax::json::Json;

/// The events that end an item.
fn ends(r: &Ran) -> Vec<Json> {
    let events = r.err.lines().filter_map(|line| Json::parse(line).ok());
    events
        .filter(|event| text(event, "event") == "done")
        .collect()
}

fn ok(event: &Json) -> bool {
    event.get("ok") == Some(&Json::Bool(true))
}

const PROJECT: &[(&str, &str)] = &[("main.lask", "f(): String = $[#alpine:3.22.2] true\n")];

#[test]
fn writes_json_lines_events_sections_and_each_items_start_and_end() {
    let engine = FakeEngine::new("docker");
    let r = project(PROJECT).on(&engine).lask("sync --log-format json");
    assert_eq!(r.code, 0);
    let events = json_lines(&r.err);
    for kind in ["section", "start", "done"] {
        assert!(events.iter().any(|e| text(e, "event") == kind), "{kind}");
    }
    assert!(events.iter().all(|e| e.get("timestamp").is_some()));
    assert!(ends(&r).iter().all(ok));
}

#[test]
fn writes_nothing_but_events_to_stderr_under_log_format_json() {
    let engine = FakeEngine::new("docker");
    let r = project(PROJECT).on(&engine).lask("sync --log-format json");
    for line in json_lines(&r.err) {
        assert!(line.get("event").is_some(), "{line}");
    }
}

#[test]
fn writes_timestamped_lines_when_stderr_is_not_a_terminal() {
    let engine = FakeEngine::new("docker");
    let r = project(PROJECT).on(&engine).lask("sync");
    assert_eq!(r.code, 0);
    assert_contains!(r.err, "Images (1)");
    let items = picked(&lines(&r.err), |line| line.contains("alpine:3.22.2"));
    assert!(!items.is_empty());
    // Each starts with its time.
    assert!(items.iter().all(|line| line.starts_with("20")), "{items:?}");
    assert_lacks!(r.err, "\x1b[2K");
}

#[test]
fn redraws_the_item_in_progress_in_place_on_a_terminal() {
    let engine = FakeEngine::new("docker");
    let r = project(PROJECT).on(&engine).lask_in_terminal("sync", "");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "\x1b[2K");
    assert_contains!(r.out, "alpine:3.22.2");
}

#[test]
fn reports_a_failed_item_with_its_error_code() {
    let engine = FakeEngine::new("docker");
    let source = "f(): String = $[#nosuchimage-lask-test:1] true\n";
    let dir = project(&[("main.lask", source)]).on(&engine);
    let r = dir.lask("sync --log-format json");
    assert_eq!(r.code, 3);
    assert!(!ends(&r).iter().all(ok), "{}", r.err);
}
