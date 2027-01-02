//! lask check and lask fmt (spec 11.1, 11.11).

use crate::harness::*;
use lask_testing::assert_contains;

mod check {
    use super::*;

    #[test]
    fn check_reports_validity() {
        let dir = project(&[("main.lask", "a = 1\n")]);
        let r = dir.lask("check");
        assert_eq!(r, ran(0, "the module is valid\n", ""));
    }

    #[test]
    fn check_reports_advisories_and_still_exits_0() {
        let dir = project(&[(
            "main.lask",
            r#"f(): String = do {
  async "x"
  "done"
}
"#,
        )]);
        let r = dir.lask("check");
        assert_eq!(
            r,
            ran(
                0,
                r"main.lask:2:3-2:12: W-ASYNC-UNUSED [static]: this statement discards an async handle, so it is never awaited
the module is valid
",
                ""
            )
        );
        let j = dir.lask("check --output json");
        assert_eq!(j.code, 0);
        for part in [
            "\"code\":\"W-ASYNC-UNUSED\"",
            "\"severity\":\"warning\"",
            "\"stage\":\"static\"",
        ] {
            assert_contains!(j.out, part);
        }
    }

    #[test]
    fn check_reports_diagnostics_as_json_with_output_json() {
        let dir = project(&[("main.lask", "x: Number = \"s\"\n")]);
        let r = dir.lask("check --output json");
        assert_eq!(r.code, 1);
        assert_contains!(r.out, "E-TYPE-MISMATCH");
    }

    #[test]
    fn check_shows_at_most_50_errors_then_how_many_more_there_are() {
        let function = |i| format!("f{i}(): Number = \"s\"\n");
        let source: String = (1..=53).map(function).collect();
        let dir = project(&[("main.lask", &source)]);
        let r = dir.lask("check");
        assert_eq!(r.code, 1);
        let shown = lines(&r.out);
        let errors = picked(&shown, |line| line.contains("E-TYPE-MISMATCH"));
        assert_eq!(errors.len(), 50);
        assert_eq!(shown.last().unwrap(), "... and 3 more errors");
        let all = dir.lask("check --output json").json();
        let codes = all.as_array().unwrap().iter().map(|e| text(e, "code"));
        assert_eq!(codes.filter(|code| *code == "E-TYPE-MISMATCH").count(), 53);
    }

    #[test]
    fn check_suggests_a_correction_for_a_misspelt_name() {
        let dir = project(&[(
            "main.lask",
            r#"hello = "hi"
main() = helo
"#,
        )]);
        let r = dir.lask("check");
        assert_eq!(r.code, 1);
        assert_contains!(
            r.out,
            "undefined name: 'helo'\n  note: did you mean 'hello'?"
        );
        let j = dir.lask("check --output json");
        assert_contains!(j.out, "\"suggestions\":[\"hello\"]");
    }

    #[test]
    fn check_keeps_notes_in_json() {
        let dir = project(&[(
            "main.lask",
            r#"import { a } from "./missing.lask"
b = a
"#,
        )]);
        let j = dir.lask("check --output json");
        assert_eq!(j.code, 1);
        assert_contains!(j.out, "\"notes\":[");
    }
}

mod fmt {
    use super::*;
    const MESSY: &str = r"a  =  1
b = [1,2]
";
    const TIDY: &str = r"a = 1
b = [1, 2]
";
    const PROJECT: &[(&str, &str)] = &[
        ("main.lask", MESSY),
        ("lib/util.lask", MESSY),
        ("ok.lask", TIDY),
        (".lask/deps/x/main.lask", MESSY),
        ("notes.txt", MESSY),
    ];

    #[test]
    fn formats_every_lask_file_of_the_project_in_place_and_lists_those_it() {
        let dir = project(PROJECT);
        let r = dir.lask("fmt");
        assert_eq!(
            r,
            ran(
                0,
                r"lib/util.lask
main.lask
",
                ""
            )
        );
        for f in ["main.lask", "lib/util.lask", "ok.lask"] {
            assert_eq!(dir.read(f), TIDY);
        }
        assert_eq!(dir.read(".lask/deps/x/main.lask"), MESSY);
        assert_eq!(dir.read("notes.txt"), MESSY);
        let again = dir.lask("fmt");
        assert_eq!(again, ran(0, "", ""));
    }

    #[test]
    fn check_lists_the_files_that_are_not_formatted_changes_none_and_exits_1() {
        let dir = project(PROJECT);
        let r = dir.lask("fmt --check --output json");
        assert_eq!(r, ran(1, "[\"lib/util.lask\",\"main.lask\"]\n", ""));
        assert_eq!(dir.read("main.lask"), MESSY);
        let clean = dir.lask("fmt --check ok.lask");
        assert_eq!(clean, ran(0, "", ""));
    }

    #[test]
    fn formats_the_files_and_directories_it_is_given() {
        let dir = project(PROJECT);
        let r = dir.lask("fmt lib");
        assert_eq!(r, ran(0, "lib/util.lask\n", ""));
        assert_eq!(dir.read("main.lask"), MESSY);
        let missing = dir.lask("fmt nope.lask");
        assert_eq!(missing.code, 4);
    }

    #[test]
    fn stdin_formats_standard_input_to_standard_output() {
        let dir = project(&[]);
        let r = dir.lask_with("fmt --stdin", MESSY);
        assert_eq!(r, ran(0, TIDY, ""));
        let c = dir.lask_with("fmt --stdin --check", MESSY);
        assert_eq!(c.code, 1);
    }

    #[test]
    fn leaves_a_file_with_a_syntax_error_as_it_is_reports_it_and_exits_1() {
        let dir = project(&[("main.lask", "a = \n"), ("b.lask", MESSY)]);
        let r = dir.lask("fmt");
        assert_eq!(r.code, 1);
        assert_eq!(r.out, "b.lask\n");
        assert_contains!(r.err, "main.lask:");
        assert_contains!(r.err, "E-SYNTAX-UNEXPECTED-TOKEN");
        assert_eq!(dir.read("main.lask"), "a = \n");
    }
}
