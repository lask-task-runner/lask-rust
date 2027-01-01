//! Source positions.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

/// A place in a source file: line and column counted from 1, a column
/// being one Unicode scalar value (spec 14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub line: u32,
    pub column: u32,
}

impl Pos {
    pub fn new(line: u32, column: u32) -> Pos {
        Pos { line, column }
    }
}

/// A range of a source file, its end exclusive.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Range {
    pub file: Arc<str>,
    pub start: Pos,
    pub end: Pos,
}

/// Where something was written, or nowhere, for what no source wrote.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Span(pub Option<Range>);

impl Span {
    pub const NONE: Span = Span(None);

    /// ```
    /// use lask_syntax::span::Span;
    /// assert_eq!(Span::new("example.lask", 1, 2, 3, 4).to_string(), "example.lask:1:2-3:4");
    /// assert_eq!(Span::new("example.lask", 1, 2, 1, 2).to_string(), "example.lask:1:2");
    /// ```
    pub fn new(file: impl Into<Arc<str>>, l1: u32, c1: u32, l2: u32, c2: u32) -> Span {
        Span(Some(Range {
            file: file.into(),
            start: Pos::new(l1, c1),
            end: Pos::new(l2, c2),
        }))
    }

    pub fn between(file: &Arc<str>, start: Pos, end: Pos) -> Span {
        Span(Some(Range {
            file: file.clone(),
            start,
            end,
        }))
    }

    /// The span from the start of one to the end of the other,
    /// whichever comes first.
    pub fn to(&self, other: &Span) -> Span {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Span(Some(Range {
                file: a.file.clone(),
                start: a.start.min(b.start),
                end: a.end.max(b.end),
            })),
            (Some(_), None) => self.clone(),
            _ => other.clone(),
        }
    }

    pub fn start(&self) -> Option<Pos> {
        self.0.as_ref().map(|r| r.start)
    }

    pub fn end(&self) -> Option<Pos> {
        self.0.as_ref().map(|r| r.end)
    }

    pub fn file(&self) -> Option<&Arc<str>> {
        self.0.as_ref().map(|r| &r.file)
    }

    /// Whether another span lies within this one, in the same file.
    pub fn contains(&self, other: &Span) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => a.file == b.file && a.start <= b.start && b.end <= a.end,
            _ => false,
        }
    }

    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// The source text a span covers.
    ///
    /// ```
    /// use lask_syntax::span::Span;
    /// let src = "let x = 1\nlet y = 2";
    /// assert_eq!(Span::new("m.lask", 2, 9, 2, 10).text(src), "2");
    /// assert_eq!(Span::new("m.lask", 1, 9, 2, 4).text(src), "1\nlet");
    /// ```
    pub fn text(&self, src: &str) -> String {
        let Some(r) = &self.0 else {
            return String::new();
        };
        let lines: Vec<&str> = src.split('\n').collect();
        let line = |l: u32| lines.get(l as usize - 1).copied().unwrap_or("");
        let from = |s: &str, c: u32| s.chars().skip(c as usize - 1).collect::<String>();
        if r.start.line == r.end.line {
            let width = r.end.column.saturating_sub(r.start.column) as usize;
            return line(r.start.line)
                .chars()
                .skip(r.start.column as usize - 1)
                .take(width)
                .collect();
        }
        let mut out = from(line(r.start.line), r.start.column);
        for l in r.start.line + 1..r.end.line {
            out.push('\n');
            out.push_str(line(l));
        }
        out.push('\n');
        out.extend(line(r.end.line).chars().take(r.end.column as usize - 1));
        out
    }
}

impl PartialOrd for Span {
    fn partial_cmp(&self, other: &Span) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// By file, then position; what has no place comes last.
impl Ord for Span {
    fn cmp(&self, other: &Span) -> Ordering {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => (&a.file, a.start, a.end).cmp(&(&b.file, b.start, b.end)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(r) = &self.0 else {
            return f.write_str("(no location)");
        };
        write!(f, "{}:{}:{}", r.file, r.start.line, r.start.column)?;
        if r.start != r.end {
            write!(f, "-{}:{}", r.end.line, r.end.column)?;
        }
        Ok(())
    }
}

impl fmt::Debug for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{self}>")
    }
}

/// A value with where it was written.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Spanned<T> {
    pub span: Span,
    pub value: T,
}

impl<T> Spanned<T> {
    pub fn new(span: Span, value: T) -> Spanned<T> {
        Spanned { span, value }
    }
}
