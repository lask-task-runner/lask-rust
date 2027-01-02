//! How a git dependency is pinned in the lock (spec chapter 5, 11.5):
//! `rev` is the commit the requested reference named when it was
//! fetched, recorded by whichever of `deps add` and `sync` fetched
//! it, and a reference that later names another commit is
//! `E-IO-MODULE-REV-MOVED` whether or not the cache still holds the old
//! content.

use crate::harness::*;
use lask_testing::{assert_contains, assert_lacks};

use crate::kit::{depending, repository};
use lask_syntax::json::Json;

/// A project that imports `kit`, the repositories beside it, and a cache of
/// its own.
struct World {
    root: Folder,
    project: Folder,
}

fn hello(greeting: &str) -> String {
    format!("hello(): String = \"{greeting}\"\n")
}

impl World {
    /// With a `kit` whose tag `v1` is on its one commit.
    fn new() -> World {
        let root = folder();
        let cache = root.join("cache");
        let project = root.at("proj").env(&[("LASK_CACHE_DIR", &cache)]);
        project.write(
            "main.lask",
            "import { hello } from \"kit\"\nf() = hello()\n",
        );
        repository(&root, "kit", &[("main.lask", &hello("hi"))]);
        World { root, project }
    }

    /// With an annotated tag.
    fn annotated() -> World {
        let world = World::new();
        world.kit().git("tag --force -a -m v1 v1");
        world
    }

    fn kit(&self) -> Folder {
        self.root.at("kit")
    }

    fn url(&self) -> String {
        format!("file://{}", self.kit().path())
    }

    /// Another commit of `kit`.
    fn commit(&self, greeting: &str) {
        self.kit().write("main.lask", hello(greeting));
        self.kit().git(["commit", "--quiet", "-am", greeting]);
    }

    fn move_tag(&self) {
        self.commit("moved");
        self.kit().git("tag --force v1");
    }

    fn head(&self) -> Option<String> {
        Some(self.kit().git("rev-parse HEAD"))
    }

    /// Has the project depend on `kit` at `v1`.
    fn add(&self) {
        let r = self.lask(["deps", "add", "kit", "--git", &self.url(), "--rev", "v1"]);
        assert_eq!(r.code, 0, "{}", r.err);
    }

    fn lask(&self, args: impl Words) -> Ran {
        self.project.lask(args)
    }

    /// A field of the entry of `kit` in the lock file.
    fn locked(&self, field: &str) -> Option<String> {
        let lock = json(&self.project.read("lask.lock.json"));
        let entry = lock.get("modules")?.get("kit")?;
        entry.get(field).and_then(Json::as_str).map(str::to_string)
    }
}

fn assert_moved(r: &Ran) {
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "E-IO-MODULE-REV-MOVED");
    assert_lacks!(r.err, "E-IO-MODULE-HASH-MISMATCH");
    assert_contains!(r.out, "failed: E-IO-MODULE-REV-MOVED");
}

#[test]
fn re_pins_a_dependency_whose_rev_lask_json_bumps() {
    let w = World::new();
    w.add();
    let old = w.locked("hash");
    assert!(old.is_some());
    w.commit("v2");
    w.kit().git("tag v2");
    w.project
        .write("lask.json", depending("kit", &w.url(), "v2"));
    let r = w.lask("sync");
    assert_lacks!(r.err, "E-IO-MODULE-HASH-MISMATCH");
    assert_contains!(r.out, "fetched");
    assert_eq!(w.locked("requested").as_deref(), Some("v2"));
    assert_ne!(w.locked("hash"), old);
    assert_eq!(w.locked("rev"), w.head());
}

#[test]
fn deps_add_pins_the_commit_the_tag_names() {
    let w = World::new();
    w.add();
    assert_eq!(w.locked("rev"), w.head());
}

#[test]
fn pins_the_commit_not_the_tag_object_for_an_annotated_tag() {
    let w = World::annotated();
    w.add();
    assert_eq!(w.locked("rev"), w.head());
    // An annotated tag that stayed is not reported as moved.
    assert_eq!(w.lask("sync").code, 0);
}

#[test]
fn reports_a_tag_moved_between_deps_add_and_the_first_sync() {
    let w = World::new();
    w.add();
    let pinned = w.head();
    w.move_tag();
    assert_moved(&w.lask("sync"));
    assert_eq!(w.locked("rev"), pinned);
}

#[test]
fn reports_a_moved_tag_as_moved_when_the_cache_is_empty() {
    let w = World::new();
    w.add();
    w.move_tag();
    w.root.remove("cache");
    assert_moved(&w.lask("sync"));
}

#[test]
fn restores_the_pinned_commit_into_an_empty_cache_while_the_tag_stays() {
    let w = World::new();
    w.add();
    w.root.remove("cache");
    assert_eq!(w.lask("sync").code, 0);
    assert_eq!(w.lask("eval f").out, "\"hi\"\n");
}

#[test]
fn accepts_a_lock_that_pinned_an_annotated_tag_by_its_tag_object() {
    let w = World::annotated();
    w.add();
    // What earlier versions recorded: the SHA that ls-remote printed.
    let tag = w.kit().git("rev-parse v1");
    let commit = w.head().unwrap();
    assert_ne!(tag, commit);
    let lock = w.project.read("lask.lock.json");
    w.project
        .write("lask.lock.json", lock.replace(&commit, &tag));
    assert_eq!(w.lask("sync").code, 0);
    assert_eq!(w.locked("rev"), Some(commit));
}

#[test]
fn deps_add_without_rev_records_the_latest_release_tag() {
    let w = World::new();
    w.commit("v1.10");
    w.kit().git("tag -a -m v1.10.0 v1.10.0");
    let release = w.head();
    w.kit().git("tag v1.9.0 HEAD~1");
    w.commit("rc");
    w.kit().git("tag v2.0.0-rc1");
    let r = w.lask(["deps", "add", "kit", "--git", &w.url()]);
    assert_eq!(r.code, 0);
    assert_contains!(r.err, "resolved the latest release tag v1.10.0");
    assert_contains!(w.project.read("lask.json"), "\"rev\": \"v1.10.0\"");
    assert_eq!(w.locked("requested").as_deref(), Some("v1.10.0"));
    assert_eq!(w.locked("rev"), release);
    assert_eq!(w.lask("eval f").out, "\"v1.10\"\n");
}

#[test]
fn deps_add_without_rev_fails_on_a_repository_with_no_release_tag_and() {
    let w = World::new();
    let r = w.lask(["deps", "add", "kit", "--git", &w.url()]);
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "no release tag");
    assert_contains!(r.err, "--rev");
    assert!(!w.project.has("lask.json"));
}

#[test]
fn deps_add_keeps_the_pins_of_the_other_dependencies_and_the_images() {
    let w = World::new();
    w.add();
    let pinned = w.head();
    // An image that an earlier sync pinned.
    let image = r#""images": {"alpine:3.22.2": {"kind": "registry", "ref": "alpine:3.22.2", "digest": "sha256:aaa"}}"#;
    let lock = w.project.read("lask.lock.json");
    assert_contains!(lock, "\"images\": {}");
    w.project
        .write("lask.lock.json", lock.replace("\"images\": {}", image));
    w.move_tag();
    let other = repository(&w.root, "other", &[("main.lask", &hello("o"))]);
    let r = w.lask(["deps", "add", "other", "--git", &other, "--rev", "v1"]);
    // The tag of kit has moved: adding another dependency must not pin it
    // anew.
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "E-IO-MODULE-REV-MOVED");
    assert_eq!(w.locked("rev"), pinned);
    assert_contains!(w.project.read("lask.lock.json"), "sha256:aaa");
}
