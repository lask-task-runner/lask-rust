//! The dependency commands and `sync` against local git repositories
//! (spec 5, 11.5, 11.7): every status `deps list` reports, the JSON
//! forms, `add` and `rm` at their edges, what reaches the network and
//! what does not, and the exit code of each kind of failure.

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

use crate::kit::*;

/// The line of `kit` in `deps list`, when `main.lask` does not import it
/// and the project has these files too.
fn unused_with(path: &str, content: &str) -> String {
    let kit = Kit::new();
    kit.unused();
    if path.starts_with("sub/") {
        kit.project.write("sub/lask.json", "{\"dependencies\": {}}");
    }
    kit.project.write(path, content);
    kit.row("kit")
}

const IMPORT_KIT: &str = "import { hello } from \"kit\"\ng(): String = hello()\n";

mod deps_list_statuses {
    use super::*;

    #[test]
    fn reports_a_declared_dependency_with_no_lock_entry_as_not_locked() {
        let kit = Kit::new();
        let extra = format!(
            "\"dependencies\": {{\"extra\": {{\"git\": \"{}\", \"rev\": \"v1\"}}, ",
            kit.url()
        );
        let asked = kit.project.read("lask.json");
        kit.project
            .write("lask.json", asked.replace("\"dependencies\": {", &extra));
        assert_contains!(kit.row("extra"), "not locked (lask sync)");
    }

    #[test]
    fn reports_a_lock_entry_nothing_declares_as_not_in_lask_json() {
        let kit = Kit::new();
        kit.project.write("lask.json", "{\"dependencies\": {}}");
        assert_contains!(kit.row("kit"), "not in lask.json (lask sync drops it)");
    }

    #[test]
    fn reports_what_the_cache_does_not_hold_as_not_cached_and_its_children_as() {
        let kit = Kit::new();
        kit.drop_cache();
        assert_contains!(kit.row("kit"), "not cached (lask sync)");
        assert_contains!(
            kit.row("kit>leaf"),
            "unknown: its parent is not cached (lask sync)"
        );
    }

    #[test]
    fn reaches_no_network() {
        let kit = Kit::new();
        kit.offline();
        let r = kit.lask("deps list");
        assert_eq!(r.code, 0);
        assert_contains!(r.out, "2 ok");
    }

    #[test]
    fn shows_the_commit_to_seven_digits_and_the_hash_to_twelve() {
        let kit = Kit::new();
        let sha = kit.root.at("kit").git("rev-parse HEAD");
        let row = kit.row("kit");
        let words: Vec<&str> = row.split_whitespace().collect();
        assert!(words.contains(&&sha[..7]), "{row}");
        let hash = words.iter().find_map(|word| word.strip_prefix("sha256-"));
        let hash = hash.unwrap();
        assert_eq!(hash.len(), 12);
        assert!(
            hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{hash}"
        );
    }
}

mod which_dependencies_are_used {
    use super::*;

    #[test]
    fn does_not_count_an_import_in_node_modules() {
        assert_contains!(unused_with("node_modules/x/a.lask", IMPORT_KIT), "unused");
    }

    #[test]
    fn does_not_count_an_import_in_a_hidden_directory() {
        assert_contains!(unused_with(".hidden/a.lask", IMPORT_KIT), "unused");
    }

    #[test]
    fn does_not_count_an_import_in_another_project_below_this_one() {
        assert_contains!(unused_with("sub/a.lask", IMPORT_KIT), "unused");
    }

    #[test]
    fn counts_a_file_that_does_not_parse_by_its_text() {
        let broken = "import { hello } from \"kit\"\nf( = \n";
        assert_contains!(unused_with("broken.lask", broken), "ok");
    }

    #[test]
    fn counts_a_namespace_import_and_a_deep_import() {
        let whole = "import * as k from \"kit\"\n";
        assert_contains!(unused_with("a.lask", whole), "ok");
        let deep = "import { hello } from \"kit/main.lask\"\n";
        assert_contains!(unused_with("b.lask", deep), "ok");
    }

    #[test]
    fn counts_a_re_export() {
        assert_contains!(
            unused_with("a.lask", "export { hello } from \"kit\"\n"),
            "ok"
        );
    }
}

mod json_output {
    use super::*;

    #[test]
    fn writes_deps_list_as_an_array_one_object_a_dependency() {
        let r = Kit::new().lask("deps list --output json");
        assert_eq!(r.code, 0);
        assert_eq!(r.json().as_array().unwrap().len(), 2);
    }

    #[test]
    fn writes_deps_graph_as_a_nested_object() {
        let r = Kit::new().lask("deps graph --output json");
        assert_eq!(r.code, 0);
        assert!(r.json().as_object().is_some());
        assert_contains!(r.out, "leaf");
    }

    #[test]
    fn writes_the_sync_summary_as_one_object_of_modules_and_images() {
        let r = Kit::new().lask("sync --output json");
        assert_eq!(r.code, 0);
        let summary = r.json();
        assert!(summary.get("modules").is_some(), "{}", r.out);
        assert!(summary.get("images").is_some(), "{}", r.out);
    }
}

mod deps_add {
    use super::*;

    #[test]
    fn records_a_single_file_url_dependency() {
        let root = folder();
        root.write("one.lask", "one(): String = \"one\"\n");
        let dir = root.at("proj");
        dir.write(
            "main.lask",
            "import { one } from \"single\"\nf(): String = one()\n",
        );
        let url = format!("file://{}", root.join("one.lask"));
        let r = dir.lask(["deps", "add", "single", "--url", &url]);
        assert_eq!(r.code, 0);
        assert_contains!(dir.read("lask.json"), "\"url\"");
        assert_eq!(dir.lask("eval f").out, "\"one\"\n");
    }

    #[test]
    fn rejects_a_name_that_is_not_a_lower_id_writing_nothing() {
        let kit = Kit::new();
        let before = kit.project.read("lask.json");
        let r = kit.lask(["deps", "add", "Kit-2", "--git", &kit.url(), "--rev", "v1"]);
        assert_eq!(r.code, 4);
        assert_eq!(kit.project.read("lask.json"), before);
    }

    #[test]
    fn replaces_an_entry_of_the_same_name() {
        let kit = Kit::new();
        kit.root.at("kit").git("tag v2");
        let r = kit.lask(["deps", "add", "kit", "--git", &kit.url(), "--rev", "v2"]);
        assert_eq!(r.code, 0);
        let asked = kit.project.read("lask.json");
        assert_contains!(asked, "v2");
        assert_lacks!(asked, "v1");
    }

    #[test]
    fn fails_with_3_when_the_source_cannot_be_fetched_writing_nothing() {
        let root = folder();
        let dir = root.at("proj");
        dir.write("main.lask", "f(): String = \"x\"\n");
        let url = format!("file://{}", root.join("nowhere"));
        let r = dir.lask(["deps", "add", "gone", "--git", &url, "--rev", "v1"]);
        assert_eq!(r.code, 3);
        assert!(!dir.has("lask.json"));
    }

    #[test]
    fn fails_with_4_given_neither_git_nor_url_or_both() {
        let kit = Kit::new();
        assert_eq!(kit.lask("deps add x").code, 4);
        let both = kit.lask("deps add x --git file:///a --url file:///b");
        assert_eq!(both.code, 4);
    }
}

mod deps_rm {
    use super::*;

    #[test]
    fn fails_with_4_for_a_dependency_that_is_not_declared() {
        assert_eq!(Kit::new().lask("deps rm nope").code, 4);
    }

    #[test]
    fn reaches_no_network() {
        let kit = Kit::new();
        kit.unused();
        kit.offline();
        assert_eq!(kit.lask("deps rm kit").code, 0);
    }

    #[test]
    fn leaves_a_shared_cache_that_lask_cache_dir_names_alone() {
        let root = folder();
        let leaf = [("main.lask", "leafy(): String = \"leaf\"\n")];
        let leaf = repository(&root, "leaf", &leaf);
        let dir = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &root.join("shared"))]);
        dir.write("main.lask", "f(): String = \"x\"\n");
        let r = dir.lask(["deps", "add", "leaf", "--git", &leaf, "--rev", "v1"]);
        assert_eq!(r.code, 0);
        let before = entries(&root, "shared");
        assert!(!before.is_empty());
        assert_eq!(dir.lask("deps rm leaf").code, 0);
        assert_eq!(entries(&root, "shared"), before);
    }
}

mod sync {
    use super::*;

    #[test]
    fn reaches_no_network_for_what_the_cache_already_holds() {
        let kit = Kit::new();
        kit.offline();
        assert_eq!(kit.lask("sync").code, 0);
    }

    #[test]
    fn restores_an_emptied_cache_from_the_sources() {
        let kit = Kit::new();
        kit.drop_cache();
        assert_eq!(kit.lask("sync").code, 0);
        assert_eq!(kit.lask("eval f").out, "\"leaf\"\n");
    }

    #[test]
    fn fails_with_3_when_a_source_is_gone_and_the_cache_does_not_hold_it() {
        let kit = Kit::new();
        kit.drop_cache();
        kit.offline();
        let r = kit.lask("sync");
        assert_eq!(r.code, 3);
        assert_contains!(r.out, "failed");
    }

    #[test]
    fn reports_content_that_does_not_match_the_locked_hash_and_does_not_cache() {
        let kit = Kit::new();
        kit.drop_cache();
        let lock = kit.project.read("lask.lock.json");
        let entry = lock.find("\"kit\"").unwrap();
        let hash = entry + lock[entry..].find("sha256-").unwrap() + "sha256-".len();
        let other = format!("{}{}{}", &lock[..hash], "0".repeat(64), &lock[hash + 64..]);
        kit.project.write("lask.lock.json", other);
        let r = kit.lask("sync");
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "E-IO-MODULE-HASH-MISMATCH");
        assert_ne!(kit.lask("eval f").code, 0);
    }

    #[test]
    fn leaves_an_up_to_date_lock_as_it_is_under_frozen() {
        let kit = Kit::new();
        let before = kit.project.read("lask.lock.json");
        assert_eq!(kit.lask("sync --frozen").code, 0);
        assert_eq!(kit.project.read("lask.lock.json"), before);
    }

    #[test]
    fn fails_with_1_under_frozen_when_the_lock_is_stale_writing_nothing() {
        let kit = Kit::new();
        kit.bump();
        let before = kit.project.read("lask.lock.json");
        let r = kit.lask("sync --frozen");
        assert_eq!(r.code, 1);
        assert_contains!(r.err, "E-MODULE-LOCK-STALE");
        assert_eq!(kit.project.read("lask.lock.json"), before);
    }

    #[test]
    fn writes_the_modules_and_images_tables_and_a_count() {
        let r = Kit::new().lask("sync");
        assert_contains!(r.out, "NAME");
        assert_contains!(r.out, "Images");
        assert_contains!(r.out, "2 modules (2 present)");
        assert_contains!(r.out, "kit>leaf");
    }

    #[test]
    fn fails_with_1_for_a_malformed_project_file() {
        let kit = Kit::new();
        kit.project.write("lask.json", "{\"dependencies\": ");
        assert_eq!(kit.lask("sync").code, 1);
        assert_eq!(kit.lask("deps list").code, 1);
    }

    #[test]
    fn fails_with_1_for_a_project_file_that_breaks_the_schema() {
        let kit = Kit::new();
        let no_rev = "{\"dependencies\": {\"kit\": {\"git\": \"file:///x\"}}}";
        kit.project.write("lask.json", no_rev);
        assert_eq!(kit.lask("sync").code, 1);
    }
}

mod reading_the_program {
    use super::*;

    #[test]
    fn refuses_to_run_with_a_dependency_the_lock_does_not_record() {
        let kit = Kit::new();
        kit.project.remove("lask.lock.json");
        assert_eq!(kit.lask("eval f").code, 1);
    }

    #[test]
    fn refuses_to_run_with_a_stale_lock_entry() {
        let kit = Kit::new();
        kit.bump();
        let r = kit.lask("eval f");
        assert_eq!(r.code, 1);
        assert_contains!(r.err, "E-MODULE-LOCK-STALE");
    }

    #[test]
    fn runs_from_the_cache_with_the_sources_gone() {
        let kit = Kit::new();
        kit.offline();
        assert_eq!(kit.lask("eval f").out, "\"leaf\"\n");
    }
}
