//! Z3 asked about a script of SMT-LIB 2 (spec 4.7). A script is read by a
//! fresh context, so that one query never sees another, and a resource
//! limit rather than a clock bounds the work, so that the same script is
//! answered the same way on every machine.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

use lask_z3::Context;

use super::smt::values;

/// What Z3 answers of the assertions of a script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// They cannot all hold.
    Unsat,
    /// They can, at these values of the terms asked for.
    Sat(Vec<(String, String)>),
    /// It could not tell within the resource limit, and why.
    Unknown(String),
}

/// The resource limit of one script: Z3's own count of the work it does,
/// which, unlike time, does not depend on the machine.
pub const RESOURCE_LIMIT: u32 = 2_000_000;

/// Whether the assertions of a script can all hold, and, when they can,
/// the values of the terms given. With `LASK_PROVER_TRACE` naming a
/// directory, each script is also written there with its answer.
pub fn solve(script: &str, terms: &[&str]) -> Answer {
    solve_within(RESOURCE_LIMIT, script, terms)
}

/// [`solve`] within another resource limit.
pub fn solve_within(limit: u32, script: &str, terms: &[&str]) -> Answer {
    // One query at a time: what Z3 keeps between contexts is not relied
    // on to be safe to share.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let whole = format!("(set-option :rlimit {limit})\n{script}\n(check-sat)\n");
    let answer = {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        ask(&whole, terms)
    };
    if let Some(dir) = env::var_os("LASK_PROVER_TRACE").filter(|d| !d.is_empty()) {
        trace(Path::new(&dir), &whole, &answer);
    }
    answer
}

fn ask(script: &str, terms: &[&str]) -> Answer {
    let mut z3 = Context::new();
    let out = z3.eval(script);
    if z3.failed() {
        return Answer::Unknown(format!("Z3 failed: {out}"));
    }
    match out.trim() {
        "unsat" => Answer::Unsat,
        "sat" if terms.is_empty() => Answer::Sat(vec![]),
        "sat" => {
            let given = values(&z3.eval(&format!("(get-value ({}))", terms.join(" "))));
            let terms = terms.iter().map(|t| t.to_string());
            Answer::Sat(terms.zip(given).collect())
        }
        "unknown" => {
            let why = z3.eval("(get-info :reason-unknown)");
            Answer::Unknown(why.trim().into())
        }
        other => Answer::Unknown(other.into()),
    }
}

/// Tracing is for whoever works on the prover, so a script that cannot be
/// written is only left out.
fn trace(dir: &Path, script: &str, answer: &Answer) {
    static TRACED: AtomicUsize = AtomicUsize::new(0);
    let n = TRACED.fetch_add(1, Ordering::Relaxed);
    let file = dir.join(format!("query-{n}.smt2"));
    let _ = fs::write(file, format!("{script}; {answer:?}\n"));
}
