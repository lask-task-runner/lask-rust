//! Elaboration: type checking (spec ch. 4 and 7), together with the
//! translation to the core language (7.6).
//!
//! A declaration is typed when it is first needed, once. One that refers
//! to itself needs the type of its result written, as its type is then
//! known without its body.
//!
//! What the modules here have in common is [`state::Elab`], the program
//! with what has been found of it.

mod block;
mod call;
mod class;
mod class_env;
mod command;
mod decl;
mod env;
mod expr;
mod infer;
mod lambda;
mod ops;
mod predicate;
mod specialize;
mod state;
mod types;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_syntax::ast::{DeclKind, ImportSpec, TextPart};
use lask_syntax::diagnostic::{Advisory, Diagnostic};
use lask_syntax::shell::SimpleCommand;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, Type};

use crate::command_schema::Schema;
use crate::core::{Contract, Core, CoreKind};
use crate::loader::{LoadedModule, ModulePath, Program};
use crate::resolve::{Key, Scopes, entry_public_values, starts_upper};

pub use env::{IMAGE_OPTIONS, run_options};
pub use expr::read_field_type;
pub use specialize::{is_template, specialized_name};
pub use state::recipe_source;

use class_env::{ClassDecls, ClassEnv};
use state::{Elab, Failures, State};

/// The parameters of a function called by its name (spec 7.5).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StaticParams {
    pub positional: Vec<(Name, Type)>,
    /// The variadic parameter, with the type of its elements.
    pub variadic: Option<(Name, Type)>,
    pub keywords: Vec<(Name, Type)>,
    /// The keyword parameters without a default, which every call gives.
    pub required: Vec<Name>,
}

impl StaticParams {
    /// The type of the function as a value, which takes its variadic
    /// parameter as an array and no keyword.
    fn function_type(&self, result: Type) -> Type {
        let variadic = self.variadic.iter().map(|(_, t)| Type::array(t.clone()));
        let positional = self.positional.iter().map(|(_, t)| t.clone());
        Type::fun(positional.chain(variadic).collect::<Vec<_>>(), result)
    }

    /// The types the parameters have in the body.
    fn types(&self) -> BTreeMap<Name, Type> {
        let variadic = self.variadic.iter();
        let variadic = variadic.map(|(n, t)| (n.clone(), Type::array(t.clone())));
        let named = self.positional.iter().chain(&self.keywords).cloned();
        named.chain(variadic).collect()
    }
}

/// A top-level declaration, elaborated.
#[derive(Clone, Debug)]
pub struct CoreDecl {
    pub module: ModulePath,
    pub name: Name,
    pub type_vars: Vec<Name>,
    pub ty: Type,
    pub core: Core,
    /// The parameters of a function.
    pub params: Option<StaticParams>,
    pub bounds: BTreeMap<Name, Bound>,
}

impl CoreDecl {
    /// What the annotation of a binding asks of its value.
    pub fn contract(&self) -> Option<&Arc<Contract>> {
        match &*self.core.kind {
            CoreKind::Check(_, contract, _) => Some(contract),
            _ => None,
        }
    }
}

/// A program, elaborated.
#[derive(Clone, Debug)]
pub struct CoreProgram {
    pub entry: ModulePath,
    pub base: Arc<str>,
    pub decls: Arc<BTreeMap<Key, Arc<CoreDecl>>>,
    /// The declarations that everything the program can evaluate starts
    /// from (spec 10.3, 11.4): those of the entry module, and the public
    /// values it re-exports, since the command line calls those as it
    /// calls its own.
    pub roots: Vec<Key>,
    /// The names of the entry module marked `internal`, which the command
    /// line does not reach.
    pub internal: BTreeSet<Name>,
    /// The command words of each module.
    pub commands: Arc<BTreeMap<ModulePath, Arc<BTreeMap<Name, CommandEntry>>>>,
    /// The command words each declaration dispatches through, with the
    /// module of each.
    pub dispatched: Arc<BTreeMap<Key, BTreeSet<(ModulePath, Name)>>>,
    pub command_uses: Vec<CommandUse>,
    pub schema_uses: Vec<SchemaUse>,
    pub hover: Vec<HoverInfo>,
    /// In the order of the source, each once.
    pub advisories: Vec<Advisory>,
    /// The types each class has an instance for, which the command line
    /// may run a generic function at (spec 11.2).
    pub instances: BTreeMap<Key, Vec<Type>>,
}

/// A command as elaboration resolved it.
#[derive(Clone, Debug)]
pub struct CommandUse {
    /// The whole expression, from its `$`.
    pub span: Span,
    /// The environment that dispatch found, as it would be written. None
    /// for a command that gives its own.
    pub env: Option<String>,
    /// The command words that selected it.
    pub words: Vec<Spanned<Name>>,
    /// The command string as written.
    pub parts: Vec<TextPart>,
}

/// A command that is checked against the schema of its word.
#[derive(Clone, Debug)]
pub struct SchemaUse {
    pub word: Name,
    pub schema: Schema,
    pub command: SimpleCommand,
}

/// A name where it is used, with what it is.
#[derive(Clone, Debug)]
pub struct HoverInfo {
    pub span: Span,
    pub name: Name,
    pub ty: Type,
    pub decl: Option<Key>,
    pub builtin: Option<Name>,
    /// What the refinement of its type asks of it (spec 4.7).
    pub contract: Option<Arc<Contract>>,
}

/// A command word of a module.
#[derive(Clone, Debug)]
pub struct CommandEntry {
    /// Where the word is declared, which for an imported one is in
    /// another module.
    pub span: Span,
    /// The environment. Its references are resolved, so it can stand at a
    /// command of any module.
    pub env: Core,
    pub source: EnvSource,
    /// The module of the declaration and its position there: one reached
    /// along two imports is one.
    pub origin: (ModulePath, usize),
    pub schema: Option<Schema>,
}

/// What selection compares (spec 10.9). The environment of a command
/// declaration is computed when a command runs, so two declarations are
/// known to name one environment only where the text shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvSource {
    /// A literal environment, in a canonical form.
    Literal(String),
    Binding(Key),
    Decl(ModulePath, usize),
}

/// The elaboration of some modules of a program, which the rest can go on
/// from: the language server keeps that of the dependencies of a project,
/// which do not change while the project is edited.
pub struct Elaborated {
    modules: BTreeSet<ModulePath>,
    state: State,
}

/// Elaborate a program whose names all resolved.
///
/// # Errors
/// Every independent error in it (spec 14.3).
pub fn elaborate(program: &Program, scopes: &Scopes) -> Result<CoreProgram, Vec<Diagnostic>> {
    match elaborate_recovering(program, scopes, &[], None) {
        (errors, core) if errors.is_empty() => Ok(core),
        (errors, _) => Err(errors),
    }
}

/// Elaborate what does not depend on something that failed, given the
/// errors name resolution reported. What holds one of those is not
/// elaborated: its names do not all mean something, and checking it would
/// only report what follows from them. Gives the errors found, and the
/// program of what did elaborate.
pub fn elaborate_recovering(
    program: &Program,
    scopes: &Scopes,
    name_errors: &[Diagnostic],
    resumed: Option<&Elaborated>,
) -> (Vec<Diagnostic>, CoreProgram) {
    let failed = units_holding(program, name_errors);
    let mut state = resumed.map_or_else(State::default, |e| e.state.clone());
    state.failures.decls.extend(failed.decls);
    state.failures.aliases.extend(failed.aliases);
    state.failures.words.extend(failed.words);
    let done = |m: &ModulePath| resumed.is_some_and(|e| e.modules.contains(m));
    let mut elab = Elab::new(program, scopes, name_errors, state);
    elab.units(&|m| !done(m));
    let instances = elab.instance_heads();
    let State {
        tables,
        mut notes,
        failures,
    } = elab.st;
    // An expression elaborated twice reports once.
    notes.advisories.sort_by(|a, b| a.span.cmp(&b.span));
    let mut advisories: Vec<Advisory> = Vec::new();
    for a in notes.advisories {
        if !advisories.contains(&a) {
            advisories.push(a);
        }
    }
    let of_entry = tables.decls.keys().filter(|(m, _)| *m == program.entry);
    let mut roots: Vec<Key> = of_entry.cloned().collect();
    for (_, key) in entry_public_values(program, scopes) {
        if tables.decls.contains_key(&key) && !roots.contains(&key) {
            roots.push(key);
        }
    }
    let entry = program.modules.get(&program.entry);
    let core = CoreProgram {
        entry: program.entry.clone(),
        base: program.base.clone(),
        decls: tables.decls,
        roots,
        internal: entry.map_or_else(BTreeSet::new, |m| {
            m.module.internal.iter().cloned().collect()
        }),
        commands: tables.commands,
        dispatched: tables.dispatched,
        command_uses: notes.command_uses,
        schema_uses: notes.schema_uses,
        hover: notes.hover,
        advisories,
        instances,
    };
    (failures.errors, core)
}

/// Elaborate some modules alone. They import no module that is not among
/// them, so the result depends on nothing but their sources and the
/// directories of the program.
pub fn elaborate_modules(
    program: &Program,
    scopes: &Scopes,
    name_errors: &[Diagnostic],
    modules: BTreeSet<ModulePath>,
) -> Elaborated {
    let mut failed = units_holding(program, name_errors);
    failed.decls.retain(|(m, _)| modules.contains(m));
    failed.aliases.retain(|(m, _)| modules.contains(m));
    failed.words.retain(|(m, _)| modules.contains(m));
    let state = State {
        failures: failed,
        ..State::default()
    };
    let mut elab = Elab::new(program, scopes, name_errors, state);
    elab.units(&|m| modules.contains(m));
    let state = elab.st;
    Elaborated { modules, state }
}

impl<'a> Elab<'a> {
    fn new(
        program: &'a Program,
        scopes: &'a Scopes,
        name_errors: &[Diagnostic],
        st: State,
    ) -> Elab<'a> {
        Elab {
            program,
            scopes,
            names_failed: !name_errors.is_empty(),
            class_decls: ClassDecls::of(program),
            classes: ClassEnv::default(),
            st,
        }
    }

    /// Elaborate every unit of the modules selected, each recovering on
    /// its own. Every command declaration is checked, whether or not a
    /// command uses it, and so is every type alias.
    fn units(&mut self, selected: &dyn Fn(&ModulePath) -> bool) {
        self.read_classes();
        let program = self.program;
        let modules = || program.modules.values().filter(|m| selected(&m.path));
        let decls = || modules().flat_map(|m| m.module.decls.iter().map(|d| (&m.path, d)));
        for m in modules() {
            self.unit(|e| e.command_table(&m.path).map(drop));
        }
        for (module, d) in decls() {
            if let DeclKind::TypeAlias(name, ..) = &d.kind {
                self.unit(|e| e.try_alias(&(module.clone(), name.clone())).map(drop));
            }
        }
        for (module, d) in decls() {
            let name = match &d.kind {
                DeclKind::Value(v) => &v.name,
                DeclKind::Function(f) => &f.name,
                _ => continue,
            };
            self.unit(|e| e.try_demand(&(module.clone(), name.clone())).map(drop));
        }
        for (module, d) in decls() {
            if let DeclKind::Class(_) = &d.kind {
                self.unit(|e| e.check_class(module, d));
            }
        }
        for (module, d) in decls() {
            if let DeclKind::Instance(_) = &d.kind {
                self.unit(|e| e.check_instance(module, d));
            }
        }
        for (module, d) in decls() {
            self.unit(|e| e.check_class_vars_used(module, d));
        }
        if selected(&program.entry) {
            self.unit(Elab::specialize_entry);
        }
        self.unit(Elab::specialize_all);
    }
}

/// The units that hold an error of name resolution. A name that an import
/// binds by mistake, a duplicate, takes the module's own declaration of
/// that name with it; one it binds to nothing is caught where it is used.
fn units_holding(program: &Program, errors: &[Diagnostic]) -> Failures {
    let holds_error = |outer: &Span| errors.iter().any(|d| outer.contains(&d.span));
    let mut failed = Failures::default();
    for LoadedModule { path, module, .. } in program.modules.values() {
        let key = |n: &Name| (path.clone(), n.clone());
        for d in module.decls.iter().filter(|d| holds_error(&d.span)) {
            match &d.kind {
                DeclKind::Value(v) => failed.decls.extend([key(&v.name)]),
                DeclKind::Function(f) => failed.decls.extend([key(&f.name)]),
                DeclKind::TypeAlias(n, ..) | DeclKind::Access(n, _) => {
                    failed.aliases.extend([key(n)]);
                }
                DeclKind::Command { words, .. }
                | DeclKind::ImportCommands(words, _)
                | DeclKind::ExportCommandsFrom(words, _) => {
                    failed.words.extend(words.iter().map(|w| key(&w.value)));
                }
                DeclKind::ImportNamed(specs, _) | DeclKind::ExportFrom(specs, _) => {
                    let bad = specs.iter().filter(|s| holds_error(&s.span));
                    for n in bad.map(ImportSpec::bound_name) {
                        if starts_upper(n) {
                            failed.aliases.insert(key(n));
                        } else {
                            failed.decls.insert(key(n));
                        }
                    }
                }
                DeclKind::ImportNamespace(n, _) | DeclKind::ExportNamespace(n, _) => {
                    failed.decls.extend([key(n)]);
                }
                DeclKind::Class(c) => {
                    failed.decls.insert(key(&c.name));
                    let methods = c.methods.iter().map(|m| key(&m.name.value));
                    failed.decls.extend(methods);
                }
                DeclKind::Within(_) | DeclKind::Instance(_) => {}
            }
        }
    }
    failed
}
