//! Programs whose diagnostics are written in the program itself.
//!
//! A line that ends in `// expect: E-A, W-B` has each of those codes
//! reported on it, and nothing is reported that no line expects. A line
//! says which codes it has and not how many times. A program that expects
//! nothing checks without a diagnostic.
//!
//! A case is a `.lask` file, the entry module of a program of its own, or
//! a directory with a `main.lask` that may import the files beside it.
//! What is expected is read from every file of a case. A rule of the
//! checker is pinned by adding a file.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use lask_check::loader::Files;
use lask_compile::compile;
use lask_syntax::span::Span;
use lask_testing::files::{lask_files, read, root};
use lask_testing::table::Table;

const CORPUS: &str = "tests/fixtures/corpus";

/// A diagnostic as the corpus states it: file, line and code.
type Finding = (String, u32, String);

/// The cases, each by its path, with its files. The first is the entry.
fn cases() -> Vec<(String, Vec<String>)> {
    let mut cases: Vec<(String, Vec<String>)> = Vec::new();
    let files = lask_files(CORPUS);
    for file in &files {
        let (dir, _) = file.rsplit_once('/').unwrap();
        let main = format!("{dir}/main.lask");
        let (name, entry) = if files.contains(&main) {
            (dir, main)
        } else {
            (&file[..], file.clone())
        };
        let name = name[CORPUS.len() + 1..].to_string();
        match cases.iter_mut().find(|(n, _)| *n == name) {
            Some((_, files)) if *file != entry => files.push(file.clone()),
            Some(_) => {}
            None if *file == entry => cases.push((name, vec![entry])),
            None => cases.push((name, vec![entry, file.clone()])),
        }
    }
    cases
}

fn expected(file: &str) -> Vec<Finding> {
    let source = read(file);
    let mut out = Vec::new();
    for (line, n) in source.lines().zip(1..) {
        if let Some((_, codes)) = line.split_once("// expect:") {
            let codes = codes.split(',').map(str::trim).filter(|c| !c.is_empty());
            out.extend(codes.map(|code| (file.to_string(), n, code.to_string())));
        }
    }
    out
}

/// What is reported for a case: its errors, or when it has none, its
/// advisories.
fn found(entry: &str) -> Vec<Finding> {
    let root = root();
    // An absolute path, so that the project and lock files that are looked
    // for beside it are those of the case.
    let path = root.join(entry);
    let finding = |span: &Span, code: String| {
        let (file, line) = match (span.file(), span.start()) {
            (Some(file), Some(at)) => (Path::new(&**file), at.line),
            _ => (Path::new("?"), 0),
        };
        let file = file.strip_prefix(&root).unwrap_or(file);
        (file.display().to_string(), line, code)
    };
    match compile(&Files, path.to_str().unwrap()) {
        Err(errors) => (errors.iter())
            .map(|d| finding(&d.span, d.code.to_string()))
            .collect(),
        Ok(compiled) => (compiled.core.advisories.iter())
            .map(|a| finding(&a.span, a.code.to_string()))
            .collect(),
    }
}

/// One finding on each line, so that a failure reads as what is missing
/// and what is extra.
fn listed(findings: Vec<Finding>) -> String {
    let findings: BTreeSet<Finding> = findings.into_iter().collect();
    let lines = findings
        .iter()
        .map(|(file, line, code)| format!("{file}:{line}: {code}\n"));
    lines.collect()
}

fn main() -> ExitCode {
    let mut table = Table::new();
    let cases = cases();
    let any = !cases.is_empty();
    table.test("finds the cases", move || assert!(any));
    for (name, files) in cases {
        table.test(name, move || {
            let expected = files.iter().flat_map(|f| expected(f)).collect();
            let (found, expected) = (listed(found(&files[0])), listed(expected));
            assert!(
                found == expected,
                "\nexpected:\n{expected}\nfound:\n{found}"
            );
        });
    }
    table.run()
}
