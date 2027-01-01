//! Inference of the types of parameters written without one (spec 4.3):
//! the inference variables, the uses that constrain them, and matching
//! a signature against the types of a call (4.4).

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::ast::{Expr, ExprKind, Param, ParamKind};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, ClassRef, NamedBound, Type, orderable_key};

use super::class_env::{match_head, same_shape};
use super::state::{Elab, InferVar, Res, Scope, diag, fail, has_infer, is_infer_var};
use crate::resolve::Key;

/// The types put in for type variables.
pub(crate) type Subst = BTreeMap<Name, Type>;

impl Elab<'_> {
    /// Whether a check is finding the types of parameters right now.
    fn inferring(&self) -> bool {
        !self.st.infer.is_empty()
    }

    /// A new inference variable for a part of the type of a parameter.
    pub fn new_infer_var(&mut self, origin: &Name) -> Type {
        let serial = self.st.infer_next;
        self.st.infer_next += 1;
        let name: Name = format!("?{origin}%{serial}").into();
        let var = InferVar {
            origin: origin.clone(),
            serial,
            shape: None,
            uppers: vec![],
            bounds: vec![],
            lowers: vec![],
            dispatch: None,
        };
        Arc::make_mut(&mut self.st.infer).insert(name.clone(), var);
        Type::Var(name)
    }

    /// A type with the shapes found so far put in for their variables.
    pub fn zonk(&self, t: &Type) -> Type {
        fn go(elab: &Elab, depth: usize, t: &Type) -> Type {
            if depth > 64 {
                return t.clone();
            }
            match t {
                Type::Var(v) => match elab.st.infer.get(v).and_then(|i| i.shape.as_ref()) {
                    Some(shape) => go(elab, depth + 1, shape),
                    None => t.clone(),
                },
                t => t.map_parts(|p| go(elab, depth, p)),
            }
        }
        if self.inferring() {
            go(self, 0, t)
        } else {
            t.clone()
        }
    }

    /// The inference variable a type is, when it is one without a shape.
    pub fn open_var(&self, t: &Type) -> Option<Name> {
        match self.zonk(t) {
            Type::Var(v) if is_infer_var(&v) && self.st.infer.contains_key(&v) => Some(v),
            _ => None,
        }
    }

    pub fn infer_var(&mut self, var: &Name) -> Option<&mut InferVar> {
        Arc::make_mut(&mut self.st.infer).get_mut(var)
    }

    /// The parameter an inference variable is for.
    pub fn origin_of(&self, var: &Name) -> Name {
        self.st.infer.get(var).map_or(var, |i| &i.origin).clone()
    }

    pub fn add_use(&mut self, span: &Span, var: &Name, at: Type) {
        if let Some(i) = self.infer_var(var) {
            i.uppers.push((span.clone(), at));
        }
    }

    /// A value of a type is put where the variable is. `null` joins with
    /// any type, and says nothing of it.
    fn add_lower(&mut self, var: &Name, t: Type) {
        if t != Type::Null
            && !has_infer(&t)
            && let Some(i) = self.infer_var(var)
            && !i.lowers.contains(&t)
        {
            i.lowers.push(t);
        }
    }

    pub fn add_bound(&mut self, var: &Name, bound: Bound) {
        if let Some(i) = self.infer_var(var)
            && !i.bounds.contains(&bound)
        {
            i.bounds.push(bound);
        }
    }

    /// The variable is the scrutinee of a case with type heads: a use at
    /// `Any`, and its type is to be one that can be dispatched on.
    pub fn add_dispatch(&mut self, span: &Span, var: &Name) {
        self.add_use(span, var, Type::Any);
        if let Some(i) = self.infer_var(var) {
            i.dispatch.get_or_insert_with(|| span.clone());
        }
    }

    /// Give an open variable a shape. The uses it had are uses of the
    /// shape now, and a variable it is made the same as takes its
    /// bounds.
    pub fn refine_var(&mut self, scope: &Scope, var: &Name, shape: &Type) {
        let shape = self.zonk(shape);
        if shape.vars().contains(var) {
            return;
        }
        let Some(i) = self.infer_var(var).filter(|i| i.shape.is_none()) else {
            return;
        };
        let before = i.clone();
        i.shape = Some(shape.clone());
        i.uppers.clear();
        i.bounds.clear();
        i.lowers.clear();
        for (span, at) in &before.uppers {
            self.constrain(scope, span, &shape, at);
        }
        if let Some(w) = self.open_var(&shape) {
            for bound in before.bounds {
                self.add_bound(&w, bound);
            }
            for lower in before.lowers {
                self.add_lower(&w, lower);
            }
            if let (Some(span), Some(i)) = (before.dispatch, self.infer_var(&w)) {
                i.dispatch.get_or_insert(span);
            }
        }
    }

    /// Conformance (spec 4.4) that, while parameter types are inferred,
    /// takes a value whose type is still to be found as used at the type
    /// it is placed at. Where the answer depends on what is not known
    /// yet, it is yes: the check made with the inferred types decides.
    pub fn conforms(&mut self, scope: &Scope, span: &Span, t: &Type, to: &Type) -> bool {
        if self.inferring() {
            self.constrain(scope, span, t, to)
        } else {
            scope.conforms(t, to)
        }
    }

    pub fn constrain(&mut self, scope: &Scope, span: &Span, t: &Type, to: &Type) -> bool {
        let (t, to) = (self.zonk(t), self.zonk(to));
        if scope.conforms(&t, &to) {
            return true;
        }
        if !has_infer(&t) && !has_infer(&to) {
            return false;
        }
        match (self.open_var(&t), self.open_var(&to)) {
            (Some(v), Some(w)) => {
                if v != w {
                    self.refine_var(scope, &v, &Type::Var(w));
                }
                true
            }
            (Some(v), None) => {
                if has_infer(&to) {
                    self.refine_var(scope, &v, &to);
                } else {
                    self.add_use(span, &v, to);
                }
                true
            }
            // A value placed where the type of a parameter is says what
            // may be passed, not what the parameter is, unless nothing
            // else does.
            (None, Some(w)) => {
                self.add_lower(&w, t);
                true
            }
            (None, None) => self.constrain_parts(scope, span, &t, &to),
        }
    }

    fn constrain_parts(&mut self, scope: &Scope, span: &Span, t: &Type, to: &Type) -> bool {
        if let Type::Union(members) = t {
            // Every member is looked at, for what each says.
            return members
                .iter()
                .fold(true, |ok, m| self.constrain(scope, span, m, to) && ok);
        }
        if let Some(parts) = same_shape(t, to) {
            return parts.into_iter().fold(true, |ok, (x, y)| {
                let there = self.constrain(scope, span, x, y);
                let back = self.constrain(scope, span, y, x);
                there && back && ok
            });
        }
        let built = matches!(
            t,
            Type::Array(_) | Type::Map(..) | Type::Async(_) | Type::Record(_) | Type::Fun(..)
        );
        let same_head =
            |u: &&Type| built && std::mem::discriminant(t) == std::mem::discriminant(*u);
        match to {
            Type::Union(members) => {
                let alike: Vec<&Type> = members.iter().filter(same_head).collect();
                match alike[..] {
                    [one] => self.constrain(scope, span, t, one),
                    _ => has_infer(t),
                }
            }
            _ => false,
        }
    }

    /// A named predicate (spec 4.4), where a value whose type is still
    /// to be found is taken as needing it.
    pub fn holds(&mut self, scope: &Scope, named: NamedBound, t: &Type) -> bool {
        let module = self.current_module();
        if !self.inferring() {
            return self.holds_at(scope, &module, named, t);
        }
        let t = self.zonk(t);
        let open: Vec<Name> = t
            .vars()
            .into_iter()
            .filter(|v| self.open_var(&Type::Var(v.clone())).is_some())
            .collect();
        let bound_of = |v: &str| {
            if open.iter().any(|o| &**o == v) {
                Some(Bound::Named(named))
            } else {
                scope.bound_of(v)
            }
        };
        if named.admits(&bound_of, &t) || self.holds_at(scope, &module, named, &t) {
            for v in &open {
                self.add_bound(v, Bound::Named(named));
            }
            return true;
        }
        named == NamedBound::Orderable
            && has_infer(&t)
            && self.reduce_by_instance(scope, &orderable_key(), &t) == Some(true)
    }

    /// Whether a type satisfies a bound, with what is not known yet as
    /// in [`Elab::holds`] and [`Elab::conforms`].
    pub fn satisfies(&mut self, scope: &Scope, span: &Span, bound: &Bound, t: &Type) -> bool {
        match bound {
            Bound::Named(n) => self.holds(scope, *n, t),
            Bound::Type(u) => self.conforms(scope, span, t, u),
            Bound::Class(c) => self.has_class(scope, c, t),
            Bound::All(bs) => bs
                .iter()
                .fold(true, |ok, b| self.satisfies(scope, span, b, t) && ok),
        }
    }

    fn has_class(&mut self, scope: &Scope, class: &Arc<ClassRef>, t: &Type) -> bool {
        let module = self.current_module();
        let t = self.zonk(t);
        if self.inferring() {
            if let Some(v) = self.open_var(&t) {
                self.add_bound(&v, Bound::Class(class.clone()));
                return true;
            }
            if has_infer(&t) {
                // Left to the check made with the inferred types.
                return self
                    .reduce_by_instance(scope, &class.key, &t)
                    .unwrap_or(true);
            }
        }
        self.class_holds(scope, &module, class, &t)
    }

    /// A type found only in part, which the type of one parametric
    /// instance matches (spec 4.6): it has the class when the parts that
    /// the parameters of the instance stand for satisfy their bounds.
    /// Nothing when no instance in effect matches it yet.
    fn reduce_by_instance(&mut self, scope: &Scope, class: &Key, t: &Type) -> Option<bool> {
        let module = self.current_module();
        let mut matching = self
            .classes
            .instances
            .iter()
            .filter(|i| {
                i.class == *class && !i.params.is_empty() && self.in_effect(&i.module, &module)
            })
            .filter_map(|i| {
                let vars: Vec<Name> = i.params.iter().map(|(v, _)| v.clone()).collect();
                Some((i.clone(), match_head(&vars, &i.head, t)?))
            });
        let (instance, matched) = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        drop(matching);
        let mut ok = true;
        for (v, bound) in &instance.params {
            if let Some(b) = bound {
                let taken = matched.get(v).unwrap_or(&Type::Any);
                ok &= self.satisfies(scope, &Span::NONE, b, taken);
            }
        }
        Some(ok)
    }

    /// Match the type of a parameter against that of its argument, for
    /// the type variables of the callee (spec 4.4). An argument whose
    /// type is still to be found takes the shape the parameter gives it:
    /// an `Array<T>` parameter makes it an array of something still to
    /// be found in turn.
    pub fn unify(
        &mut self,
        scope: &Scope,
        span: &Span,
        pattern: &Type,
        actual: &Type,
        subst: &mut Subst,
    ) -> Res<()> {
        if !self.inferring() || !(has_infer(pattern) || has_infer(actual)) {
            return unify_or_fail(span, pattern, actual, subst);
        }
        let (p, a) = (self.zonk(pattern), self.zonk(actual));
        if let Type::Var(v) = &p {
            if is_infer_var(v) {
                return Ok(());
            }
            let Some(bound) = subst.get(v) else {
                subst.insert(v.clone(), a);
                return Ok(());
            };
            let bound = self.zonk(bound);
            if bound == a || self.constrain(scope, span, &a, &bound) {
                return Ok(());
            }
            return unify_or_fail(span, &p, &a, subst);
        }
        if let Some(w) = self.open_var(&a) {
            if callee_vars(scope, &p).is_empty() {
                self.constrain(scope, span, &a, &p);
                return Ok(());
            }
            if let Type::Union(members) = &p {
                for m in members.iter() {
                    if let Type::Var(u) = m {
                        subst.entry(u.clone()).or_insert_with(|| a.clone());
                    }
                }
                return Ok(());
            }
            let origin = self.origin_of(&w);
            let shape = self.fresh_shape(&origin, &p);
            self.refine_var(scope, &w, &shape);
            return self.unify(scope, span, &p, &shape, subst);
        }
        let parts = match (&p, &a) {
            // Here a field may be optional on one side.
            (Type::Record(f), Type::Record(g)) if f.keys().eq(g.keys()) => {
                Some(p.parts().into_iter().zip(a.parts()).collect())
            }
            _ => same_shape(&p, &a),
        };
        match parts {
            Some(parts) => {
                for (x, y) in parts {
                    self.unify(scope, span, x, y, subst)?;
                }
                Ok(())
            }
            None if has_infer(&p) || has_infer(&a) => Ok(()),
            None => unify_or_fail(span, &p, &a, subst),
        }
    }

    /// The shape of a pattern, with a new variable for each of its own.
    fn fresh_shape(&mut self, origin: &Name, pattern: &Type) -> Type {
        match pattern {
            Type::Var(_) => self.new_infer_var(origin),
            Type::Union(_) => pattern.clone(),
            t => t.map_parts(|p| self.fresh_shape(origin, p)),
        }
    }

    /// Give a value whose type is still to be found the shape its use
    /// needs: an array is iterated over, a handle awaited.
    pub fn shape_as(&mut self, scope: &Scope, t: &Type, of: fn(Type) -> Type) -> Type {
        let Some(v) = self.open_var(t) else {
            return self.zonk(t);
        };
        let origin = self.origin_of(&v);
        let shape = of(self.new_infer_var(&origin));
        self.refine_var(scope, &v, &shape);
        shape
    }

    /// A field access, an index or a call does not say what the whole
    /// type of a value still to be found is.
    pub fn need_type(&self, code: ErrorCode, span: &Span, what: &str, t: &Type) -> Res<()> {
        let Some(v) = self.open_var(t) else {
            return Ok(());
        };
        let origin = self.origin_of(&v);
        fail(
            code,
            span,
            format!(
                "{what} does not say what the whole type of '{origin}' is; annotate the parameter"
            ),
        )
    }
}

/// The type variables of a callee in a pattern: those that are neither
/// inferred nor the type parameters in scope.
pub(crate) fn callee_vars(scope: &Scope, pattern: &Type) -> Vec<Name> {
    let mut vars = pattern.vars();
    vars.retain(|v| !is_infer_var(v) && !scope.type_vars.contains(v));
    vars
}

/// The greatest type that conforms to both (spec 4.3): the one a caller
/// can pass the most values of.
pub(crate) fn meet(scope: &Scope, a: &Type, b: &Type) -> Option<Type> {
    if scope.conforms(a, b) {
        return Some(a.clone());
    }
    if scope.conforms(b, a) {
        return Some(b.clone());
    }
    let members: Vec<Type> = match (a, b) {
        (Type::Union(ms), _) => ms.iter().filter_map(|m| meet(scope, m, b)).collect(),
        (_, Type::Union(ms)) => ms.iter().filter_map(|m| meet(scope, a, m)).collect(),
        _ => vec![],
    };
    (!members.is_empty()).then(|| Type::union(members))
}

/// Whether the type of a parameter is inferred (spec 4.3). A keyword
/// parameter with a default takes the type of the default.
pub(crate) fn needs_inference(p: &Param) -> bool {
    p.ty.is_none() && !matches!(p.kind, ParamKind::Keyword(Some(_)))
}

/// A literal with nothing in it, whose type is the one its position
/// gives it (spec 4.3), when something gives one.
pub(crate) fn is_empty_literal(e: &Expr) -> bool {
    match &*e.kind {
        ExprKind::Array(items) => items.is_empty(),
        ExprKind::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// Match a pattern against a type, giving what its variables stand for,
/// or why they cannot.
pub(crate) fn match_types(pattern: &Type, actual: &Type, subst: &mut Subst) -> Result<(), String> {
    if let Type::Var(v) = pattern {
        return match subst.get(v) {
            Some(bound) if bound == actual => Ok(()),
            Some(bound) => Err(format!(
                "type variable {v} bound to both {bound} and {actual}"
            )),
            None => {
                subst.insert(v.clone(), actual.clone());
                Ok(())
            }
        };
    }
    if let Some(parts) = same_shape(pattern, actual) {
        return parts
            .into_iter()
            .try_for_each(|(p, a)| match_types(p, a, subst));
    }
    // Without the members the two share, a union may leave one variable
    // facing one type.
    if let (Type::Union(ps), Type::Union(ts)) = (pattern, actual) {
        let own = |xs: &[Type], ys: &[Type]| -> Vec<Type> {
            xs.iter().filter(|x| !ys.contains(x)).cloned().collect()
        };
        match (&own(ps, ts)[..], &own(ts, ps)[..]) {
            ([], []) => return Ok(()),
            ([p], [t]) => return match_types(p, t, subst),
            _ => {}
        }
    }
    if pattern == actual {
        Ok(())
    } else {
        Err(format!("{pattern} does not match {actual}"))
    }
}

fn unify_or_fail(span: &Span, pattern: &Type, actual: &Type, subst: &mut Subst) -> Res<()> {
    let before = subst.clone();
    match_types(pattern, actual, subst).map_err(|why| {
        let expected = written(&pattern.substitute(&before));
        let message = format!("type mismatch: {}", why.replace('#', ""));
        diag(ErrorCode::TypeMismatch, span, message)
            .expected_actual(expected, actual.to_string())
            .into()
    })
}

/// A type of a signature as the source writes it, without the mark that
/// keeps the type variables of a callee apart from those of the caller.
pub(crate) fn written(t: &Type) -> String {
    t.to_string().replace('#', "")
}
