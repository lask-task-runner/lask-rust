//! What an editor is shown, asked of each feature with nothing compiled
//! before, as the first request for a document is.

mod completion;
mod corpora;
mod documents;
mod hover;
mod navigation;
mod server;
mod tokens;

use lask_compile::editor::EditorCache;
use lask_lsp::document::Document;
use lask_lsp::protocol::{CompletionItem, Hover, Position, Range};

fn at(line: u32, character: u32) -> Position {
    Position { line, character }
}

fn range(l1: u32, c1: u32, l2: u32, c2: u32) -> Range {
    Range {
        start: at(l1, c1),
        end: at(l2, c2),
    }
}

/// Asks something of a document.
fn ask<T>(path: &str, text: &str, of: impl FnOnce(&mut EditorCache, &Document) -> T) -> T {
    of(&mut EditorCache::default(), &Document::new(path, text))
}

fn hover_at(path: &str, text: &str, line: u32, character: u32) -> Option<Hover> {
    ask(path, text, |c, d| {
        lask_lsp::hover::hover(c, d, at(line, character))
    })
}

/// What a hover says, or nothing.
fn hover_text(text: &str, line: u32, character: u32) -> String {
    let found = hover_at("test.lask", text, line, character);
    found.map_or(String::new(), |h| h.contents)
}

fn completion_at(path: &str, text: &str, line: u32, character: u32) -> Vec<CompletionItem> {
    ask(path, text, |c, d| {
        lask_lsp::completion::completion(c, d, at(line, character))
    })
}

fn labels(path: &str, text: &str, line: u32, character: u32) -> Vec<String> {
    let items = completion_at(path, text, line, character).into_iter();
    items.map(|i| i.label.to_string()).collect()
}

/// The labels in the document `test.lask`.
fn offered(text: &str, line: u32, character: u32) -> Vec<String> {
    labels("test.lask", text, line, character)
}

/// The position at the end of a text.
fn end_of(text: &str) -> (u32, u32) {
    let last = text.rsplit('\n').next().unwrap_or("");
    let line = text.matches('\n').count();
    (line as u32, last.encode_utf16().count() as u32)
}

#[track_caller]
fn assert_has(labels: &[String], wanted: &[&str]) {
    for w in wanted {
        assert!(labels.iter().any(|l| l == w), "no {w} in {labels:?}");
    }
}

#[track_caller]
fn assert_lacks(labels: &[String], unwanted: &[&str]) {
    for w in unwanted {
        assert!(labels.iter().all(|l| l != w), "{w} in {labels:?}");
    }
}

/// The same labels, in any order.
#[track_caller]
fn assert_only(labels: &[String], wanted: &[&str]) {
    let mut labels: Vec<&str> = labels.iter().map(|l| &**l).collect();
    let mut wanted = wanted.to_vec();
    labels.sort_unstable();
    wanted.sort_unstable();
    assert_eq!(labels, wanted);
}
