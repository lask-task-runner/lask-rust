//! Functions (spec 6.1, 7.5): their parameters, and the types of those
//! written without one, found from how the body uses them (4.3).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_syntax::ast::{
    BUILTIN_TYPE_NAMES, Block, Expr, ExprKind, Param, ParamKind, SBound, SType, Stmt, StmtKind,
    TypeParam,
};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, Type, var_display};

use super::StaticParams;
use super::expr::generated_name;
use super::infer::{Subst, meet, needs_inference};
use super::state::{Elab, InferVar, Res, Scope, diag, distinct, fail};
use super::types::{checked, type_as_written};
use crate::core::{Core, Lambda, ParamCheck};

/// The parameters of a function as its body sees them.
struct ReadParams {
    params: StaticParams,
    /// The defaults of the keyword parameters, in order.
    defaults: Vec<(Name, Option<Core>)>,
    /// The scope of the body.
    scope: Scope,
    secrets: Vec<Name>,
}

/// Bind each parameter marked `!!` again at the top of the body, as a
/// binding marked so (spec 6.10). That is done on the expression as
/// written, so that it goes through the rules of any block.
fn with_secrets_bound(secrets: &[Name], body: &Expr) -> Expr {
    if secrets.is_empty() {
        return body.clone();
    }
    let span = &body.span;
    let stmt = |kind| Stmt {
        span: span.clone(),
        kind,
    };
    let mut stmts: Vec<Stmt> = secrets
        .iter()
        .map(|n| {
            stmt(StmtKind::Bind {
                name: n.clone(),
                secret: true,
                ty: None,
                value: Expr::new(span.clone(), ExprKind::Var(n.clone())),
            })
        })
        .collect();
    stmts.push(stmt(StmtKind::Expr(body.clone())));
    let span = span.clone();
    Expr::new(span.clone(), ExprKind::Do(Block { span, stmts }))
}

impl Elab<'_> {
    /// A lambda or a function declaration. Without a result annotation
    /// its body is checked against the result expected of it, if any, so
    /// that what needs an expected type in its last expression has one.
    #[allow(clippy::too_many_arguments)]
    pub fn lambda(
        &mut self,
        scope: &Scope,
        span: &Span,
        name: Option<&Name>,
        expected: Option<&Type>,
        params: &[Param],
        result: Option<&SType>,
        body: &Expr,
    ) -> Res<(Core, Type, StaticParams)> {
        // A lambda not bound to a name has no type parameters; for one
        // that is, the types have been inferred already, with them.
        let (params, _) = self.infer_params(scope, false, params, result, body)?;
        let read = self.read_params(scope, false, &params)?;
        let checks = self.param_checks(scope, &read.params, &params)?;
        let given = match result {
            Some(t) => Some(self.type_of(scope, t)?),
            None => expected.cloned(),
        };
        let body = with_secrets_bound(&read.secrets, body);
        let (core, ty) = self.with_local_contracts(
            // Inside the body a parameter is what its contract says, and
            // one that is not refined hides an outer binding that was.
            |contracts| {
                for p in &params {
                    contracts.remove(&p.name);
                }
                for c in &checks {
                    contracts.insert(c.name.clone(), c.contract.clone());
                }
            },
            |e| match given {
                Some(t) => Ok((e.check(&read.scope, &body, &t)?, t)),
                None => e.infer(&read.scope, &body),
            },
        )?;
        // A refined result is checked once the body has its value, with
        // the parameters in scope (spec 4.7).
        let contract = match result {
            Some(t) => {
                let scope = scope.with_locals(Arc::new(read.params.types()));
                self.contract_of(&scope, t)?
            }
            None => None,
        };
        let what = format!("the result of {}", name.map_or("the lambda", |n| n));
        let ty = read.params.function_type(ty);
        let lambda = Lambda {
            name: name
                .cloned()
                .unwrap_or_else(|| generated_name("lambda", span)),
            module: scope.module.clone(),
            positional: read
                .params
                .positional
                .iter()
                .map(|(n, _)| n.clone())
                .collect(),
            variadic: read.params.variadic.as_ref().map(|(n, _)| n.clone()),
            keywords: read.defaults,
            body: checked(contract, what, core),
            ty: ty.clone(),
            checks,
            called: None,
        };
        Ok((Core::lambda(span, lambda), ty, read.params))
    }

    /// The parameters whose types are refined. The predicate of each may
    /// read those declared before it (spec 4.7).
    fn param_checks(
        &mut self,
        scope: &Scope,
        read: &StaticParams,
        params: &[Param],
    ) -> Res<Vec<ParamCheck>> {
        let types = read.types();
        let mut before = scope.with_locals(Arc::default());
        let mut checks = Vec::new();
        for p in params {
            if let Some(t) = &p.ty
                && let Some(contract) = self.contract_of(&before, t)?
            {
                checks.push(ParamCheck {
                    name: p.name.clone(),
                    secret: p.secret,
                    contract,
                });
            }
            if let Some(t) = types.get(&p.name) {
                before.bind(&p.name, t.clone());
            }
        }
        Ok(checks)
    }

    /// Read a parameter list: the types, and the defaults, each in the
    /// scope of the parameters before it (spec 8.3). While `inferring`,
    /// a parameter whose type is to be found has an inference variable.
    fn read_params(&mut self, outer: &Scope, inferring: bool, params: &[Param]) -> Res<ReadParams> {
        let mut read = ReadParams {
            params: StaticParams::default(),
            defaults: vec![],
            scope: outer.clone(),
            secrets: vec![],
        };
        for p in params {
            let name = &p.name;
            let given = match &p.ty {
                Some(t) => Some(self.type_of(outer, t)?),
                None => None,
            };
            let ty = match &p.kind {
                ParamKind::Positional => {
                    let t = given.unwrap_or_else(|| self.unannotated(inferring, name));
                    no_void(&p.span, &t)?;
                    self.read_secret(p, &t, &mut read.secrets)?;
                    read.params.positional.push((name.clone(), t.clone()));
                    t
                }
                ParamKind::Variadic => {
                    let t = given.unwrap_or_else(|| Type::array(self.unannotated(inferring, name)));
                    let Type::Array(element) = &t else {
                        let message = "variadic parameter type must be Array<T>";
                        return fail(ErrorCode::TypeIllformed, &p.span, message);
                    };
                    read.params.variadic = Some((name.clone(), (**element).clone()));
                    t
                }
                ParamKind::Keyword(default) => {
                    let (core, t) = match (given, default) {
                        (Some(t), default) => {
                            no_void(&p.span, &t)?;
                            let core = match default {
                                Some(d) => Some(self.check(&read.scope, d, &t)?),
                                None => None,
                            };
                            (core, t)
                        }
                        (None, Some(d)) => {
                            let (core, t) = self.infer(&read.scope, d)?;
                            (Some(core), t)
                        }
                        (None, None) => (None, self.unannotated(inferring, name)),
                    };
                    self.read_secret(p, &t, &mut read.secrets)?;
                    if core.is_none() {
                        read.params.required.push(name.clone());
                    }
                    read.params.keywords.push((name.clone(), t.clone()));
                    read.defaults.push((name.clone(), core));
                    t
                }
            };
            read.scope.bind(name, ty);
        }
        Ok(read)
    }

    fn unannotated(&mut self, inferring: bool, name: &Name) -> Type {
        if inferring {
            self.new_infer_var(name)
        } else {
            Type::Any
        }
    }

    fn read_secret(&mut self, p: &Param, t: &Type, secrets: &mut Vec<Name>) -> Res<()> {
        if p.secret {
            self.check_secret_type(&p.span, &p.name, t)?;
            secrets.push(p.name.clone());
        }
        Ok(())
    }

    /// The parameters with the types of those without an annotation
    /// written in (spec 4.3). The body is checked once to find them,
    /// quietly; the check that follows, with them, is the one that
    /// reports, and holds the body to them as to written ones.
    ///
    /// A parameter used at no type becomes a type parameter, given with
    /// its bound, when the function is bound to a name (`generalize`).
    /// Otherwise it is `Any`, a function value having none.
    pub fn infer_params(
        &mut self,
        scope: &Scope,
        generalize: bool,
        params: &[Param],
        result: Option<&SType>,
        body: &Expr,
    ) -> Res<(Vec<Param>, Vec<TypeParam>)> {
        if !params.iter().any(needs_inference) {
            return Ok((params.to_vec(), vec![]));
        }
        let first = self.st.infer_next;
        let types = self.with_quiet(true, |e| {
            let read = e.read_params(scope, true, params)?;
            let given = match result {
                Some(t) => Some(e.type_of(scope, t)?),
                None => None,
            };
            let body = with_secrets_bound(&read.secrets, body);
            match given {
                Some(t) => {
                    e.check(&read.scope, &body, &t)?;
                }
                None => {
                    e.infer(&read.scope, &body)?;
                }
            }
            Ok(read.params.types())
        })?;
        let types: BTreeMap<Name, Type> =
            types.into_iter().map(|(n, t)| (n, self.zonk(&t))).collect();
        let inferred = params.iter().filter(|p| needs_inference(p));
        let vars = inferred.flat_map(|p| types[&p.name].vars());
        let open = distinct(vars.filter(|v| {
            let of_this = self.st.infer.get(v).is_some_and(|i| i.serial >= first);
            of_this && self.open_var(&Type::Var(v.clone())).is_some()
        }));
        let mut subst = Subst::new();
        let mut type_params = Vec::new();
        let mut names = self.new_type_names(scope);
        for v in open {
            let solved = match self.solve(scope, &self.st.infer[&v])? {
                Solved::At(t) => t,
                Solved::Generic(_) if !generalize => Type::Any,
                Solved::Generic(bound) => {
                    // A name no source can write, shown without the mark.
                    let name = names.next().unwrap_or_default();
                    let name: Name = format!("{name}%").into();
                    type_params.push(TypeParam {
                        name: Spanned::new(Span::NONE, name.clone()),
                        bound: bound.as_ref().map(bound_as_written),
                    });
                    Type::Var(name)
                }
            };
            subst.insert(v, solved);
        }
        Arc::make_mut(&mut self.st.infer).retain(|_, i| i.serial < first);
        let annotated = params.iter().map(|p| {
            let mut p = p.clone();
            if needs_inference(&p) {
                let t = types[&p.name].substitute(&subst);
                p.ty = Some(type_as_written(&p.span, &t));
            }
            p
        });
        Ok((annotated.collect(), type_params))
    }

    /// Names for type parameters that mean nothing yet in the module.
    fn new_type_names(&self, scope: &Scope) -> impl Iterator<Item = String> + use<> {
        let params = scope.type_vars.iter().map(|v| var_display(v));
        let aliases = self.global(&scope.module).types.keys().map(|n| &**n);
        let taken: BTreeSet<String> = params
            .chain(aliases)
            .chain(BUILTIN_TYPE_NAMES.iter().copied())
            .map(String::from)
            .collect();
        let letters = ["T", "U", "V", "W", "X", "Y", "Z"].map(String::from);
        let numbered = (1..).map(|i| format!("T{i}"));
        let names = letters.into_iter().chain(numbered);
        names.filter(move |n| !taken.contains(n))
    }

    /// A variable used at types is the greatest type that conforms to
    /// all of them. One used at none is the type of the one value put
    /// where it is, or a type parameter with the bounds its uses need.
    fn solve(&self, scope: &Scope, i: &InferVar) -> Res<Solved> {
        let Some((_, first)) = i.uppers.first() else {
            return Ok(match &i.lowers[..] {
                [one] => Solved::At(one.clone()),
                _ => Solved::Generic(needed_bound(&i.bounds)),
            });
        };
        let mut t = first.clone();
        for (span, at) in &i.uppers[1..] {
            t = match meet(scope, &t, at) {
                Some(both) => both,
                None => {
                    return fail(
                        ErrorCode::TypeMismatch,
                        span,
                        format!(
                            "'{}' is used as {t} and here as {at}, and no type is both; annotate the parameter",
                            i.origin
                        ),
                    );
                }
            };
        }
        // A type is dispatched on only in Any or a union (spec 6.4): a
        // use outside the case that narrows the parameter to one type
        // leaves nothing to dispatch on.
        let dispatchable = |t: &Type| matches!(t, Type::Any | Type::Union(_));
        if let Some(case) = &i.dispatch
            && !dispatchable(&t)
            && let Some((span, at)) = i.uppers.iter().find(|(_, u)| !dispatchable(u))
        {
            let place = match &case.0 {
                Some(r) => format!("{}:{}", r.file, r.start.line),
                None => "its case".into(),
            };
            let message = format!(
                "'{}' is dispatched on by type in a case, and used here as {at}; a type is dispatched on only in Any or a union, so annotate the parameter",
                i.origin
            );
            return Err(diag(ErrorCode::TypeMismatch, span, message)
                .note(format!("the case that dispatches on it is at {place}"))
                .into());
        }
        Ok(Solved::At(t))
    }
}

enum Solved {
    At(Type),
    Generic(Option<Bound>),
}

/// What the uses of a variable need, less what another of them entails.
fn needed_bound(bounds: &[Bound]) -> Option<Bound> {
    let all = distinct(bounds.iter().flat_map(|b| b.parts().to_vec()));
    let entailed = |b: &&Bound| all.iter().any(|c| c != *b && c.entails(b));
    let mut needed: Vec<Bound> = all.iter().filter(|b| !entailed(b)).cloned().collect();
    match needed.len() {
        0 if all.is_empty() => None,
        1 => needed.pop(),
        _ => Some(Bound::All(needed.into())),
    }
}

fn bound_as_written(bound: &Bound) -> SBound {
    match bound {
        Bound::Class(c) => SBound::Class(c.key.0.clone(), c.key.1.clone()),
        Bound::All(bs) => SBound::All(bs.iter().map(bound_as_written).collect()),
        b => SBound::Named(Spanned::new(Span::NONE, b.to_string().into())),
    }
}

fn no_void(span: &Span, t: &Type) -> Res<()> {
    if *t == Type::Void {
        let message = "Void cannot be a parameter type";
        return fail(ErrorCode::TypeIllformed, span, message);
    }
    Ok(())
}
