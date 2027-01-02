//! `lask deps list | graph | rm` and `lask sync --prune` (spec 11.5,
//! 11.7), against dependencies in local git repositories: what each
//! reports, and what each removes.

use lask_testing::{assert_contains, assert_lacks};

use crate::kit::*;

#[test]
fn lists_every_dependency_direct_and_transitive_as_ok() {
    let r = Kit::new().lask("deps list");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "NAME      SOURCE");
    assert_contains!(r.out, "kit>leaf");
    assert_contains!(r.out, "2 dependencies (1 direct, 1 transitive): 2 ok");
}

#[test]
fn reports_a_dependency_lask_json_bumps_as_stale() {
    let kit = Kit::new();
    kit.bump();
    let r = kit.lask("deps list");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "stale: locked v1, declared v2 (lask sync)");
}

#[test]
fn reports_a_dependency_no_module_imports_as_unused_and_sync_warns_of_it() {
    let kit = Kit::new();
    kit.unused();
    let r = kit.lask("deps list");
    assert_contains!(r.out, "unused (lask sync --prune)");
    let s = kit.lask("sync");
    assert_eq!(s.code, 0);
    assert_contains!(
        s.err,
        "warning: 'kit' is declared in lask.json but no module imports it"
    );
}

#[test]
fn counts_an_import_in_any_lask_file_of_the_project() {
    let kit = Kit::new();
    kit.unused();
    kit.project.write(
        "test/self.lask",
        "import { hello } from \"kit\"\ng(): String = hello()\n",
    );
    assert_contains!(kit.lask("deps list").out, "2 ok");
}

#[test]
fn shows_the_graph_the_paths_to_one_dependency_and_a_depth() {
    let kit = Kit::new();
    let whole = kit.lask("deps graph");
    assert_eq!(whole.code, 0);
    assert_contains!(whole.out, "main.lask\n└── kit");
    assert_contains!(whole.out, "    └── leaf");
    assert_contains!(kit.lask("deps graph leaf").out, "◀");
    assert_lacks!(kit.lask("deps graph --depth 1").out, "leaf");
    assert_eq!(kit.lask("deps graph nope").code, 4);
}

#[test]
fn refuses_to_remove_a_dependency_still_imported_naming_where() {
    let kit = Kit::new();
    let r = kit.lask("deps rm kit");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "main.lask:1");
    assert_contains!(kit.project.read("lask.json"), "kit");
}

#[test]
fn refuses_to_remove_a_transitive_dependency_naming_what_needs_it() {
    let r = Kit::new().lask("deps rm leaf");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "is a dependency of 'kit'");
}

#[test]
fn removes_a_dependency_what_is_under_it_and_its_cache_entries() {
    let kit = Kit::new();
    kit.unused();
    let r = kit.lask("deps rm kit");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "removed from lask.lock.json: kit, kit>leaf");
    assert_lacks!(kit.project.read("lask.json"), "kit");
    assert_lacks!(kit.project.read("lask.lock.json"), "kit");
    assert!(entries(&kit.project, ".lask/deps").is_empty());
}

#[test]
fn prunes_unused_dependencies_with_sync_prune_and_frozen_refuses_to() {
    let kit = Kit::new();
    kit.unused();
    assert_eq!(kit.lask("sync --prune --frozen").code, 1);
    assert_contains!(kit.project.read("lask.json"), "kit");
    let r = kit.lask("sync --prune");
    assert_eq!(r.code, 0);
    assert_contains!(r.out, "pruned");
    assert_lacks!(kit.project.read("lask.json"), "kit");
    assert!(entries(&kit.project, ".lask/deps").is_empty());
}
