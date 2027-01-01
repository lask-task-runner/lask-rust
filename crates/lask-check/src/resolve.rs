//! Names (spec 7.1 to 7.3): what the top level of a module sees, and
//! whether every name that is used refers to something.
//!
//! From the closest: a local binding, a declaration of the module or a
//! name it imports, a member of a namespace, a built-in symbol. Only
//! `stdin` can be bound by nothing.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use lask_syntax::ast::*;
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::scope::{child_exprs, param_defaults};
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;

use crate::builtins;
use crate::loader::{LoadedModule, ModulePath, Program};

/// A declaration: its module, and its name there.
pub type Key = (ModulePath, Name);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueTarget {
    TopLevel(Key),
    Builtin(Name),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TypeTarget {
    /// A type alias, or an access declaration (spec 5).
    Alias(Key),
    Builtin(Name),
}

/// The names visible at the top level of a module.
#[derive(Clone, Debug, Default)]
pub struct GlobalScope {
    pub values: BTreeMap<Name, ValueTarget>,
    pub types: BTreeMap<Name, TypeTarget>,
    pub namespaces: BTreeMap<Name, ModulePath>,
}

pub type Scopes = BTreeMap<ModulePath, GlobalScope>;

/// What a module offers to those that import it (spec 5).
#[derive(Clone, Debug, Default)]
pub struct Publics {
    pub values: BTreeSet<Name>,
    pub types: BTreeSet<Name>,
    /// The names it re-exports, with what each is where it comes from.
    /// An importer binds that, and not the module in between.
    pub origins: BTreeMap<Name, Key>,
    /// Command words keep their text when they are re-exported.
    pub commands: BTreeSet<Name>,
    pub namespaces: BTreeMap<Name, ModulePath>,
}

type AllPublics = BTreeMap<ModulePath, Publics>;

pub fn starts_upper(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
}

impl Publics {
    pub fn of(module: &LoadedModule) -> Publics {
        let mut publics = Publics::default();
        let decls = || module.module.decls.iter().map(|d| &d.kind);
        for decl in decls() {
            match decl {
                DeclKind::Value(d) => publics.add_value(&d.name),
                DeclKind::Function(d) => publics.add_value(&d.name),
                // The methods of a class are imported by their names, as
                // the class is by its own (spec 4.6).
                DeclKind::Class(d) => {
                    publics.add_value(&d.name);
                    for m in &d.methods {
                        publics.add_value(&m.name.value);
                    }
                }
                // An access declaration is in the namespace of types.
                DeclKind::TypeAlias(name, ..) | DeclKind::Access(name, _) => {
                    publics.types.insert(name.clone());
                }
                DeclKind::ExportFrom(specs, path) => {
                    let from = module.imported(path);
                    for spec in specs {
                        let name = spec.bound_name();
                        if starts_upper(name) {
                            publics.types.insert(name.clone());
                        } else {
                            publics.add_value(name);
                        }
                        let origin = (from.clone(), spec.name.clone());
                        publics.origins.insert(name.clone(), origin);
                    }
                }
                DeclKind::ExportNamespace(name, path) => {
                    let module = module.imported(path);
                    publics.namespaces.insert(name.clone(), module);
                }
                DeclKind::Command { words, .. } => {
                    let words = words.iter().map(|w| &w.value);
                    let public = words.filter(|w| !module.module.internal_commands.contains(*w));
                    publics.commands.extend(public.cloned());
                }
                _ => {}
            }
        }
        for decl in decls() {
            if let DeclKind::ExportCommandsFrom(words, _) = decl {
                let words = words.iter().map(|w| w.value.clone());
                publics.commands.extend(words);
            }
        }
        for name in &module.module.internal {
            publics.values.remove(name);
            publics.types.remove(name);
            publics.origins.remove(name);
        }
        publics
    }

    fn add_value(&mut self, name: &Name) {
        self.values.insert(name.clone());
    }
}

fn all_publics(program: &Program) -> AllPublics {
    let modules = program.modules.iter();
    modules.map(|(p, m)| (p.clone(), Publics::of(m))).collect()
}

/// A module resolved: what it sees, and what is wrong with it.
#[derive(Clone, Debug)]
pub struct ResolvedModule {
    pub scope: GlobalScope,
    collisions: Vec<Diagnostic>,
    references: Vec<Diagnostic>,
}

/// Resolves some modules. The language server keeps what it finds of
/// dependencies, which import nothing outside them, for
/// [`resolve_program_from`].
pub fn resolve_modules<'a>(
    program: &Program,
    paths: impl IntoIterator<Item = &'a ModulePath>,
) -> BTreeMap<ModulePath, ResolvedModule> {
    let publics = all_publics(program);
    let modules = paths.into_iter().filter_map(|p| program.modules.get(p));
    modules
        .map(|m| (m.path.clone(), resolve_module(&publics, m)))
        .collect()
}

/// The scopes of the modules of a program, and every diagnostic: names
/// that collide, names that refer to nothing, and aliases that refer to
/// themselves. The scopes are complete in any case, since the
/// declarations without an error are still checked (spec 14.3).
pub fn resolve_program(program: &Program) -> (Vec<Diagnostic>, Scopes) {
    resolve_program_from(&BTreeMap::new(), program)
}

/// [`resolve_program`], with some modules resolved before.
pub fn resolve_program_from(
    known: &BTreeMap<ModulePath, ResolvedModule>,
    program: &Program,
) -> (Vec<Diagnostic>, Scopes) {
    let publics = all_publics(program);
    let mut scopes = Scopes::new();
    let mut diagnostics = Vec::new();
    let mut references = Vec::new();
    for (path, module) in &program.modules {
        let resolved = match known.get(path) {
            Some(resolved) => resolved.clone(),
            None => resolve_module(&publics, module),
        };
        scopes.insert(path.clone(), resolved.scope);
        diagnostics.extend(resolved.collisions);
        references.extend(resolved.references);
    }
    diagnostics.extend(references);
    diagnostics.extend(recursive_aliases(program, &scopes));
    (diagnostics, scopes)
}

/// The scopes alone, for an editor.
pub fn scopes(program: &Program) -> Scopes {
    let publics = all_publics(program);
    let modules = program.modules.values();
    modules
        .map(|m| (m.path.clone(), build_scope(&publics, m).0))
        .collect()
}

fn resolve_module(publics: &AllPublics, module: &LoadedModule) -> ResolvedModule {
    let (scope, collisions) = build_scope(publics, module);
    let references = References::check(publics, &scope, module);
    ResolvedModule {
        scope,
        collisions,
        references,
    }
}

/// The declaration that the member of a namespace refers to, `module`
/// being the one the namespace names (spec 7.2): where the module
/// re-exports it, the one it comes from.
pub fn namespace_member(scopes: &Scopes, module: &ModulePath, name: &Name) -> Key {
    match scopes.get(module).and_then(|s| s.values.get(name)) {
        Some(ValueTarget::TopLevel(key)) => key.clone(),
        _ => (module.clone(), name.clone()),
    }
}

/// How deep the namespaces of a program are followed.
const MAX_NAMESPACES: usize = 16;

/// The public values and functions of the entry module (spec 5), which
/// the command line runs and lists (11.2, 11.6): those it declares and
/// those it re-exports, in the order of the source, then those of the
/// namespaces it re-exports, by their qualified names.
pub fn entry_public_values(program: &Program, scopes: &Scopes) -> Vec<(Name, Key)> {
    fn go(
        program: &Program,
        scopes: &Scopes,
        depth: usize,
        prefix: &str,
        path: &ModulePath,
        found: &mut Vec<(Name, Key)>,
    ) {
        let Some(module) = program.modules.get(path).filter(|_| depth < MAX_NAMESPACES) else {
            return;
        };
        let decls = module.module.decls.iter().map(|d| &d.kind);
        for decl in decls.clone() {
            let names: Vec<&Name> = match decl {
                DeclKind::Value(d) => vec![&d.name],
                DeclKind::Function(d) => vec![&d.name],
                DeclKind::ExportFrom(specs, _) => specs.iter().map(|s| s.bound_name()).collect(),
                _ => Vec::new(),
            };
            for name in names {
                if !starts_upper(name) && !module.module.internal.contains(name) {
                    let qualified = format!("{prefix}{name}").into();
                    found.push((qualified, namespace_member(scopes, path, name)));
                }
            }
        }
        for decl in decls {
            if let DeclKind::ExportNamespace(name, path) = decl {
                let prefix = format!("{prefix}{name}.");
                let path = module.imported(path);
                go(program, scopes, depth + 1, &prefix, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    go(program, scopes, 0, "", &program.entry, &mut found);
    found
}

/// The module that declares a qualified name as `internal`, which the
/// command line tells from a name nothing has (spec 11.2).
pub fn internal_declared_in(program: &Program, qualified: &str) -> Option<ModulePath> {
    let mut segments: Vec<&str> = qualified.split('.').collect();
    let name = segments.pop()?;
    let mut path = program.entry.clone();
    if segments.len() > MAX_NAMESPACES {
        return None;
    }
    for namespace in segments {
        let module = program.modules.get(&path)?;
        path = module.module.decls.iter().find_map(|d| match &d.kind {
            DeclKind::ExportNamespace(n, path) if &**n == namespace => Some(module.imported(path)),
            _ => None,
        })?;
    }
    let module = program.modules.get(&path)?;
    module.module.internal.contains(name).then_some(path)
}

// What a module sees --------------------------------------------------------

fn error(code: ErrorCode, span: &Span, message: String) -> Diagnostic {
    Diagnostic::new(code, Stage::Static, span.clone(), message)
}

fn undefined(span: &Span, message: String) -> Diagnostic {
    error(ErrorCode::NameUndefined, span, message)
}

fn duplicate(span: &Span, name: &str) -> Diagnostic {
    error(
        ErrorCode::NameDuplicate,
        span,
        format!("duplicate name: '{name}'"),
    )
}

fn reserved(span: &Span, name: &str) -> Option<Diagnostic> {
    builtins::is_unbindable(name).then(|| {
        error(
            ErrorCode::NameDuplicate,
            span,
            format!("'{name}' is a reserved identifier and cannot be bound"),
        )
    })
}

fn build_scope(publics: &AllPublics, module: &LoadedModule) -> (GlobalScope, Vec<Diagnostic>) {
    let builtin = |n: &&str| Name::from(*n);
    let values = builtins::all().keys().map(builtin);
    let types = builtins::TYPE_ALIASES.iter().map(builtin);
    let mut builder = Builder {
        publics,
        path: &module.path,
        scope: GlobalScope {
            values: values
                .map(|n| (n.clone(), ValueTarget::Builtin(n)))
                .collect(),
            types: types.map(|n| (n.clone(), TypeTarget::Builtin(n))).collect(),
            namespaces: BTreeMap::new(),
        },
        diagnostics: Vec::new(),
    };
    for decl in &module.module.decls {
        let span = &decl.span;
        match &decl.kind {
            DeclKind::Value(d) => builder.value(span, &d.name),
            DeclKind::Function(d) => builder.value(span, &d.name),
            DeclKind::Class(d) => {
                builder.value(span, &d.name);
                for m in &d.methods {
                    builder.value(&m.name.span, &m.name.value);
                }
            }
            DeclKind::TypeAlias(name, ..) | DeclKind::Access(name, _) => builder.ty(span, name),
            // A re-export binds a name here too, as an import does.
            DeclKind::ImportNamed(specs, path) | DeclKind::ExportFrom(specs, path) => {
                let from = module.imported(path);
                for spec in specs {
                    builder.import(&from, spec);
                }
            }
            DeclKind::ImportNamespace(name, path) | DeclKind::ExportNamespace(name, path) => {
                builder.namespace(span, name, module.imported(path));
            }
            // Command words have a namespace of their own.
            DeclKind::Instance(_)
            | DeclKind::Within(_)
            | DeclKind::Command { .. }
            | DeclKind::ImportCommands(..)
            | DeclKind::ExportCommandsFrom(..) => {}
        }
    }
    (builder.scope, builder.diagnostics)
}

struct Builder<'a> {
    publics: &'a AllPublics,
    path: &'a ModulePath,
    scope: GlobalScope,
    diagnostics: Vec<Diagnostic>,
}

impl Builder<'_> {
    /// Reports a name of a value or a namespace that cannot be taken.
    /// Built-in symbols can be shadowed.
    fn claim(&mut self, span: &Span, name: &Name) {
        let declared = matches!(self.scope.values.get(name), Some(ValueTarget::TopLevel(_)));
        if declared || self.scope.namespaces.contains_key(name) {
            self.diagnostics.push(duplicate(span, name));
        }
        self.diagnostics.extend(reserved(span, name));
    }

    fn value(&mut self, span: &Span, name: &Name) {
        self.claim(span, name);
        let target = ValueTarget::TopLevel((self.path.clone(), name.clone()));
        self.scope.values.insert(name.clone(), target);
    }

    fn namespace(&mut self, span: &Span, name: &Name, module: ModulePath) {
        self.claim(span, name);
        self.scope.namespaces.insert(name.clone(), module);
    }

    /// Reports a name of a type that is taken. No alias takes the name
    /// of a built-in one.
    fn claim_type(&mut self, span: &Span, name: &Name) {
        if self.scope.types.contains_key(name) {
            self.diagnostics.push(duplicate(span, name));
        }
    }

    fn ty(&mut self, span: &Span, name: &Name) {
        if BUILTIN_TYPE_NAMES.contains(&&**name) {
            self.diagnostics.push(error(
                ErrorCode::NameDuplicate,
                span,
                format!("'{name}' is the name of a built-in type, which no type alias can take"),
            ));
        } else {
            self.claim_type(span, name);
        }
        let target = TypeTarget::Alias((self.path.clone(), name.clone()));
        self.scope.types.insert(name.clone(), target);
    }

    fn import(&mut self, from: &ModulePath, spec: &ImportSpec) {
        let bound = spec.bound_name();
        let is_type = starts_upper(&spec.name);
        if is_type {
            self.claim_type(&spec.span, bound);
        } else {
            self.claim(&spec.span, bound);
        }
        let publics = self.publics.get(from);
        let namespace = publics.and_then(|p| p.namespaces.get(&spec.name));
        if let Some(publics) = publics {
            let pool = if is_type {
                &publics.types
            } else {
                &publics.values
            };
            if !pool.contains(&spec.name) && (is_type || namespace.is_none()) {
                let message = format!("module has no public symbol named '{}'", spec.name);
                self.diagnostics
                    .push(undefined(&spec.span, message).suggesting(&spec.name, pool));
            }
        }
        let origin = origin(self.publics, (from.clone(), spec.name.clone()));
        if is_type {
            let target = TypeTarget::Alias(origin);
            self.scope.types.insert(bound.clone(), target);
        } else if let Some(module) = namespace {
            let module = module.clone();
            self.scope.namespaces.insert(bound.clone(), module);
        } else {
            let target = ValueTarget::TopLevel(origin);
            self.scope.values.insert(bound.clone(), target);
        }
    }
}

/// The declaration a name is re-exported from, through every module in
/// between. Modules import one another in no circle, so that this ends.
fn origin(publics: &AllPublics, mut key: Key) -> Key {
    while let Some(next) = publics.get(&key.0).and_then(|p| p.origins.get(&key.1)) {
        key = next.clone();
    }
    key
}

// What the names of a module refer to ---------------------------------------

struct References<'a> {
    publics: &'a AllPublics,
    global: &'a GlobalScope,
    module: &'a LoadedModule,
    /// Every type parameter of the module, whatever declares it. That
    /// one is used only where it is in scope is for the type checker.
    type_params: HashSet<Name>,
    /// The local bindings in scope, the innermost last.
    locals: Vec<HashSet<Name>>,
    found: Vec<Diagnostic>,
}

impl<'a> References<'a> {
    fn check(
        publics: &'a AllPublics,
        global: &'a GlobalScope,
        module: &'a LoadedModule,
    ) -> Vec<Diagnostic> {
        let mut references = References {
            publics,
            global,
            module,
            type_params: type_params_of(&module.module),
            locals: Vec::new(),
            found: Vec::new(),
        };
        for decl in &module.module.decls {
            references.decl(decl);
        }
        references.found
    }

    fn within<T>(&mut self, names: HashSet<Name>, body: impl FnOnce(&mut Self) -> T) -> T {
        self.locals.push(names);
        let result = body(self);
        self.locals.pop();
        result
    }

    fn is_local(&self, name: &Name) -> bool {
        self.locals.iter().any(|l| l.contains(name))
    }

    fn decl(&mut self, decl: &Decl) {
        match &decl.kind {
            DeclKind::Value(d) => {
                self.maybe_type(&d.ty);
                self.expr(&d.body);
            }
            DeclKind::Function(d) => {
                self.type_param_bounds(&d.type_params);
                self.params(&d.params);
                self.maybe_type(&d.result);
                if let Some(w) = &d.within {
                    self.access(w);
                }
                self.within(names_of(&d.params), |r| r.expr(&d.body));
            }
            DeclKind::TypeAlias(_, params, t) => {
                self.type_param_bounds(params);
                self.ty(t);
            }
            DeclKind::Class(d) => {
                self.type_param_bounds(std::slice::from_ref(&d.param));
                for m in &d.methods {
                    self.params(&m.params);
                    self.ty(&m.result);
                    if let Some(e) = &m.default {
                        self.within(names_of(&m.params), |r| r.expr(e));
                    }
                }
            }
            DeclKind::Instance(d) => {
                self.type_param_bounds(&d.type_params);
                if let Some(q) = &d.qualifier {
                    self.qualified_class(q, &d.class);
                }
                self.ty(&d.ty);
                for m in &d.methods {
                    self.decl(m);
                }
            }
            // That the environment of a command is static is for the type
            // checker.
            DeclKind::Command { on, schema, .. } => {
                self.expr(on);
                if let Some(e) = schema {
                    self.expr(e);
                }
            }
            DeclKind::ImportCommands(words, path) | DeclKind::ExportCommandsFrom(words, path) => {
                self.imported_commands(words, path);
            }
            DeclKind::Within(w) | DeclKind::Access(_, w) => self.access(w),
            DeclKind::ImportNamed(..)
            | DeclKind::ImportNamespace(..)
            | DeclKind::ExportFrom(..)
            | DeclKind::ExportNamespace(..) => {}
        }
    }

    fn type_param_bounds(&mut self, params: &[TypeParam]) {
        for p in params {
            if let Some(b) = &p.bound {
                self.bound(b);
            }
        }
    }

    /// The name of a bound is for the type checker, which knows which
    /// there are (spec 4.2).
    fn bound(&mut self, bound: &SBound) {
        match bound {
            SBound::Type(t) => self.ty(t),
            SBound::All(bs) => bs.iter().for_each(|b| self.bound(b)),
            SBound::Qualified(q, n) => self.qualified_class(q, n),
            SBound::Named(_) | SBound::Class(..) => {}
        }
    }

    fn qualified_class(&mut self, namespace: &Spanned<Name>, class: &Spanned<Name>) {
        self.member(
            &namespace.span,
            &namespace.value,
            &class.span,
            &class.value,
            |p| &p.values,
            "class",
        );
    }

    /// Checks a name qualified by a namespace, which has to be one of
    /// the public names of the module that one names.
    fn member(
        &mut self,
        namespace_span: &Span,
        namespace: &Name,
        span: &Span,
        name: &Name,
        pool: impl Fn(&Publics) -> &BTreeSet<Name>,
        kind: &str,
    ) {
        let namespaces = &self.global.namespaces;
        let Some(module) = namespaces.get(namespace) else {
            let message = format!("undefined namespace: '{namespace}'");
            let d = undefined(namespace_span, message).suggesting(namespace, namespaces.keys());
            self.found.push(d);
            return;
        };
        let empty = BTreeSet::new();
        let pool = self.publics.get(module).map_or(&empty, pool);
        if !pool.contains(name) {
            let message = format!("namespace '{namespace}' has no public {kind} '{name}'");
            self.found
                .push(undefined(span, message).suggesting(name, pool));
        }
    }

    /// The names of access declarations (spec 5), which are found as
    /// those of types are. Which of the two a name is, what reads the
    /// constraint finds out.
    fn access(&mut self, access: &Access) {
        match access {
            Access::Fields(..) => {}
            Access::All(terms) => terms.iter().for_each(|t| self.access(t)),
            Access::Named(span, Some(namespace), name) => {
                let kind = "access constraint";
                self.member(span, namespace, span, name, |p| &p.types, kind);
            }
            Access::Named(span, None, name) => {
                let types = &self.global.types;
                if !types.contains_key(name) {
                    let aliases = types
                        .iter()
                        .filter(|(_, t)| matches!(t, TypeTarget::Alias(_)))
                        .map(|(n, _)| n);
                    let message = format!("undefined access constraint: '{name}'");
                    self.found
                        .push(undefined(span, message).suggesting(name, aliases));
                }
            }
        }
    }

    fn imported_commands(&mut self, words: &[Spanned<Name>], path: &Name) {
        let Some(publics) = self.publics.get(&self.module.imported(path)) else {
            return;
        };
        for w in words {
            if !publics.commands.contains(&w.value) {
                let message = format!("module exports no command '{}'", w.value);
                self.found
                    .push(undefined(&w.span, message).suggesting(&w.value, &publics.commands));
            }
        }
    }

    /// Parameters. A default sees the parameters before its own (spec
    /// 8.3).
    fn params(&mut self, params: &[Param]) {
        self.locals.push(HashSet::new());
        for p in params {
            let earlier = self.locals.last().expect("it was pushed above");
            if earlier.contains(&p.name) {
                self.found.push(duplicate(&p.span, &p.name));
            }
            self.found.extend(reserved(&p.span, &p.name));
            self.maybe_type(&p.ty);
            if let ParamKind::Keyword(Some(default)) = &p.kind {
                self.expr(default);
            }
            let earlier = self.locals.last_mut().expect("it was pushed above");
            earlier.insert(p.name.clone());
        }
        self.locals.pop();
    }

    fn maybe_type(&mut self, t: &Option<SType>) {
        if let Some(t) = t {
            self.ty(t);
        }
    }

    fn ty(&mut self, t: &SType) {
        match &t.kind {
            STypeKind::Named(None, name, args) => {
                let types = &self.global.types;
                if types.contains_key(name) || self.type_params.contains(name) {
                    args.iter().for_each(|t| self.ty(t));
                } else {
                    let builtin = BUILTIN_TYPE_NAMES.iter().copied();
                    let declared = types.keys().chain(&self.type_params).map(|n| &**n);
                    let message = format!("undefined type: '{name}'");
                    self.found.push(
                        undefined(&t.span, message).suggesting(name, builtin.chain(declared)),
                    );
                }
            }
            STypeKind::Named(Some(namespace), name, args) => {
                args.iter().for_each(|t| self.ty(t));
                let kind = "type alias";
                self.member(&t.span, namespace, &t.span, name, |p| &p.types, kind);
            }
            STypeKind::Array(t) | STypeKind::AsyncHandle(t) => self.ty(t),
            STypeKind::Map(k, v) => {
                self.ty(k);
                self.ty(v);
            }
            STypeKind::Record(fields) => fields.iter().for_each(|f| self.ty(&f.ty)),
            STypeKind::Function(ps, r) => {
                ps.iter().for_each(|t| self.ty(t));
                self.ty(r);
            }
            STypeKind::Union(ts) => ts.iter().for_each(|t| self.ty(t)),
            _ => {}
        }
    }

    fn exprs<'e>(&mut self, es: impl IntoIterator<Item = &'e Expr>) {
        es.into_iter().for_each(|e| self.expr(e));
    }

    fn expr(&mut self, e: &Expr) {
        match &*e.kind {
            ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) => {}
            ExprKind::Var(name) => self.var(&e.span, name),
            ExprKind::Dot(inner, field) => match self.namespace(inner) {
                Some((written, module)) => self.namespace_member(&written, &module, field),
                None => self.expr(inner),
            },
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => self.exprs([a, b]),
            ExprKind::Call(f, args) => {
                self.expr(f);
                self.exprs(args.iter().map(|a| &a.value));
            }
            ExprKind::Array(es) => self.exprs(es),
            ExprKind::Object(fields) => self.exprs(fields.iter().map(|(_, e)| e)),
            ExprKind::Text(parts) => self.parts(parts),
            ExprKind::Lambda(l) => {
                self.type_param_bounds(&l.type_params);
                self.params(&l.params);
                self.maybe_type(&l.result);
                self.within(names_of(&l.params), |r| r.expr(&l.body));
            }
            ExprKind::Not(e) | ExprKind::Neg(e) | ExprKind::Async(e) | ExprKind::Await(e) => {
                self.expr(e);
            }
            ExprKind::Do(b) => self.block(b),
            ExprKind::If(c, then, otherwise) => {
                self.expr(c);
                self.block(then);
                if let Some(b) = otherwise {
                    self.block(b);
                }
            }
            ExprKind::Cond(c, a, b) => self.exprs([c, a, b]),
            ExprKind::Case(scrutinee, arms) => {
                self.exprs(scrutinee);
                for arm in arms {
                    if let Some(CaseHeads::Values(es)) = &arm.heads {
                        self.exprs(es);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::For(x, xs, body) => {
                self.expr(xs);
                self.bound_in(x, body);
            }
            ExprKind::Try {
                body,
                catch,
                finally,
            } => {
                self.block(body);
                if let Some((e, handler)) = catch {
                    self.bound_in(e, handler);
                }
                if let Some(b) = finally {
                    self.block(b);
                }
            }
            ExprKind::Command(_, env, parts) => {
                self.exprs(env);
                self.parts(parts);
            }
            ExprKind::Env { args, options, .. } => {
                let args = args.iter().chain(options).flatten();
                self.exprs(args.map(|a| &a.value));
            }
        }
    }

    fn parts(&mut self, parts: &[TextPart]) {
        for p in parts {
            if let TextPart::Interp(e) | TextPart::Raw(e) = p {
                self.expr(e);
            }
        }
    }

    fn bound_in(&mut self, name: &Spanned<Name>, body: &Block) {
        self.found.extend(reserved(&name.span, &name.value));
        self.within([name.value.clone()].into(), |r| r.block(body));
    }

    fn var(&mut self, span: &Span, name: &Name) {
        let GlobalScope {
            values, namespaces, ..
        } = self.global;
        if self.is_local(name) || values.contains_key(name) {
            return;
        }
        let hint = match &**name {
            "raw" => "; a hole the shell parses is written #!{e} in a command string",
            _ => "",
        };
        let pool = self.locals.iter().flatten();
        let pool = pool.chain(values.keys()).chain(namespaces.keys());
        let message = format!("undefined name: '{name}'{hint}");
        self.found
            .push(undefined(span, message).suggesting(name, pool));
    }

    /// The module of the namespace an expression names, if it names one,
    /// with how it is written: one in scope, or one that another
    /// publishes (spec 5).
    fn namespace(&self, e: &Expr) -> Option<(String, ModulePath)> {
        match &*e.kind {
            ExprKind::Var(name) => {
                if self.is_local(name) || self.global.values.contains_key(name) {
                    return None;
                }
                let module = self.global.namespaces.get(name)?;
                Some((name.to_string(), module.clone()))
            }
            ExprKind::Dot(inner, field) => {
                let (written, module) = self.namespace(inner)?;
                let inner = self.publics.get(&module)?.namespaces.get(&field.value)?;
                Some((format!("{written}.{}", field.value), inner.clone()))
            }
            _ => None,
        }
    }

    fn namespace_member(&mut self, written: &str, module: &ModulePath, field: &Spanned<Name>) {
        let name = &field.value;
        let publics = self.publics.get(module);
        if publics.is_some_and(|p| p.values.contains(name)) {
            return;
        }
        if publics.is_some_and(|p| p.namespaces.contains_key(name)) {
            let message =
                format!("'{written}.{name}' is a namespace, not a value; name one of its members");
            self.found.push(undefined(&field.span, message));
            return;
        }
        let pool = publics
            .into_iter()
            .flat_map(|p| p.values.iter().chain(p.namespaces.keys()));
        let message = format!("namespace '{written}' has no public symbol '{name}'");
        self.found
            .push(undefined(&field.span, message).suggesting(name, pool));
    }

    /// A block. A binding is visible after its statement (spec 7.3), and
    /// a block binds no name twice (6.5).
    fn block(&mut self, block: &Block) {
        self.locals.push(HashSet::new());
        for stmt in &block.stmts {
            match stmt.kind.as_binding(&stmt.span) {
                StmtKind::Bind {
                    name, ty, value, ..
                } => {
                    self.maybe_type(&ty);
                    let before = self.found.len();
                    self.expr(&value);
                    self.explain_self_reference(&name, before);
                    let bound = self.locals.last_mut().expect("it was pushed above");
                    if !bound.insert(name.clone()) {
                        self.found.push(duplicate(&stmt.span, &name));
                    }
                    self.found.extend(reserved(&stmt.span, &name));
                }
                StmtKind::Expr(e) => self.expr(&e),
                StmtKind::Function(..) => unreachable!("it was made a binding"),
            }
        }
        self.locals.pop();
    }

    /// A function of a block cannot call itself (spec 6.5), which is
    /// said where it tries to.
    fn explain_self_reference(&mut self, name: &str, from: usize) {
        let message = format!("undefined name: '{name}'");
        for d in &mut self.found[from..] {
            if d.code == ErrorCode::NameUndefined && d.message.starts_with(&message) {
                d.notes.push("a binding of a block is in scope after its statement, not in its own right-hand side; a function that calls itself is declared at the top level".into());
            }
        }
    }
}

fn names_of(params: &[Param]) -> HashSet<Name> {
    params.iter().map(|p| p.name.clone()).collect()
}

/// The names of every type parameter that is declared in a module.
fn type_params_of(module: &Module) -> HashSet<Name> {
    fn add(params: &[TypeParam], found: &mut HashSet<Name>) {
        found.extend(params.iter().map(|p| p.name.value.clone()));
    }
    fn expr(e: &Expr, found: &mut HashSet<Name>) {
        if let ExprKind::Lambda(l) = &*e.kind {
            add(&l.type_params, found);
        }
        child_exprs(e).iter().for_each(|e| expr(e, found));
    }
    fn decl(d: &Decl, found: &mut HashSet<Name>) {
        let defaults = |params, found: &mut HashSet<Name>| {
            param_defaults(params).for_each(|e| expr(e, found));
        };
        match &d.kind {
            DeclKind::Value(d) => expr(&d.body, found),
            DeclKind::Function(d) => {
                add(&d.type_params, found);
                defaults(&d.params, found);
                expr(&d.body, found);
            }
            DeclKind::TypeAlias(_, params, _) => add(params, found),
            DeclKind::Class(d) => {
                add(std::slice::from_ref(&d.param), found);
                for m in &d.methods {
                    defaults(&m.params, found);
                    m.default.iter().for_each(|e| expr(e, found));
                }
            }
            DeclKind::Instance(d) => {
                add(&d.type_params, found);
                d.methods.iter().for_each(|m| decl(m, found));
            }
            _ => {}
        }
    }
    let mut found = HashSet::new();
    module.decls.iter().for_each(|d| decl(d, &mut found));
    found
}

// Aliases that refer to themselves ------------------------------------------

/// Reports each type alias that refers to itself, directly or through
/// others (spec 4.2).
fn recursive_aliases(program: &Program, scopes: &Scopes) -> Vec<Diagnostic> {
    let mut aliases = Vec::new();
    let mut edges: BTreeMap<Key, Vec<Key>> = BTreeMap::new();
    for module in program.modules.values() {
        for decl in &module.module.decls {
            if let DeclKind::TypeAlias(name, _, body) = &decl.kind {
                let key = (module.path.clone(), name.clone());
                let mut targets = Vec::new();
                named_types(body, &mut |namespace, name| {
                    targets.extend(alias_named(scopes, &module.path, namespace, name));
                });
                edges.insert(key.clone(), targets);
                aliases.push((key, &decl.span));
            }
        }
    }
    let reaches_itself = |key: &Key| {
        let mut seen = BTreeSet::new();
        let mut next: Vec<&Key> = edges[key].iter().collect();
        while let Some(k) = next.pop() {
            if k == key {
                return true;
            }
            if seen.insert(k) {
                next.extend(edges.get(k).into_iter().flatten());
            }
        }
        false
    };
    aliases
        .into_iter()
        .filter(|(key, _)| reaches_itself(key))
        .map(|((_, name), span)| {
            error(
                ErrorCode::TypeIllformed,
                span,
                format!("type alias '{name}' is recursive (directly or mutually)"),
            )
        })
        .collect()
}

/// The alias a name refers to in a module, if it is no built-in one.
pub fn alias_named(
    scopes: &Scopes,
    module: &ModulePath,
    namespace: Option<&Name>,
    name: &Name,
) -> Option<Key> {
    let mut scope = scopes.get(module)?;
    if let Some(namespace) = namespace {
        scope = scopes.get(scope.namespaces.get(namespace)?)?;
    }
    match scope.types.get(name)? {
        TypeTarget::Alias(key) => Some(key.clone()),
        TypeTarget::Builtin(_) => None,
    }
}

/// Visits every name of a type that is used in one.
fn named_types(t: &SType, visit: &mut dyn FnMut(Option<&Name>, &Name)) {
    match &t.kind {
        STypeKind::Named(namespace, name, args) => {
            visit(namespace.as_ref(), name);
            args.iter().for_each(|t| named_types(t, visit));
        }
        STypeKind::Array(t) | STypeKind::AsyncHandle(t) => named_types(t, visit),
        STypeKind::Map(k, v) => {
            named_types(k, visit);
            named_types(v, visit);
        }
        STypeKind::Record(fields) => fields.iter().for_each(|f| named_types(&f.ty, visit)),
        STypeKind::Function(ps, r) => {
            ps.iter().for_each(|t| named_types(t, visit));
            named_types(r, visit);
        }
        STypeKind::Union(ts) => ts.iter().for_each(|t| named_types(t, visit)),
        _ => {}
    }
}
