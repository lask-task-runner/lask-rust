//! Every module of the fixtures, the examples and the specification is
//! formatted to a fixed point (spec 11.11).

use std::process::ExitCode;

use lask_syntax::printer::{FormatError, format_source};
use lask_testing::files::{lask_files, read, spec_blocks};
use lask_testing::table::Table;

/// Formatted twice, the same text.
fn fixed_point(file: &str, src: &str) {
    let once = format_source(file, src).unwrap();
    assert_eq!(format_source(file, &once).unwrap(), once);
}

/// The same of a source that may be a syntax error, which the formatter
/// leaves alone.
fn fixed_point_or_error(file: &str, src: &str) {
    if !matches!(format_source(file, src), Err(FormatError::Syntax(_))) {
        fixed_point(file, src);
    }
}

fn main() -> ExitCode {
    let mut table = Table::new();

    let examples = lask_files("example");
    let found = !examples.is_empty();
    table.test("finds the examples", move || {
        assert!(found, "run: git submodule update --init");
    });
    let project = "tests/fixtures/project/main.lask".to_string();
    for file in examples.into_iter().chain([project]) {
        table.test(format!("formats {file} to a fixed point"), move || {
            fixed_point(&file, &read(&file));
        });
    }

    let mut fixtures = lask_files("tests/fixtures/corpus");
    fixtures.extend(lask_files("tests/fixtures/golden"));
    let found = !fixtures.is_empty();
    table.test("finds the corpus and the golden cases", move || {
        assert!(found);
    });
    for file in fixtures {
        table.test(format!("formats {file} to a fixed point"), move || {
            fixed_point_or_error(&file, &read(&file));
        });
    }

    let mut blocks = spec_blocks();
    blocks.retain(|b| !b.fragment);
    let found = !blocks.is_empty();
    table.test("finds the lask blocks of doc/spec.md", move || {
        assert!(found);
    });
    for b in blocks {
        let name = format!(
            "formats the block at doc/spec.md:{} to a fixed point",
            b.line
        );
        table.test(name, move || fixed_point_or_error("spec.lask", &b.source));
    }
    table.run()
}
