//! Calls (spec 7.5), and the instantiation of generic functions (4.4).

use std::collections::{BTreeMap, BTreeSet};

use lask_syntax::ast::{Arg, Expr, ExprKind, Param, ParamKind, TextPart};
use lask_syntax::code::{AdvisoryCode, ErrorCode};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::span::Span;
use lask_syntax::token::{Name, Op};
use lask_syntax::types::{Bound, Type};

use super::class_env::same_shape;
use super::decl::written_params;
use super::expr::not_generic;
use super::infer::{Subst, callee_vars, is_empty_literal, match_types, meet, written};
use super::specialize::{instantiated, needs_instance, orders_natively};
use super::state::{
    Elab, Failure, Res, Scope, bound_map, diag, distinct, fail, generalized_vars, has_infer,
};
use super::{CoreDecl, StaticParams};
use crate::builtins::{self, Scheme};
use crate::core::{Core, CoreKind, VarRef};
use crate::regex::Regex;
use crate::resolve::{Key, ValueTarget, namespace_member};

enum Callee {
    /// One whose parameters are known by name: a declaration, or a
    /// lambda called where it is written.
    Static(Box<Function>),
    Builtin(Name, &'static Scheme),
    /// Any other value of a function type: it takes positional arguments
    /// only, as many as the type says.
    Value(Core, Type),
}

struct Function {
    core: Core,
    type_vars: Vec<Name>,
    bounds: BTreeMap<Name, Bound>,
    ty: Type,
    params: StaticParams,
}

/// A call being elaborated.
struct Call<'c> {
    scope: &'c Scope,
    span: &'c Span,
    function: &'c Expr,
    /// The name of the callee, for diagnostics.
    name: Name,
    positional: Vec<&'c Expr>,
    keywords: Vec<(&'c Span, &'c Name, &'c Expr)>,
    expected: Option<&'c Type>,
}

/// An argument and the type of its parameter.
#[derive(Clone)]
struct Slot<'c> {
    arg: &'c Expr,
    pattern: Type,
}

/// A type that a function argument takes where the callee passes it a
/// type variable: the variable is at most that.
#[derive(Clone)]
struct Upper {
    var: Name,
    bound: Type,
    span: Span,
    /// The types of the parameter and the argument it was found in.
    pattern: Type,
    actual: Type,
}

/// A type variable renamed so that it is told apart from one of the
/// caller, and its declared name.
fn fresh(v: &Name) -> Name {
    format!("{v}#").into()
}

fn declared(subst: &Subst) -> Subst {
    let name = |v: &Name| v.split('#').next().unwrap_or_default().into();
    subst.iter().map(|(v, t)| (name(v), t.clone())).collect()
}

fn has_function(t: &Type) -> bool {
    matches!(t, Type::Fun(..)) || t.parts().into_iter().any(has_function)
}

/// A legal target of `cast` (spec 15.8): a data type, fully known.
fn castable(t: &Type) -> bool {
    t.is_data() && t.is_ground()
}

impl Elab<'_> {
    pub fn call(
        &mut self,
        scope: &Scope,
        span: &Span,
        function: &Expr,
        args: &[Arg],
        expected: Option<&Type>,
    ) -> Res<(Core, Type)> {
        // A composition applied to one argument, `(f >> g)(x)`, is
        // `g(f(x))` (spec 6.2): each function is then called, and a
        // generic one is instantiated by its argument.
        if let ExprKind::Binary(op, f, g) = &*function.kind
            && let [x] = args
            && x.keyword.is_none()
            && let Some((inner, outer)) = match op {
                Op::CompR => Some((f, g)),
                Op::CompL => Some((g, f)),
                _ => None,
            }
        {
            let call = ExprKind::Call(inner.clone(), vec![x.clone()]);
            let arg = Arg {
                value: Expr::new(span.clone(), call),
                ..x.clone()
            };
            return self.call(scope, span, outer, &[arg], expected);
        }
        let split = args.iter().position(|a| a.keyword.is_some());
        let (positional, keywords) = args.split_at(split.unwrap_or(args.len()));
        if keywords.iter().any(|a| a.keyword.is_none()) {
            let message = "positional arguments must precede keyword arguments";
            return fail(ErrorCode::TypeKeyword, span, message);
        }
        let keyword = |a: &'_ Arg| a.keyword.is_some();
        let call = Call {
            scope,
            span,
            function,
            name: match &*function.kind {
                ExprKind::Var(n) => n.clone(),
                ExprKind::Dot(_, field) => field.value.clone(),
                _ => "function".into(),
            },
            positional: positional.iter().map(|a| &a.value).collect(),
            keywords: keywords
                .iter()
                .filter(|a| keyword(a))
                .filter_map(|a| Some((&a.span, a.keyword.as_ref()?, &a.value)))
                .collect(),
            expected,
        };
        match self.callee(&call)? {
            Callee::Static(f) => self.static_call(&call, *f),
            // The keyword parameters of runnable are the run options
            // (spec 15.5).
            Callee::Builtin(name, _) if &*name == "runnable" => {
                let Some((env, options)) = args.split_first().filter(|(e, _)| e.keyword.is_none())
                else {
                    let message =
                        "runnable(...) takes an environment, then its run options by name";
                    return fail(ErrorCode::TypeArity, span, message);
                };
                let env = self.check(scope, &env.value, &Type::Environment)?;
                let core = self.runnable(scope, span, env, options)?;
                Ok((core, Type::Runnable))
            }
            Callee::Builtin(name, _) if &*name == "cast" => self.cast(&call),
            Callee::Builtin(name, scheme) => self.builtin_call(&call, &name, scheme),
            Callee::Value(f, t) => self.value_call(&call, f, t),
        }
    }

    // The callee

    fn callee(&mut self, call: &Call) -> Res<Callee> {
        let Call {
            scope, function, ..
        } = call;
        let at = &function.span;
        match &*function.kind {
            ExprKind::Var(n) => {
                if let Some(t) = scope.locals.get(n) {
                    return match self.generic_local(at, n, t) {
                        Some(f) => Ok(Callee::Static(Box::new(f))),
                        None => self.callee_value(call),
                    };
                }
                match self.value_target(scope, n) {
                    Some(ValueTarget::TopLevel(key)) => self.declared_callee(call, key),
                    Some(ValueTarget::Builtin(name)) if let Some(s) = builtins::scheme(name) => {
                        self.record_builtin(at, name, &s.function_type(), name);
                        Ok(Callee::Builtin(name.clone(), s))
                    }
                    _ => Err(self.undefined_name(scope, at, n).into()),
                }
            }
            ExprKind::Dot(inner, field) => match self.namespace(scope, inner) {
                Some(module) => {
                    let key = namespace_member(self.scopes, module, &field.value);
                    self.declared_callee(call, &key)
                }
                None => self.callee_value(call),
            },
            ExprKind::Lambda(l) => {
                not_generic(at, &l.type_params)?;
                let result = l.result.as_ref();
                let (core, ty, params) =
                    self.lambda(scope, at, None, None, &l.params, result, &l.body)?;
                Ok(Callee::Static(Box::new(Function {
                    core,
                    type_vars: vec![],
                    bounds: BTreeMap::new(),
                    ty,
                    params,
                })))
            }
            _ => self.callee_value(call),
        }
    }

    fn callee_value(&mut self, call: &Call) -> Res<Callee> {
        let (core, t) = self.infer(call.scope, call.function)?;
        Ok(Callee::Value(core, t))
    }

    /// A generic local function, instantiated at this call as a generic
    /// declaration is (spec 4.4, 6.1). It is a value, so it takes
    /// positional arguments only (7.5).
    fn generic_local(&mut self, at: &Span, n: &Name, t: &Type) -> Option<Function> {
        let type_vars = generalized_vars(t);
        let Type::Fun(ps, _) = t else { return None };
        if type_vars.is_empty() {
            return None;
        }
        self.record_var(at, n, t, None);
        let mut bounds = BTreeMap::clone(&self.st.local_bounds);
        bounds.retain(|v, _| type_vars.contains(v));
        let named = |(i, p): (usize, &Type)| (format!("#{}", i + 1).into(), p.clone());
        Some(Function {
            core: Core::local(at, n.clone()),
            type_vars,
            bounds,
            ty: t.clone(),
            params: StaticParams {
                positional: ps.iter().enumerate().map(named).collect(),
                ..StaticParams::default()
            },
        })
    }

    fn declared_callee(&mut self, call: &Call, key: &Key) -> Res<Callee> {
        let at = &call.function.span;
        self.not_a_class(at, &call.name, key)?;
        let core = Core::top(at, key.clone());
        let (type_vars, bounds, ty, params) = if self.st.current.contains(key) {
            // A recursive call: the declaration is still being
            // elaborated, and is what its annotations say (spec 6.1).
            let (vars, t) = self.header_type(key)?;
            self.record_var(at, &key.1, &t, Some(key));
            let params = match self.decl_of(key).as_deref().and_then(written_params) {
                Some(ps) => {
                    let scope = Scope::of(&key.0).with_type_vars(&vars);
                    self.recursive_params(call, &scope, key, &t, ps)?
                }
                None => None,
            };
            // A call of the declaration's own keeps its type variables
            // as they are (spec 4.3). One reached again through another
            // declaration is instantiated per call as any generic is, so
            // that a type variable of the caller is not mistaken for one
            // of its own.
            let vars = if self.st.current.last() == Some(key) {
                vec![]
            } else {
                vars
            };
            let names = vars.iter().map(|(v, _)| v.clone()).collect();
            (names, bound_map(&vars), t, params)
        } else {
            let d = self.demand_or_stand_in(key)?;
            self.record_var(at, &key.1, &d.ty, Some(key));
            let d = CoreDecl::clone(&d);
            (d.type_vars, d.bounds, d.ty, d.params)
        };
        Ok(match params {
            Some(params) => Callee::Static(Box::new(Function {
                core,
                type_vars,
                bounds,
                ty,
                params,
            })),
            None => Callee::Value(core, ty),
        })
    }

    /// The parameters of a declaration still being elaborated: the types
    /// of the positional ones and of the variadic one are those of its
    /// header, and that of a keyword parameter is its annotation. The
    /// type of one with a default and no annotation is not known yet: a
    /// call may leave it out, not give it.
    fn recursive_params(
        &mut self,
        call: &Call,
        scope: &Scope,
        key: &Key,
        t: &Type,
        params: &[Param],
    ) -> Res<Option<StaticParams>> {
        let variadic = params.iter().find(|p| p.kind == ParamKind::Variadic);
        let positional: Vec<&Param> = params
            .iter()
            .filter(|p| p.kind == ParamKind::Positional)
            .collect();
        let Type::Fun(types, _) = t else {
            return Ok(None);
        };
        if types.len() != positional.len() + usize::from(variadic.is_some()) {
            return Ok(None);
        }
        let unknown = |p: &&Param| p.ty.is_none() && matches!(p.kind, ParamKind::Keyword(Some(_)));
        for (span, k, _) in &call.keywords {
            if params.iter().filter(unknown).any(|p| p.name == **k) {
                return fail(
                    ErrorCode::TypeKeyword,
                    span,
                    format!(
                        "a recursive call of '{}' gives the keyword parameter '{k}', whose type is not written; annotate it",
                        key.1
                    ),
                );
            }
        }
        let keywords: Vec<Param> = params
            .iter()
            .filter(|p| matches!(p.kind, ParamKind::Keyword(_)) && !unknown(p))
            .cloned()
            .collect();
        let found = self.header_params(scope, &keywords)?;
        let (types, rest) = types.split_at(positional.len());
        let variadic = match (variadic, rest) {
            (Some(v), [Type::Array(e)]) => Some((v.name.clone(), Type::clone(e))),
            (None, _) => None,
            _ => return Ok(None),
        };
        let names = positional.iter().map(|p| p.name.clone());
        Ok(Some(StaticParams {
            positional: names.zip(types.iter().cloned()).collect(),
            variadic,
            ..found
        }))
    }

    // Binding the arguments

    fn value_call(&mut self, call: &Call, f: Core, t: Type) -> Res<(Core, Type)> {
        let at = &call.function.span;
        self.need_type(ErrorCode::TypeCall, at, "a call", &t)?;
        let Type::Fun(params, result) = &t else {
            let message = format!("cannot call a value of type {t}");
            return fail(ErrorCode::TypeCall, at, message);
        };
        if !call.keywords.is_empty() {
            return fail(
                ErrorCode::TypeKeyword,
                call.span,
                "keyword arguments require a statically resolved function declaration",
            );
        }
        if call.positional.len() != params.len() {
            let message = format!(
                "expected {} arguments, got {}",
                params.len(),
                call.positional.len()
            );
            return fail(ErrorCode::TypeArity, call.span, message);
        }
        let mut args = Vec::new();
        for (e, t) in call.positional.iter().zip(params.iter()) {
            args.push(self.check(call.scope, e, t)?);
        }
        let kind = CoreKind::Call(f, args, vec![]);
        Ok((Core::new(call.span.clone(), kind), (**result).clone()))
    }

    /// The static binding of 7.5. A declaration with type parameters is
    /// instantiated here as a built-in is, so its call keeps keyword
    /// arguments and the collection of variadic ones.
    fn static_call(&mut self, call: &Call, f: Function) -> Res<(Core, Type)> {
        let Type::Fun(_, result) = &f.ty else {
            let message = format!("cannot call a value of type {}", f.ty);
            return fail(ErrorCode::TypeCall, &call.function.span, message);
        };
        let keywords = bind_names(call, &f.params)?;
        let core = |f, args, keywords| {
            let kind = CoreKind::Call(f, args, keywords);
            Core::new(call.span.clone(), kind)
        };
        let (bound, extra) = call.positional.split_at(f.params.positional.len());
        let types = f.params.positional.iter().map(|(_, t)| t);
        let element = f.params.variadic.as_ref().map(|(_, t)| t);
        let collected = extra.iter().copied().zip(element.into_iter().cycle());
        let mut slots: Vec<Slot> = bound
            .iter()
            .copied()
            .zip(types)
            .chain(collected)
            .map(|(arg, t)| Slot {
                arg,
                pattern: t.clone(),
            })
            .collect();
        let count = slots.len();
        slots.extend(keywords.iter().map(|(_, arg, t)| Slot {
            arg,
            pattern: t.clone(),
        }));
        let names = keywords.iter().map(|(n, _, _)| n.clone());
        if f.type_vars.is_empty() {
            let mut args = Vec::new();
            for s in &slots {
                args.push(self.check(call.scope, s.arg, &s.pattern)?);
            }
            let given = names.zip(args.split_off(count)).collect();
            return Ok((core(f.core, args, given), (**result).clone()));
        }
        let (mut args, subst, ty) =
            self.instantiate(call, &call.name, &f.type_vars, &f.bounds, slots, result)?;
        let at: Vec<(Name, Type)> = f
            .bounds
            .iter()
            .filter(|(_, b)| needs_instance(b))
            .filter_map(|(v, _)| Some((v.clone(), self.zonk(subst.get(v)?))))
            .collect();
        if let CoreKind::Var(VarRef::Local(n)) = &*f.core.kind
            && let Some((v, t)) = at.iter().find(|(_, t)| !orders_natively(call.scope, t))
        {
            let v = v.split('@').next().unwrap_or(v);
            return fail(
                ErrorCode::TypeBound,
                call.span,
                format!(
                    "'{n}' is a local function, so its {} is ordered as Number and String are, and {t} is neither; declare the function at the top level to order it by its instance",
                    lask_syntax::types::var_display(v)
                ),
            );
        }
        let given = names.zip(args.split_off(count)).collect();
        Ok((core(instantiated(f.core, at), args, given), ty))
    }

    fn cast(&mut self, call: &Call) -> Res<(Core, Type)> {
        let Some(target) = call.expected else {
            let message = "cast requires an expected type from context";
            return fail(ErrorCode::TypeMismatch, call.span, message);
        };
        if !castable(target) {
            let message = format!("cast target must be a data type, got {target}");
            return fail(ErrorCode::TypeIllformed, call.span, message);
        }
        let ([arg], []) = (&call.positional[..], &call.keywords[..]) else {
            let message = "cast takes exactly one argument";
            return fail(ErrorCode::TypeArity, call.span, message);
        };
        let (c, _) = self.infer(call.scope, arg)?;
        let kind = CoreKind::Cast(c, target.clone());
        Ok((Core::new(call.span.clone(), kind), target.clone()))
    }

    fn builtin_call(&mut self, call: &Call, name: &Name, scheme: &Scheme) -> Res<(Core, Type)> {
        self.advise_pattern(call, name);
        if !call.keywords.is_empty() {
            let message = format!("'{name}' takes no keyword arguments");
            return fail(ErrorCode::TypeKeyword, call.span, message);
        }
        if call.positional.len() != scheme.params.len() {
            let params: Vec<String> = scheme.params.iter().map(Type::to_string).collect();
            let message = format!(
                "'{name}' expects {} arguments, got {}",
                params.len(),
                call.positional.len()
            );
            return Err(diag(ErrorCode::TypeArity, call.span, message)
                .note(format!(
                    "its signature is {name}({}): {}",
                    params.join(", "),
                    scheme.result
                ))
                .into());
        }
        let slots = call
            .positional
            .iter()
            .zip(&scheme.params)
            .map(|(arg, t)| Slot {
                arg,
                pattern: t.clone(),
            })
            .collect();
        let bounds = &scheme.bounds;
        let (args, subst, ty) =
            self.instantiate(call, name, &scheme.vars, bounds, slots, &scheme.result)?;
        let f = self.builtin_ref(call.scope, call.span, name, bounds, &subst);
        let kind = CoreKind::Call(f, args, vec![]);
        Ok((Core::new(call.span.clone(), kind), ty))
    }

    /// A pattern written as a literal is known before the call is
    /// reached: one that does not compile fails every call, which is
    /// said now (spec 15.3, 14.2).
    fn advise_pattern(&mut self, call: &Call, name: &str) {
        let takes = [
            "regex_test",
            "regex_full_test",
            "regex_match",
            "regex_replace",
        ];
        if takes.contains(&name)
            && let Some(pattern) = call.positional.get(1)
            && let ExprKind::Text(parts) = &*pattern.kind
            && let [TextPart::Chunk(_, text)] = &parts[..]
            && let Err(why) = Regex::new(text)
        {
            let message =
                format!("this pattern does not compile, so every call of {name} fails: {why}");
            self.advise(AdvisoryCode::RegexPattern, &pattern.span, message);
        }
    }

    // Instantiation (spec 4.4)

    /// The arguments of a generic function, what its type variables
    /// stand for, and the type of the call. What the expected type and
    /// every argument say contributes, in no particular order.
    fn instantiate(
        &mut self,
        call: &Call,
        name: &Name,
        vars: &[Name],
        bounds: &BTreeMap<Name, Bound>,
        mut slots: Vec<Slot>,
        result: &Type,
    ) -> Res<(Vec<Core>, Subst, Type)> {
        // The type variables of the callee and those of the declaration
        // around the call are both written T in practice: in a generic
        // declaration the callee's are renamed to what no source can
        // write.
        let apart = !call.scope.type_vars.is_empty();
        let mut result = result.clone();
        let mut vars = vars.to_vec();
        if apart {
            let renamed: Subst = vars
                .iter()
                .map(|v| (v.clone(), Type::Var(fresh(v))))
                .collect();
            for s in &mut slots {
                s.pattern = s.pattern.substitute(&renamed);
            }
            result = result.substitute(&renamed);
            vars = vars.iter().map(fresh).collect();
        }
        // What the expected type says before the arguments are looked
        // at. A variable it would make Any is left to them: every type
        // conforms to Any, so that says nothing of what is placed there.
        let mut given = Subst::new();
        if let Some(t) = call.expected {
            if match_types(&result, t, &mut given).is_err() {
                given.clear();
            }
            given.retain(|_, t| *t != Type::Any);
        }
        let generic = Generic {
            call,
            name,
            vars,
            result,
            given,
        };
        let (args, mut subst) =
            self.arguments_in_any_order(&generic, &slots, slots.len(), generic.given.clone())?;
        // What the expected type completes.
        let determined = |s: &Subst| generic.vars.iter().all(|v| s.contains_key(v));
        if !determined(&subst) {
            if let Some(t) = call.expected {
                let pattern = generic.result.substitute(&subst);
                self.unify(call.scope, call.span, &pattern, t, &mut subst)?;
            }
            if !determined(&subst) {
                return fail(
                    ErrorCode::TypeMismatch,
                    call.span,
                    format!("cannot instantiate the type of '{name}'; add a type annotation"),
                );
            }
        }
        let ty = generic.result.substitute(&subst);
        if !ty.is_well_formed() {
            let message = format!(
                "'{name}' would have the ill-formed result type {}",
                written(&ty)
            );
            return fail(ErrorCode::TypeIllformed, call.span, message);
        }
        let subst = declared(&subst);
        self.check_bounds(call.scope, call.span, name, bounds, &subst)?;
        Ok((args, subst, ty))
    }

    /// The arguments, with no regard to which comes first: where they
    /// determine one variable at different types, one of which every
    /// other conforms to, the variable is that one, as for the branches
    /// of one expression (4.3). The arguments are matched again with it
    /// known. Anything else reports as it did.
    fn arguments_in_any_order(
        &mut self,
        g: &Generic,
        slots: &[Slot],
        tries: usize,
        seed: Subst,
    ) -> Res<(Vec<Core>, Subst)> {
        let first = self.recover(|e| e.arguments(g, slots, seed.clone()));
        if tries == 0 || !matches!(first, Err(Failure::Error(_))) {
            return first;
        }
        let wider = self.widened(g, slots, &seed);
        if wider == seed {
            return first;
        }
        self.recover(|e| e.arguments_in_any_order(g, slots, tries - 1, wider))
            .or(first)
    }

    /// The variables that the arguments say different types of, each at
    /// the widest of them. Only one outside function types, and not one
    /// the expected type determined, is widened so.
    fn widened(&mut self, g: &Generic, slots: &[Slot], seed: &Subst) -> Subst {
        let mut found: BTreeMap<Name, Vec<Type>> = BTreeMap::new();
        for s in slots {
            if has_function(&s.pattern) {
                continue;
            }
            let Some(t) = self.type_alone(g.call.scope, s.arg) else {
                continue;
            };
            let mut says = Subst::new();
            if has_infer(&t) || t == Type::Any || match_types(&s.pattern, &t, &mut says).is_err() {
                continue;
            }
            for (v, t) in says {
                if g.vars.contains(&v) && !g.given.contains_key(&v) {
                    found.entry(v).or_default().push(t);
                }
            }
        }
        let mut seed = seed.clone();
        for (v, types) in found {
            let types = distinct(types);
            if types.len() < 2 {
                continue;
            }
            let (scope, span) = (g.call.scope, g.call.span);
            for w in &types {
                let widest = types
                    .iter()
                    .fold(true, |ok, t| self.conforms(scope, span, t, w) && ok);
                if widest {
                    seed.insert(v, w.clone());
                    break;
                }
            }
        }
        seed
    }

    /// The type an argument has on its own. What typing it records is
    /// left out, but for the declarations it elaborated on the way.
    fn type_alone(&mut self, scope: &Scope, e: &Expr) -> Option<Type> {
        let mark = self.st.mark();
        let found = self.infer(scope, e);
        let decls = found.is_ok().then(|| self.st.decls.clone());
        self.st.reset(mark);
        if let Some(decls) = decls {
            self.st.decls = decls;
        }
        Some(found.ok()?.1)
    }

    /// The arguments in source order, except that one which cannot be
    /// typed on its own is set aside and tried again once the others
    /// have determined the variables of its position: a call typed by
    /// its context, such as `cast`, may be any argument whose type
    /// another one fixes. Each keeps its place, so the order of
    /// evaluation is untouched (8.3).
    fn arguments(
        &mut self,
        g: &Generic,
        slots: &[Slot],
        mut subst: Subst,
    ) -> Res<(Vec<Core>, Subst)> {
        let scope = g.call.scope;
        let mut done: Vec<Option<Core>> = Vec::new();
        let mut uppers = Vec::new();
        for s in slots {
            let p = s.pattern.substitute(&subst);
            done.push(if scope.is_settled(&p) {
                Some(self.settled_argument(g, s.arg, &p)?)
            } else if is_empty_literal(s.arg) {
                // It takes the type the other arguments give its
                // position, whichever comes first.
                None
            } else {
                let found = self.attempt(|e| {
                    let mut subst = subst.clone();
                    let (core, _, new) = e.open_argument(g, s.arg, &p, &mut subst, false)?;
                    Ok((core, subst, new))
                })?;
                // Another argument may yet settle this position, and if
                // none does, the second try reports it.
                found.ok().map(|(core, found, new)| {
                    subst = found;
                    uppers.extend(new);
                    core
                })
            });
        }
        self.settle_uppers(g, &mut subst, &uppers)?;
        for (s, done) in slots.iter().zip(&mut done) {
            if done.is_some() {
                continue;
            }
            let p = s.pattern.substitute(&subst);
            *done = Some(if scope.is_settled(&p) {
                self.settled_argument(g, s.arg, &p)?
            } else {
                let (core, _, new) = self.open_argument(g, s.arg, &p, &mut subst, true)?;
                uppers.extend(new);
                core
            });
        }
        self.settle_uppers(g, &mut subst, &uppers)?;
        for u in &uppers {
            if let Some(t) = subst.get(&u.var).cloned()
                && !self.conforms(scope, &u.span, &t, &u.bound)
            {
                return Err(g.does_not_take(&u.span, &u.bound, &t, &u.pattern, &u.actual));
            }
        }
        // One bounded only by Any, and absent from the result, can be
        // nothing but Any.
        let in_result = g.result.vars();
        for u in uppers {
            if !in_result.contains(&u.var) {
                subst.entry(u.var).or_insert(Type::Any);
            }
        }
        Ok((done.into_iter().flatten().collect(), subst))
    }

    /// An argument whose position is settled. A function that does not
    /// conform is reported in the terms of the call, where that finds
    /// its parameter or its result at fault.
    fn settled_argument(&mut self, g: &Generic, arg: &Expr, p: &Type) -> Res<Core> {
        let scope = g.call.scope;
        let d = match self.attempt(|e| e.check(scope, arg, p))? {
            Ok(core) => return Ok(core),
            Err(d) => d,
        };
        if has_function(p)
            && let Ok((_, t)) = self.attempt(|e| e.infer(scope, arg))?
        {
            self.variance(g, &arg.span, p, &t)?;
        }
        Err((*d).into())
    }

    /// An argument whose position still has variables of the callee,
    /// which its type determines.
    fn open_argument(
        &mut self,
        g: &Generic,
        arg: &Expr,
        p: &Type,
        subst: &mut Subst,
        last_try: bool,
    ) -> Res<(Core, Type, Vec<Upper>)> {
        let (core, t) = self.infer_with_hint(g.call.scope, arg, p)?;
        if last_try && t == Type::Any {
            // An Any value may be placed only where Any is required.
            let p = written(p);
            let message = format!(
                "'{}' expects {p} here, and an Any value cannot be placed there; move it to a concrete type first with cast (15.8) or case (6.4)",
                g.name
            );
            return Err(diag(ErrorCode::TypeMismatch, &arg.span, message)
                .expected_actual(p, "Any")
                .into());
        }
        let (pattern, uppers) = self.variance(g, &arg.span, p, &t)?;
        self.unify(g.call.scope, &arg.span, &pattern, &t, subst)?;
        Ok((core, t, uppers))
    }

    /// A lambda takes the types of its parameters from the pattern where
    /// those are settled, and of its result once that is: until then the
    /// body determines it.
    fn infer_with_hint(&mut self, scope: &Scope, arg: &Expr, p: &Type) -> Res<(Core, Type)> {
        if let (ExprKind::Lambda(l), Type::Fun(ps, r)) = (&*arg.kind, p)
            && l.type_params.is_empty()
            && ps.iter().all(|p| scope.is_settled(p))
        {
            let result = scope.is_settled(r).then_some(&**r);
            return self.lambda_against(scope, &arg.span, l, ps, result);
        }
        self.infer(scope, arg)
    }

    /// Inside a function type, a parameter conforms the other way round
    /// and a result as it is (spec 4.4, Variance): a type already known
    /// is checked by conformance, and a variable of the callee where the
    /// argument takes a parameter is bounded from above by what it
    /// takes. Gives the pattern with what was checked so put in place,
    /// to be matched exactly, and the bounds found.
    fn variance(
        &mut self,
        g: &Generic,
        span: &Span,
        p: &Type,
        t: &Type,
    ) -> Res<(Type, Vec<Upper>)> {
        let mut uppers = Vec::new();
        let at = Position {
            g,
            span,
            pattern: p,
            actual: t,
        };
        let pattern = self.variance_in(&at, false, true, p, t, &mut uppers)?;
        Ok((pattern, uppers))
    }

    fn variance_in(
        &mut self,
        at: &Position,
        in_function: bool,
        covariant: bool,
        p: &Type,
        t: &Type,
        uppers: &mut Vec<Upper>,
    ) -> Res<Type> {
        let scope = at.g.call.scope;
        if in_function {
            if has_infer(t) {
                return Ok(p.clone());
            }
            let open = callee_vars(scope, p);
            if let Type::Var(v) = p
                && !covariant
                && open.contains(v)
            {
                uppers.push(Upper {
                    var: v.clone(),
                    bound: t.clone(),
                    span: at.span.clone(),
                    pattern: at.pattern.clone(),
                    actual: at.actual.clone(),
                });
                return Ok(t.clone());
            }
            if p != t && open.is_empty() {
                let (from, to) = if covariant { (t, p) } else { (p, t) };
                if self.conforms(scope, at.span, from, to) {
                    return Ok(t.clone());
                }
                return Err(if covariant {
                    at.g.does_not_return(at.span, t, p, at.pattern, at.actual)
                } else {
                    at.g.does_not_take(at.span, t, p, at.pattern, at.actual)
                });
            }
        }
        let Some(parts) = same_shape(p, t) else {
            return Ok(p.clone());
        };
        let is_function = matches!(p, Type::Fun(..));
        let last = parts.len().saturating_sub(1);
        let mut changed = Vec::new();
        for (i, (p, t)) in parts.into_iter().enumerate() {
            let covariant = covariant != (is_function && i != last);
            let in_function = in_function || is_function;
            changed.push(self.variance_in(at, in_function, covariant, p, t, uppers)?);
        }
        let mut changed = changed.into_iter();
        Ok(p.map_parts(|p| changed.next().unwrap_or_else(|| p.clone())))
    }

    /// A variable that only the parameters of function arguments bound
    /// is the greatest type they all take. Where that is Any it stays
    /// open until the end: Any is never chosen where it would become a
    /// result.
    fn settle_uppers(&mut self, g: &Generic, subst: &mut Subst, uppers: &[Upper]) -> Res<()> {
        let scope = g.call.scope;
        let vars: BTreeSet<&Name> = uppers.iter().map(|u| &u.var).collect();
        for v in vars {
            if subst.contains_key(v) {
                continue;
            }
            let mut of_var = uppers.iter().filter(|u| u.var == *v);
            let Some(first) = of_var.next() else { continue };
            let rest: Vec<&Upper> = of_var.collect();
            let greatest = rest
                .iter()
                .try_fold(first.bound.clone(), |t, u| meet(scope, &t, &u.bound));
            match greatest {
                Some(Type::Any) => {}
                Some(t) => {
                    subst.insert(v.clone(), t);
                }
                None => {
                    let apart = |u: &&&Upper| meet(scope, &first.bound, &u.bound).is_none();
                    if let Some(u) = rest.iter().find(apart) {
                        let message = format!(
                            "'{}' passes one type to functions that take {} and {}, and no type is both",
                            g.name, first.bound, u.bound
                        );
                        return Err(diag(ErrorCode::TypeMismatch, &u.span, message)
                            .expected_actual(written(&u.pattern), u.actual.to_string())
                            .into());
                    }
                }
            }
        }
        Ok(())
    }
}

/// A call of a function with type variables, which are as they stand in
/// the types of its parameters.
struct Generic<'c> {
    call: &'c Call<'c>,
    name: &'c Name,
    vars: Vec<Name>,
    result: Type,
    /// What the expected type determined.
    given: Subst,
}

/// A function argument whose variance is looked at, with the types of
/// the whole of it.
struct Position<'c> {
    g: &'c Generic<'c>,
    span: &'c Span,
    pattern: &'c Type,
    actual: &'c Type,
}

impl Generic<'_> {
    /// Said in the terms of the call (spec 4.4): what the callee passes
    /// a function argument, against what the function takes.
    fn does_not_take(
        &self,
        span: &Span,
        taken: &Type,
        passed: &Type,
        pattern: &Type,
        actual: &Type,
    ) -> Failure {
        let message = format!(
            "this function takes {taken}, but '{}' passes it {}",
            self.name,
            written(passed)
        );
        unfit(span, message, pattern, actual)
    }

    /// What the callee needs back from it, against what it returns.
    fn does_not_return(
        &self,
        span: &Span,
        returned: &Type,
        needed: &Type,
        pattern: &Type,
        actual: &Type,
    ) -> Failure {
        let message = format!(
            "this function returns {returned}, but '{}' needs {}",
            self.name,
            written(needed)
        );
        unfit(span, message, pattern, actual)
    }
}

fn unfit(span: &Span, message: String, pattern: &Type, actual: &Type) -> Failure {
    diag(ErrorCode::TypeMismatch, span, message)
        .expected_actual(written(pattern), actual.to_string())
        .into()
}

/// Hold the arguments of a call to the parameters of its callee (spec
/// 7.5). Gives the keyword arguments with the types of their parameters.
fn bind_names<'c>(call: &Call<'c>, params: &StaticParams) -> Res<Vec<(Name, &'c Expr, Type)>> {
    let StaticParams {
        positional,
        variadic,
        keywords,
        required,
    } = params;
    // Binding a positional or variadic parameter by name is reported
    // before the number of arguments.
    let by_position = |k: &Name| positional.iter().chain(variadic).any(|(n, _)| n == k);
    for (span, k, _) in &call.keywords {
        if by_position(k) {
            let message = format!("parameter '{k}' cannot be bound by keyword");
            return fail(ErrorCode::TypeKeyword, span, message);
        }
    }
    let (wanted, got) = (positional.len(), call.positional.len());
    if got < wanted || (got > wanted && variadic.is_none()) {
        let how = if got < wanted { "missing" } else { "too many" };
        let message = format!("{how} positional arguments: expected {wanted}, got {got}");
        let params: Vec<String> = positional
            .iter()
            .map(|(n, t)| format!("{n}: {t}"))
            .collect();
        let takes = if params.is_empty() {
            "no positional arguments".into()
        } else {
            format!("({})", params.join(", "))
        };
        return Err(diag(ErrorCode::TypeArity, call.span, message)
            .note(format!("'{}' takes {takes}", call.name))
            .into());
    }
    let mut given: Vec<(Name, &Expr, Type)> = Vec::new();
    for (span, k, e) in &call.keywords {
        if given.iter().any(|(n, _, _)| n == *k) {
            let message = format!("duplicate keyword argument: '{k}'");
            return fail(ErrorCode::TypeKeyword, span, message);
        }
        let Some((_, t)) = keywords.iter().find(|(n, _)| n == *k) else {
            let message = format!("unknown keyword argument: '{k}'");
            let d: Diagnostic = diag(ErrorCode::TypeKeyword, span, message)
                .suggesting(k, keywords.iter().map(|(n, _)| n));
            return Err(d.into());
        };
        given.push(((*k).clone(), e, t.clone()));
    }
    match required
        .iter()
        .find(|r| !given.iter().any(|(n, _, _)| n == *r))
    {
        None => Ok(given),
        Some(missing) => {
            let message = format!("missing keyword argument: '{missing}'");
            fail(ErrorCode::TypeKeyword, call.span, message)
        }
    }
}
