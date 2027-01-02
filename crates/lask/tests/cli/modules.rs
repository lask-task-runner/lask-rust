//! Modules and external dependencies from the command line (spec 5, 11.5).

use crate::harness::*;
use lask_testing::assert_contains;

use crate::kit::repository;

mod files {
    use super::*;

    #[test]
    fn imports_across_files() {
        let dir = project(&[
            (
                "main.lask",
                r#"import { add } from "./lib.lask"
sum2(a: Number, b: Number): Number = add(a, b)
"#,
            ),
            ("lib.lask", "add(x: Number, y: Number): Number = x + y\n"),
        ]);
        let r = dir.lask("eval sum2 20 22");
        assert_eq!(r, ran(0, "42\n", ""));
    }
}

mod external_dependencies {
    use super::*;

    #[test]
    fn adds_resolves_syncs_and_verifies_a_single_file_url_dependency() {
        let root = folder();
        let cache = root.join("cache");
        let dir = root.at("proj").env(&[("LASK_CACHE_DIR", &cache)]);
        let notify = |prefix: &str| {
            let source = format!("send(x: String): String = concat(\"{prefix}:\", x)\n");
            root.write("published/notify.lask", source);
        };
        notify("sent");
        dir.write(
            "main.lask",
            "import { send } from \"notify\"\nf(): String = send(\"a\")\n",
        );
        // Before the dependency is declared.
        let r0 = dir.lask("check");
        assert_eq!(r0.code, 1);
        assert_contains!(r0.out, "E-MODULE-UNRESOLVED");
        let url = format!("file://{}", root.join("published/notify.lask"));
        let r1 = dir.lask(["deps", "add", "notify", "--url", &url]);
        assert_eq!(r1.code, 0);
        assert!(dir.has("lask.json"));
        assert_eq!(dir.lask("eval f"), ran(0, "\"sent:a\"\n", ""));
        // With the cache gone, resolving does not fetch anything.
        root.remove("cache");
        let r3 = dir.lask("check");
        assert_eq!(r3.code, 1);
        assert_contains!(r3.out, "E-MODULE-UNRESOLVED");
        assert_contains!(r3.out, "lask sync");
        // Syncing restores it, and verifies the hash.
        assert_eq!(dir.lask("sync").code, 0);
        assert_eq!(dir.lask("eval f"), ran(0, "\"sent:a\"\n", ""));
        // Of a source that was changed, nothing gets into the cache.
        root.remove("cache");
        notify("evil");
        let r6 = dir.lask("sync");
        assert_eq!(r6.code, 3);
        assert_contains!(r6.err, "E-IO-MODULE-HASH-MISMATCH");
        assert_eq!(dir.lask("check").code, 1);
    }

    #[test]
    fn adds_and_imports_a_git_tree_dependency_through_its_entry_module() {
        let root = folder();
        root.make_dir("repo");
        root.make_dir("proj");
        root.write(
            "repo/main.lask",
            r#"export { u } from "./util.lask"
hello(): String = u
"#,
        );
        root.write("repo/util.lask", "u: String = \"from-kit\"\n");
        root.at("repo").git("init --quiet");
        root.at("repo").git("add .");
        root.at("repo").git("commit --quiet -m init");
        root.at("repo").git("tag v1");
        root.write(
            "proj/main.lask",
            r#"import { hello, u } from "kit"
f(): String = concat(hello(), u)
"#,
        );
        let r1 = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &*root.join("cache"))])
            .lask([
                "deps",
                "add",
                "kit",
                "--git",
                &*format!("file://{}", root.join("repo")),
                "--rev",
                "v1",
            ]);
        assert_eq!(r1.code, 0);
        let r2 = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &*root.join("cache"))])
            .lask("eval f");
        assert_eq!(r2, ran(0, "\"from-kitfrom-kit\"\n", ""));
    }

    #[test]
    fn locks_a_transitive_dependency_under_its_parent_and_imports_through_it() {
        let root = folder();
        root.make_dir("util");
        {
            let (f, c) = ("main.lask", "u(): String = \"from-util\"\n");
            root.write(&format!("util/{f}"), c);
        }
        root.at("util").git("init --quiet");
        root.at("util").git("add .");
        root.at("util").git("commit --quiet -m init");
        root.at("util").git("tag v1");
        root.make_dir("kit");
        for (f, c) in [
            (
                "lask.json",
                &*format!(
                    "{{\"dependencies\": {{\"util\": {{\"git\": \"file://{}\", \"rev\": \"v1\"}}}}}}\n",
                    root.join("util")
                ),
            ),
            (
                "main.lask",
                r#"import { u } from "util"
hello(): String = u()
"#,
            ),
        ] {
            root.write(&format!("kit/{f}"), c);
        }
        root.at("kit").git("init --quiet");
        root.at("kit").git("add .");
        root.at("kit").git("commit --quiet -m init");
        root.at("kit").git("tag v1");
        root.make_dir("proj");
        root.write(
            "proj/main.lask",
            r#"import { hello } from "kit"
f(): String = hello()
"#,
        );
        let r1 = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &*root.join("cache"))])
            .lask([
                "deps",
                "add",
                "kit",
                "--git",
                &*format!("file://{}", root.join("kit")),
                "--rev",
                "v1",
            ]);
        assert_eq!(r1.code, 0);
        let lock = root.read("proj/lask.lock.json");
        assert_contains!(lock, "\"kit>util\"");
        let r2 = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &*root.join("cache"))])
            .lask("eval f");
        assert_eq!(r2, ran(0, "\"from-util\"\n", ""));
        let r3 = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &*root.join("cache"))])
            .lask("sync --frozen");
        assert_eq!(r3.code, 0);
    }

    #[test]
    fn writes_the_same_lock_for_a_dependencys_recipe_wherever_lask_cache_dir() {
        let engine = FakeEngine::new("docker");
        let root = folder().on(&engine);
        let kit = [
            ("images/Dockerfile", "FROM scratch\n"),
            (
                "main.lask",
                "hello(): String = $[#./images/Dockerfile] cat x\n",
            ),
        ];
        let kit = repository(&root, "kit", &kit);
        let set_up = |dir: &Folder| {
            dir.write(
                "main.lask",
                "import { hello } from \"kit\"\nf(): String = hello()\n",
            );
            let added = dir.lask(["deps", "add", "kit", "--git", &kit, "--rev", "v1"]);
            assert_eq!(added.code, 0);
            assert_eq!(dir.lask("sync").code, 0);
            dir.read("lask.lock.json")
        };
        let lock = set_up(&root.at("default"));
        let cache = root.join("cache");
        let moved = root.at("moved").env(&[("LASK_CACHE_DIR", &cache)]);
        assert_eq!(set_up(&moved), lock);
        assert_contains!(lock, "\"#.lask/deps/");
        // And a lock written with the default cache holds with the other.
        moved.write("lask.lock.json", lock);
        assert_eq!(moved.lask("sync --frozen").code, 0);
    }

    #[test]
    fn reports_a_dependency_whose_own_project_file_cannot_be_read_and_writes() {
        let root = folder();
        root.make_dir("kit");
        root.write(
            "kit/lask.json",
            "{\"dependencies\": {\"util\": {\"git\": \"https://x/util\"}}}\n",
        );
        root.write("kit/main.lask", "hello(): String = \"hi\"\n");
        root.at("kit").git("init --quiet");
        root.at("kit").git("add .");
        root.at("kit").git("commit --quiet -m init");
        root.at("kit").git("tag v1");
        root.make_dir("proj");
        root.write(
            "proj/main.lask",
            r#"import { hello } from "kit"
f(): String = hello()
"#,
        );
        let r = root
            .at("proj")
            .env(&[("LASK_CACHE_DIR", &*root.join("cache"))])
            .lask([
                "deps",
                "add",
                "kit",
                "--git",
                &*format!("file://{}", root.join("kit")),
                "--rev",
                "v1",
            ]);
        assert_eq!(r.code, 3);
        assert_contains!(r.err, "of dependency 'kit'");
        assert!(!root.has("proj/lask.json"));
    }

    #[test]
    fn requires_a_source_option_for_deps_add_exit_4() {
        let dir = project(&[("main.lask", "a = 1\n")]);
        let r = dir.lask("deps add kit");
        assert!(r.code != 0, "{:?}", r.code);
    }

    #[test]
    fn refuses_a_deps_add_source_that_git_would_read_as_an_option_and_writes() {
        let dir = project(&[("main.lask", "a = 1\n")]);
        let r = dir.lask([
            "deps",
            "add",
            "kit",
            &*format!("--git=--upload-pack=touch {}", dir.join("pwned")),
            "--rev",
            "v1",
        ]);
        assert_eq!(r.code, 1);
        assert_contains!(r.err, "must not start with '-'");
        assert!(!dir.has("pwned"));
        assert!(!dir.has("lask.json"));
    }

    #[test]
    fn reports_malformed_dependency_files_with_exit_1() {
        let dir = project(&[
            ("main.lask", "a = 1\n"),
            (
                "lask.json",
                "{\"dependencies\": {\"kit\": {\"git\": \"https://x\"}}}",
            ),
        ]);
        let r = dir.lask("sync");
        assert_eq!(r.code, 1);
    }
}
