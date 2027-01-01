//! The checks of the core form.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use lask_check::core::{Core, CoreKind, Lambda, VarRef};
use lask_check::elaborate::{CoreDecl, CoreProgram, StaticParams, elaborate};
use lask_check::lint::lint_program;
use lask_check::loader::{Files, load};
use lask_check::resolve::resolve_program;
use lask_syntax::span::Span;
use lask_syntax::types::Type;
use lask_testing::files::{lask_files, root};

/// A program on disk, unless something rejects it.
fn compiled(path: &str) -> Option<CoreProgram> {
    let program = load(&Files, path).ok()?;
    let (errors, scopes) = resolve_program(&program);
    if !errors.is_empty() {
        return None;
    }
    elaborate(&program, &scopes).ok()
}

#[test]
fn finds_nothing_in_any_example_program_the_elaborator_accepts() {
    let files = lask_files("example");
    let entries = files.iter().filter(|f| f.ends_with("main.lask"));
    let entries: Vec<String> = entries
        .map(|f| root().join(f).to_str().unwrap().into())
        .collect();
    assert!(entries.len() > 10);
    // A program that needs a fetched dependency is not accepted here; it
    // is not counted.
    let programs = entries.iter().filter_map(|f| Some((f, compiled(f)?)));
    let mut accepted = 0;
    for (file, program) in programs {
        assert_eq!(lint_program(&program), Vec::<String>::new(), "{file}");
        accepted += 1;
    }
    assert!(accepted >= 15, "{accepted}");
}

fn core(kind: CoreKind) -> Core {
    Core::new(Span::NONE, kind)
}

fn var(v: VarRef) -> Core {
    core(CoreKind::Var(v))
}

fn decl(name: &str, params: Option<StaticParams>, body: Core) -> CoreDecl {
    CoreDecl {
        module: "m".into(),
        name: name.into(),
        type_vars: vec![],
        ty: Type::Any,
        core: body,
        params,
        bounds: BTreeMap::new(),
    }
}

#[test]
fn reports_an_unbound_local_a_missing_declaration_a_missing_built_in_and_arity_errors() {
    let top = |name: &str| var(VarRef::Top(("m".into(), name.into())));
    let given = vec![("k".into(), core(CoreKind::Null))];
    let y = var(VarRef::Local("y".into()));
    let lambda = Lambda {
        name: "f".into(),
        module: "m".into(),
        positional: vec!["x".into()],
        variadic: None,
        keywords: vec![],
        body: core(CoreKind::Call(top("f"), vec![y], given)),
        ty: Type::Any,
        checks: vec![],
        called: None,
    };
    let trim = var(VarRef::Builtin("trim".into()));
    let decls = [
        decl("f", None, core(CoreKind::Lambda(Arc::new(lambda)))),
        decl("g", None, core(CoreKind::Call(trim, vec![], vec![]))),
        decl("h", None, top("nope")),
        decl("i", None, var(VarRef::Builtin("nope".into()))),
    ];
    let keyed = decls.map(|d| ((d.module.clone(), d.name.clone()), Arc::new(d)));
    let program = CoreProgram {
        entry: "m".into(),
        base: ".".into(),
        decls: Arc::new(keyed.into()),
        roots: vec![],
        internal: BTreeSet::new(),
        commands: Arc::default(),
        dispatched: Arc::default(),
        command_uses: vec![],
        schema_uses: vec![],
        hover: vec![],
        advisories: vec![],
        instances: BTreeMap::new(),
    };
    let expected = [
        "f: the local y is not bound",
        "g: calls the built-in trim with 0 arguments, but it takes 1",
        "h: the declaration nope of m does not exist",
        "i: the built-in nope does not exist",
    ];
    assert_eq!(lint_program(&program), expected);
}
