//! Specialization (spec 4.6): what is generic over a class runs only as
//! made for the types it is used at. A reference to a generic
//! declaration becomes one to the declaration specialized at its types,
//! and a method becomes that of the instance.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::ast::DeclKind;
use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::{BUILTIN_CLASS_MODULE, Bound, NamedBound, Type, orderable_key};

use super::class::{DEFAULT, instance_method_key};
use super::class_env::{Instance, Matched};
use super::infer::Subst;
use super::state::{Elab, Res, Scope, diag, distinct, fail, has_infer, is_infer_var};
use super::{CoreDecl, StaticParams};
use crate::core::{BinaryOp, Core, CoreKind, Lambda, VarRef};
use crate::loader::ModulePath;
use crate::resolve::Key;

/// The types put in for the type parameters of a reference that an
/// instance is to be found for.
pub(crate) type At = Vec<(Name, Type)>;

/// How many specializations may lead to one another.
const MAX_DEPTH: usize = 32;

/// How many choices of instances the entry module is specialized at, for
/// each of its declarations.
const MAX_CHOICES: usize = 64;

/// A declaration with a type parameter bounded by a class, which runs
/// only as specialized. One bounded by `orderable` alone is generic only
/// where its body orders a value of the type of its parameter, which an
/// instance then does.
pub fn is_template(d: &CoreDecl) -> bool {
    let by_class = |b: &Bound| b.parts().iter().any(|p| matches!(p, Bound::Class(_)));
    if d.bounds.values().any(by_class) {
        return true;
    }
    !d.type_vars.is_empty()
        && d.core.universe().iter().any(|c| match &*c.kind {
            CoreKind::Var(VarRef::Instance(_, at)) => at
                .iter()
                .flat_map(|(_, t)| t.vars())
                .any(|v| d.type_vars.contains(&v)),
            _ => false,
        })
}

/// A bound that an instance is to be found for: a class, or `orderable`,
/// which an instance may give a type.
pub(crate) fn needs_instance(bound: &Bound) -> bool {
    bound
        .parts()
        .iter()
        .any(|b| matches!(b, Bound::Class(_) | Bound::Named(NamedBound::Orderable)))
}

/// Whether values of a type are ordered by the language (spec 15.4) and
/// not by an instance: Number and String, a type still to be found, a
/// type parameter of a local function, which is never specialized, and
/// one bounded by `keyable`, which is Number or String.
pub(crate) fn orders_natively(scope: &Scope, t: &Type) -> bool {
    match t {
        Type::Var(v) => {
            is_infer_var(v)
                || v.contains('@')
                || scope.lambda_vars.contains(v)
                || scope
                    .bounds
                    .get(v)
                    .is_some_and(|b| b.entails_named(NamedBound::Keyable))
        }
        t => t.is_orderable() || has_infer(t),
    }
}

/// The name an ordering operator is specialized under.
pub(crate) fn order_op_name(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Lt => "<",
        BinaryOp::Le => "<=",
        BinaryOp::Gt => ">",
        _ => ">=",
    }
}

fn order_op(name: &str) -> BinaryOp {
    match name {
        "<" => BinaryOp::Lt,
        "<=" => BinaryOp::Le,
        ">" => BinaryOp::Gt,
        _ => BinaryOp::Ge,
    }
}

/// The name of a declaration specialized at the types of its type
/// parameters, in the order of their names.
pub fn specialized_name(name: &str, at: &[(Name, Type)]) -> String {
    let mut at: Vec<_> = at.iter().collect();
    at.sort_by(|a, b| a.0.cmp(&b.0));
    let types: Vec<String> = at.iter().map(|(_, t)| t.to_string()).collect();
    format!("{name}<{}>", types.join(", "))
}

/// A reference to a declaration at the types an instance is to be found
/// for.
pub(crate) fn instantiated(reference: Core, mut at: At) -> Core {
    match &*reference.kind {
        CoreKind::Var(VarRef::Top(key)) if !at.is_empty() => {
            at.sort_by(|a, b| a.0.cmp(&b.0));
            reference.with(CoreKind::Var(VarRef::Instance(key.clone(), at)))
        }
        _ => reference,
    }
}

/// Every choice of one type for each variable, the last changing first.
fn choices(vars: &[(Name, Vec<Type>)], most: usize) -> Vec<At> {
    let mut all = vec![vec![]];
    for (v, types) in vars {
        all = all
            .iter()
            .flat_map(|chosen: &At| {
                types.iter().map(move |t| {
                    let mut more = chosen.clone();
                    more.push((v.clone(), t.clone()));
                    more
                })
            })
            .collect();
        all.truncate(most);
    }
    all
}

fn core(kind: CoreKind) -> Core {
    Core::new(Span::NONE, kind)
}

impl Elab<'_> {
    /// A built-in at the types a call or a reference puts in: itself,
    /// unless it orders values of a type the language does not, where it
    /// is the built-in specialized to the order of the instance.
    pub fn builtin_ref(
        &self,
        scope: &Scope,
        span: &Span,
        name: &Name,
        bounds: &BTreeMap<Name, Bound>,
        subst: &Subst,
    ) -> Core {
        let at: At = bounds
            .iter()
            .filter(|(_, b)| matches!(b, Bound::Named(NamedBound::Orderable)))
            .filter_map(|(v, _)| Some((v.clone(), self.zonk(subst.get(v)?))))
            .collect();
        if at.iter().all(|(_, t)| orders_natively(scope, t)) {
            return Core::builtin(span, name);
        }
        let key = (BUILTIN_CLASS_MODULE.into(), name.clone());
        Core::new(span.clone(), CoreKind::Var(VarRef::Instance(key, at)))
    }

    /// Make every declaration that is not generic refer to what it uses
    /// as specialized.
    pub fn specialize_all(&mut self) -> Res<()> {
        let uses_generic = |d: &CoreDecl| {
            let is_instance = |c: &&Core| matches!(&*c.kind, CoreKind::Var(VarRef::Instance(..)));
            d.core.universe().iter().any(is_instance)
        };
        let decls = self.st.decls.clone();
        for (key, d) in decls.iter() {
            if uses_generic(d) && !is_template(d) {
                self.rewrite(&[], key, d)?;
            }
        }
        Ok(())
    }

    /// The public declarations of the entry module with a class bound,
    /// at each choice of instances: what the command line may run them
    /// at (spec 11.2).
    pub fn specialize_entry(&mut self) -> Res<()> {
        let program = self.program;
        let Some(entry) = program.modules.get(&program.entry) else {
            return Ok(());
        };
        let heads = self.instance_heads();
        let none = Vec::new();
        for decl in &entry.module.decls {
            let name = match &decl.kind {
                DeclKind::Function(f) => &f.name,
                DeclKind::Value(v) => &v.name,
                _ => continue,
            };
            if entry.module.internal.contains(name) {
                continue;
            }
            let key = (program.entry.clone(), name.clone());
            let Some(d) = self.try_demand(&key)?.filter(|d| is_template(d)) else {
                continue;
            };
            let mut vars = Vec::new();
            for (v, bound) in d.bounds.iter().filter(|(_, b)| needs_instance(b)) {
                let mut types = Vec::new();
                for part in bound.parts() {
                    match part {
                        Bound::Class(c) => types.extend(heads.get(&c.key).unwrap_or(&none)),
                        Bound::Named(NamedBound::Orderable) => {
                            types.extend([&Type::Number, &Type::String]);
                            types.extend(heads.get(&orderable_key()).unwrap_or(&none));
                        }
                        _ => {}
                    }
                }
                let scope = Scope::of(&program.entry);
                let types = distinct(types)
                    .into_iter()
                    .filter(|t| self.bound_holds(&scope, &program.entry, bound, t))
                    .cloned()
                    .collect();
                vars.push((v.clone(), types));
            }
            for at in choices(&vars, MAX_CHOICES) {
                // One that does not specialize is not offered.
                let _ = self.recover(|e| e.specialized(&[], &key, &at));
            }
        }
        Ok(())
    }

    /// Make a declaration refer to what it uses as specialized.
    fn rewrite(&mut self, depth: &[Key], key: &Key, d: &CoreDecl) -> Res<()> {
        let references = distinct(
            d.core
                .universe()
                .into_iter()
                .filter_map(|c| match &*c.kind {
                    CoreKind::Var(VarRef::Instance(key, at)) => Some((key.clone(), at.clone())),
                    _ => None,
                }),
        );
        let mut targets = Vec::new();
        for (generic, at) in references {
            let target = if &*generic.0 == BUILTIN_CLASS_MODULE {
                self.resolve_builtin(depth, &generic.1, &at)?
            } else {
                VarRef::Top(self.resolve_instance(depth, &generic, &at)?)
            };
            targets.push((generic, at, target));
        }
        let core = d.core.transform(&mut |c| match &*c.kind {
            CoreKind::Var(VarRef::Instance(key, at)) => {
                match targets.iter().find(|(k, a, _)| k == key && a == at) {
                    Some((_, _, target)) => c.with(CoreKind::Var(target.clone())),
                    None => c,
                }
            }
            _ => c,
        });
        self.put_decl(key.clone(), Arc::new(CoreDecl { core, ..d.clone() }));
        Ok(())
    }

    /// What a reference to a generic declaration runs at concrete types:
    /// for a method, that of the instance for the type, or its default
    /// specialized; for any other, itself specialized.
    fn resolve_instance(&mut self, depth: &[Key], key: &Key, at: &At) -> Res<Key> {
        let bound_error = |message: String| fail(ErrorCode::TypeBound, &Span::NONE, message);
        let name = &key.1;
        if !at.iter().all(|(_, t)| t.is_ground()) {
            return bound_error(format!(
                "internal: '{name}' is referred to at a type that is not concrete"
            ));
        }
        match self.method_decl(key) {
            None => {
                // One that orders nothing by an instance runs as it is.
                let d = self.demand(key)?;
                if is_template(&d) {
                    return self.specialized(depth, key, at);
                }
                return Ok(key.clone());
            }
            Some((false, _)) => return self.specialized(depth, key, at),
            Some((true, _)) => {}
        }
        let class = self.class_decls.methods.get(key).map(|(c, _)| c.clone());
        let (Some(class), [(_, t)]) = (class, &at[..]) else {
            return self.specialized(depth, key, at);
        };
        let scope = Scope::of(&key.0);
        let Some((instance, matched)) = self.instance_match(&scope, None, &class, t) else {
            return bound_error(format!("there is no instance {}<{t}>", class.1));
        };
        if instance.defines(name) {
            return self.instance_method(depth, &instance, &matched, name);
        }
        let info = self.classes.classes.get(&class);
        if info
            .and_then(|c| c.method(name))
            .is_some_and(|m| m.default.is_some())
        {
            let default = (key.0.clone(), format!("{name}{DEFAULT}").into());
            return self.specialized(depth, &default, at);
        }
        let message = format!("the instance does not define '{name}'");
        fail(ErrorCode::TypeInstance, &instance.span, message)
    }

    /// A generic declaration specialized at concrete types, made the
    /// first time it is asked for.
    fn specialized(&mut self, depth: &[Key], key: &Key, at: &At) -> Res<Key> {
        let name: Name = specialized_name(&key.1, at).into();
        let made = (key.0.clone(), name);
        if self.st.decls.contains_key(&made) {
            return Ok(made);
        }
        let d = self.demand(key)?;
        // The specializations that led here, outermost first.
        let chain = [depth, std::slice::from_ref(key)].concat();
        if depth.len() > MAX_DEPTH {
            return self.never_specialized(&chain);
        }
        let types: Subst = at.iter().cloned().collect();
        let sub = |ps: &[(Name, Type)]| -> Vec<(Name, Type)> {
            ps.iter()
                .map(|(n, t)| (n.clone(), t.substitute(&types)))
                .collect()
        };
        let mut special = CoreDecl::clone(&d);
        special.type_vars.retain(|v| !types.contains_key(v));
        special.bounds.retain(|v, _| !types.contains_key(v));
        special.ty = d.ty.substitute(&types);
        // A recursive call is one at the same types (spec 4.3).
        special.core = d
            .core
            .substitute(&types)
            .transform(&mut |c| match &*c.kind {
                CoreKind::Var(VarRef::Top(k)) if k == key => {
                    c.with(CoreKind::Var(VarRef::Top(made.clone())))
                }
                _ => c,
            });
        special.params = d.params.as_ref().map(|p| StaticParams {
            positional: sub(&p.positional),
            variadic: p
                .variadic
                .as_ref()
                .map(|(n, t)| (n.clone(), t.substitute(&types))),
            keywords: sub(&p.keywords),
            required: p.required.clone(),
        });
        // Recorded before its references are followed, so that one that
        // comes back to it finds it.
        self.put_decl(made.clone(), Arc::new(special.clone()));
        self.rewrite(&chain, &made, &special)?;
        Ok(made)
    }

    /// The declaration that keeps coming back at larger types is the one
    /// to blame: that made most often, and the outermost of those.
    fn never_specialized(&mut self, chain: &[Key]) -> Res<Key> {
        let times = |k: &Key| chain.iter().filter(|c| *c == k).count();
        let most = chain.iter().map(times).max();
        let Some(culprit) = chain.iter().find(|k| Some(times(k)) == most) else {
            return fail(ErrorCode::TypeBound, &Span::NONE, "internal: no chain");
        };
        let d = self.demand(culprit)?;
        let name = culprit.1.split(DEFAULT).next().unwrap_or(&culprit.1);
        fail(
            ErrorCode::TypeBound,
            &d.core.span,
            format!(
                "'{name}' calls itself, through its instances, at ever larger types, so it is never specialized at all of them; call it at the types it is given"
            ),
        )
    }

    /// An operation that orders (`sort`, `sort_by`, `compare` or an
    /// operator) at a concrete type: the built-in for a type the
    /// language orders, and otherwise one that orders by the `compare`
    /// of the instance.
    fn resolve_builtin(&mut self, depth: &[Key], op: &Name, at: &At) -> Res<VarRef> {
        let [(_, t)] = &at[..] else {
            let message = format!("internal: '{op}' is ordered at no one type");
            return fail(ErrorCode::TypeBound, &Span::NONE, message);
        };
        let compared = |a: Core, b: Core| core(CoreKind::Binary(order_op(op), a, b));
        let operator_type = || Type::fun(vec![t.clone(), t.clone()], Type::Bool);
        if t.is_orderable() {
            if matches!(&**op, "sort" | "sort_by" | "compare") {
                return Ok(VarRef::Builtin(op.clone()));
            }
            let body = compared(core_local("a"), core_local("b"));
            let module = BUILTIN_CLASS_MODULE.into();
            return Ok(self.synthesize(module, op, t, &["a", "b"], operator_type(), body));
        }
        let scope = Scope::of(&self.program.entry);
        let found = self.instance_match(&scope, None, &orderable_key(), t);
        let Some((instance, matched)) = found else {
            let message = format!("there is no instance orderable<{t}>");
            return Err(diag(ErrorCode::TypeBound, &Span::NONE, message).into());
        };
        let compare = self.instance_method(depth, &instance, &matched, "compare")?;
        if &**op == "compare" {
            return Ok(VarRef::Top(compare));
        }
        let compare = Core::top(&Span::NONE, compare);
        let call = |f: Core, args| core(CoreKind::Call(f, args, vec![]));
        let builtin = |name| Core::builtin(&Span::NONE, name);
        let (params, ty, body): (&[&str], _, _) = match &**op {
            "sort" => (
                &["xs"],
                Type::fun(vec![Type::array(t.clone())], Type::array(t.clone())),
                call(builtin("%sort_with"), vec![core_local("xs"), compare]),
            ),
            "sort_by" => {
                let items = Type::array(Type::Any);
                let by = Type::fun(vec![Type::Any], t.clone());
                let args = vec![core_local("xs"), core_local("key"), compare];
                (
                    &["xs", "key"],
                    Type::fun(vec![items.clone(), by], items),
                    call(builtin("%sort_by_with"), args),
                )
            }
            _ => {
                let order = call(compare, vec![core_local("a"), core_local("b")]);
                let zero = core(CoreKind::Number(Number::zero()));
                (&["a", "b"], operator_type(), compared(order, zero))
            }
        };
        Ok(self.synthesize(instance.module.clone(), op, t, params, ty, body))
    }

    /// A declaration made once for an operation at a type, under a name
    /// no source can write.
    fn synthesize(
        &mut self,
        module: ModulePath,
        op: &Name,
        t: &Type,
        params: &[&str],
        ty: Type,
        body: Core,
    ) -> VarRef {
        let key: Key = (module.clone(), format!("%{op}<{t}>").into());
        if !self.st.decls.contains_key(&key) {
            let params: Vec<Name> = params.iter().map(|p| Name::from(*p)).collect();
            let types = match &ty {
                Type::Fun(ps, _) => ps.to_vec(),
                _ => vec![],
            };
            let lambda = Lambda {
                name: op.clone(),
                module: module.clone(),
                positional: params.clone(),
                variadic: None,
                keywords: vec![],
                body,
                ty: ty.clone(),
                checks: vec![],
                called: None,
            };
            let decl = CoreDecl {
                module,
                name: key.1.clone(),
                type_vars: vec![],
                ty,
                core: Core::lambda(&Span::NONE, lambda),
                params: Some(StaticParams {
                    positional: params.into_iter().zip(types).collect(),
                    ..StaticParams::default()
                }),
                bounds: BTreeMap::new(),
            };
            self.put_decl(key.clone(), Arc::new(decl));
        }
        VarRef::Top(key)
    }

    /// The declaration a method of an instance runs as: the method as
    /// written or, for a parametric instance whose method needs them,
    /// specialized at the types its type parameters take.
    fn instance_method(
        &mut self,
        depth: &[Key],
        instance: &Instance,
        matched: &Matched,
        name: &str,
    ) -> Res<Key> {
        let key = instance_method_key(instance, name);
        if !is_template(&*self.demand(&key)?) {
            return Ok(key);
        }
        let at = instance
            .params
            .iter()
            .filter(|(_, b)| b.as_ref().is_some_and(needs_instance))
            .filter_map(|(v, _)| Some((v.clone(), matched.get(v)?.clone())))
            .collect();
        self.specialized(depth, &key, &at)
    }

    /// The types each class has an instance for that the command line
    /// can name (spec 11.2): those of the instances that are not
    /// parametric, and what a parametric one gives with one of those, or
    /// with a basic type, in each of its type parameters. That is one
    /// level deep, as a parametric instance gives types without end.
    pub fn instance_heads(&self) -> BTreeMap<Key, Vec<Type>> {
        let instances = &self.classes.instances;
        let (parametric, plain): (Vec<_>, Vec<_>) =
            instances.iter().partition(|i| !i.params.is_empty());
        let basic = [Type::Number, Type::String, Type::Bool];
        let base = distinct(
            basic
                .into_iter()
                .chain(plain.iter().map(|i| i.head.clone())),
        );
        let mut heads: BTreeMap<Key, Vec<Type>> = BTreeMap::new();
        for i in &plain {
            heads
                .entry(i.class.clone())
                .or_default()
                .push(i.head.clone());
        }
        let scope = Scope::of(&self.program.entry);
        for i in parametric {
            let vars: Vec<_> = i
                .params
                .iter()
                .map(|(v, _)| (v.clone(), base.clone()))
                .collect();
            for at in choices(&vars, 32) {
                let t = i.head.substitute(&at.into_iter().collect());
                if self.instance_match(&scope, None, &i.class, &t).is_some() {
                    heads.entry(i.class.clone()).or_default().push(t);
                }
            }
        }
        heads.into_iter().map(|(k, ts)| (k, distinct(ts))).collect()
    }
}

fn core_local(name: &str) -> Core {
    Core::local(&Span::NONE, name)
}
