//! The function path on the command line (spec 11.2): a function a
//! namespace the entry module re-exports holds is named by its
//! namespaces and its name, as words or joined by `.`, wherever the CLI
//! takes a function — `run` / `eval`, their help (11.6), `envs` (11.4),
//! `secrets` (11.10) and completion (11.7).

use crate::harness::*;
use lask_testing::assert_contains;

fn completed(args: &str) -> String {
    let dir = project(PROJECT);
    let mut words = vec!["__complete", "--"];
    words.extend(args.split(' '));
    dir.lask(words).out
}

const PROJECT: &[(&str, &str)] = &[
    (
        "main.lask",
        r#"export * as db from "./db.lask"
// Build it.
build(): String = "build"
"#,
    ),
    (
        "db.lask",
        r#"export * as tools from "./tools.lask"
// Apply pending migrations.
migrate(--dry_run: Bool = false): String = dry_run ? "dry" : "migrated"
// Load seed data.
seed(): String = "seeded"
version = "1"
internal reset(): String = "reset"
"#,
    ),
    (
        "tools.lask",
        r#"// Run the tool.
run_it(name: String): String = "tool #{name}"
"#,
    ),
];

mod a_function_in_a_namespace {
    use super::*;

    #[test]
    fn is_named_by_its_namespace_and_its_name_as_words() {
        let r = project(PROJECT).lask("eval --output text db migrate --dry-run");
        assert_eq!((r.code, &*r.out), (0, "dry\n"));
    }

    #[test]
    fn is_still_named_by_its_qualified_name_in_one_word() {
        let r = project(PROJECT).lask("eval --output text db.migrate");
        assert_eq!((r.code, &*r.out), (0, "migrated\n"));
    }

    #[test]
    fn is_named_through_any_number_of_namespaces_in_either_form_or_both() {
        for path in [
            "db tools run-it",
            "db.tools run-it",
            "db tools.run-it",
            "db.tools.run-it",
        ] {
            let r = project(PROJECT).lask(&*format!("eval --output text {path} x"));
            assert_eq!((r.code, &*r.out), (0, "tool x\n"), "{path}");
        }
    }

    #[test]
    fn takes_the_words_after_the_name_as_its_arguments() {
        let r = project(PROJECT).lask("eval --output text db tools run-it seed");
        assert_eq!((r.code, &*r.out), (0, "tool seed\n"));
    }

    #[test]
    fn is_a_usage_error_that_lists_the_group_when_the_path_stops_at_a_namespace() {
        let r = project(PROJECT).lask("run db");
        assert_eq!(r.code, 4);
        assert_contains!(
            r.err,
            "'db' is a group of functions: name one of them (migrate, seed, tools)"
        );
        let other = project(PROJECT).lask("run db tools");
        assert_contains!(
            other.err,
            "'db tools' is a group of functions: name one of them (run-it)"
        );
    }

    #[test]
    fn suggests_the_function_path_as_words() {
        let r = project(PROJECT).lask("run db migrat");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "no such function: 'db migrat'");
        assert_contains!(r.err, "did you mean 'db migrate'?");
    }

    #[test]
    fn says_a_value_in_a_namespace_is_not_a_function() {
        let r = project(PROJECT).lask("run db version");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "'db version' is a value, not a function");
    }

    #[test]
    fn says_an_internal_function_in_a_namespace_is_internal_naming_its_module() {
        for args in ["run db reset", "run db reset --help", "envs list db reset"] {
            let r = project(PROJECT).lask(args);
            assert_eq!((args, r.code), (args, 4));
            assert_contains!(
                r.err,
                "'db reset' is internal: the command line calls the public functions of db.lask"
            );
        }
    }
}

mod the_help {
    use super::*;

    #[test]
    fn lists_the_functions_of_a_namespace_as_words() {
        let r = project(PROJECT).lask("run db --help");
        assert_eq!(r.code, 0);
        assert_eq!(
            lines(&r.out),
            [
                "Functions in db:",
                "  db migrate       Apply pending migrations.",
                "  db seed          Load seed data.",
                "  db tools run-it  Run the tool."
            ]
        );
    }

    #[test]
    fn describes_a_function_in_a_namespace_with_its_path_as_words() {
        let r = project(PROJECT).lask("run db migrate --help");
        assert_eq!(r.code, 0);
        assert!(
            has(&lines(&r.out), "db migrate - Apply pending migrations."),
            "{:?}",
            lines(&r.out)
        );
        assert!(
            has(&lines(&r.out), "  lask run db migrate [--dry-run]"),
            "{:?}",
            lines(&r.out)
        );
    }

    #[test]
    fn lists_them_among_the_modules_functions() {
        let r = project(PROJECT).lask("run --help");
        assert!(
            has(&lines(&r.out), "  db tools run-it  Run the tool."),
            "{:?}",
            lines(&r.out)
        );
    }

    #[test]
    fn keeps_the_name_as_declared_in_json() {
        let r = project(PROJECT).lask("run --output json db migrate --help");
        assert_contains!(r.out, "\"function\":\"db.migrate\"");
    }
}

mod envs_and_secrets {
    use super::*;

    #[test]
    fn take_the_function_path_as_words() {
        let r = project(PROJECT).lask("envs list db migrate");
        assert_eq!(r.code, 0);
        let other = project(PROJECT).lask("secrets list db tools run-it");
        assert_eq!(other.code, 0);
    }

    #[test]
    fn refuse_a_word_after_the_function() {
        let r = project(PROJECT).lask("envs list db migrate extra");
        assert_eq!(r.code, 4);
        assert_contains!(r.err, "unexpected argument 'extra'");
    }
}

mod completion {
    use super::*;

    #[test]
    fn offers_a_namespace_among_the_functions_then_the_names_in_it() {
        assert_eq!(completed("run "), "build\tBuild it.\ndb\n:4\n");
        assert_eq!(
            completed("run db "),
            "migrate\tApply pending migrations.\nseed\tLoad seed data.\ntools\n:4\n"
        );
        assert_eq!(
            completed("envs list db tools "),
            "run-it\tRun the tool.\n:4\n"
        );
    }

    #[test]
    fn offers_the_qualified_names_once_a_is_typed() {
        assert_eq!(
            completed("run db.t"),
            "db.tools.run-it\tRun the tool.\n:4\n"
        );
    }

    #[test]
    fn offers_the_parameters_of_the_function_the_path_names() {
        assert_contains!(completed("run db migrate --"), "--dry-run");
    }
}
