//! Completion.

use lask_lsp::completion::triggered_completion;
use lask_lsp::protocol::{CompletionItem, Range};
use lask_testing::files::TempDir;

use crate::{
    ask, assert_has, assert_lacks, assert_only, at, completion_at, hover_text, labels, offered,
    range,
};

fn item(text: &str, line: u32, character: u32, label: &str) -> CompletionItem {
    let items = completion_at("test.lask", text, line, character);
    let found = items.into_iter().find(|i| &*i.label == label);
    found.unwrap_or_else(|| panic!("no {label} offered"))
}

/// What a command that has a schema offers (spec 5).
mod schemas {
    use super::*;

    const DECLARATION: &str = concat!(
        r#"command { "go" } on #golang:1.25 schema { "go": { "#,
        r#"root: { closed: true, style: "single-dash", description: "the Go tool" }, "#,
        r#"subcommands: { "test": { closed: true, intermixed: true, "#,
        r#"description: "test packages", options: ["#,
        r#"{ names: ["-v"], description: "verbose output" }, "#,
        r#"{ names: ["-covermode"], value: "required", values: ["set", "count"] }] }, "#,
        r#""mod": {} } } }"#,
        "\n"
    );

    fn with(line: &str) -> String {
        format!("{DECLARATION}{line}\n")
    }

    /// What is offered at the end of a line after the declaration.
    fn after(line: &str) -> Vec<String> {
        offered(&with(line), 1, line.len() as u32)
    }

    #[test]
    fn offer_the_subcommands_after_the_command_word() {
        assert_only(&after("v() = $ go "), &["test", "mod"]);
    }

    #[test]
    fn offer_the_options_of_the_subcommand_reached() {
        assert_only(&after("v() = $ go test -"), &["-v", "-covermode"]);
    }

    #[test]
    fn offer_the_values_of_an_option_that_awaits_one() {
        assert_only(&after("v() = $ go test -covermode "), &["set", "count"]);
        assert_only(&after("v() = $ go test -covermode="), &["set", "count"]);
    }

    #[test]
    fn replace_the_word_being_written() {
        let text = with("v() = $ go test -co");
        let edit = item(&text, 1, 19, "-covermode").text_edit.unwrap();
        assert_eq!(edit.range, range(1, 16, 1, 19));
    }

    fn on_a_space(text: &str, character: u32) -> Vec<String> {
        let items = ask("test.lask", text, |c, d| {
            triggered_completion(c, d, at(1, character), Some(" "))
        });
        items.iter().map(|i| i.label.to_string()).collect()
    }

    #[test]
    fn offer_the_subcommands_when_a_space_is_typed_after_the_command_word() {
        assert_only(&on_a_space(&with("v() = $ go "), 11), &["test", "mod"]);
    }

    #[test]
    fn offer_nothing_when_a_space_is_typed_outside_a_command() {
        assert_only(&on_a_space(&with("v() = 1 "), 8), &[]);
    }

    #[test]
    fn leave_an_explicit_environment_to_the_language() {
        assert_lacks(&after("v() = $[#golang:1.25] go test -"), &["-v"]);
    }

    #[test]
    fn describe_an_option_a_subcommand_and_the_command_on_hover() {
        let line = "v() = $ go test -v ./...";
        let described = |word: &str| {
            let start = line.find(word).unwrap();
            hover_text(&with(line), 1, start as u32)
        };
        assert!(described("-v").contains("verbose output"));
        assert!(described("test").contains("test packages"));
        assert!(described("go").contains("the Go tool"));
    }
}

mod names {
    use super::*;

    #[test]
    fn offers_the_parameters_of_the_function_around() {
        let found = offered("add(a: Number, b: Number) = a + b", 0, 28);
        assert_has(&found, &["a", "b"]);
    }

    #[test]
    fn does_not_offer_the_parameters_of_others() {
        assert_lacks(&offered("f(only: Number) = 1\ng() = 2", 1, 6), &["only"]);
    }

    #[test]
    fn offers_the_bindings_of_a_block_made_before() {
        let found = offered("f() = do {\n  x = 1\n  y = 2\n}\n", 2, 6);
        assert_has(&found, &["x"]);
        assert_lacks(&found, &["y"]);
    }

    #[test]
    fn offers_built_ins_with_their_type() {
        let detail = item("x = to", 0, 6, "to_lower").detail;
        assert_eq!(detail.as_deref(), Some("Function<String, String>"));
    }

    /// An editor matches case-insensitively and fuzzily: nothing is left
    /// out for not starting with what is written.
    #[test]
    fn leaves_narrowing_to_the_editor() {
        assert_has(&offered("x = cA", 0, 6), &["concat_array"]);
    }

    #[test]
    fn offers_reserved_words() {
        assert_has(&offered("im", 0, 2), &["import"]);
    }

    #[test]
    fn offers_the_markers_of_visibility() {
        assert_has(&offered("e", 0, 1), &["export", "internal"]);
    }

    #[test]
    fn ranks_the_names_of_the_module_above_built_ins_and_reserved_words() {
        let text = "inc(x: Number) = x + 1\ny = i";
        assert_eq!(item(text, 1, 5, "inc").sort_text, "2-inc");
        assert_eq!(item(text, 1, 5, "import").sort_text, "6-import");
    }

    #[test]
    fn offers_the_keyword_parameters_of_the_call_being_written() {
        let text = "greet(--name: String = \"World\") = name\ny = greet()";
        let insert = item(text, 1, 10, "name").insert_text;
        assert_eq!(insert.as_deref(), Some("name = "));
    }

    #[test]
    fn offers_the_public_members_of_a_namespace_after_a_dot() {
        let dir = TempDir::new();
        dir.write(
            "lib.lask",
            "double(n: Number): Number = n * 2\nhidden = 1\n",
        );
        let text = "import * as m from \"./lib.lask\"\nf() = m.";
        let found = labels(&dir.join("main.lask"), text, 1, 8);
        assert_only(&found, &["double", "hidden"]);
    }

    /// A re-exported name is declared in another module, and its keyword
    /// parameters come from there (spec 5).
    #[test]
    fn offers_the_keyword_parameters_of_a_function_re_exported_by_a_namespace() {
        let dir = TempDir::new();
        dir.write("impl.lask", "greet(--name: String = \"World\") = name\n");
        dir.write("lib.lask", "export { greet } from \"./impl.lask\"\n");
        let text = "import * as m from \"./lib.lask\"\ny = m.greet()";
        assert_has(&labels(&dir.join("main.lask"), text, 1, 12), &["name"]);
    }

    #[test]
    fn offers_built_ins_and_reserved_words_in_what_does_not_parse() {
        assert_has(&offered("y = }\nz = to", 1, 6), &["to_json"]);
    }
}

mod resilience {
    use super::*;

    /// The name being written is the whole line, so that nothing parses.
    #[test]
    fn offers_the_names_while_a_new_declaration_is_named() {
        let found = offered("inc(x: Number) = x + 1\ni", 1, 1);
        assert_has(&found, &["inc"]);
    }

    #[test]
    fn offers_the_names_while_another_declaration_is_broken() {
        let found = offered("inc(x: Number) = x + 1\nbroken(\ny = i", 2, 5);
        assert_has(&found, &["inc"]);
    }

    #[test]
    fn offers_the_names_in_an_unclosed_block() {
        assert_has(&offered("f() = do {\n  x = 1\ngg = g", 2, 6), &["gg"]);
    }

    #[test]
    fn offers_what_an_import_binds_in_what_does_not_parse() {
        let text = "import * as m from \"./x.lask\"\nbroken(\ny = m";
        assert_has(&offered(text, 2, 5), &["m"]);
    }

    #[test]
    fn offers_what_a_re_export_binds_in_what_does_not_parse() {
        let text = "export { a } from \"./x.lask\"\nbroken(\ny = a";
        assert_has(&offered(text, 2, 5), &["a"]);
    }

    #[test]
    fn offers_names_with_a_marker_in_what_does_not_parse() {
        let text = "internal inc(x: Number) = x + 1\nbroken(\ny = i";
        assert_has(&offered(text, 2, 5), &["inc"]);
    }

    #[test]
    fn never_offers_what_stands_for_the_word_being_written() {
        assert_lacks(&offered("", 0, 0), &["_"]);
    }
}

mod members {
    use super::*;

    #[test]
    fn are_the_fields_of_a_record() {
        let text = "a = {x: 2, y: \"s\"}\nb = a.";
        assert_only(&offered(text, 1, 6), &["x", "y"]);
        let detail = item(text, 1, 6, "y").detail;
        assert_eq!(detail.as_deref(), Some("String"));
    }

    #[test]
    fn are_the_fields_of_the_result_of_a_command() {
        let text = "f() = do {\n  r = $*[#local] echo hi\n  r.\n}";
        assert_only(&offered(text, 2, 4), &["code", "stderr", "stdout"]);
    }

    #[test]
    fn are_none_where_what_is_before_the_dot_is_unknown() {
        assert_only(&offered("b = zzz.", 0, 8), &[]);
    }

    #[test]
    fn are_none_after_a_chain_of_dots() {
        assert_only(&offered("a = {x: {y: 1}}\nb = a.x.", 1, 8), &[]);
    }
}

mod by_position {
    use super::*;

    #[test]
    fn offers_types_and_no_values_in_an_annotation() {
        let text = "type Pair = Record<a: Number>\nvalue = 1\nf(x: P) = x";
        let found = offered(text, 2, 6);
        assert_has(&found, &["Pair", "String"]);
        assert_lacks(&found, &["value", "to_lower"]);
    }

    #[test]
    fn offers_types_in_a_result_an_argument_and_a_union() {
        assert_has(&offered("f(): S = \"\"", 0, 6), &["String"]);
        assert_has(&offered("f(xs: Array<N>) = xs", 0, 13), &["Number"]);
        assert_has(&offered("x: String | N = null", 0, 13), &["Null"]);
        assert_has(&offered("type T = Record<a: N>", 0, 20), &["Number"]);
    }

    #[test]
    fn offers_the_type_parameters_of_the_declaration() {
        let found = offered("first<T>(xs: Array<T>): X = xs[0]", 0, 25);
        assert_has(&found, &["T"]);
    }

    #[test]
    fn offers_values_after_the_colon_of_a_record() {
        let found = offered("value = 1\nr = { a: v }", 1, 10);
        assert_has(&found, &["value"]);
        assert_lacks(&found, &["String"]);
    }

    #[test]
    fn offers_values_after_the_colon_of_a_loop() {
        let found = offered("xs = [1]\nf() = for (x: x) { x }", 1, 15);
        assert_has(&found, &["xs"]);
    }

    #[test]
    fn offers_the_types_of_a_namespace_after_a_dot_in_a_type() {
        let dir = TempDir::new();
        dir.write(
            "lib.lask",
            "type Point = Record<x: Number>\nf(n: Number): Number = n\n",
        );
        let text = "import * as m from \"./lib.lask\"\ng(p: m.P) = p";
        assert_eq!(labels(&dir.join("main.lask"), text, 1, 8), ["Point"]);
    }

    #[test]
    fn offers_types_and_else_at_the_head_of_an_arm_on_a_value() {
        let text = "value = 1\nf(a) = case (a) {\n  S\n}";
        let found = offered(text, 2, 3);
        assert_has(&found, &["String", "else"]);
        assert_lacks(&found, &["value"]);
    }

    #[test]
    fn offers_values_in_the_guards_of_a_case_without_a_value() {
        let text = "value = 1\nf() = case {\n  v\n}";
        assert_has(&offered(text, 2, 3), &["value"]);
    }

    #[test]
    fn offers_the_access_constraints_after_within() {
        let text = "access Sealed = { secrets: false }\n\
                    type Pair = Record<a: Number>\n\
                    f() within S = 1";
        assert_eq!(offered(text, 2, 12), ["Sealed"]);
    }

    #[test]
    fn offers_the_namespaces_that_hold_constraints_after_within() {
        let dir = TempDir::new();
        dir.write(
            "acc.lask",
            "access Sealed = { secrets: false }\nlimit = 1\n",
        );
        dir.write("lib.lask", "type Point = Record<x: Number>\n");
        let text = "import * as acc from \"./acc.lask\"\n\
                    import * as lib from \"./lib.lask\"\n\
                    f() within a = 1";
        let found = labels(&dir.join("main.lask"), text, 2, 12);
        assert_has(&found, &["acc"]);
        assert_lacks(&found, &["lib"]);
    }

    #[test]
    fn offers_the_constraints_of_a_namespace_after_a_dot_in_within() {
        let dir = TempDir::new();
        let constraints = "access Sealed = { secrets: false }\n\
                           access Offline = { outbound: false }\n\
                           type Point = Record<x: Number>\n\
                           limit = 1\n";
        dir.write("acc.lask", constraints);
        let found = |text: &str, character| {
            let text = format!("import * as acc from \"./acc.lask\"\n{text}");
            labels(&dir.join("main.lask"), &text, 1, character)
        };
        let both = &["Offline", "Sealed"];
        assert_only(&found("f() within acc. = 1", 15), both);
        assert_only(&found("f() within acc.Sealed & acc.O = 1", 29), both);
        assert_only(&found("within acc.\nf() = 1", 11), both);
    }

    #[test]
    fn offers_no_access_constraint_as_a_type() {
        let text = "access Sealed = { secrets: false }\nf(x: S) = x";
        assert_lacks(&offered(text, 1, 6), &["Sealed"]);
    }

    #[test]
    fn offers_the_fields_of_a_constraint_not_yet_written() {
        let found = offered("access A = { secrets: false, o }", 0, 30);
        assert_has(&found, &["outbound", "runs"]);
        assert_lacks(&found, &["secrets", "to_lower"]);
        assert_has(&offered("f() within { r } = 1", 0, 14), &["runs"]);
    }

    #[test]
    fn offers_the_run_options_of_an_environment_as_fields() {
        let text = "e = #alpine:3.22{ network: \"none\", w }";
        let found = offered(text, 0, 36);
        assert_has(&found, &["workdir"]);
        assert_lacks(&found, &["network"]);
        let insert = item(text, 0, 36, "workdir").insert_text;
        assert_eq!(insert.as_deref(), Some("workdir: "));
    }

    #[test]
    fn offers_the_options_of_an_image_as_arguments() {
        let insert = item("e = #alpine:3.22(p)", 0, 18, "platform").insert_text;
        assert_eq!(insert.as_deref(), Some("platform = "));
    }

    #[test]
    fn offers_the_run_options_as_the_keywords_of_runnable() {
        let found = offered("r = runnable(#alpine:3.22, w)", 0, 28);
        assert_has(&found, &["workdir"]);
    }

    #[test]
    fn leaves_out_a_keyword_that_the_call_binds() {
        let text = "greet(--name: String = \"a\", --loud: Bool = false) = name\n\
                    y = greet(name = \"b\", )";
        let found = offered(text, 1, 22);
        assert_has(&found, &["loud"]);
        assert_lacks(&found, &["name"]);
    }

    #[test]
    fn offers_the_contextual_keywords() {
        assert_has(&offered("f() w", 0, 5), &["within", "where"]);
    }
}

mod edges {
    use super::*;

    #[test]
    fn offers_built_ins_in_an_empty_document() {
        assert_has(&offered("", 0, 0), &["to_lower"]);
    }

    #[test]
    fn takes_a_column_past_the_end_of_the_line() {
        assert_has(&offered("y = 1\nz = ", 1, 99), &["to_lower"]);
    }

    #[test]
    fn takes_windows_line_endings() {
        let found = offered("inc(x: Number) = x + 1\r\ny = i", 1, 5);
        assert_has(&found, &["inc"]);
    }

    #[test]
    fn offers_local_bindings_in_the_hole_of_a_command() {
        let text = "greet(name: String) = $[#local] echo #{na}";
        assert_has(&offered(text, 0, 41), &["name"]);
    }

    #[test]
    fn offers_after_an_escaped_hole_and_a_wide_character_in_a_command() {
        let declaration = "command { \"t\" } on #a:1 schema \
                           { \"t\": { root: {}, subcommands: { \"go\": {} } } }\n";
        let line = "v() = $ echo '字😀\\#{x}' && t ";
        let character = line.encode_utf16().count() as u32;
        let text = format!("{declaration}{line}\n");
        let edit = item(&text, 1, character, "go").text_edit.unwrap();
        let empty = Range {
            start: at(1, character),
            end: at(1, character),
        };
        assert_eq!(edit.range, empty);
    }
}
