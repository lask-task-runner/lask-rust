//! Which constraints cover a use as it runs (spec 10.11).

use std::sync::{Arc, Mutex};

use lask_check::loader::InMemory;
use lask_compile::compile_unconstrained;
use lask_eval::eval::Run;

use crate::common::{Mock, evaluate_in, prints};

/// The terms of the constraints that cover each command that a function
/// runs, in order.
fn covers(source: &str, name: &str) -> Vec<Vec<String>> {
    // That the constraints are broken is what the static check says.
    let sources = InMemory::new([("main.lask", source)]);
    let compiled = compile_unconstrained(&sources, "main.lask");
    let compiled = compiled.unwrap_or_else(|e| panic!("{e:?}"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let host = Mock::new({
        let seen = seen.clone();
        move |cx, _| {
            let terms = cx.guard.bounds().iter().map(|b| b.term.clone());
            let mut terms: Vec<String> = terms.collect();
            terms.sort();
            seen.lock().unwrap().push(terms);
            prints("")
        }
    });
    let bounds = compiled.constraints.bounds_table(&compiled.core);
    let run = Run::new(Arc::new(compiled.core), host).with_bounds(bounds);
    evaluate_in(Arc::new(run), name).unwrap_or_else(|e| panic!("{e:?}"));

    seen.lock().unwrap().clone()
}

#[test]
fn those_of_each_call_in_progress() {
    let source =
        "f(): String within { outbound: false } = g()\ng(): String = $[#alpine:3.20] true\n";
    assert_eq!(covers(source, "f"), [["within { outbound: false }"]]);
}

#[test]
fn none_for_a_call_that_no_constraint_covers() {
    let source =
        "f(): String within { outbound: false } = \"x\"\ng(): String = $[#alpine:3.20] true\n";
    assert_eq!(covers(source, "g"), [[""; 0]]);
}

#[test]
fn the_modules_too() {
    let source = "within { volumes: false }\nf(): String within { outbound: false } = $[#alpine:3.20] true\n";
    let expected = [["within { outbound: false }", "within { volumes: false }"]];
    assert_eq!(covers(source, "f"), expected);
}

#[test]
fn those_of_the_declaration_that_wrote_a_lambda_wherever_it_runs() {
    let source = "make(): Function<String> within { outbound: false } = \\() -> $[#alpine:3.20] true\nf(): String = make()()\n";
    assert_eq!(covers(source, "f"), [["within { outbound: false }"]]);
}

/// `r` is evaluated once, under `f`. What it holds is called by `g` later,
/// and no constraint covers `g` or `r`.
#[test]
fn not_those_of_the_declaration_that_first_read_a_top_level_value() {
    let source = "r = { go: \\() -> $[#alpine:3.20]{ true } }\nf(): String within { outbound: false } = r.go()\ng(): String = r.go()\nboth(): String = do {\n  f()\n  g()\n}\n";
    let expected = [vec!["within { outbound: false }"], vec![]];
    assert_eq!(covers(source, "both"), expected);
}

#[test]
fn those_of_a_computation_started_with_async() {
    let source = "f(): String within { outbound: false } = await (async $[#alpine:3.20]{ true })\n";
    assert_eq!(covers(source, "f"), [["within { outbound: false }"]]);
}
