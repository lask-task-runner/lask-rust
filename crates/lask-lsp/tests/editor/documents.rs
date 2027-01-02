//! Formatting, diagnostics and quick fixes.

use lask_lsp::diagnostics::{Diagnostics, document_diagnostics, formatting_edits, quick_fixes};
use lask_lsp::document::Document;
use lask_lsp::protocol::{Range, Severity, TextEdit, WorkspaceEdit};
use lask_testing::files::TempDir;

use crate::{ask, range};

fn edits(text: &str) -> Vec<TextEdit> {
    formatting_edits(&Document::new("main.lask", text))
}

#[test]
fn replaces_the_whole_document_with_its_formatted_text() {
    let whole = TextEdit {
        range: range(0, 0, 1, 9),
        new_text: "a = 1\nb = \"é😀\"\n".into(),
    };
    assert_eq!(edits("a  =  1\nb = \"é😀\""), [whole]);
}

#[test]
fn changes_nothing_in_a_formatted_document_or_one_that_does_not_parse() {
    assert_eq!(edits("a = 1\n"), []);
    assert_eq!(edits("a = \n"), []);
}

fn diagnostics(path: &str, text: &str) -> Diagnostics {
    ask(path, text, document_diagnostics)
}

fn severities(text: &str) -> Vec<(Severity, String)> {
    let found = diagnostics("main.lask", text).document.into_iter();
    found
        .map(|d| (d.severity.unwrap(), d.code.unwrap()))
        .collect()
}

#[test]
fn shows_an_advisory_of_a_valid_document_as_a_warning() {
    let text = "f(): String = do {\n  async \"x\"\n  \"done\"\n}";
    let warning = (Severity::Warning, "W-ASYNC-UNUSED".to_string());
    assert_eq!(severities(text), [warning]);
}

#[test]
fn shows_an_error_as_an_error() {
    let error = (Severity::Error, "E-TYPE-MISMATCH".to_string());
    assert_eq!(severities("x: Number = \"s\""), [error]);
}

#[test]
fn shows_nothing_for_a_clean_document() {
    assert_eq!(severities("a = 1"), []);
}

/// A wide character is one UTF-16 unit, a character outside the Basic
/// Multilingual Plane two, and a tab one.
#[test]
fn places_an_error_after_a_wide_character_a_tab_or_an_emoji_in_utf_16_units() {
    let ranges = |text| -> Vec<Range> {
        let found = diagnostics("main.lask", text).document;
        found.iter().map(|d| d.range).collect()
    };
    assert_eq!(ranges("x = \"字字\" + zz\n"), [range(0, 11, 0, 13)]);
    assert_eq!(ranges("x = \"\t\" + zz\n"), [range(0, 10, 0, 12)]);
    assert_eq!(ranges("x = \"😀\" + zz\n"), [range(0, 11, 0, 13)]);
}

fn lines(found: &Diagnostics) -> Vec<u32> {
    found.document.iter().map(|d| d.range.start.line).collect()
}

#[test]
fn shows_every_independent_error() {
    let text = "a(): Number = \"s\"\nb = nope\nc(): String = 1\n";
    assert_eq!(lines(&diagnostics("main.lask", text)), [0, 1, 2]);
}

#[test]
fn shows_an_error_in_an_imported_module_at_the_start_of_the_document() {
    let dir = TempDir::new();
    let lib = "export a(): Number = 1\n\n\nexport b(): Number = \"s\"\n";
    dir.write("lib.lask", lib);
    let text = "import { a } from \"./lib.lask\"\nx: String = a()\n";
    assert_eq!(lines(&diagnostics(&dir.join("main.lask"), text)), [0, 1]);
}

fn fixes(text: &str) -> Vec<(String, WorkspaceEdit)> {
    let found = diagnostics("main.lask", text).document;
    let document = Document::new("main.lask", text);
    let fixes = quick_fixes("file:///main.lask", &document, &found);
    fixes.into_iter().map(|f| (f.title, f.edit)).collect()
}

#[test]
fn replaces_a_misspelt_name_with_each_suggestion() {
    let fix = |name: &str| {
        let edit = TextEdit {
            range: range(2, 9, 2, 13),
            new_text: name.into(),
        };
        let edit = WorkspaceEdit(vec![("file:///main.lask".into(), vec![edit])]);
        (format!("Change to '{name}'"), edit)
    };
    assert_eq!(
        fixes("hello = 1\nhelp = 2\nmain() = helo\n"),
        [fix("hello"), fix("help")]
    );
}

#[test]
fn offers_none_where_the_range_holds_more_than_the_name() {
    let text = "hello(--dry_run: Bool = false) = 1\nmain() = hello(dry_rnu = true)\n";
    assert_eq!(fixes(text), []);
}
