//! Tests of the front end as a whole.

#[path = "../../../lask-eval/tests/common/mod.rs"]
mod common;

mod confirm;
mod editor;
mod errors;
mod guard;
mod refinement;
mod soundness;

use lask_check::loader::InMemory;
use lask_compile::{Compiled, compile};
use lask_syntax::diagnostic::Diagnostic;

/// Compiles a program of one module.
fn compiled(source: &str) -> Result<Compiled, Vec<Diagnostic>> {
    compile(&InMemory::new([("main.lask", source)]), "main.lask")
}

fn errors_of(source: &str) -> Vec<Diagnostic> {
    compiled(source).err().unwrap_or_default()
}
