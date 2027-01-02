//! Inlay hints: the environment that dispatch found for a command, in the
//! notation its author would have written, `$[#node:20] npm ci`.
//!
//! Only a command without an environment of its own has one. It is written
//! nowhere on such a line, so that without the hint neither a reader nor a
//! diff shows where the command runs. The command word that selected it is
//! not repeated, being marked as a reference (`tokens`).

use lask_compile::editor::EditorCache;
use lask_syntax::span::Pos;

use crate::document::Document;
use crate::protocol::{InlayHint, Range};

/// The hints of the lines of a range.
pub fn inlay_hints(cache: &mut EditorCache, doc: &Document, range: Range) -> Vec<InlayHint> {
    let Some(core) = cache.compile_partial(&doc.path, doc.text).core else {
        return vec![];
    };
    let lines = range.start.line..=range.end.line;
    let uses = core.command_uses.iter().filter(|u| doc.is_of(&u.span));
    let hints = uses.filter_map(|u| {
        let start = u.span.start()?;
        let env = u.env.as_ref()?;
        // It stands after the `$` and its stream selector (spec 6.6).
        let second = Pos::new(start.line, start.column + 1);
        let has_stream = matches!(doc.lines.char_at(second), Some('1' | '2' | '*'));
        let at = Pos::new(start.line, second.column + u32::from(has_stream));
        Some(InlayHint {
            position: doc.lines.position(at),
            label: format!("[{env}]"),
        })
    });
    hints.filter(|h| lines.contains(&h.position.line)).collect()
}
