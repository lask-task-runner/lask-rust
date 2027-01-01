//! The command-word scan of spec 10.9. The table of worked examples
//! there has a test for each row.

use crate::build::{text, var};
use lask_syntax::ast::TextPart;
use lask_syntax::command_words::{command_words, program_words, valid_command_name};

/// The candidates of a command string, none when it cannot be analysed.
fn candidates(parts: &[TextPart]) -> Vec<String> {
    let words = command_words(parts).unwrap_or_default().into_iter();
    words.filter(|w| w.candidate).map(|w| w.text).collect()
}

fn words(src: &str) -> Vec<String> {
    candidates(&[text(src)])
}

fn words_with_hole(before: &str, after: &str) -> Vec<String> {
    candidates(&[text(before), TextPart::Interp(var("x")), text(after)])
}

fn analysable(src: &str) -> bool {
    command_words(&[text(src)]).is_ok()
}

fn programs_of(parts: &[TextPart]) -> Vec<String> {
    let shown = |raw: bool, _: &_| if raw { "#!{x}" } else { "#{x}" }.to_string();
    match program_words(&shown, parts) {
        Ok(words) => words.into_iter().map(|w| w.text).collect(),
        Err(_) => vec!["(unanalysable)".into()],
    }
}

fn programs(src: &str) -> Vec<String> {
    programs_of(&[text(src)])
}

fn programs_with_hole(before: &str, after: &str) -> Vec<String> {
    programs_of(&[text(before), TextPart::Interp(var("x")), text(after)])
}

// command words (spec 10.9)

#[test]
fn takes_the_leading_word_of_a_single_segment() {
    assert_eq!(words("go test -v ./..."), vec!["go"]);
}

#[test]
fn takes_the_leading_word_of_every_segment() {
    assert_eq!(
        words("cd web && npm ci && npm test"),
        vec!["cd", "npm", "npm"]
    );
}

#[test]
fn splits_on_and() {
    assert_eq!(words("a || b"), vec!["a", "b"]);
    assert_eq!(words("a | b"), vec!["a", "b"]);
    assert_eq!(words("a ; b"), vec!["a", "b"]);
    assert_eq!(words("a & b"), vec!["a", "b"]);
}

#[test]
fn does_not_split_at_the_or_of_a_redirection_operator() {
    assert_eq!(words("go test 2>&1"), vec!["go"]);
    assert_eq!(words("go test 2>&1 | tee log"), vec!["go", "tee"]);
    assert_eq!(words("go test &> log"), vec!["go"]);
    assert_eq!(words("cat <&3 && echo >| out"), vec!["cat", "echo"]);
    assert_eq!(words("go test >& log"), vec!["go"]);
}

#[test]
fn still_splits_at_a_background_after_a_redirection_target() {
    assert_eq!(words("go run . > log & npm start"), vec!["go", "npm"]);
}

#[test]
fn skips_leading_assignment_words() {
    assert_eq!(words("FOO=1 PATH=/x npm ci"), vec!["npm"]);
}

#[test]
fn does_not_split_a_word_on_whitespace_inside_quotes() {
    assert_eq!(words("MSG=\"hello world\" npm ci"), vec!["npm"]);
}

#[test]
fn ignores_separators_inside_a_quoted_region() {
    assert_eq!(words("echo \"npm ci && go test\""), vec!["echo"]);
}

#[test]
fn ignores_separators_inside_a_single_quoted_region() {
    assert_eq!(words("echo 'a && b'"), vec!["echo"]);
}

#[test]
fn scans_a_command_substitution_and_keeps_it_inside_one_word() {
    assert_eq!(words("npm ci --prefix $(pwd)/web"), vec!["npm", "pwd"]);
}

#[test]
fn does_not_invent_a_command_position_after_a_substitution() {
    assert_eq!(words("`which go` test"), vec!["which"]);
}

#[test]
fn scans_a_grouping() {
    assert_eq!(words("(cd web && npm ci)"), vec!["cd", "npm"]);
}

#[test]
fn treats_a_wrapper_as_the_command_word_not_the_program_it_runs() {
    assert_eq!(words("sudo go build"), vec!["sudo"]);
    assert_eq!(words("env FOO=1 go test"), vec!["env"]);
    assert_eq!(words("timeout 60 npm ci"), vec!["timeout"]);
    assert_eq!(words("xargs go test"), vec!["xargs"]);
}

#[test]
fn treats_shell_keywords_as_ordinary_words() {
    assert_eq!(
        words("for f in *.go; do go build $f; done"),
        vec!["for", "do", "done"]
    );
}

#[test]
fn rejects_a_path_as_a_candidate() {
    assert!(words("/usr/bin/npm ci").is_empty());
}

#[test]
fn rejects_a_quoted_command_word_as_a_candidate() {
    assert!(words("\"npm\" ci").is_empty());
}

#[test]
fn rejects_a_word_containing_an_interpolation_hole() {
    assert!(words_with_hole("", " -chdir=infra init").is_empty());
}

#[test]
fn still_finds_later_command_words_when_the_first_is_a_hole() {
    assert_eq!(words_with_hole("", " init && npm ci"), vec!["npm"]);
}

#[test]
fn keeps_a_word_plain_when_a_hole_is_elsewhere_in_the_segment() {
    assert_eq!(words_with_hole("npm ci --prefix ", ""), vec!["npm"]);
}

#[test]
fn reports_an_unterminated_quoted_region_as_not_analysable() {
    assert!(!analysable("echo \"unterminated"));
    assert!(!analysable("echo 'unterminated"));
}

#[test]
fn reports_an_unterminated_nested_region_as_not_analysable() {
    assert!(!analysable("echo $(pwd"));
    assert!(!analysable("echo `pwd"));
}

#[test]
fn treats_an_escaped_character_as_making_the_word_non_plain() {
    assert!(words("n\\pm ci").is_empty());
}

#[test]
fn finds_nothing_in_an_empty_command_string() {
    assert!(words("").is_empty());
}

// programs (spec 11.4)

#[test]
fn takes_every_command_word_candidate_or_not() {
    assert_eq!(
        programs("cd web && tools/build.sh && /usr/bin/npm ci"),
        vec!["cd", "tools/build.sh", "/usr/bin/npm"]
    );
}

#[test]
fn shows_a_hole_in_a_word_as_written() {
    assert_eq!(
        programs_with_hole("", "/lask sync && go test"),
        vec!["#{x}/lask", "go"]
    );
}

#[test]
fn looks_past_a_reserved_word_to_the_command_after_it() {
    assert_eq!(
        programs("git diff --quiet || { echo changed >&2; exit 1; }"),
        vec!["git", "echo", "exit"]
    );
    assert_eq!(
        programs("if test -f x; then make; else FOO=1 cc x.c; fi"),
        vec!["test", "make", "cc"]
    );
    assert_eq!(programs("! grep -q x f"), vec!["grep"]);
    assert_eq!(
        programs("while read l; do echo $l; done < f"),
        vec!["read", "echo"]
    );
    assert_eq!(
        programs("{ make; } >out 2>&1 && 2> err go vet"),
        vec!["make", "go"]
    );
}

#[test]
fn takes_nothing_from_a_segment_that_starts_with_for_or_case() {
    assert_eq!(programs("for f in *.go; do gofmt $f; done"), vec!["gofmt"]);
}

#[test]
fn does_not_split_at_the_or_of_a_redirection() {
    assert_eq!(programs("go test 2>&1 | tee log"), vec!["go", "tee"]);
    assert_eq!(programs("make &> log"), vec!["make"]);
    assert_eq!(programs("cat <&3 && echo >| out"), vec!["cat", "echo"]);
}

#[test]
fn reports_an_unterminated_region_as_not_analysable() {
    assert_eq!(programs("echo 'x"), vec!["(unanalysable)"]);
}

// command name validity (spec chapter 5)

#[test]
fn accepts_names_that_a_command_string_could_carry() {
    for name in ["go", "docker-compose", "7z", "g++", "pip3", "mvn.cmd"] {
        assert!(valid_command_name(name), "{name}");
    }
}

#[test]
fn rejects_names_that_could_never_be_recognized() {
    for name in [
        "",
        "my prog",
        "a=b",
        "/usr/bin/x",
        "foo*bar baz",
        "a&&b",
        "'q'",
    ] {
        assert!(!valid_command_name(name), "{name}");
    }
}
