//! The classes and instances of a program (spec 4.6) as elaboration
//! asks about them: which class a name refers to, what a class entails,
//! and whether a type has an instance of it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_syntax::ast::{ClassDecl, ClassMethod, Decl, DeclKind, Expr, Param, SBound, TypeParam};
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, ClassRef, NamedBound, Type, orderable_key};

use super::state::{Elab, Scope, TypeVars};
use crate::loader::{ModulePath, Program};
use crate::resolve::{Key, ValueTarget, namespace_member};

/// The class declarations of a program, and the class each method is of.
#[derive(Debug, Default)]
pub(crate) struct ClassDecls<'a> {
    pub classes: BTreeMap<Key, (&'a Span, &'a ClassDecl)>,
    /// By the module and the name of the method.
    pub methods: BTreeMap<Key, (Key, &'a ClassMethod)>,
}

impl<'a> ClassDecls<'a> {
    pub fn of(program: &'a Program) -> ClassDecls<'a> {
        let mut found = ClassDecls::default();
        for (path, module) in &program.modules {
            for decl in &module.module.decls {
                let DeclKind::Class(class) = &decl.kind else {
                    continue;
                };
                let key = (path.clone(), class.name.clone());
                for m in &class.methods {
                    let method = (path.clone(), m.name.value.clone());
                    found.methods.insert(method, (key.clone(), m));
                }
                found.classes.insert(key, (&decl.span, class));
            }
        }
        found
    }
}

/// The classes and instances of a program, read before any declaration
/// is elaborated.
#[derive(Debug, Default)]
pub(crate) struct ClassEnv {
    pub classes: BTreeMap<Key, ClassInfo>,
    pub instances: Vec<Arc<Instance>>,
    /// The methods instances write, as the declarations they are
    /// elaborated as: named for the instance, with the types the class
    /// gives them written in where they leave them out.
    pub methods: BTreeMap<Key, Arc<Decl>>,
    /// Each module with every module it imports, directly or not.
    pub imports: BTreeMap<ModulePath, BTreeSet<ModulePath>>,
}

#[derive(Clone, Debug)]
pub(crate) struct ClassInfo {
    pub param: TypeParam,
    pub methods: Vec<(Name, MethodInfo)>,
}

impl ClassInfo {
    pub fn method(&self, name: &str) -> Option<&MethodInfo> {
        self.methods
            .iter()
            .find(|(n, _)| &**n == name)
            .map(|(_, m)| m)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct MethodInfo {
    pub params: Vec<Param>,
    pub default: Option<Expr>,
    /// In terms of the type parameter of the class. None where the
    /// signature does not elaborate, which the check of the class
    /// reports.
    pub ty: Option<Type>,
}

#[derive(Debug)]
pub(crate) struct Instance {
    pub module: ModulePath,
    pub span: Span,
    pub class: Key,
    /// The type it is for, in terms of its type parameters when it is
    /// parametric.
    pub head: Type,
    /// Its methods, each a function declaration.
    pub decls: Vec<Decl>,
    pub written_params: Vec<TypeParam>,
    pub params: TypeVars,
}

impl Instance {
    fn vars(&self) -> Vec<Name> {
        self.params.iter().map(|(v, _)| v.clone()).collect()
    }

    pub fn defines(&self, method: &str) -> bool {
        self.decls
            .iter()
            .any(|d| matches!(&d.kind, DeclKind::Function(f) if &*f.name == method))
    }

    /// Whether its type and another with these variables have a type in
    /// common.
    pub fn overlaps(&self, vars: &[Name], head: &Type) -> bool {
        heads_overlap(&self.vars(), &self.head, vars, head)
    }
}

/// What the type parameter of a class is bounded by.
pub(crate) enum Super {
    Named(NamedBound),
    Class(Key),
}

/// The types that the type parameters of an instance stand for.
pub(crate) type Matched = BTreeMap<Name, Type>;

impl Elab<'_> {
    /// The class a name refers to in a module, or a member of a
    /// namespace there, where it refers to one.
    pub fn class_named(
        &self,
        module: &ModulePath,
        qualifier: Option<&Name>,
        name: &Name,
    ) -> Option<Key> {
        let global = self.global(module);
        let key = match qualifier {
            None => match global.values.get(name)? {
                ValueTarget::TopLevel(key) => key.clone(),
                ValueTarget::Builtin(_) => return None,
            },
            Some(ns) => namespace_member(self.scopes, global.namespaces.get(ns)?, name),
        };
        self.class_decls.classes.contains_key(&key).then_some(key)
    }

    /// The superclass of a class, as the bound of its type parameter
    /// names it.
    pub fn class_super(&self, class: &Key) -> Option<Super> {
        if *class == orderable_key() {
            return Some(Super::Named(NamedBound::Comparable));
        }
        let (_, decl) = self.class_decls.classes.get(class)?;
        match decl.param.bound.as_ref()? {
            SBound::Named(n) => match NamedBound::from_text(&n.value) {
                Some(named) => Some(Super::Named(named)),
                None => self.class_named(&class.0, None, &n.value).map(Super::Class),
            },
            SBound::Qualified(q, n) => self
                .class_named(&class.0, Some(&q.value), &n.value)
                .map(Super::Class),
            SBound::Class(module, name) => Some(Super::Class((module.clone(), name.clone()))),
            SBound::Type(_) | SBound::All(_) => None,
        }
    }

    /// A class as a bound, with what it entails along its chain of
    /// superclasses. A chain that comes back to a class is cut there;
    /// the check of the class reports it.
    pub fn class_ref(&self, class: &Key) -> Arc<ClassRef> {
        let mut supers: Vec<Key> = Vec::new();
        let mut entails = Vec::new();
        let mut at = class.clone();
        loop {
            match self.class_super(&at) {
                Some(Super::Named(named)) => {
                    let bound = Bound::Named(named);
                    entails = NamedBound::ALL.to_vec();
                    entails.retain(|b| bound.entails_named(*b));
                    break;
                }
                Some(Super::Class(next)) if next != *class && !supers.contains(&next) => {
                    supers.push(next.clone());
                    at = next;
                }
                _ => break,
            }
        }
        Arc::new(ClassRef {
            key: class.clone(),
            entails,
            supers,
        })
    }

    /// Whether a type satisfies a named bound, seen from a module: it is
    /// orderable by an instance in effect there as well.
    pub fn holds_at(
        &self,
        scope: &Scope,
        module: &ModulePath,
        named: NamedBound,
        t: &Type,
    ) -> bool {
        scope.holds(named, t)
            || (named == NamedBound::Orderable
                && self
                    .instance_match(scope, Some(module), &orderable_key(), t)
                    .is_some())
    }

    /// Whether a type has an instance of a class, seen from a module: a
    /// type parameter by what its bound entails, any other type by an
    /// instance in effect there.
    pub fn class_holds(
        &self,
        scope: &Scope,
        module: &ModulePath,
        class: &Arc<ClassRef>,
        t: &Type,
    ) -> bool {
        match t {
            Type::Var(v) => scope
                .bound_of(v)
                .is_some_and(|b| b.entails(&Bound::Class(class.clone()))),
            _ => self
                .instance_match(scope, Some(module), &class.key, t)
                .is_some(),
        }
    }

    /// Whether a type satisfies a bound, seen from a module.
    pub fn bound_holds(&self, scope: &Scope, module: &ModulePath, bound: &Bound, t: &Type) -> bool {
        match bound {
            Bound::Class(c) => self.class_holds(scope, module, c, t),
            Bound::Named(n) => self.holds_at(scope, module, *n, t),
            Bound::All(bs) => bs.iter().all(|b| self.bound_holds(scope, module, b, t)),
            Bound::Type(u) => scope.conforms(t, u),
        }
    }

    /// Whether what a module declares is in effect in another: there, or
    /// in a module that imports it, directly or not.
    pub fn in_effect(&self, declared_in: &ModulePath, seen_from: &ModulePath) -> bool {
        declared_in == seen_from
            || self
                .classes
                .imports
                .get(seen_from)
                .is_some_and(|all| all.contains(declared_in))
    }

    /// The instance of a class for a type, in effect in a module or,
    /// without one, anywhere in the program, with the types its type
    /// parameters take. Each of those satisfies the bound of its
    /// parameter in turn, and is a part of the type, so the search ends.
    pub fn instance_match(
        &self,
        scope: &Scope,
        from: Option<&ModulePath>,
        class: &Key,
        t: &Type,
    ) -> Option<(Arc<Instance>, Matched)> {
        self.classes.instances.iter().find_map(|i| {
            if i.class != *class || from.is_some_and(|m| !self.in_effect(&i.module, m)) {
                return None;
            }
            let matched = match_head(&i.vars(), &i.head, t)?;
            let module = from.unwrap_or(&i.module);
            let within_bounds = i.params.iter().all(|(v, bound)| match bound {
                Some(b) => {
                    let taken = matched.get(v).unwrap_or(&Type::Any);
                    self.bound_holds(scope, module, b, taken)
                }
                None => true,
            });
            within_bounds.then(|| (i.clone(), matched))
        })
    }
}

/// The modules each module imports, directly or not, itself included.
pub(crate) fn import_closures(program: &Program) -> BTreeMap<ModulePath, BTreeSet<ModulePath>> {
    let mut all: BTreeMap<ModulePath, BTreeSet<ModulePath>> = BTreeMap::new();
    // Each module comes after those it imports.
    for path in &program.order {
        let mut closure = BTreeSet::from([path.clone()]);
        if let Some(module) = program.modules.get(path) {
            for imported in module.imports.values() {
                closure.insert(imported.clone());
                closure.extend(all.get(imported).into_iter().flatten().cloned());
            }
        }
        all.insert(path.clone(), closure);
    }
    all
}

/// Match a type against the type of an instance, whose given variables
/// stand for any type: the types they stand for.
pub(crate) fn match_head(vars: &[Name], pattern: &Type, t: &Type) -> Option<Matched> {
    fn go(vars: &[Name], pattern: &Type, t: &Type, found: &mut Matched) -> bool {
        if let Type::Var(v) = pattern
            && vars.contains(v)
        {
            return match found.get(v) {
                Some(u) => u == t,
                None => {
                    found.insert(v.clone(), t.clone());
                    true
                }
            };
        }
        match same_shape(pattern, t) {
            Some(parts) => parts.into_iter().all(|(p, t)| go(vars, p, t, found)),
            None => pattern == t,
        }
    }
    let mut found = Matched::new();
    go(vars, pattern, t, &mut found).then_some(found)
}

/// The parts of two types built alike, side by side. Unions are not
/// taken apart.
pub(crate) fn same_shape<'t>(a: &'t Type, b: &'t Type) -> Option<Vec<(&'t Type, &'t Type)>> {
    let alike = match (a, b) {
        (Type::Array(_), Type::Array(_))
        | (Type::Map(..), Type::Map(..))
        | (Type::Async(_), Type::Async(_)) => true,
        (Type::Record(f), Type::Record(g)) => {
            f.len() == g.len()
                && f.iter()
                    .zip(g.iter())
                    .all(|((n, x), (m, y))| n == m && x.optional == y.optional)
        }
        (Type::Fun(p, _), Type::Fun(q, _)) => p.len() == q.len(),
        _ => false,
    };
    alike.then(|| a.parts().into_iter().zip(b.parts()).collect())
}

/// Whether the types of two instances have a type in common, the
/// variables of each standing for any type.
fn heads_overlap(vars: &[Name], a: &Type, others: &[Name], b: &Type) -> bool {
    fn walk<'t>(mut t: &'t Type, found: &'t Matched) -> &'t Type {
        while let Type::Var(v) = t
            && let Some(u) = found.get(v)
        {
            t = u;
        }
        t
    }
    fn unify(free: &BTreeSet<Name>, a: &Type, b: &Type, found: &mut Matched) -> bool {
        let (a, b) = (walk(a, found).clone(), walk(b, found).clone());
        match (&a, &b) {
            (Type::Var(v), _) if free.contains(v) => {
                if a != b {
                    found.insert(v.clone(), b);
                }
                true
            }
            (_, Type::Var(w)) if free.contains(w) => {
                found.insert(w.clone(), a);
                true
            }
            _ => match same_shape(&a, &b) {
                Some(parts) => parts.into_iter().all(|(x, y)| unify(free, x, y, found)),
                None => a == b,
            },
        }
    }
    let apart = |v: &Name| -> Name { format!("{v}'").into() };
    let renamed: BTreeMap<Name, Type> = vars
        .iter()
        .map(|v| (v.clone(), Type::Var(apart(v))))
        .collect();
    let free = vars
        .iter()
        .map(apart)
        .chain(others.iter().cloned())
        .collect();
    unify(&free, &a.substitute(&renamed), b, &mut Matched::new())
}
