//! The core language: what elaboration turns a program into (spec 7.6).
//!
//! `if`, `for`, `case`, `try`, commands and the pipes are gone from it;
//! a call is positional arguments with the keyword arguments found valid
//! against the callee; and every function carries what binding it at run
//! time (8.3) and writing a reference to it (13.2) need.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::number::Number;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::{Refinement, Type};

use crate::resolve::Key;

/// A node with where it was written. Cloning one shares the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Core {
    pub span: Span,
    pub kind: Arc<CoreKind>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VarRef {
    Local(Name),
    /// A top-level declaration.
    Top(Key),
    /// A built-in, `stdin` among them, or one only the elaborator can
    /// name, whose name starts with `%`.
    Builtin(Name),
    /// A top-level declaration whose type parameters carry a class bound
    /// (spec 4.6), with the types those parameters have here. Each one
    /// with concrete types becomes a `Top` of the declaration
    /// specialized at them, so this is left only in a declaration that
    /// is generic itself, which nothing runs.
    Instance(Key, Vec<(Name, Type)>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CoreKind {
    Null,
    Bool(bool),
    Number(Number),
    /// A string without holes.
    Text(Arc<str>),
    /// An interpolated string.
    Concat(Vec<CorePart>),
    Var(VarRef),
    Array(Vec<Core>),
    /// An object literal that is a map with string keys (spec 4.3).
    Map(Vec<(Name, Core)>),
    /// An object literal that is a record.
    Record(Vec<(Name, Core)>),
    Lambda(Arc<Lambda>),
    /// Function, positional and keyword arguments. A keyword argument
    /// left out is filled from the callee's default at the call (8.3).
    Call(Core, Vec<Core>, Vec<(Name, Core)>),
    /// A field the type says is there (8.9).
    Dot(Core, Name),
    Index(IndexKind, Core, Core),
    If(Core, Core, Core),
    And(Core, Core),
    Or(Core, Core),
    Not(Core),
    Binary(BinaryOp, Core, Core),
    Do(Vec<CoreStmt>),
    Await(Core),
    /// An environment (8.8): its kind and arguments. The image of a
    /// container is a literal `image`, a registry reference, or
    /// `dockerfile`, a recipe (6.7).
    Env(EnvKind, Vec<(Name, Core)>),
    /// An environment with run options (6.7, 15.5), which never change
    /// its image.
    Runnable(Core, Vec<(Name, Core)>),
    /// `cast` with the type it casts to (15.8).
    Cast(Core, Type),
    /// The condition of a type head of a `case` (6.4): whether the value
    /// passes the check of `cast`. It converts nothing and never fails.
    IsType(Core, Type),
    /// The value, once it satisfies the contract of a refinement type
    /// (4.7), with what the check is of: `the value of 'port'`.
    Check(Core, Arc<Contract>, Arc<str>),
    /// Whether the value satisfies a contract: the other half of the
    /// condition of a refined type head (6.4).
    Holds(Core, Arc<Contract>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EnvKind {
    Local,
    Docker,
}

impl EnvKind {
    pub fn text(self) -> &'static str {
        match self {
            EnvKind::Local => "local",
            EnvKind::Docker => "docker",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CorePart {
    Text(Arc<str>),
    Expr(Core),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CoreStmt {
    Bind(Name, Core),
    Expr(Core),
}

impl CoreStmt {
    pub fn expr(&self) -> &Core {
        match self {
            CoreStmt::Bind(_, e) | CoreStmt::Expr(e) => e,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKind {
    Array,
    Map,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lambda {
    /// The name of the declaration, or `<lambda@line:column>` (13.2).
    pub name: Name,
    pub module: Name,
    pub positional: Vec<Name>,
    pub variadic: Option<Name>,
    /// Keyword parameters with their defaults, evaluated at the call
    /// that leaves them out (8.3). A required one has none.
    pub keywords: Vec<(Name, Option<Core>)>,
    pub body: Core,
    pub ty: Type,
    /// The parameters whose types are refined (4.7), in order: checked
    /// once every parameter is bound, before the body.
    pub checks: Vec<ParamCheck>,
    /// The name a block binds the lambda to, which the messages of its
    /// refinements call it by.
    pub called: Option<Name>,
}

/// A parameter whose type is refined (spec 4.7).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamCheck {
    pub name: Name,
    /// A failure does not show the value of a secret (6.10).
    pub secret: bool,
    pub contract: Arc<Contract>,
}

/// What the refinements in a type ask of its values beyond the type
/// (spec 4.7). A part that refines nothing has no contract.
#[derive(Clone, Debug, PartialEq)]
pub enum Contract {
    Where(Predicate),
    /// Every element.
    Array(Arc<Contract>),
    /// Every value.
    Map(Arc<Contract>),
    /// The fields named, where they are present.
    Record(Vec<(Name, Arc<Contract>)>),
    /// A union with a refined member: every member, with its contract if
    /// it has one. A value satisfies it by being of a member whose
    /// contract it satisfies.
    Union(Vec<(Type, Option<Arc<Contract>>)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Predicate {
    pub held: Refinement,
    /// As it is written.
    pub text: Arc<str>,
    /// The condition, in which the local `it` is the value.
    pub condition: Core,
    /// The contract of the type this one refines.
    pub inner: Option<Arc<Contract>>,
    /// The refined alias this is the predicate of, which a failure
    /// names.
    pub alias: Option<Name>,
}

impl Contract {
    /// The predicates, as written, each with how it is held.
    fn held_predicates(&self) -> Vec<(Refinement, Arc<str>)> {
        match self {
            Contract::Where(p) => {
                let mut out = p.inner.as_ref().map_or(vec![], |k| k.held_predicates());
                out.push((p.held, p.text.clone()));
                out
            }
            Contract::Array(k) | Contract::Map(k) => k.held_predicates(),
            Contract::Record(fields) => fields
                .iter()
                .flat_map(|(_, k)| k.held_predicates())
                .collect(),
            Contract::Union(members) => members
                .iter()
                .filter_map(|(_, k)| k.as_ref())
                .flat_map(|k| k.held_predicates())
                .collect(),
        }
    }

    pub fn predicates(&self) -> Vec<Arc<str>> {
        self.held_predicates().into_iter().map(|(_, p)| p).collect()
    }

    /// The ways its predicates are held, proved first.
    pub fn held(&self) -> Vec<Refinement> {
        let all = self.held_predicates();
        [Refinement::Proved, Refinement::Assumed]
            .into_iter()
            .filter(|r| all.iter().any(|(h, _)| h == r))
            .collect()
    }

    pub fn predicates_held(&self, held: Refinement) -> Vec<Arc<str>> {
        self.held_predicates()
            .into_iter()
            .filter(|(h, _)| *h == held)
            .map(|(_, p)| p)
            .collect()
    }

    /// The contract with only the predicates held this way, if there are
    /// any. A member of a union stays, unrefined, so that the union
    /// holds the same values.
    pub fn only_held(&self, held: Refinement) -> Option<Contract> {
        let inner = |k: &Arc<Contract>| k.only_held(held).map(Arc::new);
        match self {
            Contract::Where(p) => {
                let below = p.inner.as_ref().and_then(|k| k.only_held(held));
                if p.held == held {
                    Some(Contract::Where(Predicate {
                        inner: below.map(Arc::new),
                        ..p.clone()
                    }))
                } else {
                    below
                }
            }
            Contract::Array(k) => inner(k).map(Contract::Array),
            Contract::Map(k) => inner(k).map(Contract::Map),
            Contract::Record(fields) => {
                let kept: Vec<_> = fields
                    .iter()
                    .filter_map(|(n, k)| Some((n.clone(), inner(k)?)))
                    .collect();
                (!kept.is_empty()).then_some(Contract::Record(kept))
            }
            Contract::Union(members) => {
                let kept: Vec<_> = members
                    .iter()
                    .map(|(t, k)| (t.clone(), k.as_ref().and_then(inner)))
                    .collect();
                kept.iter()
                    .any(|(_, k)| k.is_some())
                    .then_some(Contract::Union(kept))
            }
        }
    }

    /// Put types in for type variables in the members of its unions.
    pub fn substitute(&self, types: &BTreeMap<Name, Type>) -> Contract {
        let sub = |k: &Arc<Contract>| Arc::new(k.substitute(types));
        match self {
            Contract::Where(p) => Contract::Where(Predicate {
                inner: p.inner.as_ref().map(sub),
                ..p.clone()
            }),
            Contract::Array(k) => Contract::Array(sub(k)),
            Contract::Map(k) => Contract::Map(sub(k)),
            Contract::Record(fields) => {
                Contract::Record(fields.iter().map(|(n, k)| (n.clone(), sub(k))).collect())
            }
            Contract::Union(members) => Contract::Union(
                members
                    .iter()
                    .map(|(t, k)| (t.substitute(types), k.as_ref().map(sub)))
                    .collect(),
            ),
        }
    }

    fn of_field(&self, name: &Name) -> Option<&Contract> {
        match self {
            Contract::Record(fields) => fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, k)| k.as_ref()),
            _ => None,
        }
    }
}

/// A type with the predicates its contract holds it to, for help and
/// hover (spec 4.7, 11.6): `Number where it > 0`.
///
/// Predicates of nested aliases that are held alike are joined, and
/// otherwise follow one another: `Number where!! it > 0 where it < 10`.
/// A refined part of a type is in parentheses, as in
/// `Array<(Number where it > 0)>`, which no grammar reads and which says
/// what is checked. A refined alias is shown by its name as well:
/// `Port (Number where it >= 1)`.
pub fn refined_type(t: &Type, contract: Option<&Contract>) -> String {
    match contract {
        Some(Contract::Where(p)) => match &p.alias {
            Some(alias) => format!("{alias} ({})", refined_where(t, p)),
            None => refined_where(t, p),
        },
        Some(k) => shaped_type(t, k, &|t, k| match k {
            Contract::Where(Predicate { alias: None, .. }) => {
                format!("({})", refined_type(t, Some(k)))
            }
            _ => refined_type(t, Some(k)),
        }),
        None => t.to_string(),
    }
}

fn refined_where(t: &Type, p: &Predicate) -> String {
    let mut chain = vec![p];
    while let Some(Contract::Where(q)) = chain[chain.len() - 1].inner.as_deref() {
        chain.push(q);
    }
    chain.reverse();
    let mut out = t.to_string();
    for run in chain.chunk_by(|a, b| a.held == b.held) {
        let written = match run {
            [one] => one.text.to_string(),
            several => several
                .iter()
                .map(|q| format!("({})", q.text))
                .collect::<Vec<_>>()
                .join(" && "),
        };
        out.push_str(&format!(" {} {written}", run[0].held.keyword()));
    }
    out
}

/// A type as a usage line shows it (spec 11.6): a part that is a refined
/// alias by the name of the alias, and any other without predicates.
pub fn aliased_type(t: &Type, contract: Option<&Contract>) -> String {
    match contract {
        Some(Contract::Where(Predicate {
            alias: Some(alias), ..
        })) => alias.to_string(),
        Some(Contract::Where(_)) | None => t.to_string(),
        Some(k) => shaped_type(t, k, &|t, k| aliased_type(t, Some(k))),
    }
}

/// A type whose parts with a contract are written by `part`.
fn shaped_type(t: &Type, contract: &Contract, part: &dyn Fn(&Type, &Contract) -> String) -> String {
    match (contract, t) {
        (Contract::Array(k), Type::Array(e)) => format!("Array<{}>", part(e, k)),
        (Contract::Map(k), Type::Map(key, v)) => format!("Map<{key}, {}>", part(v, k)),
        (Contract::Record(_), Type::Record(fields)) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(n, f)| {
                    let mark = if f.optional { "?" } else { "" };
                    let ty = match contract.of_field(n) {
                        Some(k) => part(&f.ty, k),
                        None => f.ty.to_string(),
                    };
                    format!("{n}{mark}: {ty}")
                })
                .collect();
            format!("Record<{}>", fields.join(", "))
        }
        (Contract::Union(members), _) => members
            .iter()
            .map(|(m, k)| match k {
                Some(k) => part(m, k),
                None => m.to_string(),
            })
            .collect::<Vec<_>>()
            .join(" | "),
        _ => t.to_string(),
    }
}

impl Core {
    pub fn new(span: Span, kind: CoreKind) -> Core {
        Core {
            span,
            kind: Arc::new(kind),
        }
    }

    pub fn local(span: &Span, name: impl Into<Name>) -> Core {
        Core::new(span.clone(), CoreKind::Var(VarRef::Local(name.into())))
    }

    pub fn top(span: &Span, key: Key) -> Core {
        Core::new(span.clone(), CoreKind::Var(VarRef::Top(key)))
    }

    pub fn builtin(span: &Span, name: &str) -> Core {
        Core::new(span.clone(), CoreKind::Var(VarRef::Builtin(name.into())))
    }

    /// A call of a built-in with positional arguments.
    pub fn call_builtin(span: &Span, name: &str, args: Vec<Core>) -> Core {
        Core::new(
            span.clone(),
            CoreKind::Call(Core::builtin(span, name), args, vec![]),
        )
    }

    pub fn lambda(span: &Span, lambda: Lambda) -> Core {
        Core::new(span.clone(), CoreKind::Lambda(Arc::new(lambda)))
    }

    /// The same place, holding something else.
    pub fn with(&self, kind: CoreKind) -> Core {
        Core::new(self.span.clone(), kind)
    }

    /// The expressions directly in this one. The defaults of keyword
    /// parameters are among them, being evaluated for a call. The
    /// predicates of contracts are not: they read only the value and the
    /// parameters, and reach nothing.
    pub fn children(&self) -> Vec<&Core> {
        use CoreKind::*;
        let mut out = Vec::new();
        match &*self.kind {
            Null | Bool(_) | Number(_) | Text(_) | Var(_) => {}
            Concat(parts) => out.extend(parts.iter().filter_map(|p| match p {
                CorePart::Expr(e) => Some(e),
                CorePart::Text(_) => None,
            })),
            Array(es) => out.extend(es),
            Map(kvs) | Record(kvs) | Env(_, kvs) => out.extend(kvs.iter().map(|(_, e)| e)),
            Lambda(l) => {
                out.extend(l.keywords.iter().filter_map(|(_, d)| d.as_ref()));
                out.push(&l.body);
            }
            Call(f, args, kws) => {
                out.push(f);
                out.extend(args);
                out.extend(kws.iter().map(|(_, e)| e));
            }
            Dot(e, _)
            | Not(e)
            | Await(e)
            | Cast(e, _)
            | IsType(e, _)
            | Check(e, _, _)
            | Holds(e, _) => out.push(e),
            Index(_, a, b) | And(a, b) | Or(a, b) | Binary(_, a, b) => out.extend([a, b]),
            If(a, b, c) => out.extend([a, b, c]),
            Do(stmts) => out.extend(stmts.iter().map(CoreStmt::expr)),
            Runnable(e, kvs) => {
                out.push(e);
                out.extend(kvs.iter().map(|(_, e)| e));
            }
        }
        out
    }

    /// This expression and everything in it.
    pub fn universe(&self) -> Vec<&Core> {
        let mut all = Vec::new();
        let mut ahead = vec![self];
        while let Some(c) = ahead.pop() {
            all.push(c);
            ahead.extend(c.children().into_iter().rev());
        }
        all
    }

    /// This node with each of its children replaced.
    pub fn map_children(&self, f: &mut dyn FnMut(&Core) -> Core) -> Core {
        use CoreKind::*;
        fn named(kvs: &[(Name, Core)], f: &mut dyn FnMut(&Core) -> Core) -> Vec<(Name, Core)> {
            kvs.iter().map(|(k, v)| (k.clone(), f(v))).collect()
        }
        let kind = match &*self.kind {
            Null | Bool(_) | Number(_) | Text(_) | Var(_) => return self.clone(),
            Concat(parts) => Concat(
                parts
                    .iter()
                    .map(|p| match p {
                        CorePart::Text(_) => p.clone(),
                        CorePart::Expr(e) => CorePart::Expr(f(e)),
                    })
                    .collect(),
            ),
            Array(es) => Array(es.iter().map(f).collect()),
            Map(kvs) => Map(named(kvs, f)),
            Record(kvs) => Record(named(kvs, f)),
            Env(kind, kvs) => Env(*kind, named(kvs, f)),
            Lambda(l) => {
                let keywords = l
                    .keywords
                    .iter()
                    .map(|(n, d)| (n.clone(), d.as_ref().map(&mut *f)))
                    .collect();
                Lambda(Arc::new(self::Lambda {
                    keywords,
                    body: f(&l.body),
                    ..(**l).clone()
                }))
            }
            Call(g, args, kws) => Call(f(g), args.iter().map(&mut *f).collect(), named(kws, f)),
            Dot(e, n) => Dot(f(e), n.clone()),
            Not(e) => Not(f(e)),
            Await(e) => Await(f(e)),
            Cast(e, t) => Cast(f(e), t.clone()),
            IsType(e, t) => IsType(f(e), t.clone()),
            Check(e, k, what) => Check(f(e), k.clone(), what.clone()),
            Holds(e, k) => Holds(f(e), k.clone()),
            Index(kind, a, b) => Index(*kind, f(a), f(b)),
            And(a, b) => And(f(a), f(b)),
            Or(a, b) => Or(f(a), f(b)),
            Binary(op, a, b) => Binary(*op, f(a), f(b)),
            If(a, b, c) => If(f(a), f(b), f(c)),
            Do(stmts) => Do(stmts
                .iter()
                .map(|s| match s {
                    CoreStmt::Bind(n, e) => CoreStmt::Bind(n.clone(), f(e)),
                    CoreStmt::Expr(e) => CoreStmt::Expr(f(e)),
                })
                .collect()),
            Runnable(e, kvs) => Runnable(f(e), named(kvs, f)),
        };
        self.with(kind)
    }

    /// Rebuild the tree from its leaves up, giving each node to `f` once
    /// its children are done.
    pub fn transform(&self, f: &mut dyn FnMut(Core) -> Core) -> Core {
        let inner = self.map_children(&mut |c| c.transform(f));
        f(inner)
    }

    /// Put types in for type variables wherever the tree carries a type:
    /// on functions, casts, type tests and contracts, and where it
    /// refers to a generic declaration.
    pub fn substitute(&self, types: &BTreeMap<Name, Type>) -> Core {
        use CoreKind::*;
        if types.is_empty() {
            return self.clone();
        }
        let contract = |k: &Arc<Contract>| Arc::new(k.substitute(types));
        self.transform(&mut |c| match &*c.kind {
            Lambda(l) => c.with(Lambda(Arc::new(self::Lambda {
                ty: l.ty.substitute(types),
                checks: l
                    .checks
                    .iter()
                    .map(|p| ParamCheck {
                        contract: contract(&p.contract),
                        ..p.clone()
                    })
                    .collect(),
                ..(**l).clone()
            }))),
            Cast(e, t) => c.with(Cast(e.clone(), t.substitute(types))),
            IsType(e, t) => c.with(IsType(e.clone(), t.substitute(types))),
            Check(e, k, what) => c.with(Check(e.clone(), contract(k), what.clone())),
            Holds(e, k) => c.with(Holds(e.clone(), contract(k))),
            Var(VarRef::Instance(key, at)) => c.with(Var(VarRef::Instance(
                key.clone(),
                at.iter()
                    .map(|(v, t)| (v.clone(), t.substitute(types)))
                    .collect(),
            ))),
            _ => c,
        })
    }

    /// Whether the node is the text of a string without holes.
    pub fn as_text(&self) -> Option<&Arc<str>> {
        match &*self.kind {
            CoreKind::Text(t) => Some(t),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(*self.kind, CoreKind::Null)
    }
}
