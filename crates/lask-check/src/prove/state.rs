//! What a proof has declared and found so far.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use lask_syntax::token::Name;
use lask_syntax::types::{Refinement, Type};

use super::obligation::Obligation;
use super::value::{COUNT_BOUND, Range, Sym, TINY, Term, conj, implies, in_domain, in_range, term};
use crate::core::{Contract, Lambda};
use crate::elaborate::CoreProgram;
use crate::resolve::Key;

/// What evaluating an expression gives: the condition under which it does
/// not fail, and its value.
pub type Outcome = (Term, Sym);

/// What holds where an expression is evaluated.
#[derive(Clone, Default)]
pub struct Env {
    pub locals: Rc<BTreeMap<Name, Sym>>,
    /// The predicates a goal is made of: those held so, or all.
    pub held: Option<Refinement>,
    /// The one predicate, as written, a goal is made of, when not all.
    pub only: Option<Arc<str>>,
    /// What holds wherever the expression is evaluated.
    pub path: Vec<Term>,
    /// The locals as they are shown, innermost last.
    pub shown: Vec<(Name, Sym)>,
}

impl Env {
    pub fn assuming(&self, facts: impl IntoIterator<Item = Term>) -> Env {
        let mut env = self.clone();
        env.path
            .extend(facts.into_iter().filter(|t| &**t != "true"));
        env
    }

    pub fn bind(&mut self, name: &Name, value: Sym) {
        Rc::make_mut(&mut self.locals).insert(name.clone(), value);
    }

    pub fn with(&self, name: &str, value: Sym) -> Env {
        let mut env = self.clone();
        env.bind(&name.into(), value);
        env
    }

    /// The same place with these locals alone.
    pub fn of_locals(&self, locals: impl IntoIterator<Item = (Name, Sym)>) -> Env {
        Env {
            locals: Rc::new(locals.into_iter().collect()),
            ..self.clone()
        }
    }
}

/// How a result that the prover leaves unknown comes of a division.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Divided {
    Quotient,
    Remainder,
}

/// A quotient, or a remainder of a divisor that is not a literal: the
/// prover knows little of it, and values found are checked against what
/// it is.
pub struct Division {
    pub dividend: Term,
    pub divisor: Term,
    pub result: Term,
    pub how: Divided,
}

/// A `reduce`: where it is, the initial value, what is known of every
/// element, the range reduced, and the function.
#[derive(Clone)]
pub struct Reduction {
    pub env: Env,
    pub initial: Sym,
    pub element: Option<Arc<Contract>>,
    pub range: Option<Range>,
    pub function: Arc<Lambda>,
}

pub struct Prover<'a> {
    pub program: &'a CoreProgram,
    /// The declaration of each symbol.
    pub decls: BTreeMap<Rc<str>, String>,
    pub axioms: Vec<Term>,
    next: usize,
    pub obligations: Vec<Obligation>,
    /// The predicate of each pattern read inexactly, by the built-in that
    /// matches it.
    pub patterns: BTreeMap<(Name, Arc<str>), Term>,
    /// The contracts each value of unknown sort, and each array, is known
    /// to satisfy, the latest first.
    pub known: BTreeMap<Rc<str>, Vec<Arc<Contract>>>,
    /// The top-level values met, and those being met.
    pub tops: BTreeMap<Key, Outcome>,
    /// Of each arithmetic result, when it is below the least magnitude,
    /// and the exact result it is otherwise.
    flushed: BTreeMap<Term, (Term, Term)>,
    pub divisions: Vec<Division>,
    /// The arrays an iteration builds, by their size: an element of one,
    /// under the condition that it is one.
    pub elements: BTreeMap<Term, Outcome>,
    /// The arrays `range` builds, by their size.
    pub ranges: BTreeMap<Term, Range>,
    /// The arrays made of the elements of others, by their size: those
    /// others, every element of which is one of theirs.
    pub parts: BTreeMap<Term, Vec<Sym>>,
    /// The joins met, by the size of the array and the separator: the
    /// same join of the same array is the same string.
    pub joins: BTreeMap<(Term, Term), Term>,
    /// How each value of a `reduce` is made.
    pub reductions: BTreeMap<Term, Reduction>,
}

/// The symbol of a name at a sort, by the suffix of the sort.
fn symbol(name: &str, suffix: &str) -> Term {
    term!("|{}!{suffix}|", name.replace('|', ""))
}

impl<'a> Prover<'a> {
    pub fn new(program: &'a CoreProgram) -> Prover<'a> {
        Prover {
            program,
            decls: BTreeMap::new(),
            axioms: vec![],
            next: 0,
            obligations: vec![],
            patterns: BTreeMap::new(),
            known: BTreeMap::new(),
            tops: BTreeMap::new(),
            flushed: BTreeMap::new(),
            divisions: vec![],
            elements: BTreeMap::new(),
            ranges: BTreeMap::new(),
            parts: BTreeMap::new(),
            joins: BTreeMap::new(),
            reductions: BTreeMap::new(),
        }
    }

    /// Declare a symbol of a sort. Whether it is new.
    fn declare(&mut self, symbol: &Term, sort: &str) -> bool {
        let line = format!("(declare-fun {symbol} () {sort})");
        self.decls.insert(symbol.clone(), line).is_none()
    }

    pub fn axiom(&mut self, t: impl Into<Term>) {
        self.axioms.push(t.into());
    }

    pub fn fresh_name(&mut self, hint: &str) -> Rc<str> {
        let n = self.next;
        self.next += 1;
        term!("{hint}#{n}")
    }

    /// The number a name stands for: a real within the range of Number
    /// (4.1), and either zero or not below the least magnitude.
    pub fn number_var(&mut self, name: &str) -> Term {
        let v = symbol(name, "n");
        if self.declare(&v, "Real") {
            self.axiom(in_domain(&v));
        }
        v
    }

    pub fn text_var(&mut self, name: &str) -> Term {
        let v = symbol(name, "s");
        self.declare(&v, "String");
        v
    }

    pub fn bool_var(&mut self, name: &str) -> Term {
        let v = symbol(name, "b");
        self.declare(&v, "Bool");
        v
    }

    pub fn size_var(&mut self, name: &str) -> Term {
        let v = symbol(name, "len");
        if self.declare(&v, "Int") {
            self.axiom(term!("(and (>= {v} 0) (< {v} {COUNT_BOUND}))"));
        }
        v
    }

    pub fn fresh_number(&mut self) -> Term {
        let name = self.fresh_name("_");
        self.number_var(&name)
    }

    pub fn fresh_text(&mut self) -> Term {
        let name = self.fresh_name("_");
        self.text_var(&name)
    }

    pub fn fresh_bool(&mut self) -> Term {
        let name = self.fresh_name("_");
        self.bool_var(&name)
    }

    pub fn fresh_size(&mut self) -> Term {
        let name = self.fresh_name("_");
        self.size_var(&name)
    }

    /// A value about which nothing at all is known.
    pub fn fresh(&mut self) -> Sym {
        Sym::Unknown(self.fresh_name("_"))
    }

    /// A value about which nothing is known but its type.
    pub fn fresh_of(&mut self, hint: &str, t: &Type) -> Sym {
        let name = self.fresh_name(hint);
        self.value_of_type(&name, t)
    }

    /// The symbolic value a name stands for, by its type.
    pub fn value_of_type(&mut self, name: &str, t: &Type) -> Sym {
        match t {
            Type::Number => Sym::Number(self.number_var(name)),
            Type::String => Sym::Text(self.text_var(name)),
            Type::Bool => Sym::Bool(self.bool_var(name)),
            Type::Array(_) => Sym::Array(self.size_var(name), None),
            Type::Null => Sym::Null,
            // A record's fields, each a value of its own; a field that
            // may be absent is one the prover knows nothing of.
            Type::Record(fields) => {
                let mut of = |(f, field): (&Name, &lask_syntax::types::Field)| {
                    let name = format!("{name}.{f}");
                    let value = if field.optional {
                        Sym::Unknown(name.into())
                    } else {
                        self.value_of_type(&name, &field.ty)
                    };
                    (f.clone(), value)
                };
                Sym::Record(fields.iter().map(&mut of).collect())
            }
            _ => Sym::Unknown(name.into()),
        }
    }

    /// A fresh value of the sort of one given.
    pub fn like(&mut self, s: &Sym) -> Sym {
        match s {
            Sym::Number(_) => Sym::Number(self.fresh_number()),
            Sym::Text(_) => Sym::Text(self.fresh_text()),
            _ => self.fresh(),
        }
    }

    pub fn as_number(&mut self, s: &Sym) -> Option<Term> {
        match s {
            Sym::Number(t) => Some(t.clone()),
            Sym::Cases(cs) => self.collapse(cs, Self::as_number),
            Sym::Unknown(name) => Some(self.number_var(name)),
            _ => None,
        }
    }

    pub fn as_text(&mut self, s: &Sym) -> Option<Term> {
        match s {
            Sym::Text(t) => Some(t.clone()),
            Sym::Cases(cs) => self.collapse(cs, Self::as_text),
            Sym::Unknown(name) => Some(self.text_var(name)),
            _ => None,
        }
    }

    pub fn as_bool(&mut self, s: &Sym) -> Option<Term> {
        match s {
            Sym::Bool(t) => Some(t.clone()),
            Sym::Cases(cs) => self.collapse(cs, Self::as_bool),
            Sym::Unknown(name) => Some(self.bool_var(name)),
            _ => None,
        }
    }

    pub fn as_size(&mut self, s: &Sym) -> Option<Term> {
        match s {
            Sym::Array(n, _) => Some(n.clone()),
            Sym::Cases(cs) => self.collapse(cs, Self::as_size),
            Sym::Unknown(name) => Some(self.size_var(&format!("size of {name}"))),
            _ => None,
        }
    }

    /// The term of a value of alternatives: a conditional, when each is
    /// of the sort.
    fn collapse(
        &mut self,
        cs: &[(Term, Sym)],
        read: fn(&mut Self, &Sym) -> Option<Term>,
    ) -> Option<Term> {
        // Each is read, whatever the others are: reading declares.
        let terms: Vec<Option<Term>> = cs.iter().map(|(_, s)| read(self, s)).collect();
        let terms: Option<Vec<Term>> = terms.into_iter().collect();
        let mut pairs = cs.iter().map(|(g, _)| g).zip(terms?).rev();
        let (_, last) = pairs.next()?;
        Some(pairs.fold(last, |rest, (g, t)| term!("(ite {g} {t} {rest})")))
    }

    /// A boolean, made up when the value is not one the prover knows.
    pub fn truth_of(&mut self, s: &Sym) -> Term {
        match self.as_bool(s) {
            Some(t) => t,
            None => self.fresh_bool(),
        }
    }

    /// Compute of each alternative of a value. The result of each is
    /// under its guard, and so is the condition under which it does not
    /// fail.
    pub fn each(&mut self, s: &Sym, f: &mut dyn FnMut(&mut Self, &Sym) -> Outcome) -> Outcome {
        let Sym::Cases(cs) = s else {
            return f(self, s);
        };
        let (mut holds, mut values) = (Vec::new(), Vec::new());
        for (g, x) in cs.iter() {
            let (ok, v) = f(self, x);
            holds.push(implies(g, &ok));
            values.push((g.clone(), v));
        }
        (conj(holds), Sym::cases(values))
    }

    /// Compute of each pair of alternatives of two values, while there
    /// are few enough of them.
    pub fn each2(
        &mut self,
        a: &Sym,
        b: &Sym,
        f: &mut dyn FnMut(&mut Self, &Sym, &Sym) -> Outcome,
    ) -> Outcome {
        if a.alternatives().len() * b.alternatives().len() > 16 {
            return f(self, a, b);
        }
        self.each(a, &mut |p, x| p.each(b, &mut |p, y| f(p, x, y)))
    }

    /// An arithmetic result: a number beyond the range fails, and one
    /// below the least magnitude is zero (4.1). Names stand for the exact
    /// result and the number, so that terms do not grow with each
    /// operation.
    pub fn arithmetic(&mut self, exact: &str) -> (Term, Term) {
        let name = self.fresh_name("_");
        let (raw, v) = (symbol(&name, "raw"), symbol(&name, "n"));
        self.declare(&raw, "Real");
        self.declare(&v, "Real");
        self.axiom(term!("(= {raw} {exact})"));
        let tiny = term!("(and (< {raw} {TINY}) (> {raw} (- {TINY})))");
        self.axiom(term!("(= {v} (ite {tiny} 0.0 {raw}))"));
        self.flushed.insert(v.clone(), (tiny, raw.clone()));
        (in_range(&raw), v)
    }

    /// The floor of a number. Of an arithmetic result, it is taken of the
    /// exact result, under the condition that it is not zeroed, since Z3
    /// decides a floor of a conditional far worse than a conditional of
    /// floors.
    pub fn floor(&mut self, t: &Term) -> Term {
        let floor = match self.flushed.get(t) {
            Some((tiny, raw)) => format!("(ite {tiny} 0.0 (to_real (to_int {raw})))"),
            None => format!("(to_real (to_int {t}))"),
        };
        self.named(&floor)
    }

    /// A number a term computes that does not fail, named.
    pub fn named(&mut self, t: &str) -> Term {
        let name = self.fresh_name("_");
        let v = symbol(&name, "n");
        self.declare(&v, "Real");
        self.axiom(term!("(= {v} {t})"));
        v
    }

    /// Declare a function, once.
    pub fn declare_function(&mut self, name: &str, signature: &str) {
        let line = format!("(declare-fun {name} {signature})");
        self.decls.insert(name.into(), line);
    }

    /// Translate without keeping the crossings that are met.
    pub fn unrecorded<T>(&mut self, act: impl FnOnce(&mut Self) -> T) -> T {
        let met = self.obligations.len();
        let out = act(self);
        self.obligations.truncate(met);
        out
    }
}
