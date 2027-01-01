//! Terms of SMT-LIB and the symbolic values made of them.

use std::rc::Rc;

use lask_syntax::number::Number;
use lask_syntax::token::Name;

use crate::prover::smt;

/// A term of SMT-LIB, in text.
pub type Term = Rc<str>;

/// Formats a [`Term`].
macro_rules! term {
    ($($arg:tt)*) => { $crate::prove::value::Term::from(format!($($arg)*)) };
}
pub(super) use term;

/// What the prover knows of a value: a term of its sort, or, for a value
/// whose sort is not yet known, a name its terms are made from once it is
/// used at one.
#[derive(Clone, Debug)]
pub enum Sym {
    Number(Term),
    Text(Term),
    Bool(Term),
    /// Its size, an integer, and its elements when it is written out.
    Array(Term, Option<Rc<[Sym]>>),
    Record(Rc<[(Name, Sym)]>),
    Null,
    Unknown(Rc<str>),
    /// One of several values, each under its guard: the branches of a
    /// conditional. The guards exclude each other and cover every case.
    /// What is computed of such a value is computed of each, so that Z3
    /// sees no conditional inside arithmetic, which it decides far worse,
    /// `floor` of one above all.
    Cases(Rc<[(Term, Sym)]>),
}

impl Sym {
    /// The value under each guard.
    pub fn alternatives(&self) -> Vec<(Term, Sym)> {
        match self {
            Sym::Cases(cs) => cs.to_vec(),
            _ => vec![(yes(), self.clone())],
        }
    }

    /// A value of alternatives, nested ones flattened.
    pub fn cases(cs: impl IntoIterator<Item = (Term, Sym)>) -> Sym {
        let mut flat: Vec<(Term, Sym)> = Vec::new();
        for (g, s) in cs {
            let inner = s.alternatives().into_iter();
            flat.extend(inner.map(|(h, s)| (conj([g.clone(), h]), s)));
        }
        match &flat[..] {
            [(g, s)] if &**g == "true" => s.clone(),
            _ => Sym::Cases(flat.into()),
        }
    }

    pub fn field(&self, name: &str) -> Option<&Sym> {
        match self {
            Sym::Record(fields) => fields.iter().find(|(f, _)| &**f == name).map(|(_, s)| s),
            _ => None,
        }
    }
}

pub fn yes() -> Term {
    "true".into()
}

pub fn real(n: &Number) -> Term {
    smt::real(n).into()
}

pub fn string(s: &str) -> Term {
    smt::string(s).into()
}

pub fn conj(terms: impl IntoIterator<Item = Term>) -> Term {
    let mut kept: Vec<Term> = terms.into_iter().filter(|t| &**t != "true").collect();
    match kept.len() {
        0 => yes(),
        1 => kept.remove(0),
        _ => term!("(and {})", kept.join(" ")),
    }
}

pub fn implies(a: &Term, b: &Term) -> Term {
    if &**b == "true" {
        yes()
    } else if &**a == "true" {
        b.clone()
    } else {
        term!("(=> {a} {b})")
    }
}

pub fn not(t: &str) -> Term {
    term!("(not {t})")
}

pub fn disj(terms: &[Term]) -> Term {
    match terms {
        [] => "false".into(),
        [t] => t.clone(),
        _ => term!("(or {})", terms.join(" ")),
    }
}

/// Strings joined, one term.
pub fn joined(strings: &[Term]) -> Term {
    match strings {
        [] => "\"\"".into(),
        [t] => t.clone(),
        _ => term!("(str.++ {})", strings.join(" ")),
    }
}

pub fn magnitude(t: &str) -> Term {
    term!("(ite (< {t} 0.0) (- {t}) {t})")
}

/// That a string holds a character.
pub fn holds_char(t: &str, c: &str) -> Term {
    term!(
        "(str.in_re {t} (re.++ re.all (str.to_re {}) re.all))",
        string(c)
    )
}

/// The integers from one bound up to another.
#[derive(Clone, Debug)]
pub struct Range {
    pub from: Term,
    pub to: Term,
}

impl Range {
    /// That a number is one of them.
    pub fn holds(&self, e: &str) -> Term {
        let Range { from, to } = self;
        term!("(and (is_int {e}) (>= {e} {from}) (< {e} {to}))")
    }
}

/// Whether Z3's strings hold every character.
pub fn is_writable(s: &str) -> bool {
    s.chars().all(|c| c <= '\u{2FFFF}')
}

/// The largest magnitude of a Number, and the least nonzero one (4.1), as
/// constants that a script states.
pub const LARGEST: &str = "num.max";
pub const TINY: &str = "num.tiny";

/// What a size and a length are below (spec 4.7): no array or string held
/// in memory comes near it, and a sum of a few of them stays well within
/// the range of a Number.
pub const COUNT_BOUND: &str = "1000000000000000";

pub fn in_domain(v: &str) -> Term {
    conj([
        term!("(<= {v} {LARGEST})"),
        term!("(>= {v} (- {LARGEST}))"),
        term!("(or (= {v} 0.0) (>= {v} {TINY}) (<= {v} (- {TINY})))"),
    ])
}

pub fn in_range(v: &str) -> Term {
    conj([term!("(<= {v} {LARGEST})"), term!("(>= {v} (- {LARGEST}))")])
}
