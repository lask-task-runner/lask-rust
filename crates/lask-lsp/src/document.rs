//! A document as the editor holds it, and its positions.
//!
//! The protocol counts the character of a position in UTF-16 code units,
//! from 0, and Lask counts a column in characters, from 1 (spec 14). They
//! differ at a character outside the Basic Multilingual Plane, which is
//! two units. Only this module knows the difference.

use lask_check::paths::collapse;
use lask_syntax::scope::Place;
use lask_syntax::span::{Pos, Span};

use crate::protocol::{Position, Range};

pub struct Document<'a> {
    /// As the loader names the module.
    pub path: String,
    pub text: &'a str,
    pub lines: Lines<'a>,
}

impl<'a> Document<'a> {
    pub fn new(path: &str, text: &'a str) -> Document<'a> {
        Document {
            path: collapse(path),
            text,
            lines: Lines::of(text),
        }
    }

    pub fn place(&self, pos: Pos) -> Place<'_> {
        Place {
            file: &self.path,
            pos,
        }
    }

    pub fn is_of(&self, span: &Span) -> bool {
        span.file().is_some_and(|f| **f == *self.path)
    }

    /// The text with one line changed.
    pub fn with_line(&self, line: u32, change: impl FnOnce(&str) -> String) -> String {
        let mut lines: Vec<&str> = self.lines.0.clone();
        let changed = change(self.lines.get(line));
        if let Some(at) = lines.get_mut(line as usize - 1) {
            *at = &changed;
        }
        lines.join("\n")
    }

    /// The text before a position.
    pub fn before(&self, pos: Pos) -> String {
        let whole = self.lines.0.iter().take(pos.line as usize - 1);
        let mut out: String = whole.flat_map(|l| [*l, "\n"]).collect();
        out.push_str(chars(self.lines.get(pos.line), 0, pos.column as usize - 1));
        out
    }
}

/// The lines of a text, by which positions are read.
pub struct Lines<'a>(Vec<&'a str>);

impl<'a> Lines<'a> {
    pub fn of(text: &'a str) -> Lines<'a> {
        Lines(text.split('\n').collect())
    }

    /// A line counted from 1. One past the end is empty.
    pub fn get(&self, line: u32) -> &'a str {
        self.0.get(line as usize - 1).copied().unwrap_or("")
    }

    pub fn char_at(&self, pos: Pos) -> Option<char> {
        self.get(pos.line).chars().nth(pos.column as usize - 1)
    }

    /// The position just past the last character.
    pub fn end(&self) -> Pos {
        let last = self.0.last().map_or(0, |l| l.chars().count());
        Pos::new(self.0.len() as u32, last as u32 + 1)
    }

    /// A position of the protocol. One inside a character of two units is
    /// the position of the character, and one past the end of its line
    /// keeps its distance from the end.
    pub fn pos(&self, p: Position) -> Pos {
        let line = p.line.saturating_add(1);
        let mut left = p.character;
        let mut column = 1;
        for c in self.get(line).chars() {
            let units = c.len_utf16() as u32;
            if left < units {
                return Pos::new(line, column);
            }
            left -= units;
            column += 1;
        }
        Pos::new(line, left.saturating_add(column))
    }

    pub fn position(&self, pos: Pos) -> Position {
        let mut left = pos.column - 1;
        let mut character = 0;
        for c in self.get(pos.line).chars() {
            if left == 0 {
                break;
            }
            left -= 1;
            character += c.len_utf16() as u32;
        }
        Position {
            line: pos.line - 1,
            character: character + left,
        }
    }

    /// The range of a span, and the start of the document for none.
    pub fn range(&self, span: &Span) -> Range {
        match &span.0 {
            Some(r) => Range {
                start: self.position(r.start),
                end: self.position(r.end),
            },
            None => Range::default(),
        }
    }
}

/// The characters of a line from one index to another.
pub fn chars(line: &str, from: usize, to: usize) -> &str {
    let at = |n: usize| line.char_indices().nth(n).map_or(line.len(), |(i, _)| i);
    let start = at(from);
    &line[start..at(to).max(start)]
}

pub fn utf16_len(text: &str) -> u32 {
    text.chars().map(|c| c.len_utf16() as u32).sum()
}
