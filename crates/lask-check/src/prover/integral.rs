//! The whole numbers of a script, as a script of integers alone (spec
//! 4.7). The prover writes every Number as a real, and states that one is
//! whole with `is_int`; of reals and integers mixed, Z3 does not find
//! what it finds at once of integers alone, as that the product of an
//! even number is even. So when a script is not decided, the numbers it
//! shows to be whole are written as integers, and what the script says of
//! them is asked again of integers alone.
//!
//! The script of integers is weaker than the one it is made from: each of
//! its assertions holds wherever the other's do, a whole number taken as
//! the integer it is. What it cannot state of integers, as what is said
//! of a number not known to be whole, of a string, or of the range of a
//! Number, it leaves out, so that when the script of integers cannot
//! hold, neither can the other. It is asked only to prove, then: values
//! it finds may break an assertion it left out.

use std::collections::{BTreeMap, BTreeSet};

use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::{Signed, Zero};

use super::smt::{SExp, decimal_literal, parse};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Whole,
    Truth,
}

/// The sorts of the integers and booleans of a script.
#[derive(Clone, Default, PartialEq)]
struct Sorts<'a>(BTreeMap<&'a str, Sort>);

/// The script of integers of a script that declares and asserts, as
/// `prove` writes one.
///
/// ```
/// use lask_check::prover::integral::integral;
/// let script = "(declare-fun a () Real)\n(assert (is_int a))\n(assert (not (is_int (* a a))))";
/// let integers = "(declare-fun a () Int)\n(assert true)\n(assert (not true))\n";
/// assert_eq!(integral(script), integers);
/// ```
pub fn integral(script: &str) -> String {
    let commands = parse(script);
    let declared: Vec<(&str, &str)> = commands
        .iter()
        .filter_map(|c| match c.as_call()? {
            ("declare-fun", [v, SExp::List(of), s]) if of.is_empty() => {
                Some((v.as_atom()?, s.as_atom()?))
            }
            _ => None,
        })
        .collect();
    let asserted: Vec<&SExp> = commands
        .iter()
        .filter_map(|c| match c.as_call()? {
            ("assert", [a]) => Some(a),
            _ => None,
        })
        .collect();
    let sorts = Sorts::of(&declared, &asserted);
    let mut out = String::new();
    for (v, sort) in &sorts.0 {
        let sort = match sort {
            Sort::Whole => "Int",
            Sort::Truth => "Bool",
        };
        out.push_str(&format!("(declare-fun {v} () {sort})\n"));
    }
    for a in asserted {
        out.push_str(&format!("(assert {})\n", sorts.weak(true, a)));
    }
    out
}

fn conjuncts<'a>(f: &'a SExp, out: &mut Vec<&'a SExp>) {
    match f.as_call() {
        Some(("and", fs)) => fs.iter().for_each(|g| conjuncts(g, out)),
        _ => out.push(f),
    }
}

fn all_conjuncts(f: &SExp) -> Vec<&SExp> {
    let mut out = Vec::new();
    conjuncts(f, &mut out);
    out
}

impl<'a> Sorts<'a> {
    /// The integers and booleans as declared, and the reals that every
    /// model of the assertions makes whole: those an assertion says are,
    /// those it makes equal to a whole number, and those it says are
    /// whole of whole numbers, until no more are found.
    fn of(declared: &[(&'a str, &'a str)], asserted: &[&'a SExp]) -> Sorts<'a> {
        let reals = declared.iter().filter(|(_, s)| *s == "Real");
        let reals: BTreeSet<&str> = reals.map(|(v, _)| *v).collect();
        let facts: Vec<&SExp> = asserted.iter().flat_map(|a| all_conjuncts(a)).collect();
        let integers = declared.iter().filter(|(_, s)| *s == "Int");
        let mut sorts = Sorts(integers.map(|(v, _)| (*v, Sort::Whole)).collect());
        loop {
            let found: Vec<&str> = facts
                .iter()
                .filter_map(|f| sorts.shown_whole(f))
                .filter(|v| reals.contains(v) && !sorts.0.contains_key(v))
                .collect();
            if found.is_empty() {
                break;
            }
            sorts.0.extend(found.into_iter().map(|v| (v, Sort::Whole)));
        }
        let truths = declared.iter().filter(|(_, s)| *s == "Bool");
        sorts.0.extend(truths.map(|(v, _)| (*v, Sort::Truth)));
        sorts
    }

    /// The number a fact says is whole.
    fn shown_whole(&self, f: &'a SExp) -> Option<&'a str> {
        match f.as_call()? {
            ("is_int", [v]) => v.as_atom(),
            ("=", [a, b]) => match (a.as_atom(), b.as_atom()) {
                (Some(v), _) if self.number(b).is_some() => Some(v),
                (_, Some(v)) if self.number(a).is_some() => Some(v),
                _ => None,
            },
            ("=>", [given, whole]) => match whole.as_call()? {
                ("is_int", [v]) => {
                    let given = all_conjuncts(given);
                    given
                        .iter()
                        .all(|g| self.says_whole(g))
                        .then(|| v.as_atom())?
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// What is said of whole numbers that they are whole.
    fn says_whole(&self, f: &SExp) -> bool {
        match f {
            SExp::Atom(a) => a == "true",
            SExp::List(_) => match f.as_call() {
                Some(("is_int", [e])) => self.number(e).is_some(),
                _ => false,
            },
        }
    }

    /// A formula as one of integers that holds wherever it does, when it
    /// is asserted, or that holds only where it does, when it is denied.
    fn weak(&self, asserted: bool, f: &SExp) -> SExp {
        match f.as_call() {
            Some((c @ ("and" | "or"), fs)) => {
                SExp::of(c, fs.iter().map(|g| self.weak(asserted, g)))
            }
            Some(("not", [g])) => SExp::of("not", [self.weak(!asserted, g)]),
            Some(("=>", [g, h])) => {
                SExp::of("=>", [self.weak(!asserted, g), self.weak(asserted, h)])
            }
            Some(("ite", [c, g, h])) if let Some(c) = self.formula(c) => {
                SExp::of("ite", [c, self.weak(asserted, g), self.weak(asserted, h)])
            }
            _ => {
                let unknown = if asserted { "true" } else { "false" };
                self.formula(f).unwrap_or_else(|| SExp::atom(unknown))
            }
        }
    }

    /// A formula as the same one of integers, when it is one of whole
    /// numbers and booleans alone.
    fn formula(&self, f: &SExp) -> Option<SExp> {
        let Some((head, args)) = f.as_call() else {
            let a = f.as_atom()?;
            let known = matches!(a, "true" | "false") || self.0.get(a) == Some(&Sort::Truth);
            return known.then(|| f.clone());
        };
        let formulas = || {
            let same: Option<Vec<SExp>> = args.iter().map(|g| self.formula(g)).collect();
            Some(SExp::of(head, same?))
        };
        match (head, args) {
            ("and" | "or" | "not" | "=>" | "xor", _) | ("ite", [_, _, _]) => formulas(),
            ("is_int", [e]) => self.number(e).map(|_| SExp::atom("true")),
            ("=" | "distinct", [_, _, ..]) => {
                let numbers: Option<Vec<SExp>> = args.iter().map(|x| self.number(x)).collect();
                match numbers {
                    Some(xs) => Some(SExp::of(head, xs)),
                    None => formulas(),
                }
            }
            ("<" | "<=" | ">" | ">=", [x, y]) => match (self.number(x), self.number(y)) {
                (Some(x), Some(y)) => Some(SExp::of(head, [x, y])),
                (Some(x), None) => beside(head, x, y),
                (None, Some(y)) => {
                    let flipped = match head {
                        "<" => ">",
                        "<=" => ">=",
                        ">" => "<",
                        _ => "<=",
                    };
                    beside(flipped, y, x)
                }
                (None, None) => None,
            },
            _ => None,
        }
    }

    /// A number as the same integer, when it is whole of whole numbers.
    fn number(&self, e: &SExp) -> Option<SExp> {
        if let Some(r) = constant(e) {
            return whole(&r).map(|k| integer(&k));
        }
        let Some((head, args)) = e.as_call() else {
            return (self.0.get(e.as_atom()?) == Some(&Sort::Whole)).then(|| e.clone());
        };
        match (head, args) {
            ("+" | "-" | "*", [_, ..]) => {
                let xs: Option<Vec<SExp>> = args.iter().map(|x| self.number(x)).collect();
                Some(remainder(SExp::of(head, xs?)))
            }
            ("to_real", [x]) => self.number(x),
            ("to_int", [x]) => self.floor_of_quotient(x).or_else(|| self.number(x)),
            ("ite", [c, x, y]) => Some(SExp::of(
                "ite",
                [self.formula(c)?, self.number(x)?, self.number(y)?],
            )),
            _ => None,
        }
    }

    /// The floor of a quotient by a whole constant: the integer
    /// quotient, which rounds down when the divisor is positive.
    fn floor_of_quotient(&self, e: &SExp) -> Option<SExp> {
        let ("/", [x, d]) = e.as_call()? else {
            return None;
        };
        let k = constant(d).and_then(|r| whole(&r))?;
        if k.is_zero() {
            return None;
        }
        let x = self.number(x)?;
        Some(if k.is_negative() {
            SExp::of("div", [SExp::of("-", [x]), integer(&-k)])
        } else {
            SExp::of("div", [x, integer(&k)])
        })
    }
}

/// A whole number against the least magnitude of a Number, which is above
/// 0 and below 1: below it is at most 0, and above it at least 1.
fn beside(comparison: &str, x: SExp, e: &SExp) -> Option<SExp> {
    let positive = match e.as_call() {
        None if e.as_atom() == Some("num.tiny") => true,
        Some(("-", [t])) if t.as_atom() == Some("num.tiny") => false,
        _ => return None,
    };
    let (operator, bound) = match (comparison, positive) {
        ("<" | "<=", true) => ("<=", 0),
        ("<" | "<=", false) => ("<=", -1),
        (_, true) => (">=", 1),
        (_, false) => (">=", 0),
    };
    Some(SExp::of(operator, [x, integer(&bound.into())]))
}

/// A number less the product of a positive constant and its quotient by
/// the constant, rounded down, as the remainder it is (15.2): Z3 reasons
/// of `mod` far better than of the same written with `div`.
fn remainder(e: SExp) -> SExp {
    let same = || {
        let ("-", [x, product]) = e.as_call()? else {
            return None;
        };
        let ("*", [k, quotient]) = product.as_call()? else {
            return None;
        };
        let ("div", [of, by]) = quotient.as_call()? else {
            return None;
        };
        let same = x == of && k == by && constant(k).is_some();
        same.then(|| SExp::of("mod", [x.clone(), k.clone()]))
    };
    same().unwrap_or(e)
}

/// A constant as `smt::real` writes one.
fn constant(e: &SExp) -> Option<BigRational> {
    if let Some(a) = e.as_atom() {
        return (!a.ends_with('.')).then(|| decimal_literal(a))?;
    }
    match e.as_call()? {
        ("-", [x]) => Some(-constant(x)?),
        ("/", [x, y]) => {
            let (x, y) = (constant(x)?, constant(y)?);
            (!y.is_zero()).then(|| x / y)
        }
        _ => None,
    }
}

fn whole(r: &BigRational) -> Option<BigInt> {
    r.is_integer().then(|| r.to_integer())
}

fn integer(k: &BigInt) -> SExp {
    if k.is_negative() {
        SExp::of("-", [SExp::atom((-k).to_string())])
    } else {
        SExp::atom(k.to_string())
    }
}
