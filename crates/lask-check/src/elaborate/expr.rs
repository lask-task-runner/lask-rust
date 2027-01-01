//! Expressions (spec chapter 6): each is inferred a type or checked
//! against an expected one, and turned into the core language.

use std::collections::BTreeSet;

use lask_syntax::ast::{Expr, ExprKind, Param, ParamKind, TextPart, TypeParam};
use lask_syntax::code::ErrorCode;
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::number::Number;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::{Name, Op};
use lask_syntax::types::{Bound, Field, NamedBound, Type, required_names};

use super::decl::written_params;
use super::infer::Subst;
use super::specialize::{At, instantiated, needs_instance};
use super::state::{Elab, Res, Scope, diag, fail, generalized_vars, mismatch};
use super::types::type_as_written;
use crate::builtins;
use crate::core::{BinaryOp, Core, CoreKind, CorePart, IndexKind, Lambda};
use crate::loader::ModulePath;
use crate::resolve::{Key, ValueTarget, namespace_member};
use crate::shell::RAW;

/// The name of a function the language makes, by what made it and where:
/// `<async@3:7>` (spec 13.2), as a stack trace shows it (12.4).
pub(crate) fn generated_name(what: &str, span: &Span) -> Name {
    match span.start() {
        Some(at) => format!("<{what}@{}:{}>", at.line, at.column).into(),
        None => format!("<{what}>").into(),
    }
}

/// The type of reading a field (spec 6.8): an optional one may be
/// absent, and then reads as null.
pub fn read_field_type(f: &Field) -> Type {
    if f.optional {
        Type::union([f.ty.clone(), Type::Null])
    } else {
        f.ty.clone()
    }
}

/// A function without parameters that computes an expression later.
pub(crate) fn thunk(what: &str, module: &ModulePath, span: &Span, body: Core, ty: &Type) -> Core {
    let name = generated_name(what, span);
    let ty = Type::fun(vec![], ty.clone());
    Core::lambda(span, plain_lambda(name, module, vec![], body, ty))
}

/// A function of positional parameters, none of them refined.
pub(crate) fn plain_lambda(
    name: Name,
    module: &ModulePath,
    positional: Vec<Name>,
    body: Core,
    ty: Type,
) -> Lambda {
    Lambda {
        name,
        module: module.clone(),
        positional,
        variadic: None,
        keywords: vec![],
        body,
        ty,
        checks: vec![],
        called: None,
    }
}

/// A lambda with type parameters is generic, and a function value has
/// none of its own (spec 4.4): a declaration or a block binds it to a
/// name, and each reference puts types in.
pub(crate) fn not_generic(span: &Span, type_params: &[TypeParam]) -> Res<()> {
    if type_params.is_empty() {
        return Ok(());
    }
    fail(
        ErrorCode::TypeIllformed,
        span,
        "a lambda with type parameters has to be bound to a name: a function value has no type parameters of its own; bind it first, or write it without them",
    )
}

/// A call through a value binds no names (spec 7.5), so a function with
/// a required keyword parameter cannot be one.
pub(crate) fn usable_as_value(span: &Span, what: &str, params: &[Param]) -> Res<()> {
    let required = |p: &&Param| p.kind == ParamKind::Keyword(None);
    match params.iter().find(required) {
        None => Ok(()),
        Some(p) => fail(
            ErrorCode::TypeKeyword,
            span,
            format!(
                "{what} has the required keyword parameter '{}', so it can only be called, not used as a value",
                p.name
            ),
        ),
    }
}

impl Elab<'_> {
    /// The type of an expression with nothing expected of it.
    pub fn infer(&mut self, scope: &Scope, e: &Expr) -> Res<(Core, Type)> {
        let span = &e.span;
        let core = |kind| Core::new(span.clone(), kind);
        Ok(match &*e.kind {
            ExprKind::Null => (core(CoreKind::Null), Type::Null),
            ExprKind::Bool(b) => (core(CoreKind::Bool(*b)), Type::Bool),
            ExprKind::Number(n) => (core(CoreKind::Number(n.clone())), Type::Number),
            ExprKind::Text(parts) => (self.text(scope, span, parts)?, Type::String),
            ExprKind::Var(n) => self.infer_name(scope, span, n)?,
            ExprKind::Array(items) => {
                let mut cores = Vec::new();
                let mut types: Vec<Type> = Vec::new();
                for item in items {
                    let (c, t) = self.infer(scope, item)?;
                    cores.push(c);
                    types.push(t);
                }
                let element = match types.split_first() {
                    Some((t, rest)) if rest.iter().all(|u| u == t) => t.clone(),
                    _ => Type::Any,
                };
                (core(CoreKind::Array(cores)), Type::array(element))
            }
            ExprKind::Object(fields) => {
                distinct_keys(fields)?;
                let mut cores = Vec::new();
                let mut types = Vec::new();
                for (k, v) in fields {
                    let (c, t) = self.infer(scope, v)?;
                    cores.push((k.value.clone(), c));
                    types.push((k.value.clone(), Field::required(t)));
                }
                (core(CoreKind::Record(cores)), Type::record(types))
            }
            ExprKind::Lambda(l) => {
                not_generic(span, &l.type_params)?;
                usable_as_value(span, "a lambda", &l.params)?;
                let result = l.result.as_ref();
                let (core, ty, _) =
                    self.lambda(scope, span, None, None, &l.params, result, &l.body)?;
                (core, ty)
            }
            ExprKind::Call(f, args) => self.call(scope, span, f, args, None)?,
            ExprKind::Dot(inner, field) => self.dot(scope, span, inner, field)?,
            ExprKind::Index(inner, index) => self.index(scope, span, inner, index)?,
            ExprKind::Binary(op, a, b) => self.binary(scope, span, *op, a, b, None)?,
            // -e is 0 - e (spec 6.2).
            ExprKind::Neg(inner) => {
                let c = self.check(scope, inner, &Type::Number)?;
                let zero = core(CoreKind::Number(Number::zero()));
                (core(CoreKind::Binary(BinaryOp::Sub, zero, c)), Type::Number)
            }
            ExprKind::Not(inner) => {
                let c = self.check(scope, inner, &Type::Bool)?;
                (core(CoreKind::Not(c)), Type::Bool)
            }
            ExprKind::Do(block) => {
                let (stmts, ty) = self.block(scope, block, None)?;
                (core(CoreKind::Do(stmts)), ty)
            }
            ExprKind::If(..) | ExprKind::Cond(..) | ExprKind::Case(..) | ExprKind::Try { .. } => {
                self.choice(scope, e, None, false)?
            }
            ExprKind::For(x, items, body) => self.for_loop(scope, span, x, items, body)?,
            ExprKind::Async(inner) => {
                let (c, t) = self.infer(scope, inner)?;
                let later = thunk("async", &scope.module, span, c, &t);
                (
                    Core::call_builtin(span, "spawn", vec![later]),
                    Type::handle(t),
                )
            }
            ExprKind::Await(inner) => {
                let (c, t) = self.infer(scope, inner)?;
                match self.shape_as(scope, &t, Type::handle) {
                    Type::Async(r) => (core(CoreKind::Await(c)), (*r).clone()),
                    other => return mismatch(&inner.span, &Type::handle(Type::Any), &other),
                }
            }
            ExprKind::Command(stream, env, parts) => {
                self.command(scope, span, *stream, env.as_ref(), parts)?
            }
            ExprKind::Env {
                head,
                args,
                options,
            } => {
                let env = self.environment(scope, span, head, args.as_deref())?;
                // #head{k: v} stands for runnable(#head, k = v).
                match options {
                    None => (env, Type::Environment),
                    Some(options) => (self.runnable(scope, span, env, options)?, Type::Runnable),
                }
            }
        })
    }

    /// An expression where a type is expected of it.
    pub fn check(&mut self, scope: &Scope, e: &Expr, expected: &Type) -> Res<Core> {
        let span = &e.span;
        let core = |kind| Core::new(span.clone(), kind);
        match &*e.kind {
            ExprKind::Array(items) => {
                // Against a union with one array among its members, a
                // list written out is checked as that array, so that []
                // is a list of its elements rather than of Any.
                let mut arrays = expected.members().iter().filter_map(|m| match m {
                    Type::Array(t) => Some(&**t),
                    _ => None,
                });
                if let (Some(t), None) = (arrays.next(), arrays.next()) {
                    let items = items.iter().map(|i| self.check(scope, i, t));
                    return Ok(core(CoreKind::Array(items.collect::<Res<_>>()?)));
                }
            }
            ExprKind::Object(fields) => return self.check_object(scope, e, fields, expected),
            ExprKind::Lambda(l) => {
                if let Type::Fun(params, result) = expected {
                    not_generic(span, &l.type_params)?;
                    let (lambda, ty) = self.lambda_against(scope, span, l, params, Some(result))?;
                    return self.fits(scope, span, lambda, &ty, expected);
                }
            }
            ExprKind::If(..) | ExprKind::Cond(..) | ExprKind::Case(..) | ExprKind::Try { .. }
                if *expected != Type::Any =>
            {
                return Ok(self.choice(scope, e, Some(expected), false)?.0);
            }
            ExprKind::Do(block) if *expected != Type::Any => {
                let (stmts, _) = self.block(scope, block, Some(expected))?;
                return Ok(core(CoreKind::Do(stmts)));
            }
            ExprKind::Call(f, args) => {
                let (c, t) = self.call(scope, span, f, args, Some(expected))?;
                return self.fits(scope, span, c, &t, expected);
            }
            ExprKind::Var(n) => {
                if let Some(c) = self.check_name(scope, span, n, expected)? {
                    return Ok(c);
                }
            }
            ExprKind::Binary(op, a, b)
                if matches!(op, Op::Eq | Op::Ne) || *expected == Type::Bool =>
            {
                let (c, t) = self.binary(scope, span, *op, a, b, Some(expected))?;
                return self.fits(scope, span, c, &t, expected);
            }
            _ => {}
        }
        let (c, t) = self.infer(scope, e)?;
        self.fits(scope, span, c, &t, expected)
    }

    /// The core of an expression, if its type is one that is expected.
    fn fits(
        &mut self,
        scope: &Scope,
        span: &Span,
        core: Core,
        t: &Type,
        expected: &Type,
    ) -> Res<Core> {
        if self.conforms(scope, span, t, expected) {
            Ok(core)
        } else {
            mismatch(span, expected, t)
        }
    }

    // Names

    /// A generic function as a value: the expected type has to say what
    /// every one of its type variables is (spec 4.4, 6.1). None when the
    /// name is of nothing generic.
    fn check_name(
        &mut self,
        scope: &Scope,
        span: &Span,
        n: &Name,
        expected: &Type,
    ) -> Res<Option<Core>> {
        if let Some(t) = scope.locals.get(n) {
            let vars = generalized_vars(t);
            if vars.is_empty() {
                return Ok(None);
            }
            let mut subst = Subst::new();
            self.unify(scope, span, t, expected, &mut subst)?;
            let mut bounds = (*self.st.local_bounds).clone();
            bounds.retain(|v, _| vars.contains(v));
            self.check_bounds(scope, span, n, &bounds, &subst)?;
            let t = t.substitute(&subst);
            if !self.conforms(scope, span, &t, expected) || !generalized_vars(&t).is_empty() {
                return mismatch(span, expected, &t);
            }
            self.record_var(span, n, &t, None);
            return Ok(Some(Core::local(span, n.clone())));
        }
        match self.value_target(scope, n) {
            Some(ValueTarget::TopLevel(key)) => {
                self.usable_decl(span, n, key)?;
                let (bounds, t) = self.decl_type_bounds(key)?;
                let needing = bounds
                    .iter()
                    .filter(|(_, b)| needs_instance(b))
                    .map(|(v, _)| (v.clone(), Type::Var(v.clone())));
                let mut at: At = needing.collect();
                let mut ty = t.clone();
                if !scope.is_settled(&t) {
                    let mut subst = Subst::new();
                    self.unify(scope, span, &t, expected, &mut subst)?;
                    self.check_bounds(scope, span, n, &bounds, &subst)?;
                    ty = t.substitute(&subst);
                    for (_, t) in &mut at {
                        *t = t.substitute(&subst);
                    }
                }
                if !self.conforms(scope, span, &ty, expected) || !scope.is_settled(&ty) {
                    return mismatch(span, expected, &ty);
                }
                self.record_var(span, n, &ty, Some(key));
                Ok(Some(instantiated(Core::top(span, key.clone()), at)))
            }
            Some(ValueTarget::Builtin(name)) => {
                let Some(scheme) = builtins::scheme(name).filter(|s| !s.vars.is_empty()) else {
                    return Ok(None);
                };
                let pattern = scheme.function_type();
                let mut subst = Subst::new();
                self.unify(scope, span, &pattern, expected, &mut subst)?;
                let t = pattern.substitute(&subst);
                let known = scheme.vars.iter().all(|v| subst.contains_key(v));
                if !self.conforms(scope, span, &t, expected) || !known {
                    return mismatch(span, expected, &t);
                }
                self.check_bounds(scope, span, n, &scheme.bounds, &subst)?;
                self.record_builtin(span, n, &t, name);
                Ok(Some(self.builtin_ref(
                    scope,
                    span,
                    name,
                    &scheme.bounds,
                    &subst,
                )))
            }
            None => Ok(None),
        }
    }

    /// Hold what is put in for type variables to their bounds (spec
    /// 4.4).
    pub fn check_bounds(
        &mut self,
        scope: &Scope,
        span: &Span,
        callee: &str,
        bounds: &std::collections::BTreeMap<Name, Bound>,
        subst: &Subst,
    ) -> Res<()> {
        for (v, b) in bounds {
            if let Some(t) = subst.get(v)
                && !self.satisfies(scope, span, b, t)
            {
                return Err(scope.bound_violation(span, callee, v, b, t).into());
            }
        }
        Ok(())
    }

    /// A declaration referred to other than to call it is a value.
    fn usable_decl(&self, span: &Span, n: &Name, key: &Key) -> Res<()> {
        self.not_a_class(span, n, key)?;
        match self.decl_of(key).as_deref().and_then(written_params) {
            Some(params) => usable_as_value(span, &format!("'{n}'"), params),
            None => Ok(()),
        }
    }

    fn infer_name(&mut self, scope: &Scope, span: &Span, n: &Name) -> Res<(Core, Type)> {
        let generic = || {
            fail(
                ErrorCode::TypeMismatch,
                span,
                format!(
                    "cannot infer the type of '{n}' without an expected type: it declares type parameters"
                ),
            )
        };
        if let Some(t) = scope.locals.get(n) {
            if !generalized_vars(t).is_empty() {
                return generic();
            }
            let t = self.zonk(t);
            self.record_var(span, n, &t, None);
            return Ok((Core::local(span, n.clone()), t));
        }
        match self.value_target(scope, n) {
            Some(ValueTarget::TopLevel(key)) => {
                self.usable_decl(span, n, key)?;
                let (bounds, t) = self.decl_type_bounds(key)?;
                // Its type parameters may have the names of those in
                // scope, which does not settle them: one with a class
                // bound still has its instance to find.
                if !scope.is_settled(&t) || bounds.values().any(needs_instance) {
                    return generic();
                }
                self.record_var(span, n, &t, Some(key));
                Ok((Core::top(span, key.clone()), t))
            }
            Some(ValueTarget::Builtin(name)) if &**name == builtins::STDIN => {
                self.record_builtin(span, n, &Type::String, name);
                Ok((Core::builtin(span, name), Type::String))
            }
            Some(ValueTarget::Builtin(name)) => match builtins::scheme(name) {
                Some(scheme) if scheme.vars.is_empty() => {
                    let t = scheme.function_type();
                    self.record_builtin(span, n, &t, name);
                    Ok((Core::builtin(span, name), t))
                }
                Some(_) => fail(
                    ErrorCode::TypeMismatch,
                    span,
                    format!(
                        "cannot infer the type of polymorphic builtin '{name}' without an expected type"
                    ),
                ),
                None => Err(self.undefined_name(scope, span, n).into()),
            },
            None => Err(self.undefined_name(scope, span, n).into()),
        }
    }

    /// A name that refers to nothing (spec 7.2), with those in scope that
    /// lie close to it.
    pub fn undefined_name(&self, scope: &Scope, span: &Span, n: &Name) -> Diagnostic {
        let global = self.global(&scope.module);
        let pool = scope
            .locals
            .keys()
            .chain(global.values.keys())
            .chain(global.namespaces.keys());
        let message = format!("undefined name: '{n}'");
        diag(ErrorCode::NameUndefined, span, message).suggesting(n, pool)
    }

    // Strings and objects

    /// A string, whose holes take what is stringifiable.
    pub fn text(&mut self, scope: &Scope, span: &Span, parts: &[TextPart]) -> Res<Core> {
        let mut cores = Vec::new();
        for part in parts {
            cores.push(match part {
                TextPart::Chunk(_, t) => CorePart::Text(t.clone()),
                TextPart::Interp(e) => CorePart::Expr(self.hole(scope, e)?),
                // Only a command string has one. The mark keeps escaping
                // away from it (6.6).
                TextPart::Raw(e) => {
                    let c = self.hole(scope, e)?;
                    let text = Core::new(e.span.clone(), CoreKind::Concat(vec![CorePart::Expr(c)]));
                    CorePart::Expr(Core::call_builtin(&e.span, RAW, vec![text]))
                }
            });
        }
        let kind = match &cores[..] {
            [] => CoreKind::Text("".into()),
            [CorePart::Text(t)] => CoreKind::Text(t.clone()),
            _ => CoreKind::Concat(cores),
        };
        Ok(Core::new(span.clone(), kind))
    }

    fn hole(&mut self, scope: &Scope, e: &Expr) -> Res<Core> {
        let (c, t) = self.infer(scope, e)?;
        if self.holds(scope, NamedBound::Stringifiable, &t) {
            return Ok(c);
        }
        fail(
            ErrorCode::TypeBound,
            &e.span,
            format!("cannot interpolate a value of type {t}: it is not stringifiable"),
        )
    }

    /// An object literal where a type is expected (spec 4.3).
    fn check_object(
        &mut self,
        scope: &Scope,
        e: &Expr,
        fields: &[(Spanned<Name>, Expr)],
        expected: &Type,
    ) -> Res<Core> {
        let span = &e.span;
        match expected {
            Type::Record(types) => {
                distinct_keys(fields)?;
                let given: BTreeSet<Name> = fields.iter().map(|(k, _)| k.value.clone()).collect();
                let known = given.iter().all(|k| types.contains_key(k));
                if !known || !required_names(types).is_subset(&given) {
                    let given: Vec<&str> = given.iter().map(|k| &**k).collect();
                    let message = "object literal keys do not match the expected record fields";
                    return Err(diag(ErrorCode::TypeMismatch, span, message)
                        .expected_actual(expected.to_string(), format!("{{{}}}", given.join(", ")))
                        .into());
                }
                let mut cores = Vec::new();
                for (k, v) in fields {
                    let c = self.check(scope, v, &types[&k.value].ty)?;
                    cores.push((k.value.clone(), c));
                }
                Ok(Core::new(span.clone(), CoreKind::Record(cores)))
            }
            Type::Map(key, value) => {
                distinct_keys(fields)?;
                if !fields.is_empty() && **key != Type::String {
                    let message = "the keys of an object literal are strings: build a map with other keys with from_entries or set";
                    return Err(diag(ErrorCode::TypeMismatch, span, message)
                        .expected_actual(expected.to_string(), "object literal with string keys")
                        .into());
                }
                let mut cores = Vec::new();
                for (k, v) in fields {
                    cores.push((k.value.clone(), self.check(scope, v, value)?));
                }
                Ok(Core::new(span.clone(), CoreKind::Map(cores)))
            }
            Type::Any => Ok(self.infer(scope, e)?.0),
            // One member that an object can be directs the literal.
            Type::Union(members) => {
                let mut targets = members
                    .iter()
                    .filter(|m| matches!(m, Type::Record(_) | Type::Map(..)));
                if let (Some(m), None) = (targets.next(), targets.next()) {
                    return self.check_object(scope, e, fields, m);
                }
                let (c, t) = self.infer(scope, e)?;
                self.fits(scope, span, c, &t, expected)
            }
            other => {
                let message = "an object literal cannot have this expected type";
                Err(diag(ErrorCode::TypeMismatch, span, message)
                    .expected_actual(other.to_string(), "object literal")
                    .into())
            }
        }
    }

    // Accessors

    /// The module that a namespace expression names (spec 5): a
    /// namespace in scope, or one it re-exports, `tools.python`.
    pub fn namespace(&self, scope: &Scope, e: &Expr) -> Option<&ModulePath> {
        match &*e.kind {
            ExprKind::Var(m) => {
                let global = self.global(&scope.module);
                if scope.locals.contains_key(m) || global.values.contains_key(m) {
                    return None;
                }
                global.namespaces.get(m)
            }
            ExprKind::Dot(inner, n) => {
                let module = self.namespace(scope, inner)?;
                self.global(module).namespaces.get(&n.value)
            }
            _ => None,
        }
    }

    fn dot(
        &mut self,
        scope: &Scope,
        span: &Span,
        inner: &Expr,
        field: &Spanned<Name>,
    ) -> Res<(Core, Type)> {
        let name = &field.value;
        if let Some(module) = self.namespace(scope, inner) {
            let key = namespace_member(self.scopes, module, name);
            self.usable_decl(span, name, &key)?;
            let t = self.decl_type(&key)?;
            self.record_var(&field.span, name, &t, Some(&key));
            return Ok((Core::top(span, key), t));
        }
        let (c, t) = self.infer(scope, inner)?;
        self.need_type(ErrorCode::TypeAccess, &field.span, "a field access", &t)?;
        let Type::Record(fields) = &t else {
            let message = format!("field access requires a Record type, got {t}");
            return fail(ErrorCode::TypeAccess, &field.span, message);
        };
        let Some(f) = fields.get(name) else {
            let message = format!("record has no field '{name}': {t}");
            return Err(diag(ErrorCode::TypeAccess, &field.span, message)
                .suggesting(name, fields.keys())
                .into());
        };
        // Recorded so that hovering the field shows its type, and not a
        // declaration of the same name.
        let ty = read_field_type(f);
        self.record_var(&field.span, name, &ty, None);
        let kind = CoreKind::Dot(c, name.clone());
        Ok((Core::new(span.clone(), kind), ty))
    }

    fn index(
        &mut self,
        scope: &Scope,
        span: &Span,
        inner: &Expr,
        index: &Expr,
    ) -> Res<(Core, Type)> {
        let (c, t) = self.infer(scope, inner)?;
        self.need_type(ErrorCode::TypeAccess, span, "an index", &t)?;
        let core = |kind| Core::new(span.clone(), kind);
        match &t {
            Type::Array(element) => {
                let i = self.index_of(scope, index, "an Array", &Type::Number)?;
                let kind = CoreKind::Index(IndexKind::Array, c, i);
                Ok((core(kind), (**element).clone()))
            }
            Type::Map(key, value) => {
                let i = self.index_of(scope, index, "a Map", key)?;
                let kind = CoreKind::Index(IndexKind::Map, c, i);
                Ok((core(kind), (**value).clone()))
            }
            Type::Record(fields) => {
                let Some(k) = literal_text(index) else {
                    let message = "record index must be a string literal";
                    return fail(ErrorCode::TypeAccess, &index.span, message);
                };
                match fields.get(&k) {
                    Some(f) => Ok((core(CoreKind::Dot(c, k)), read_field_type(f))),
                    None => {
                        let message = format!("record has no field '{k}'");
                        Err(diag(ErrorCode::TypeAccess, &index.span, message)
                            .suggesting(&k, fields.keys())
                            .into())
                    }
                }
            }
            other => {
                let message = format!("index access requires Array, Map or Record, got {other}");
                fail(ErrorCode::TypeAccess, span, message)
            }
        }
    }

    /// An index of the wrong type is a combination of target and index
    /// that 6.8 does not have. A mismatch inside the index stays what it
    /// is.
    fn index_of(&mut self, scope: &Scope, index: &Expr, what: &str, want: &Type) -> Res<Core> {
        self.attempt(|e| e.check(scope, index, want))?
            .map_err(|mut d| {
                if d.code == ErrorCode::TypeMismatch && d.span == index.span {
                    d.code = ErrorCode::TypeAccess;
                    d.message = format!("{what} is indexed by a {want}");
                }
                (*d).into()
            })
    }

    // Secrets

    /// Apply the `!!` mark of a binding whose type is known (spec 6.10):
    /// the value is registered for the masking of logs, and unchanged.
    pub fn apply_secrecy(
        &mut self,
        span: &Span,
        name: &Name,
        secret: bool,
        ty: &Type,
        core: Core,
    ) -> Res<Core> {
        if !secret {
            return Ok(core);
        }
        self.check_secret_type(span, name, ty)?;
        Ok(Core::call_builtin(span, "mark_secret", vec![core]))
    }

    /// A secret is text, or text that may be absent.
    pub fn check_secret_type(&mut self, span: &Span, name: &Name, ty: &Type) -> Res<()> {
        let widest = Type::union([Type::String, Type::Null]);
        if let Some(v) = self.open_var(ty) {
            self.add_use(span, &v, widest);
            return Ok(());
        }
        if *ty == Type::String || *ty == widest {
            return Ok(());
        }
        fail(
            ErrorCode::TypeSecretNonString,
            span,
            format!(
                "'{name}!!' marks a secret binding, which must be String or String | Null, but its type is {ty}"
            ),
        )
    }

    // Lambdas

    /// A lambda where the types of its positional parameters are
    /// expected, which those without an annotation take (spec 4.3).
    pub fn lambda_against(
        &mut self,
        scope: &Scope,
        span: &Span,
        l: &lask_syntax::ast::Lambda,
        expected: &[Type],
        result: Option<&Type>,
    ) -> Res<(Core, Type)> {
        usable_as_value(span, "a lambda", &l.params)?;
        let mut params = l.params.clone();
        if params.len() == expected.len() && params.iter().all(|p| p.kind == ParamKind::Positional)
        {
            for (p, t) in params.iter_mut().zip(expected) {
                p.ty.get_or_insert_with(|| type_as_written(&p.span, t));
            }
        }
        let (core, ty, _) = self.lambda(
            scope,
            span,
            None,
            result,
            &params,
            l.result.as_ref(),
            &l.body,
        )?;
        Ok((core, ty))
    }
}

/// Whether the expression is the text of a string without holes.
pub(crate) fn literal_text(e: &Expr) -> Option<Name> {
    let ExprKind::Text(parts) = &*e.kind else {
        return None;
    };
    match &parts[..] {
        [] => Some("".into()),
        [TextPart::Chunk(_, t)] => Some(t.clone()),
        _ => None,
    }
}

fn distinct_keys(fields: &[(Spanned<Name>, Expr)]) -> Res<()> {
    let mut seen = BTreeSet::new();
    for (k, _) in fields {
        if !seen.insert(&k.value) {
            let message = format!("duplicate field: '{}'", k.value);
            return fail(ErrorCode::TypeFieldDuplicate, &k.span, message);
        }
    }
    Ok(())
}
