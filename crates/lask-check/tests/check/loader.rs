//! Resolving imports (spec chapter 5), over files in memory.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_check::deps::file::{ProjectFile, Source};
use lask_check::deps::lock::{LockEntry, LockFile, child_path};
use lask_check::loader::{InMemory, ModulePath, Sources, load};
use lask_syntax::code::ErrorCode;
use lask_syntax::diagnostic::Diagnostic;

type Files<'a> = &'a [(&'a str, &'a str)];
type Projects<'a> = &'a [(&'a str, ProjectFile)];

/// Files and project files in memory, the cache being `/cache`. The lock
/// pins what the project files declare to the names the files give the
/// places of the cache: `sha256-t` for a tree, `sha256-abc` for a file.
struct Fake<'a> {
    files: InMemory,
    projects: Projects<'a>,
    holds: bool,
}

impl<'a> Fake<'a> {
    fn new(files: Files, projects: Projects<'a>) -> Fake<'a> {
        Fake {
            files: InMemory::new(files.iter().copied()),
            projects,
            holds: true,
        }
    }
}

impl Sources for Fake<'_> {
    fn read(&self, path: &str) -> Result<Arc<str>, String> {
        self.files.read(path)
    }

    fn project_file(&self, dir: &str) -> Result<Option<ProjectFile>, Diagnostic> {
        let found = self.projects.iter().find(|(d, _)| *d == dir);
        Ok(found.map(|(_, p)| p.clone()))
    }

    fn lock_file(&self, _: &str) -> Result<Option<LockFile>, Diagnostic> {
        let mut modules = BTreeMap::new();
        for (dir, project) in self.projects {
            let parent = if *dir == "." { "" } else { "kit" };
            for (name, source) in &project.dependencies {
                modules.insert(child_path(parent, name), pinned(source));
            }
        }
        let images = BTreeMap::new();
        Ok(Some(LockFile { modules, images }))
    }

    fn cache_dir(&self, _: &str) -> String {
        "/cache".into()
    }

    fn exists(&self, path: &str) -> bool {
        self.files.exists(path)
    }

    fn holds(&self, _: &str, _: &str, _: bool) -> bool {
        self.holds
    }
}

fn pinned(source: &Source) -> LockEntry {
    let (git, url, rev) = match source.clone() {
        Source::Git { url, rev } => (Some(url), None, Some(rev)),
        Source::Url(url) => (None, Some(url), None),
    };
    let hash = if git.is_some() {
        "sha256-t"
    } else {
        "sha256-abc"
    };
    LockEntry {
        git,
        url,
        requested: rev.clone(),
        rev,
        hash: hash.into(),
    }
}

fn codes(ds: Vec<Diagnostic>) -> Vec<ErrorCode> {
    ds.into_iter().map(|d| d.code).collect()
}

fn load_files(files: Files, projects: Projects) -> Result<Vec<ModulePath>, Vec<ErrorCode>> {
    let program = load(&Fake::new(files, projects), "main.lask");
    program.map(|p| p.order).map_err(codes)
}

#[track_caller]
fn loads(files: Files, projects: Projects) {
    load_files(files, projects).unwrap();
}

#[track_caller]
fn fails_with(files: Files, projects: Projects, code: ErrorCode) {
    let codes = load_files(files, projects).unwrap_err();
    assert!(codes.contains(&code), "{codes:?}");
}

/// The notes of the errors of a program without dependencies.
fn notes(files: Files) -> Vec<String> {
    let ds = load(&Fake::new(files, &[]), "main.lask").unwrap_err();
    ds.into_iter().flat_map(|d| d.notes).collect()
}

fn project(sources: &[(&str, Source)]) -> ProjectFile {
    let sources = sources.iter().cloned().map(|(n, s)| (n.into(), s));
    ProjectFile {
        dependencies: sources.collect(),
        confirm: BTreeMap::new(),
    }
}

/// A dependency that is a file.
fn notify() -> (&'static str, Source) {
    ("notify", Source::Url("https://x/notify.lask".into()))
}

/// A dependency that is a tree.
fn kit() -> (&'static str, Source) {
    let (url, rev) = ("https://x/kit".into(), "v1".into());
    ("kit", Source::Git { url, rev })
}

// local imports (spec chapter 5)

#[test]
fn resolves_relative_to_the_importing_module() {
    loads(
        &[
            ("main.lask", "import { a } from \"./sub/a.lask\"\nx = a"),
            ("sub/a.lask", "import { b } from \"./b.lask\"\na = b"),
            ("sub/b.lask", "b = 1"),
        ],
        &[],
    );
}

#[test]
fn resolves_upwards_from_the_importing_module() {
    loads(
        &[
            ("main.lask", "import { a } from \"./sub/a.lask\"\nx = a"),
            ("sub/a.lask", "import { lib } from \"../lib.lask\"\na = lib"),
            ("lib.lask", "lib = 1"),
        ],
        &[],
    );
}

#[test]
fn gives_and_direct_paths_the_same_module_identity() {
    let files = [
        (
            "main.lask",
            "import { lib } from \"./lib.lask\"\nimport { a } from \"./sub/a.lask\"\nx = a + lib",
        ),
        ("sub/a.lask", "import { lib } from \"../lib.lask\"\na = lib"),
        ("lib.lask", "lib = 1"),
    ];
    let order = load_files(&files, &[]).unwrap();
    assert_eq!(order.iter().filter(|p| &***p == "lib.lask").count(), 1);
}

// external imports (spec chapter 5)

#[test]
fn resolves_a_single_file_dependency_by_name() {
    loads(
        &[
            (
                "main.lask",
                "import { send } from \"notify\"\nf(): String = send(\"a\")",
            ),
            (
                "/cache/sha256-abc.lask",
                "send(x: String): String = concat(\"sent:\", x)",
            ),
        ],
        &[(".", project(&[notify()]))],
    );
}

#[test]
fn rejects_submodule_paths_into_single_file_dependencies() {
    fails_with(
        &[
            (
                "main.lask",
                "import { send } from \"notify/extra.lask\"\nf(): String = send(\"a\")",
            ),
            ("/cache/sha256-abc.lask", "send(x: String): String = x"),
        ],
        &[(".", project(&[notify()]))],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn rejects_a_path_inside_a_tree_dependency_entry_module_only() {
    fails_with(
        &[
            (
                "main.lask",
                "import { rollout } from \"kit/deploy.lask\"\nf() = rollout()",
            ),
            ("/cache/sha256-t/main.lask", "rollout(): String = \"ok\""),
            ("/cache/sha256-t/deploy.lask", "rollout(): String = \"ok\""),
        ],
        &[(".", project(&[kit()]))],
        ErrorCode::ModuleDeepImport,
    );
}

#[test]
fn resolves_a_bare_tree_name_to_main_lask_entry_point_convention() {
    loads(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            ("/cache/sha256-t/main.lask", "hello(): String = \"hi\""),
        ],
        &[(".", project(&[kit()]))],
    );
}

#[test]
fn reports_a_bare_name_without_main_lask_as_e_module_unresolved() {
    fails_with(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            ("/cache/sha256-t/other.lask", "hello(): String = \"hi\""),
        ],
        &[(".", project(&[kit()]))],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn reports_undeclared_dependency_names_as_e_module_unresolved() {
    fails_with(
        &[(
            "main.lask",
            "import { send } from \"notify\"\nf() = send(\"a\")",
        )],
        &[],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn reports_uncached_dependencies_as_e_module_unresolved_no_network() {
    fails_with(
        &[(
            "main.lask",
            "import { send } from \"notify\"\nf() = send(\"a\")",
        )],
        &[(".", project(&[notify()]))],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn resolves_imports_inside_an_external_tree() {
    loads(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            (
                "/cache/sha256-t/main.lask",
                "import { u } from \"./util.lask\"\nhello(): Number = u",
            ),
            ("/cache/sha256-t/util.lask", "u = 1"),
        ],
        &[(".", project(&[kit()]))],
    );
}

#[test]
fn refuses_a_local_import_that_leaves_the_dependencys_tree() {
    fails_with(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            (
                "/cache/sha256-t/main.lask",
                "import { secret } from \"../../main.lask\"\nhello() = secret",
            ),
            ("/main.lask", "secret = 1"),
        ],
        &[(".", project(&[kit()]))],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn refuses_a_local_import_from_a_single_file_dependency() {
    fails_with(
        &[
            (
                "main.lask",
                "import { send } from \"notify\"\nf() = send(\"a\")",
            ),
            (
                "/cache/sha256-abc.lask",
                "import { x } from \"./sha256-other.lask\"\nsend(s: String): String = s",
            ),
            ("/cache/sha256-other.lask", "x = 1"),
        ],
        &[(".", project(&[notify()]))],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn reports_a_cache_entry_that_does_not_hold_what_the_lock_pins_as() {
    let files = [
        ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
        ("/cache/sha256-t/main.lask", "hello() = 1"),
    ];
    let projects = [(".", project(&[kit()]))];
    let sources = Fake {
        holds: false,
        ..Fake::new(&files, &projects)
    };
    let ds = load(&sources, "main.lask").unwrap_err();
    assert_eq!(codes(ds), [ErrorCode::ModuleUnresolved]);
}

// transitive dependencies (spec chapter 5)

#[test]
fn resolves_bare_imports_of_an_external_tree_against_its_own_dependency() {
    loads(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            (
                "/cache/sha256-t/main.lask",
                "import { send } from \"notify\"\nhello(): String = send(\"x\")",
            ),
            ("/cache/sha256-abc.lask", "send(x: String): String = x"),
        ],
        &[
            (".", project(&[kit()])),
            ("/cache/sha256-t", project(&[notify()])),
        ],
    );
}

#[test]
fn does_not_leak_the_root_scope_into_external_trees() {
    fails_with(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            (
                "/cache/sha256-t/main.lask",
                "import { send } from \"notify\"\nhello(): String = send(\"x\")",
            ),
            ("/cache/sha256-abc.lask", "send(x: String): String = x"),
        ],
        &[(".", project(&[kit(), notify()]))],
        ErrorCode::ModuleUnresolved,
    );
}

#[test]
fn names_the_modules_of_a_cycle_in_the_order_they_import_one_another() {
    let files = [
        ("main.lask", "import { a } from \"./a.lask\"\nf() = a"),
        ("a.lask", "import { b } from \"./b.lask\"\na = b"),
        ("b.lask", "import { a } from \"./a.lask\"\nb = a"),
    ];
    assert_eq!(notes(&files), ["cycle: a.lask -> b.lask -> a.lask"]);
    let files = [("main.lask", "import { f } from \"./main.lask\"\ng() = 1")];
    assert_eq!(notes(&files), ["cycle: main.lask -> main.lask"]);
}

#[test]
fn detects_cycles_inside_external_trees() {
    fails_with(
        &[
            ("main.lask", "import { hello } from \"kit\"\nf() = hello()"),
            (
                "/cache/sha256-t/main.lask",
                "import { a } from \"./a.lask\"\nhello() = a",
            ),
            (
                "/cache/sha256-t/a.lask",
                "import { hello } from \"./main.lask\"\na = hello",
            ),
        ],
        &[(".", project(&[kit()]))],
        ErrorCode::ModuleCycle,
    );
}
