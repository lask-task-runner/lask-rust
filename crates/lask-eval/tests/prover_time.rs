//! How long the prover takes. Z3 is asked one question at a time, so this
//! is alone in its target: beside the other tests of the prover, it would
//! measure how long it waits for theirs.

use std::time::{Duration, Instant};

use lask_check::prove::prove_decl;

use crate::common::compiled;

mod common;

/// With the exact range of a `Number`, Z3 took over thirty seconds on
/// this within its resource limit.
#[test]
fn decides_a_floor_of_a_product_within_seconds() {
    let src = "type T = Number where floor(it) == it\nf(n: Number): T = floor(n * n)\n";
    let start = Instant::now();
    let program = compiled(src);
    let f = &program.decls[&("main.lask".into(), "f".into())];
    prove_decl(&program, f);
    assert!(start.elapsed() < Duration::from_secs(10));
}
