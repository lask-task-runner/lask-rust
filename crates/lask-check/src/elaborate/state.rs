//! What elaboration runs in: the scope of an expression, the state of
//! the whole, and how an attempt that fails is taken back.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use lask_syntax::ast::{Decl, DeclKind, SType};
use lask_syntax::code::{AdvisoryCode, ErrorCode, Stage};
use lask_syntax::diagnostic::{Advisory, Diagnostic};
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, NamedBound, Type, var_display};

use super::class_env::{ClassDecls, ClassEnv};
use super::{CommandEntry, CommandUse, CoreDecl, HoverInfo, SchemaUse};
use crate::core::{Contract, Core, CoreKind, EnvKind, VarRef};
use crate::loader::{ModulePath, Program};
use crate::resolve::{GlobalScope, Key, Scopes, ValueTarget};

/// Why elaboration stopped.
#[derive(Debug)]
pub(crate) enum Failure {
    Error(Box<Diagnostic>),
    /// Something it needs failed, and was reported where it failed: an
    /// error that only follows from another is not reported (spec 14.3).
    Dependency,
}

impl From<Diagnostic> for Failure {
    fn from(d: Diagnostic) -> Failure {
        Failure::Error(Box::new(d))
    }
}

pub(crate) type Res<T> = Result<T, Failure>;

pub(crate) fn diag(code: ErrorCode, span: &Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, Stage::Static, span.clone(), message)
}

pub(crate) fn fail<T>(code: ErrorCode, span: &Span, message: impl Into<String>) -> Res<T> {
    Err(diag(code, span, message).into())
}

pub(crate) fn mismatch<T>(span: &Span, expected: &Type, actual: &Type) -> Res<T> {
    Err(diag(ErrorCode::TypeMismatch, span, "type mismatch")
        .expected_actual(expected.to_string(), actual.to_string())
        .into())
}

/// Type parameters, each with its bound where it has one.
pub(crate) type TypeVars = Vec<(Name, Option<Bound>)>;

pub(crate) fn bound_map(vars: &TypeVars) -> BTreeMap<Name, Bound> {
    let bounded = |(v, b): &(Name, Option<Bound>)| Some((v.clone(), b.clone()?));
    vars.iter().filter_map(bounded).collect()
}

/// Inference variables are named `?x%n`, as no source names a type.
pub(crate) fn is_infer_var(name: &str) -> bool {
    name.starts_with('?')
}

pub(crate) fn has_infer(t: &Type) -> bool {
    match t {
        Type::Var(v) => is_infer_var(v),
        t => t.parts().into_iter().any(has_infer),
    }
}

/// The type parameters a generic local binding has, renamed apart by
/// where its lambda is written, as `T@line:column` (spec 6.1).
pub(crate) fn generalized_vars(t: &Type) -> Vec<Name> {
    distinct(t.vars().into_iter().filter(|v| v.contains('@')))
}

/// The items, each once, in the order they first come.
pub(crate) fn distinct<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// What an expression is elaborated in.
#[derive(Clone, Debug)]
pub(crate) struct Scope {
    pub module: ModulePath,
    /// The type parameters of the declaration (spec 4.2), and of the
    /// lambdas bound to a name around the expression (6.1).
    pub type_vars: Arc<BTreeSet<Name>>,
    pub bounds: Arc<BTreeMap<Name, Bound>>,
    /// Those of a lambda, which is never specialized: they are ordered
    /// as Number and String are, by the language (4.6).
    pub lambda_vars: Arc<BTreeSet<Name>>,
    pub locals: Locals,
}

/// The local bindings with their types.
pub(crate) type Locals = Arc<BTreeMap<Name, Type>>;

impl Scope {
    /// The top level of a module.
    pub fn of(module: &ModulePath) -> Scope {
        Scope {
            module: module.clone(),
            type_vars: Arc::default(),
            bounds: Arc::default(),
            lambda_vars: Arc::default(),
            locals: Arc::default(),
        }
    }

    /// The scope with these as the type parameters.
    pub fn with_type_vars(&self, vars: &TypeVars) -> Scope {
        Scope {
            type_vars: Arc::new(vars.iter().map(|(v, _)| v.clone()).collect()),
            bounds: Arc::new(bound_map(vars)),
            ..self.clone()
        }
    }

    /// The scope with the type parameters of a lambda in it as well.
    pub fn with_lambda_vars(&self, vars: &TypeVars) -> Scope {
        let names = || vars.iter().map(|(v, _)| v.clone());
        let mut scope = self.clone();
        Arc::make_mut(&mut scope.type_vars).extend(names());
        Arc::make_mut(&mut scope.lambda_vars).extend(names());
        let bounds = Arc::make_mut(&mut scope.bounds);
        for (v, b) in bound_map(vars) {
            bounds.entry(v).or_insert(b);
        }
        scope
    }

    pub fn with_locals(&self, locals: Locals) -> Scope {
        Scope {
            locals,
            ..self.clone()
        }
    }

    pub fn with_local(&self, name: &Name, ty: Type) -> Scope {
        let mut scope = self.clone();
        scope.bind(name, ty);
        scope
    }

    pub fn bind(&mut self, name: &Name, ty: Type) {
        Arc::make_mut(&mut self.locals).insert(name.clone(), ty);
    }

    pub fn bound_of(&self, var: &str) -> Option<Bound> {
        self.bounds.get(var).cloned()
    }

    /// Conformance (spec 4.4), where a type parameter with a type bound
    /// conforms to what its bound conforms to.
    pub fn conforms(&self, t: &Type, to: &Type) -> bool {
        let upper = |v: &str| match self.bounds.get(v) {
            Some(Bound::Type(u)) => Some(u.clone()),
            _ => None,
        };
        t.conforms_under(&upper, to)
    }

    /// A named predicate (spec 4.4), which a type parameter satisfies
    /// when its bound entails it.
    pub fn holds(&self, named: NamedBound, t: &Type) -> bool {
        named.admits(&|v| self.bound_of(v), t)
    }

    /// Whether every variable a type still has is a type parameter in
    /// scope (spec 4.4). Those stand for themselves, so the type is as
    /// concrete as it gets.
    pub fn is_settled(&self, t: &Type) -> bool {
        match t {
            Type::Var(v) => is_infer_var(v) || self.type_vars.contains(v),
            t => t.parts().into_iter().all(|p| self.is_settled(p)),
        }
    }

    /// The diagnostic of a use that puts in for a type variable a type
    /// outside its bound (spec 4.4).
    pub fn bound_violation(
        &self,
        span: &Span,
        callee: &str,
        var: &str,
        bound: &Bound,
        t: &Type,
    ) -> Diagnostic {
        let wanted = match bound {
            Bound::Named(_) | Bound::All(_) => format!("be {bound}"),
            Bound::Type(u) => format!("conform to {u}"),
            Bound::Class(c) => format!("have an instance of {}", c.key.1),
        };
        let hint = match (t, bound) {
            (Type::Var(w), _) if self.type_vars.contains(w) => format!(
                " (a type parameter has only what its bound gives it; declare it as <{w}: {bound}>)"
            ),
            (_, Bound::Named(named)) => match named {
                NamedBound::Orderable => " (Number and String are orderable, and a type with an instance orderable<...> in effect here)",
                NamedBound::Stringifiable => " (only String, Number, Bool and Any are stringifiable; use to_json for structured values)",
                NamedBound::Comparable => " (functions, handles, Void and Any cannot be compared)",
                NamedBound::Keyable => " (only String and Number are keyable)",
            }
            .into(),
            (_, Bound::Class(c)) => format!(" (no instance {}<{t}> is in effect here)", c.key.1),
            _ => String::new(),
        };
        let var = var_display(var);
        diag(
            ErrorCode::TypeBound,
            span,
            format!("'{callee}' requires {var} to {wanted}, but here it is {t}{hint}"),
        )
    }
}

/// An inference variable: the type, or a part of the type, of a
/// parameter written without one, while the body of its function is
/// checked to find what it is used at (spec 4.3).
#[derive(Clone, Debug)]
pub(crate) struct InferVar {
    /// The parameter it belongs to.
    pub origin: Name,
    /// The order it was made in: the check of a body solves only the
    /// variables made since it began.
    pub serial: usize,
    /// The shape a generic use gave it, with variables of its own, to
    /// which its uses are passed on.
    pub shape: Option<Type>,
    /// The types it is used at, with where.
    pub uppers: Vec<(Span, Type)>,
    pub bounds: Vec<Bound>,
    /// The types of the values the body puts where it is, as the other
    /// branches of a choice: what it is when it is used at none.
    pub lowers: Vec<Type>,
    /// Where a case dispatches on it by type. It is then to be `Any` or
    /// a union (spec 6.4).
    pub dispatch: Option<Span>,
}

/// A type alias once elaborated, its parameters standing for
/// themselves.
#[derive(Clone, Debug)]
pub(crate) struct Alias {
    pub params: TypeVars,
    pub ty: Type,
    pub contract: Option<Arc<Contract>>,
}

pub(crate) type CommandTable = BTreeMap<Name, CommandEntry>;

/// The part of the state that an attempt that fails leaves as it was.
/// Its maps are shared until they change, so that keeping a copy is
/// cheap.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tables {
    pub decls: Arc<BTreeMap<Key, Arc<CoreDecl>>>,
    /// Declarations as checked once the types of their parameters were
    /// inferred (spec 4.3), while they are: a recursive call reads its
    /// header from here.
    pub overrides: Arc<BTreeMap<Key, Arc<Decl>>>,
    pub aliases: Arc<BTreeMap<Key, Arc<Alias>>>,
    /// The contracts of the refined locals in scope, for hover.
    pub local_contracts: Arc<BTreeMap<Name, Arc<Contract>>>,
    /// The command words of each module (spec ch. 5), read once.
    pub commands: Arc<BTreeMap<ModulePath, Arc<CommandTable>>>,
    /// The modules whose command words are being read. What is
    /// elaborated meanwhile is reached from the environment of a command
    /// declaration, which may run nothing.
    pub commands_building: Arc<BTreeSet<ModulePath>>,
    /// The declarations being elaborated, innermost last.
    pub current: Arc<Vec<Key>>,
    /// The command words each declaration dispatches through, with the
    /// module of each.
    pub dispatched: Arc<BTreeMap<Key, BTreeSet<(ModulePath, Name)>>>,
    /// The bounds of the type parameters of generic local bindings.
    pub local_bounds: Arc<BTreeMap<Name, Bound>>,
    pub infer: Arc<BTreeMap<Name, InferVar>>,
    pub infer_next: usize,
    /// Set while a body is checked only to find what its parameters are
    /// used at: the check that follows records what this one would.
    pub quiet: bool,
}

/// What elaboration finds, in the order it does.
#[derive(Clone, Debug, Default)]
pub(crate) struct Notes {
    pub hover: Vec<HoverInfo>,
    pub command_uses: Vec<CommandUse>,
    pub schema_uses: Vec<SchemaUse>,
    pub advisories: Vec<Advisory>,
}

/// The units (declarations, type aliases, command declarations and
/// imports) that failed. Each contributes its first error, and the
/// others are still checked (spec 14.3). This outlives an attempt that
/// fails: a unit that failed while another was elaborated failed for
/// good.
#[derive(Clone, Debug, Default)]
pub(crate) struct Failures {
    pub errors: Vec<Diagnostic>,
    pub decls: BTreeSet<Key>,
    pub aliases: BTreeSet<Key>,
    /// Command words, with the module whose table they belong to.
    pub words: BTreeSet<(ModulePath, Name)>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    pub tables: Tables,
    pub notes: Notes,
    pub failures: Failures,
}

pub(crate) struct Mark {
    tables: Tables,
    notes: [usize; 4],
}

impl State {
    pub fn mark(&self) -> Mark {
        let n = &self.notes;
        Mark {
            tables: self.tables.clone(),
            notes: [
                n.hover.len(),
                n.command_uses.len(),
                n.schema_uses.len(),
                n.advisories.len(),
            ],
        }
    }

    pub fn reset(&mut self, mark: Mark) {
        self.tables = mark.tables;
        let [hover, command_uses, schema_uses, advisories] = mark.notes;
        self.notes.hover.truncate(hover);
        self.notes.command_uses.truncate(command_uses);
        self.notes.schema_uses.truncate(schema_uses);
        self.notes.advisories.truncate(advisories);
    }
}

impl Deref for State {
    type Target = Tables;

    fn deref(&self) -> &Tables {
        &self.tables
    }
}

impl DerefMut for State {
    fn deref_mut(&mut self) -> &mut Tables {
        &mut self.tables
    }
}

/// The elaborator: the program it reads, and its state.
pub(crate) struct Elab<'a> {
    pub program: &'a Program,
    pub scopes: &'a Scopes,
    /// Whether name resolution reported errors (spec 14.3). A reference
    /// to something left out then follows from them.
    pub names_failed: bool,
    pub class_decls: ClassDecls<'a>,
    pub classes: ClassEnv,
    pub st: State,
}

impl<'a> Elab<'a> {
    /// The names visible at the top level of a module.
    pub fn global(&self, module: &ModulePath) -> &'a GlobalScope {
        static NOTHING: GlobalScope = GlobalScope {
            values: BTreeMap::new(),
            types: BTreeMap::new(),
            namespaces: BTreeMap::new(),
        };
        self.scopes.get(module).unwrap_or(&NOTHING)
    }

    pub fn value_target(&self, scope: &Scope, name: &Name) -> Option<&'a ValueTarget> {
        self.global(&scope.module).values.get(name)
    }

    /// The declarations of a module.
    pub fn decls_of(&self, module: &ModulePath) -> &'a [Decl] {
        let program = self.program;
        program
            .modules
            .get(module)
            .map_or(&[], |m| m.module.decls.as_slice())
    }

    /// The type parameters and the body of a type alias as declared.
    pub fn alias_decl(&self, key: &Key) -> Option<(&'a [lask_syntax::ast::TypeParam], &'a SType)> {
        self.decls_of(&key.0).iter().find_map(|d| match &d.kind {
            DeclKind::TypeAlias(name, params, ty) if *name == key.1 => {
                Some((params.as_slice(), ty))
            }
            _ => None,
        })
    }

    /// Run an elaboration, recovering from any failure. The state goes
    /// back to what it was before, all but the units found to fail.
    pub fn recover<T>(&mut self, act: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let mark = self.st.mark();
        let result = act(self);
        if result.is_err() {
            self.st.reset(mark);
        }
        result
    }

    /// Attempt an elaboration where there is another way to read the
    /// expression. No other way can do without what failed elsewhere, so
    /// that is not recovered from.
    pub fn attempt<T>(
        &mut self,
        act: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<Result<T, Box<Diagnostic>>> {
        match self.recover(act) {
            Ok(x) => Ok(Ok(x)),
            Err(Failure::Error(d)) => Ok(Err(d)),
            Err(Failure::Dependency) => Err(Failure::Dependency),
        }
    }

    /// Record the failure of a unit: its error, unless it only followed
    /// from another.
    pub fn record_failure(&mut self, failure: Failure) {
        if let Failure::Error(d) = failure {
            self.st.failures.errors.push(*d);
        }
    }

    /// Elaborate a unit that recovers on its own.
    pub fn unit(&mut self, act: impl FnOnce(&mut Self) -> Res<()>) {
        if let Err(failure) = self.recover(act) {
            self.record_failure(failure);
        }
    }

    /// What a name that the scopes know and the program does not hold
    /// fails with. Once name resolution failed (spec 14.3) that follows
    /// from an error already reported.
    pub fn missing(&self, what: String) -> Failure {
        if self.names_failed {
            return Failure::Dependency;
        }
        let message = format!("internal: missing {what}");
        diag(ErrorCode::NameUndefined, &Span::NONE, message).into()
    }

    /// Elaborate with the quiet flag set, or clear: what is elaborated
    /// on demand from inside a quiet check is elaborated once, and has
    /// to be recorded.
    pub fn with_quiet<T>(&mut self, quiet: bool, act: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        let before = std::mem::replace(&mut self.st.quiet, quiet);
        let result = act(self);
        self.st.quiet = before;
        result
    }

    /// Record an advisory (spec 14.2); elaboration goes on.
    pub fn advise(&mut self, code: AdvisoryCode, span: &Span, message: impl Into<String>) {
        if !self.st.quiet {
            let advisory = Advisory::new(code, span.clone(), message);
            self.st.notes.advisories.push(advisory);
        }
    }

    /// Record a name where it is used, with its type.
    pub fn record_var(&mut self, span: &Span, name: &Name, ty: &Type, decl: Option<&Key>) {
        if self.st.quiet {
            return;
        }
        let contract = match decl {
            None => self.st.local_contracts.get(name).cloned(),
            Some(key) => self.st.decls.get(key).and_then(|d| d.contract().cloned()),
        };
        self.st.notes.hover.push(HoverInfo {
            span: span.clone(),
            name: name.clone(),
            ty: ty.clone(),
            decl: decl.cloned(),
            builtin: None,
            contract,
        });
    }

    pub fn record_builtin(&mut self, span: &Span, name: &Name, ty: &Type, builtin: &Name) {
        if !self.st.quiet {
            self.st.notes.hover.push(HoverInfo {
                span: span.clone(),
                name: name.clone(),
                ty: ty.clone(),
                decl: None,
                builtin: Some(builtin.clone()),
                contract: None,
            });
        }
    }

    pub fn record_command_use(&mut self, usage: CommandUse) {
        if !self.st.quiet {
            self.st.notes.command_uses.push(usage);
        }
    }

    /// Elaborate with the contracts of the locals changed, and put them
    /// back: what a binding hides is visible again after its scope.
    pub fn with_local_contracts<T>(
        &mut self,
        change: impl FnOnce(&mut BTreeMap<Name, Arc<Contract>>),
        act: impl FnOnce(&mut Self) -> Res<T>,
    ) -> Res<T> {
        let before = self.st.local_contracts.clone();
        change(Arc::make_mut(&mut self.st.local_contracts));
        let result = act(self);
        self.st.local_contracts = before;
        result
    }

    /// The module of the declaration being elaborated.
    pub fn current_module(&self) -> ModulePath {
        match self.st.current.last() {
            Some((module, _)) => module.clone(),
            None => self.program.entry.clone(),
        }
    }
}

/// An environment in the notation of environment expressions (spec 6.7),
/// for display. One named by a binding or produced by a call is shown as
/// that, its value being known only at run time.
pub(crate) fn render_env(env: &Core) -> String {
    let named = |args: &[(Name, Core)], name: &str| {
        let arg = args.iter().find(|(n, _)| &**n == name)?;
        arg.1.as_text().cloned()
    };
    match &*env.kind {
        CoreKind::Env(EnvKind::Local, _) => "#local".into(),
        CoreKind::Env(EnvKind::Docker, args) => {
            if let Some(image) = named(args, "image") {
                format!("#{image}")
            } else if let Some(recipe) = named(args, "dockerfile") {
                format!("#{}", recipe_source(&recipe))
            } else {
                "#?".into()
            }
        }
        CoreKind::Runnable(base, _) => format!("{}{{...}}", render_env(base)),
        CoreKind::Var(VarRef::Top((_, name))) => name.to_string(),
        CoreKind::Call(f, _, _) => match &*f.kind {
            CoreKind::Var(VarRef::Top((_, name))) => format!("{name}(...)"),
            _ => "#?".into(),
        },
        _ => "#?".into(),
    }
}

/// A recipe path as a head writes it (spec 6.7): a relative one with a
/// leading `./`. That of a dependency cached outside the project is
/// shown by its absolute path, which no head could name.
pub fn recipe_source(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("./{path}")
    }
}

/// A spanned name, for the lists of names that diagnostics point at.
pub(crate) fn names_of(words: &[Spanned<Name>]) -> impl Iterator<Item = &Name> {
    words.iter().map(|w| &w.value)
}
