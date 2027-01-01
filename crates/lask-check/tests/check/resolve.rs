//! Names and scopes (spec 5, 7.1 to 7.3).

use lask_check::loader::{InMemory, load};
use lask_check::resolve::resolve_program;
use lask_syntax::ast::BUILTIN_TYPE_NAMES;
use lask_syntax::code::ErrorCode;

type Files<'a> = &'a [(&'a str, &'a str)];

fn codes(files: Files) -> Vec<ErrorCode> {
    let sources = InMemory::new(files.iter().copied());
    let found = match load(&sources, "main.lask") {
        Err(ds) => ds,
        Ok(program) => resolve_program(&program).0,
    };
    found.into_iter().map(|d| d.code).collect()
}

#[track_caller]
fn ok(files: Files) {
    assert_eq!(codes(files), []);
}

#[track_caller]
fn fails_with(files: Files, code: ErrorCode) {
    let codes = codes(files);
    assert!(codes.contains(&code), "{codes:?}");
}

// module loading

#[test]
fn loads_a_two_module_program() {
    ok(&[
        (
            "main.lask",
            "import { add } from \"./lib.lask\"\nsum2(a: Number, b: Number) = add(a, b)",
        ),
        ("lib.lask", "add(x: Number, y: Number): Number = x + y"),
    ]);
}

#[test]
fn detects_circular_imports() {
    fails_with(
        &[
            ("main.lask", "import { a } from \"./a.lask\"\nx = a"),
            ("a.lask", "import { b } from \"./b.lask\"\na = b"),
            ("b.lask", "import { a } from \"./a.lask\"\nb = a"),
        ],
        ErrorCode::ModuleCycle,
    );
}

#[test]
fn reports_unknown_import_symbols() {
    fails_with(
        &[
            (
                "main.lask",
                "import { missing } from \"./lib.lask\"\nx = missing",
            ),
            ("lib.lask", "a = 1"),
        ],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn reports_unreadable_modules() {
    fails_with(
        &[("main.lask", "import { a } from \"./nope.lask\"\nx = a")],
        ErrorCode::NameUndefined,
    );
}

// top-level collisions

#[test]
fn rejects_duplicate_top_level_declarations() {
    fails_with(&[("main.lask", "a = 1\na = 2")], ErrorCode::NameDuplicate);
}

#[test]
fn allows_shadowing_core_functions() {
    ok(&[("main.lask", "map(xs: Array<Any>) = xs")]);
    ok(&[(
        "main.lask",
        r"run(target: String) = target
fail(): Number = 1
spawn = 1",
    )]);
}

#[test]
fn rejects_binding_stdin() {
    fails_with(&[("main.lask", "stdin = \"x\"")], ErrorCode::NameDuplicate);
}

#[test]
fn allows_shadowing_plain_builtins() {
    ok(&[("main.lask", "concat(a: String, b: String) = a")]);
}

#[test]
fn rejects_import_names_colliding_with_top_level_declarations() {
    fails_with(
        &[
            ("main.lask", "import { a } from \"./lib.lask\"\na = 1"),
            ("lib.lask", "a = 2"),
        ],
        ErrorCode::NameDuplicate,
    );
}

#[test]
fn rejects_redefining_builtin_type_aliases() {
    fails_with(
        &[("main.lask", "type Error = Record<code: Number>")],
        ErrorCode::NameDuplicate,
    );
}

#[test]
fn rejects_a_type_alias_named_like_a_type_of_the_grammar() {
    for name in BUILTIN_TYPE_NAMES {
        let source = format!("type {name} = String");
        fails_with(&[("main.lask", &source)], ErrorCode::NameDuplicate);
    }
}

// namespace imports

#[test]
fn resolves_namespace_member_references() {
    ok(&[
        ("main.lask", "import * as m from \"./lib.lask\"\nx = m.f(1)"),
        ("lib.lask", "f(a: Number) = a"),
    ]);
}

#[test]
fn reports_missing_namespace_members() {
    fails_with(
        &[
            ("main.lask", "import * as m from \"./lib.lask\"\nx = m.g(1)"),
            ("lib.lask", "f(a: Number) = a"),
        ],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn local_bindings_shadow_namespaces_in_accessor_position() {
    ok(&[
        (
            "main.lask",
            "import * as m from \"./lib.lask\"\nf(m: Record<g: Number>) = m.g",
        ),
        ("lib.lask", "h(a: Number) = a"),
    ]);
}

// references and scopes

#[test]
fn reports_undefined_names() {
    fails_with(&[("main.lask", "x = nope")], ErrorCode::NameUndefined);
}

#[test]
fn resolves_builtins_and_stdin() {
    ok(&[("main.lask", "x = trim(stdin)")]);
}

#[test]
fn does_not_treat_choose_as_referenceable() {
    fails_with(&[("main.lask", "x = choose")], ErrorCode::NameUndefined);
}

#[test]
fn allows_parameters_to_shadow_top_level_names() {
    ok(&[("main.lask", "a = 1\nf(a: Number) = a")]);
}

#[test]
fn rejects_duplicate_parameters() {
    fails_with(&[("main.lask", "f(a, a) = a")], ErrorCode::NameDuplicate);
}

#[test]
fn allows_core_names_as_parameters() {
    ok(&[("main.lask", "f(fail: Number) = fail")]);
}

#[test]
fn keyword_defaults_see_preceding_parameters() {
    ok(&[("main.lask", "f(a: Number, --b: Number = a) = b")]);
}

#[test]
fn reports_use_before_binding_in_do_blocks() {
    fails_with(
        &[(
            "main.lask",
            r"f() = do {
  x = y
  y = 1
  x
}",
        )],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn rejects_rebinding_in_the_same_do_block() {
    fails_with(
        &[(
            "main.lask",
            r"f() = do {
  x = 1
  x = 2
  x
}",
        )],
        ErrorCode::NameDuplicate,
    );
}

#[test]
fn allows_inner_blocks_to_shadow_outer_bindings() {
    ok(&[(
        "main.lask",
        r"f(c: Bool) = do {
  x = 1
  if (c) { x = 2; x } else { x }
}",
    )]);
}

#[test]
fn scopes_for_variables_to_the_body() {
    fails_with(
        &[(
            "main.lask",
            r"f(xs: Array<Number>) = do {
  for (x : xs) { x }
  x
}",
        )],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn scopes_catch_variables_to_the_handler() {
    ok(&[("main.lask", "f() = try { 1 } catch (e) { e.code }")]);
}

// types

#[test]
fn reports_undefined_type_names() {
    fails_with(&[("main.lask", "x: Missing = 1")], ErrorCode::NameUndefined);
}

#[test]
fn resolves_builtin_type_aliases() {
    ok(&[("main.lask", "f(e: Error): Number = e.code")]);
}

#[test]
fn resolves_imported_type_aliases() {
    ok(&[
        (
            "main.lask",
            "import { Strings } from \"./lib.lask\"\nxs: Strings = [\"a\"]",
        ),
        ("lib.lask", "type Strings = Array<String>"),
    ]);
}

#[test]
fn rejects_recursive_type_aliases() {
    fails_with(
        &[("main.lask", "type T = Array<T>")],
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn rejects_mutually_recursive_type_aliases() {
    fails_with(
        &[("main.lask", "type A = Array<B>\ntype B = Map<String, A>")],
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn resolves_namespace_qualified_type_references() {
    ok(&[
        (
            "main.lask",
            "import * as m from \"./lib.lask\"\nxs: m.Strings = [\"a\"]",
        ),
        ("lib.lask", "type Strings = Array<String>"),
    ]);
}

#[test]
fn reports_missing_namespace_type_aliases() {
    fails_with(
        &[
            (
                "main.lask",
                "import * as m from \"./lib.lask\"\nxs: m.Missing = [\"a\"]",
            ),
            ("lib.lask", "type Strings = Array<String>"),
        ],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn reports_a_qualified_type_reference_through_an_unbound_namespace() {
    fails_with(
        &[("main.lask", "xs: nope.Strings = [\"a\"]")],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn rejects_a_qualified_reference_to_an_internal_type_alias() {
    fails_with(
        &[
            (
                "main.lask",
                "import * as m from \"./lib.lask\"\nxs: m.Strings = [\"a\"]",
            ),
            ("lib.lask", "internal type Strings = Array<String>"),
        ],
        ErrorCode::NameUndefined,
    );
}
