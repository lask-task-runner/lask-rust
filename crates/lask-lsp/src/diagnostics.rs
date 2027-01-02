//! What is wrong with a document, its quick fixes, and its formatting.

use lask_check::deps::file::PROJECT_FILE;
use lask_compile::editor::EditorCache;
use lask_syntax::diagnostic::Diagnostic as Found;
use lask_syntax::printer::format_source;
use lask_syntax::span::Span;

use crate::document::{Document, Lines, chars};
use crate::protocol::{CodeAction, Diagnostic, Range, Severity, TextEdit, WorkspaceEdit};

const SOURCE: &str = "lask";

/// What the editor shows for a document.
#[derive(Debug, Default)]
pub struct Diagnostics {
    /// Its errors or, when it has none, the advisories on it as warnings
    /// (spec 14.2).
    pub document: Vec<Diagnostic>,
    /// What is wrong in the project file, such as a confirmation that no
    /// longer refers to the program: shown where it is written.
    pub project: Vec<Diagnostic>,
}

pub fn document_diagnostics(cache: &mut EditorCache, doc: &Document) -> Diagnostics {
    let errors = match cache.compile(&doc.path, doc.text) {
        Ok(compiled) => {
            let advisories = compiled.core.advisories.iter();
            let here = advisories.filter(|a| doc.is_of(&a.span));
            let warnings = here.map(|a| Diagnostic {
                range: doc.lines.range(&a.span),
                severity: Some(Severity::Warning),
                code: Some(a.code.to_string()),
                source: Some(SOURCE.into()),
                message: a.message.clone(),
                suggestions: vec![],
            });
            return Diagnostics {
                document: warnings.collect(),
                project: vec![],
            };
        }
        Err(errors) => errors,
    };
    let in_project = |e: &Found| {
        let file = e.span.file();
        file.is_some_and(|f| f.rsplit('/').next() == Some(PROJECT_FILE))
    };
    let (project, document): (Vec<Found>, _) = errors.into_iter().partition(in_project);
    Diagnostics {
        document: document
            .iter()
            .map(|e| {
                // One in a module that this one imports is shown at the
                // start, where it is not taken for one in this text. Its
                // message names the file and the position.
                let here = doc.is_of(&e.span);
                let span = if here { &e.span } else { &Span::NONE };
                error(e, doc.lines.range(span))
            })
            .collect(),
        // Their columns are left in characters, without the text of the
        // project file to count units in.
        project: project
            .iter()
            .map(|e| error(e, Lines::of("").range(&e.span)))
            .collect(),
    }
}

fn error(e: &Found, range: Range) -> Diagnostic {
    Diagnostic {
        range,
        severity: Some(Severity::Error),
        code: Some(e.code.to_string()),
        source: Some(SOURCE.into()),
        message: e.to_string(),
        suggestions: e.suggestions.clone(),
    }
}

/// A fix for each name that a diagnostic says may have been meant (spec
/// 14.3), which replaces the misspelt one. Only where the range holds the
/// name alone, so that the edit takes nothing else with it: that of a
/// keyword argument, for one, covers its value too.
pub fn quick_fixes(uri: &str, doc: &Document, diagnostics: &[Diagnostic]) -> Vec<CodeAction> {
    let ours = diagnostics.iter();
    let ours = ours.filter(|d| d.source.as_deref() == Some(SOURCE));
    let ours = ours.filter(|d| {
        let (from, to) = (doc.lines.pos(d.range.start), doc.lines.pos(d.range.end));
        let text = chars(
            doc.lines.get(from.line),
            from.column as usize - 1,
            to.column as usize - 1,
        );
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        from.line == to.line && !text.is_empty() && text.chars().all(is_name)
    });
    let fixes = ours.flat_map(|d| {
        let suggestions = d.suggestions.iter().enumerate();
        suggestions.map(move |(i, name)| {
            let edit = TextEdit {
                range: d.range,
                new_text: name.clone(),
            };
            CodeAction {
                title: format!("Change to '{name}'"),
                diagnostic: d.clone(),
                is_preferred: i == 0,
                edit: WorkspaceEdit(vec![(uri.into(), vec![edit])]),
            }
        })
    });
    fixes.collect()
}

/// The edit that formats a document (spec 11.11), which replaces its whole
/// text. None for one that is formatted, nor for one that does not parse,
/// whose errors the editor shows anyway.
pub fn formatting_edits(doc: &Document) -> Vec<TextEdit> {
    let whole = || Range {
        start: Default::default(),
        end: doc.lines.position(doc.lines.end()),
    };
    match format_source(&doc.path, doc.text) {
        Ok(text) if text != doc.text => vec![TextEdit {
            range: whole(),
            new_text: text,
        }],
        _ => vec![],
    }
}
