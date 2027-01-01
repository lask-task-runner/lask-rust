//! The checks of refinement types that need no run (spec 4.7): a constant
//! that only computes (10.11) and breaks the predicate it is held to, and
//! an argument that the command line gives (11.2).

use std::collections::BTreeSet;
use std::sync::Arc;

use lask_check::core::{Contract, Core, CoreKind, CoreStmt, Lambda, ParamCheck, VarRef};
use lask_check::elaborate::{CoreDecl, is_template};
use lask_eval::value::Value;
use lask_syntax::code::{AdvisoryCode, ErrorCode, Stage};
use lask_syntax::diagnostic::{Advisory, Diagnostic};
use lask_syntax::text::snake_to_kebab;
use lask_syntax::token::Name;
use lask_syntax::types::Refinement;

use crate::reach::{Reader, literal_of};

/// The parameters that a predicate may read, each with what gives it its
/// value.
type Given<'c> = Vec<(&'c Name, &'c Core)>;

/// Every constant of a program that only computes and breaks the contract
/// it is held to: a value or result checked against one, an argument of a
/// call of a declared function, and the default of a refined keyword
/// parameter. What is not static is left to the check at run time.
/// Breaking a predicate held proved (`where`) is an error, and one held
/// assumed (`where!!`) is advised on.
pub fn check_constants(reader: &Reader) -> (Vec<Diagnostic>, Vec<Advisory>) {
    let mut found = Found {
        reader,
        errors: Vec::new(),
        advisories: Vec::new(),
    };
    for decl in reader.decls().values().filter(|d| !is_template(d)) {
        for c in decl.core.universe() {
            found.check(c);
        }
    }
    (found.errors, found.advisories)
}

struct Found<'r> {
    reader: &'r Reader,
    errors: Vec<Diagnostic>,
    advisories: Vec<Advisory>,
}

fn parameter(lambda: &Lambda, check: &ParamCheck) -> String {
    let function = lambda.called.as_ref().unwrap_or(&lambda.name);
    format!("parameter '{}' of {function}", check.name)
}

fn lookup<'c>(kvs: &'c [(Name, Core)], name: &Name) -> Option<&'c Core> {
    kvs.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

impl Found<'_> {
    fn check(&mut self, c: &Core) {
        match &*c.kind {
            CoreKind::Check(v, contract, what) => self.value(&vec![], what, v, contract),
            CoreKind::Call(f, pos, kws) => {
                if let CoreKind::Var(VarRef::Top(key)) = &*f.kind
                    && let Some((_, lambda)) = self.reader.function(key)
                {
                    self.call(lambda, pos, kws);
                }
            }
            CoreKind::Lambda(lambda) => {
                let defaults = lambda.keywords.iter();
                let defaults: Given = defaults
                    .filter_map(|(k, d)| Some((k, d.as_ref()?)))
                    .collect();
                for check in &lambda.checks {
                    if let Some((_, default)) = defaults.iter().find(|(k, _)| **k == check.name) {
                        let what = format!("the default of {}", parameter(lambda, check));
                        self.value(&defaults, &what, default, &check.contract);
                    }
                }
            }
            _ => {}
        }
    }

    fn call(&mut self, lambda: &Lambda, pos: &[Core], kws: &[(Name, Core)]) {
        let argument = |x: &Name| {
            let at = lambda.positional.iter().position(|p| p == x);
            at.and_then(|i| pos.get(i)).or_else(|| lookup(kws, x))
        };
        let names = lambda.positional.iter();
        let names = names.chain(lambda.keywords.iter().map(|(k, _)| k));
        let given: Given = names.filter_map(|x| Some((x, argument(x)?))).collect();
        for check in &lambda.checks {
            if let Some(v) = argument(&check.name) {
                let what = parameter(lambda, check);
                self.value(&given, &what, v, &check.contract);
            }
            // The arguments past the positional parameters are the elements
            // of the variadic one.
            if lambda.variadic.as_ref() == Some(&check.name)
                && let Contract::Array(of_element) = &*check.contract
            {
                let rest = pos.iter().skip(lambda.positional.len());
                for (i, v) in rest.enumerate() {
                    let what = format!("{} at [{i}]", parameter(lambda, check));
                    self.value(&given, &what, v, of_element);
                }
            }
        }
    }

    fn value(&mut self, given: &Given, what: &str, v: &Core, contract: &Contract) {
        for held in contract.held() {
            let Some(contract) = contract.only_held(held) else {
                continue;
            };
            let Some(message) = broken(self.reader, given, what, v, contract) else {
                continue;
            };
            let span = v.span.clone();
            match held {
                Refinement::Proved => {
                    let code = ErrorCode::TypeRefinement;
                    let error = Diagnostic::new(code, Stage::Static, span, message);
                    if !self.errors.contains(&error) {
                        self.errors.push(error);
                    }
                }
                Refinement::Assumed => {
                    let advisory = Advisory::new(AdvisoryCode::RefinementRefuted, span, message);
                    if !self.advisories.contains(&advisory) {
                        self.advisories.push(advisory);
                    }
                }
            }
        }
    }
}

/// The arguments that the command line gives a function, checked against
/// the contracts of its refined parameters before anything runs: a message
/// for each that breaks its own. A predicate that reads a parameter the
/// command line leaves to its default is checked when the function is
/// called.
pub fn check_arguments(reader: &Reader, decl: &CoreDecl, given: &[(Name, Value)]) -> Vec<String> {
    let CoreKind::Lambda(lambda) = &*decl.core.kind else {
        return vec![];
    };
    let literals: Vec<(Name, Core)> = (given.iter())
        .filter_map(|(x, v)| Some((x.clone(), literal_of(v)?)))
        .collect();
    let given: Given = literals.iter().map(|(x, v)| (x, v)).collect();
    let message = |check: &ParamCheck| {
        let v = lookup(&literals, &check.name)?;
        let name = if lambda.positional.contains(&check.name) {
            format!("'{}'", check.name)
        } else {
            format!("--{}", snake_to_kebab(&check.name))
        };
        let what = format!("the argument {name}");
        let message = broken(reader, &given, &what, v, (*check.contract).clone())?;
        Some(if check.secret {
            let mut predicates: Vec<String> = Vec::new();
            for predicate in check.contract.predicates() {
                let quoted = format!("'{predicate}'");
                if !predicates.contains(&quoted) {
                    predicates.push(quoted);
                }
            }
            format!("{what} does not satisfy {}", predicates.join(" and "))
        } else {
            message
        })
    };
    lambda.checks.iter().filter_map(message).collect()
}

/// The message of the check of a value that only computes against a
/// contract, when it fails: none when it holds, or when the value or the
/// predicates are not static. What is given is evaluated only where a
/// predicate reads it.
fn broken(
    reader: &Reader,
    given: &Given,
    what: &str,
    v: &Core,
    contract: Contract,
) -> Option<String> {
    // No source program can write it (spec 7.6).
    let name: Name = "%value".into();
    let mut read = BTreeSet::new();
    reads(&contract, &mut read);
    let given = given.iter().filter(|(x, _)| read.contains(*x));
    let mut stmts: Vec<CoreStmt> = given
        .map(|(x, e)| CoreStmt::Bind((*x).clone(), (*e).clone()))
        .collect();
    stmts.push(CoreStmt::Bind(name.clone(), v.clone()));
    let then = |e: Core| {
        let mut stmts = stmts.clone();
        stmts.push(CoreStmt::Expr(e));
        v.with(CoreKind::Do(stmts))
    };
    let value = Core::local(&v.span, name);
    // The value has to be one, before it is checked.
    reader.static_value(&then(value.clone()))?;
    let check = CoreKind::Check(value, Arc::new(contract), what.into());
    let failure = reader.static_failure(&then(v.with(check)))?;
    if failure.code != Some(ErrorCode::RuntimeRefinement) {
        return None;
    }
    match &failure.error {
        Value::Record(fields) => match fields.get("message") {
            Some(Value::String(message)) => Some(message.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// The locals that the predicates of a contract read besides `it`.
fn reads<'c>(contract: &'c Contract, found: &mut BTreeSet<&'c Name>) {
    match contract {
        Contract::Where(p) => {
            for c in p.condition.universe() {
                match &*c.kind {
                    CoreKind::Var(VarRef::Local(x)) if **x != *"it" => {
                        found.insert(x);
                    }
                    _ => {}
                }
            }
            p.inner.iter().for_each(|k| reads(k, found));
        }
        Contract::Array(k) | Contract::Map(k) => reads(k, found),
        Contract::Record(fields) => fields.iter().for_each(|(_, k)| reads(k, found)),
        Contract::Union(members) => {
            for (_, k) in members {
                k.iter().for_each(|k| reads(k, found));
            }
        }
    }
}
