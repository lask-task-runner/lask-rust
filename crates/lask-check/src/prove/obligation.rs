//! Crossings into refined types, as what has to be proven of them.

use std::sync::Arc;

use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Refinement;

use super::state::{Env, Prover};
use super::value::{Sym, Term};
use crate::core::{Contract, Core, CoreKind};

/// A crossing into a refined type: where and what it is, what is known
/// there, and the check as a term.
pub struct Obligation {
    pub span: Span,
    pub what: String,
    /// The predicates, as a message names them.
    pub predicates: String,
    /// How the predicates the crossing is held to are held.
    pub held: Refinement,
    pub facts: Vec<Term>,
    /// None when the check is not one the prover can state, as that of
    /// every element of an array it knows nothing of.
    pub goal: Option<Term>,
    /// A goal that implies it, of a value `reduce` gives.
    pub inductive: Option<Term>,
    /// The goal of each predicate alone, as written, when there are more
    /// than one.
    pub parts: Vec<(Arc<str>, Term)>,
    /// The locals in scope, as terms and as they are shown.
    pub shown: Vec<(Term, String)>,
}

/// A value where it crosses into a refined type.
pub struct Crossing<'e> {
    pub env: &'e Env,
    /// Where the predicates are read: of a call, among the parameters of
    /// the function.
    pub within: &'e Env,
    pub span: Span,
    pub what: String,
    /// The condition under which the value is there.
    pub reached: Term,
    pub value: Sym,
    pub contract: Arc<Contract>,
}

/// Predicates as a message names them.
pub fn quoted<S: AsRef<str>>(predicates: &[S]) -> String {
    let quoted: Vec<String> = predicates
        .iter()
        .map(|p| format!("'{}'", p.as_ref()))
        .collect();
    quoted.join(" and ")
}

impl Prover<'_> {
    /// Record a crossing: one for the predicates of each way they are
    /// held, each with its goal.
    pub fn obligation(&mut self, crossing: Crossing) {
        let Crossing {
            env,
            within,
            span,
            what,
            reached,
            value,
            contract,
        } = crossing;
        for held in contract.held() {
            let mut place = within.clone();
            place.held = Some(held);
            let goal = self.goal(&place, &value, &contract);
            let mut predicates: Vec<Arc<str>> = Vec::new();
            for p in contract.predicates_held(held) {
                if !predicates.contains(&p) {
                    predicates.push(p);
                }
            }
            // The goal of each predicate alone, when there are more, so
            // that a refutation names only those it breaks.
            let mut parts = Vec::new();
            if predicates.len() > 1 {
                for p in &predicates {
                    place.only = Some(p.clone());
                    let goal = self.unrecorded(|prover| prover.goal(&place, &value, &contract));
                    parts.extend(goal.map(|g| (p.clone(), g)));
                }
            }
            let mut place = env.clone();
            place.held = Some(held);
            let inductive = self.induction(&place, &value, &contract);
            let mut shown = Vec::new();
            for (x, s) in env.shown.iter().rev() {
                show(x, s, &mut shown);
            }
            let path = env.path.iter().filter(|t| &***t != "true").cloned();
            let reached = Some(reached.clone()).filter(|t| &**t != "true");
            self.obligations.push(Obligation {
                span: span.clone(),
                what: what.clone(),
                predicates: quoted(&predicates),
                held,
                facts: reached.into_iter().chain(path).collect(),
                goal,
                inductive,
                parts,
                shown,
            });
        }
    }
}

/// The terms of a local, and of the fields of a record, as they are
/// shown.
fn show(name: &str, s: &Sym, out: &mut Vec<(Term, String)>) {
    match s {
        Sym::Number(t) | Sym::Text(t) | Sym::Bool(t) => out.push((t.clone(), name.into())),
        Sym::Record(fields) => {
            for (f, v) in fields.iter() {
                show(&format!("{name}.{f}"), v, out);
            }
        }
        _ => {}
    }
}

/// From a value to a part of it.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Element(usize),
    Field(Name),
}

/// Where a part is in a value, as the check at run time names it: ` at
/// [1].port`.
pub fn path_text(path: &[Step]) -> String {
    if path.is_empty() {
        return String::new();
    }
    let steps: String = path
        .iter()
        .map(|s| match s {
            Step::Element(i) => format!("[{i}]"),
            Step::Field(f) => format!(".{f}"),
        })
        .collect();
    format!(" at {}", steps.trim_start_matches('.'))
}

type Part = (Vec<Step>, Sym, Arc<Contract>);

/// The parts of a value a contract is checked on, each with where it is
/// in the value: the elements of an array literal and the fields of a
/// record literal, with their own contracts; the value itself for
/// anything else.
pub fn parts_of(s: &Sym, k: &Arc<Contract>) -> Vec<Part> {
    fn go(path: Vec<Step>, s: &Sym, k: &Arc<Contract>, out: &mut Vec<Part>) {
        let to = |step| [&path[..], &[step]].concat();
        match (&**k, s) {
            (Contract::Array(element), Sym::Array(_, Some(es))) => {
                for (i, x) in es.iter().enumerate() {
                    go(to(Step::Element(i)), x, element, out);
                }
            }
            (Contract::Record(fields), Sym::Record(_)) => {
                for (f, k) in fields {
                    if let Some(x) = s.field(f) {
                        go(to(Step::Field(f.clone())), x, k, out);
                    }
                }
            }
            _ => out.push((path, s.clone(), k.clone())),
        }
    }
    let mut out = Vec::new();
    go(vec![], s, k, &mut out);
    out
}

/// The parts of a value that are crossings, the value as written given: a
/// part written as a `cast`, or inside one, is the program's own word
/// that it is checked when it runs (15.8), and is not one.
pub fn crossing_parts(c: &Core, s: &Sym, k: &Arc<Contract>) -> Vec<Part> {
    let mut parts = parts_of(s, k);
    parts.retain(|(path, _, _)| !is_cast(path, c));
    parts
}

/// Whether an expression is a cast at some point of a path, as far as it
/// is written out as array and record literals.
fn is_cast(path: &[Step], c: &Core) -> bool {
    match (&*c.kind, path.split_first()) {
        (CoreKind::Cast(..), _) => true,
        (CoreKind::Array(es), Some((Step::Element(i), rest))) => {
            es.get(*i).is_some_and(|e| is_cast(rest, e))
        }
        (CoreKind::Record(fields), Some((Step::Field(f), rest))) => {
            let field = fields.iter().find(|(n, _)| n == f);
            field.is_some_and(|(_, e)| is_cast(rest, e))
        }
        _ => false,
    }
}
