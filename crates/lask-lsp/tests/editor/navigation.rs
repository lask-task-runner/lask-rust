//! Go to definition, find references, rename, outline and signature help.

use lask_lsp::protocol::{Location, Position, SymbolKind, uri_path};
use lask_lsp::{definitions, document_symbols, prepare_rename, references, rename, signature_help};
use lask_testing::files::TempDir;

use crate::{ask, at, end_of};

/// The name of the file of a location.
fn file(uri: &str) -> String {
    uri_path(uri).rsplit('/').next().unwrap().to_string()
}

type Place = (&'static str, u32, u32);

#[track_caller]
fn assert_places(found: Vec<(String, Position)>, wanted: &[Place]) {
    let found: Vec<(&str, u32, u32)> = found
        .iter()
        .map(|(f, p)| (&**f, p.line, p.character))
        .collect();
    assert_eq!(found, wanted);
}

/// A project in a directory of its own, and the text of its main module.
struct Project {
    dir: TempDir,
    main: String,
}

impl Project {
    fn new(main: &str, others: &[(&str, &str)]) -> Project {
        let dir = TempDir::new();
        for (path, text) in others {
            dir.write(path, text);
        }
        Project {
            dir,
            main: main.into(),
        }
    }

    fn main_path(&self) -> String {
        self.dir.join("main.lask")
    }

    fn definitions(&self, line: u32, character: u32) -> Vec<Location> {
        ask(&self.main_path(), &self.main, |c, d| {
            definitions(c, d, at(line, character))
        })
    }

    #[track_caller]
    fn is_defined_at(&self, line: u32, character: u32, wanted: Place) {
        let found = self.definitions(line, character).into_iter();
        let found = found.inspect(|l| {
            let path = uri_path(&l.uri);
            assert!(path.starts_with(&self.dir.join("")), "{path}");
        });
        let found = found.map(|l| (file(&l.uri), l.range.start)).collect();
        assert_places(found, &[wanted]);
    }

    fn references(&self, line: u32, character: u32, declaration: bool) -> Vec<(String, Position)> {
        let found = ask(&self.main_path(), &self.main, |c, d| {
            references(c, d, at(line, character), declaration)
        });
        let found = found.iter().map(|l| (file(&l.uri), l.range.start));
        let mut found: Vec<_> = found.collect();
        found.sort();
        found
    }

    fn rename(
        &self,
        line: u32,
        character: u32,
        new: &str,
    ) -> Result<Vec<(String, Position)>, String> {
        let edit = ask(&self.main_path(), &self.main, |c, d| {
            rename(c, d, at(line, character), new)
        })?;
        let edits = edit.0.iter().flat_map(|(uri, edits)| {
            assert!(edits.iter().all(|e| e.new_text == new));
            edits.iter().map(move |e| (file(uri), e.range.start))
        });
        let mut edits: Vec<_> = edits.collect();
        edits.sort();
        Ok(edits)
    }
}

/// What a request answers in a document of its own.
fn defined_at(text: &str, line: u32, character: u32) -> Vec<Position> {
    let found = ask("test.lask", text, |c, d| {
        definitions(c, d, at(line, character))
    });
    found.iter().map(|l| l.range.start).collect()
}

mod definition {
    use super::*;

    const LIB: &str = "access Sealed = { secrets: false }\n\
                       type Point = Record<x: Number>\n\
                       double(n: Number): Number = n * 2\n";

    fn project() -> Project {
        let main = "import * as m from \"./lib.lask\"\n\
                    import * as o from \"./outer.lask\"\n\
                    f(p: m.Point): Number within m.Sealed = m.double(1)\n\
                    g(): Number = o.lib.double(2)\n\
                    h(double: Number): Number = double\n\
                    k(): Number = f({ x: 1 }) + g()\n";
        let outer = "export * as lib from \"./lib.lask\"\n";
        Project::new(main, &[("lib.lask", LIB), ("outer.lask", outer)])
    }

    #[test]
    fn goes_to_a_declaration_of_another_module_through_a_namespace() {
        let project = project();
        project.is_defined_at(2, 8, ("lib.lask", 1, 5));
        project.is_defined_at(2, 32, ("lib.lask", 0, 7));
        project.is_defined_at(2, 44, ("lib.lask", 2, 0));
    }

    #[test]
    fn follows_a_namespace_that_another_module_re_exports() {
        let project = project();
        project.is_defined_at(3, 22, ("lib.lask", 2, 0));
        project.is_defined_at(3, 16, ("lib.lask", 0, 0));
    }

    #[test]
    fn goes_to_the_module_of_a_namespace_or_of_the_path_of_an_import() {
        let project = project();
        project.is_defined_at(2, 5, ("lib.lask", 0, 0));
        project.is_defined_at(0, 22, ("lib.lask", 0, 0));
        project.is_defined_at(1, 20, ("outer.lask", 0, 0));
    }

    #[test]
    fn goes_to_a_declaration_of_this_module() {
        let project = project();
        project.is_defined_at(5, 14, ("main.lask", 2, 0));
        // The cursor is just past the name.
        project.is_defined_at(5, 29, ("main.lask", 3, 0));
    }

    #[test]
    fn goes_to_a_name_in_the_environment_of_a_command() {
        let main = "import * as m from \"./lib.lask\"\n\
                    env = #alpine:3.22\n\
                    x() = $[env] echo #{m.double(1)}\n";
        let project = Project::new(main, &[("lib.lask", LIB)]);
        project.is_defined_at(2, 9, ("main.lask", 1, 0));
        project.is_defined_at(2, 25, ("lib.lask", 2, 0));
    }

    #[test]
    fn goes_to_the_declaration_of_a_command_word_through_the_imports_of_it() {
        let main = "import command { \"jq\" } from \"./outer.lask\"\nx() = ${ jq . }\n";
        let tools = "command { \"jq\" } on #alpine:3.22\n";
        let outer = "export command { \"jq\" } from \"./tools.lask\"\n";
        let project = Project::new(main, &[("tools.lask", tools), ("outer.lask", outer)]);
        for (line, character) in [(1, 10), (0, 18)] {
            project.is_defined_at(line, character, ("tools.lask", 0, 10));
            let end = project.definitions(line, character)[0].range.end;
            assert_eq!(end, at(0, 14));
        }
    }

    #[test]
    fn goes_to_a_local_binding_and_not_to_the_declaration_it_shadows() {
        project().is_defined_at(4, 30, ("main.lask", 4, 2));
    }

    #[test]
    fn goes_to_the_parameters_of_a_method_and_the_bindings_of_a_block() {
        let text = "class named<T> {\n  \
                      name(x: T): String\n\
                    }\n\
                    instance named<Number> {\n  \
                      name(n) = to_string(n)\n\
                    }\n\
                    f(): Number = do {\n  \
                      n = 1\n  \
                      n + 1\n\
                    }\n";
        assert_eq!(defined_at(text, 4, 22), [at(4, 7)]);
        assert_eq!(defined_at(text, 8, 2), [at(7, 2)]);
        // The method of an instance is that of the class.
        assert_eq!(defined_at(text, 4, 2), [at(1, 2)]);
    }

    #[test]
    fn answers_nothing_in_a_document_that_does_not_load() {
        assert_eq!(defined_at("f( = ", 0, 0), []);
    }
}

mod find_references {
    use super::*;

    fn project() -> Project {
        let main = "import * as m from \"./lib.lask\"\n\
                    import { double as twice } from \"./lib.lask\"\n\
                    f(p: m.Point): Number = m.double(p.x) + twice(1)\n\
                    g(double: Number): Number = double\n\
                    h(): Record<double: Number> = { double: 1 }\n";
        let lib = "export double(n: Number): Number = n * 2\n\
                   export type Point = Record<x: Number>\n";
        Project::new(main, &[("lib.lask", lib)])
    }

    #[test]
    fn finds_them_in_every_module_also_under_the_name_of_an_import() {
        let wanted = [
            ("lib.lask", 0, 7),
            ("main.lask", 1, 9),
            // The name that the import binds it to.
            ("main.lask", 1, 19),
            ("main.lask", 2, 26),
            ("main.lask", 2, 40),
        ];
        assert_places(project().references(2, 26, true), &wanted);
    }

    #[test]
    fn leaves_the_declaration_out_when_asked_to() {
        let found = project().references(2, 26, false);
        assert!(found.iter().all(|(f, _)| f != "lib.lask"));
        assert_eq!(found.len(), 4);
    }

    #[test]
    fn finds_those_of_a_type_through_a_namespace() {
        let wanted = [("lib.lask", 1, 12), ("main.lask", 2, 7)];
        assert_places(project().references(2, 7, true), &wanted);
    }

    #[test]
    fn finds_a_local_binding_in_its_scope_and_no_key_of_its_name() {
        let wanted = [("main.lask", 3, 2), ("main.lask", 3, 28)];
        assert_places(project().references(3, 28, true), &wanted);
    }
}

mod renaming {
    use super::*;

    const LIB: &str = "export double(n: Number): Number = n * 2\n\
                       half(n: Number): Number = n / 2\n";

    fn project() -> Project {
        let main = "import { double } from \"./lib.lask\"\n\
                    f(): Number = double(1)\n\
                    g(x: Number): Number = do {\n  \
                      y = x + 1\n  \
                      double(y)\n\
                    }\n\
                    h(--name: String): String = name\n";
        Project::new(main, &[("lib.lask", LIB)])
    }

    #[test]
    fn changes_a_declaration_in_every_module_that_writes_it() {
        let wanted = [
            ("lib.lask", 0, 7),
            ("main.lask", 0, 9),
            ("main.lask", 1, 14),
            ("main.lask", 4, 2),
        ];
        assert_places(project().rename(1, 14, "twice").unwrap(), &wanted);
    }

    #[test]
    fn changes_a_local_binding_in_its_scope() {
        let wanted = [("main.lask", 2, 2), ("main.lask", 3, 6)];
        assert_places(project().rename(3, 6, "z").unwrap(), &wanted);
    }

    #[test]
    fn refuses_a_name_that_the_module_has() {
        let refused = |new| project().rename(1, 14, new).unwrap_err();
        assert!(refused("f").contains("E-NAME-DUPLICATE"));
        // It is not imported here, but the module of `double` declares it.
        assert!(refused("half").contains("E-NAME-DUPLICATE"));
    }

    #[test]
    fn refuses_a_name_that_a_local_binding_would_take() {
        assert!(project().rename(1, 14, "y").is_err());
        assert!(project().rename(3, 2, "double").is_err());
    }

    #[test]
    fn refuses_a_keyword_a_name_of_the_other_case_and_a_keyword_parameter() {
        for new in ["if", "Double", "true", "stdin", "two words"] {
            assert!(project().rename(1, 14, new).is_err(), "{new}");
        }
        assert!(project().rename(6, 3, "label").is_err());
    }

    #[test]
    fn refuses_a_declaration_of_a_dependency() {
        let main = "import { double } from \"./.lask/deps/sha256-x/lib.lask\"\n\
                    f(): Number = double(1)\n";
        let project = Project::new(main, &[(".lask/deps/sha256-x/lib.lask", LIB)]);
        let refused = ask(&project.main_path(), main, |c, d| {
            prepare_rename(c, d, at(1, 14))
        });
        assert!(refused.unwrap_err().contains("dependency"));
    }

    #[test]
    fn prepares_with_the_name_under_the_cursor() {
        let project = project();
        let prepared = ask(&project.main_path(), &project.main, |c, d| {
            prepare_rename(c, d, at(1, 16))
        });
        let (range, name) = prepared.unwrap();
        assert_eq!((&*name, range.start), ("double", at(1, 14)));
    }
}

#[test]
fn outlines_the_declarations_with_the_members_of_a_class_and_an_instance() {
    let text = "type Point = Record<x: Number>\n\
                access Sealed = { secrets: false }\n\
                class named<T> {\n  \
                  name(x: T): String\n\
                }\n\
                instance named<Number> {\n  \
                  name(n) = to_string(n)\n\
                }\n\
                export f(): Number = 1\n\
                v = 2\n";
    let symbols = ask("test.lask", text, document_symbols);
    let kinds: Vec<_> = symbols.iter().map(|s| (&*s.name, s.kind)).collect();
    let wanted = [
        ("Point", SymbolKind::Interface),
        ("Sealed", SymbolKind::Constant),
        ("named", SymbolKind::Class),
        ("named<Number>", SymbolKind::Object),
        ("f", SymbolKind::Function),
        ("v", SymbolKind::Variable),
    ];
    assert_eq!(kinds, wanted);
    let members = symbols.iter().filter(|s| !s.children.is_empty());
    let members: Vec<Vec<&str>> = members
        .map(|s| s.children.iter().map(|c| &*c.name).collect())
        .collect();
    assert_eq!(members, [["name"], ["name"]]);
    let f = &symbols[4];
    assert_eq!(f.selection_range.start, at(8, 7));
    assert_eq!(f.detail.as_deref(), Some("Function<Number>"));
}

mod signatures {
    use super::*;

    /// The signature at the end of what is typed after a declaration.
    fn typed(typed: &str) -> Option<(String, Option<usize>)> {
        let text = format!("greet(who: String, --loud: Bool = false): String = who\n{typed}");
        let (line, character) = end_of(&text);
        let found = ask("test.lask", &text, |c, d| {
            signature_help(c, d, at(line, character))
        });
        found.map(|h| (h.label, h.active_parameter))
    }

    fn greet(active: usize) -> Option<(String, Option<usize>)> {
        let label = "greet(who: String, --loud: Bool = false): String";
        Some((label.into(), Some(active)))
    }

    #[test]
    fn show_the_parameters_in_a_call_being_written() {
        assert_eq!(typed("x = greet("), greet(0));
    }

    #[test]
    fn mark_the_parameter_that_a_keyword_argument_binds() {
        assert_eq!(typed("x = greet(\"a\", loud = "), greet(1));
    }

    #[test]
    fn mark_the_first_keyword_not_yet_bound_past_the_positional_ones() {
        assert_eq!(typed("x = greet(\"a\", "), greet(1));
    }

    #[test]
    fn show_the_types_of_the_arguments_of_a_built_in() {
        let (label, _) = typed("x = to_upper(").unwrap();
        assert_eq!(label, "to_upper(String): String");
    }

    #[test]
    fn show_nothing_outside_a_call() {
        assert_eq!(typed("x = [1, "), None);
        assert_eq!(typed("x = 1"), None);
    }
}
