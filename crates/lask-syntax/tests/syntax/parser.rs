//! What the parser makes of each form (spec chapters 4 to 6).

use crate::build::*;
use lask_syntax::ast::*;
use lask_syntax::parser::parse_module;
use lask_syntax::token::{CmdStream, Op};
use lask_syntax::types::Refinement;
use lask_testing::assert_contains;

/// A proved refinement of `Number`.
fn pos(predicate: Expr) -> SType {
    ty(refined(
        Refinement::Proved,
        ty(STypeKind::Number),
        predicate,
    ))
}

/// An assumed refinement of `Number`.
fn ass(predicate: Expr) -> SType {
    ty(refined(
        Refinement::Assumed,
        ty(STypeKind::Number),
        predicate,
    ))
}

/// `it > 0`
fn gt0() -> Expr {
    ex(binary(Op::Gt, var("it"), num(0)))
}

/// The notes of the errors of a module.
fn notes(src: &str) -> Vec<String> {
    match parse_module("test.lask", src) {
        Ok(_) => vec![],
        Err(ds) => ds.into_iter().flat_map(|d| d.notes).collect(),
    }
}

// trailing commas (spec 6.5)

#[test]
fn parses_a_list_that_ends_with_a_comma_as_one_that_does_not() {
    let same = |a, b| assert_eq!(module(a), module(b));
    same("x = [1, 2,]", "x = [1, 2]");
    same("x = { a: 1, \"b\": 2, }", "x = { a: 1, \"b\": 2 }");
    same(
        "f(a: Number, --b: Number = 1,) = g(a, b = b,)",
        "f(a: Number, --b: Number = 1) = g(a, b = b)",
    );
    same(
        "type R = Record<a: Number, b: String,>",
        "type R = Record<a: Number, b: String>",
    );
    same(
        "first<T,>(xs: Array<T,>): T = xs[0]",
        "first<T>(xs: Array<T>): T = xs[0]",
    );
    same(
        "m: Map<String, Number,> = {}",
        "m: Map<String, Number> = {}",
    );
    same("import { a, b, } from \"m\"", "import { a, b } from \"m\"");
    same(
        "command { \"ls\", } on #local",
        "command { \"ls\" } on #local",
    );
    same(
        "e = #alpine:3.22.2{ network: \"none\", }",
        "e = #alpine:3.22.2{ network: \"none\" }",
    );
    same(
        "f() within { outbound: false, } = 1",
        "f() within { outbound: false } = 1",
    );
}

#[test]
fn takes_no_lone_comma() {
    assert!(module("x = [,]").is_err());
    assert!(module("f(,) = 1").is_err());
}

// declarations

#[test]
fn parses_a_value_declaration() {
    assert_eq!(
        module("a = 1"),
        Ok(vec![value("a", false, None, None, num(1))])
    );
}

#[test]
fn parses_a_typed_value_declaration() {
    assert_eq!(
        module("a: Number = 1"),
        Ok(vec![value(
            "a",
            false,
            Some(ty(STypeKind::Number)),
            None,
            num(1)
        )])
    );
}

#[test]
fn parses_a_function_declaration() {
    assert_eq!(
        module("add(x: Number, y: Number): Number = x + y"),
        Ok(vec![function(
            "add",
            vec![],
            vec![
                positional("x", false, Some(ty(STypeKind::Number))),
                positional("y", false, Some(ty(STypeKind::Number)))
            ],
            Some(ty(STypeKind::Number)),
            None,
            ex(binary(Op::Add, var("x"), var("y")))
        )])
    );
}

#[test]
fn parses_variadic_and_keyword_parameters() {
    assert_eq!(
        module("f(a, ...xs: Array<Number>, --n: Number = 3) = a"),
        Ok(vec![function(
            "f",
            vec![],
            vec![
                positional("a", false, None),
                variadic("xs", Some(ty(array(ty(STypeKind::Number))))),
                keyword("n", false, Some(ty(STypeKind::Number)), Some(num(3)))
            ],
            None,
            None,
            var("a")
        )])
    );
}

#[test]
fn parses_a_required_keyword_parameter_which_has_no_default() {
    assert_eq!(
        module("f(--target: String, --n = 3) = target"),
        Ok(vec![function(
            "f",
            vec![],
            vec![
                keyword("target", false, Some(ty(STypeKind::String)), None),
                keyword("n", false, None, Some(num(3)))
            ],
            None,
            None,
            var("target")
        )])
    );
}

#[test]
fn rejects_keyword_parameters_before_positional_ones() {
    assert!(module("f(--n = 1, a) = a").is_err());
}

#[test]
fn rejects_variadic_parameters_with_non_array_annotation() {
    assert!(module("f(...xs: Number) = xs").is_err());
}

#[test]
fn parses_the_secret_marker_on_a_value_declaration() {
    assert_eq!(
        module("a!!: String = \"s\""),
        Ok(vec![value(
            "a",
            true,
            Some(ty(STypeKind::String)),
            None,
            string("s")
        )])
    );
}

#[test]
fn parses_on_positional_and_keyword_parameters() {
    assert_eq!(
        module("f(a!!: String, --n!!: String = \"d\") = a"),
        Ok(vec![function(
            "f",
            vec![],
            vec![
                positional("a", true, Some(ty(STypeKind::String))),
                keyword("n", true, Some(ty(STypeKind::String)), Some(string("d")))
            ],
            None,
            None,
            var("a")
        )])
    );
}

#[test]
fn rejects_on_a_variadic_parameter() {
    assert!(module("f(...xs!!: Array<String>) = xs").is_err());
}

#[test]
fn parses_a_type_alias() {
    assert_eq!(
        module("type Strings = Array<String>"),
        Ok(vec![alias(
            "Strings",
            vec![],
            ty(array(ty(STypeKind::String)))
        )])
    );
}

#[test]
fn parses_named_imports_with_rename() {
    assert_eq!(
        module("import { add, mul as times } from \"lib/math.lask\""),
        Ok(vec![DeclKind::ImportNamed(
            vec![import_spec("add", None), import_spec("mul", Some("times"))],
            "lib/math.lask".into()
        )])
    );
}

#[test]
fn parses_namespace_imports() {
    assert_eq!(
        module("import * as m from \"lib.lask\""),
        Ok(vec![DeclKind::ImportNamespace(
            "m".into(),
            "lib.lask".into()
        )])
    );
}

#[test]
fn rejects_renamed_imports_that_change_identifier_kind() {
    assert!(module("import { add as Strings } from \"lib.lask\"").is_err());
}

#[test]
fn parses_the_visibility_markers() {
    assert_eq!(
        module("export a = 1"),
        Ok(vec![value("a", false, None, None, num(1))])
    );
    assert_eq!(
        module("internal a = 1"),
        Ok(vec![value("a", false, None, None, num(1))])
    );
    assert_eq!(
        module("internal type Strings = Array<String>"),
        Ok(vec![alias(
            "Strings",
            vec![],
            ty(array(ty(STypeKind::String)))
        )])
    );
}

#[test]
fn records_which_names_are_marked_internal() {
    let names = internal_names("internal a = 1\nb = 2\ninternal c() = 3");
    assert_eq!(names, ["a", "c"]);
    assert!(internal_names("export a = 1").is_empty());
}

#[test]
fn parses_a_command_declaration_with_its_words_in_braces() {
    assert_eq!(
        module("command { \"go\", \"gofmt\" } on e"),
        Ok(vec![command_decl(&["go", "gofmt"], var("e"), None)])
    );
}

#[test]
fn parses_the_schema_of_a_command_declaration() {
    assert_eq!(
        module("command { \"go\" } on e schema s"),
        Ok(vec![command_decl(&["go"], var("e"), Some(var("s")))])
    );
    assert_eq!(
        module("export command { \"go\" } on e schema s"),
        Ok(vec![command_decl(&["go"], var("e"), Some(var("s")))])
    );
}

#[test]
fn parses_a_namespace_re_export() {
    assert_eq!(
        module("export * as py from \"./py.lask\""),
        Ok(vec![DeclKind::ExportNamespace(
            "py".into(),
            "./py.lask".into()
        )])
    );
}

#[test]
fn parses_an_import_of_command_words() {
    assert_eq!(
        module("import command { \"node\", \"python\" } from \"tools\""),
        Ok(vec![DeclKind::ImportCommands(
            words(&["node", "python"]),
            "tools".into()
        )])
    );
}

#[test]
fn parses_the_export_forms_of_a_command_declaration() {
    assert_eq!(
        module("export command { \"go\" } on e"),
        Ok(vec![command_decl(&["go"], var("e"), None)])
    );
    assert_eq!(
        module("export command { \"go\" } from \"./lib.lask\""),
        Ok(vec![DeclKind::ExportCommandsFrom(
            words(&["go"]),
            "./lib.lask".into()
        )])
    );
}

#[test]
fn keeps_internal_command_words_apart_from_internal_names() {
    let src = "internal command { \"helper\" } on e\ninternal x = 1";
    let m = parse_module("t.lask", src).unwrap();
    assert!(m.internal_commands.iter().map(|w| &**w).eq(["helper"]));
    assert!(m.internal.iter().map(|n| &**n).eq(["x"]));
}

#[test]
fn requires_the_braces_around_command_words() {
    assert!(module("command \"go\" on e").is_err());
    assert!(module("import command \"go\" from \"tools\"").is_err());
}

#[test]
fn parses_a_re_export_declaration() {
    assert_eq!(
        module("export { a, b as c } from \"./lib.lask\""),
        Ok(vec![DeclKind::ExportFrom(
            vec![import_spec("a", None), import_spec("b", Some("c"))],
            "./lib.lask".into()
        )])
    );
}

#[test]
fn rejects_the_markers_as_ordinary_names() {
    assert!(module("export = 1").is_err());
    assert!(module("internal(x) = x").is_err());
    assert!(module("internal: Number = 1").is_err());
    assert!(module("y = export").is_err());
}

#[test]
fn parses_multiple_declarations_separated_by_newlines_and_semicolons() {
    assert_eq!(
        module("a = 1; b = 2\nc = 3"),
        Ok(vec![
            value("a", false, None, None, num(1)),
            value("b", false, None, None, num(2)),
            value("c", false, None, None, num(3))
        ])
    );
}

// types

#[test]
fn parses_nested_generics_with_splitting() {
    assert_eq!(
        module("xs: Array<Array<Number>> = []"),
        Ok(vec![value(
            "xs",
            false,
            Some(ty(array(ty(array(ty(STypeKind::Number)))))),
            None,
            ex(ExprKind::Array(vec![]))
        )])
    );
}

#[test]
fn parses_record_types_with_identifier_and_string_field_names() {
    assert_eq!(
        module("u: Record<name: String, \"X-Api-Key\": String> = u2"),
        Ok(vec![value(
            "u",
            false,
            Some(ty(STypeKind::Record(vec![
                field("name", false, ty(STypeKind::String)),
                field("X-Api-Key", false, ty(STypeKind::String))
            ]))),
            None,
            var("u2")
        )])
    );
}

#[test]
fn parses_the_optional_marker_on_a_field_name() {
    assert_eq!(
        module("u: Record<a?: String, \"X-Key\"?: Number, c: Bool> = u2"),
        Ok(vec![value(
            "u",
            false,
            Some(ty(STypeKind::Record(vec![
                field("a", true, ty(STypeKind::String)),
                field("X-Key", true, ty(STypeKind::Number)),
                field("c", false, ty(STypeKind::Bool))
            ]))),
            None,
            var("u2")
        )])
    );
}

#[test]
fn parses_function_types() {
    assert_eq!(
        module("f: Function<Number, Number, Number> = add"),
        Ok(vec![value(
            "f",
            false,
            Some(ty(function_type(
                vec![ty(STypeKind::Number), ty(STypeKind::Number)],
                ty(STypeKind::Number)
            ))),
            None,
            var("add")
        )])
    );
}

#[test]
fn parses_function_r_as_a_nullary_function_type() {
    assert_eq!(
        module("f: Function<Number> = g"),
        Ok(vec![value(
            "f",
            false,
            Some(ty(function_type(vec![], ty(STypeKind::Number)))),
            None,
            var("g")
        )])
    );
}

#[test]
fn parses_type_parameters_on_a_function_declaration() {
    assert_eq!(
        module("first<T>(xs: Array<T>): T = xs[0]"),
        Ok(vec![function(
            "first",
            vec![type_param("T", None)],
            vec![positional(
                "xs",
                false,
                Some(ty(array(ty(named(None, "T")))))
            )],
            Some(ty(named(None, "T"))),
            None,
            ex(ExprKind::Index(var("xs"), num(0)))
        )])
    );
}

#[test]
fn parses_several_type_parameters() {
    assert_eq!(
        module("pair<A, B>(a: A, b: B): A = a"),
        Ok(vec![function(
            "pair",
            vec![type_param("A", None), type_param("B", None)],
            vec![
                positional("a", false, Some(ty(named(None, "A")))),
                positional("b", false, Some(ty(named(None, "B"))))
            ],
            Some(ty(named(None, "A"))),
            None,
            var("a")
        )])
    );
}

#[test]
fn parses_an_access_constraint_on_a_function_after_its_return_type() {
    assert_eq!(
        module("f(): String within { outbound: false } = \"x\""),
        Ok(vec![function(
            "f",
            vec![],
            vec![],
            Some(ty(STypeKind::String)),
            Some(access(vec![("outbound", ex(ExprKind::Bool(false)))])),
            ex(ExprKind::Text(vec![text("x")]))
        )])
    );
}

#[test]
fn parses_a_module_constraint_and_keeps_within_usable_as_a_name() {
    assert_eq!(
        module(
            r"within { volumes: false }
within = 1
within(x) = x"
        ),
        Ok(vec![
            DeclKind::Within(access(vec![("volumes", ex(ExprKind::Bool(false)))])),
            value("within", false, None, None, num(1)),
            function(
                "within",
                vec![],
                vec![positional("x", false, None)],
                None,
                None,
                var("x")
            )
        ])
    );
}

#[test]
fn parses_an_access_declaration_and_a_constraint_written_by_its_name() {
    assert_eq!(
        module(
            r"access Offline = { runs: false }
within Offline
f() within m.Offline = 1
access = 1
access(x) = x"
        ),
        Ok(vec![
            DeclKind::Access(
                "Offline".into(),
                access(vec![("runs", ex(ExprKind::Bool(false)))])
            ),
            DeclKind::Within(access_ref(None, "Offline")),
            function(
                "f",
                vec![],
                vec![],
                None,
                Some(access_ref(Some("m"), "Offline")),
                num(1)
            ),
            value("access", false, None, None, num(1)),
            function(
                "access",
                vec![],
                vec![positional("x", false, None)],
                None,
                None,
                var("x")
            )
        ])
    );
}

#[test]
fn parses_a_conjunction_of_access_constraints_continued_after_a_line_final() {
    assert_eq!(
        module(
            r#"access Sealed = Offline & m.Contained
f() within Sealed &
  { files: "ro" } = 1"#
        ),
        Ok(vec![
            DeclKind::Access(
                "Sealed".into(),
                Access::All(vec![
                    access_ref(None, "Offline"),
                    access_ref(Some("m"), "Contained")
                ])
            ),
            function(
                "f",
                vec![],
                vec![],
                None,
                Some(Access::All(vec![
                    access_ref(None, "Sealed"),
                    access(vec![("files", ex(ExprKind::Text(vec![text("ro")])))])
                ])),
                num(1)
            )
        ])
    );
}

#[test]
fn parses_a_class_and_an_instance_whose_members_are_newline_terminated() {
    let pa = |n, t| positional(n, false, Some(t));
    let t = || ty(named(None, "T"));
    let src = "class ord<T: comparable> {\n  compare(a: T, b: T): Number\n  lt(a: T, b: T): Bool = true\n}\ninstance m.ord<Number> {\n  compare(a, b) = 0\n}";
    let params = || vec![pa("a", t()), pa("b", t())];
    let yes = ex(ExprKind::Bool(true));
    let class = class(
        "ord",
        type_param("T", Some(bound("comparable"))),
        vec![
            method("compare", params(), ty(STypeKind::Number), None, None),
            method("lt", params(), ty(STypeKind::Bool), Some(yes), None),
        ],
    );
    let bare = vec![positional("a", false, None), positional("b", false, None)];
    let compare = function("compare", vec![], bare, None, None, num(0));
    let instance = instance(
        vec![],
        Some("m"),
        "ord",
        ty(STypeKind::Number),
        vec![compare],
    );
    assert_eq!(module(src), Ok(vec![class, instance]));
}

#[test]
fn parses_a_method_written_as_a_value_as_the_signature_its_function_type() {
    let t = || ty(named(None, "T"));
    let f = || ty(function_type(vec![t()], t()));
    let first = method_param_name(1);
    let p1 = || vec![positional(&first, false, Some(t()))];
    let compose = || ex(binary(Op::CompR, var("f"), var("f")));
    let applied = ex(call(compose(), vec![arg(var(&first))]));
    let class = class(
        "c",
        type_param("T", None),
        vec![
            method("f", p1(), t(), None, Some((f(), None))),
            method("g", p1(), t(), Some(applied), Some((f(), Some(compose())))),
        ],
    );
    let src = "class c<T> {\n  f: Function<T, T>\n  g: Function<T, T> = f >> f\n}";
    assert_eq!(module(src), Ok(vec![class]));
}

#[test]
fn parses_an_access_constraint_on_a_value_declaration() {
    assert_eq!(
        module("f: Number within { outbound: false } = 1"),
        Ok(vec![value(
            "f",
            false,
            Some(ty(STypeKind::Number)),
            Some(access(vec![("outbound", ex(ExprKind::Bool(false)))])),
            num(1)
        )])
    );
}

#[test]
fn keeps_class_and_instance_usable_as_names_and_gives_an_instance_no_marker() {
    assert_eq!(
        module("class = 1\ninstance(x) = x"),
        Ok(vec![
            value("class", false, None, None, num(1)),
            function(
                "instance",
                vec![],
                vec![positional("x", false, None)],
                None,
                None,
                var("x")
            )
        ])
    );
    assert!(module("export instance ord<Number> {}").is_err());
    assert!(module("internal instance ord<Number> {}").is_err());
}

#[test]
fn parses_the_type_parameters_of_a_parametric_instance_and_keeps_instance() {
    assert_eq!(
        module("instance<T: orderable> orderable<Array<T>> {}"),
        Ok(vec![instance(
            vec![type_param("T", Some(bound("orderable")))],
            None,
            "orderable",
            ty(array(ty(applied(None, "T", vec![])))),
            vec![]
        )])
    );
    assert_eq!(
        module("instance<T>(x: T): T = x"),
        Ok(vec![function(
            "instance",
            vec![type_param("T", None)],
            vec![positional("x", false, Some(ty(applied(None, "T", vec![]))))],
            Some(ty(applied(None, "T", vec![]))),
            None,
            var("x")
        )])
    );
}

#[test]
fn parses_bounds_joined_with() {
    assert_eq!(
        module("f<T: orderable + m.ord>(x: T) = x"),
        Ok(vec![function(
            "f",
            vec![type_param(
                "T",
                Some(SBound::All(vec![
                    bound("orderable"),
                    qualified_bound("m", "ord")
                ]))
            )],
            vec![positional("x", false, Some(ty(applied(None, "T", vec![]))))],
            None,
            None,
            var("x")
        )])
    );
}

#[test]
fn parses_a_bound_that_names_a_class_through_a_namespace() {
    assert_eq!(
        module("f<T: m.ord>(x: T) = x"),
        Ok(vec![function(
            "f",
            vec![type_param("T", Some(qualified_bound("m", "ord")))],
            vec![positional("x", false, Some(ty(applied(None, "T", vec![]))))],
            None,
            None,
            var("x")
        )])
    );
}

#[test]
fn parses_type_parameters_on_a_type_alias_and_arguments_on_a_reference() {
    assert_eq!(
        module("type Pair<A, B> = Record<first: A, second: B>"),
        Ok(vec![alias(
            "Pair",
            vec![type_param("A", None), type_param("B", None)],
            ty(STypeKind::Record(vec![
                field("first", false, ty(named(None, "A"))),
                field("second", false, ty(named(None, "B")))
            ]))
        )])
    );
    assert_eq!(
        module("p: Pair<Number, String> = x"),
        Ok(vec![value(
            "p",
            false,
            Some(ty(applied(
                None,
                "Pair",
                vec![ty(STypeKind::Number), ty(STypeKind::String)]
            ))),
            None,
            var("x")
        )])
    );
}

#[test]
fn parses_bounds_on_type_parameters_named_and_a_type() {
    assert_eq!(
        module("largest<T: orderable>(xs: Array<T>): T = xs[0]"),
        Ok(vec![function(
            "largest",
            vec![type_param("T", Some(bound("orderable")))],
            vec![positional(
                "xs",
                false,
                Some(ty(array(ty(named(None, "T")))))
            )],
            Some(ty(named(None, "T"))),
            None,
            ex(ExprKind::Index(var("xs"), num(0)))
        )])
    );
    assert_eq!(
        module("type Box<K: Number | String, V> = Map<String, V>"),
        Ok(vec![alias(
            "Box",
            vec![
                type_param(
                    "K",
                    Some(SBound::Type(ty(STypeKind::Union(vec![
                        ty(STypeKind::Number),
                        ty(STypeKind::String)
                    ]))))
                ),
                type_param("V", None)
            ],
            ty(map(ty(STypeKind::String), ty(named(None, "V"))))
        )])
    );
}

#[test]
fn parses_a_union_type() {
    assert_eq!(
        module("f: String | Null = g"),
        Ok(vec![value(
            "f",
            false,
            Some(ty(STypeKind::Union(vec![
                ty(STypeKind::String),
                ty(STypeKind::Null)
            ]))),
            None,
            var("g")
        )])
    );
}

#[test]
fn parses_a_union_inside_a_type_argument() {
    assert_eq!(
        module("xs: Array<String | Null> = g"),
        Ok(vec![value(
            "xs",
            false,
            Some(ty(array(ty(STypeKind::Union(vec![
                ty(STypeKind::String),
                ty(STypeKind::Null)
            ]))))),
            None,
            var("g")
        )])
    );
}

#[test]
fn parses_a_union_as_the_last_argument_of_a_function_type() {
    assert_eq!(
        module("f: Function<String, String | Null> = g"),
        Ok(vec![value(
            "f",
            false,
            Some(ty(function_type(
                vec![ty(STypeKind::String)],
                ty(STypeKind::Union(vec![
                    ty(STypeKind::String),
                    ty(STypeKind::Null)
                ]))
            ))),
            None,
            var("g")
        )])
    );
}

#[test]
fn keeps_and_apart() {
    assert_eq!(
        module("b = x || y"),
        Ok(vec![value(
            "b",
            false,
            None,
            None,
            ex(binary(Op::Or, var("x"), var("y")))
        )])
    );
}

#[test]
fn parses_splitting_after_a_generic_type() {
    assert_eq!(
        module("m: Map<String, String>= x"),
        Ok(vec![value(
            "m",
            false,
            Some(ty(map(ty(STypeKind::String), ty(STypeKind::String)))),
            None,
            var("x")
        )])
    );
}

#[test]
fn rejects_a_map_with_one_type_argument_naming_the_key_type_it_wants() {
    assert_contains!(
        module("m: Map<Number> = x").unwrap_err(),
        "write Map<String, T>"
    );
}

#[test]
fn parses_a_bare_named_type() {
    assert_eq!(
        module("u: Config = 1"),
        Ok(vec![value(
            "u",
            false,
            Some(ty(named(None, "Config"))),
            None,
            num(1)
        )])
    );
}

#[test]
fn parses_a_namespace_qualified_named_type() {
    assert_eq!(
        module("u: tf.TfOutputs = 1"),
        Ok(vec![value(
            "u",
            false,
            Some(ty(named(Some("tf"), "TfOutputs"))),
            None,
            num(1)
        )])
    );
}

#[test]
fn parses_a_namespace_qualified_type_nested_inside_a_generic() {
    assert_eq!(
        module("xs: Array<tf.TfOutputs> = []"),
        Ok(vec![value(
            "xs",
            false,
            Some(ty(array(ty(named(Some("tf"), "TfOutputs"))))),
            None,
            ex(ExprKind::Array(vec![]))
        )])
    );
}

// refinements (spec 4.7)

#[test]
fn reads_where_as_a_proved_refinement_and_where_as_an_assumed_one_in_a() {
    assert_eq!(
        module("type Pos = Number where it > 0"),
        Ok(vec![alias("Pos", vec![], pos(gt0()))])
    );
    assert_eq!(
        module("type Pos = Number where!! it > 0"),
        Ok(vec![alias("Pos", vec![], ass(gt0()))])
    );
}

#[test]
fn reads_where_on_a_values_annotation() {
    assert_eq!(
        module("a: Number where!! it > 0 = 1"),
        Ok(vec![value("a", false, Some(ass(gt0())), None, num(1))])
    );
}

#[test]
fn reads_where_on_a_parameter_and_on_a_result() {
    assert_eq!(
        module("f(x: Number where!! it > 0): Number where it > 0 = x"),
        Ok(vec![function(
            "f",
            vec![],
            vec![positional("x", false, Some(ass(gt0())))],
            Some(pos(gt0())),
            None,
            var("x")
        )])
    );
}

#[test]
fn reads_where_on_a_keyword_parameter_before_its_default() {
    assert_eq!(
        module("f(--n: Number where!! it > 0 = 1) = n"),
        Ok(vec![function(
            "f",
            vec![],
            vec![keyword("n", false, Some(ass(gt0())), Some(num(1)))],
            None,
            None,
            var("n")
        )])
    );
}

#[test]
fn reads_where_on_a_bind_statement() {
    assert_eq!(
        expression("do { a: Number where!! it > 0 = 1; a }"),
        Ok(ExprKind::Do(block(vec![
            bind("a", false, Some(ass(gt0())), num(1)),
            StmtKind::Expr(var("a"))
        ])))
    );
    assert_eq!(
        expression("do { a: Number where it > 0 = 1; a }"),
        Ok(ExprKind::Do(block(vec![
            bind("a", false, Some(pos(gt0())), num(1)),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn reads_where_with_a_space_as_where_since_is_one_token_wherever_it_stands() {
    assert_eq!(
        module("type Pos = Number where !! it > 0"),
        Ok(vec![alias("Pos", vec![], ass(gt0()))])
    );
}

#[test]
fn reads_a_predicate_beginning_with_as_the_assumed_marker() {
    assert_eq!(
        module("type T = Bool where !!it"),
        Ok(vec![alias(
            "T",
            vec![],
            ty(refined(Refinement::Assumed, ty(STypeKind::Bool), var("it")))
        )])
    );
    assert_eq!(
        module("type T = Bool where !(!it)"),
        Ok(vec![alias(
            "T",
            vec![],
            ty(refined(
                Refinement::Proved,
                ty(STypeKind::Bool),
                ex(ExprKind::Not(ex(ExprKind::Not(var("it")))))
            ))
        )])
    );
}

#[test]
fn reads_where_across_a_line_break_before_or_after_it() {
    assert_eq!(
        module("type Pos = Number\n  where!! it > 0"),
        Ok(vec![alias("Pos", vec![], ass(gt0()))])
    );
    assert_eq!(
        module("type Pos = Number where!!\n  it > 0"),
        Ok(vec![alias("Pos", vec![], ass(gt0()))])
    );
}

#[test]
fn keeps_a_value_named_where_secret_or_not_on_the_line_after_a_type() {
    assert_eq!(
        module("a: Number = 1\nwhere = 2"),
        Ok(vec![
            value("a", false, Some(ty(STypeKind::Number)), None, num(1)),
            value("where", false, None, None, num(2))
        ])
    );
    assert_eq!(
        module("type N = Number\nwhere: Number = 2"),
        Ok(vec![
            alias("N", vec![], ty(STypeKind::Number)),
            value("where", false, Some(ty(STypeKind::Number)), None, num(2))
        ])
    );
    assert_eq!(
        module("type N = Number\nwhere!! = 2"),
        Ok(vec![
            alias("N", vec![], ty(STypeKind::Number)),
            value("where", true, None, None, num(2))
        ])
    );
}

// expressions

#[test]
fn parses_operator_precedence_over() {
    assert_eq!(
        expression("1 + 2 * 3"),
        Ok(binary(Op::Add, num(1), ex(binary(Op::Mul, num(2), num(3)))))
    );
}

#[test]
fn parses_comparison_below_arithmetic() {
    assert_eq!(
        expression("1 + 2 == 3"),
        Ok(binary(Op::Eq, ex(binary(Op::Add, num(1), num(2))), num(3)))
    );
}

#[test]
fn parses_above() {
    assert_eq!(
        expression("a || b && c"),
        Ok(binary(
            Op::Or,
            var("a"),
            ex(binary(Op::And, var("b"), var("c")))
        ))
    );
    assert_eq!(
        expression("a && b || c"),
        Ok(binary(
            Op::Or,
            ex(binary(Op::And, var("a"), var("b"))),
            var("c")
        ))
    );
}

#[test]
fn parses_unary_minus_tightest() {
    assert_eq!(
        expression("-a * b"),
        Ok(binary(Op::Mul, ex(ExprKind::Neg(var("a"))), var("b")))
    );
    assert_eq!(
        expression("a - -b"),
        Ok(binary(Op::Sub, var("a"), ex(ExprKind::Neg(var("b")))))
    );
}

#[test]
fn parses_pipes_at_the_lowest_precedence() {
    assert_eq!(
        expression("a && b |> f"),
        Ok(binary(
            Op::PipeR,
            ex(binary(Op::And, var("a"), var("b"))),
            var("f")
        ))
    );
}

#[test]
fn associates_and_to_the_left_and_to_the_right() {
    assert_eq!(
        expression("x |> f |> g"),
        Ok(binary(
            Op::PipeR,
            ex(binary(Op::PipeR, var("x"), var("f"))),
            var("g")
        ))
    );
    assert_eq!(
        expression("f <| g <| x"),
        Ok(binary(
            Op::PipeL,
            var("f"),
            ex(binary(Op::PipeL, var("g"), var("x")))
        ))
    );
    assert_eq!(
        expression("f >> g >> h"),
        Ok(binary(
            Op::CompR,
            ex(binary(Op::CompR, var("f"), var("g"))),
            var("h")
        ))
    );
    assert_eq!(
        expression("f << g << h"),
        Ok(binary(
            Op::CompL,
            var("f"),
            ex(binary(Op::CompL, var("g"), var("h")))
        ))
    );
}

#[test]
fn binds_composition_tighter_than_application() {
    assert_eq!(
        expression("xs |> f >> g"),
        Ok(binary(
            Op::PipeR,
            var("xs"),
            ex(binary(Op::CompR, var("f"), var("g")))
        ))
    );
    assert_eq!(
        expression("f << g <| x"),
        Ok(binary(
            Op::PipeL,
            ex(binary(Op::CompL, var("f"), var("g"))),
            var("x")
        ))
    );
    assert_eq!(
        expression("a || b >> f"),
        Ok(binary(
            Op::CompR,
            ex(binary(Op::Or, var("a"), var("b"))),
            var("f")
        ))
    );
}

#[test]
fn rejects_mixing_an_operator_with_its_twin_unparenthesized() {
    assert!(expression("x |> f <| y").is_err());
    assert!(expression("f <| x |> g").is_err());
    assert!(expression("f >> g << h").is_err());
    assert!(expression("(x |> f) <| y").is_ok());
    assert!(expression("x |> (f <| y)").is_ok());
    assert!(expression("f >> g |> h << k").is_ok());
}

#[test]
fn parses_the_conditional_operator_below_pipes() {
    assert_eq!(
        expression("a |> f ? b : c"),
        Ok(ExprKind::Cond(
            ex(binary(Op::PipeR, var("a"), var("f"))),
            var("b"),
            var("c")
        ))
    );
}

#[test]
fn parses_the_branches_of_the_conditional_as_whole_expressions() {
    assert_eq!(
        expression("c ? a || b : xs |> f"),
        Ok(ExprKind::Cond(
            var("c"),
            ex(binary(Op::Or, var("a"), var("b"))),
            ex(binary(Op::PipeR, var("xs"), var("f")))
        ))
    );
}

#[test]
fn associates_the_conditional_to_the_right() {
    assert_eq!(
        expression("a ? 1 : b ? 2 : 3"),
        Ok(ExprKind::Cond(
            var("a"),
            num(1),
            ex(ExprKind::Cond(var("b"), num(2), num(3)))
        ))
    );
}

#[test]
fn parses_a_conditional_in_the_then_branch_without_parentheses() {
    assert_eq!(
        expression("a ? b ? 1 : 2 : 3"),
        Ok(ExprKind::Cond(
            var("a"),
            ex(ExprKind::Cond(var("b"), num(1), num(2))),
            num(3)
        ))
    );
}

#[test]
fn requires_the_of_a_conditional() {
    assert!(module("x = c ? 1").is_err());
}

#[test]
fn parses_unary_not_tightest() {
    assert_eq!(
        expression("!a && b"),
        Ok(binary(Op::And, ex(ExprKind::Not(var("a"))), var("b")))
    );
}

#[test]
fn parses_calls_with_positional_and_keyword_arguments() {
    assert_eq!(
        expression("f(1, c = 3)"),
        Ok(call(var("f"), vec![arg(num(1)), keyword_arg("c", num(3))]))
    );
}

#[test]
fn parses_accessor_chains() {
    assert_eq!(
        expression("a.b[0].c"),
        Ok(dot(
            ex(ExprKind::Index(ex(dot(var("a"), "b")), num(0))),
            "c"
        ))
    );
}

#[test]
fn parses_lambdas() {
    assert_eq!(
        expression("\\(x: Number): Number -> x + 1"),
        Ok(lambda(
            vec![],
            vec![positional("x", false, Some(ty(STypeKind::Number)))],
            Some(ty(STypeKind::Number)),
            ex(binary(Op::Add, var("x"), num(1)))
        ))
    );
}

#[test]
fn parses_the_type_parameters_of_a_lambda() {
    assert_eq!(
        expression("\\<T, U: orderable>(x: T): T -> x"),
        Ok(lambda(
            vec![
                type_param("T", None),
                type_param("U", Some(bound("orderable")))
            ],
            vec![positional("x", false, Some(ty(applied(None, "T", vec![]))))],
            Some(ty(applied(None, "T", vec![]))),
            var("x")
        ))
    );
}

#[test]
fn parses_string_interpolation() {
    assert_eq!(
        expression("\"v=#{x + 1}\""),
        Ok(ExprKind::Text(vec![
            text("v="),
            TextPart::Interp(ex(binary(Op::Add, var("x"), num(1))))
        ]))
    );
}

#[test]
fn parses_object_literals() {
    assert_eq!(
        expression("{name: \"alice\", age: 20}"),
        Ok(object(vec![("name", string("alice")), ("age", num(20))]))
    );
}

#[test]
fn parses_async_and_await() {
    assert_eq!(
        expression("await f(1)"),
        Ok(ExprKind::Await(ex(call(var("f"), vec![arg(num(1))]))))
    );
}

#[test]
fn await_binds_tighter_than_pipes() {
    assert_eq!(
        expression("await h |> f"),
        Ok(binary(Op::PipeR, ex(ExprKind::Await(var("h"))), var("f")))
    );
}

// environment expressions

#[test]
fn parses_bare_environment_heads() {
    assert_eq!(expression("#local"), Ok(environment("local", None, None)));
}

#[test]
fn parses_docker_image_sugar_heads() {
    assert_eq!(
        expression("#alpine:3.12"),
        Ok(environment("alpine:3.12", None, None))
    );
}

#[test]
fn parses_run_options_in_braces() {
    assert_eq!(
        expression("#alpine:3.12{memory: \"4g\"}"),
        Ok(environment(
            "alpine:3.12",
            None,
            Some(vec![keyword_arg("memory", string("4g"))])
        ))
    );
}

#[test]
fn parses_a_recipe_head() {
    assert_eq!(
        expression("#./infra/Dockerfile(context = \".\")"),
        Ok(environment(
            "./infra/Dockerfile",
            Some(vec![keyword_arg("context", string("."))]),
            None
        ))
    );
}

#[test]
fn parses_run_options_in_braces_after_the_head() {
    assert_eq!(
        expression("#alpine:3.12(platform = \"linux/amd64\"){memory: \"4g\"}"),
        Ok(environment(
            "alpine:3.12",
            Some(vec![keyword_arg("platform", string("linux/amd64"))]),
            Some(vec![keyword_arg("memory", string("4g"))])
        ))
    );
}

#[test]
fn does_not_attach_spaced_braces_as_run_options() {
    assert!(expression("#alpine:3.12 {memory: \"4g\"}").is_err());
}

#[test]
fn does_not_attach_a_spaced_as_constructor_arguments() {
    assert!(expression("#local (1)").is_ok());
}

// command expressions

#[test]
fn parses_commands_with_environment_and_interpolation() {
    assert_eq!(
        expression("$[#alpine:3.12] echo #{msg}"),
        Ok(ExprKind::Command(
            CmdStream::Out,
            Some(ex(environment("alpine:3.12", None, None))),
            vec![text("echo "), TextPart::Interp(var("msg"))]
        ))
    );
}

#[test]
fn parses_a_hole_the_shell_parses() {
    assert_eq!(
        expression("$[#local] go build #!{flags}"),
        Ok(ExprKind::Command(
            CmdStream::Out,
            Some(ex(environment("local", None, None))),
            vec![text("go build "), TextPart::Raw(var("flags"))]
        ))
    );
}

#[test]
fn parses_stream_selectors() {
    assert_eq!(
        expression("$*[#local] ls"),
        Ok(ExprKind::Command(
            CmdStream::All,
            Some(ex(environment("local", None, None))),
            vec![text("ls")]
        ))
    );
}

#[test]
fn parses_a_braced_command_which_the_expression_goes_on_after() {
    assert_eq!(
        expression("$[#local]{uname -s} |> trim"),
        Ok(binary(
            Op::PipeR,
            ex(ExprKind::Command(
                CmdStream::Out,
                Some(ex(environment("local", None, None))),
                vec![text("uname -s")]
            )),
            ex(ExprKind::Var("trim".into()))
        ))
    );
}

#[test]
fn parses_a_braced_command_inside_a_call() {
    assert!(expression("f(${ls}, 1)").is_ok());
}

// do blocks and statements

#[test]
fn parses_do_blocks_with_binds_and_trailing_expression() {
    assert_eq!(
        expression(
            r"do {
  a = 1
  a
}"
        ),
        Ok(ExprKind::Do(block(vec![
            bind("a", false, None, num(1)),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn parses_a_function_declared_in_a_block_and_a_call_statement_beside_it() {
    assert_eq!(
        expression(
            r"do {
  g(x) = x
  g(1)
}"
        ),
        Ok(ExprKind::Do(block(vec![
            local_function(
                "g",
                vec![],
                vec![positional("x", false, None)],
                None,
                var("x")
            ),
            StmtKind::Expr(ex(call(var("g"), vec![arg(num(1))])))
        ])))
    );
}

#[test]
fn parses_semicolon_separated_statements() {
    assert_eq!(
        expression("do { a = 1; a }"),
        Ok(ExprKind::Do(block(vec![
            bind("a", false, None, num(1)),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn parses_the_secret_marker_on_a_bind_statement() {
    assert_eq!(
        expression("do { a!! = \"s\"; a }"),
        Ok(ExprKind::Do(block(vec![
            bind("a", true, None, string("s")),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn parses_a_type_annotation_on_a_bind_statement() {
    assert_eq!(
        expression("do { a: Number = 1; a }"),
        Ok(ExprKind::Do(block(vec![
            bind("a", false, Some(ty(STypeKind::Number)), num(1)),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn parses_a_union_annotation_on_a_bind_statement() {
    assert_eq!(
        expression("do { a: String | Null = null; a }"),
        Ok(ExprKind::Do(block(vec![
            bind(
                "a",
                false,
                Some(ty(STypeKind::Union(vec![
                    ty(STypeKind::String),
                    ty(STypeKind::Null)
                ]))),
                ex(ExprKind::Null)
            ),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn parses_the_marker_before_the_annotation_as_a_valuedecl_does() {
    assert_eq!(
        expression("do { a!!: String = \"s\"; a }"),
        Ok(ExprKind::Do(block(vec![
            bind("a", true, Some(ty(STypeKind::String)), string("s")),
            StmtKind::Expr(var("a"))
        ])))
    );
}

#[test]
fn parses_empty_do_blocks() {
    assert_eq!(expression("do {}"), Ok(ExprKind::Do(block(vec![]))));
}

#[test]
fn parses_an_if_without_else_as_an_expression_statement() {
    assert_eq!(
        expression("do { if (c) { 1 }; 2 }"),
        Ok(ExprKind::Do(block(vec![
            StmtKind::Expr(ex(ExprKind::If(
                var("c"),
                block(vec![StmtKind::Expr(num(1))]),
                None
            ))),
            StmtKind::Expr(num(2))
        ])))
    );
}

#[test]
fn parses_statement_position_if_else_as_an_expression_statement() {
    assert_eq!(
        expression("do { if (c) { 1 } else { 2 } }"),
        Ok(ExprKind::Do(block(vec![StmtKind::Expr(ex(ExprKind::If(
            var("c"),
            block(vec![StmtKind::Expr(num(1))]),
            Some(block(vec![StmtKind::Expr(num(2))]))
        )))])))
    );
}

#[test]
fn parses_an_if_without_else_in_expression_position() {
    assert!(module("x = if (c) { 1 }").is_ok());
}

#[test]
fn keeps_an_else_arm_after_an_if_without_else_in_a_case_arm() {
    assert_eq!(
        expression(
            r"case (x) {
  1 -> if (c) { 2 }
  else -> 3
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                value_arm(
                    vec![num(1)],
                    ex(ExprKind::If(
                        var("c"),
                        block(vec![StmtKind::Expr(num(2))]),
                        None
                    ))
                ),
                else_arm(num(3))
            ]
        ))
    );
}

#[test]
fn rejects_return_which_lask_does_not_have() {
    assert!(expression("do { return 1 }").is_err());
}

#[test]
fn parses_if_else_chains_applied_in_larger_expressions() {
    assert!(expression("do { if (c) { 1 } else { 2 } |> f }").is_ok());
}

// control expressions

#[test]
fn parses_for_expressions() {
    assert_eq!(
        expression("for (x : xs) { concat(\"item:\", x) }"),
        Ok(ExprKind::For(
            word("x"),
            var("xs"),
            block(vec![StmtKind::Expr(ex(call(
                var("concat"),
                vec![arg(string("item:")), arg(var("x"))]
            )))])
        ))
    );
}

#[test]
fn parses_case_expressions_with_a_scrutinee() {
    assert_eq!(
        expression(
            r#"case (x) {
  "a" -> 1
  else -> 2
}"#
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![value_arm(vec![string("a")], num(1)), else_arm(num(2))]
        ))
    );
}

#[test]
fn parses_several_heads_in_one_arm() {
    assert_eq!(
        expression(
            r#"case (x) {
  "a", "b" -> 1
  else -> 2
}"#
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                value_arm(vec![string("a"), string("b")], num(1)),
                else_arm(num(2))
            ]
        ))
    );
}

#[test]
fn parses_type_heads() {
    assert_eq!(
        expression(
            r"case (x) {
  Null -> 1
  else -> 2
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![type_arm(vec![STypeKind::Null], num(1)), else_arm(num(2))]
        ))
    );
}

#[test]
fn parses_several_type_heads_in_one_arm() {
    assert_eq!(
        expression(
            r"case (x) {
  Number, String -> 1
  else -> 2
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                type_arm(vec![STypeKind::Number, STypeKind::String], num(1)),
                else_arm(num(2))
            ]
        ))
    );
}

#[test]
fn parses_a_composite_type_head() {
    assert_eq!(
        expression(
            r"case (x) {
  Array<String> -> 1
  else -> 2
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                type_arm(vec![array(ty(STypeKind::String))], num(1)),
                else_arm(num(2))
            ]
        ))
    );
}

#[test]
fn parses_the_condition_form_without_a_scrutinee() {
    assert_eq!(
        expression(
            r"case {
  c -> 1
  else -> 2
}"
        ),
        Ok(ExprKind::Case(
            None,
            vec![value_arm(vec![var("c")], num(1)), else_arm(num(2))]
        ))
    );
}

#[test]
fn parses_semicolon_separated_arms() {
    assert_eq!(
        expression("case (x) { 1 -> \"a\"; else -> \"b\" }"),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![value_arm(vec![num(1)], string("a")), else_arm(string("b"))]
        ))
    );
}

#[test]
fn parses_a_do_block_as_an_arm_body() {
    assert_eq!(
        expression(
            r"case (x) {
  1 -> do { a = 1; a }
  else -> 2
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                value_arm(
                    vec![num(1)],
                    ex(ExprKind::Do(block(vec![
                        bind("a", false, None, num(1)),
                        StmtKind::Expr(var("a"))
                    ])))
                ),
                else_arm(num(2))
            ]
        ))
    );
}

#[test]
fn reads_an_else_on_its_own_line_as_the_else_arm_not_as_an_if_branch() {
    assert_eq!(
        expression(
            r"case (x) {
  1 -> if (c) { 1 } else { 2 }
  else -> 3
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                value_arm(
                    vec![num(1)],
                    ex(ExprKind::If(
                        var("c"),
                        block(vec![StmtKind::Expr(num(1))]),
                        Some(block(vec![StmtKind::Expr(num(2))]))
                    ))
                ),
                else_arm(num(3))
            ]
        ))
    );
}

#[test]
fn lets_an_arm_bodys_if_put_its_else_block_on_the_next_line() {
    assert_eq!(
        expression(
            r"case (x) {
  1 -> if (c) { 1 }
  else { 2 }
  else -> 3
}"
        ),
        Ok(ExprKind::Case(
            Some(var("x")),
            vec![
                value_arm(
                    vec![num(1)],
                    ex(ExprKind::If(
                        var("c"),
                        block(vec![StmtKind::Expr(num(1))]),
                        Some(block(vec![StmtKind::Expr(num(2))]))
                    ))
                ),
                else_arm(num(3))
            ]
        ))
    );
}

#[test]
fn parses_an_empty_case_the_else_arm_is_required_later_in_elaboration() {
    assert_eq!(
        expression("case (x) { }"),
        Ok(ExprKind::Case(Some(var("x")), vec![]))
    );
}

#[test]
fn rejects_an_arm_without_a_body() {
    assert!(module("x = case (a) { 1 -> }").is_err());
}

#[test]
fn parses_try_catch_finally() {
    assert_eq!(
        expression("try { a } catch (e) { b } finally { c }"),
        Ok(try_(
            block(vec![StmtKind::Expr(var("a"))]),
            Some(("e", block(vec![StmtKind::Expr(var("b"))]))),
            Some(block(vec![StmtKind::Expr(var("c"))]))
        ))
    );
}

#[test]
fn parses_try_finally_without_catch() {
    assert_eq!(
        expression("try { a } finally { c }"),
        Ok(try_(
            block(vec![StmtKind::Expr(var("a"))]),
            None,
            Some(block(vec![StmtKind::Expr(var("c"))]))
        ))
    );
}

#[test]
fn rejects_try_without_catch_or_finally() {
    assert!(module("x = try { a }").is_err());
}

// spec 16 style programs

#[test]
fn parses_the_minimal_program_16_1() {
    assert_eq!(
        module("hello() = \"hello, lask\""),
        Ok(vec![function(
            "hello",
            vec![],
            vec![],
            None,
            None,
            string("hello, lask")
        )])
    );
}

#[test]
fn parses_a_multi_line_procedural_function_16_5_style() {
    assert!(
        module(
            r#"publish(tag: String): String = do {
  if (tag == "") { fail(error(2, "no tag")) }
  r = $*[#local] ./release.sh #{tag}
  r.code != 0 ? r.stderr : "released"
}"#
        )
        .is_ok()
    );
}

// commands inside brackets

#[test]
fn names_the_command_that_took_a_closing_bracket() {
    assert_contains!(
        notes("f() = length($[#local] ls)\n").join("\n"),
        "the command on line 1 runs to the end of its line, so its closing ')'"
    );
}

#[test]
fn suggests_the_braced_form() {
    assert_contains!(
        notes("f() = length($[#local] ls)\n").join("\n"),
        "close it with braces: ${ ... }"
    );
}

#[test]
fn says_nothing_about_a_braced_command_inside_brackets() {
    assert!(notes("f() = length($[#local]{ls})\n").is_empty());
}

#[test]
fn says_nothing_about_a_command_whose_brackets_balance() {
    assert!(
        notes(
            r#"f() = do {
  x = $[#local] echo '(' ")" $(date)
  x +
}
"#
        )
        .is_empty()
    );
}
