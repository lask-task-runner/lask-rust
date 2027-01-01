//! What a position of a module sees: the local bindings visible there,
//! and the call it sits in. For editor tooling.

use std::path::{Component, Path};

use crate::ast::*;
use crate::span::{Pos, Span};
use crate::token::Name;

/// A place in a file.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub file: &'a str,
    pub pos: Pos,
}

impl Place<'_> {
    /// Whether a span covers the place. Its end is exclusive, so that of
    /// two adjacent nodes only one matches at their boundary.
    pub fn is_in(self, span: &Span) -> bool {
        span.0.as_ref().is_some_and(|r| {
            r.start <= self.pos && self.pos < r.end && same_file(&r.file, self.file)
        })
    }
}

/// Whether two paths name one file, however `.` is written in them.
pub fn same_file(a: &str, b: &str) -> bool {
    fn parts(p: &str) -> impl Iterator<Item = Component<'_>> {
        let parts = Path::new(p).components();
        parts.filter(|c| *c != Component::CurDir)
    }
    a == b || parts(a).eq(parts(b))
}

/// The names of `local_bindings_at`, each once.
pub fn locals_at(module: &Module, place: Place) -> Vec<Name> {
    let mut names = Vec::new();
    for (name, _) in local_bindings_at(module, place) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The local bindings visible at a place, the innermost first, each with
/// the span of what binds it: the parameter, the statement, or the
/// variable of a `for` or `catch`. A name bound twice is listed at each
/// binding.
pub fn local_bindings_at(module: &Module, place: Place) -> Vec<(Name, Span)> {
    let mut walk = Walk {
        place,
        scopes: Vec::new(),
    };
    for decl in &module.decls {
        walk.decl(decl);
    }
    walk.scopes.into_iter().rev().flatten().collect()
}

struct Walk<'a> {
    place: Place<'a>,
    /// The scopes around the place, the outermost first.
    scopes: Vec<Vec<(Name, Span)>>,
}

impl Walk<'_> {
    fn decl(&mut self, decl: &Decl) {
        if !self.place.is_in(&decl.span) {
            return;
        }
        match &decl.kind {
            DeclKind::Value(v) => self.expr(&v.body),
            DeclKind::Function(f) => self.function(&f.params, &f.body),
            DeclKind::Instance(i) => i.methods.iter().for_each(|m| self.decl(m)),
            DeclKind::Class(c) => {
                for m in &c.methods {
                    if let Some(default) = &m.default
                        && self.place.is_in(&m.span)
                    {
                        self.function(&m.params, default);
                    }
                }
            }
            _ => {}
        }
    }

    fn function(&mut self, params: &[Param], body: &Expr) {
        self.scopes.push(param_sites(params));
        param_defaults(params).for_each(|d| self.expr(d));
        self.expr(body);
    }

    fn expr(&mut self, e: &Expr) {
        if !self.place.is_in(&e.span) {
            return;
        }
        match &*e.kind {
            ExprKind::Lambda(l) => self.function(&l.params, &l.body),
            ExprKind::For(x, xs, body) => {
                if self.place.is_in(&body.span) {
                    self.scopes.push(vec![(x.value.clone(), x.span.clone())]);
                    self.block(body);
                } else {
                    self.expr(xs);
                }
            }
            ExprKind::Try {
                body,
                catch,
                finally,
            } => {
                self.block(body);
                if let Some((name, handler)) = catch
                    && self.place.is_in(&handler.span)
                {
                    let bound = (name.value.clone(), name.span.clone());
                    self.scopes.push(vec![bound]);
                    self.block(handler);
                }
                finally.iter().for_each(|b| self.block(b));
            }
            ExprKind::Do(b) => self.block(b),
            ExprKind::If(c, then, otherwise) => {
                self.expr(c);
                self.block(then);
                otherwise.iter().for_each(|b| self.block(b));
            }
            _ => child_exprs(e).iter().for_each(|c| self.expr(c)),
        }
    }

    /// A binding of a block is visible only to the statements after it.
    fn block(&mut self, block: &Block) {
        if !self.place.is_in(&block.span) {
            return;
        }
        let mut bound = Vec::new();
        for stmt in &block.stmts {
            let (name, value) = binding(stmt);
            if self.place.is_in(&stmt.span) {
                self.scopes.push(bound);
                self.expr(&value);
                return;
            }
            bound.extend(name.map(|n| (n, stmt.span.clone())));
        }
        self.scopes.push(bound);
    }
}

/// The name a statement binds, if it does, and its expression.
fn binding(stmt: &Stmt) -> (Option<Name>, Expr) {
    match stmt.kind.as_binding(&stmt.span) {
        StmtKind::Bind { name, value, .. } => (Some(name), value),
        StmtKind::Expr(e) => (None, e),
        StmtKind::Function(..) => unreachable!("as_binding gives no function"),
    }
}

/// Every local binding of a module, as `local_bindings_at` gives them.
pub fn local_binding_sites(module: &Module) -> Vec<(Name, Span)> {
    let mut sites = Vec::new();
    module.decls.iter().for_each(|d| decl_sites(d, &mut sites));
    sites
}

fn decl_sites(decl: &Decl, out: &mut Vec<(Name, Span)>) {
    match &decl.kind {
        DeclKind::Value(v) => expr_sites(&v.body, out),
        DeclKind::Function(f) => function_sites(&f.params, &f.body, out),
        DeclKind::Instance(i) => i.methods.iter().for_each(|m| decl_sites(m, out)),
        DeclKind::Class(c) => {
            for m in &c.methods {
                if let Some(default) = &m.default {
                    function_sites(&m.params, default, out);
                }
            }
        }
        _ => {}
    }
}

fn function_sites(params: &[Param], body: &Expr, out: &mut Vec<(Name, Span)>) {
    out.extend(param_sites(params));
    param_defaults(params).for_each(|d| expr_sites(d, out));
    expr_sites(body, out);
}

fn expr_sites(e: &Expr, out: &mut Vec<(Name, Span)>) {
    let mut blocks: Vec<&Block> = Vec::new();
    match &*e.kind {
        ExprKind::Lambda(l) => out.extend(param_sites(&l.params)),
        ExprKind::For(x, _, body) => {
            out.push((x.value.clone(), x.span.clone()));
            blocks.push(body);
        }
        ExprKind::Try {
            body,
            catch,
            finally,
        } => {
            blocks.push(body);
            if let Some((name, handler)) = catch {
                out.push((name.value.clone(), name.span.clone()));
                blocks.push(handler);
            }
            blocks.extend(finally);
        }
        ExprKind::Do(b) => blocks.push(b),
        ExprKind::If(_, then, otherwise) => {
            blocks.push(then);
            blocks.extend(otherwise);
        }
        _ => {}
    }
    for stmt in blocks.iter().flat_map(|b| &b.stmts) {
        out.extend(binding(stmt).0.map(|n| (n, stmt.span.clone())));
    }
    child_exprs(e).iter().for_each(|c| expr_sites(c, out));
}

fn param_sites(params: &[Param]) -> Vec<(Name, Span)> {
    let site = |p: &Param| (p.name.clone(), p.span.clone());
    params.iter().map(site).collect()
}

/// A call as the dotted name of its callee, `["tf", "init"]`, and the
/// keyword arguments it already binds.
#[derive(Clone, Debug, PartialEq)]
pub struct EnclosingCall {
    pub callee: Vec<Name>,
    pub keywords: Vec<Name>,
}

/// The innermost call whose argument list a place sits in. Of its
/// keyword arguments, one the place is in is left out.
pub fn enclosing_call(module: &Module, place: Place) -> Option<EnclosingCall> {
    let mut found = None;
    for decl in module.decls.iter().filter(|d| place.is_in(&d.span)) {
        match &decl.kind {
            DeclKind::Value(v) => call_in(&v.body, place, &mut found),
            DeclKind::Function(f) => {
                param_defaults(&f.params).for_each(|d| call_in(d, place, &mut found));
                call_in(&f.body, place, &mut found);
            }
            _ => {}
        }
    }
    found
}

fn call_in(e: &Expr, place: Place, found: &mut Option<EnclosingCall>) {
    if !place.is_in(&e.span) {
        return;
    }
    if let ExprKind::Call(callee, args) = &*e.kind
        && callee.span.end().is_some_and(|end| place.pos >= end)
        && let Some(callee) = dotted_name(callee)
    {
        let bound = args.iter().filter(|a| !place.is_in(&a.span));
        *found = Some(EnclosingCall {
            callee,
            keywords: bound.filter_map(|a| a.keyword.clone()).collect(),
        });
    }
    child_exprs(e).iter().for_each(|c| call_in(c, place, found));
}

fn dotted_name(e: &Expr) -> Option<Vec<Name>> {
    match &*e.kind {
        ExprKind::Var(n) => Some(vec![n.clone()]),
        ExprKind::Dot(inner, field) => {
            let mut names = dotted_name(inner)?;
            names.push(field.value.clone());
            Some(names)
        }
        _ => None,
    }
}

/// The expressions directly inside an expression, in source order but
/// for the raw holes of a command, which come after the others.
pub fn child_exprs(e: &Expr) -> Vec<Expr> {
    let args = |args: &[Arg]| -> Vec<Expr> { args.iter().map(|a| a.value.clone()).collect() };
    let mut out = Vec::new();
    match &*e.kind {
        ExprKind::Text(parts) => part_exprs(parts, &mut out),
        ExprKind::Array(es) => out.extend(es.iter().cloned()),
        ExprKind::Object(fields) => out.extend(fields.iter().map(|(_, e)| e.clone())),
        ExprKind::Lambda(l) => {
            out.extend(param_defaults(&l.params).cloned());
            out.push(l.body.clone());
        }
        ExprKind::Call(f, given) => {
            out.push(f.clone());
            out.extend(args(given));
        }
        ExprKind::Dot(e, _)
        | ExprKind::Not(e)
        | ExprKind::Neg(e)
        | ExprKind::Async(e)
        | ExprKind::Await(e) => out.push(e.clone()),
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            out.extend([a.clone(), b.clone()]);
        }
        ExprKind::Do(b) => block_exprs(b, &mut out),
        ExprKind::If(c, then, otherwise) => {
            out.push(c.clone());
            block_exprs(then, &mut out);
            otherwise.iter().for_each(|b| block_exprs(b, &mut out));
        }
        ExprKind::Cond(c, a, b) => out.extend([c.clone(), a.clone(), b.clone()]),
        ExprKind::For(_, xs, body) => {
            out.push(xs.clone());
            block_exprs(body, &mut out);
        }
        ExprKind::Case(scrutinee, arms) => {
            out.extend(scrutinee.clone());
            for arm in arms {
                // The heads of types hold no expression.
                if let Some(CaseHeads::Values(es)) = &arm.heads {
                    out.extend(es.iter().cloned());
                }
                out.push(arm.body.clone());
            }
        }
        ExprKind::Try {
            body,
            catch,
            finally,
        } => {
            block_exprs(body, &mut out);
            catch.iter().for_each(|(_, b)| block_exprs(b, &mut out));
            finally.iter().for_each(|b| block_exprs(b, &mut out));
        }
        ExprKind::Command(_, env, parts) => {
            out.extend(env.clone());
            part_exprs(parts, &mut out);
        }
        ExprKind::Env {
            args: given,
            options,
            ..
        } => {
            out.extend(given.iter().flat_map(|a| args(a)));
            out.extend(options.iter().flat_map(|a| args(a)));
        }
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) | ExprKind::Var(_) => {}
    }
    out
}

fn block_exprs(block: &Block, out: &mut Vec<Expr>) {
    out.extend(block.stmts.iter().map(|s| binding(s).1));
}

fn part_exprs(parts: &[TextPart], out: &mut Vec<Expr>) {
    out.extend(parts.iter().filter_map(|p| match p {
        TextPart::Interp(e) => Some(e.clone()),
        _ => None,
    }));
    out.extend(parts.iter().filter_map(|p| match p {
        TextPart::Raw(e) => Some(e.clone()),
        _ => None,
    }));
}

/// The defaults of keyword parameters.
pub fn param_defaults(params: &[Param]) -> impl Iterator<Item = &Expr> {
    params.iter().filter_map(|p| match &p.kind {
        ParamKind::Keyword(default) => default.as_ref(),
        _ => None,
    })
}
