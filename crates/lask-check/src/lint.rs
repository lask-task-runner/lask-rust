//! Checks of the core form that whatever elaboration makes must pass. The
//! tests run them over every program they elaborate.
//!
//! - Every local is bound, by a parameter or an earlier binding of its
//!   block, and a keyword default refers only to the parameters before it.
//! - Every reference names a declaration of the program or a built-in.
//! - A call gives a declaration as many positional arguments as it
//!   declares, and only keywords it declares, each once; and a built-in as
//!   many arguments as its scheme takes.
//! - A record or map literal gives each key once.
//!
//! The types are not checked, as a core form does not carry them.

use std::collections::BTreeSet;

use lask_syntax::token::Name;

use crate::builtins::{self, STDIN};
use crate::core::{Core, CoreKind, CoreStmt, VarRef};
use crate::elaborate::{CoreDecl, CoreProgram};
use crate::shell::{Escape, RAW};

/// Built-ins the elaborator refers to that no program can write.
const INTERNAL: [&str; 6] = [
    STDIN,
    "%commandFail",
    "%ensure",
    "%sort_with",
    "%sort_by_with",
    RAW,
];

/// Every problem in the program, each prefixed with its declaration.
pub fn lint_program(program: &CoreProgram) -> Vec<String> {
    let decls = program.decls.values();
    decls.flat_map(|d| lint_decl(program, d)).collect()
}

fn lint_decl(program: &CoreProgram, decl: &CoreDecl) -> Vec<String> {
    let mut lint = Lint {
        program,
        scope: Vec::new(),
        found: Vec::new(),
    };
    lint.expr(&decl.core);
    let mut seen = BTreeSet::new();
    lint.found.retain(|p| seen.insert(p.clone()));
    let found = lint.found.into_iter();
    found.map(|p| format!("{}: {p}", decl.name)).collect()
}

struct Lint<'a> {
    program: &'a CoreProgram,
    /// The locals bound here, innermost last.
    scope: Vec<Name>,
    found: Vec<String>,
}

impl Lint<'_> {
    /// Check with the scope it leaves put back.
    fn scoped(&mut self, check: impl FnOnce(&mut Self)) {
        let bound = self.scope.len();
        check(self);
        self.scope.truncate(bound);
    }

    fn report(&mut self, problem: String) {
        self.found.push(problem);
    }

    fn expr(&mut self, c: &Core) {
        match &*c.kind {
            CoreKind::Var(v) => self.reference(v),
            CoreKind::Lambda(l) => self.scoped(|s| {
                s.scope
                    .extend(l.positional.iter().chain(&l.variadic).cloned());
                for (name, default) in &l.keywords {
                    if let Some(default) = default {
                        s.expr(default);
                    }
                    s.scope.push(name.clone());
                }
                s.expr(&l.body);
            }),
            CoreKind::Do(stmts) => self.scoped(|s| {
                for stmt in stmts {
                    s.expr(stmt.expr());
                    if let CoreStmt::Bind(name, _) = stmt {
                        s.scope.push(name.clone());
                    }
                }
            }),
            kind => {
                match kind {
                    CoreKind::Map(kvs) | CoreKind::Record(kvs) => self.keys(kvs),
                    CoreKind::Call(f, args, keywords) => self.call(f, args.len(), keywords),
                    _ => {}
                }
                for child in c.children() {
                    self.expr(child);
                }
            }
        }
    }

    fn reference(&mut self, v: &VarRef) {
        match v {
            VarRef::Local(n) if !self.scope.contains(n) => {
                self.report(format!("the local {n} is not bound"));
            }
            VarRef::Top(key) if !self.program.decls.contains_key(key) => {
                let (module, name) = key;
                self.report(format!("the declaration {name} of {module} does not exist"));
            }
            VarRef::Builtin(n) if !is_builtin(n) => {
                self.report(format!("the built-in {n} does not exist"));
            }
            _ => {}
        }
    }

    fn keys(&mut self, fields: &[(Name, Core)]) {
        for key in repeated(fields) {
            self.report(format!("the literal gives the key {key} twice"));
        }
    }

    fn call(&mut self, callee: &Core, given: usize, keywords: &[(Name, Core)]) {
        match &*callee.kind {
            CoreKind::Var(VarRef::Top(key)) => {
                let decl = self.program.decls.get(key);
                let Some(params) = decl.and_then(|d| d.params.as_ref()) else {
                    return;
                };
                let (name, takes) = (&key.1, params.positional.len());
                if given < takes || given > takes && params.variadic.is_none() {
                    self.report(format!(
                        "calls {name} with {given} positional arguments, but it declares {takes}"
                    ));
                }
                for (k, _) in keywords {
                    if !params.keywords.iter().any(|(declared, _)| declared == k) {
                        self.report(format!(
                            "calls {name} with --{k}, which it does not declare"
                        ));
                    }
                }
                for k in repeated(keywords) {
                    self.report(format!("calls {name} with --{k} more than once"));
                }
            }
            CoreKind::Var(VarRef::Builtin(name)) => {
                let takes = builtins::scheme(name).map(|s| s.params.len());
                if let Some(takes) = takes.filter(|&n| n != given) {
                    self.report(format!(
                        "calls the built-in {name} with {given} arguments, but it takes {takes}"
                    ));
                }
            }
            _ => {}
        }
    }
}

fn is_builtin(name: &str) -> bool {
    builtins::scheme(name).is_some()
        || INTERNAL.contains(&name)
        || Escape::of_builtin(name).is_some()
}

/// The names given more than once.
fn repeated(given: &[(Name, Core)]) -> BTreeSet<&Name> {
    let mut seen = BTreeSet::new();
    let names = given.iter().map(|(n, _)| n);
    names.filter(|n| !seen.insert(*n)).collect()
}
