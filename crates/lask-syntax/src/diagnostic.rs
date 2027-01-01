//! Diagnostics (spec 14.3): a code, a stage, a message and, where there
//! is one, the place in the source.

use std::fmt;

use crate::code::{AdvisoryCode, ErrorCode, Stage};
use crate::span::Span;
use crate::suggest::suggest_any;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: ErrorCode,
    pub stage: Stage,
    pub span: Span,
    pub message: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
    pub notes: Vec<String>,
    /// Corrections for a name that did not resolve, closest first.
    pub suggestions: Vec<String>,
}

impl Diagnostic {
    pub fn new(
        code: ErrorCode,
        stage: Stage,
        span: Span,
        message: impl Into<String>,
    ) -> Diagnostic {
        Diagnostic {
            code,
            stage,
            span,
            message: message.into(),
            expected: None,
            actual: None,
            notes: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    pub fn expected_actual(
        mut self,
        expected: impl Into<String>,
        actual: impl Into<String>,
    ) -> Diagnostic {
        self.expected = Some(expected.into());
        self.actual = Some(actual.into());
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Diagnostic {
        self.notes.push(note.into());
        self
    }

    /// Suggest the names of `pool` that lie close to `name`, which did
    /// not resolve.
    pub fn suggesting<S: AsRef<str>>(
        self,
        name: &str,
        pool: impl IntoIterator<Item = S>,
    ) -> Diagnostic {
        self.suggesting_any(&[name], pool)
    }

    pub fn suggesting_any<S: AsRef<str>>(
        mut self,
        names: &[&str],
        pool: impl IntoIterator<Item = S>,
    ) -> Diagnostic {
        self.suggestions = suggest_any(names, pool);
        self
    }
}

/// Diagnostics in the order they are reported (spec 14.3): by file and
/// position, those without a place last, each once.
pub fn settle(diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::with_capacity(diagnostics.len());
    for d in diagnostics {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out.sort_by(|a, b| a.span.cmp(&b.span));
    out
}

/// The note that offers corrections (spec 14.3).
///
/// ```
/// use lask_syntax::diagnostic::did_you_mean;
/// assert_eq!(did_you_mean(&["hello", "help"]).unwrap(), "did you mean 'hello' or 'help'?");
/// assert_eq!(did_you_mean(&["a", "b", "c"]).unwrap(), "did you mean 'a', 'b' or 'c'?");
/// assert_eq!(did_you_mean::<&str>(&[]), None);
/// ```
pub fn did_you_mean<S: AsRef<str>>(names: &[S]) -> Option<String> {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{}'", n.as_ref())).collect();
    let (last, init) = quoted.split_last()?;
    Some(if init.is_empty() {
        format!("did you mean {last}?")
    } else {
        format!("did you mean {} or {last}?", init.join(", "))
    })
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {} [{}]: {}",
            self.span, self.code, self.stage, self.message
        )?;
        if let Some(e) = &self.expected {
            write!(f, "\n  expected: {e}")?;
        }
        if let Some(a) = &self.actual {
            write!(f, "\n  actual:   {a}")?;
        }
        for n in self
            .notes
            .iter()
            .cloned()
            .chain(did_you_mean(&self.suggestions))
        {
            write!(f, "\n  note: {n}")?;
        }
        Ok(())
    }
}

/// An advisory found by static analysis (spec 14.2): a warning, which
/// neither stops analysis nor changes an exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advisory {
    pub code: AdvisoryCode,
    pub span: Span,
    pub message: String,
}

impl Advisory {
    pub fn new(code: AdvisoryCode, span: Span, message: impl Into<String>) -> Advisory {
        Advisory {
            code,
            span,
            message: message.into(),
        }
    }
}

impl fmt::Display for Advisory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} [static]: {}", self.span, self.code, self.message)
    }
}
