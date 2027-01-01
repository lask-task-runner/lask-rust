//! What an expression can be (spec 10.11, Resolution), and what secrets
//! it carries (Secret flow), read without evaluating the program.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use lask_check::access::Channel;
use lask_check::builtins;
use lask_check::core::{BinaryOp, Core, CoreKind, CoreStmt, EnvKind, Lambda, VarRef};
use lask_check::elaborate::{CoreDecl, CoreProgram};
use lask_check::resolve::Key;
use lask_eval::eval::{Evaluator, Run};
use lask_eval::events::SpanId;
use lask_eval::host::{Completed, FileOp, Host, Use};
use lask_eval::secrets::Secrets;
use lask_eval::task::{Evaluated, Stop, Task};
use lask_eval::value::{EnvValue, Failure, Scope, Value};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

use crate::facts::*;
use crate::image::HeadImage;
use crate::lazy::Lazy;

/// The run options that the listings of environments show (spec 11.4).
/// Those of [`ACCESS_OPTIONS`] decide what a use reaches.
pub const LISTED_OPTIONS: [&str; 11] = [
    "base_mount",
    "base_access",
    "volumes",
    "read_only",
    "tmpfs",
    "network",
    "egress",
    "publish",
    "dns",
    "dns_search",
    "add_hosts",
];

/// The run options that enter an access set (spec 10.11).
pub const ACCESS_OPTIONS: [&str; 5] = ["base_access", "volumes", "network", "egress", "publish"];

/// The steps that an expression that only computes may take. A bound in
/// steps and not in time, so that what is static does not depend on the
/// machine or its load.
const STEPS: i64 = 1_000_000;

/// Reads a program without running it.
pub struct Reader {
    program: Arc<CoreProgram>,
}

/// The declarations being read, each with what its parameters are bound
/// to.
type Seen<'a> = Rc<BTreeMap<Key, Binds<'a>>>;

/// Where an expression is read: in which declaration, with what its
/// locals are bound to.
#[derive(Clone)]
pub(crate) struct At<'a> {
    pub here: Key,
    pub binds: Binds<'a>,
    seen: Seen<'a>,
}

impl<'a> At<'a> {
    pub fn new(here: Key, binds: Binds<'a>) -> At<'a> {
        At {
            here,
            binds,
            seen: Seen::default(),
        }
    }

    pub fn bound(&self, name: &Name, value: Facts<'a>) -> At<'a> {
        let mut at = self.clone();
        Rc::make_mut(&mut at.binds).insert(name.clone(), value);
        at
    }

    /// Inside another declaration, its parameters bound to these.
    fn entering(&self, key: &Key, binds: Binds<'a>) -> At<'a> {
        let mut seen = self.seen.clone();
        Rc::make_mut(&mut seen).insert(key.clone(), binds.clone());
        At {
            here: key.clone(),
            binds,
            seen,
        }
    }
}

/// A call of a built-in: its name and positional arguments.
pub(crate) fn builtin_call(c: &Core) -> Option<(&str, &[Core])> {
    match &*c.kind {
        CoreKind::Call(f, args, kws) if kws.is_empty() => match &*f.kind {
            CoreKind::Var(VarRef::Builtin(name)) => Some((name, args)),
            _ => None,
        },
        _ => None,
    }
}

/// What is marked, when an expression is a call of `mark_secret`, which
/// `!!` is.
pub(crate) fn marked(c: &Core) -> Option<&Core> {
    match builtin_call(c)? {
        ("mark_secret", [inner]) => Some(inner),
        _ => None,
    }
}

/// Whether a value of a type can be, or hold, an environment.
pub fn holds_env(t: &Type) -> bool {
    match t {
        Type::Any | Type::Environment | Type::Runnable | Type::Var(_) => true,
        Type::Array(e) | Type::Async(e) | Type::Map(_, e) | Type::Fun(_, e) => holds_env(e),
        Type::Record(fields) => fields.values().any(|f| holds_env(&f.ty)),
        Type::Union(members) => members.iter().any(holds_env),
        _ => false,
    }
}

/// Whether a type can tell nothing of a secret.
fn is_scalar(t: &Type) -> bool {
    matches!(t, Type::Bool | Type::Number | Type::Null | Type::Void)
}

impl Reader {
    pub fn new(core: &CoreProgram) -> Reader {
        // The evaluator needs the declarations, and nothing of what the
        // editor does.
        let program = CoreProgram {
            entry: core.entry.clone(),
            base: core.base.clone(),
            decls: core.decls.clone(),
            roots: vec![],
            internal: BTreeSet::new(),
            commands: core.commands.clone(),
            dispatched: core.dispatched.clone(),
            command_uses: vec![],
            schema_uses: vec![],
            hover: vec![],
            advisories: vec![],
            instances: BTreeMap::new(),
        };
        Reader {
            program: Arc::new(program),
        }
    }

    pub(crate) fn decls(&self) -> &BTreeMap<Key, Arc<CoreDecl>> {
        &self.program.decls
    }

    /// The declaration, when it is a function.
    pub(crate) fn function(&self, key: &Key) -> Option<(&CoreDecl, &Arc<Lambda>)> {
        let decl = self.decls().get(key)?;
        match &*decl.core.kind {
            CoreKind::Lambda(lambda) => Some((decl, lambda)),
            _ => None,
        }
    }

    /// What an expression can be, and what it carries: nothing, where its
    /// type is one that can tell nothing of a secret.
    pub(crate) fn reach<'a>(&'a self, at: &At<'a>, c: &'a Core) -> Facts<'a> {
        let at = at.clone();
        Facts::new(move || {
            let parts = self.parts(&at, c);
            let flow = parts.flow;
            Parts {
                flow: Lazy::new(move || {
                    if self.is_scalar(c) {
                        Flow::default()
                    } else {
                        flow.get().clone()
                    }
                }),
                ..parts
            }
        })
    }

    /// Whether the type of an expression can tell nothing of a secret, as
    /// far as that is known without the annotations of the checker.
    fn is_scalar(&self, c: &Core) -> bool {
        use CoreKind::*;
        match &*c.kind {
            Null | Bool(_) | Number(_) | And(..) | Or(..) | Not(_) | IsType(..) | Holds(..) => true,
            Check(a, _, _) => self.is_scalar(a),
            Binary(BinaryOp::Add, a, b) => self.is_scalar(a) || self.is_scalar(b),
            Binary(..) => true,
            Cast(_, t) => is_scalar(t),
            Call(f, _, _) => match &*f.kind {
                Var(VarRef::Builtin(name)) => {
                    builtins::scheme(name).is_some_and(|s| is_scalar(&s.result))
                }
                Var(VarRef::Top(key)) => match self.decls().get(key).map(|d| &d.ty) {
                    Some(Type::Fun(_, result)) => is_scalar(result),
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        }
    }

    fn parts<'a>(&'a self, at: &At<'a>, c: &'a Core) -> Parts<'a> {
        use CoreKind::*;
        let go = |e: &'a Core| self.reach(at, e);
        let all = |es: &[&'a Core]| -> Vec<Facts<'a>> { es.iter().map(|e| go(e)).collect() };
        match &*c.kind {
            Null => Parts::value(Static::Null),
            Bool(b) => Parts::value(Static::Bool(*b)),
            Number(n) => Parts::value(Static::Number(n.clone())),
            Text(t) => Parts::value(Static::Text(t.clone())),
            Array(es) => {
                let items: Vec<Facts<'a>> = es.iter().map(go).collect();
                Parts {
                    known: known_if_all(items.clone(), Static::Array),
                    ..Parts::union(items)
                }
            }
            Map(kvs) => self.literal(at, kvs, Static::Map),
            Record(kvs) => self.literal(at, kvs, Static::Record),
            Env(EnvKind::Local, _) => Parts::target(Some(bare(HeadImage::Local))),
            Env(EnvKind::Docker, args) => Parts::target(HeadImage::of(args).map(bare)),
            Runnable(env, options) => self.runnable(at, env, options),
            Call(f, pos, kws) => {
                if let Some(parts) = self.call(at, c, f, pos, kws) {
                    return parts;
                }
                Parts::union(all(&c.children()))
            }
            Cast(e, _) => go(e).parts().clone().unvalued(),
            // A value checked against a refinement is the value: where the
            // check fails, nothing after it runs (spec 4.7).
            Check(e, _, _) => go(e).parts().clone(),
            // Named and not called, it marks what is not followed from
            // here.
            Var(VarRef::Builtin(n)) if **n == *"mark_secret" => {
                let secret = unnamed_secret(&at.here, &c.span);
                Facts::unknown().marked(secret).parts().clone()
            }
            Var(VarRef::Local(x)) => match at.binds.get(x) {
                Some(v) => v.parts().clone(),
                None => Parts::unknown(),
            },
            Var(VarRef::Top(key)) => self.top(at, key),
            Lambda(lambda) => {
                let mut inner = at.clone();
                let binds = Rc::make_mut(&mut inner.binds);
                let keywords = lambda.keywords.iter().map(|(k, _)| k);
                lambda.positional.iter().chain(keywords).for_each(|x| {
                    binds.remove(x);
                });
                let body = self.reach(&inner, &lambda.body);
                let function = Function::Lambda(lambda, at.binds.clone(), at.here.clone());
                Parts {
                    functions: Lazy::new(move || vec![function]),
                    flow: Lazy::new(move || body.flow().clone()),
                    ..Parts::unknown()
                }
            }
            Index(_, table, key) => match (&*table.kind, key.as_text()) {
                (Var(VarRef::Top(top)), Some(k)) if self.entry(top, k).is_some() => {
                    go(self.entry(top, k).unwrap_or(c)).parts().clone()
                }
                _ => Parts::union(all(&[table, key])),
            },
            Dot(e, k) => {
                if let Var(VarRef::Top(top)) = &*e.kind
                    && let Some(entry) = self.entry(top, k)
                {
                    return go(entry).parts().clone();
                }
                let v = go(e);
                let field = v.parts().fields.get().as_ref().and_then(|f| f.get(k));
                match field {
                    Some(field) => field.parts().clone(),
                    None => Parts::union(vec![v]),
                }
            }
            If(_, a, b) => go(a).join(go(b)).parts().clone(),
            Do(stmts) => self.block(at, stmts),
            _ => Parts::union(all(&c.children())),
        }
    }

    fn literal<'a>(
        &'a self,
        at: &At<'a>,
        entries: &'a [(Name, Core)],
        make: fn(Vec<(Name, Static)>) -> Static,
    ) -> Parts<'a> {
        let values: Vec<Facts<'a>> = entries.iter().map(|(_, e)| self.reach(at, e)).collect();
        let named = values.clone();
        let known = known_if_all(values.clone(), move |vs| {
            make(entries.iter().map(|(k, _)| k.clone()).zip(vs).collect())
        });
        Parts {
            known,
            fields: Lazy::new(move || {
                Some(entries.iter().map(|(k, _)| k.clone()).zip(named).collect())
            }),
            ..Parts::union(values)
        }
    }

    fn runnable<'a>(
        &'a self,
        at: &At<'a>,
        env: &'a Core,
        options: &'a [(Name, Core)],
    ) -> Parts<'a> {
        let env = self.reach(at, env);
        let (base, at) = (env.clone(), at.clone());
        let envs = move || {
            let mut shown = BTreeMap::new();
            let mut via = None;
            let mut flows: BTreeMap<Channel, Flow> = BTreeMap::new();
            for (name, option) in options {
                let v = self.reach(&at, option);
                if LISTED_OPTIONS.contains(&&**name) {
                    let v = self.evaluated(&at, option, v.clone());
                    let value = match v.value() {
                        Some(value) => {
                            via = via.or_else(|| v.known().via.clone());
                            OptionValue::Known(value.clone())
                        }
                        None if v.envs().param => OptionValue::FromParam,
                        None => OptionValue::Computed,
                    };
                    shown.entry(name.clone()).or_insert(value);
                }
                for (channel, flow) in option_flows(name, &v) {
                    let known = flows.remove(&channel).unwrap_or_default();
                    flows.insert(channel, known.join(&flow));
                }
            }
            flows.retain(|_, flow| flow.carries());
            let base = base.envs();
            let targets = base.targets.iter().map(|t| {
                let mut secrets = t.secrets.clone();
                for (channel, flow) in &flows {
                    let known = secrets.remove(channel).unwrap_or_default();
                    secrets.insert(channel.clone(), known.join(flow));
                }
                Target {
                    head: t.head.clone(),
                    options: shown.clone(),
                    via: t.via.as_ref().or(via.as_ref()).cloned(),
                    secrets,
                }
            });
            Envs {
                targets: targets.collect(),
                ..*base
            }
        };
        Parts {
            envs: Lazy::new(envs),
            ..env.parts().clone().unvalued()
        }
    }

    /// The calls that are read as more than their parts.
    fn call<'a>(
        &'a self,
        at: &At<'a>,
        c: &'a Core,
        f: &'a Core,
        pos: &'a [Core],
        kws: &'a [(Name, Core)],
    ) -> Option<Parts<'a>> {
        let go = |e: &'a Core| self.reach(at, e);
        let key = match &*f.kind {
            CoreKind::Var(VarRef::Top(key)) => key,
            _ => {
                // The tables a library builds a set of variables with keep
                // their keys, so that what each variable carries is still
                // known: a merge is both tables, the later winning, an
                // entry filtered out is kept, and a reduction over nothing
                // is its initial value.
                return match builtin_call(c)? {
                    ("mark_secret", [inner]) => {
                        let secret = unnamed_secret(&at.here, &c.span);
                        Some(go(inner).marked(secret).parts().clone())
                    }
                    ("merge", [a, b]) => {
                        let (a, b) = (go(a), go(b));
                        let both = vec![a.clone(), b.clone()];
                        Some(Parts {
                            fields: Lazy::new(move || {
                                let (mut fields, later) = (a.entries()?, b.entries()?);
                                fields.extend(later);
                                Some(fields)
                            }),
                            ..Parts::union(both)
                        })
                    }
                    ("from_entries", [entries]) => {
                        Some(go(table_of(entries)?).parts().clone().unvalued())
                    }
                    ("reduce", [items, initial, _])
                        if go(items).value() == Some(&Static::Array(vec![])) =>
                    {
                        Some(go(initial).parts().clone())
                    }
                    _ => None,
                };
            }
        };
        let (decl, lambda) = self.function(key)?;
        let given = self.call_binds(at, &c.span, lambda, pos, kws);
        let result = |binds| self.reach(&at.entering(key, binds), &lambda.body);
        let Some(before) = at.seen.get(key) else {
            let result = result(given);
            return Some(self.evaluated(at, c, result).parts().clone());
        };
        // A call that comes back to a function being read: it gives what
        // the arguments do, and an environment made from them, unless they
        // add nothing to those of an earlier call.
        let arguments = pos.iter().chain(kws.iter().map(|(_, e)| e)).map(go);
        let arguments = Parts::union(arguments.collect());
        let returns_env = match &decl.ty {
            Type::Fun(_, result) => holds_env(result),
            _ => true,
        };
        if returns_env {
            let wider = widened(before, &given);
            if wider != *before {
                let arguments = Facts::from(arguments);
                return Some(arguments.join(result(wider)).parts().clone());
            }
        }
        Some(arguments)
    }

    fn top<'a>(&'a self, at: &At<'a>, key: &'a Key) -> Parts<'a> {
        let Some(decl) = self.decls().get(key) else {
            return Parts::unknown();
        };
        let being_read = at.seen.contains_key(key);
        let inside = at.entering(key, Binds::default());
        if let CoreKind::Lambda(lambda) = &*decl.core.kind {
            // A function as a value carries what its body does, which a
            // call of it may return.
            let flow = match being_read {
                true => Lazy::new(Flow::default),
                false => {
                    let body = self.reach(&inside, &lambda.body);
                    Lazy::new(move || body.flow().clone())
                }
            };
            return Parts {
                functions: Lazy::new(move || vec![Function::Top(key.clone())]),
                flow,
                ..Parts::unknown()
            };
        }
        if being_read {
            return Parts::unknown();
        }
        match marked(&decl.core) {
            Some(inner) => {
                let secret = Secret {
                    decl: key.clone(),
                    name: key.1.clone(),
                    kind: SecretKind::Value,
                    span: decl.core.span.clone(),
                };
                let value = self.reach(&inside, inner);
                value.marked(secret).parts().clone()
            }
            None => self.reach(&inside, &decl.core).parts().clone(),
        }
    }

    /// The expression of an entry of a top-level table or record written
    /// as a literal.
    fn entry(&self, key: &Key, name: &str) -> Option<&Core> {
        match &*self.decls().get(key)?.core.kind {
            CoreKind::Map(kvs) | CoreKind::Record(kvs) => {
                kvs.iter().find(|(k, _)| **k == *name).map(|(_, e)| e)
            }
            _ => None,
        }
    }

    /// The environments of every statement, and the value of the last.
    fn block<'a>(&'a self, at: &At<'a>, stmts: &'a [CoreStmt]) -> Parts<'a> {
        let mut at = at.clone();
        let mut values = Vec::new();
        for stmt in stmts {
            match stmt {
                CoreStmt::Bind(x, e) => {
                    let v = self.bound_value(&at, x, e);
                    at = at.bound(x, v.clone());
                    values.push(v);
                }
                CoreStmt::Expr(e) => values.push(self.reach(&at, e)),
            }
        }
        let last = match stmts.last() {
            Some(CoreStmt::Expr(_)) => values.last().cloned(),
            _ => None,
        };
        let last = last.unwrap_or_else(Facts::unknown);
        let all = Parts::union(values);
        let fields = last.clone();
        Parts {
            envs: all.envs,
            known: Lazy::new(move || last.known().clone()),
            fields: Lazy::new(move || fields.parts().fields.get().clone()),
            ..Parts::unknown()
        }
    }

    /// What a binding in a block binds its name to. One through
    /// `mark_secret` originates a secret named by it, as a parameter when
    /// it rebinds one (spec 6.10).
    pub(crate) fn bound_value<'a>(&'a self, at: &At<'a>, x: &Name, e: &'a Core) -> Facts<'a> {
        let Some(inner) = marked(e) else {
            return self.reach(at, e);
        };
        let rebinds = matches!(&*inner.kind, CoreKind::Var(VarRef::Local(y)) if y == x);
        let kind = match self.function(&at.here) {
            Some((_, l)) if rebinds && l.keywords.iter().any(|(k, _)| k == x) => {
                SecretKind::Keyword
            }
            Some((_, l)) if rebinds && l.positional.iter().chain(&l.variadic).any(|p| p == x) => {
                SecretKind::Positional
            }
            _ => SecretKind::Binding,
        };
        // A parameter is placed at its declaration, and not at the
        // rebinding its marker stands for.
        let span = match (kind, self.decls().get(&at.here)) {
            (SecretKind::Keyword | SecretKind::Positional, Some(decl)) => &decl.core.span,
            _ => &e.span,
        };
        self.reach(at, inner).marked(Secret {
            decl: at.here.clone(),
            name: x.clone(),
            kind,
            span: span.clone(),
        })
    }

    /// What a call binds the parameters of a function to: the arguments it
    /// gives, and the defaults of those it leaves.
    pub(crate) fn call_binds<'a>(
        &'a self,
        at: &At<'a>,
        span: &Span,
        lambda: &'a Lambda,
        pos: &'a [Core],
        kws: &'a [(Name, Core)],
    ) -> Binds<'a> {
        let call = Rc::new(Via {
            decl: at.here.clone(),
            span: span.clone(),
        });
        // An argument that the rules leave unresolved is still static when
        // it only computes, as an option is: a record of an interpolated
        // string, a call of a pure function.
        let argument = |e: &'a Core| {
            let v = self.evaluated(at, e, self.reach(at, e));
            v.passed_from(call.clone())
        };
        let mut binds = BTreeMap::new();
        for (k, e) in kws {
            binds.insert(k.clone(), argument(e));
        }
        if let Some(variadic) = &lambda.variadic {
            let rest = pos.iter().skip(lambda.positional.len()).map(argument);
            let rest = rest.collect();
            binds.insert(variadic.clone(), Facts::new(move || Parts::union(rest)));
        }
        for (x, e) in lambda.positional.iter().zip(pos) {
            binds.insert(x.clone(), argument(e));
        }
        let callee = (lambda.module.clone(), lambda.name.clone());
        self.with_defaults(&callee, &at.seen, lambda, binds)
    }

    fn with_defaults<'a>(
        &'a self,
        callee: &Key,
        seen: &Seen<'a>,
        lambda: &'a Lambda,
        binds: BTreeMap<Name, Facts<'a>>,
    ) -> Binds<'a> {
        let mut inside = At {
            here: callee.clone(),
            binds: Rc::new(binds),
            seen: seen.clone(),
        };
        for (k, default) in &lambda.keywords {
            if !inside.binds.contains_key(k) {
                let value = match default {
                    Some(default) => self.reach(&inside, default),
                    None => Facts::unknown(),
                };
                inside = inside.bound(k, value);
            }
        }
        inside.binds
    }

    /// What the command line binds the parameters of a function to: the
    /// values it gives, and the defaults of the keyword parameters it does
    /// not.
    pub(crate) fn invocation_binds<'a>(
        &'a self,
        key: &Key,
        lambda: &'a Lambda,
        given: &[(Name, Static)],
    ) -> Binds<'a> {
        let given = given.iter();
        let given = given.map(|(k, v)| (k.clone(), Parts::value(v.clone()).into()));
        self.with_defaults(key, &Seen::default(), lambda, given.collect())
    }

    /// A value that the rules above leave unresolved is still static when
    /// evaluating it can do nothing but compute.
    fn evaluated<'a>(&'a self, at: &At<'a>, c: &'a Core, v: Facts<'a>) -> Facts<'a> {
        let binds = at.binds.clone();
        v.or_value(move || self.evaluate(&binds, c))
    }

    /// The value of an expression that can only compute: it reaches no
    /// effect, no variable of the process and no `await`, and every local
    /// it reads is static. One that fails, or takes more than [`STEPS`],
    /// is not static.
    fn evaluate(&self, binds: &BTreeMap<Name, Facts>, c: &Core) -> Option<Static> {
        Static::of(&self.run(binds, c)?.ok()?)
    }

    /// The value of a closed expression that can only compute.
    pub fn static_value(&self, c: &Core) -> Option<Static> {
        self.evaluate(&BTreeMap::new(), c)
    }

    /// The failure that a closed expression that can only compute ends in,
    /// when it ends in one.
    pub fn static_failure(&self, c: &Core) -> Option<Failure> {
        match self.run(&BTreeMap::new(), c)? {
            Err(Stop::Failed(failure)) => Some(*failure),
            _ => None,
        }
    }

    /// The run is one of its own, so that a secret it registers, or a
    /// computation it starts, is that of no other. What it evaluates has
    /// no effect, and its host refuses any all the same.
    fn run(&self, binds: &BTreeMap<Name, Facts>, c: &Core) -> Option<Evaluated> {
        if !self.only_computes(c) {
            return None;
        }
        let mut scope = Scope::default();
        // A local that the walk has nothing for is bound inside, by a
        // lambda.
        let locals: BTreeSet<&Name> = (c.universe().into_iter())
            .filter_map(|e| match &*e.kind {
                CoreKind::Var(VarRef::Local(x)) => Some(x),
                _ => None,
            })
            .collect();
        for x in locals {
            if let Some(v) = binds.get(x) {
                scope = scope.with(x.clone(), v.partial_value()?);
            }
        }
        let run = Run::new(self.program.clone(), Arc::new(Refuses)).with_steps(STEPS);
        let task = Task::new();
        Some(Evaluator::new(&task, Arc::new(run)).eval(&scope, c))
    }

    /// Whether an expression, and every top-level declaration it reaches,
    /// can only compute.
    fn only_computes(&self, c: &Core) -> bool {
        const READS_ENV: [&str; 4] = ["get_env", "find_env", "get_env_or", "has_env"];
        let mut seen = BTreeSet::new();
        let mut ahead = vec![c];
        while let Some(e) = ahead.pop() {
            match &*e.kind {
                CoreKind::Await(_) => return false,
                CoreKind::Var(VarRef::Builtin(n))
                    if builtins::is_effectful(n) || READS_ENV.contains(&&**n) =>
                {
                    return false;
                }
                CoreKind::Var(VarRef::Top(key)) => {
                    if let Some(decl) = self.decls().get(key)
                        && seen.insert(key)
                    {
                        ahead.push(&decl.core);
                    }
                }
                _ => ahead.extend(e.children()),
            }
        }
        true
    }
}

/// What the parameters can be bound to when either of two calls binds
/// them.
pub(crate) fn widened<'a>(old: &Binds<'a>, new: &Binds<'a>) -> Binds<'a> {
    let mut binds = (**new).clone();
    for (x, before) in &**old {
        let value = match new.get(x) {
            Some(new) => before.widen(new),
            None => before.clone(),
        };
        binds.insert(x.clone(), value);
    }
    Rc::new(binds)
}

fn bare(head: HeadImage) -> Target {
    Target {
        head,
        options: BTreeMap::new(),
        via: None,
        secrets: BTreeMap::new(),
    }
}

fn unnamed_secret(here: &Key, span: &Span) -> Secret {
    Secret {
        decl: here.clone(),
        name: "".into(),
        kind: SecretKind::Call,
        span: span.clone(),
    }
}

/// A value made of several, static when they all are.
fn known_if_all<'a>(
    values: Vec<Facts<'a>>,
    make: impl FnOnce(Vec<Static>) -> Static + 'a,
) -> Lazy<'a, Known> {
    Lazy::new(move || {
        let all: Option<Vec<Static>> = values.iter().map(|v| v.value().cloned()).collect();
        Known {
            value: all.map(make),
            via: values.iter().find_map(|v| v.known().via.clone()),
        }
    })
}

/// What a run option carries, by channel: a value of `env` by the name of
/// its variable, when the table is a literal.
fn option_flows(name: &Name, v: &Facts) -> Vec<(Channel, Flow)> {
    if **name != *"env" {
        return vec![(Channel::Option(name.clone()), v.flow().clone())];
    }
    match v.entries() {
        Some(entries) => entries
            .iter()
            .map(|(k, v)| (Channel::Env(k.clone()), v.flow().clone()))
            .collect(),
        None => vec![(Channel::EnvComputed, v.flow().clone())],
    }
}

/// The table that an expression lists the entries of, or some of them.
fn table_of(entries: &Core) -> Option<&Core> {
    match builtin_call(entries)? {
        ("entries", [table]) => Some(table),
        ("filter", [inner, _]) => table_of(inner),
        _ => None,
    }
}

/// A host that does nothing.
struct Refuses;

impl Refuses {
    fn refusal() -> Failure {
        Failure::io(ErrorCode::IoEnvResolve, "not evaluated statically")
    }
}

impl Host for Refuses {
    fn run(&self, _: Use, _: &EnvValue, _: &str) -> Evaluated<Completed> {
        Err(Refuses::refusal().into())
    }

    fn file(&self, _: Use, _: &EnvValue, _: FileOp) -> Evaluated {
        Err(Refuses::refusal().into())
    }

    fn with_session(
        &self,
        _: Use,
        _: &EnvValue,
        _: &mut dyn FnMut(EnvValue) -> Evaluated,
    ) -> Evaluated {
        Err(Refuses::refusal().into())
    }

    fn read_env(&self, _: &Secrets, _: &str) -> Result<Option<String>, Failure> {
        Err(Refuses::refusal())
    }

    fn log(&self, _: Option<&SpanId>, _: &str) {}
}

/// A value as an expression: data, and nothing else. A map is written
/// with keys that are strings (spec 4.3).
pub(crate) fn literal_of(value: &Value) -> Option<Core> {
    fn core(value: &Static) -> Core {
        let entries =
            |kvs: &[(Name, Static)]| kvs.iter().map(|(k, v)| (k.clone(), core(v))).collect();
        Core::new(
            Span::NONE,
            match value {
                Static::Null => CoreKind::Null,
                Static::Bool(b) => CoreKind::Bool(*b),
                Static::Number(n) => CoreKind::Number(n.clone()),
                Static::Text(t) => CoreKind::Text(t.clone()),
                Static::Array(items) => CoreKind::Array(items.iter().map(core).collect()),
                Static::Map(kvs) => CoreKind::Map(entries(kvs)),
                Static::Record(kvs) => CoreKind::Record(entries(kvs)),
            },
        )
    }
    Some(core(&Static::of(value)?))
}
