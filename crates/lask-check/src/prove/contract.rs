//! What is known of values by the contracts they satisfy, and contracts
//! as goals.

use std::rc::Rc;
use std::sync::Arc;

use lask_syntax::types::Type;

use super::state::{Env, Prover};
use super::translate::Given;
use super::value::{Range, Sym, Term, conj, implies, term, yes};
use crate::core::Contract;

fn same(a: &Arc<Contract>, b: &Arc<Contract>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

/// A contract and those of the types it refines.
fn within(k: &Arc<Contract>) -> Vec<&Arc<Contract>> {
    let mut out = vec![k];
    while let Contract::Where(p) = &***out.last().expect("never empty")
        && let Some(inner) = &p.inner
    {
        out.push(inner);
    }
    out
}

fn is_of_type(s: &Sym, t: &Type) -> bool {
    matches!(
        (t, s),
        (Type::Number, Sym::Number(_))
            | (Type::String, Sym::Text(_))
            | (Type::Bool, Sym::Bool(_))
            | (Type::Null, Sym::Null)
            | (Type::Array(_), Sym::Array(..))
    )
}

impl<'a> Prover<'a> {
    fn known_of(&self, s: &Sym) -> &[Arc<Contract>] {
        let (Sym::Unknown(name) | Sym::Array(name, _)) = s else {
            return &[];
        };
        self.known.get(name).map_or(&[], |ks| ks)
    }

    /// The contract that one among those known, or the types they refine,
    /// gives by `part`.
    fn known_part(
        &self,
        s: &Sym,
        part: fn(&Contract) -> Option<&Arc<Contract>>,
    ) -> Option<Arc<Contract>> {
        let all = self.known_of(s).iter().flat_map(within);
        all.filter_map(|k| part(k)).next().cloned()
    }

    /// The contract every element of an array is known to satisfy.
    pub fn element_contract(&self, s: &Sym) -> Option<Arc<Contract>> {
        let of_array = matches!(s, Sym::Array(..));
        of_array.then(|| {
            self.known_part(s, |k| match k {
                Contract::Array(e) => Some(e),
                _ => None,
            })
        })?
    }

    /// The contract every value of a map is known to satisfy.
    pub fn map_value_contract(&self, s: &Sym) -> Option<Arc<Contract>> {
        let of_map = matches!(s, Sym::Unknown(_));
        of_map.then(|| {
            self.known_part(s, |k| match k {
                Contract::Map(v) => Some(v),
                _ => None,
            })
        })?
    }

    /// Record that a value of unknown sort satisfies a contract.
    pub fn know(&mut self, s: &Sym, k: &Arc<Contract>) {
        let name = match s {
            Sym::Unknown(name) => name,
            // The size of an array written out is a literal, which says
            // nothing of the array.
            Sym::Array(size, _) if size.starts_with('|') => size,
            _ => return,
        };
        let known = self.known.entry(name.clone()).or_default();
        known.insert(0, k.clone());
    }

    /// What is known of a value that satisfies a contract: it is recorded
    /// as satisfying it, and what can be stated of it is given, its parts
    /// that cannot standing for what is known of them.
    pub fn fact(&mut self, env: &Env, s: &Sym, k: &Arc<Contract>) -> Option<Term> {
        self.know(s, k);
        match s {
            Sym::Cases(_) => self.goal(env, s, k),
            _ => self.goal_of_one(env, s, k),
        }
    }

    /// That a value satisfies a contract: that each predicate is
    /// evaluated without failing, and holds. Nothing when it is not one
    /// the prover can state.
    pub fn goal(&mut self, env: &Env, s: &Sym, k: &Arc<Contract>) -> Option<Term> {
        if self.known_of(s).iter().any(|known| same(known, k)) {
            return Some(yes());
        }
        let Sym::Cases(cs) = s else {
            return self.goal_of_one(env, s, k);
        };
        let goals: Vec<Option<Term>> = cs
            .iter()
            .map(|(g, x)| Some(implies(g, &self.goal(env, x, k)?)))
            .collect();
        goals.into_iter().collect::<Option<Vec<_>>>().map(conj)
    }

    /// The goal of each of some values, together.
    fn goal_of_all<'s>(
        &mut self,
        env: &Env,
        of: impl IntoIterator<Item = (&'s Sym, &'s Arc<Contract>)>,
    ) -> Option<Term> {
        let of = of.into_iter();
        let goals: Vec<Option<Term>> = of.map(|(x, k)| self.goal(env, x, k)).collect();
        goals.into_iter().collect::<Option<Vec<_>>>().map(conj)
    }

    /// The goal of a value that is not one of alternatives.
    fn goal_of_one(&mut self, env: &Env, s: &Sym, k: &Arc<Contract>) -> Option<Term> {
        let inner_goal = |p: &mut Self, inner: &Option<Arc<Contract>>| match inner {
            Some(inner) => p.goal(env, s, inner),
            None => Some(yes()),
        };
        match &**k {
            Contract::Where(p)
                if env.held.is_some_and(|h| h != p.held)
                    || env.only.as_ref().is_some_and(|only| *only != p.text) =>
            {
                inner_goal(self, &p.inner)
            }
            Contract::Where(p) => {
                let (ok, v) = self.expr(&env.with("it", s.clone()), &p.condition);
                let holds = self.as_bool(&v);
                let rest = inner_goal(self, &p.inner);
                Some(conj([ok, holds?, rest?]))
            }
            Contract::Array(element) => match s {
                Sym::Array(_, Some(es)) => self.goal_of_all(env, es.iter().map(|x| (x, element))),
                Sym::Array(n, None) => {
                    if self.element_contract(s).is_some_and(|e| same(&e, element)) {
                        return Some(yes());
                    }
                    if let Some((given, x)) = self.elements.get(n).cloned() {
                        // Of every element, which an empty array has none
                        // of: so that it is refuted only when one is
                        // there to break it.
                        let goal = self.goal(env, &x, element)?;
                        return Some(term!("(or (= {n} 0) {})", implies(&given, &goal)));
                    }
                    // Every element is one of the arrays it is made of.
                    let parts = self.parts.get(n).cloned()?;
                    self.goal_of_all(env, parts.iter().map(|x| (x, k)))
                }
                _ => None,
            },
            Contract::Record(fields) => match s {
                Sym::Record(_) => {
                    let given = fields.iter().filter_map(|(f, k)| Some((s.field(f)?, k)));
                    self.goal_of_all(env, given)
                }
                _ => None,
            },
            Contract::Union(members) => {
                let mut of_its_type = members.iter().filter(|(t, _)| is_of_type(s, t));
                match (of_its_type.next(), of_its_type.next()) {
                    (Some((_, member)), None) => inner_goal(self, member),
                    _ => None,
                }
            }
            Contract::Map(_) => None,
        }
    }

    /// That a contract holds of what `reduce` gives, by induction over
    /// the elements: of the initial value, and of what the function gives
    /// of any value that satisfies it and any element, as every element
    /// is known to be. Nothing of any other value.
    pub fn induction(&mut self, env: &Env, s: &Sym, k: &Arc<Contract>) -> Option<Term> {
        let (Sym::Number(t) | Sym::Text(t)) = s else {
            return None;
        };
        let reduction = self.reductions.get(t)?.clone();
        self.unrecorded(|p| {
            let so_far = p.like(&reduction.initial);
            let element = reduction.range.map_or(Given::Nothing, Given::In);
            let step = p.apply(
                &reduction.env,
                None,
                &reduction.function,
                &[None, reduction.element],
                &[Given::Value(so_far.clone()), element],
            );
            let held = p.fact(env, &so_far, k);
            let base = p.goal(env, &reduction.initial, k);
            let (ok, result) = step.body;
            let kept = p.goal(env, &result, k);
            let hypothesis = conj([held.unwrap_or_else(yes), step.given, ok]);
            Some(conj([base?, implies(&hypothesis, &kept?)]))
        })
    }

    /// An array of elements of the arrays given, of a size so related to
    /// theirs: what is known of every element of each of them is of every
    /// element of it, and so is the element an iteration or `range` built
    /// them of, when there is one array.
    pub fn array_of_parts(
        &mut self,
        xs: &[Sym],
        related: impl FnOnce(&[Term], &Term) -> Term,
    ) -> Sym {
        let sizes: Option<Vec<Term>> = xs
            .iter()
            .map(|x| match x {
                Sym::Array(n, _) => Some(n.clone()),
                _ => None,
            })
            .collect();
        let Some(sizes) = sizes else {
            return self.fresh();
        };
        let m = self.fresh_size();
        self.axiom(related(&sizes, &m));
        let of_elements = |n: &Term| -> Vec<Arc<Contract>> {
            let known = self.known.get(n).into_iter().flatten().flat_map(within);
            known
                .filter(|k| matches!(&***k, Contract::Array(_)))
                .cloned()
                .collect()
        };
        let mut all = sizes.iter().map(of_elements);
        let first = all.next().unwrap_or_default();
        let others: Vec<_> = all.collect();
        let mut common: Vec<Arc<Contract>> = Vec::new();
        for k in first {
            let of_each = others.iter().all(|ks| ks.iter().any(|o| same(o, &k)));
            if of_each && !common.iter().any(|c| same(c, &k)) {
                common.push(k);
            }
        }
        if !common.is_empty() {
            self.known.insert(m.clone(), common);
        }
        if let [n] = &sizes[..] {
            if let Some(element) = self.elements.get(n).cloned() {
                self.elements.insert(m.clone(), element);
            }
            if let Some(range) = self.ranges.get(n).cloned() {
                self.ranges.insert(m.clone(), range);
            }
        }
        self.parts.insert(m.clone(), xs.to_vec());
        Sym::Array(m, None)
    }

    /// The range an array is, or is made of elements of.
    pub fn range_of(&self, s: &Sym) -> Option<Range> {
        match s {
            Sym::Array(n, _) => self.ranges.get(n).cloned(),
            _ => None,
        }
    }

    /// An array an iteration over one of size `n` builds: its size so
    /// related to `n`, and an element of it, under the condition that it
    /// is one.
    pub fn built(&mut self, relation: &str, n: &Term, given: Term, element: Sym) -> Sym {
        let m = self.fresh_size();
        self.axiom(Rc::from(format!("({relation} {m} {n})")));
        self.elements.insert(m.clone(), (given, element));
        Sym::Array(m, None)
    }
}
