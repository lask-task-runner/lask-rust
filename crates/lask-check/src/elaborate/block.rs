//! Blocks (spec 6.5), `for`, and the expressions that choose between
//! branches: `if`, `?:`, `case` and `try` (6.2, 6.4, 6.9).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_syntax::ast::{
    Block, CaseArm, CaseHeads, Expr, ExprKind, Lambda as WrittenLambda, SType, Stmt, StmtKind,
};
use lask_syntax::code::{AdvisoryCode, ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, NamedBound, Type};

use super::decl::annotated_generic;
use super::expr::{generated_name, literal_text, plain_lambda, thunk, usable_as_value};
use super::infer::needs_inference;
use super::state::{Elab, Res, Scope, diag, fail, mismatch};
use super::types::checked;
use crate::core::{BinaryOp, Core, CoreKind, CoreStmt, Lambda, VarRef};

/// One of the branches of an expression that chooses between several.
enum Branch<'e> {
    Block(&'e Scope, &'e Block),
    /// An arm of a `case`, with what it knows of the scrutinee.
    Arm(Narrowed, &'e Expr),
}

/// The scope of an arm, in which the scrutinee is narrowed when it is a
/// name: the name is bound again, at the type of the arm.
struct Narrowed {
    scope: Scope,
    rebound: Option<(Name, Core)>,
}

/// The heads of an arm that matches, as they are elaborated.
struct Heads {
    condition: Core,
    narrowed: Narrowed,
    /// The members of the union that no later arm can get, with the
    /// place of the head that takes each.
    taken: Vec<(Type, Span)>,
}

/// An `if` as the two blocks it chooses between. `c ? a : b` is
/// `if (c) { a } else { b }` (spec 6.2).
fn as_if(e: &Expr) -> Option<(Expr, Block, Option<Block>)> {
    let block = |e: &Expr| Block {
        span: e.span.clone(),
        stmts: vec![Stmt {
            span: e.span.clone(),
            kind: StmtKind::Expr(e.clone()),
        }],
    };
    match &*e.kind {
        ExprKind::If(c, then, or) => Some((c.clone(), then.clone(), or.clone())),
        ExprKind::Cond(c, a, b) => Some((c.clone(), block(a), Some(block(b)))),
        _ => None,
    }
}

/// The type of an `async`, or of a list of them, as a `for` over one
/// gives: how it is spoken of.
fn handles(t: &Type) -> Option<(&'static str, &'static str)> {
    match t {
        Type::Async(_) => Some(("an async handle", "it is never awaited")),
        Type::Array(e) if matches!(**e, Type::Async(_)) => {
            Some(("async handles", "they are never awaited"))
        }
        _ => None,
    }
}

fn mentions(c: &Core, name: &Name) -> bool {
    matches!(&*c.kind, CoreKind::Var(VarRef::Local(n)) if n == name)
        || c.children().into_iter().any(|c| mentions(c, name))
}

/// A lambda that a block binds to a name: the messages of its
/// refinements call it by that, and not "the lambda".
fn called_by(name: &Name, core: Core) -> Core {
    let CoreKind::Lambda(l) = &*core.kind else {
        return core;
    };
    let body = match &*l.body.kind {
        CoreKind::Check(v, k, what) if &**what == "the result of the lambda" => {
            let what = format!("the result of {name}").into();
            l.body.with(CoreKind::Check(v.clone(), k.clone(), what))
        }
        _ => l.body.clone(),
    };
    core.with(CoreKind::Lambda(Arc::new(Lambda {
        called: Some(name.clone()),
        body,
        ..(**l).clone()
    })))
}

impl Elab<'_> {
    // Blocks

    /// The statements of a block. What is expected of the block is
    /// expected of its last statement, which gives it its value.
    pub fn block(
        &mut self,
        scope: &Scope,
        block: &Block,
        expected: Option<&Type>,
    ) -> Res<(Vec<CoreStmt>, Type)> {
        self.with_local_contracts(
            |_| {},
            |e| {
                let Some((last, init)) = block.stmts.split_last() else {
                    return match expected {
                        Some(t) if !matches!(t, Type::Void | Type::Any) => fail(
                            ErrorCode::TypeMismatch,
                            &block.span,
                            format!("an empty block has type Void, expected {t}"),
                        ),
                        _ => Ok((vec![], Type::Void)),
                    };
                };
                let mut scope = scope.clone();
                let mut cores = Vec::new();
                // The bindings of handles: each has to be used after.
                let mut bound = Vec::new();
                for stmt in init {
                    let (core, t) = e.statement(&scope, stmt)?;
                    if let CoreStmt::Bind(name, _) = &core {
                        scope.bind(name, t.clone());
                        if handles(&t).is_some() {
                            bound.push((cores.len(), &stmt.span, t));
                        }
                    }
                    cores.push(core);
                }
                let (core, ty) = e.last_statement(&scope, last, expected)?;
                cores.push(core);
                for (i, span, t) in bound {
                    let CoreStmt::Bind(name, _) = &cores[i] else {
                        continue;
                    };
                    // A later binding of the same name counts as a use:
                    // this never reports a handle that is used.
                    if let Some((what, never)) = handles(&t)
                        && !cores[i + 1..].iter().any(|s| mentions(s.expr(), name))
                    {
                        let message =
                            format!("'{name}' holds {what} that nothing refers to, so {never}");
                        e.advise(AdvisoryCode::AsyncUnused, span, message);
                    }
                }
                Ok((cores, ty))
            },
        )
    }

    fn statement(&mut self, scope: &Scope, stmt: &Stmt) -> Res<(CoreStmt, Type)> {
        match stmt.kind.as_binding(&stmt.span) {
            StmtKind::Expr(e) => {
                let choice = matches!(
                    &*e.kind,
                    ExprKind::If(..)
                        | ExprKind::Cond(..)
                        | ExprKind::Case(..)
                        | ExprKind::Try { .. }
                );
                // Its value is discarded, so a choice is not held to
                // having a type that Null joins (spec 4.3, 6.4).
                let (core, t) = if choice {
                    self.choice(scope, &e, None, true)?
                } else {
                    self.infer(scope, &e)?
                };
                if let Some((what, never)) = handles(&t) {
                    let message = format!("this statement discards {what}, so {never}");
                    self.advise(AdvisoryCode::AsyncUnused, &e.span, message);
                }
                Ok((CoreStmt::Expr(core), t))
            }
            binding => self.binding(scope, &stmt.span, &binding, None),
        }
    }

    fn last_statement(
        &mut self,
        scope: &Scope,
        stmt: &Stmt,
        expected: Option<&Type>,
    ) -> Res<(CoreStmt, Type)> {
        match stmt.kind.as_binding(&stmt.span) {
            StmtKind::Expr(e) => {
                let (core, t) = self.infer_or_check(scope, &e, expected)?;
                Ok((CoreStmt::Expr(core), t))
            }
            binding => {
                let (core, t) = self.binding(scope, &stmt.span, &binding, expected)?;
                match expected {
                    // An annotation has to fit what the block owes.
                    Some(u) if !scope.conforms(&t, u) => mismatch(&stmt.span, u, &t),
                    _ => Ok((core, t)),
                }
            }
        }
    }

    fn infer_or_check(
        &mut self,
        scope: &Scope,
        e: &Expr,
        expected: Option<&Type>,
    ) -> Res<(Core, Type)> {
        match expected {
            Some(t) => Ok((self.check(scope, e, t)?, t.clone())),
            None => self.infer(scope, e),
        }
    }

    /// A binding of a block. Its annotation is the type it has (spec
    /// 6.5); without one it has the type of its value.
    fn binding(
        &mut self,
        scope: &Scope,
        span: &Span,
        binding: &StmtKind,
        expected: Option<&Type>,
    ) -> Res<(CoreStmt, Type)> {
        let StmtKind::Bind {
            name,
            secret,
            ty,
            value,
        } = binding
        else {
            return fail(ErrorCode::TypeMismatch, span, "internal: not a binding");
        };
        // A lambda bound to a name has type parameters of its own when
        // the types of its parameters are inferred (spec 4.3, 6.1).
        if let ExprKind::Lambda(l) = &*value.kind {
            if ty.is_none() && l.params.iter().any(needs_inference) {
                let vars = self.type_vars_of(scope, &l.type_params)?;
                let inner = scope.with_lambda_vars(&vars);
                let result = l.result.as_ref();
                let (params, extra) =
                    self.infer_params(&inner, true, &l.params, result, &l.body)?;
                let lambda = WrittenLambda {
                    type_params: [&l.type_params[..], &extra[..]].concat(),
                    params,
                    ..l.clone()
                };
                if !lambda.type_params.is_empty() {
                    return self.generic_binding(scope, span, name, *secret, &value.span, &lambda);
                }
                let value = Expr::new(value.span.clone(), ExprKind::Lambda(lambda));
                return self.plain_binding(scope, span, name, *secret, None, &value, None);
            }
            if !l.type_params.is_empty() {
                if let Some(t) = ty {
                    return Err(annotated_generic(t));
                }
                return self.generic_binding(scope, span, name, *secret, &value.span, l);
            }
        }
        self.plain_binding(scope, span, name, *secret, ty.as_ref(), value, expected)
    }

    /// A local function with type parameters, which each reference puts
    /// types in for (spec 6.1).
    fn generic_binding(
        &mut self,
        scope: &Scope,
        span: &Span,
        name: &Name,
        secret: bool,
        at: &Span,
        l: &WrittenLambda,
    ) -> Res<(CoreStmt, Type)> {
        let vars = self.type_vars_of(scope, &l.type_params)?;
        for (p, (_, bound)) in l.type_params.iter().zip(&vars) {
            // A local function is not specialized (spec 4.6).
            if let Some(Bound::Class(_)) = bound {
                let written = &p.name.span;
                return fail(
                    ErrorCode::TypeIllformed,
                    if written.is_none() { at } else { written },
                    "a class bound is written on a type parameter of a top-level declaration, not of a local function; declare the function at the top level",
                );
            }
        }
        for p in &l.type_params {
            let Spanned { span, value: v } = &p.name;
            if scope.type_vars.contains(v) {
                return fail(
                    ErrorCode::NameDuplicate,
                    span,
                    format!(
                        "type parameter '{v}' is already a type parameter of the declaration it is written in"
                    ),
                );
            }
        }
        usable_as_value(at, "a lambda", &l.params)?;
        let inner = scope.with_lambda_vars(&vars);
        let (core, ty, _) = self.lambda(
            &inner,
            at,
            None,
            None,
            &l.params,
            l.result.as_ref(),
            &l.body,
        )?;
        let mark = at
            .start()
            .map_or("@".into(), |p| format!("@{}:{}", p.line, p.column));
        let apart = |v: &Name| -> Name { format!("{v}{mark}").into() };
        let renamed: BTreeMap<Name, Type> = vars
            .iter()
            .map(|(v, _)| (v.clone(), Type::Var(apart(v))))
            .collect();
        let ty = ty.substitute(&renamed);
        let bounds = Arc::make_mut(&mut self.st.local_bounds);
        for (v, bound) in &vars {
            if let Some(b) = bound {
                bounds.entry(apart(v)).or_insert_with(|| b.clone());
            }
        }
        Arc::make_mut(&mut self.st.local_contracts).remove(name);
        let core = self.apply_secrecy(span, name, secret, &ty, called_by(name, core))?;
        Ok((CoreStmt::Bind(name.clone(), core), ty))
    }

    #[allow(clippy::too_many_arguments)]
    fn plain_binding(
        &mut self,
        scope: &Scope,
        span: &Span,
        name: &Name,
        secret: bool,
        annotation: Option<&SType>,
        value: &Expr,
        expected: Option<&Type>,
    ) -> Res<(CoreStmt, Type)> {
        let (mut core, ty) = match annotation {
            Some(t) => {
                let t = self.type_of(scope, t)?;
                if t == Type::Void {
                    let message =
                        format!("'{name}' cannot be annotated Void: a Void value cannot be bound");
                    return fail(ErrorCode::TypeIllformed, span, message);
                }
                (self.check(scope, value, &t)?, t)
            }
            None => self.infer_or_check(scope, value, expected)?,
        };
        if matches!(&*value.kind, ExprKind::Lambda(_)) {
            core = called_by(name, core);
        }
        let core = self.apply_secrecy(span, name, secret, &ty, core)?;
        let contract = match annotation {
            Some(t) => self.contract_of(&scope.with_locals(Arc::default()), t)?,
            None => None,
        };
        let contracts = Arc::make_mut(&mut self.st.local_contracts);
        match &contract {
            Some(k) => contracts.insert(name.clone(), k.clone()),
            None => contracts.remove(name),
        };
        let core = checked(contract, format!("the value of '{name}'"), core);
        Ok((CoreStmt::Bind(name.clone(), core), ty))
    }

    /// `for (x in e) { ... }` is `map`, or `for_each` when the block has
    /// no value (spec 6.4).
    pub fn for_loop(
        &mut self,
        scope: &Scope,
        span: &Span,
        x: &Spanned<Name>,
        items: &Expr,
        body: &Block,
    ) -> Res<(Core, Type)> {
        let (core, t) = self.infer(scope, items)?;
        let element = match self.shape_as(scope, &t, Type::array) {
            Type::Array(e) => (*e).clone(),
            other => return mismatch(&items.span, &Type::array(Type::Any), &other),
        };
        let inner = scope.with_local(&x.value, element.clone());
        let (stmts, t) = self.with_local_contracts(
            |contracts| {
                contracts.remove(&x.value);
            },
            |e| e.block(&inner, body, None),
        )?;
        let each = plain_lambda(
            generated_name("lambda", &x.span),
            &scope.module,
            vec![x.value.clone()],
            Core::new(body.span.clone(), CoreKind::Do(stmts)),
            Type::fun(vec![element], t.clone()),
        );
        let (function, result) = match t {
            Type::Void => ("for_each", Type::Void),
            t => ("map", Type::array(t)),
        };
        let args = vec![core, Core::lambda(&body.span, each)];
        Ok((Core::call_builtin(span, function, args), result))
    }

    // Choices

    /// An `if`, `?:`, `case` or `try`. `discarded` says that nothing
    /// takes its value.
    pub fn choice(
        &mut self,
        scope: &Scope,
        e: &Expr,
        expected: Option<&Type>,
        discarded: bool,
    ) -> Res<(Core, Type)> {
        let span = &e.span;
        if let Some((condition, then, or)) = as_if(e) {
            let condition = self.check(scope, &condition, &Type::Bool)?;
            let Some(or) = or else {
                return self.if_alone(scope, span, condition, &then, expected, discarded);
            };
            let branches = [Branch::Block(scope, &then), Branch::Block(scope, &or)];
            let (cores, ty) = self.branches(scope, span, &branches, expected, discarded)?;
            let [then, or] = &cores[..] else {
                return fail(ErrorCode::TypeMismatch, span, "an if has two branches");
            };
            let kind = CoreKind::If(condition, then.clone(), or.clone());
            return Ok((Core::new(span.clone(), kind), ty));
        }
        match &*e.kind {
            ExprKind::Case(scrutinee, arms) => {
                self.case(scope, span, scrutinee.as_ref(), arms, expected, discarded)
            }
            ExprKind::Try {
                body,
                catch,
                finally,
            } => {
                let (core, ty) =
                    self.caught(scope, span, body, catch.as_ref(), expected, discarded)?;
                match finally {
                    None => Ok((core, ty)),
                    Some(finally) => {
                        let core = self.ensured(scope, span, core, &ty, finally)?;
                        Ok((core, ty))
                    }
                }
            }
            _ => self.infer(scope, e),
        }
    }

    /// The branches, against what is expected of them or, with nothing
    /// expected, as they agree ([`Elab::join`]).
    fn branches(
        &mut self,
        scope: &Scope,
        span: &Span,
        branches: &[Branch],
        expected: Option<&Type>,
        discarded: bool,
    ) -> Res<(Vec<Core>, Type)> {
        let Some(t) = expected else {
            return self.join(scope, span, branches, discarded);
        };
        let cores = branches
            .iter()
            .map(|b| Ok(self.branch(b, Some(t))?.0))
            .collect::<Res<_>>()?;
        Ok((cores, t.clone()))
    }

    fn branch(&mut self, branch: &Branch, expected: Option<&Type>) -> Res<(Core, Type)> {
        match branch {
            Branch::Block(scope, block) => {
                let (stmts, ty) = self.block(scope, block, expected)?;
                Ok((Core::new(block.span.clone(), CoreKind::Do(stmts)), ty))
            }
            Branch::Arm(narrowed, body) => {
                let (core, ty) = self.infer_or_check(&narrowed.scope, body, expected)?;
                let core = match &narrowed.rebound {
                    Some((name, value)) => core.with(CoreKind::Do(vec![
                        CoreStmt::Bind(name.clone(), value.clone()),
                        CoreStmt::Expr(core.clone()),
                    ])),
                    None => core,
                };
                Ok((core, ty))
            }
        }
    }

    /// Branches with nothing expected of them share one type (spec 4.3):
    /// that of the first that has one on its own other than Null, which
    /// the others are checked against, so that a call typed by its
    /// context, such as `fail(e)`, may be any of them. One of a wider
    /// type widens it. One that is null joins it with Null, which has to
    /// make a type, unless the value is discarded.
    fn join(
        &mut self,
        scope: &Scope,
        span: &Span,
        branches: &[Branch],
        discarded: bool,
    ) -> Res<(Vec<Core>, Type)> {
        let mut shared: Option<Type> = None;
        let mut null = false;
        let mut first_error = None;
        let mut cores: Vec<Option<Core>> = Vec::new();
        for b in branches {
            let Some(t) = &shared else {
                cores.push(match self.attempt(|e| e.branch(b, None))? {
                    Ok((core, Type::Null)) => {
                        null = true;
                        Some(core)
                    }
                    Ok((core, t)) => {
                        shared = Some(t);
                        Some(core)
                    }
                    Err(d) => {
                        first_error.get_or_insert(d);
                        None
                    }
                });
                continue;
            };
            let core = match self.attempt(|e| e.branch(b, Some(t)))? {
                Ok((core, _)) => core,
                Err(d) => match self.attempt(|e| e.branch(b, None))? {
                    Ok((core, Type::Null)) => {
                        null = true;
                        core
                    }
                    Ok((core, wider)) if scope.conforms(t, &wider) => {
                        shared = Some(wider);
                        core
                    }
                    _ => return Err((*d).into()),
                },
            };
            cores.push(Some(core));
        }
        let shared = match (shared, first_error) {
            (Some(t), _) => t,
            (None, _) if null => Type::Null,
            (None, Some(d)) => return Err((*d).into()),
            (None, None) => {
                let message = "these branches have no type";
                return fail(ErrorCode::TypeMismatch, span, message);
            }
        };
        // Those that had no type on their own.
        let mut all = Vec::new();
        for (core, b) in cores.into_iter().zip(branches) {
            all.push(match core {
                Some(core) => core,
                None => self.branch(b, Some(&shared))?.0,
            });
        }
        let ty = if !null || shared == Type::Null {
            shared
        } else if shared.is_data() {
            Type::union([shared, Type::Null])
        } else if discarded {
            shared
        } else {
            return fail(
                ErrorCode::TypeIllformed,
                span,
                format!(
                    "one branch is null and another is {shared}, and {shared} | Null is not a type: only a data type can be a member of a union"
                ),
            );
        };
        Ok((all, ty))
    }

    /// An `if` without an `else` (spec 6.4), which is null when its
    /// condition is false, or nothing for a block without a value.
    fn if_alone(
        &mut self,
        scope: &Scope,
        span: &Span,
        condition: Core,
        then: &Block,
        expected: Option<&Type>,
        discarded: bool,
    ) -> Res<(Core, Type)> {
        let branch = Branch::Block(scope, then);
        let (then, t) = match expected {
            Some(t) => {
                if *t != Type::Void && !self.conforms(scope, span, &Type::Null, t) {
                    return fail(
                        ErrorCode::TypeMismatch,
                        span,
                        format!(
                            "an if without else is null when its condition is false, and Null does not conform to {t}; add an else block"
                        ),
                    );
                }
                self.branch(&branch, Some(t))?
            }
            None => match self.attempt(|e| e.branch(&branch, None))? {
                Ok(found) => found,
                // A block typed by its context, such as fail(e), has none
                // here, and is checked as the Void an empty else has.
                Err(d) => match self.attempt(|e| e.branch(&branch, Some(&Type::Void)))? {
                    Ok(found) => found,
                    Err(_) => return Err((*d).into()),
                },
            },
        };
        let (ty, or) = match expected {
            Some(Type::Void) => (Type::Void, CoreKind::Do(vec![])),
            Some(t) => (t.clone(), CoreKind::Null),
            None if t == Type::Void => (t, CoreKind::Do(vec![])),
            None if discarded => (t, CoreKind::Null),
            None if t.is_data() => (Type::union([t, Type::Null]), CoreKind::Null),
            None => {
                return fail(
                    ErrorCode::TypeIllformed,
                    span,
                    format!(
                        "an if without else has the type {t} | Null, which is not a type: only a data type can be a member of a union; add an else block"
                    ),
                );
            }
        };
        let or = Core::new(span.clone(), or);
        let kind = CoreKind::If(condition, then, or);
        Ok((Core::new(span.clone(), kind), ty))
    }

    // case

    /// A `case` is a chain of `if`s (spec 6.4). With a scrutinee, that
    /// is bound first, so that it is evaluated once.
    fn case(
        &mut self,
        scope: &Scope,
        span: &Span,
        scrutinee: Option<&Expr>,
        arms: &[CaseArm],
        expected: Option<&Type>,
        discarded: bool,
    ) -> Res<(Core, Type)> {
        let (arms, or) = split_arms(span, arms)?;
        distinct_values(&arms)?;
        let mut conditions = Vec::new();
        let mut bodies = Vec::new();
        let mut bound = None;
        match scrutinee {
            None => {
                for (heads, body) in &arms {
                    conditions.push(self.bool_heads(scope, span, heads)?);
                    let rebound = None;
                    let scope = scope.clone();
                    bodies.push(Branch::Arm(Narrowed { scope, rebound }, body));
                }
                let narrowed = Narrowed {
                    scope: scope.clone(),
                    rebound: None,
                };
                bodies.push(Branch::Arm(narrowed, or));
            }
            Some(e) => {
                let scrutinee = self.scrutinee(scope, span, e, &arms)?;
                let mut taken: Vec<(Type, Span)> = Vec::new();
                for (heads, body) in &arms {
                    let heads = self.heads(&scrutinee, heads)?;
                    conditions.push(heads.condition);
                    bodies.push(Branch::Arm(heads.narrowed, body));
                    taken.extend(heads.taken);
                }
                distinct_types(&taken)?;
                bodies.push(Branch::Arm(scrutinee.without(&taken), or));
                bound = Some((scrutinee.name, scrutinee.core));
            }
        }
        let (mut cores, ty) = self.branches(scope, span, &bodies, expected, discarded)?;
        let mut chain = cores
            .pop()
            .unwrap_or(Core::new(span.clone(), CoreKind::Null));
        for (condition, body) in conditions.into_iter().zip(cores).rev() {
            let span = condition.span.to(&body.span);
            chain = Core::new(span, CoreKind::If(condition, body, chain));
        }
        if let Some((name, value)) = bound {
            let stmts = vec![CoreStmt::Bind(name, value), CoreStmt::Expr(chain)];
            chain = Core::new(span.clone(), CoreKind::Do(stmts));
        }
        Ok((chain, ty))
    }

    /// Without a scrutinee every head is a condition.
    fn bool_heads(&mut self, scope: &Scope, span: &Span, heads: &CaseHeads) -> Res<Core> {
        match heads {
            CaseHeads::Types(types) => match types.first() {
                Some(t) => fail(
                    ErrorCode::TypeMismatch,
                    &t.span,
                    "a type can only be the head of a case that has a scrutinee",
                ),
                None => Ok(any_of(span, vec![])),
            },
            CaseHeads::Values(values) => {
                let conditions = values.iter().map(|h| self.check(scope, h, &Type::Bool));
                Ok(any_of(span, conditions.collect::<Res<_>>()?))
            }
        }
    }

    fn scrutinee(
        &mut self,
        scope: &Scope,
        span: &Span,
        e: &Expr,
        arms: &[(&CaseHeads, &Expr)],
    ) -> Res<Scrutinee> {
        let by_type = arms.iter().any(|(h, _)| matches!(h, CaseHeads::Types(_)));
        let by_value = arms.iter().any(|(h, _)| matches!(h, CaseHeads::Values(_)));
        let mut scope = scope.clone();
        let local = match &*e.kind {
            ExprKind::Var(n) => scope.locals.get(n).cloned().map(|t| (n.clone(), t)),
            _ => None,
        };
        // A parameter whose type is still to be found, dispatched on by
        // type, is Any in the whole case: an arm narrows it as it does
        // an Any, so what it does with it is no use of the parameter.
        if by_type
            && let Some((n, t)) = &local
            && let Some(v) = self.open_var(t)
        {
            self.add_dispatch(&e.span, &v);
            scope.bind(n, Type::Any);
        }
        let (core, mut ty) = self.infer(&scope, e)?;
        if let Some(v) = self.open_var(&ty) {
            if by_type {
                self.add_dispatch(&e.span, &v);
                ty = Type::Any;
            } else {
                // One with value heads is used at the type of its heads.
                let mut types = Vec::new();
                for (heads, _) in arms {
                    if let CaseHeads::Values(values) = heads {
                        for h in values {
                            types.extend(self.head_type(&scope, h)?);
                        }
                    }
                }
                if !types.is_empty() {
                    ty = Type::union(types);
                    self.add_use(&e.span, &v, ty.clone());
                }
            }
        }
        // Only comparing it needs it to be comparable.
        let comparable = self.holds(&scope, NamedBound::Comparable, &ty);
        if by_value && !comparable {
            return fail(
                ErrorCode::TypeBound,
                &e.span,
                format!("values of type {ty} cannot be matched by case: it is not comparable"),
            );
        }
        let local = match &*e.kind {
            ExprKind::Var(n) if scope.locals.contains_key(n) => Some(n.clone()),
            _ => None,
        };
        Ok(Scrutinee {
            name: generated_name("case", span),
            span: span.clone(),
            at: e.span.clone(),
            core,
            ty,
            local,
            scope,
        })
    }

    /// The type of a value head, where it is known. The head is
    /// elaborated again against the scrutinee; this leaves nothing.
    fn head_type(&mut self, scope: &Scope, head: &Expr) -> Res<Option<Type>> {
        let found = self.attempt(|e| e.infer(scope, head))?;
        Ok(found.ok().map(|(_, t)| t).filter(Type::is_ground))
    }

    fn heads(&mut self, s: &Scrutinee, heads: &CaseHeads) -> Res<Heads> {
        let members = s.ty.members();
        let mut conditions = Vec::new();
        let mut matched = Vec::new();
        let mut taken = Vec::new();
        match heads {
            CaseHeads::Values(values) => {
                let mut types = Vec::new();
                for h in values {
                    types.push(self.head_type(&s.scope, h)?);
                }
                for (h, t) in values.iter().zip(types) {
                    let value = self.check(&s.scope, h, &s.ty)?;
                    let name = Core::local(&h.span, s.name.clone());
                    let equals = CoreKind::Binary(BinaryOp::Eq, name, value);
                    conditions.push(Core::new(h.span.clone(), equals));
                    if let Some(t) = t.filter(|t| members.contains(t)) {
                        // Only Null has no other value left.
                        if t == Type::Null {
                            taken.push((t.clone(), h.span.clone()));
                        }
                        matched.push(t);
                    }
                }
            }
            CaseHeads::Types(types) => {
                for st in types {
                    matched.push(self.type_head(s, st)?);
                }
                for (st, t) in types.iter().zip(&matched) {
                    let scope = s.scope.with_locals(Arc::default());
                    let core = |kind| Core::new(st.span.clone(), kind);
                    let name = || Core::local(&s.at, s.name.clone());
                    let is = core(CoreKind::IsType(name(), t.clone()));
                    // A refined head matches only what satisfies its
                    // predicate, so the rest of the type reaches the
                    // arms after it.
                    conditions.push(match self.contract_of(&scope, st)? {
                        Some(k) => core(CoreKind::And(is, core(CoreKind::Holds(name(), k)))),
                        None => {
                            taken.push((t.clone(), st.span.clone()));
                            is
                        }
                    });
                }
            }
        }
        Ok(Heads {
            condition: any_of(&s.span, conditions),
            narrowed: s.narrowed(matched),
            taken,
        })
    }

    /// A type head is one of the types that only the value tells.
    fn type_head(&mut self, s: &Scrutinee, head: &SType) -> Res<Type> {
        let t = self.type_of(&s.scope, head)?;
        match &s.ty {
            Type::Union(members) if members.contains(&t) => Ok(t),
            Type::Union(_) => {
                let message = format!("{t} is not a member of {}", s.ty);
                Err(diag(ErrorCode::TypeMismatch, &head.span, message)
                    .expected_actual(s.ty.to_string(), t.to_string())
                    .into())
            }
            Type::Any if t.is_data() && t.is_ground() => Ok(t),
            Type::Any => {
                let message = format!("a case type head must be a data type, got {t}");
                fail(ErrorCode::TypeIllformed, &head.span, message)
            }
            other => {
                let message =
                    format!("dispatching on a type requires a union or Any scrutinee, got {other}");
                fail(ErrorCode::TypeMismatch, &head.span, message)
            }
        }
    }

    // try

    fn caught(
        &mut self,
        scope: &Scope,
        span: &Span,
        body: &Block,
        catch: Option<&(Spanned<Name>, Block)>,
        expected: Option<&Type>,
        discarded: bool,
    ) -> Res<(Core, Type)> {
        let Some((error, handler)) = catch else {
            return self.branch(&Branch::Block(scope, body), expected);
        };
        let inner = scope.with_local(&error.value, Type::error());
        let branches = [Branch::Block(scope, body), Branch::Block(&inner, handler)];
        let (mut cores, ty) = self.branches(scope, span, &branches, expected, discarded)?;
        let handler = cores
            .pop()
            .unwrap_or(Core::new(span.clone(), CoreKind::Null));
        let handler = plain_lambda(
            generated_name("lambda", span),
            &scope.module,
            vec![error.value.clone()],
            handler,
            Type::fun(vec![Type::error()], ty.clone()),
        );
        let mut args: Vec<Core> = cores
            .into_iter()
            .map(|body| thunk("try", &scope.module, span, body, &ty))
            .collect();
        args.push(Core::lambda(span, handler));
        Ok((Core::call_builtin(span, "recover", args), ty))
    }

    /// `finally` is an internal built-in and not a use of `recover`: it
    /// also runs when the body is abandoned, which is no failure that
    /// `recover` catches (spec 6.9, 8.10).
    fn ensured(
        &mut self,
        scope: &Scope,
        span: &Span,
        body: Core,
        ty: &Type,
        finally: &Block,
    ) -> Res<Core> {
        let (after, t) = self.branch(&Branch::Block(scope, finally), None)?;
        let module = &scope.module;
        let args = vec![
            thunk("try", module, span, body, ty),
            thunk("finally", module, &finally.span, after, &t),
        ];
        Ok(Core::call_builtin(span, "%ensure", args))
    }
}

/// The scrutinee of a `case`, bound to a name no source can write.
struct Scrutinee {
    name: Name,
    /// Where the `case` is.
    span: Span,
    /// Where the scrutinee is.
    at: Span,
    core: Core,
    ty: Type,
    /// The local binding it is, which each arm narrows.
    local: Option<Name>,
    scope: Scope,
}

impl Scrutinee {
    /// Inside an arm the scrutinee has the type its heads selected.
    fn narrowed(&self, matched: Vec<Type>) -> Narrowed {
        let same = |n: &Name| self.scope.locals.get(n) == Some(&self.ty);
        match &self.local {
            Some(n) if !matched.is_empty() && same(n) => self.bound_at(n, Type::union(matched)),
            _ => self.unchanged(),
        }
    }

    /// In the `else` arm it has what is left once the members that the
    /// other arms take are gone. There is no type of no value, so with
    /// none left it keeps its type.
    fn without(&self, taken: &[(Type, Span)]) -> Narrowed {
        let Some(n) = self.local.as_ref().filter(|_| !taken.is_empty()) else {
            return self.unchanged();
        };
        let Some(declared @ Type::Union(members)) = self.scope.locals.get(n) else {
            return self.unchanged();
        };
        let left: Vec<Type> = members
            .iter()
            .filter(|m| !taken.iter().any(|(t, _)| t == *m))
            .cloned()
            .collect();
        if left.is_empty() {
            self.bound_at(n, declared.clone())
        } else {
            self.bound_at(n, Type::union(left))
        }
    }

    fn unchanged(&self) -> Narrowed {
        Narrowed {
            scope: self.scope.clone(),
            rebound: None,
        }
    }

    /// Bind the name again at a type. A single type goes through the
    /// conversion of `cast` (15.8), so that a record narrowed to a map
    /// is a map in the body. A type parameter has no check at run time,
    /// so its parts are converted as Any is: passed as they are.
    fn bound_at(&self, name: &Name, t: Type) -> Narrowed {
        if self.scope.locals.get(name) == Some(&t) {
            return self.unchanged();
        }
        let value = Core::local(&self.span, self.name.clone());
        let any = t.vars().into_iter().map(|v| (v, Type::Any)).collect();
        let value = match (&t, t.substitute(&any)) {
            (Type::Union(_), _) | (_, Type::Any) => value,
            (_, target) => Core::new(self.span.clone(), CoreKind::Cast(value, target)),
        };
        Narrowed {
            scope: self.scope.with_local(name, t),
            rebound: Some((name.clone(), value)),
        }
    }
}

/// An arm with several heads matches by any of them.
fn any_of(span: &Span, conditions: Vec<Core>) -> Core {
    let either = |a: Core, b: Core| Core::new(a.span.to(&b.span), CoreKind::Or(a, b));
    conditions
        .into_iter()
        .reduce(either)
        .unwrap_or_else(|| Core::new(span.clone(), CoreKind::Bool(false)))
}

/// The arms that match, and the body of the `else` arm, which is there
/// once and last (spec 6.4).
#[allow(clippy::type_complexity)]
fn split_arms<'e>(
    span: &Span,
    arms: &'e [CaseArm],
) -> Res<(Vec<(&'e CaseHeads, &'e Expr)>, &'e Expr)> {
    let wrong = |span: &Span, message: &str| {
        let d = Diagnostic::new(
            ErrorCode::SyntaxCaseElse,
            Stage::Syntax,
            span.clone(),
            message,
        );
        Err(d.into())
    };
    let Some((last, init)) = arms.split_last() else {
        return wrong(span, "a case expression requires an else arm");
    };
    let mut matching = Vec::new();
    for arm in init {
        match &arm.heads {
            Some(heads) => matching.push((heads, &arm.body)),
            None => {
                return wrong(
                    &arm.span,
                    "the else arm must be the last arm of a case expression",
                );
            }
        }
    }
    if last.heads.is_some() {
        return wrong(&last.span, "a case expression requires an else arm");
    }
    Ok((matching, &last.body))
}

/// Two literal heads of one value leave the later arm never selected.
/// Heads that are no literals are not compared.
fn distinct_values(arms: &[(&CaseHeads, &Expr)]) -> Res<()> {
    let mut seen = BTreeSet::new();
    for (heads, _) in arms {
        let CaseHeads::Values(values) = heads else {
            continue;
        };
        for h in values {
            let key = match &*h.kind {
                ExprKind::Null => "null".into(),
                ExprKind::Bool(b) => b.to_string(),
                ExprKind::Number(n) => n.generic(),
                _ => match literal_text(h) {
                    Some(t) => format!("{t:?}"),
                    None => continue,
                },
            };
            if seen.contains(&key) {
                return never_selected(&h.span, &key);
            }
            seen.insert(key);
        }
    }
    Ok(())
}

fn distinct_types(taken: &[(Type, Span)]) -> Res<()> {
    let mut seen = BTreeSet::new();
    for (t, span) in taken {
        if !seen.insert(t) {
            return never_selected(span, &t.to_string());
        }
    }
    Ok(())
}

fn never_selected(span: &Span, what: &str) -> Res<()> {
    fail(
        ErrorCode::TypeCaseDuplicate,
        span,
        format!("this case arm can never be selected: an earlier arm already matches {what}"),
    )
}
