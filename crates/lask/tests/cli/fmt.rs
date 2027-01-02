//! `lask fmt` on a project (spec 11.11): which files it takes, how it
//! lists them, and its exit codes. Formatting itself is covered in
//! process by "Language.Lask.Syntax.PrinterSpec" and
//! "Command.Lask.FmtSpec"; the basic runs by "Cli.CheckFmtSpec".

use crate::harness::*;
use lask_testing::assert_contains;

use std::fs::{Permissions, read, set_permissions};
use std::os::unix::fs::{PermissionsExt, symlink};

const PROJECT: &[(&str, &str)] = &[
    ("main.lask", "x=1\n"),
    ("sub/s.lask", "y=2\n"),
    (".hidden/h.lask", "z=3\n"),
    ("real/r.lask", "w=4\n"),
];

#[test]
fn enters_neither_a_directory_whose_name_begins_with_a_dot_nor_a_link_to_a() {
    let dir = project(PROJECT);
    symlink("real", dir.join("link")).unwrap();
    let r = dir.lask("fmt");
    assert_eq!(
        (r.code, &*r.out),
        (0, "main.lask\nreal/r.lask\nsub/s.lask\n")
    );
    assert_eq!(dir.read(".hidden/h.lask"), "z=3\n");
}

#[test]
fn formats_what_a_link_to_a_file_leads_to_only_when_the_link_is_named() {
    let root = project(&[("out/o.lask", "v=5\n")]);
    let dir = root.at("p");
    dir.write_all(PROJECT);
    symlink("../out/o.lask", dir.join("o.lask")).unwrap();
    let r = dir.lask("fmt");
    assert_eq!(
        (r.code, &*r.out),
        (0, "main.lask\nreal/r.lask\nsub/s.lask\n")
    );
    assert_eq!(root.read("out/o.lask"), "v=5\n");
    dir.lask("fmt o.lask");
    assert_eq!(root.read("out/o.lask"), "v = 5\n");
}

#[test]
fn does_not_read_a_file_without_an_end() {
    let dir = project(PROJECT);
    let r = dir.lask("fmt /dev/zero");
    assert_eq!(
        (r.code, &*r.err),
        (3, "E-IO-FS: /dev/zero: too long to be a source file\n")
    );
}

#[test]
fn lists_the_files_as_a_json_array_of_paths_with_output_json() {
    let dir = project(PROJECT);
    let r = dir.lask("fmt --check --output json");
    assert_eq!(
        (r.code, &*r.out),
        (1, "[\"main.lask\",\"real/r.lask\",\"sub/s.lask\"]\n")
    );
}

#[test]
fn lists_nothing_and_exits_0_for_a_project_that_is_formatted_also_after() {
    let dir = project(PROJECT);
    dir.lask("fmt");
    assert_eq!(dir.lask("fmt --check"), ran(0, "", ""));
    let j = dir.lask("fmt --output json");
    assert_eq!((j.code, &*j.out), (0, "[]\n"));
}

#[test]
fn reports_a_path_that_does_not_exist_as_a_usage_error_and_formats_nothing() {
    let dir = project(PROJECT);
    let r = dir.lask("fmt main.lask nope.lask");
    assert_eq!(r.code, 4);
    assert_contains!(r.err, "E-CLI-USAGE");
    assert_eq!(dir.read("main.lask"), "x=1\n");
}

#[test]
fn takes_no_path_with_stdin() {
    let dir = project(PROJECT);
    let r = dir.lask_with("fmt --stdin main.lask", "x=1\n");
    assert_eq!(r.code, 4);
    assert_eq!(r.out, "");
}

#[test]
fn checks_standard_input_with_stdin_check_writing_nothing() {
    let dir = project(PROJECT);
    assert_eq!(
        dir.lask_with("fmt --stdin --check", "x = 1\n"),
        ran(0, "", "")
    );
    let r = dir.lask_with("fmt --stdin --check", "x=1\n");
    assert_eq!((r.code, &*r.out), (1, ""));
}

#[test]
fn reports_a_syntax_error_on_standard_input_writing_nothing_to_stdout() {
    let dir = project(PROJECT);
    let r = dir.lask_with("fmt --stdin", "x = (\n");
    assert_eq!((r.code, &*r.out), (1, ""));
    assert_contains!(r.err, "E-SYNTAX");
}

#[test]
fn exits_3_for_a_file_it_cannot_read_and_formats_the_others() {
    let dir = project(PROJECT);
    dir.write("locked.lask", "q=5\n");
    let locked = dir.join("locked.lask");
    set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();
    if read(&locked).is_ok() {
        // There is no such file for root.
        return;
    }
    let r = dir.lask("fmt");
    assert_eq!(r.code, 3);
    assert_contains!(r.err, "E-IO-FS");
    assert_eq!(dir.read("main.lask"), "x = 1\n");
}
