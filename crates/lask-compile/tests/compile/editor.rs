//! The compiles of the language server keep the parse of a module and the
//! check of a buffer while their sources are the same, and never past a
//! change.

use std::path::Path;

use lask_check::deps::hash::hash_tree;
use lask_check::loader::Files;
use lask_compile::editor::EditorCache;
use lask_compile::{Compiled, compile};
use lask_syntax::code::ErrorCode::{self, *};
use lask_syntax::diagnostic::Diagnostic;
use lask_testing::files::TempDir;

type Result = std::result::Result<Compiled, Vec<Diagnostic>>;

fn codes(result: &Result) -> Vec<ErrorCode> {
    match result {
        Ok(_) => vec![],
        Err(errors) => errors.iter().map(|d| d.code).collect(),
    }
}

/// What a check found: its errors, or what the features of an editor read
/// of a valid program.
fn outcome(result: Result) -> (Vec<Diagnostic>, String) {
    match result {
        Err(errors) => (errors, String::new()),
        Ok(Compiled { core, .. }) => {
            let mut hover: Vec<String> = core.hover.iter().map(|h| format!("{h:?}")).collect();
            hover.sort();
            let keys: Vec<_> = core.decls.keys().collect();
            (vec![], format!("{keys:?} {:?} {hover:?}", core.advisories))
        }
    }
}

const KIT: &str = r#"export double(n: Number): Number = n * 2
export greet(--name: String = "World"): String = "hi #{name}"
export type Pair = Record<left: Number, right: Number>
export command { "go" } on #golang:1.25 schema { "go": { root: { closed: true }, subcommands: { "test": {} } } }
"#;

/// A project whose dependency `kit` is in its cache as `lask sync` leaves
/// it, pinned by the lock file. Gives the path of the entry module.
fn project(dir: &TempDir, kit: &str) -> String {
    dir.write("staged/main.lask", kit);
    let hash = hash_tree(Path::new(&dir.join("staged"))).unwrap();
    dir.write(&format!(".lask/deps/{hash}/main.lask"), kit);
    dir.write(
        "lask.json",
        r#"{"dependencies": {"kit": {"git": "https://example.invalid/kit.git", "rev": "v1"}}}"#,
    );
    let rev = "b".repeat(40);
    dir.write("lask.lock.json", format!(
        r#"{{"lock_version": 1, "modules": {{"kit": {{"git": "https://example.invalid/kit.git", "hash": "{hash}", "requested": "v1", "rev": "{rev}"}}}}}}"#
    ));
    dir.join("main.lask")
}

/// A buffer as it is typed: valid, broken in each stage, and valid again.
fn edits() -> Vec<String> {
    let imports =
        "import { double, greet, Pair } from \"kit\"\nimport command { \"go\" } from \"kit\"\n";
    [
        "f(): Number = double(2)\n",
        "f(): Number = doubl(2)\n",
        "f(): String = double(2)\n",
        "f(): String = greet(name = \"you\")\np: Pair = { left: 1, right: 2 }\nt() = $ go test\n",
        "f(): Number = double(2)\n",
    ]
    .iter()
    .map(|rest| format!("{imports}{rest}"))
    .collect()
}

#[test]
fn checks_a_buffer_importing_a_dependency_as_the_command_line_does() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = project(&dir, KIT);
    for buffer in edits() {
        let in_editor = outcome(cache.compile(&entry, &buffer));
        dir.write("main.lask", &buffer);
        assert_eq!(in_editor, outcome(compile(&Files, &entry)));
    }
    // The edits go from valid to invalid and back.
    let edits = edits();
    let found = edits.iter().map(|b| codes(&cache.compile(&entry, b)));
    let expected = [
        vec![],
        vec![NameUndefined],
        vec![TypeMismatch],
        vec![],
        vec![],
    ];
    assert_eq!(found.collect::<Vec<_>>(), expected);
}

/// It is not a project of its own directory, which declares no dependency
/// (spec 11.13).
#[test]
fn checks_a_module_in_a_subdirectory_with_the_dependencies_of_its_project() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = project(&dir, KIT);
    dir.write("main.lask", "export * as lab from \"./lab/k3s.lask\"\n");
    let buffer = "import { double } from \"kit\"\nexport f(): Number = double(2)\n";
    let sub = dir.write("lab/k3s.lask", buffer);
    assert_eq!(codes(&cache.compile(&sub, buffer)), []);
    // The project reads it the same way.
    assert_eq!(codes(&compile(&Files, &entry)), []);
}

/// The confirmations of a project file name functions of the project's
/// `main.lask` (spec 5).
#[test]
fn checks_a_module_in_a_subdirectory_without_the_confirmations_of_its_project() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    dir.write("lask.json", r#"{"confirm": {"deploy_prd": {}}}"#);
    let main = "export * as k3s from \"./lab/k3s.lask\"\nexport deploy_prd() = 1\n";
    let entry = dir.write("main.lask", main);
    let buffer = "export up() = 1\n";
    let sub = dir.write("lab/k3s.lask", buffer);
    assert_eq!(codes(&cache.compile(&sub, buffer)), []);
    assert_eq!(codes(&cache.compile(&entry, main)), []);
    // The project's own is still checked against them.
    let without = "export * as k3s from \"./lab/k3s.lask\"\n";
    let found = codes(&cache.compile(&entry, without));
    assert_eq!(found, [ModuleConfirmTarget]);
}

/// A directory with a `main.lask` is a project, whose project file
/// declares no dependency.
#[test]
fn checks_a_module_beside_a_main_of_its_own_as_that_project() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    project(&dir, KIT);
    let buffer = "import { double } from \"kit\"\nf(): Number = double(2)\n";
    let sub = dir.write("other/main.lask", buffer);
    assert_eq!(codes(&cache.compile(&sub, buffer)), [ModuleUnresolved]);
}

#[test]
fn checks_a_buffer_importing_a_broken_dependency_as_the_command_line_does() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = project(&dir, &format!("{KIT}export broken(): Number = missing\n"));
    for buffer in edits() {
        let in_editor = outcome(cache.compile(&entry, &buffer));
        dir.write("main.lask", &buffer);
        assert_eq!(in_editor, outcome(compile(&Files, &entry)));
        assert!(in_editor.0.iter().any(|d| d.code == NameUndefined));
    }
}

const GREETS: &str = "import { greet } from \"./lib.lask\"\nhi(): String = greet()\n";

#[test]
fn compiles_a_buffer_again_when_a_module_it_imports_changes() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = dir.join("main.lask");
    let mut with = |lib: &str| {
        dir.write("lib.lask", lib);
        codes(&cache.compile(&entry, GREETS))
    };
    assert_eq!(with("export greet(): String = \"hi\"\n"), []);
    // The same buffer, whose import no longer has what it uses.
    let found = with("export greeting(): String = \"hi\"\n");
    assert_eq!(found, [NameUndefined]);
    assert_eq!(with("export greet(): String = \"hi\"\n"), []);
}

/// Completion compiles the buffer with a word put in at the cursor, and
/// the compile of the buffer as it is stays beside it.
#[test]
fn compiles_a_buffer_kept_beside_another_again_when_a_module_changes() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = dir.join("main.lask");
    dir.write("lib.lask", "export greet(): String = \"hi\"\n");
    assert_eq!(codes(&cache.compile(&entry, GREETS)), []);
    let _ = cache.compile(&entry, &format!("{GREETS}x = _\n"));
    dir.write("lib.lask", "export greeting(): String = \"hi\"\n");
    assert_eq!(codes(&cache.compile(&entry, GREETS)), [NameUndefined]);
}

#[test]
fn compiles_the_buffer_as_it_is_now() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = dir.join("main.lask");
    let mut found = |buffer: &str| codes(&cache.compile(&entry, buffer));
    assert_eq!(found("hi(): String = \"hi\"\n"), []);
    assert_eq!(found("hi(): String = 1\n"), [TypeMismatch]);
    assert_eq!(found("hi(): String = \"hi\"\n"), []);
}

#[test]
fn compiles_a_forgotten_document_as_before_and_keeps_another() {
    let (dir, mut cache) = (TempDir::new(), EditorCache::default());
    let entry = project(&dir, KIT);
    let other = format!("{entry}.other.lask");
    let edits = edits();
    let (valid, broken) = (&edits[0], &edits[1]);
    assert_eq!(codes(&cache.compile(&entry, valid)), []);
    assert_eq!(codes(&cache.compile(&other, broken)), [NameUndefined]);
    cache.forget(&entry);
    assert_eq!(codes(&cache.compile(&other, broken)), [NameUndefined]);
    assert_eq!(codes(&cache.compile(&entry, broken)), [NameUndefined]);
    cache.forget(&entry);
    cache.forget(&other);
    assert_eq!(codes(&cache.compile(&entry, valid)), []);
}
