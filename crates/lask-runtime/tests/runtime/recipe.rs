//! What the hash and the tag of a recipe cover (spec 10.2, 10.3).

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};

use lask_compile::image::{Recipe, recipe_inputs};
use lask_runtime::container::image::{recipe_hash, recipe_tag};
use lask_testing::{assert_contains, files::TempDir};

fn recipe(inputs: &[&str], args: &[(&str, &str)], platform: Option<&str>) -> Recipe {
    Recipe {
        dockerfile: "Dockerfile".into(),
        context: ".".into(),
        inputs: recipe_inputs(inputs),
        build_args: args
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
        platform: platform.map(Into::into),
        network: None,
    }
}

fn tag(args: &[(&str, &str)], platform: Option<&str>) -> String {
    let dir = TempDir::new();
    dir.write("Dockerfile", "FROM alpine:3.20\n");
    recipe_tag(&dir.join(""), &recipe(&[], args, platform)).unwrap()
}

#[test]
fn the_build_arguments_are_covered() {
    assert_ne!(tag(&[("VERSION", "1.2.3")], None), tag(&[], None));
}

#[test]
fn the_order_of_the_build_arguments_does_not_matter() {
    let (version, flavour) = (("VERSION", "1.2.3"), ("FLAVOUR", "slim"));
    assert_eq!(
        tag(&[version, flavour], None),
        tag(&[flavour, version], None)
    );
}

#[test]
fn the_platform_is_covered() {
    let (any, amd64) = (tag(&[], None), tag(&[], Some("linux/amd64")));
    assert_ne!(any, amd64);
    assert_ne!(tag(&[], Some("linux/arm64")), amd64);
}

fn context() -> TempDir {
    let dir = TempDir::new();
    dir.write("Dockerfile", "FROM alpine:3.20\nCOPY deps /deps\n");
    dir.write("deps/a", "1");
    dir.write("deps/sub/b", "1");
    dir.write("other", "1");
    dir
}

type Names = (Result<String, String>, Result<String, String>);

/// The hash that the lock records, and the tag of the image.
fn names(dir: &TempDir, inputs: &[&str]) -> Names {
    let (base, recipe) = (dir.join(""), recipe(inputs, &[], None));
    (recipe_hash(&base, &recipe), recipe_tag(&base, &recipe))
}

/// Whether a change to the context changes the hash, and the tag.
fn changed(inputs: &[&str], change: impl FnOnce(&TempDir)) -> (bool, bool) {
    let dir = context();
    let (hash, tag) = names(&dir, inputs);
    assert!(tag.is_ok());
    change(&dir);
    let after = names(&dir, inputs);
    (after.0 != hash, after.1 != tag)
}

const TAG: (bool, bool) = (false, true);
const NEITHER: (bool, bool) = (false, false);

fn write(path: &'static str, content: &'static str) -> impl Fn(&TempDir) {
    move |dir| {
        dir.write(path, content);
    }
}

#[test]
fn the_contents_of_the_inputs_are_in_the_tag_and_not_in_the_hash() {
    assert_eq!(changed(&["deps"], write("deps/a", "2")), TAG);
    assert_eq!(changed(&["deps"], write("deps/sub/b", "2")), TAG);
    assert_eq!(changed(&["deps"], write("deps/c", "")), TAG);
    let rename = |d: &TempDir| fs::rename(d.join("deps/a"), d.join("deps/z")).unwrap();
    assert_eq!(changed(&["deps"], rename), TAG);
}

#[test]
fn whether_a_file_is_executable_is_covered_and_no_more_of_its_mode() {
    let mode = |mode| {
        move |d: &TempDir| {
            fs::set_permissions(d.join("deps/a"), Permissions::from_mode(mode)).unwrap()
        }
    };
    assert_eq!(changed(&["deps"], mode(0o755)), TAG);
    assert_eq!(changed(&["deps"], mode(0o600)), NEITHER);
}

#[test]
fn a_file_that_no_input_names_is_not_covered() {
    assert_eq!(changed(&["deps"], write("other", "2")), NEITHER);
    assert_eq!(changed(&[], write("deps/a", "2")), NEITHER);
    assert_eq!(changed(&["."], write(".git/x", "")), NEITHER);
}

#[test]
fn the_paths_of_the_inputs_are_covered_however_they_are_written() {
    let dir = context();
    let all = names(&dir, &["deps", "other"]);
    assert_eq!(names(&dir, &["./other", "deps/", "deps"]), all);
    assert_ne!(names(&dir, &["deps"]).0, all.0);
}

#[test]
fn a_link_is_the_text_of_its_target_and_none_leads_out_of_the_context() {
    let (dir, outside) = (context(), TempDir::new());
    outside.write("f", "1");
    symlink(outside.join("f"), dir.join("deps/link")).unwrap();
    let before = names(&dir, &["deps"]).1.unwrap();
    outside.write("f", "2");
    assert_eq!(names(&dir, &["deps"]).1, Ok(before));
    symlink(outside.path(), dir.join("out")).unwrap();
    let out = names(&dir, &["out/f"]).1.unwrap_err();
    assert_contains!(out, "leads out of the build context");
}

#[test]
fn an_input_that_is_not_there_is_reported_with_its_recipe() {
    let why = names(&context(), &["absent"]).1.unwrap_err();
    assert_contains!(why, "'Dockerfile'");
    assert_contains!(why, "absent");
}
