//! Top-level declarations: as a reference sees them (spec 7.5), and
//! their elaboration, which happens when one is first needed.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::ast::{Decl, DeclKind, Expr, ExprKind, FunctionDecl, Param, ParamKind, SType};
use lask_syntax::ast::{STypeKind, TypeParam, ValueDecl};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, Type};

use super::infer::needs_inference;
use super::state::{Elab, Failure, Res, Scope, TypeVars, bound_map, diag, fail, mismatch};
use super::types::checked;
use super::{CoreDecl, StaticParams};
use crate::core::Core;
use crate::resolve::Key;

/// A declaration that a function can be called by.
struct Header<'d> {
    type_params: &'d [TypeParam],
    params: &'d [Param],
    result: Option<&'d SType>,
}

/// The header of a function declaration, or of the lambda a binding is
/// (spec 6.1).
fn header(decl: &Decl) -> Option<Header<'_>> {
    match &decl.kind {
        DeclKind::Function(f) => Some(Header {
            type_params: &f.type_params,
            params: &f.params,
            result: f.result.as_ref(),
        }),
        DeclKind::Value(ValueDecl { body, .. }) => match &*body.kind {
            ExprKind::Lambda(l) => Some(Header {
                type_params: &l.type_params,
                params: &l.params,
                result: l.result.as_ref(),
            }),
            _ => None,
        },
        _ => None,
    }
}

/// The type an annotated binding is given.
fn annotation(decl: &Decl) -> Option<&SType> {
    match &decl.kind {
        DeclKind::Value(v) => v.ty.as_ref(),
        _ => None,
    }
}

pub(crate) fn written_params(decl: &Decl) -> Option<&[Param]> {
    header(decl).map(|h| h.params)
}

impl Elab<'_> {
    /// The declaration a key names: as checked with the types inferred
    /// for its parameters, a method of an instance or of a class, or one
    /// of a module.
    pub fn decl_of(&self, key: &Key) -> Option<Arc<Decl>> {
        if let Some(d) = self.st.overrides.get(key) {
            return Some(d.clone());
        }
        if let Some(d) = self.classes.methods.get(key) {
            return Some(d.clone());
        }
        if let Some((_, d)) = self.method_decl(key) {
            return Some(Arc::new(d));
        }
        let found = self.decls_of(&key.0).iter().find(|d| match &d.kind {
            DeclKind::Value(v) => v.name == key.1,
            DeclKind::Function(f) => f.name == key.1,
            _ => false,
        });
        found.map(|d| Arc::new(d.clone()))
    }

    pub fn decl_type(&mut self, key: &Key) -> Res<Type> {
        Ok(self.decl_type_bounds(key)?.1)
    }

    /// The type of a declaration, elaborated if it is not yet, and the
    /// bounds of its type parameters. One that refers to itself has the
    /// type its annotations give it.
    pub fn decl_type_bounds(&mut self, key: &Key) -> Res<(BTreeMap<Name, Bound>, Type)> {
        if !self.st.decls.contains_key(key) && self.st.current.contains(key) {
            let (vars, t) = self.header_type(key)?;
            return Ok((bound_map(&vars), t));
        }
        let d = self.demand_or_stand_in(key)?;
        Ok((d.bounds.clone(), d.ty.clone()))
    }

    /// The type of a declaration by its annotations alone.
    pub fn header_type(&mut self, key: &Key) -> Res<(TypeVars, Type)> {
        let Some(decl) = self.decl_of(key) else {
            return Err(self.missing(format!("declaration {}", key.1)));
        };
        self.cycle_is_annotated(key, &decl.span)?;
        let scope = Scope::of(&key.0);
        if let Some(t) = annotation(&decl) {
            return Ok((vec![], self.type_of(&scope, t)?));
        }
        let Some(Header {
            type_params,
            params,
            result: Some(result),
        }) = header(&decl)
        else {
            return fail(
                ErrorCode::TypeMismatch,
                &decl.span,
                format!(
                    "recursive declaration '{}' needs a return type annotation",
                    key.1
                ),
            );
        };
        let vars = self.type_vars_of(&scope, type_params)?;
        let scope = scope.with_type_vars(&vars);
        let params = self.header_types(&scope, params)?;
        let result = self.type_of(&scope, result)?;
        Ok((vars, Type::fun(params, result)))
    }

    /// A declaration reached again through others: each of the cycle has
    /// the types of its parameters written (spec 4.3), since what one is
    /// called with there would not be checked against the types its body
    /// is still to give them.
    fn cycle_is_annotated(&self, key: &Key, span: &Span) -> Res<()> {
        let inner: Vec<&Key> = self
            .st
            .current
            .iter()
            .rev()
            .take_while(|k| *k != key)
            .collect();
        if inner.is_empty() {
            return Ok(());
        }
        let uninferred = inner.iter().copied().chain([key]).find(|k| {
            self.decl_of(k)
                .as_deref()
                .and_then(written_params)
                .is_some_and(|ps| ps.iter().any(needs_inference))
        });
        let Some((_, name)) = uninferred else {
            return Ok(());
        };
        let cycle: Vec<&str> = std::iter::once(key)
            .chain(inner.iter().rev().copied())
            .chain([key])
            .map(|(_, n)| &**n)
            .collect();
        fail(
            ErrorCode::TypeMismatch,
            span,
            format!(
                "'{name}' is in a cycle of calls ({}), so its parameters' types cannot be inferred from its body; annotate them",
                cycle.join(" -> ")
            ),
        )
    }

    /// The types of the positional parameters, the variadic one's among
    /// them, by their annotations.
    pub fn header_types(&mut self, scope: &Scope, params: &[Param]) -> Res<Vec<Type>> {
        let mut types = Vec::new();
        for p in params {
            types.push(match (&p.kind, &p.ty) {
                (ParamKind::Keyword(_), _) => continue,
                (_, Some(t)) => self.type_of(scope, t)?,
                (ParamKind::Variadic, None) => Type::array(Type::Any),
                (ParamKind::Positional, None) => Type::Any,
            });
        }
        Ok(types)
    }

    /// The elaborated declaration, or for one that failed, what its
    /// annotations say it is (spec 14.3): the declarations that use it
    /// are still checked, so that their own errors are reported too.
    pub fn demand_or_stand_in(&mut self, key: &Key) -> Res<Arc<CoreDecl>> {
        if let Some(d) = self.try_demand(key)? {
            return Ok(d);
        }
        match self.recover(|e| e.stand_in(key)) {
            Ok(Some(d)) => Ok(Arc::new(d)),
            _ => Err(Failure::Dependency),
        }
    }

    /// What the annotations of a declaration say it is, when they say
    /// all of it: a function with its result and every parameter, or a
    /// binding with its type. Its core is never evaluated: a program
    /// with a declaration that failed does not run.
    fn stand_in(&mut self, key: &Key) -> Res<Option<CoreDecl>> {
        let Some(decl) = self.decl_of(key) else {
            return Ok(None);
        };
        let scope = Scope::of(&key.0);
        let header = header(&decl);
        // A parameter without an annotation is typed by its default or
        // by its uses, which only a body that checked can say.
        if let Some(h) = &header
            && h.params.iter().any(|p| p.ty.is_none())
        {
            return Ok(None);
        }
        let stub = |vars: &TypeVars, ty, params| CoreDecl {
            module: key.0.clone(),
            name: key.1.clone(),
            type_vars: vars.iter().map(|(v, _)| v.clone()).collect(),
            ty,
            core: Core::top(&decl.span, key.clone()),
            params,
            bounds: bound_map(vars),
        };
        if let Some(t) = annotation(&decl) {
            let ty = self.type_of(&scope, t)?;
            let params = match header {
                Some(h) => Some(self.header_params(&scope, h.params)?),
                None => None,
            };
            return Ok(Some(stub(&vec![], ty, params)));
        }
        let Some(Header {
            type_params,
            params,
            result: Some(result),
        }) = header
        else {
            return Ok(None);
        };
        let vars = self.type_vars_of(&scope, type_params)?;
        let scope = scope.with_type_vars(&vars);
        let params = self.header_params(&scope, params)?;
        let result = self.type_of(&scope, result)?;
        Ok(Some(stub(
            &vars,
            params.function_type(result),
            Some(params),
        )))
    }

    /// The elaborated declaration. One that failed fails what needs it,
    /// and nothing more is reported.
    pub fn demand(&mut self, key: &Key) -> Res<Arc<CoreDecl>> {
        self.try_demand(key)?.ok_or(Failure::Dependency)
    }

    /// Elaborate a declaration once, recording its error if it fails.
    /// None when it failed, now or before.
    pub fn try_demand(&mut self, key: &Key) -> Res<Option<Arc<CoreDecl>>> {
        if let Some(d) = self.st.decls.get(key) {
            return Ok(Some(d.clone()));
        }
        if self.st.failures.decls.contains(key) {
            return Ok(None);
        }
        let Some(decl) = self.decl_of(key) else {
            return Err(self.missing(format!("declaration {}", key.1)));
        };
        let is_method = matches!(self.method_decl(key), Some((true, _)));
        let result = self.recover(|e| {
            Arc::make_mut(&mut e.st.current).push(key.clone());
            let decl = e.with_quiet(false, |e| {
                if is_method {
                    e.elab_method(&key.0, &decl)
                } else {
                    e.elab_decl(&key.0, &decl)
                }
            })?;
            Arc::make_mut(&mut e.st.current).pop();
            Ok(Arc::new(decl))
        });
        match result {
            Ok(d) => {
                self.put_decl(key.clone(), d.clone());
                Ok(Some(d))
            }
            Err(failure) => {
                self.record_failure(failure);
                self.st.failures.decls.insert(key.clone());
                Ok(None)
            }
        }
    }

    pub fn put_decl(&mut self, key: Key, decl: Arc<CoreDecl>) {
        Arc::make_mut(&mut self.st.decls).insert(key, decl);
    }

    fn elab_decl(&mut self, module: &Name, decl: &Decl) -> Res<CoreDecl> {
        let scope = Scope::of(module);
        // Parameters written without a type have the types their uses
        // give them (spec 4.3): the declaration is checked as if they
        // were written, and a recursive call sees them so.
        if let Some(inferred) = self.with_inferred_params(&scope, decl)? {
            let inferred = Arc::new(inferred);
            let name = match &decl.kind {
                DeclKind::Function(f) => &f.name,
                DeclKind::Value(v) => &v.name,
                _ => unreachable!("only a function has parameters"),
            };
            let key = (module.clone(), name.clone());
            Arc::make_mut(&mut self.st.overrides).insert(key.clone(), inferred.clone());
            let result = self.elab_annotated(&scope, &inferred)?;
            Arc::make_mut(&mut self.st.overrides).remove(&key);
            return Ok(result);
        }
        self.elab_annotated(&scope, decl)
    }

    /// The declaration with the types of its parameters written in, when
    /// some are to be inferred.
    fn with_inferred_params(&mut self, scope: &Scope, decl: &Decl) -> Res<Option<Decl>> {
        let (type_params, params, result, body) = match &decl.kind {
            DeclKind::Function(f) => (&f.type_params, &f.params, &f.result, &f.body),
            DeclKind::Value(ValueDecl { ty: None, body, .. }) => match &*body.kind {
                ExprKind::Lambda(l) => (&l.type_params, &l.params, &l.result, &l.body),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        if !params.iter().any(needs_inference) {
            return Ok(None);
        }
        let vars = self.type_vars_of(scope, type_params)?;
        let inner = scope.with_type_vars(&vars);
        let (params, extra) = self.infer_params(&inner, true, params, result.as_ref(), body)?;
        let type_params = [&type_params[..], &extra[..]].concat();
        let kind = match &decl.kind {
            DeclKind::Function(f) => DeclKind::Function(FunctionDecl {
                type_params,
                params,
                ..f.clone()
            }),
            DeclKind::Value(v) => {
                let lambda = ExprKind::Lambda(lask_syntax::ast::Lambda {
                    type_params,
                    params,
                    result: result.clone(),
                    body: body.clone(),
                });
                DeclKind::Value(ValueDecl {
                    body: Expr::new(v.body.span.clone(), lambda),
                    ..v.clone()
                })
            }
            _ => return Ok(None),
        };
        Ok(Some(Decl {
            span: decl.span.clone(),
            kind,
        }))
    }

    fn elab_annotated(&mut self, scope: &Scope, decl: &Decl) -> Res<CoreDecl> {
        match &decl.kind {
            DeclKind::Function(f) => {
                let vars = self.type_vars_of(scope, &f.type_params)?;
                let (core, ty, params) = self.lambda(
                    &scope.with_type_vars(&vars),
                    &decl.span,
                    Some(&f.name),
                    None,
                    &f.params,
                    f.result.as_ref(),
                    &f.body,
                )?;
                Ok(CoreDecl {
                    module: scope.module.clone(),
                    name: f.name.clone(),
                    type_vars: vars.iter().map(|(v, _)| v.clone()).collect(),
                    ty,
                    core,
                    params: Some(params),
                    bounds: bound_map(&vars),
                })
            }
            DeclKind::Value(v) => self.elab_value(scope, &decl.span, v),
            _ => {
                let message = "internal: not a value declaration";
                fail(ErrorCode::NameUndefined, &decl.span, message)
            }
        }
    }

    fn elab_value(&mut self, scope: &Scope, span: &Span, v: &ValueDecl) -> Res<CoreDecl> {
        let decl = |vars: &TypeVars, ty, core, params: Option<StaticParams>| CoreDecl {
            module: scope.module.clone(),
            name: v.name.clone(),
            type_vars: vars.iter().map(|(v, _)| v.clone()).collect(),
            ty,
            core,
            params,
            bounds: bound_map(vars),
        };
        if let (ExprKind::Lambda(l), Some(t)) = (&*v.body.kind, &v.ty)
            && !l.type_params.is_empty()
        {
            return Err(annotated_generic(t));
        }
        let given = match &v.ty {
            Some(t) => Some(self.type_of(scope, t)?),
            None => None,
        };
        let ExprKind::Lambda(l) = &*v.body.kind else {
            let (core, ty) = match given {
                Some(t) => (self.check(scope, &v.body, &t)?, t),
                None => self.infer(scope, &v.body)?,
            };
            if ty == Type::Void {
                let message = "a Void value cannot be bound at top level";
                return fail(ErrorCode::TypeIllformed, span, message);
            }
            let core = self.apply_secrecy(span, &v.name, v.secret, &ty, core)?;
            // Checked once it has its value, which a secret has
            // registered already, so that a failure masks it.
            let contract = match &v.ty {
                Some(t) => self.contract_of(scope, t)?,
                None => None,
            };
            let what = format!("the value of '{}'", v.name);
            return Ok(decl(&vec![], ty, checked(contract, what, core), None));
        };
        // A binding of a lambda can be called with keyword arguments
        // (7.5) and has type parameters (6.1), as a function declaration.
        if let Some(t) = &v.ty
            && matches!(t.kind, STypeKind::Refined(..))
        {
            return fail(
                ErrorCode::TypeRefinement,
                &t.span,
                "a function value is not refined: refine its parameters and its result",
            );
        }
        let vars = self.type_vars_of(scope, &l.type_params)?;
        let expected = match &given {
            Some(Type::Fun(_, r)) => Some(&**r),
            _ => None,
        };
        let (core, ty, params) = self.lambda(
            &scope.with_type_vars(&vars),
            &v.body.span,
            Some(&v.name),
            expected,
            &l.params,
            l.result.as_ref(),
            &l.body,
        )?;
        // A function is never a secret (6.10), which is reported before
        // what its annotation says.
        self.apply_secrecy(span, &v.name, v.secret, &ty, core.clone())?;
        match given {
            Some(t) if !scope.conforms(&ty, &t) => mismatch(span, &t, &ty),
            Some(t) => Ok(decl(&vec![], t, core, Some(params))),
            None => Ok(decl(&vars, ty, core, Some(params))),
        }
    }
}

/// A lambda with type parameters gives its own types, so its binding is
/// annotated with none.
pub(crate) fn annotated_generic(annotation: &SType) -> Failure {
    let message = "a binding of a lambda with type parameters takes no type annotation: the lambda gives its types";
    diag(ErrorCode::TypeIllformed, &annotation.span, message).into()
}
