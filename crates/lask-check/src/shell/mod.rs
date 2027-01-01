//! Escaping of the holes of a command string (spec 6.6) and
//! `shell_quote` (15.5).

mod holes;

use lask_syntax::span::Span;

pub use holes::{Atom, Place, Quoting, hole_places};

use crate::core::{Core, CoreKind, CorePart, VarRef};

/// The internal built-in that marks a hole written `#!{e}` (spec 6.6).
/// It is the identity on its string, which escaping leaves alone.
pub const RAW: &str = "%raw";

/// What a value is escaped for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escape {
    /// The shell quoting a hole sits in.
    For(Quoting),
    /// Text already escaped, written inside backquotes, which remove a
    /// backslash before a backslash, a backquote and a `$`.
    Backquotes,
}

impl Escape {
    pub const ALL: [Escape; 5] = [
        Escape::For(Quoting::None),
        Escape::For(Quoting::Single),
        Escape::For(Quoting::Double),
        Escape::For(Quoting::Reopened),
        Escape::Backquotes,
    ];

    /// The internal built-in elaboration applies to a hole.
    pub fn builtin(self) -> &'static str {
        match self {
            Escape::For(Quoting::None) => "%shellWord",
            Escape::For(Quoting::Single) => "%shellSingle",
            Escape::For(Quoting::Double) => "%shellDouble",
            Escape::For(Quoting::Reopened) => "%shellReopened",
            Escape::Backquotes => "%shellBackquoted",
        }
    }

    pub fn of_builtin(name: &str) -> Option<Escape> {
        Escape::ALL.into_iter().find(|e| e.builtin() == name)
    }

    /// The text that expands to exactly the value where the hole is: one
    /// word outside quotes, the inside of the quotes otherwise.
    pub fn apply(self, value: &str) -> String {
        let backslashed = |special: &str| {
            let mut out = String::with_capacity(value.len());
            for c in value.chars() {
                if special.contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
            out
        };
        match self {
            Escape::For(Quoting::None) => shell_quote(value),
            Escape::For(Quoting::Single) => value.replace('\'', "'\\''"),
            Escape::For(Quoting::Double) => backslashed("\\\"$`"),
            Escape::For(Quoting::Reopened) => format!("\"{}\"", shell_quote(value)),
            Escape::Backquotes => backslashed("\\$`"),
        }
    }
}

/// One POSIX shell word that expands to exactly the value.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// An argument vector as POSIX shell words, for a log line (spec 11.8,
/// 12.3). A word a shell takes as it stands is written bare and any
/// other in single quotes, so that the line shows where each argument
/// begins and ends.
///
/// ```
/// use lask_check::shell::shell_words;
/// assert_eq!(
///     shell_words(["echo", "a b", "", "it's", "--x=1"]),
///     "echo 'a b' '' 'it'\\''s' --x=1"
/// );
/// ```
pub fn shell_words<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    args.into_iter()
        .map(|arg| {
            let arg = arg.as_ref();
            if !arg.is_empty() && arg.chars().all(plain) {
                arg.to_string()
            } else {
                shell_quote(arg)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Escape the holes of a command string for where the shell will read
/// them, so that each value reaches the command as text. A hole written
/// `#!{e}` is substituted as it is.
///
/// Gives as well the holes for which no escaping does that, with where
/// each is and why. A command string that has one must not run.
pub fn escape_command(command: &Core) -> (Core, Vec<(Span, &'static str)>) {
    let CoreKind::Concat(parts) = &*command.kind else {
        return (command.clone(), vec![]);
    };
    let mut atoms = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        match part {
            CorePart::Text(t) => atoms.extend(t.chars().map(Atom::Char)),
            CorePart::Expr(e) if is_raw(e) => atoms.push(Atom::Raw),
            CorePart::Expr(_) => atoms.push(Atom::Hole(i)),
        }
    }
    let places = hole_places(atoms);
    let mut refused = Vec::new();
    let escaped = parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let CorePart::Expr(e) = part else {
                return part.clone();
            };
            if is_raw(e) {
                return part.clone();
            }
            match places.get(&i) {
                Some(Place::At {
                    quoting,
                    backquoted,
                }) => {
                    let inner = escape_hole(Escape::For(*quoting), e);
                    CorePart::Expr(if *backquoted {
                        escape_hole(Escape::Backquotes, &inner)
                    } else {
                        inner
                    })
                }
                Some(Place::Refused(why)) => {
                    refused.push((e.span.clone(), *why));
                    part.clone()
                }
                None => {
                    let why = "where the shell's reading of it cannot be told";
                    refused.push((e.span.clone(), why));
                    part.clone()
                }
            }
        })
        .collect();
    (command.with(CoreKind::Concat(escaped)), refused)
}

fn is_raw(e: &Core) -> bool {
    let CoreKind::Call(f, _, _) = &*e.kind else {
        return false;
    };
    matches!(&*f.kind, CoreKind::Var(VarRef::Builtin(n)) if &**n == RAW)
}

fn escape_hole(escape: Escape, e: &Core) -> Core {
    let text = e.with(CoreKind::Concat(vec![CorePart::Expr(e.clone())]));
    Core::call_builtin(&e.span, escape.builtin(), vec![text])
}
