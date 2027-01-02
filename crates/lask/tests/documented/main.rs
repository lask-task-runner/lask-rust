//! What files say that lask does, held against the built lask: the error
//! codes and the programs of the specification, the example projects and
//! the commands in their comments, and the whole outputs in
//! `tests/fixtures/golden`.

mod codes;
mod examples;
mod golden;
#[allow(dead_code)]
#[path = "../cli/harness.rs"]
mod harness;
mod specification;

use std::process::ExitCode;

use lask_testing::table::Table;

fn main() -> ExitCode {
    let mut table = Table::new();
    codes::add(&mut table);
    specification::add(&mut table);
    examples::add(&mut table);
    golden::add(&mut table);
    table.run()
}
