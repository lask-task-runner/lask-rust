//! Refinements proven (spec 4.7): where a value crosses into a refined
//! type, which are the value of an annotated declaration or binding, the
//! result of a function and an argument of a call of a declared function,
//! what the program knows of the value there is put to Z3, with the
//! predicate, in SMT-LIB 2.
//!
//! What is known is what holds whenever the crossing is reached: the
//! branch conditions that lead to it, that what was evaluated before it
//! did not fail, the predicates of the parameters in scope and of the
//! results of the functions called, and what arithmetic and the built-ins
//! of the predicate fragment compute. Anything else is a value about
//! which nothing is known. Numbers are exact decimals (4.1), so they are
//! reals, and `/`, which rounds, is a function about which little is
//! known but that it does not divide by zero.
//!
//! A crossing is then one of three, each told of the predicates it is
//! held to proved (`where`) and of those it is held to assumed
//! (`where!!`) apart:
//!
//! - proven: the predicate holds whenever it is reached, and nothing is
//!   said;
//! - refuted: the predicate holds on no way it is reached, which is an
//!   error of a proved one and an advisory of an assumed one;
//! - neither, which is an error of a proved one, with values under which
//!   the predicate fails when Z3 gives some, and nothing of an assumed
//!   one.
//!
//! The check at run time stays in every case: a proof is what the checker
//! says, not what the program relies on.

mod builtins;
mod contract;
mod judge;
mod obligation;
mod state;
mod translate;
mod value;

use lask_syntax::code::{AdvisoryCode, ErrorCode, Stage};
use lask_syntax::diagnostic::{Advisory, Diagnostic};
use lask_syntax::types::Refinement;

pub use judge::{Values, Verdict};

use crate::core::CoreKind;
use crate::elaborate::{CoreDecl, CoreProgram, is_template};
use judge::{Refutation, judge};
use obligation::{Obligation, quoted};
use state::{Env, Prover};

/// The errors and advisories of every crossing into a refined type in the
/// program.
pub fn prove_refinements(program: &CoreProgram) -> (Vec<Diagnostic>, Vec<Advisory>) {
    let (mut refuted, mut unproven, mut advisories) = (vec![], vec![], vec![]);
    for decl in program.decls.values().filter(|d| !is_template(d)) {
        for (ob, verdict, refutation) in judged(program, decl) {
            let span = ob.span.clone();
            match (verdict, ob.held) {
                (Verdict::Proven, _) => {}
                (Verdict::Refuted, Refinement::Proved) => {
                    let message = refuted_message(&ob, &refutation);
                    refuted.push(Diagnostic::new(
                        ErrorCode::TypeRefinement,
                        Stage::Static,
                        span,
                        message,
                    ));
                }
                (Verdict::Refuted, Refinement::Assumed) => {
                    let message = refuted_message(&ob, &refutation);
                    let code = AdvisoryCode::RefinementRefuted;
                    advisories.push(Advisory::new(code, span, message));
                }
                (verdict, Refinement::Proved) => {
                    let message = unproven_message(&ob, &verdict);
                    let code = ErrorCode::TypeRefinementUnproven;
                    unproven.push(Diagnostic::new(code, Stage::Static, span, message));
                }
                (_, Refinement::Assumed) => {}
            }
        }
    }
    refuted.append(&mut unproven);
    (refuted, advisories)
}

/// The verdict of each crossing of one declaration. An assumed predicate
/// that is not proven is given no values.
pub fn prove_decl(program: &CoreProgram, decl: &CoreDecl) -> Vec<Verdict> {
    let all = judged(program, decl).into_iter();
    all.map(|(_, verdict, _)| verdict).collect()
}

fn judged(program: &CoreProgram, decl: &CoreDecl) -> Vec<(Obligation, Verdict, Refutation)> {
    let mut prover = Prover::new(program);
    let env = Env::default();
    match &*decl.core.kind {
        CoreKind::Lambda(l) => prover.lambda(&env, decl.params.as_ref(), l),
        _ => {
            prover.expr(&env, &decl.core);
        }
    }
    let met = std::mem::take(&mut prover.obligations).into_iter();
    met.map(|ob| {
        let (verdict, refutation) = judge(&prover, &ob);
        (ob, verdict, refutation)
    })
    .collect()
}

/// `n is 1 and m is 2`, if any value is shown.
fn values_text(values: &Option<Values>) -> Option<String> {
    let values = values.as_ref().filter(|vs| !vs.is_empty())?;
    let each: Vec<String> = values.iter().map(|(n, v)| format!("{n} is {v}")).collect();
    Some(each.join(" and "))
}

fn refuted_message(ob: &Obligation, refutation: &Refutation) -> String {
    let predicates = if refutation.broken.is_empty() {
        ob.predicates.clone()
    } else {
        quoted(&refutation.broken)
    };
    let values = values_text(&refutation.values).map(|v| format!(", as when {v}"));
    format!(
        "{} can never satisfy {predicates}: the check at run time fails on every way it is reached{}",
        ob.what,
        values.unwrap_or_default()
    )
}

fn unproven_message(ob: &Obligation, verdict: &Verdict) -> String {
    let why = match verdict {
        Verdict::OutOfLimit => Some(" within the limit of the prover".into()),
        Verdict::Unproven(values) => values_text(values).map(|v| format!(": it does not when {v}")),
        _ => None,
    };
    let why = why.unwrap_or_default();
    format!(
        "{} is not proven to satisfy {}{why}",
        ob.what, ob.predicates
    )
}
