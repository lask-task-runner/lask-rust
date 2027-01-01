//! Tests made from data: one for each file or row, named after it.

use std::process::ExitCode;

use libtest_mimic::{Arguments, Trial, run};

/// The tests of a test target that has `harness = false`.
#[derive(Default)]
pub struct Table {
    trials: Vec<Trial>,
}

impl Table {
    pub fn new() -> Table {
        Table::default()
    }

    /// Adds a test. It fails by panicking, as any test does.
    pub fn test(&mut self, name: impl Into<String>, body: impl FnOnce() + Send + 'static) {
        let body = move || {
            body();
            Ok(())
        };
        self.trials.push(Trial::test(name, body));
    }

    /// Runs the tests as the command line says.
    pub fn run(self) -> ExitCode {
        run(&Arguments::from_args(), self.trials).exit_code()
    }
}
