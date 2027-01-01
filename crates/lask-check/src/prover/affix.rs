//! That a string joined from parts begins with, ends with or contains a
//! literal, stated part by part (spec 4.7).
//!
//! Z3 gives up on such a question of a joined string, `(str.suffixof
//! "/.." (str.++ "x/" s))` beside what is known of `s`, however long it
//! is given: it does not split it by the length of `s`. Split here, it is
//! a question of each part, which Z3 decides at once: a literal is short,
//! so there are few ways it can lie across the parts. Each part that is
//! not a literal is asked as a language, which Z3 reasons with alongside
//! the patterns the part is known to match.

use super::smt::{SExp, literal, parse, string};

/// A part of a joined string: a literal, or a term of which only the sort
/// is known here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Literal(String),
    Term(String),
}

/// The parts of a string term, nested joins flattened.
///
/// ```
/// use lask_check::prover::affix::{Part::{Literal, Term}, parts};
/// assert_eq!(
///     parts("(str.++ \"x/\" (str.++ s \"\"\"\") t)"),
///     [Literal("x/".into()), Term("s".into()), Literal("\"".into()), Term("t".into())]
/// );
/// assert_eq!(parts("s"), [Term("s".into())]);
/// ```
pub fn parts(term: &str) -> Vec<Part> {
    fn flatten(e: &SExp, out: &mut Vec<Part>) {
        if let Some(("str.++", joined)) = e.as_call() {
            joined.iter().for_each(|x| flatten(x, out));
        } else {
            let text = e.as_atom().and_then(literal);
            out.push(text.map_or_else(|| Part::Term(e.to_string()), Part::Literal));
        }
    }
    match &parse(term)[..] {
        [e] => {
            let mut out = Vec::new();
            flatten(e, &mut out);
            out
        }
        _ => vec![Part::Term(term.into())],
    }
}

/// That the parts joined end with the literal.
///
/// ```
/// use lask_check::prover::affix::{Part, ends_with};
/// let (lit, term) = (|s: &str| Part::Literal(s.into()), |s: &str| Part::Term(s.into()));
/// assert_eq!(
///     ends_with("/..", &[lit("x/"), term("s")]),
///     "(or (str.in_re s (re.++ re.all (str.to_re \"/..\"))) (= s \"..\"))"
/// );
/// assert_eq!(
///     ends_with("ab", &[term("s"), lit("b")]),
///     "(str.in_re s (re.++ re.all (str.to_re \"a\")))"
/// );
/// assert_eq!(ends_with("ab", &[lit("x"), lit("ab")]), "true");
/// ```
pub fn ends_with(needle: &str, parts: &[Part]) -> String {
    if needle.is_empty() {
        return "true".into();
    }
    let Some((last, before)) = parts.split_last() else {
        return "false".into();
    };
    match last {
        Part::Literal(s) => match needle.strip_suffix(&**s) {
            _ if s.ends_with(needle) => "true".into(),
            Some(left) => ends_with(left, before),
            None => "false".into(),
        },
        Part::Term(t) => {
            let whole = in_language(t, &format!("(re.++ re.all {})", language(needle)));
            // The literal split at each place, the last part being all
            // of the second half, from the shortest one.
            let across = splits(needle).rev().map(|i| {
                let (left, right) = needle.split_at(i);
                all([equals(t, right), ends_with(left, before)])
            });
            any(std::iter::once(whole).chain(across))
        }
    }
}

/// That the parts joined begin with the literal.
///
/// ```
/// use lask_check::prover::affix::{Part, starts_with};
/// let (lit, term) = (|s: &str| Part::Literal(s.into()), |s: &str| Part::Term(s.into()));
/// assert_eq!(
///     starts_with("-", &[term("s"), lit("x")]),
///     "(str.in_re s (re.++ (str.to_re \"-\") re.all))"
/// );
/// assert_eq!(
///     starts_with("ab", &[lit("a"), term("s")]),
///     "(str.in_re s (re.++ (str.to_re \"b\") re.all))"
/// );
/// ```
pub fn starts_with(needle: &str, parts: &[Part]) -> String {
    if needle.is_empty() {
        return "true".into();
    }
    let Some((first, after)) = parts.split_first() else {
        return "false".into();
    };
    match first {
        Part::Literal(s) => match needle.strip_prefix(&**s) {
            _ if s.starts_with(needle) => "true".into(),
            Some(left) => starts_with(left, after),
            None => "false".into(),
        },
        Part::Term(t) => {
            let whole = in_language(t, &format!("(re.++ {} re.all)", language(needle)));
            let across = std::iter::once(0).chain(splits(needle).filter(|&i| i < needle.len()));
            let across = across.map(|i| {
                let (left, right) = needle.split_at(i);
                all([equals(t, left), starts_with(right, after)])
            });
            any(std::iter::once(whole).chain(across))
        }
    }
}

/// That the parts joined contain the literal: in one part, or across the
/// end of one and what follows it.
///
/// ```
/// use lask_check::prover::affix::{Part, contains};
/// let (lit, term) = (|s: &str| Part::Literal(s.into()), |s: &str| Part::Term(s.into()));
/// assert_eq!(
///     contains("ab", &[lit("xa"), term("s")]),
///     "(or (str.in_re s (re.++ re.all (str.to_re \"ab\") re.all)) \
///      (str.in_re s (re.++ (str.to_re \"b\") re.all)))"
/// );
/// assert_eq!(contains("ab", &[lit("xa"), lit("by")]), "true");
/// ```
pub fn contains(needle: &str, parts: &[Part]) -> String {
    if needle.is_empty() {
        return "true".into();
    }
    let within = |p: &Part| match p {
        Part::Literal(s) => s.contains(needle).to_string(),
        Part::Term(t) => in_language(t, &format!("(re.++ re.all {} re.all)", language(needle))),
    };
    match parts {
        [] => "false".into(),
        [only] => within(only),
        [first, after @ ..] => {
            let across = splits(needle).filter(|&i| i < needle.len()).map(|i| {
                let (left, right) = needle.split_at(i);
                let first = std::slice::from_ref(first);
                all([ends_with(left, first), starts_with(right, after)])
            });
            let apart = [within(first), contains(needle, after)];
            any(apart.into_iter().chain(across))
        }
    }
}

/// Where a literal can be split after its start: after each character,
/// its end among them.
fn splits(needle: &str) -> impl DoubleEndedIterator<Item = usize> {
    needle.char_indices().map(|(i, c)| i + c.len_utf8())
}

fn equals(term: &str, s: &str) -> String {
    format!("(= {term} {})", string(s))
}

fn in_language(term: &str, language: &str) -> String {
    format!("(str.in_re {term} {language})")
}

fn language(s: &str) -> String {
    format!("(str.to_re {})", string(s))
}

/// A disjunction, what is false left out, and true when one is.
fn any(terms: impl IntoIterator<Item = String>) -> String {
    joined("or", terms, "true", "false")
}

/// A conjunction, what is true left out, and false when one is.
fn all(terms: impl IntoIterator<Item = String>) -> String {
    joined("and", terms, "false", "true")
}

fn joined(
    operator: &str,
    terms: impl IntoIterator<Item = String>,
    decides: &str,
    neutral: &str,
) -> String {
    let mut kept: Vec<String> = terms.into_iter().filter(|t| t != neutral).collect();
    if kept.iter().any(|t| t == decides) {
        return decides.into();
    }
    match kept.len() {
        0 => neutral.into(),
        1 => kept.remove(0),
        _ => format!("({operator} {})", kept.join(" ")),
    }
}
