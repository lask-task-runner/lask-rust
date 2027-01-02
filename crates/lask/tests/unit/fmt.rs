//! The files that `lask fmt` takes from a directory (spec 11.11).

use std::os::unix::fs::symlink;

use lask::fmt::lask_files;
use lask_testing::files::TempDir;

fn found(dir: &TempDir) -> Vec<String> {
    let mut files = vec![];
    lask_files(dir.path(), &mut files);
    let within = |f: &std::path::PathBuf| f.strip_prefix(dir.path()).unwrap().to_owned();
    let names = files.iter().map(within);
    names.map(|f| f.to_str().unwrap().to_string()).collect()
}

#[test]
fn takes_the_modules_in_order_without_dot_directories_and_links() {
    let dir = TempDir::new();
    for file in [
        "main.lask",
        "b/b.lask",
        "a/a.lask",
        "a/deep/d.lask",
        ".lask/deps/dep.lask",
        ".hidden/h.lask",
        "real/r.lask",
        "notes.txt",
        "a/x.lask.bak",
    ] {
        dir.write(file, "x = 1\n");
    }
    symlink("real", dir.join("link")).unwrap();
    let expected = [
        "a/a.lask",
        "a/deep/d.lask",
        "b/b.lask",
        "main.lask",
        "real/r.lask",
    ];
    assert_eq!(found(&dir), expected);
}

#[test]
fn takes_a_module_whose_own_name_begins_with_a_dot() {
    let dir = TempDir::new();
    dir.write(".dot.lask", "x = 1\n");
    assert_eq!(found(&dir), [".dot.lask"]);
}
