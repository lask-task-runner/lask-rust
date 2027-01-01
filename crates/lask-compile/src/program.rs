//! From the path of a module to a checked program.

use std::collections::BTreeSet;

use lask_check::elaborate::{CoreProgram, Elaborated, elaborate_recovering};
use lask_check::loader::{LoadedModule, Program, Sources, load};
use lask_check::prove::prove_refinements;
use lask_check::resolve::{Scopes, resolve_program};
use lask_syntax::ast::{DeclKind, ExprKind, Module, Param, ParamKind};
use lask_syntax::code::AdvisoryCode;
use lask_syntax::diagnostic::{Advisory, Diagnostic, settle};
use lask_syntax::doc::{Doc, block_above};
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use std::sync::Arc;

use crate::check::constraint_advisories;
use crate::confirm::check_confirm;
use crate::refine::check_constants;
use crate::uses::Analysis;
use crate::within::{Constraints, read_constraints};

/// A program without errors.
#[derive(Clone)]
pub struct Compiled {
    pub program: Program,
    pub scopes: Scopes,
    pub core: CoreProgram,
    pub constraints: Constraints,
}

/// A loaded program with what its check found. The core program holds the
/// declarations that did elaborate.
#[derive(Clone)]
pub struct Checked {
    pub program: Program,
    /// Settled (spec 14.3).
    pub errors: Vec<Diagnostic>,
    pub scopes: Scopes,
    pub core: CoreProgram,
    pub constraints: Constraints,
}

/// What there is of a program that does not compile: what each stage gave
/// that the ones before it let begin.
#[derive(Clone, Default)]
pub struct Partial {
    /// The entry module, if it parses.
    pub module: Option<Arc<Module>>,
    pub program: Option<Program>,
    pub scopes: Scopes,
    pub core: Option<CoreProgram>,
}

/// Loads and checks the program of an entry module.
///
/// # Errors
/// Every independent error in it (spec 14.3).
pub fn compile(sources: &dyn Sources, entry: &str) -> Result<Compiled, Vec<Diagnostic>> {
    Checked::new(load(sources, entry).map_err(settle)?).compiled()
}

/// The same, without the check of its access constraints: for `envs
/// files | network | access`, which report what the constraints find and
/// do not fail on it (spec 11.4).
pub fn compile_unconstrained(
    sources: &dyn Sources,
    entry: &str,
) -> Result<Compiled, Vec<Diagnostic>> {
    let program = load(sources, entry).map_err(settle)?;
    Checked::with(program, false).compiled()
}

/// What can be had of a program, with its errors. Help is given from the
/// source even where the module does not check (spec 11.6).
pub fn compile_partial(sources: &dyn Sources, entry: &str) -> (Vec<Diagnostic>, Partial) {
    let program = match load(sources, entry) {
        Ok(program) => program,
        Err(errors) => {
            let source = sources.read(entry).ok();
            let parsed = source.and_then(|s| sources.parse(entry, &s).ok());
            let partial = Partial {
                module: parsed.map(|(module, _)| module),
                ..Partial::default()
            };
            return (settle(errors), partial);
        }
    };
    let checked = Checked::new(program);
    let errors = checked.errors.clone();
    let mut partial = checked.partial();
    if !errors.is_empty() {
        partial.core = None;
    }
    (errors, partial)
}

impl Checked {
    pub fn new(program: Program) -> Checked {
        Checked::with(program, true)
    }

    fn with(program: Program, constrained: bool) -> Checked {
        let (errors, scopes) = resolve_program(&program);
        Checked::resolved(program, errors, scopes, None, constrained)
    }

    /// The check of a program whose names are resolved, resuming from the
    /// elaboration of some of its modules.
    pub(crate) fn resolved(
        program: Program,
        name_errors: Vec<Diagnostic>,
        scopes: Scopes,
        resumed: Option<&Elaborated>,
        constrained: bool,
    ) -> Checked {
        let (type_errors, mut core) =
            elaborate_recovering(&program, &scopes, &name_errors, resumed);
        let (spec_errors, constraints) = read_constraints(&program);
        let mut errors = [name_errors, type_errors, spec_errors].concat();
        let analysis = Analysis::new(&core, constraints);
        // A constant that breaks the refinement it is held to is found in
        // the declarations that elaborated, as an error independent of
        // those of the others.
        let (refuted, unproven) = check_constants(&analysis.reader);
        // The rest reads the whole program, which only one that elaborated
        // is.
        if errors.is_empty() {
            let within = match constrained {
                true => analysis.check(),
                false => vec![],
            };
            // Where a constant already broke a predicate, that is what is
            // said, and not what the prover makes of it.
            let (mut unproved, mut doubted) = prove_refinements(&core);
            unproved.retain(|d| !refuted.iter().any(|r| r.span == d.span));
            doubted.retain(|a| !unproven.iter().any(|u| u.span == a.span));
            core.advisories.extend(analysis.secret_advisories());
            core.advisories
                .extend(constraint_advisories(&analysis.constraints));
            core.advisories.extend(declaration_advisories(&program));
            core.advisories.extend(unproven);
            core.advisories.extend(doubted);
            core.advisories.sort_by(|a, b| a.span.cmp(&b.span));
            errors = [refuted, unproved, within].concat();
        } else {
            errors.extend(refuted);
        }
        Checked {
            errors: settle(errors),
            scopes,
            core,
            constraints: analysis.constraints,
            program,
        }
    }

    /// The program, when it has no error. The confirmations of the project
    /// file refer to it, and one that does not is an error.
    pub fn compiled(self) -> Result<Compiled, Vec<Diagnostic>> {
        if !self.errors.is_empty() {
            return Err(self.errors);
        }
        let errors = check_confirm(&self.program, &self.scopes, &self.core);
        if !errors.is_empty() {
            return Err(settle(errors));
        }
        Ok(Compiled {
            program: self.program,
            scopes: self.scopes,
            core: self.core,
            constraints: self.constraints,
        })
    }

    pub fn partial(self) -> Partial {
        let entry = self.program.modules.get(&self.program.entry);
        Partial {
            module: entry.map(|m| m.module.clone()),
            program: Some(self.program),
            scopes: self.scopes,
            core: Some(self.core),
        }
    }
}

/// What the declarations of a program say that no check of their types
/// sees (spec 14.2): an `@param` of a documentation comment that names no
/// parameter of its declaration, a keyword parameter named `help`, which
/// the command line cannot give as `--help` (11.6), and a module that
/// writes `export` on some declarations and leaves it out on others (5).
fn declaration_advisories(program: &Program) -> Vec<Advisory> {
    let mut out = Vec::new();
    for loaded in program.modules.values() {
        for decl in &loaded.module.decls {
            let (name, params) = match &decl.kind {
                DeclKind::Function(f) => (&f.name, &f.params),
                DeclKind::Value(v) => match &*v.body.kind {
                    ExprKind::Lambda(l) => (&v.name, &l.params),
                    _ => continue,
                },
                _ => continue,
            };
            advise_function(loaded, &decl.span, name, params, &mut out);
        }
        out.extend(mixed_exports(loaded));
    }
    out
}

fn advise_function(
    loaded: &LoadedModule,
    span: &Span,
    name: &Name,
    params: &[Param],
    out: &mut Vec<Advisory>,
) {
    let line = span.start().map_or(0, |at| at.line);
    let doc = block_above(&loaded.source, &loaded.comments, line);
    for (param, _) in doc.map_or(vec![], |text| Doc::parse(&text).params) {
        if !params.iter().any(|p| *p.name == *param) {
            let message = format!(
                "the documentation of '{name}' describes @param {param}, which '{name}' does not have"
            );
            let code = AdvisoryCode::DocParamUnknown;
            out.push(Advisory::new(code, span.clone(), message));
        }
    }
    if loaded.module.internal.contains(name) {
        return;
    }
    for param in params {
        if matches!(param.kind, ParamKind::Keyword { .. }) && *param.name == *"help" {
            let message = format!(
                "'{name}' has a keyword parameter named help, which the command line can give only as --help=<value>: --help shows the help"
            );
            let code = AdvisoryCode::CliParamShadowed;
            out.push(Advisory::new(code, param.span.clone(), message));
        }
    }
}

fn mixed_exports(loaded: &LoadedModule) -> Option<Advisory> {
    let lines: Vec<&str> = loaded.source.split('\n').collect();
    // What precedes a declaration on its line, which the grammar leaves to
    // be `export`, `internal` or nothing.
    let marker = |span: &Span| -> String {
        let Some(at) = span.start() else {
            return String::new();
        };
        let line = lines.get(at.line.wrapping_sub(1) as usize);
        let before = line.map_or("", |l| *l).chars();
        let before: String = before.take(at.column.saturating_sub(1) as usize).collect();
        before.trim().to_string()
    };
    let mut explicit = false;
    let mut omitted = None;
    for decl in &loaded.module.decls {
        let name = match &decl.kind {
            DeclKind::Function(f) => &f.name,
            DeclKind::Value(v) => &v.name,
            DeclKind::TypeAlias(name, ..) => name,
            _ => continue,
        };
        if loaded.module.internal.contains(name) {
            continue;
        }
        match &*marker(&decl.span) {
            "export" => explicit = true,
            "" if omitted.is_none() => omitted = Some((decl, name)),
            _ => {}
        }
    }
    let (decl, name) = omitted.filter(|_| explicit)?;
    let message = format!(
        "'{name}' leaves out export while other declarations of this module write it, so it may be read as not public; it is public either way"
    );
    let code = AdvisoryCode::ExportInconsistent;
    Some(Advisory::new(code, decl.span.clone(), message))
}

/// The modules of a program that are in its dependency cache, and import
/// nothing outside it: a dependency never imports the project.
pub(crate) fn dependency_modules(program: &Program) -> BTreeSet<Name> {
    let in_cache = |path: &&Name| lask_check::paths::is_in(path, &program.cache_dir);
    let mut modules: BTreeSet<Name> = program.modules.keys().filter(in_cache).cloned().collect();
    loop {
        let closed = |path: &Name| match program.modules.get(path) {
            Some(module) => module.imports.values().all(|p| modules.contains(p)),
            None => false,
        };
        let kept: BTreeSet<Name> = modules.iter().filter(|p| closed(p)).cloned().collect();
        if kept.len() == modules.len() {
            return modules;
        }
        modules = kept;
    }
}
