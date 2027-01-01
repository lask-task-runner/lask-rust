//! Elaborating programs (spec chapters 4 to 8).

use lask_check::resolve::Key;
use lask_syntax::code::{AdvisoryCode, ErrorCode};

use crate::support::{
    accepted, accepts, accepts_files, diagnostics_of, has_type, has_type_files, messages_of,
    rejects, rejects_files,
};

/// The lines of a program where an advisory is reported. The program
/// must be valid.
#[track_caller]
fn advised_at(code: AdvisoryCode, src: &str) -> Vec<u32> {
    let core = accepted(&[("main.lask", src)]);
    let found = core.advisories.iter().filter(|a| a.code == code);
    found.map(|a| a.span.start().unwrap().line).collect()
}

#[track_caller]
fn unused_at(src: &str, expected: &[u32]) {
    assert_eq!(advised_at(AdvisoryCode::AsyncUnused, src), expected);
}

/// A module of command words.
const TOOLS: (&str, &str) = (
    "tools.lask",
    r#"mk(--proxy: String = ""): Runnable = #golang:1.25{env: {"GOPROXY": proxy}}
node = #node:24-alpine
command { "go", "gofmt" } on mk()
export command { "node", "npm" } on node
internal command { "helper" } on #local"#,
);

/// The module that declares what `REEXPORTS` publishes.
const LIB: (&str, &str) = (
    "lib/go.lask",
    r#"go(--proxy: String = ""): Runnable = #golang:1.25{env: {"GOPROXY": proxy}}
image = "golang:1.25"
type Pin = Record<image: String>
internal hidden = 1"#,
);

/// A module that re-exports names of `LIB`.
const REEXPORTS: (&str, &str) = (
    "tools.lask",
    "export { go, image, Pin } from \"./lib/go.lask\"",
);

/// A closed schema of `go`, and its command word.
const GO_SCHEMA: &str = r#"goSchema: CommandSchema = {
  root: { closed: true, style: "single-dash" },
  subcommands: {
    "test": {
      closed: true,
      intermixed: true,
      options: [
        { names: ["-v"] },
        { names: ["-run"], value: "required" },
        { names: ["-covermode"], value: "required", values: ["set", "count", "atomic"] }
      ]
    },
    "run": { closed: true, stop_at_first_positional: true },
    "mod": { closed: true },
    "mod tidy": { closed: true, options: [{ names: ["-v"] }] }
  }
}
command { "go" } on #golang:1.25 schema { "go": goSchema }
"#;

fn with_go(body: &str) -> String {
    format!("{GO_SCHEMA}{body}")
}

const LS_SCHEMA: &str = r#"command { "ls" } on #alpine:3.20 schema { "ls": {
  root: {
    closed: true,
    options: [
      { names: ["-l"] },
      { names: ["-a", "--all"] },
      { names: ["-w", "--width"], value: "required" }
    ]
  }
} }
"#;

/// A module that re-exports two namespaces, and a main module.
fn files(main: &str) -> [(&str, &str); 4] {
    [
        ("main.lask", main),
        (
            "tools.lask",
            r#"export * as py from "./py.lask"
export * as go from "./go.lask"
"#,
        ),
        (
            "py.lask",
            r#"env(--image: Environment = #python:3.12): Runnable = runnable(image)
schema_3_12: Map<String, CommandSchema> = { "python": { root: { closed: true, options: [{ names: ["-u"] }] } }, "pip": { root: {} } }
schema: Map<String, CommandSchema> = schema_3_12
internal hidden = 1
"#,
        ),
        ("go.lask", "env(): Runnable = runnable(#golang:1.25)\n"),
    ]
}

// literal inference (spec 4.3)

#[test]
fn infers_numbers() {
    has_type("n = 1", "n", "Number");
}

#[test]
fn infers_booleans() {
    has_type("ok = true", "ok", "Bool");
}

#[test]
fn infers_homogeneous_arrays() {
    has_type("names = [\"a\", \"b\"]", "names", "Array<String>");
}

#[test]
fn widens_mixed_arrays_to_any() {
    has_type("mixed = [1, \"a\"]", "mixed", "Array<Any>");
}

#[test]
fn types_empty_arrays_as_array_any_without_expectation() {
    has_type("empty = []", "empty", "Array<Any>");
}

#[test]
fn infers_records_from_object_literals() {
    has_type(
        "user = {name: \"alice\", age: 20}",
        "user",
        "Record<age: Number, name: String>",
    );
}

#[test]
fn types_object_literals_as_map_under_a_map_expectation() {
    has_type(
        "envMap: Map<String, String> = {\"APP_ENV\": \"prod\"}",
        "envMap",
        "Map<String, String>",
    );
}

#[test]
fn rejects_map_values_not_conforming_to_the_expectation() {
    rejects(
        "bad: Map<String, Number> = {\"a\": \"x\"}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn checks_array_elements_against_the_expected_element_type() {
    accepts("xs: Array<Any> = [1, \"a\"]");
}

#[test]
fn rejects_records_with_missing_expected_fields() {
    rejects(
        "u: Record<name: String, age: Number> = {name: \"a\"}",
        ErrorCode::TypeMismatch,
    );
}

// declarations and calls (spec 4.3, 7.5)

#[test]
fn types_annotated_functions() {
    has_type(
        "add2(x: Number, y: Number): Number = x + y",
        "add2",
        "Function<Number, Number, Number>",
    );
}

#[test]
fn makes_an_unconstrained_unannotated_parameter_a_type_parameter() {
    has_type("identity(x) = x", "identity", "Function<T, T>");
}

#[test]
fn infers_keyword_parameter_types_from_defaults() {
    has_type("inc(--x = 0) = x + 1", "inc", "Function<Number>");
}

#[test]
fn accepts_keyword_calls_and_defaults() {
    accepts(
        r"inc(--x = 0) = x + 1
a = inc()
b = inc(x = 5)",
    );
}

#[test]
fn rejects_unknown_keyword_arguments() {
    rejects(
        "inc(--x = 0) = x + 1\na = inc(y = 1)",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn rejects_binding_positional_parameters_by_keyword() {
    rejects("f(a: Number) = a\nx = f(a = 1)", ErrorCode::TypeKeyword);
}

#[test]
fn rejects_duplicate_keyword_arguments() {
    rejects(
        "inc(--x = 0) = x + 1\na = inc(x = 1, x = 2)",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn accepts_a_call_that_gives_a_required_keyword_parameter() {
    accepts("f(--x: Number, --y = x + 1) = x + y\na = f(x = 1)");
}

#[test]
fn types_an_unannotated_required_keyword_parameter_as_any() {
    accepts(
        r#"f(--x) = x
a = f(x = "s")
b = f(x = 1)"#,
    );
}

#[test]
fn rejects_a_call_that_leaves_out_a_required_keyword_parameter() {
    rejects("f(--x: Number) = x\na = f()", ErrorCode::TypeKeyword);
}

#[test]
fn rejects_a_pipe_into_a_function_with_a_required_keyword_parameter() {
    rejects(
        "f(s: String, --x: Number) = s\na = \"s\" |> f",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn rejects_a_function_with_a_required_keyword_parameter_as_a_value() {
    rejects(
        "f(--x: Number) = x\na = map([1], f)",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn rejects_a_lambda_with_a_required_keyword_parameter_as_a_value() {
    rejects(
        "a = map([1], \\(n: Number, --x: Number) -> n)",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn accepts_calling_a_lambda_with_a_required_keyword_parameter_directly() {
    accepts("a = (\\(--x: Number) -> x)(x = 1)");
}

#[test]
fn accepts_a_recursive_call_that_gives_a_required_keyword_parameter() {
    accepts(
        "f(n: Number, --acc: Number): Number = if (n == 0) { acc } else { f(n - 1, acc = acc + n) }",
    );
}

#[test]
fn rejects_a_recursive_call_that_leaves_out_a_required_keyword_parameter() {
    rejects(
        "f(n: Number, --acc: Number): Number = if (n == 0) { acc } else { f(n - 1) }",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn accepts_a_recursive_call_that_gives_a_keyword_parameter_with_a_default() {
    accepts("f(n: Number, --k: Number = 1): Number = n == 0 ? k : f(n - 1, k = k + 1)");
}

#[test]
fn accepts_one_through_another_declaration_of_the_cycle() {
    accepts(
        "a(n: Number, --k: Number = 1): Number = n == 0 ? k : b(n - 1, k = k)\nb(n: Number, --k: Number = 1): Number = a(n, k = k + 1)",
    );
}

#[test]
fn accepts_one_in_a_binding_of_a_lambda() {
    accepts("f = \\(n: Number, --k: Number = 1): Number -> n == 0 ? k : f(n - 1, k = k + 1)");
}

#[test]
fn rejects_missing_positional_arguments() {
    rejects(
        "f(a: Number, b: Number) = a\nx = f(1)",
        ErrorCode::TypeArity,
    );
}

#[test]
fn rejects_excess_arguments_without_variadic() {
    rejects("f(a: Number) = a\nx = f(1, 2)", ErrorCode::TypeArity);
}

#[test]
fn collects_variadic_arguments() {
    accepts(
        r"s(...xs: Array<Number>): Number = reduce(xs, 0, \(a: Number, x: Number) -> a + x)
x = s(1, 2, 3)
y = s()",
    );
}

#[test]
fn gives_variadic_functions_an_array_parameter_type() {
    has_type(
        "s(...xs: Array<Number>): Number = 0",
        "s",
        "Function<Array<Number>, Number>",
    );
}

#[test]
fn function_values_take_the_packed_array_positionally() {
    accepts(
        r"s(...xs: Array<Number>): Number = 0
f: Function<Array<Number>, Number> = s
r = f([1, 2])",
    );
}

#[test]
fn rejects_keyword_arguments_through_function_values() {
    rejects(
        r"f(--n: Number = 0) = n
g: Function<Number> = f
x = g(n = 1)",
        ErrorCode::TypeKeyword,
    );
}

#[test]
fn rejects_argument_type_mismatches() {
    rejects("f(a: Number) = a\nx = f(\"s\")", ErrorCode::TypeMismatch);
}

#[test]
fn rejects_calling_non_functions() {
    rejects("x = 1\ny = x(2)", ErrorCode::TypeCall);
}

#[test]
fn supports_recursion_with_a_return_annotation() {
    accepts("fact(n: Number): Number = if (n == 0) { 1 } else { n * fact(n - 1) }");
}

#[test]
fn rejects_recursion_without_a_return_annotation() {
    rejects("f(n: Number) = f(n)", ErrorCode::TypeMismatch);
}

// inference of parameter types (spec 4.3)

#[test]
fn takes_the_type_a_parameter_is_used_at() {
    has_type("inc(x) = x + 1", "inc", "Function<Number, Number>");
    has_type(
        "shout(s) = to_upper(s)",
        "shout",
        "Function<String, String>",
    );
    has_type("f(c, n) = c ? n : 0", "f", "Function<Bool, Number, Number>");
    has_type(
        r"f(xs) = do {
  for (x : xs) { x + 1 }
}",
        "f",
        "Function<Array<Number>, Array<Number>>",
    );
}

#[test]
fn takes_the_greatest_type_every_use_conforms_to() {
    has_type(
        "g(s: String | Null): Number = 1\nf(x) = g(x) + length(x)",
        "f",
        "Function<String, Number>",
    );
    has_type(
        r"f(x) = do {
  j = to_json(x)
  x + 1
}",
        "f",
        "Function<Number, Number>",
    );
}

#[test]
fn rejects_uses_no_one_type_conforms_to_asking_for_an_annotation() {
    rejects("f(x) = length(x) + x", ErrorCode::TypeMismatch);
}

#[test]
fn gives_a_parameter_the_shape_a_generic_use_needs() {
    has_type(
        "count(xs) = size(xs)",
        "count",
        "Function<Array<T>, Number>",
    );
    has_type(
        "f(xs) = size(xs) + xs[0]",
        "f",
        "Function<Array<Number>, Number>",
    );
    has_type(
        "f(xs, x) = contains_array(xs, x)",
        "f",
        "Function<Array<T>, T, Bool>",
    );
}

#[test]
fn makes_a_parameter_used_at_no_type_a_type_parameter() {
    has_type("pair(a, b) = [a, b]", "pair", "Function<T, U, Array<Any>>");
    has_type(
        "wrap(x) = [to_json(x), x]",
        "wrap",
        "Function<T, Array<Any>>",
    );
    has_type("first(a, b) = a", "first", "Function<T, U, T>");
    has_type(
        r"f(x) = do {
  _ = to_json(x)
  x
}",
        "f",
        "Function<T, T>",
    );
}

#[test]
fn instantiates_an_inferred_type_parameter_at_each_call() {
    has_type(
        "identity(x) = x\nf() = identity(1)",
        "f",
        "Function<Number>",
    );
    has_type(
        "identity(x) = x\nf() = identity(\"a\")",
        "f",
        "Function<String>",
    );
}

#[test]
fn bounds_an_inferred_type_parameter_by_what_its_uses_need() {
    accepts("greet(name) = \"hi #{name}\"\nf() = greet(1)");
    rejects(
        "greet(name) = \"hi #{name}\"\nf() = greet([1])",
        ErrorCode::TypeBound,
    );
    accepts("same(a, b) = a == b\nf() = same(1, 2)");
    rejects(
        "same(a, b) = a == b\nf() = same(1, \"a\")",
        ErrorCode::TypeMismatch,
    );
    has_type(
        "sorted(xs) = sort(xs)",
        "sorted",
        "Function<Array<T>, Array<T>>",
    );
    rejects(
        "sorted(xs) = sort(xs)\nf() = sorted([true])",
        ErrorCode::TypeBound,
    );
}

#[test]
fn keeps_the_stronger_of_two_bounds_one_entails() {
    accepts("f(xs, x) = contains_array(sort(xs), x)\ng() = f([1], 2)");
}

#[test]
fn joins_two_bounds_neither_entails_with() {
    accepts("f(a, b) = a == b ? \"#{a}\" : \"\"\ng() = f(1, 1)");
    rejects(
        "f(a, b) = a == b ? \"#{a}\" : \"\"\ng() = f([1], [1])",
        ErrorCode::TypeBound,
    );
}

#[test]
fn takes_the_type_of_the_values_a_parameter_is_joined_with_when_used_at() {
    has_type(
        "f(c: Bool, n) = c ? 0 : n",
        "f",
        "Function<Bool, Number, Number>",
    );
    has_type(
        "f(xs, x) = contains_array(xs, \"a\") ? x : 1",
        "f",
        "Function<Array<String>, Number, Number>",
    );
    has_type(
        "f(c: Bool, x) = c ? x : null",
        "f",
        "Function<Bool, T, T | Null>",
    );
}

#[test]
fn takes_a_comparison_with_a_value_as_a_use_at_its_type() {
    has_type("f(x) = x == \"a\"", "f", "Function<String, Bool>");
}

#[test]
fn uses_the_scrutinee_of_a_case_at_the_type_of_its_value_heads() {
    has_type(
        r#"f(t) = case (t) {
  "amd64" -> 1
  "arm64" -> 2
  else -> 0
}"#,
        "f",
        "Function<String, Number>",
    );
}

#[test]
fn takes_the_scrutinee_of_a_case_with_type_heads_as_any() {
    has_type(
        r"f(x) = case (x) {
  String -> 1
  else -> 0
}",
        "f",
        "Function<Any, Number>",
    );
}

#[test]
fn asks_for_an_annotation_where_the_body_cannot_tell_the_whole_type() {
    rejects("f(u) = u.name", ErrorCode::TypeAccess);
    rejects("f(u) = u[\"name\"]", ErrorCode::TypeAccess);
    rejects("f(g) = g(1)", ErrorCode::TypeCall);
}

#[test]
fn types_a_parameter_as_string_or_string_null() {
    has_type("f(x!!) = x", "f", "Function<String | Null, String | Null>");
    has_type("f(x!!) = length(x)", "f", "Function<String, Number>");
}

#[test]
fn infers_variadic_and_required_keyword_parameters() {
    has_type("f(...xs) = sum(xs)", "f", "Function<Array<Number>, Number>");
    accepts("f(--n) = n + 1\ng() = f(n = 1)");
    rejects(
        "f(--n) = n + 1\ng() = f(n = \"a\")",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn does_not_let_a_call_decide_the_type() {
    rejects("inc(x) = x + 1\nf() = inc(\"a\")", ErrorCode::TypeMismatch);
}

#[test]
fn lets_an_annotation_win_over_inference() {
    has_type(
        "f(x: Number | String) = x",
        "f",
        "Function<Number | String, Number | String>",
    );
}

#[test]
fn checks_a_recursive_call_against_the_inferred_types_without_making_it_a() {
    has_type(
        "count(n): Number = n < 1 ? 0 : 1 + count(n - 1)",
        "count",
        "Function<Number, Number>",
    );
    rejects(
        "count(n): Number = n < 1 ? 0 : 1 + count(\"a\")",
        ErrorCode::TypeMismatch,
    );
    has_type(
        "f(x, n): Number = n < 1 ? 0 : f(x, n - 1)",
        "f",
        "Function<T, Number, Number>",
    );
}

#[test]
fn rejects_a_cycle_of_calls_through_another_unannotated_declaration() {
    rejects(
        "a(n): Number = n < 1 ? 0 : b(n - 1)\nb(n: Number): Number = a(n)",
        ErrorCode::TypeMismatch,
    );
    accepts("a(n: Number): Number = n < 1 ? 0 : b(n - 1)\nb(n: Number): Number = a(n)");
}

#[test]
fn infers_the_parameters_of_a_lambda_bound_to_a_name_generically() {
    has_type("inc = \\(x) -> x + 1", "inc", "Function<Number, Number>");
    accepts(
        r#"f(): String = do {
  id = \(x) -> x
  n: Number = id(1)
  id("s")
}"#,
    );
}

#[test]
fn makes_an_unconstrained_parameter_of_an_unbound_lambda_any() {
    accepts("f() = (\\(x) -> to_json(x))(1)");
}

#[test]
fn names_inferred_type_parameters_apart_from_written_ones_and_aliases() {
    has_type("f<T>(a: T, b) = b", "f", "Function<T, U, U>");
    has_type("type T = Number\nf(a) = a", "f", "Function<U, U>");
}

// builtin polymorphism (spec 4.4)

#[test]
fn instantiates_map_per_call() {
    has_type(
        "xs = map([1, 2], \\(x: Number) -> x + 1)",
        "xs",
        "Array<Number>",
    );
}

#[test]
fn adopts_lambda_parameter_types_from_instantiation() {
    has_type("xs = map([1, 2], \\(x) -> x)", "xs", "Array<Number>");
}

#[test]
fn instantiates_reduce() {
    has_type(
        "n = reduce([1, 2], 0, \\(acc: Number, x: Number) -> acc + x)",
        "n",
        "Number",
    );
}

#[test]
fn instantiates_from_an_annotation_when_referenced_as_a_value() {
    accepts("m: Function<Array<Number>, Function<Number, Number>, Array<Number>> = map");
}

#[test]
fn rejects_unannotated_references_to_polymorphic_builtins() {
    rejects("m = map", ErrorCode::TypeMismatch);
}

#[test]
fn types_cast_from_the_expected_type() {
    accepts("v: Any = 1\nn: Number = cast(v)");
}

#[test]
fn rejects_cast_without_a_contextual_type() {
    rejects("v: Any = 1\nn = cast(v)", ErrorCode::TypeMismatch);
}

#[test]
fn rejects_cast_to_non_data_types() {
    rejects(
        "v: Any = 1\nf: Function<Number> = cast(v)",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn instantiates_from_a_later_argument_not_only_from_the_left() {
    has_type(
        "f() = filter(cast(from_json(\"[1]\")), \\(s: String) -> length(s) > 0)",
        "f",
        "Function<Array<String>>",
    );
    accepts("f(): Array<Number> = append(cast(from_json(\"[1]\")), 2)");
    accepts("f(m: Map<String, Number>): Number = get_or(m, \"k\", cast(from_json(\"1\")))");
}

#[test]
fn lets_fail_stand_in_an_argument_a_sibling_determines() {
    accepts(
        "f(e: Record<code: Number, message: String>, xs: Array<Number>): Number = reduce(xs, fail(e), \\(a: Number, x: Number) -> a)",
    );
}

#[test]
fn refuses_an_any_argument_in_a_polymorphic_position() {
    rejects(
        r#"f(): String = do {
  ys = filter(from_json("[1,2,3]"), \(s: String) -> length(s) > 0)
  join(ys, ",")
}"#,
        ErrorCode::TypeMismatch,
    );
    rejects(
        "f(): Number = size(from_json(\"[1]\"))",
        ErrorCode::TypeMismatch,
    );
    rejects(
        r#"f(): Array<Any> = do {
  xs = from_json("[1]")
  for (x : xs) { x }
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn takes_the_same_value_once_it_has_been_cast() {
    accepts(
        "f(): String = join(filter(cast(from_json(\"[1]\")), \\(s: String) -> length(s) > 0), \",\")",
    );
    accepts(
        r#"f(): Number = do {
  xs: Array<Any> = cast(from_json("[1]"))
  size(xs)
}"#,
    );
}

#[test]
fn keeps_taking_any_where_any_is_what_the_position_requires() {
    accepts("f(v: Any): String = to_json(v)");
    accepts("f(v: Any): Number = cast(v)");
    accepts("f(v: Any): Array<Any> = append([], v)");
}

#[test]
fn still_reports_an_argument_nothing_can_determine() {
    rejects(
        "f(): Number = size(cast(from_json(\"[1]\")))",
        ErrorCode::TypeMismatch,
    );
    rejects(
        "f(): Number = size(concat_array(cast(from_json(\"[1]\")), cast(from_json(\"[2]\"))))",
        ErrorCode::TypeMismatch,
    );
}

// lambdas with type parameters (spec 6.1)

#[test]
fn makes_a_top_level_binding_generic_as_a_function_declaration() {
    has_type(
        "ident = \\<T>(x: T): T -> x\nf() = ident(1)",
        "f",
        "Function<Number>",
    );
    has_type(
        "ident = \\<T>(x: T): T -> x\nf() = ident(\"a\")",
        "f",
        "Function<String>",
    );
    accepts("ident = \\<T>(x: T): T -> x\nf(): Array<Number> = map([1], ident)");
}

#[test]
fn keeps_the_keyword_parameters_of_a_top_level_binding() {
    accepts(
        "pick = \\<T>(c: Bool, --a: T, --b: T): T -> c ? a : b\nf(): String = pick(true, a = \"x\", b = \"y\")",
    );
}

#[test]
fn makes_a_binding_in_a_block_generic_instantiated_at_each_reference() {
    accepts(
        r#"f(): String = do {
  id = \<T>(x: T): T -> x
  n: Number = id(1)
  id("s")
}"#,
    );
    accepts(
        r"f(): Array<Number> = do {
  id = \<T>(x: T): T -> x
  map([1, 2], id)
}",
    );
}

#[test]
fn adds_to_the_type_parameters_of_the_declaration_it_is_in() {
    accepts(
        r"outer<U>(u: U): U = do {
  wrap = \<T>(x: T): Array<T> -> [x]
  wrap(u)[0]
}",
    );
}

#[test]
fn holds_a_generic_local_to_its_bounds() {
    rejects(
        r"f(): Number = do {
  sq = \<T: orderable>(x: T): T -> x
  sq([1])[0]
}",
        ErrorCode::TypeBound,
    );
}

#[test]
fn keeps_its_type_parameters_opaque_in_its_body() {
    rejects(
        r"f(): Number = do {
  id = \<T>(x: T): T -> x + 1
  id(1)
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn needs_an_expected_type_to_reference_a_generic_local_as_a_value() {
    rejects(
        r"f() = do {
  id = \<T>(x: T): T -> x
  g = id
  1
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_one_that_is_not_bound_to_a_name() {
    rejects(
        "f(): Array<Number> = map([1], \\<T>(x: T): T -> x)",
        ErrorCode::TypeIllformed,
    );
    rejects("f() = (\\<T>(x: T): T -> x)(1)", ErrorCode::TypeIllformed);
}

#[test]
fn rejects_an_annotation_on_a_binding_of_one() {
    rejects(
        "g: Function<Number, Number> = \\<T>(x: T): T -> x",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn rejects_a_type_parameter_the_enclosing_declaration_has() {
    rejects(
        r"outer<T>(u: T): T = do {
  w = \<T>(x: T): T -> x
  w(u)
}",
        ErrorCode::NameDuplicate,
    );
}

#[test]
fn takes_positional_arguments_only_for_a_generic_local() {
    rejects(
        r"f(): Number = do {
  id = \<T>(x: T): T -> x
  id(1, k = 2)
}",
        ErrorCode::TypeKeyword,
    );
}

// recursion through a lambda binding (spec 6.1)

#[test]
fn takes_the_lambdas_return_type_as_the_bindings() {
    accepts("count = \\(n: Number): Number -> n < 1 ? 0 : 1 + count(n - 1)");
    accepts("walk = \\<T>(xs: Array<T>): Number -> is_empty(xs) ? 0 : 1 + walk(drop(xs, 1))");
}

#[test]
fn still_needs_a_type_from_somewhere() {
    rejects(
        "loop = \\(n: Number) -> n < 1 ? 0 : loop(n - 1)",
        ErrorCode::TypeMismatch,
    );
}

// user type parameters (spec 4.2, 4.4)

#[test]
fn instantiates_a_declaration_per_call() {
    has_type(
        "first_or<T>(xs: Array<T>, fallback: T): T = if (is_empty(xs)) { fallback } else { xs[0] }\ng() = first_or([1], 0)",
        "g",
        "Function<Number>",
    );
    has_type(
        "first_or<T>(xs: Array<T>, fallback: T): T = if (is_empty(xs)) { fallback } else { xs[0] }\ng() = first_or([\"a\"], \"z\")",
        "g",
        "Function<String>",
    );
}

#[test]
fn requires_the_arguments_to_agree_on_the_instantiation() {
    rejects(
        "first_or<T>(xs: Array<T>, fallback: T): T = if (is_empty(xs)) { fallback } else { xs[0] }\ng(): Number = first_or([1], \"a\")",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn keeps_keyword_arguments_and_variadics() {
    accepts(
        "tag<T>(x: T, --label: String = \"v\"): Record<label: String, value: T> = {label: label, value: x}\ng(): Record<label: String, value: Number> = tag(1, label = \"n\")",
    );
    accepts("listy<T>(...xs: Array<T>): Array<T> = xs\ng(): Array<Number> = listy(1, 2, 3)");
    rejects(
        "listy<T>(...xs: Array<T>): Array<T> = xs\ng(): Array<Number> = listy(1, \"a\")",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn treats_a_type_parameter_as_opaque_in_the_body_rigidity() {
    rejects("eq<T>(a: T, b: T): Bool = a == b", ErrorCode::TypeBound);
    rejects("show<T>(x: T): String = \"v=#{x}\"", ErrorCode::TypeBound);
    rejects(
        "render<T>(x: T): String = to_string(x)",
        ErrorCode::TypeBound,
    );
    rejects(
        "sorted<T>(xs: Array<T>): Array<T> = sort(xs)",
        ErrorCode::TypeBound,
    );
    rejects(
        r"narrow<T>(x: T): Number = case (x) {
  Number -> 1
  else -> 0
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn gives_a_bounded_type_parameter_what_its_bound_entails() {
    accepts("eq<T: comparable>(a: T, b: T): Bool = a == b");
    accepts("show<T: stringifiable>(x: T): String = \"v=#{x}\"");
    accepts("render<T: stringifiable>(x: T): String = to_string(x)");
    accepts("sorted<T: orderable>(xs: Array<T>): Array<T> = sort(xs)");
    accepts("f<T: orderable>(xs: Array<T>): Bool = contains_array(xs, xs[0])");
    rejects(
        "f<T: orderable>(x: T): String = \"#{x}\"",
        ErrorCode::TypeBound,
    );
    accepts(
        "f<T: orderable + stringifiable>(xs: Array<T>): String = \"#{contains_array(xs, xs[0])} #{xs[0]}\"",
    );
    accepts("g<T: Number | String>(a: T, b: T): String = if (a == b) { \"#{a}\" } else { \"\" }");
    accepts("inc<T: Number>(x: T): Number = x + 1");
    accepts("wide<T: Number>(x: T): Number | String = x");
    rejects(
        "s<T: Number | String>(xs: Array<T>): Array<T> = sort(xs)",
        ErrorCode::TypeBound,
    );
    rejects("e<T: Any>(a: T, b: T): Bool = a == b", ErrorCode::TypeBound);
    rejects("back<T: Number>(x: T): T = x + 1", ErrorCode::TypeMismatch);
}

#[test]
fn holds_a_use_to_the_bounds_of_what_it_uses() {
    rejects(
        "largest<T: orderable>(xs: Array<T>): T = xs[0]\nf() = largest([true])",
        ErrorCode::TypeBound,
    );
    accepts("largest<T: orderable>(xs: Array<T>): T = xs[0]\nf() = largest([\"a\"])");
    rejects(
        "label<T: Number | String>(x: T): String = \"#{x}\"\nf() = label(true)",
        ErrorCode::TypeBound,
    );
    accepts(
        r##"type Key = Number | String
label<T: Key>(x: T): String = "#{x}"
f() = label(1)"##,
    );
    accepts(
        "a<T: orderable>(xs: Array<T>): Array<T> = sort(xs)\nb<U: orderable>(xs: Array<U>): Array<U> = a(xs)",
    );
    rejects(
        "a<T: orderable>(xs: Array<T>): Array<T> = sort(xs)\nb<U: comparable>(xs: Array<U>): Array<U> = a(xs)",
        ErrorCode::TypeBound,
    );
}

#[test]
fn holds_a_reference_as_a_value_to_the_bounds_as_a_call_is() {
    rejects(
        "s: Function<Array<Bool>, Array<Bool>> = sort",
        ErrorCode::TypeBound,
    );
    accepts("s: Function<Array<Number>, Array<Number>> = sort");
    rejects(
        "u: Function<Array<Function<Number>>, Array<Function<Number>>> = unique",
        ErrorCode::TypeBound,
    );
    rejects(
        "l<T: orderable>(xs: Array<T>): Array<T> = xs\nf: Function<Array<Bool>, Array<Bool>> = l",
        ErrorCode::TypeBound,
    );
}

#[test]
fn checks_the_bounds_of_a_type_alias_where_it_is_applied() {
    accepts("type Box<T: comparable> = Record<v: T>\nb: Box<Number> = {v: 1}");
    rejects(
        "type Box<T: comparable> = Record<v: T>\nb: Box<Function<Number>> = {v: \\() -> 1}",
        ErrorCode::TypeBound,
    );
}

#[test]
fn rejects_a_malformed_bound() {
    rejects("k<T: nope>(x: T): T = x", ErrorCode::NameUndefined);
    rejects("k<T, U: Array<T>>(x: T): T = x", ErrorCode::TypeIllformed);
    rejects("k<T: Void>(x: T): T = x", ErrorCode::TypeIllformed);
}

#[test]
fn lets_a_type_parameter_be_moved_around_which_is_all_it_can_be() {
    accepts("ident<T>(x: T): T = x");
    accepts("pair<T>(x: T): Array<T> = [x, x]");
    accepts("wrap<T>(x: T): Record<value: T> = {value: x}");
    accepts("encode<T>(x: T): String = to_json(x)");
    accepts("pick<T>(xs: Array<T>, p: Function<T, Bool>): T | Null = find(xs, p)");
}

#[test]
fn scopes_a_type_parameter_over_body_annotations() {
    accepts(
        r"head<T>(xs: Array<T>): T = do {
  x: T = xs[0]
  x
}",
    );
}

#[test]
fn instantiates_a_reference_as_a_value_only_from_the_expected_type() {
    accepts("ident<T>(x: T): T = x\nf: Function<Number, Number> = ident");
    rejects("ident<T>(x: T): T = x\nf = ident", ErrorCode::TypeMismatch);
    accepts("ident<T>(x: T): T = x\nf(xs: Array<Number>): Array<Number> = map(xs, ident)");
}

#[test]
fn rejects_a_type_parameter_that_collides_with_an_alias() {
    rejects(
        "type T = Number\nf<T>(x: T): T = x",
        ErrorCode::NameDuplicate,
    );
}

#[test]
fn rejects_a_type_parameter_named_like_a_type_of_the_grammar() {
    rejects("f<String>(x: String): String = x", ErrorCode::NameDuplicate);
    rejects("f<Map>(x: Number): Number = x", ErrorCode::NameDuplicate);
}

#[test]
fn allows_a_type_parameter_that_appears_nowhere() {
    accepts("f<T>(x: Number): Number = x");
}

#[test]
fn checks_a_default_against_the_rigid_parameter() {
    accepts("f<T>(x: T, --y: T = x): T = y");
    accepts("f<T>(--xs: Array<T> = []): Array<T> = xs");
    accepts("f<T>(--y: T | Null = null): T | Null = y");
    rejects("f<T>(--y: T = 1): T = y", ErrorCode::TypeMismatch);
}

#[test]
fn user_type_parameters_supports_recursion_with_a_return_annotation() {
    accepts(
        "countdown<T>(n: Number, x: T): T = if (n > 0) { countdown(n - 1, x) } else { x }\ng(): Number = countdown(3, 7)",
    );
}

// optional record fields (spec 4.2)

#[test]
fn lets_a_literal_omit_an_optional_key_and_no_other() {
    accepts("f(): Record<a: Number, b?: String> = {a: 1}");
    rejects(
        "f(): Record<a: Number, b: String> = {a: 1}",
        ErrorCode::TypeMismatch,
    );
    rejects(
        "f(): Record<a: Number, b?: String> = {a: 1, c: 2}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn keeps_the_key_question_and_the_value_question_apart() {
    rejects(
        "f(): Record<a: Number, b?: String> = {a: 1, b: null}",
        ErrorCode::TypeMismatch,
    );
    accepts("f(): Record<a: Number, b?: String | Null> = {a: 1, b: null}");
}

#[test]
fn reads_an_optional_field_as_t_null() {
    has_type(
        "f(r: Record<a?: String>) = r.a",
        "f",
        "Function<Record<a?: String>, String | Null>",
    );
    has_type(
        "f(r: Record<a: String>) = r.a",
        "f",
        "Function<Record<a: String>, String>",
    );
    has_type(
        "f(r: Record<a?: String>) = r[\"a\"]",
        "f",
        "Function<Record<a?: String>, String | Null>",
    );
}

#[test]
fn makes_optionality_part_of_the_type() {
    rejects(
        "f(r: Record<a: String>): Record<a?: String> = r",
        ErrorCode::TypeMismatch,
    );
    rejects(
        "f(r: Record<a?: String>): Record<a: String> = r",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn never_infers_an_optional_field() {
    rejects(
        r"f(): Record<a?: Number> = do {
  r = {a: 1}
  r
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn renders_the_marker_on_the_key() {
    has_type(
        "f(r: Record<a?: String, b: Number>): Number = 1",
        "f",
        "Function<Record<a?: String, b: Number>, Number>",
    );
}

// parameterised type aliases (spec 4.2)

#[test]
fn expands_by_substituting_the_type_arguments() {
    has_type(
        "type Pair<A, B> = Record<first: A, second: B>\nf(p: Pair<Number, String>): String = p.second",
        "f",
        "Function<Record<first: Number, second: String>, String>",
    );
}

#[test]
fn gives_a_name_to_an_optional() {
    accepts(
        r#"type Opt<A> = A | Null
f(x: Opt<String>): String = case (x) {
  Null -> "n"
  else -> x
}"#,
    );
}

#[test]
fn requires_the_argument_count_to_match() {
    rejects(
        "type Pair<A, B> = Record<first: A, second: B>\nf(p: Pair<Number>): Number = p.first",
        ErrorCode::TypeArity,
    );
    rejects(
        "type Strings = Array<String>\nf(x: Strings<Number>): Number = 1",
        ErrorCode::TypeArity,
    );
    rejects(
        "type Pair<A, B> = Record<first: A, second: B>\nf(p: Pair): Number = 1",
        ErrorCode::TypeArity,
    );
}

#[test]
fn checks_well_formedness_after_expansion() {
    rejects(
        "type Bad<A> = Array<A>\nf(x: Bad<Void>): Number = 1",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn checks_an_alias_that_nothing_uses() {
    rejects(
        "type R = Record<a: Number, a: String>",
        ErrorCode::TypeFieldDuplicate,
    );
    rejects("type R = Array<Void>", ErrorCode::TypeIllformed);
    rejects(
        "type P<A> = Record<a: A, a: A>",
        ErrorCode::TypeFieldDuplicate,
    );
}

#[test]
fn accepts_a_well_formed_alias_that_nothing_uses() {
    accepts("type R = Void");
    accepts("type P<A> = Array<A>");
}

#[test]
fn checks_an_alias_of_an_imported_module_that_nothing_uses() {
    rejects_files(
        &[
            ("main.lask", "import { a } from \"./lib.lask\"\nx = a"),
            ("lib.lask", "a = 1\ntype R = Record<a: Number, a: String>"),
        ],
        ErrorCode::TypeFieldDuplicate,
    );
}

// unused async handles (spec 6.3, 14.2)

#[test]
fn reports_a_discarded_handle() {
    unused_at(
        r#"f(): String = do {
  async "x"
  "done"
}"#,
        &[2],
    );
}

#[test]
fn reports_a_handle_bound_to_a_name_nothing_refers_to() {
    unused_at(
        r#"f(): String = do {
  h = async "x"
  "done"
}"#,
        &[2],
    );
}

#[test]
fn reports_the_handles_of_a_discarded_for_over_an_async_body() {
    unused_at(
        r#"f(): String = do {
  for (s : ["a"]) {
    async s
  }
  "done"
}"#,
        &[2],
    );
}

#[test]
fn reports_a_discarded_call_that_returns_a_handle() {
    unused_at(
        r#"g(): AsyncHandle<String> = async "x"
f(): String = do {
  g()
  "done"
}"#,
        &[3],
    );
}

#[test]
fn is_only_advice_the_program_stays_valid() {
    accepts(
        r#"f(): String = do {
  async "x"
  "done"
}"#,
    );
}

#[test]
fn does_not_report_a_handle_that_is_awaited_consumed_passed_on_or_returned() {
    unused_at(
        r#"f(): String = do {
  h = async "x"
  await h
}"#,
        &[],
    );
    unused_at(
        r#"f(): Array<String> = do {
  h = async "x"
  all([h])
}"#,
        &[],
    );
    unused_at(
        r#"w(h: AsyncHandle<String>): String = await h
f(): String = do {
  h = async "x"
  w(h)
}"#,
        &[],
    );
    unused_at(
        r#"f(): AsyncHandle<String> = do {
  h = async "x"
  h
}"#,
        &[],
    );
    unused_at(
        r#"f(): AsyncHandle<String> = do {
  "x"
  async "y"
}"#,
        &[],
    );
    unused_at(
        r#"f(): Array<AsyncHandle<String>> = do {
  h = async "x"
  hs = [h]
  hs
}"#,
        &[],
    );
    unused_at(
        r#"f(): Function<String> = do {
  h = async "x"
  \() -> await h
}"#,
        &[],
    );
}

// operators (spec 6.2)

#[test]
fn types_arithmetic_as_number() {
    has_type("x = 1 + 2 * 3", "x", "Number");
}

#[test]
fn rejects_string_operands_of() {
    rejects("x = \"a\" + \"b\"", ErrorCode::TypeMismatch);
}

#[test]
fn types_comparisons_as_bool() {
    has_type("x = 1 < 2", "x", "Bool");
}

#[test]
fn orders_strings_as_well_as_numbers() {
    has_type("x = \"a\" < \"b\"", "x", "Bool");
    accepts("f<T: orderable>(a: T, b: T): Bool = a <= b");
}

#[test]
fn orders_only_one_orderable_type() {
    rejects("x = 1 < \"a\"", ErrorCode::TypeMismatch);
    rejects("x = true < false", ErrorCode::TypeBound);
    rejects("x = [1] < [2]", ErrorCode::TypeBound);
    rejects("f<T>(a: T, b: T): Bool = a < b", ErrorCode::TypeBound);
}

#[test]
fn gives_an_operand_that_needs_an_expected_type_the_others() {
    accepts("f(s: String): Bool = cast(from_json(s)) < 3");
}

#[test]
fn infers_an_ordered_parameter_from_the_other_operand() {
    has_type("f(x) = x < 1", "f", "Function<Number, Bool>");
    has_type("f(s) = s >= \"m\"", "f", "Function<String, Bool>");
    has_type("f(a, b) = a < b", "f", "Function<T, T, Bool>");
    rejects(
        "f(a, b) = a < b\ng() = f(true, false)",
        ErrorCode::TypeBound,
    );
}

#[test]
fn types_unary_minus_as_number() {
    has_type("x = -1", "x", "Number");
    has_type("f(n: Number) = -n * 2", "f", "Function<Number, Number>");
    has_type("f(n) = -n", "f", "Function<Number, Number>");
    rejects("x = -\"a\"", ErrorCode::TypeMismatch);
}

#[test]
fn requires_equal_comparable_types_for() {
    rejects("x = 1 == \"a\"", ErrorCode::TypeMismatch);
}

#[test]
fn rejects_on_functions() {
    rejects(
        r"f(x: Number) = x
g(x: Number) = x
b = f == g",
        ErrorCode::TypeBound,
    );
}

#[test]
fn allows_on_environments() {
    has_type("b = #local == #alpine:3.12", "b", "Bool");
}

#[test]
fn types_pipes_as_application() {
    has_type("g(x: Number) = x + 1\ny = 3 |> g", "y", "Number");
}

#[test]
fn types_composition() {
    has_type(
        "g(x: Number): Number = x + 1\nh = g >> g",
        "h",
        "Function<Number, Number>",
    );
}

#[test]
fn composes_a_function_that_takes_more_than_the_first_returns() {
    has_type(
        r"f(x: String): String = x
g(x: Any): Number = 1
h = f >> g",
        "h",
        "Function<String, Number>",
    );
    has_type(
        r"f(x: String): String = x
g(x: Any): Number = 1
h = g << f",
        "h",
        "Function<String, Number>",
    );
    rejects(
        r"f(x: Any): Any = x
g(x: String): Number = 1
h = f >> g",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn composed_functions_are_callable() {
    accepts(
        r"g(x: Number): Number = x + 1
h = g >> g
y = h(1)",
    );
}

// control structures (spec 6.4, 6.5)

#[test]
fn requires_bool_conditions() {
    rejects("x = if (1) { 2 } else { 3 }", ErrorCode::TypeMismatch);
}

#[test]
fn requires_matching_branch_types() {
    rejects(
        "x = if (true) { 2 } else { \"a\" }",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn types_a_conditional_as_its_branches() {
    has_type("f(c: Bool) = c ? 1 : 2", "f", "Function<Bool, Number>");
}

#[test]
fn requires_a_bool_condition_in_a_conditional() {
    rejects("x = 1 ? 2 : 3", ErrorCode::TypeMismatch);
}

#[test]
fn requires_matching_branch_types_in_a_conditional() {
    rejects("x = true ? 2 : \"a\"", ErrorCode::TypeMismatch);
}

#[test]
fn propagates_an_expected_union_into_both_branches_of_a_conditional() {
    accepts("f(c: Bool): String | Null = c ? \"a\" : null");
}

#[test]
fn lets_a_context_typed_branch_of_a_conditional_take_the_others_type() {
    has_type(
        "f(c: Bool) = c ? fail({code: 1, message: \"x\"}) : 1",
        "f",
        "Function<Bool, Number>",
    );
}

#[test]
fn types_for_over_arrays_as_map() {
    has_type(
        "f(xs: Array<String>) = for (x : xs) { concat(\"item:\", x) }",
        "f",
        "Function<Array<String>, Array<String>>",
    );
}

#[test]
fn types_void_bodied_for_as_for_each() {
    has_type(
        "f(xs: Array<String>) = for (x : xs) {}",
        "f",
        "Function<Array<String>, Void>",
    );
}

#[test]
fn types_do_blocks_by_the_last_statement() {
    has_type(
        r"f() = do {
  a = 1
  a + 1
}",
        "f",
        "Function<Number>",
    );
}

#[test]
fn types_empty_blocks_as_void() {
    has_type("f() = do {}", "f", "Function<Void>");
}

// union types (spec 4.2, 4.4)

#[test]
fn reduces_a_union_to_its_canonical_form() {
    has_type(
        "f(x: Null | String): Null | String = x",
        "f",
        "Function<String | Null, String | Null>",
    );
    has_type(
        "f(x: String | String): String = x",
        "f",
        "Function<String, String>",
    );
    has_type("f(x: Any | Null): Any = x", "f", "Function<Any, Any>");
}

#[test]
fn accepts_a_member_where_the_union_is_required() {
    accepts("f(): String | Null = \"a\"\ng(): String | Null = null");
}

#[test]
fn rejects_the_union_where_a_member_is_required() {
    rejects("f(x: String | Null): String = x", ErrorCode::TypeMismatch);
}

#[test]
fn lets_a_container_of_narrower_elements_stand_where_wider_ones_are_wanted() {
    accepts(
        r"show(xs: Array<Any>): String = to_json(xs)
h(): String = do {
  ns: Array<Number> = [1, 2]
  show(ns)
}",
    );
    accepts(
        r"es(): Array<Environment> = [#local]
n(rs: Array<Runnable>): Number = size(rs)
g(): Number = n(es())",
    );
    accepts(
        r#"m(): Map<String, String> = {"a": "x"}
f(x: Map<String, String | Null>): Number = 1
g(): Number = f(m())"#,
    );
    accepts(
        r#"h(): AsyncHandle<String> = async "x"
f(x: AsyncHandle<String | Null>): Number = 1
g(): Number = f(h())"#,
    );
}

#[test]
fn widens_the_field_types_of_a_record_and_keeps_its_fields() {
    accepts(
        r#"r(): Record<a: String> = {a: "x"}
f(x: Record<a: String | Null>): Number = 1
g(): Number = f(r())"#,
    );
    rejects(
        r#"r(): Record<a: String, b: Number> = {a: "x", b: 1}
f(x: Record<a: String>): Number = 1
g(): Number = f(r())"#,
        ErrorCode::TypeMismatch,
    );
    rejects(
        r#"r(): Record<a: String> = {a: "x"}
f(x: Record<a?: String>): Number = 1
g(): Number = f(r())"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn lets_a_function_that_takes_more_or_returns_less_stand_in() {
    accepts(
        r#"p(n: Number): String = "x"
apply(g: Function<Number, String | Null>): Number = 1
f(): Number = apply(p)"#,
    );
    accepts(
        r#"p(x: Any): String = "x"
apply(g: Function<String, String>): Number = 1
f(): Number = apply(p)"#,
    );
    rejects(
        r"p(x: String): String = x
apply(g: Function<Any, String>): Number = 1
f(): Number = apply(p)",
        ErrorCode::TypeMismatch,
    );
    rejects(
        r"p(n: Number): String | Null = null
apply(g: Function<Number, String>): Number = 1
f(): Number = apply(p)",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn does_not_let_a_void_result_stand_for_a_value() {
    rejects(
        r#"p(n: Number): Void = log("x")
apply(g: Function<Number, Any>): Number = 1
f(): Number = apply(p)"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn lets_a_function_argument_take_more_than_its_variable() {
    accepts("show(x: Any): Void = log(to_json(x))\nf(): Void = for_each([\"a\"], show)");
    accepts("f(xs: Array<String>): Array<Number> = map(xs, \\(x: Any) -> 1)");
    accepts(
        "p(x: String | Null): Bool = true\nf(xs: Array<String>): Array<String> = filter(xs, p)",
    );
    rejects(
        "p(n: Number): Void = log(\"x\")\nf(xs: Array<String>): Void = for_each(xs, p)",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn keeps_the_variable_at_what_the_other_arguments_say_not_at_the_wider() {
    has_type(
        "p(x: Any): Bool = true\nf(xs: Array<String>) = filter(xs, p)",
        "f",
        "Function<Array<String>, Array<String>>",
    );
    has_type(
        "p(x: Any): Bool = true\nf(xs: Array<String>) = find(xs, p)",
        "f",
        "Function<Array<String>, String | Null>",
    );
}

#[test]
fn does_not_depend_on_whether_the_function_argument_comes_first() {
    accepts(
        r"show(x: Any): Void = log(to_json(x))
a<T>(g: Function<T, Void>, xs: Array<T>): Array<T> = xs
f(xs: Array<String>): Array<String> = a(show, xs)",
    );
    rejects(
        r#"p(n: Number): Void = log("x")
a<T>(g: Function<T, Void>, xs: Array<T>): Array<T> = xs
f(xs: Array<String>): Array<String> = a(p, xs)"#,
        ErrorCode::TypeMismatch,
    );
    rejects(
        r#"p(n: Number): Void = log("x")
b<T>(xs: Array<T>, g: Function<T, Void>): Array<T> = xs
f(xs: Array<String>): Array<String> = b(xs, p)"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn takes_the_greatest_type_the_function_arguments_all_take_where_nothing() {
    accepts(
        r#"p(x: String): Bool = true
c<T>(g: Function<T, Bool>, h: Function<T, Bool>): Number = 1
f(): Number = c(p, \(x) -> x == "a")"#,
    );
    accepts(
        "c<T>(g: Function<T, Bool>, h: Function<T, Bool>): Number = 1\nf(a: Function<Number | String, Bool>, b: Function<String, Bool>): Number = c(a, b)",
    );
    rejects(
        "c<T>(g: Function<T, Bool>, h: Function<T, Bool>): Number = 1\nf(a: Function<Number, Bool>, b: Function<String, Bool>): Number = c(a, b)",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn still_matches_value_arguments_exactly() {
    rejects(
        "f(names: Array<String>) = append(names, null)",
        ErrorCode::TypeMismatch,
    );
    has_type(
        "f(a: Array<String>, b: Array<Any>) = concat_array(a, b)",
        "f",
        "Function<Array<String>, Array<Any>, Array<Any>>",
    );
    has_type(
        "f(a: Array<String>, b: Array<Any>) = concat_array(b, a)",
        "f",
        "Function<Array<String>, Array<Any>, Array<Any>>",
    );
    accepts("f(xs: Array<String>): String | Null = reduce(xs, null, \\(acc, x) -> x)");
}

#[test]
fn types_branches_of_conforming_types_at_the_wider_in_either_order() {
    has_type(
        r#"n(): Array<String> = ["a"]
w(): Array<String | Null> = [null]
f(c: Bool) = c ? n() : w()"#,
        "f",
        "Function<Bool, Array<String | Null>>",
    );
    has_type(
        r#"n(): Array<String> = ["a"]
w(): Array<String | Null> = [null]
f(c: Bool) = c ? w() : n()"#,
        "f",
        "Function<Bool, Array<String | Null>>",
    );
    has_type(
        "f(c: Bool) = if (c) { #alpine:3.20 } else { #alpine:3.20{memory: \"1g\"} }",
        "f",
        "Function<Bool, Runnable>",
    );
}

#[test]
fn lifts_the_union_through_a_constructor_and_not_the_other_way() {
    accepts("f(xs: Array<String>): Array<String | Null> = xs");
    rejects(
        "f(xs: Array<String | Null>): Array<String> = xs",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn checks_a_literal_element_wise_against_a_union_element_type() {
    accepts("xs: Array<String | Null> = [\"a\", null]");
}

#[test]
fn checks_an_object_literal_against_the_one_record_or_map_member_of_a_union() {
    accepts("f(): Record<a: Number, b?: String> | Null = {a: 1}");
    accepts("f(): Map<String, Number> | Null = {a: 1, b: 2}");
    accepts(
        r#"type A = Record<x: Number, y: String>
f(c: Bool): A | Null = do {
  if (c) {
    { x: 5, y: "hello" }
  }
}"#,
    );
    rejects(
        "f(): Record<a: Number> | Null = {a: \"x\"}",
        ErrorCode::TypeMismatch,
    );
    rejects(
        "f(): Record<a: Number> | Null = {a: 1, b: 2}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn infers_an_object_literal_against_a_union_with_no_single_object_member() {
    accepts("f(): Record<a: Number> | Record<b: String> = {b: \"x\"}");
    rejects("f(): String | Null = {a: 1}", ErrorCode::TypeMismatch);
}

#[test]
fn propagates_an_expected_union_into_both_branches_of_an_if() {
    accepts("f(c: Bool): String | Null = if (c) { \"a\" } else { null }");
}

#[test]
fn still_refuses_to_infer_a_union_from_differing_branches() {
    rejects(
        "f(c: Bool) = if (c) { \"a\" } else { 1 }",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn compares_a_union_with_one_of_its_members() {
    accepts("f(x: String | Null): Bool = x == null");
    rejects(
        "f(x: String | Null): Bool = x == 1",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn refuses_to_interpolate_a_union_that_may_be_absent() {
    rejects(
        "f(x: String | Null): String = \"v=#{x}\"",
        ErrorCode::TypeBound,
    );
}

#[test]
fn refuses_to_string_of_a_union_that_may_be_absent() {
    rejects(
        "f(x: String | Null): String = to_string(x)",
        ErrorCode::TypeBound,
    );
}

#[test]
fn interpolates_a_union_all_of_whose_members_are_stringifiable() {
    accepts("f(x: String | Number): String = \"v=#{x}\"");
}

#[test]
fn rejects_a_member_that_is_not_a_data_type() {
    rejects(
        "f(x: Function<Number, Number> | Null): Number = 1",
        ErrorCode::TypeIllformed,
    );
    rejects(
        "f(x: AsyncHandle<Number> | Null): Number = 1",
        ErrorCode::TypeIllformed,
    );
    rejects("f(x: Void | Null): Number = 1", ErrorCode::TypeIllformed);
}

#[test]
fn determines_a_union_from_the_expected_type() {
    accepts("g(): Array<String | Number> = append([1], \"a\")");
    rejects("g() = append([1], \"a\")", ErrorCode::TypeMismatch);
}

#[test]
fn accepts_a_mixed_variadic_where_the_union_is_written_down() {
    accepts("f(...xs: Array<String | Number>): Number = size(xs)\ng(): Number = f(1, \"a\")");
    rejects(
        "f(...xs: Array<Number>): Number = size(xs)\ng(): Number = f(1, \"a\")",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn casts_to_a_union() {
    accepts("f(v: Any): String | Null = cast(v)");
}

#[test]
fn instantiates_a_union_return_type_from_an_argument() {
    has_type(
        "f(xs: Array<String>) = find(xs, \\(s: String) -> true)",
        "f",
        "Function<Array<String>, String | Null>",
    );
}

#[test]
fn rejects_an_instantiation_whose_result_would_be_ill_formed() {
    rejects(
        "f(fs: Array<Function<Number, Number>>) = find(fs, \\(g: Function<Number, Number>) -> true)",
        ErrorCode::TypeIllformed,
    );
}

// case expressions (spec 6.4)

#[test]
fn types_a_case_by_its_arm_bodies() {
    has_type(
        r#"f(x: String) = case (x) {
  "a" -> 1
  else -> 2
}"#,
        "f",
        "Function<String, Number>",
    );
}

#[test]
fn types_the_condition_form_by_its_arm_bodies() {
    has_type(
        r#"f(n: Number) = case {
  n > 1 -> "big"
  else -> "small"
}"#,
        "f",
        "Function<Number, String>",
    );
}

#[test]
fn requires_an_else_arm() {
    rejects(
        r#"f(x: String) = case (x) {
  "a" -> 1
}"#,
        ErrorCode::SyntaxCaseElse,
    );
}

#[test]
fn requires_the_else_arm_to_be_last() {
    rejects(
        r#"f(x: String) = case (x) {
  else -> 1
  "a" -> 2
}"#,
        ErrorCode::SyntaxCaseElse,
    );
}

#[test]
fn requires_arm_heads_to_have_the_scrutinee_type() {
    rejects(
        r"f(x: String) = case (x) {
  1 -> 1
  else -> 2
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn requires_the_condition_forms_heads_to_be_bool() {
    rejects(
        r"f(x: String) = case {
  x -> 1
  else -> 2
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn requires_the_arm_bodies_to_agree() {
    rejects(
        r#"f(x: String) = case (x) {
  "a" -> 1
  else -> "z"
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_scrutinee_that_cannot_be_compared() {
    rejects(
        r#"f(x: Any) = case (x) {
  "a" -> 1
  else -> 2
}"#,
        ErrorCode::TypeBound,
    );
}

#[test]
fn rejects_a_literal_head_an_earlier_arm_already_matches() {
    rejects(
        r#"f(x: String) = case (x) {
  "a" -> 1
  "b", "a" -> 2
  else -> 3
}"#,
        ErrorCode::TypeCaseDuplicate,
    );
}

#[test]
fn allows_equal_heads_that_are_not_literals() {
    accepts(
        r#"k = "a"
f(x: String) = case (x) {
  k -> 1
  k -> 2
  else -> 3
}"#,
    );
}

#[test]
fn takes_the_arm_type_from_any_arm_that_infers_on_its_own() {
    has_type(
        r#"f(x: String): String = case (x) {
  "a" -> fail({ code: 1, message: "no" })
  else -> "z"
}"#,
        "f",
        "Function<String, String>",
    );
}

#[test]
fn checks_every_arm_against_an_expected_type() {
    rejects(
        r#"f(x: String): String = case (x) {
  "a" -> "y"
  else -> 2
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn narrows_a_union_scrutinee_in_each_arm() {
    has_type(
        r#"f(x: Number | String | Null): String = case (x) {
  Null -> "none"
  Number -> to_string(x)
  else -> x
}"#,
        "f",
        "Function<Number | String | Null, String>",
    );
}

#[test]
fn narrows_the_else_arm_by_subtracting_the_matched_members() {
    accepts(
        r#"f(x: String | Null): String = case (x) {
  Null -> "none"
  else -> x
}"#,
    );
}

#[test]
fn subtracts_null_for_a_null_value_head_too() {
    accepts(
        r#"f(x: String | Null): String = case (x) {
  null -> "none"
  else -> x
}"#,
    );
}

#[test]
fn does_not_subtract_for_a_value_head_that_does_not_exhaust_its_member() {
    rejects(
        r#"f(x: String | Null): String = case (x) {
  "a" -> "none"
  else -> x
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn does_not_narrow_a_scrutinee_that_is_not_a_plain_name() {
    rejects(
        r#"g(): String | Null = null
f(): String = case (g()) {
  Null -> "none"
  else -> g()
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn keeps_the_narrowing_inside_the_arm() {
    rejects(
        r#"f(x: String | Null): String = do {
  y = case (x) {
    Null -> "none"
    else -> x
  }
  x
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn dispatches_on_the_type_of_an_any_scrutinee() {
    has_type(
        r#"f(v: Any): String = case (v) {
  String -> v
  Array<String> -> join(v, ",")
  else -> to_json(v)
}"#,
        "f",
        "Function<Any, String>",
    );
}

#[test]
fn leaves_an_any_scrutinee_any_in_the_else_arm() {
    rejects(
        r#"f(v: Any): String = case (v) {
  Number -> "n"
  else -> v
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_type_head_that_is_not_a_member_of_the_union() {
    rejects(
        r"f(x: String | Null): Number = case (x) {
  Number -> 1
  else -> 2
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_type_head_on_a_scrutinee_that_is_neither_a_union_nor_any() {
    rejects(
        r"f(x: Number): Number = case (x) {
  Number -> 1
  else -> 2
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_type_head_that_is_not_a_data_type() {
    rejects(
        r"f(v: Any): Number = case (v) {
  Function<Number> -> 1
  else -> 2
}",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn rejects_a_type_head_in_the_condition_form() {
    rejects(
        r"f(): Number = case {
  String -> 1
  else -> 2
}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_type_head_an_earlier_arm_already_matches() {
    rejects(
        r"f(x: String | Null): Number = case (x) {
  Null -> 1
  Null -> 2
  else -> 3
}",
        ErrorCode::TypeCaseDuplicate,
    );
}

#[test]
fn does_not_require_a_comparable_scrutinee_when_every_head_is_a_type() {
    accepts(
        r"f(x: Map<String, Any> | Null): Number = case (x) {
  Null -> 0
  else -> 1
}",
    );
}

// local binding annotations (spec 6.5)

#[test]
fn takes_the_annotation_as_the_declared_type() {
    has_type(
        r"f() = do {
  x: Any = 1
  x
}",
        "f",
        "Function<Any>",
    );
}

#[test]
fn checks_the_right_hand_side_against_the_annotation() {
    rejects(
        r#"f() = do {
  x: Number = "a"
  x
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn gives_an_expected_type_to_an_expression_that_needs_one() {
    accepts(
        r"f(v: Any): String = do {
  s: String = cast(v)
  s
}",
    );
}

#[test]
fn gives_a_union_to_a_binding_whose_right_hand_side_does_not_determine_it() {
    accepts(
        r#"f(): String = do {
  p: String | Null = null
  case (p) {
    Null -> "n"
    else -> p
  }
}"#,
    );
}

#[test]
fn checks_an_annotated_last_statement_against_what_the_block_owes() {
    rejects(
        r#"f(): Number = do {
  x: String = "a"
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_void_annotation() {
    rejects(
        r"f(): Number = do {
  x: Void = 1
  2
}",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn keeps_the_rule_on_the_declared_type() {
    accepts(
        r#"f(): Number = do {
  p!!: String = "s"
  length(p)
}"#,
    );
    rejects(
        r"f(): Number = do {
  p!!: Number = 1
  p
}",
        ErrorCode::TypeSecretNonString,
    );
}

#[test]
fn resolves_a_named_type_in_the_annotation() {
    accepts(
        r#"type Name = String
f(): Name = do {
  x: Name = "a"
  x
}"#,
    );
    rejects(
        r"f(): Number = do {
  x: Nope = 1
  1
}",
        ErrorCode::NameUndefined,
    );
}

// if without else (spec 6.4)

#[test]
fn types_it_as_the_blocks_type_or_null() {
    has_type(
        "f(c: Bool) = if (c) { \"a\" }",
        "f",
        "Function<Bool, String | Null>",
    );
}

#[test]
fn keeps_a_block_that_already_admits_null_as_it_is() {
    has_type(
        "f(c: Bool, x: String | Null) = if (c) { x }",
        "f",
        "Function<Bool, String | Null, String | Null>",
    );
}

#[test]
fn types_it_as_void_for_a_void_block() {
    has_type(
        "f(c: Bool) = if (c) { log(\"x\") }",
        "f",
        "Function<Bool, Void>",
    );
}

#[test]
fn checks_the_block_against_an_expected_type_that_admits_null() {
    accepts("f(c: Bool): String | Null = if (c) { \"a\" }");
}

#[test]
fn rejects_an_expected_type_that_does_not_admit_null() {
    rejects(
        "f(c: Bool): String = if (c) { \"a\" }",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn ends_a_void_function() {
    accepts(
        r#"f(c: Bool): Void = do {
  log("a")
  if (c) { log("x") }
}"#,
    );
}

#[test]
fn lets_a_context_typed_block_stand_as_a_statement() {
    accepts(
        r#"f(c: Bool): Number = do {
  if (c) { fail({code: 1, message: "x"}) }
  1
}"#,
    );
}

#[test]
fn accepts_a_block_of_any_type_when_the_value_is_discarded() {
    accepts(
        r"f(c: Bool): Number = do {
  if (c) { \(x: Number) -> x }
  1
}",
    );
}

#[test]
fn rejects_a_block_that_is_not_a_data_type_where_the_value_is_used() {
    rejects(
        "f(c: Bool) = if (c) { \\(x: Number) -> x }",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn still_requires_a_bool_condition() {
    rejects("f(n: Number) = if (n) { 1 }", ErrorCode::TypeMismatch);
}

#[test]
fn leaves_no_return_to_write() {
    rejects(
        r#"f(c: Bool): String = do {
  if (c) { return "a" }
  "b"
}"#,
        ErrorCode::SyntaxUnexpectedToken,
    );
}

#[test]
fn is_typed_as_the_if_with_else_null_it_is_sugar_for() {
    has_type(
        "f(c: Bool) = if (c) { \"a\" }",
        "f",
        "Function<Bool, String | Null>",
    );
    has_type(
        "f(c: Bool) = if (c) { \"a\" } else { null }",
        "f",
        "Function<Bool, String | Null>",
    );
}

// join with Null (spec 4.3)

#[test]
fn joins_an_if_whose_else_is_null() {
    has_type(
        "f(c: Bool) = if (c) { 1 } else { null }",
        "f",
        "Function<Bool, Number | Null>",
    );
}

#[test]
fn joins_an_if_whose_then_is_null() {
    has_type(
        "f(c: Bool) = if (c) { null } else { \"a\" }",
        "f",
        "Function<Bool, String | Null>",
    );
}

#[test]
fn joins_a_conditional_expression() {
    has_type(
        "f(c: Bool) = c ? \"a\" : null",
        "f",
        "Function<Bool, String | Null>",
    );
}

#[test]
fn joins_the_arms_of_a_case_wherever_the_null_arm_is() {
    has_type(
        r#"f(s: String) = case (s) {
  "a" -> 1
  "b" -> null
  else -> 2
}"#,
        "f",
        "Function<String, Number | Null>",
    );
    has_type(
        r#"f(n: Number) = case {
  n > 0 -> null
  else -> "x"
}"#,
        "f",
        "Function<Number, String | Null>",
    );
}

#[test]
fn joins_the_body_and_the_catch_block_of_a_try() {
    has_type(
        "f() = try { $[#local]{echo hi} } catch (e) { null }",
        "f",
        "Function<String | Null>",
    );
}

#[test]
fn keeps_a_type_that_already_admits_null() {
    has_type(
        "f(c: Bool) = if (c) { find_env(\"A\") } else { null }",
        "f",
        "Function<Bool, String | Null>",
    );
}

#[test]
fn is_absorbed_by_any() {
    has_type(
        "f(c: Bool, x: Any) = if (c) { x } else { null }",
        "f",
        "Function<Bool, Any, Any>",
    );
}

#[test]
fn types_branches_that_are_all_null_as_null() {
    has_type("f(c: Bool) = c ? null : null", "f", "Function<Bool, Null>");
}

#[test]
fn still_lets_a_context_typed_branch_take_the_type_of_the_others() {
    has_type(
        "f(c: Bool) = if (c) { null } else { fail(error(2, \"x\")) }",
        "f",
        "Function<Bool, Null>",
    );
    has_type(
        "f(c: Bool) = if (c) { fail(error(2, \"x\")) } else { null }",
        "f",
        "Function<Bool, Null>",
    );
    has_type(
        r#"f(c: Bool, s: String) = case (s) {
  "a" -> null
  "b" -> 1
  else -> fail(error(2, "x"))
}"#,
        "f",
        "Function<Bool, String, Number | Null>",
    );
}

#[test]
fn rejects_branches_whose_types_differ_otherwise() {
    rejects(
        "f(c: Bool) = if (c) { 1 } else { \"a\" }",
        ErrorCode::TypeMismatch,
    );
    rejects("f(c: Bool) = c ? 1 : \"a\"", ErrorCode::TypeMismatch);
    rejects(
        r#"f(s: String) = case (s) {
  "a" -> 1
  "b" -> null
  else -> "x"
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_a_join_whose_other_branch_is_not_a_data_type() {
    rejects(
        "f(c: Bool) = c ? \\(x: Number) -> x : null",
        ErrorCode::TypeIllformed,
    );
    rejects(
        "f(c: Bool) = if (c) { log(\"x\") } else { null }",
        ErrorCode::TypeIllformed,
    );
    rejects(
        r"f(c: Bool) = do {
  g = c ? \(x: Number) -> x : null
  2
}",
        ErrorCode::TypeIllformed,
    );
    rejects(
        r"f(c: Bool) = do {
  1
  if (c) { \(x: Number) -> x } else { null }
}",
        ErrorCode::TypeIllformed,
    );
}

#[test]
fn accepts_any_branch_type_when_the_value_is_discarded() {
    accepts(
        r"f(c: Bool): Number = do {
  if (c) { \(x: Number) -> x } else { null }
  1
}",
    );
    accepts(
        r"f(c: Bool): Number = do {
  c ? \(x: Number) -> x : null
  1
}",
    );
    accepts(
        r"f(c: Bool): Number = do {
  case {
    c -> \(x: Number) -> x
    else -> null
  }
  1
}",
    );
    accepts(
        r#"f(): Number = do {
  try { log("x") } catch (e) { null }
  1
}"#,
    );
}

#[test]
fn still_requires_discarded_branches_to_agree_otherwise() {
    rejects(
        r#"f(c: Bool): Number = do {
  if (c) { 1 } else { "a" }
  2
}"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn plays_no_part_under_an_expected_type() {
    accepts("f(c: Bool): String | Null = c ? \"a\" : null");
    rejects("f(c: Bool): Number = c ? 1 : null", ErrorCode::TypeMismatch);
}

#[test]
fn gives_a_union_that_has_to_be_narrowed_before_use() {
    rejects(
        "f(c: Bool): String = to_string(c ? \"a\" : null)",
        ErrorCode::TypeBound,
    );
}

// accessors (spec 6.8)

#[test]
fn types_record_field_access() {
    has_type("u = {name: \"a\"}\nn = u.name", "n", "String");
}

#[test]
fn rejects_unknown_record_fields() {
    rejects("u = {name: \"a\"}\nn = u.nope", ErrorCode::TypeAccess);
}

#[test]
fn rejects_dot_access_on_maps() {
    rejects(
        "m: Map<String, String> = {\"a\": \"x\"}\nv = m.a",
        ErrorCode::TypeAccess,
    );
}

#[test]
fn types_record_access_via_string_literal_index() {
    has_type(
        "h = {\"X-Api-Key\": \"secret\"}\nv = h[\"X-Api-Key\"]",
        "v",
        "String",
    );
}

#[test]
fn rejects_non_literal_record_indexes() {
    rejects(
        r#"u = {name: "a"}
k = "name"
v = u[k]"#,
        ErrorCode::TypeAccess,
    );
}

#[test]
fn types_array_indexing() {
    has_type("xs = [1, 2]\nv = xs[0]", "v", "Number");
}

#[test]
fn requires_number_indexes_for_arrays() {
    rejects("xs = [1, 2]\nv = xs[\"0\"]", ErrorCode::TypeAccess);
}

#[test]
fn requires_string_indexes_for_maps() {
    rejects(
        "m: Map<String, Number> = {\"a\": 1}\nv = m[0]",
        ErrorCode::TypeAccess,
    );
}

#[test]
fn keeps_a_mismatch_inside_an_index_expression_a_mismatch() {
    rejects("xs = [1, 2]\nv = xs[1 + \"a\"]", ErrorCode::TypeMismatch);
}

#[test]
fn types_map_indexing() {
    has_type(
        "m: Map<String, Number> = {\"a\": 1}\nv = m[\"a\"]",
        "v",
        "Number",
    );
}

// commands and environments (spec 6.6, 6.7)

#[test]
fn types_as_string() {
    has_type("v() = $[#local] git --version", "v", "Function<String>");
}

#[test]
fn types_local_as_commandresult() {
    has_type(
        "v() = $*[#local] ls",
        "v",
        "Function<Record<code: Number, stderr: String, stdout: String>>",
    );
}

#[test]
fn accepts_environment_typed_command_environments() {
    accepts("b(env: Environment) = $[env] ls");
}

#[test]
fn rejects_non_environment_command_environments() {
    rejects("b(e: Number) = $[e] ls", ErrorCode::TypeCommandEnv);
}

#[test]
fn accepts_environment_constructors() {
    accepts(
        r#"e1 = #local
e2 = #alpine:3.12{memory: "4g"}
e3 = #./infra/Dockerfile(context = ".")
e4 = #alpine:3.12"#,
    );
}

#[test]
fn rejects_the_removed_docker_form() {
    rejects("e = #docker(\"alpine:3.20\")", ErrorCode::TypeEnvConstruct);
    rejects(
        "e = #docker(dockerfile = \"D\")",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn reads_docker_as_the_image_docker() {
    accepts("e = #docker\nf = #docker:27-cli{memory: \"1g\"}");
}

#[test]
fn rejects_unknown_docker_options() {
    rejects("e = #a{nope: 1}", ErrorCode::TypeEnvConstruct);
}

#[test]
fn rejects_positional_arguments_to_a_head() {
    rejects("e = #remote(\"h\")", ErrorCode::TypeEnvConstruct);
}

#[test]
fn rejects_an_argument_list_on_local() {
    rejects("e = #local()", ErrorCode::TypeEnvConstruct);
    rejects("e = #local(memory = \"1g\")", ErrorCode::TypeEnvConstruct);
}

#[test]
fn accepts_a_recipe_head_with_its_image_options() {
    accepts(
        "e = #./infra/Dockerfile(context = \".\", build_args = {\"V\": \"1\"}, platform = \"linux/amd64\"){memory: \"1g\"}",
    );
}

#[test]
fn rejects_recipe_options_on_a_registry_reference() {
    rejects(
        "e = #alpine:3.20(context = \".\")",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.20(build_args = {\"V\": \"1\"})",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn types_head_and_runnable_as_runnable() {
    has_type("v = #alpine:3.12{memory: \"1g\"}", "v", "Runnable");
    has_type(
        "v = runnable(#alpine:3.12, memory = \"1g\")",
        "v",
        "Runnable",
    );
}

#[test]
fn lets_an_environment_stand_where_a_runnable_is_expected() {
    accepts(
        r#"f(e: Runnable): String = $[e] ls
g(): String = f(#alpine:3.12)
h(): String = f(#alpine:3.12{memory: "1g"})"#,
    );
}

#[test]
fn takes_an_environment_only_so_options_are_given_once() {
    rejects(
        "r = #alpine:3.12{memory: \"1g\"}\nx = runnable(r, user = \"app\")",
        ErrorCode::TypeMismatch,
    );
    rejects(
        "f(e: Environment): Environment = e\nx = f(#alpine:3.12{memory: \"1g\"})",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn rejects_run_options_in_a_heads_parentheses() {
    rejects(
        "e = #alpine:3.20(memory = \"1g\")",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn accepts_base_mount_and_base_access_as_a_mode_or_a_table() {
    accepts("e = #alpine:3.12{base_mount: \"/src\", base_access: \"ro\"}");
    accepts("e = #alpine:3.12{base_access: {\".\": \"ro\", \"dist\": \"rw\", \".env\": \"none\"}}");
    accepts("f(--m: String = \"ro\"): Runnable = runnable(#alpine:3.12, base_access = m)");
}

#[test]
fn rejects_a_base_mount_that_is_not_an_absolute_normalized_path_inside_the() {
    rejects(
        "e = #alpine:3.12{base_mount: \"src\"}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_mount: \"/\"}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_mount: \"/src/\"}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_mount: \"/a/../b\"}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_mount: \"/proc/x\"}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_mount: \"/a,b\"}",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_a_base_access_that_gives_no_mode_or_a_table_without_or_with_a() {
    rejects(
        "e = #alpine:3.12{base_access: \"readonly\"}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_access: {\"dist\": \"rw\"}}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_access: {\".\": \"ro\", \"../x\": \"rw\"}}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_access: {\".\": \"ro\", \"/etc\": \"rw\"}}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = #alpine:3.12{base_access: {\".\": \"ro\", \"./dist\": \"rw\"}}",
        ErrorCode::TypeEnvConstruct,
    );
    rejects("e = #alpine:3.12{base_access: 1}", ErrorCode::TypeMismatch);
}

#[test]
fn rejects_a_base_mount_given_with_base_access_none_which_mounts_nothing() {
    rejects(
        "e = #alpine:3.12{base_access: \"none\", base_mount: \"/src\"}",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_image_options_given_to_runnable() {
    rejects(
        "e = runnable(#alpine:3.20, platform = \"linux/amd64\")",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "e = runnable(#alpine:3.20, image = \"node:24\")",
        ErrorCode::TypeEnvConstruct,
    );
    rejects("e = #./D{context: \".\"}", ErrorCode::TypeEnvConstruct);
}

#[test]
fn rejects_a_positional_run_option() {
    rejects(
        "e = runnable(#alpine:3.20, \"x\")",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_run_options_on_local() {
    rejects("e = #local{memory: \"1g\"}", ErrorCode::TypeEnvConstruct);
    rejects(
        "e = runnable(#local, memory = \"1g\")",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn no_longer_calls_an_environment_value() {
    rejects(
        "e = #alpine:3.20\nf = e(memory = \"1g\")",
        ErrorCode::TypeCall,
    );
}

#[test]
fn accepts_a_literal_platform_on_a_head() {
    accepts("e = #alpine:3.20(platform = \"linux/arm64\")");
}

#[test]
fn rejects_a_platform_that_is_not_a_literal() {
    rejects(
        "p = \"linux/arm64\"\ne = #alpine:3.20(platform = p)",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "p = \"arm64\"\ne = #alpine:3.20(platform = \"linux/#{p}\")",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_a_build_argument_that_is_not_a_literal() {
    rejects(
        "v = \"1\"\ne = #./D(build_args = {\"V\": v})",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn accepts_a_registry_reference_without_a_tag() {
    accepts("e = #alpine");
    accepts("e = #rancher/cowsay");
}

#[test]
fn rejects_giving_both_an_image_reference_and_a_recipe() {
    rejects(
        "e = #alpine:3.20{dockerfile: \"D\"}",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_a_recipe_path_escaping_the_module_tree() {
    rejects("e = #./../D", ErrorCode::TypeEnvConstruct);
}

#[test]
fn rejects_a_non_literal_context() {
    rejects(
        "p = \".\"\ne = #./D(context = p)",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn accepts_the_container_options_of_10_2() {
    accepts(
        "e = #alpine:3.20{cpus: 2, ulimits: [\"nofile=1024:1024\"], env: {\"CI\": \"1\"}, init: true, tmpfs: [\"/tmp\"], publish: [\"8080:80\"], volumes: [\"c:/cache\"]}",
    );
}

#[test]
fn accepts_null_for_a_container_option_and_in_the_elements_of_a_list_or() {
    accepts(
        "f(--u: String | Null = null): Runnable = #a:1{user: u, env: {\"A\": u, \"B\": \"\"}, tmpfs: [u], init: null, cpus: null}",
    );
}

#[test]
fn accepts_a_list_or_table_of_strings_that_is_not_a_literal() {
    accepts(
        r#"xs: Array<String> = ["/tmp"]
m: Map<String, String> = {"A": "1"}
mk(): Map<String, String> = m
e = #a:1{tmpfs: xs, env: mk(), volumes: xs, add_hosts: m}"#,
    );
}

#[test]
fn still_rejects_a_list_of_anything_but_strings() {
    rejects(
        "xs: Array<Number> = [1]\ne = #a:1{tmpfs: xs}",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn accepts_build_arguments_on_a_recipe() {
    accepts("e = #./D(build_args = {\"VERSION\": \"1.2.3\"})");
}

#[test]
fn rejects_build_arguments_that_are_not_literals_since_they_decide_the() {
    rejects(
        "v = \"1.2.3\"\ne = #./D(build_args = {\"VERSION\": v})",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "v = \"1.2.3\"\ne = #./D(build_args = {\"VERSION\": \"#{v}\"})",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn accepts_the_inputs_of_a_recipe() {
    accepts("e = #./D(inputs = [\"package.json\", \"src\"])");
    accepts("e = #./D(inputs = [])");
}

#[test]
fn rejects_inputs_that_are_not_literals_or_that_lead_out_of_the_context() {
    rejects(
        "v = \"a\"\ne = #./D(inputs = [v])",
        ErrorCode::TypeEnvConstruct,
    );
    rejects(
        "v = [\"a\"]\ne = #./D(inputs = v)",
        ErrorCode::TypeEnvConstruct,
    );
    rejects("e = #./D(inputs = [\"\"])", ErrorCode::TypeEnvConstruct);
    rejects("e = #./D(inputs = [\"../a\"])", ErrorCode::TypeEnvConstruct);
    rejects("e = #./D(inputs = [\"/a\"])", ErrorCode::TypeEnvConstruct);
}

#[test]
fn rejects_inputs_on_a_registry_reference() {
    rejects(
        "e = #alpine:3.20(inputs = [\"a\"])",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_build_arguments_on_a_registry_reference() {
    rejects(
        "e = #alpine:3.20(build_args = {\"V\": \"1\"})",
        ErrorCode::TypeEnvConstruct,
    );
}

#[test]
fn rejects_a_container_option_of_the_wrong_type() {
    rejects("e = #alpine:3.20{tmpfs: \"/tmp\"}", ErrorCode::TypeMismatch);
}

#[test]
fn rejects_interpolating_non_stringifiable_values() {
    rejects("u = {a: 1}\ns = \"v=#{u}\"", ErrorCode::TypeBound);
}

// command imports and exports (spec ch. 5)

#[test]
fn dispatches_an_imported_command_word() {
    accepts_files(&[
        (
            "main.lask",
            r#"import command { "go", "npm" } from "./tools.lask"
t(): String = $ go test ./...
w(): String = $ npm ci"#,
        ),
        TOOLS,
    ]);
}

#[test]
fn keeps_the_words_of_one_imported_declaration_on_one_environment() {
    accepts_files(&[
        (
            "main.lask",
            "import command { \"go\", \"gofmt\" } from \"./tools.lask\"\nv(): String = $ gofmt -l . && go vet",
        ),
        TOOLS,
    ]);
}

#[test]
fn brings_in_only_the_words_it_names() {
    rejects_files(
        &[
            (
                "main.lask",
                "import command { \"go\" } from \"./tools.lask\"\nv(): String = $ npm ci",
            ),
            TOOLS,
        ],
        ErrorCode::TypeCommandNoEnv,
    );
}

#[test]
fn brings_in_no_command_word_through_a_namespace_import() {
    rejects_files(
        &[
            (
                "main.lask",
                "import * as t from \"./tools.lask\"\nv(): String = $ go vet",
            ),
            TOOLS,
        ],
        ErrorCode::TypeCommandNoEnv,
    );
}

#[test]
fn rejects_a_word_the_module_does_not_export() {
    rejects_files(
        &[
            (
                "main.lask",
                "import command { \"helper\" } from \"./tools.lask\"",
            ),
            TOOLS,
        ],
        ErrorCode::NameUndefined,
    );
    rejects_files(
        &[
            (
                "main.lask",
                "import command { \"cargo\" } from \"./tools.lask\"",
            ),
            TOOLS,
        ],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn does_not_export_a_word_the_module_itself_imported() {
    rejects_files(
        &[
            ("main.lask", "import command { \"go\" } from \"./mid.lask\""),
            (
                "mid.lask",
                "import command { \"go\" } from \"./tools.lask\"",
            ),
            TOOLS,
        ],
        ErrorCode::NameUndefined,
    );
}

#[test]
fn passes_a_word_on_through_a_re_export() {
    accepts_files(&[
        (
            "main.lask",
            "import command { \"go\" } from \"./mid.lask\"\nv(): String = $ go vet",
        ),
        (
            "mid.lask",
            "export command { \"go\" } from \"./tools.lask\"",
        ),
        TOOLS,
    ]);
}

#[test]
fn treats_one_declaration_reached_along_two_paths_as_one() {
    accepts_files(&[
        (
            "main.lask",
            r#"import command { "go" } from "./tools.lask"
import command { "go" } from "./mid.lask"
v(): String = $ go vet"#,
        ),
        (
            "mid.lask",
            "export command { \"go\" } from \"./tools.lask\"",
        ),
        TOOLS,
    ]);
}

#[test]
fn rejects_a_word_both_declared_and_imported() {
    rejects_files(
        &[
            (
                "main.lask",
                "import command { \"go\" } from \"./tools.lask\"\ncommand { \"go\" } on #golang:1.25",
            ),
            TOOLS,
        ],
        ErrorCode::TypeCommandDuplicate,
    );
}

#[test]
fn names_an_environment_through_a_namespace_member() {
    accepts_files(&[
        (
            "main.lask",
            r#"import * as t from "./tools.lask"
command { "node" } on t.node
v(): String = $ node -v"#,
        ),
        TOOLS,
    ]);
}

#[test]
fn names_an_environment_through_a_call_into_another_module() {
    accepts_files(&[
        (
            "main.lask",
            r#"import * as t from "./tools.lask"
command { "aws" } on t.mk(proxy = "direct")
v(): String = $ aws --version"#,
        ),
        TOOLS,
    ]);
}

// namespace members that a module re-exports (spec 5, 7.2)

#[test]
fn calls_a_re_exported_function_keyword_arguments_included() {
    has_type_files(
        &[
            (
                "main.lask",
                "import * as t from \"./tools.lask\"\nb(): Runnable = t.go(proxy = \"direct\")",
            ),
            REEXPORTS,
            LIB,
        ],
        "b",
        "Function<Runnable>",
    );
}

#[test]
fn reads_a_re_exported_value() {
    has_type_files(
        &[
            (
                "main.lask",
                "import * as t from \"./tools.lask\"\nv(): String = t.image",
            ),
            REEXPORTS,
            LIB,
        ],
        "v",
        "Function<String>",
    );
}

#[test]
fn follows_a_chain_of_re_exports() {
    has_type_files(
        &[
            (
                "main.lask",
                "import * as t from \"./outer.lask\"\nb(): Runnable = t.go(proxy = \"direct\")",
            ),
            ("outer.lask", "export { go } from \"./tools.lask\""),
            REEXPORTS,
            LIB,
        ],
        "b",
        "Function<Runnable>",
    );
}

#[test]
fn follows_a_re_export_that_renames() {
    has_type_files(
        &[
            (
                "main.lask",
                "import * as t from \"./tools.lask\"\nb(): Runnable = t.golang(proxy = \"direct\")",
            ),
            (
                "tools.lask",
                "export { go as golang } from \"./lib/go.lask\"",
            ),
            LIB,
        ],
        "b",
        "Function<Runnable>",
    );
}

#[test]
fn names_a_re_exported_type_through_the_namespace() {
    accepts_files(&[
        (
            "main.lask",
            "import * as t from \"./tools.lask\"\np: t.Pin = {image: t.image}",
        ),
        REEXPORTS,
        LIB,
    ]);
}

#[test]
fn backs_a_command_declaration_with_a_re_exported_function() {
    accepts_files(&[
        (
            "main.lask",
            r#"import * as t from "./tools.lask"
command { "go" } on t.go()
v(): String = $ go vet"#,
        ),
        REEXPORTS,
        LIB,
    ]);
}

#[test]
fn still_rejects_a_name_the_module_does_not_publish() {
    rejects_files(
        &[
            (
                "main.lask",
                "import * as t from \"./tools.lask\"\nv(): Number = t.hidden",
            ),
            ("tools.lask", "import { hidden } from \"./lib/go.lask\""),
            LIB,
        ],
        ErrorCode::NameUndefined,
    );
}

// async and errors (spec 6.3, 6.9)

#[test]
fn types_async_as_asynchandle() {
    has_type("f() = async 1", "f", "Function<AsyncHandle<Number>>");
}

#[test]
fn types_await_as_the_resolved_type() {
    has_type(
        r"f() = do {
  h = async 1
  await h
}",
        "f",
        "Function<Number>",
    );
}

#[test]
fn rejects_await_on_non_handles() {
    rejects("f() = await 1", ErrorCode::TypeMismatch);
}

#[test]
fn types_spawn_and_all() {
    has_type(
        "f() = all([async 1, async 2])",
        "f",
        "Function<Array<Number>>",
    );
}

#[test]
fn types_try_catch_with_matching_branches() {
    has_type(
        "f() = try { \"ok\" } catch (e) { e.message }",
        "f",
        "Function<String>",
    );
}

#[test]
fn gives_catch_variables_the_error_type() {
    has_type(
        "f() = try { 1 } catch (e) { e.code }",
        "f",
        "Function<Number>",
    );
}

#[test]
fn rejects_mismatched_catch_types() {
    rejects(
        "f() = try { 1 } catch (e) { \"x\" }",
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn types_try_finally_by_the_body() {
    has_type(
        "f() = try { 1 } finally { run(#local, \"true\") }",
        "f",
        "Function<Number>",
    );
}

// command declarations and dispatch (spec ch. 5, 10.9)

#[test]
fn takes_the_environment_from_the_command_word() {
    has_type(
        "command { \"go\" } on #golang:1.25\nv() = $ go test ./...",
        "v",
        "Function<String>",
    );
}

#[test]
fn accepts_a_top_level_binding_of_an_environment_expression() {
    has_type(
        r#"e = #golang:1.25
command { "go" } on e
v() = $ go test ./..."#,
        "v",
        "Function<String>",
    );
}

#[test]
fn lets_neutral_words_stand_alongside_a_declared_command() {
    has_type(
        "command { \"npm\" } on #node:20.20.2-alpine3.23\nv() = $ cd web && npm ci",
        "v",
        "Function<String>",
    );
}

#[test]
fn skips_assignment_words_before_the_command_word() {
    has_type(
        "command { \"npm\" } on #node:20.20.2-alpine3.23\nv() = $ FOO=1 npm ci",
        "v",
        "Function<String>",
    );
}

#[test]
fn rejects_a_command_string_that_names_no_declared_command() {
    rejects(
        "command { \"go\" } on #golang:1.25\nv() = $ npm ci",
        ErrorCode::TypeCommandNoEnv,
    );
}

#[test]
fn rejects_a_bare_command_with_no_declarations_at_all() {
    rejects("v() = $ echo hi", ErrorCode::TypeCommandNoEnv);
}

#[test]
fn rejects_a_command_word_that_cannot_be_determined_statically() {
    rejects(
        r#"command { "go" } on #golang:1.25
bin = "go"
v() = $ #{bin} test"#,
        ErrorCode::TypeCommandNoEnv,
    );
}

#[test]
fn rejects_a_command_string_that_could_not_be_segmented() {
    rejects(
        "command { \"go\" } on #golang:1.25\nv() = $ go test # it's",
        ErrorCode::TypeCommandNoEnv,
    );
}

#[test]
fn rejects_two_different_environments_in_one_command_string() {
    rejects(
        r#"command { "go" } on #golang:1.25
command { "npm" } on #node:20.20.2-alpine3.23
v() = $ go build && npm ci"#,
        ErrorCode::TypeCommandConflict,
    );
}

#[test]
fn treats_local_as_an_environment_like_any_other() {
    has_type(
        "command { \"ls\" } on #local\nv() = $ ls dist",
        "v",
        "Function<String>",
    );
    rejects(
        r#"command { "ls" } on #local
command { "go" } on #golang:1.25
v() = $ ls dist && go test"#,
        ErrorCode::TypeCommandConflict,
    );
}

#[test]
fn does_not_conflict_when_two_declarations_name_the_same_environment() {
    has_type(
        r#"command { "go" } on #golang:1.25
command { "gofmt" } on #golang:1.25
v() = $ gofmt -l . && go vet"#,
        "v",
        "Function<String>",
    );
}

#[test]
fn does_not_conflict_when_the_same_options_are_written_in_a_different_order() {
    has_type(
        r#"command { "go" } on #golang:1.25{cpus: 2, memory: "4g"}
command { "gofmt" } on #golang:1.25{memory: "4g", cpus: 2}
v() = $ gofmt -l . && go vet"#,
        "v",
        "Function<String>",
    );
}

#[test]
fn accepts_an_environment_whose_options_are_literal_lists_and_tables() {
    has_type(
        "command { \"go\" } on #golang:1.25{env: {\"CI\": \"1\"}, tmpfs: [\"/tmp\"]}\nv() = $ go vet",
        "v",
        "Function<String>",
    );
}

#[test]
fn accepts_an_environment_computed_from_other_values() {
    has_type(
        r#"d = "/tmp"
command { "go" } on #golang:1.25{tmpfs: [d]}
v() = $ go vet"#,
        "v",
        "Function<String>",
    );
}

#[test]
fn accepts_an_environment_produced_by_a_call() {
    has_type(
        r#"mk(--proxy: String = ""): Runnable = #golang:1.25{env: {"GOPROXY": proxy}}
command { "go" } on mk(proxy = "direct")
v() = $ go vet"#,
        "v",
        "Function<String>",
    );
}

#[test]
fn accepts_an_environment_that_reads_a_variable_of_the_process() {
    has_type(
        "command { \"go\" } on #golang:1.25{env: {\"GOPROXY\": get_env(\"GOPROXY\")}}\nv() = $ go vet",
        "v",
        "Function<String>",
    );
}

#[test]
fn rejects_an_environment_that_can_run_a_command() {
    rejects(
        r#"mk(): Runnable = do {
  proxy = $[#local] cat proxy
  #golang:1.25{env: {"GOPROXY": proxy}}
}
command { "go" } on mk()
v() = $ go vet"#,
        ErrorCode::TypeCommandEffect,
    );
}

#[test]
fn rejects_an_environment_that_reads_the_standard_input() {
    rejects(
        "command { \"go\" } on #golang:1.25{env: {\"IN\": stdin}}\nv() = $ go vet",
        ErrorCode::TypeCommandEffect,
    );
}

#[test]
fn rejects_an_environment_that_waits() {
    rejects(
        "command { \"go\" } on #golang:1.25{user: \"#{timeout(5, \\() -> \"1000\")}\"}\nv() = $ go vet",
        ErrorCode::TypeCommandEffect,
    );
}

#[test]
fn rejects_an_environment_that_touches_the_filesystem() {
    rejects(
        "command { \"go\" } on #golang:1.25{user: read_file(\"user\", #local)}\nv() = $ go vet",
        ErrorCode::TypeCommandEffect,
    );
}

#[test]
fn rejects_an_environment_that_dispatches_a_command_of_its_own_module() {
    rejects(
        r#"command { "ls" } on mk()
mk(): Environment = do {
  x = $ ls
  #alpine:3.22.2
}"#,
        ErrorCode::TypeCommandEffect,
    );
}

#[test]
fn rejects_an_environment_that_is_not_an_environment() {
    rejects(
        "command { \"go\" } on \"golang:1.25\"\nv() = $ go vet",
        ErrorCode::TypeCommandEnv,
    );
}

#[test]
fn leaves_an_explicit_environment_specification_alone() {
    has_type(
        "command { \"npm\" } on #node:20.20.2-alpine3.23\nv() = $[#local] npm ci",
        "v",
        "Function<String>",
    );
}

#[test]
fn agrees_on_two_declarations_naming_one_binding() {
    has_type(
        r#"box = #golang:1.25{env: {"HOME": get_env("HOME")}}
command { "go" } on box
command { "gofmt" } on box
v() = $ gofmt -l . && go vet"#,
        "v",
        "Function<String>",
    );
}

#[test]
fn agrees_on_the_words_of_one_declaration_whose_environment_is_a_call() {
    has_type(
        r#"mk(): Environment = #golang:1.25
command { "go", "gofmt" } on mk()
v() = $ gofmt -l . && go vet"#,
        "v",
        "Function<String>",
    );
}

#[test]
fn does_not_take_two_calls_for_one_environment() {
    rejects(
        r#"mk(): Environment = #golang:1.25
command { "go" } on mk()
command { "gofmt" } on mk()
v() = $ gofmt -l . && go vet"#,
        ErrorCode::TypeCommandConflict,
    );
}

#[test]
fn rejects_the_command_words_without_braces_saying_how_to_write_them() {
    rejects(
        "command \"go\" on #golang:1.25\nv() = $ go vet",
        ErrorCode::SyntaxUnexpectedToken,
    );
}

#[test]
fn rejects_a_name_that_could_never_be_a_command_word() {
    rejects(
        "command { \"my prog\" } on #local\nv() = $ ls",
        ErrorCode::TypeCommandName,
    );
}

#[test]
fn rejects_a_duplicate_command_word() {
    rejects(
        "command { \"go\", \"go\" } on #golang:1.25\nv() = $ go test",
        ErrorCode::TypeCommandDuplicate,
    );
}

// shell syntax of a command string (spec 6.6)

#[test]
fn rejects_a_region_left_open_whatever_gives_the_environment() {
    rejects(
        "v() = $[#local] echo \"unterminated",
        ErrorCode::TypeCommandSyntax,
    );
    rejects(
        "command { \"go\" } on #golang:1.25\nv() = $ go test \"unterminated",
        ErrorCode::TypeCommandSyntax,
    );
}

#[test]
fn rejects_an_operator_with_no_command_on_one_side() {
    rejects("v() = $[#local] make &&", ErrorCode::TypeCommandSyntax);
    rejects("v() = $[#local] | grep x", ErrorCode::TypeCommandSyntax);
    rejects("v() = $[#local] a ;; b", ErrorCode::TypeCommandSyntax);
}

#[test]
fn rejects_a_redirection_with_no_target_an_unmatched_and_an_empty_group() {
    rejects("v() = $[#local] cat >", ErrorCode::TypeCommandSyntax);
    rejects("v() = $[#local] echo a)", ErrorCode::TypeCommandSyntax);
    rejects("v() = $[#local] ( )", ErrorCode::TypeCommandSyntax);
}

#[test]
fn accepts_what_it_cannot_read_past() {
    accepts("v() = $[#local] for f in a b; do echo $f; done");
    accepts("v() = $[#local] case x in a) echo a;; esac");
    accepts("flags = \"&&\"\nv() = $[#local] echo #!{flags}");
}

#[test]
fn accepts_an_escaped_hole_as_one_word() {
    accepts("f = \"&&\"\nv() = $[#local] echo #{f}");
}

// command schemas (spec ch. 5)

#[test]
fn accepts_invocations_the_schema_describes() {
    accepts(&with_go("v() = $ go test -v -run TestX ./..."));
    accepts(&with_go("v() = $ go test ./... -v"));
    accepts(&with_go("v() = $ go test --run=TestX -covermode=atomic"));
    accepts(&with_go("v() = $ go mod tidy -v"));
    accepts(&with_go("v() = $ go run ./cmd -anything goes"));
    accepts(&with_go("v() = $ cd x && go test -v | tee log"));
}

#[test]
fn rejects_an_unknown_option_or_subcommand_of_a_closed_schema() {
    rejects(
        &with_go("v() = $ go test -rn TestX"),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &with_go("v() = $ go tset ./..."),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &with_go("v() = $ go mod tidy -x"),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &with_go("v() = $ echo $(go tset)"),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn rejects_a_missing_value_a_value_where_none_is_taken_and_a_value_not() {
    rejects(
        &with_go("v() = $ go test -run"),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &with_go("v() = $ go test -v=1"),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &with_go("v() = $ go test -covermode fast"),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn reads_the_gnu_style_clusters_long_names_and_attached_values() {
    accepts(&format!(
        "{}v() = $ ls -la --width=80 -w80 --all -w 80 dir",
        LS_SCHEMA
    ));
    rejects(
        &format!("{}v() = $ ls -lx", LS_SCHEMA),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &format!("{}v() = $ ls --color", LS_SCHEMA),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &format!("{}v() = $ ls -l --width", LS_SCHEMA),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn leaves_what_follows_an_option_with_stops_to_the_program_it_names() {
    let py = "command { \"python\" } on #python:3.13 schema { \"python\": { root: { closed: true, stop_at_first_positional: true, options: [{ names: [\"-m\"], value: \"required\", stops: true }, { names: [\"-c\"], value: \"required\", stops: true }, { names: [\"-u\"] }] } } }\n";
    accepts(&format!("{}v() = $ python -u -m pytest -k smoke -x", py));
    accepts(&format!("{}v() = $ python -c 'print(1)' -x", py));
    accepts(&format!("{}v() = $ python script.py --anything", py));
    rejects(
        &format!("{}v() = $ python -x -m pytest", py),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &format!("{}v() = $ python -m", py),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn reads_an_abbreviated_long_option_where_the_spec_allows_it() {
    let mk = "command { \"make\" } on #gcc:16.2.0 schema { \"make\": { root: { closed: true, abbreviations: true, options: [{ names: [\"-n\", \"--dry-run\"] }, { names: [\"--debug\"], value: \"optional\" }, { names: [\"-C\", \"--directory\"], value: \"required\" }] } } }\n";
    accepts(&format!("{}v() = $ make --dry all", mk));
    accepts(&format!("{}v() = $ make --dir build all", mk));
    rejects(
        &format!("{}v() = $ make --d all", mk),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &format!("{}v() = $ make --dir", mk),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &with_go("v() = $ go test --ru X"),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn reads_an_option_whose_value_follows_its_name_in_the_same_word() {
    let java = "command { \"java\" } on #eclipse-temurin:25 schema { \"java\": { root: { closed: true, style: \"single-dash\", stop_at_first_positional: true, options: [{ names: [\"-D\"], value: \"required\", prefix: true }, { names: [\"-X\", \"-XX:\"], value: \"required\", prefix: true }, { names: [\"-cp\", \"-classpath\"], value: \"required\" }, { names: [\"-jar\"], value: \"required\", stops: true }, { names: [\"-version\"] }] } } }\n";
    accepts(&format!(
        "{}v() = $ java -Xmx2g -XX:+UseG1GC -Dapp.env=prod -cp lib/* Main --anything",
        java
    ));
    accepts(&format!(
        "{}v(p: String) = $ java -D#{{p}} -jar app.jar -x",
        java
    ));
    accepts(&format!("{}v() = $ java -version", java));
    rejects(
        &format!("{}v() = $ java -Ymx2g Main", java),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &format!("{}v() = $ java -jar", java),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn reads_a_two_dash_name_of_a_single_dash_program_as_itself_and_otherwise() {
    let mvn = "command { \"mvn\" } on #maven:3.9 schema { \"mvn\": { root: { closed: true, style: \"single-dash\", intermixed: true, options: [{ names: [\"-am\", \"--also-make\"] }, { names: [\"-B\", \"--batch-mode\"] }, { names: [\"-q\"] }] } } }\n";
    accepts(&format!(
        "{}v() = $ mvn -am --also-make -B --batch-mode --q package",
        mvn
    ));
    rejects(
        &format!("{}v() = $ mvn --also-mak package", mvn),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn reads_a_word_as_an_option_named_with_before_the_subcommand() {
    let rustup = "command { \"rustup\" } on #rust:1.98 schema { \"rustup\": { root: { closed: true, options: [{ names: [\"+\"], value: \"required\", prefix: true }] }, subcommands: { \"show\": { closed: true } } } }\n";
    accepts(&format!("{}v() = $ rustup +nightly show", rustup));
    rejects(
        &format!("{}v() = $ rustup +nightly shwo", rustup),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        "command { \"x\" } on #alpine:3.20 schema { \"x\": { root: { options: [{ names: [\"+x\"] }] } } }\nv() = $ x",
        ErrorCode::TypeCommandSchema,
    );
}

#[test]
fn reads_a_word_that_names_no_subcommand_as_an_argument_where_the() {
    let grype = "command { \"grype\" } on #anchore/grype:v0.119 schema { \"grype\": { root: { closed: true, subcommand_optional: true, options: [{ names: [\"-o\", \"--output\"], value: \"required\" }] }, subcommands: { \"db\": { closed: true }, \"db update\": { closed: true } } } }\n";
    accepts(&format!(
        "{}v() = $ grype alpine:3.20 -o json && grype db update",
        grype
    ));
    rejects(
        &format!("{}v() = $ grype alpine:3.20 --bogus", grype),
        ErrorCode::TypeCommandOption,
    );
    rejects(
        &format!("{}v() = $ grype db updat", grype),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn rejects_a_prefix_option_that_takes_no_value() {
    rejects(
        "command { \"x\" } on #alpine:3.20 schema { \"x\": { root: { options: [{ names: [\"-W\"], prefix: true }] } } }\nv() = $ x",
        ErrorCode::TypeCommandSchema,
    );
}

#[test]
fn stops_at_what_it_cannot_read() {
    accepts(&with_go("v(n: String) = $ go test -run #{n} -v"));
    accepts(&with_go("v(n: String) = $ go test #{n} -bogus"));
    accepts(&with_go("v(n: String) = $ go test -run #!{n}"));
    accepts(&with_go("v() = $ go test $FLAGS -bogus"));
    accepts(&with_go("v() = $ go test -- -bogus"));
}

#[test]
fn checks_only_commands_whose_environment_dispatch_selected() {
    accepts(&with_go("v() = $[#golang:1.25] go tset"));
}

#[test]
fn advises_instead_of_rejecting_when_the_schema_is_not_closed() {
    let src = "command { \"go\" } on #golang:1.25 schema { \"go\": { root: { options: [{ names: [\"-v\"] }] } } }\nv() = $ go -x\n";
    assert_eq!(advised_at(AdvisoryCode::CommandOption, src), [2]);
}

#[test]
fn carries_a_schema_with_an_imported_command_word() {
    rejects_files(
        &[
            (
                "main.lask",
                r#"import command { "go" } from "./tools.lask"
v() = $ go tset
"#,
            ),
            ("tools.lask", &with_go("")),
        ],
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn takes_a_schema_from_a_binding_in_another_module() {
    accepts_files(&[
        (
            "main.lask",
            r#"import * as tools from "./tools.lask"
command { "go" } on #golang:1.25 schema { "go": tools.s }
v() = $ go -v
"#,
        ),
        (
            "tools.lask",
            "s: CommandSchema = { root: { options: [{ names: [\"-v\"] }] } }\n",
        ),
    ]);
}

#[test]
fn rejects_a_schema_that_is_computed() {
    rejects(
        r#"mk(): CommandSchema = { root: {} }
command { "go" } on #golang:1.25 schema { "go": mk() }
v() = $ go"#,
        ErrorCode::TypeCommandSchema,
    );
}

#[test]
fn rejects_a_schema_for_a_word_the_declaration_does_not_have() {
    rejects(
        "command { \"go\" } on #golang:1.25 schema { \"gofmt\": { root: {} } }\nv() = $ go",
        ErrorCode::TypeCommandSchema,
    );
}

#[test]
fn rejects_what_the_type_of_a_schema_cannot_say() {
    rejects(
        "command { \"go\" } on #golang:1.25 schema { \"go\": { root: { style: \"posix\" } } }\nv() = $ go",
        ErrorCode::TypeCommandSchema,
    );
    rejects(
        "command { \"go\" } on #golang:1.25 schema { \"go\": { root: { options: [{ names: [\"v\"] }] } } }\nv() = $ go",
        ErrorCode::TypeCommandSchema,
    );
    rejects(
        "command { \"go\" } on #golang:1.25 schema { \"go\": { root: { options: [{ names: [\"-v\"] }, { names: [\"-v\"] }] } } }\nv() = $ go",
        ErrorCode::TypeCommandSchema,
    );
    rejects(
        "command { \"go\" } on #golang:1.25 schema { \"go\": { root: {}, subcommands: { \"mod tidy\": {} } } }\nv() = $ go",
        ErrorCode::TypeCommandSchema,
    );
    rejects(
        "command { \"go\" } on #golang:1.25 schema { \"go\": { root: { options: [{ names: [\"-v\"], values: [\"a\"] }] } } }\nv() = $ go",
        ErrorCode::TypeCommandSchema,
    );
}

#[test]
fn needs_a_binding_of_a_schema_to_be_annotated_records_having_no_width() {
    rejects(
        r#"s = { root: {} }
command { "go" } on #golang:1.25 schema { "go": s }
v() = $ go"#,
        ErrorCode::TypeMismatch,
    );
}

#[test]
fn keeps_the_schema_type_names_for_the_built_in_aliases() {
    rejects("type CommandSchema = String", ErrorCode::NameDuplicate);
}

// dispatched command words (spec ch. 5)

#[test]
fn records_the_words_each_declaration_dispatches_through_with_the_table() {
    let src = "command { \"go\" } on #golang:1.25\nv() = $ go vet\nw() = $[#golang:1.25] go vet\n";
    let core = accepted(&[("main.lask", src)]);
    let found: Vec<_> = core.dispatched.iter().collect();
    let v: Key = ("main.lask".into(), "v".into());
    let go = ("main.lask".into(), "go".into());
    assert_eq!(found, [(&v, &[go].into())]);
}

// holes the shell parses (spec 6.6)

#[test]
fn types_a_e_hole_as_any_other_hole() {
    accepts("n = 1\nv() = $[#local] echo #!{n}");
    rejects("n = [1]\nv() = $[#local] echo #!{n}", ErrorCode::TypeBound);
}

#[test]
fn has_no_function_raw() {
    rejects(
        "flags = \"-v\"\nv() = $[#local] go build #{raw(flags)}",
        ErrorCode::NameUndefined,
    );
}

#[test]
fn keeps_an_ordinary_piece_of_text_outside_a_command() {
    has_type("s = \"#!{x}\"", "s", "String");
}

// namespace re-export (spec 5)

#[test]
fn reaches_a_member_through_two_namespaces_keyword_arguments_included() {
    accepts_files(&files(
        r#"import * as tools from "./tools.lask"
command { "python" } on tools.py.env(image = #python:3.13) schema tools.py.schema
v() = $ python -u x.py
"#,
    ));
}

#[test]
fn imports_a_re_exported_namespace_by_name() {
    accepts_files(&files(
        r#"import { py } from "./tools.lask"
v() = $[py.env()] python -u x.py
"#,
    ));
}

#[test]
fn uses_the_namespace_in_the_module_that_re_exports_it() {
    accepts_files(&[
        (
            "main.lask",
            r#"export * as py from "./py.lask"
e = py.env()
"#,
        ),
        ("py.lask", "env(): Runnable = runnable(#python:3.12)\n"),
    ]);
}

#[test]
fn checks_a_command_against_a_schema_reached_through_namespaces_ignoring() {
    rejects_files(
        &files(
            r#"import * as tools from "./tools.lask"
command { "python" } on tools.py.env() schema tools.py.schema
v() = $ python -x
"#,
        ),
        ErrorCode::TypeCommandOption,
    );
}

#[test]
fn still_rejects_a_word_a_written_map_gives_that_the_declaration_lacks() {
    rejects_files(
        &files(
            r#"import * as tools from "./tools.lask"
command { "python" } on tools.py.env() schema { "pyhton": { root: {} } }
v() = $ python
"#,
        ),
        ErrorCode::TypeCommandSchema,
    );
}

#[test]
fn rejects_a_namespace_written_as_a_value_a_missing_member_and_a_non() {
    rejects_files(
        &files(
            r#"import * as tools from "./tools.lask"
v = tools.py
"#,
        ),
        ErrorCode::NameUndefined,
    );
    rejects_files(
        &files(
            r#"import * as tools from "./tools.lask"
v = tools.py.nope
"#,
        ),
        ErrorCode::NameUndefined,
    );
    rejects_files(
        &files(
            r#"import * as tools from "./tools.lask"
v = tools.py.hidden
"#,
        ),
        ErrorCode::NameUndefined,
    );
    rejects_files(
        &files(
            r#"import * as tools from "./tools.lask"
v = tools.rb.env()
"#,
        ),
        ErrorCode::NameUndefined,
    );
}

// the text of diagnostics (spec 4.3, 14.3)

#[test]
fn names_a_written_type_parameter_as_it_is_written() {
    let messages = messages_of("f<T: orderable>(a: T, b: T) = a < b\ng = f([1], [2])");
    let says = |m: &String| m.contains("requires T to be orderable");
    assert!(messages.iter().any(says), "{messages:?}");
}

#[test]
fn names_an_inferred_type_parameter_t_as_help_shows_it() {
    let messages = messages_of("show(x) = \"#{x}\"\ny = show(null)");
    let says = |m: &String| m.contains("requires T to be") && !m.contains('%');
    assert!(
        !messages.is_empty() && messages.iter().all(says),
        "{messages:?}"
    );
}

#[test]
fn writes_a_union_in_canonical_form_4_2() {
    let found = diagnostics_of("x: Null | String = 1");
    let expected: Vec<_> = found.iter().map(|d| d.expected.as_deref()).collect();
    assert_eq!(expected, [Some("String | Null")]);
}

// misc

#[test]
fn types_stdin_as_string() {
    has_type("s = trim(stdin)", "s", "String");
}

#[test]
fn rejects_array_void_annotations() {
    rejects("xs: Array<Void> = []", ErrorCode::TypeIllformed);
}

// secret bindings (spec 6.10)

#[test]
fn accepts_on_string_bindings_of_every_kind() {
    accepts("a!!: String = \"s\"");
    accepts("a!! = \"s\"");
    accepts("f(x!!: String) = x");
    accepts("f(--x!!: String = \"d\") = x");
    accepts("f() = do { x!! = \"s\"\n  x }");
}

#[test]
fn leaves_the_bindings_type_unchanged_no_distinct_secret_type() {
    has_type("a!!: String = \"s\"", "a", "String");
    has_type(
        "f(x!!: String): String = x",
        "f",
        "Function<String, String>",
    );
}

#[test]
fn accepts_on_string_null_bindings_of_every_kind() {
    accepts("a!!: String | Null = null");
    accepts("f(x!!: String | Null) = x");
    accepts("f(--x!!: String | Null = null) = x");
    accepts("f() = do { x!!: String | Null = find_env(\"A\")\n  x }");
    has_type("a!!: String | Null = null", "a", "String | Null");
}

#[test]
fn rejects_on_a_union_other_than_string_null() {
    rejects("n!!: Number | Null = null", ErrorCode::TypeSecretNonString);
    rejects(
        "f(--x!!: String | Number = 1) = x",
        ErrorCode::TypeSecretNonString,
    );
}

#[test]
fn rejects_mark_secret_of_anything_outside_its_bound_string_null() {
    rejects("f() = mark_secret(1)", ErrorCode::TypeBound);
    accepts("f(): Null = mark_secret(null)");
}

#[test]
fn rejects_on_a_non_string_value_declaration() {
    rejects("n!!: Number = 1", ErrorCode::TypeSecretNonString);
}

#[test]
fn rejects_on_a_non_string_inferred_bind_statement() {
    rejects("f() = do { n!! = 1\n  n }", ErrorCode::TypeSecretNonString);
}

#[test]
fn rejects_on_non_string_parameters() {
    rejects("f(n!!: Number) = n", ErrorCode::TypeSecretNonString);
    rejects("f(--n!!: Number = 1) = n", ErrorCode::TypeSecretNonString);
}

#[test]
fn rejects_on_a_function_typed_binding() {
    rejects("g!! = \\(x: String) -> x", ErrorCode::TypeSecretNonString);
}

#[test]
fn resolves_imported_declarations_with_types() {
    accepts_files(&[
        (
            "main.lask",
            "import { add } from \"./lib.lask\"\nx = add(1, 2)",
        ),
        ("lib.lask", "add(a: Number, b: Number): Number = a + b"),
    ]);
}

#[test]
fn namespace_member_calls_check_keyword_arguments() {
    accepts_files(&[
        (
            "main.lask",
            "import * as m from \"./lib.lask\"\nx = m.greet(\"a\", prefix = \"hi\")",
        ),
        (
            "lib.lask",
            "greet(name: String, --prefix: String = \"hello\"): String = concat(prefix, name)",
        ),
    ]);
}

#[test]
fn expands_a_namespace_qualified_type_reference() {
    let files = [
        (
            "main.lask",
            "import * as m from \"./lib.lask\"\nxs: m.Strings = [\"a\"]",
        ),
        ("lib.lask", "type Strings = Array<String>"),
    ];
    has_type_files(&files, "xs", "Array<String>");
}
