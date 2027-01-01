//! The shell reading of a command string (spec 6.6, "Shell syntax"):
//! each syntax error the section lists, the constructs it stops at, and
//! the simple commands it gives the command schemas of chapter 5.

use crate::build::{text, var};
use lask_syntax::ast::TextPart;
use lask_syntax::shell::{ShellReading, ShellWord, read_shell};

fn reading(src: &str) -> ShellReading {
    read_shell(&[text(src)])
}

/// The problem a command string has, if any.
fn problem(src: &str) -> Option<String> {
    problem_of(&reading(src))
}

fn problem_of(r: &ShellReading) -> Option<String> {
    r.problem.as_ref().map(|(_, why)| why.clone())
}

/// A string with one hole in it; `raw` writes it `#!{x}`.
fn with_hole(raw: bool, before: &str, after: &str) -> ShellReading {
    let hole = if raw { TextPart::Raw } else { TextPart::Interp };
    read_shell(&[text(before), hole(var("x")), text(after)])
}

/// Each simple command: its name and arguments as the literal text they
/// have, or `?` when they have none.
fn commands(r: ShellReading) -> Vec<Vec<String>> {
    let word = |w: &ShellWord| match w.literal {
        true => w.prefix.clone(),
        false => "?".into(),
    };
    let words = r
        .commands
        .iter()
        .map(|c| [&c.name].into_iter().chain(&c.args));
    words.map(|ws| ws.map(word).collect()).collect()
}

/// The names of the simple commands.
fn names(r: &ShellReading) -> Vec<&str> {
    r.commands.iter().map(|c| &*c.name.prefix).collect()
}

// well-formed command strings

#[test]
fn accepts_lists_pipelines_and_groups() {
    for src in [
        "go test ./...",
        "cd web && npm ci && npm test",
        "a || b; c & d",
        "a | b | c",
        "make;",
        "sleep 1 &",
        "(cd web && npm ci) > log 2>&1",
        "(a; b)",
        "FOO=1 npm ci",
        "FOO=1",
        "> out.txt",
        "cat <in >out 2>/dev/null",
        "exec 3>&- 1>&2",
        "echo $( )",
        "echo `` x",
        "echo $(( ))",
        "echo ${x:-a && b}",
        "echo \"a && b\" 'c | d'",
        "echo a\\;b",
        "a &&\nb",
        r"a |

  b",
        "a;\nb",
        "a &\nb",
    ] {
        assert_eq!(problem(src), None, "{src}");
    }
}

// syntax errors (spec 6.6)

#[test]
fn reports_a_quoted_or_nested_region_left_open() {
    assert_eq!(
        problem("echo \"abc").as_deref(),
        Some("unterminated quoted region")
    );
    assert_eq!(
        problem("echo 'abc").as_deref(),
        Some("unterminated quoted region")
    );
    assert_eq!(
        problem("echo $(pwd").as_deref(),
        Some("unterminated command substitution")
    );
    assert_eq!(
        problem("echo `pwd").as_deref(),
        Some("unterminated command substitution")
    );
    assert_eq!(
        problem("echo ${x").as_deref(),
        Some("unterminated parameter expansion")
    );
    assert_eq!(
        problem("echo $((1 + 2)").as_deref(),
        Some("unterminated arithmetic expansion")
    );
    assert_eq!(problem("(cd web").as_deref(), Some("unterminated group"));
}

#[test]
fn reports_a_with_no() {
    assert_eq!(
        problem("echo a)").as_deref(),
        Some("')' has no '(' to close")
    );
}

#[test]
fn reports_an_operator_with_no_command_before_it() {
    assert_eq!(
        problem("| grep x").as_deref(),
        Some("'|' has no command before it")
    );
    assert_eq!(
        problem("&& make").as_deref(),
        Some("'&&' has no command before it")
    );
    assert_eq!(
        problem("; a").as_deref(),
        Some("';' has no command before it")
    );
    assert_eq!(
        problem("a & && b").as_deref(),
        Some("'&&' has no command before it")
    );
    assert_eq!(
        problem("a ;; b").as_deref(),
        Some("';;' ends a case clause, and there is no case clause here")
    );
}

#[test]
fn reports_an_operator_with_no_command_after_it() {
    assert_eq!(
        problem("make &&").as_deref(),
        Some("'&&' is not followed by a command")
    );
    assert_eq!(
        problem("ls |").as_deref(),
        Some("'|' is not followed by a command")
    );
    assert_eq!(
        problem("a || ").as_deref(),
        Some("'||' is not followed by a command")
    );
    assert_eq!(
        problem("a && && b").as_deref(),
        Some("'&&' is not followed by a command")
    );
    assert_eq!(
        problem("a | && b").as_deref(),
        Some("'|' is not followed by a command")
    );
    assert_eq!(
        problem("(a &&)").as_deref(),
        Some("'&&' is not followed by a command")
    );
}

#[test]
fn reports_a_redirection_with_no_target() {
    assert_eq!(
        problem("cat >").as_deref(),
        Some("the redirection '>' has no target")
    );
    assert_eq!(
        problem("cat < | x").as_deref(),
        Some("the redirection '<' has no target")
    );
    assert_eq!(
        problem("cat > > f").as_deref(),
        Some("the redirection '>' has no target")
    );
    assert_eq!(
        problem("cat 2>&").as_deref(),
        Some("the redirection '>&' has no target")
    );
}

#[test]
fn reports_an_empty_group() {
    assert_eq!(
        problem("( )").as_deref(),
        Some("a group must contain a command")
    );
}

#[test]
fn reports_an_error_inside_a_command_substitution() {
    assert_eq!(
        problem("echo $(| x)").as_deref(),
        Some("'|' has no command before it")
    );
}

#[test]
fn reports_a_newline_that_ends_a_command_as_a_braced_command_can_hold() {
    let why = "a newline after a command starts another one, and only the exit code of the last is checked: join them with '&&', or run each as a command of its own";
    assert_eq!(problem("npm ci\nnpm test").as_deref(), Some(why));
    assert_eq!(problem("a\n\nb").as_deref(), Some(why));
    assert_eq!(problem("(a)\nb").as_deref(), Some(why));
    assert_eq!(problem("echo 'x\ny'"), None);
}

#[test]
fn reports_lasks_pipes_which_the_shell_would_read_as_a_pipe_and_a() {
    assert_eq!(
        problem("uname -s |> trim").as_deref(),
        Some(
            "'|>' is a lask operator, which a command string hands to the shell: to apply it to the command's output, close the command with braces first, as in ${ ... } |> f"
        )
    );
    assert_eq!(
        problem("uname -s <| trim").as_deref(),
        Some(
            "'<|' is a lask operator, which a command string hands to the shell: to apply it to the command's output, close the command with braces first, as in f <| ${ ... }"
        )
    );
    assert_eq!(problem("echo '|>' \"<|\"").as_deref(), None);
    assert_eq!(problem("a | > out").as_deref(), None);
}

// where reading stops (determinacy, spec 10.9)

#[test]
fn stops_at_a_reserved_word_in_command_position() {
    assert_eq!(
        problem("for f in *.go; do go build $f; done &&").as_deref(),
        None
    );
    assert_eq!(problem("case $x in a) b;; esac").as_deref(), None);
    assert_eq!(problem("if true; then a; fi |").as_deref(), None);
    assert_eq!(problem("! grep -q x f &&").as_deref(), None);
}

#[test]
fn stops_at_a_here_document_and_at_process_substitution() {
    assert_eq!(problem("cat <<EOF &&").as_deref(), None);
    assert_eq!(problem("diff <(a) >(b) |").as_deref(), None);
}

#[test]
fn stops_at_a_hole_written_e() {
    assert_eq!(problem_of(&with_hole(true, "echo ", " &&")), None);
    assert_eq!(problem_of(&with_hole(true, "echo '", "")), None);
}

#[test]
fn does_not_stop_at_an_escaped_hole_which_is_one_word() {
    let problem = |before, after| problem_of(&with_hole(false, before, after)).unwrap();
    assert_eq!(problem("echo ", " &&"), "'&&' is not followed by a command");
    assert_eq!(problem("echo '", ""), "unterminated quoted region");
}

#[test]
fn stops_at_constructs_only_some_shells_have() {
    assert_eq!(problem("a |& b").as_deref(), None);
    assert_eq!(problem("echo $'a\\'b' |").as_deref(), None);
    assert_eq!(problem("f() { a; }").as_deref(), None);
    assert_eq!(problem("arr=(a b) |").as_deref(), None);
}

#[test]
fn reads_a_comment_to_the_end_of_its_line() {
    assert_eq!(problem("echo hi # it's && |").as_deref(), None);
    assert_eq!(
        problem("echo hi; # note\n| x").as_deref(),
        Some("'|' has no command before it")
    );
}

#[test]
fn reports_what_comes_before_the_stop() {
    assert_eq!(
        problem("&& if").as_deref(),
        Some("'&&' has no command before it")
    );
}

// simple commands

#[test]
fn gives_each_command_word_with_its_arguments() {
    assert_eq!(
        commands(reading(
            "FOO=1 go test -v ./... 2>&1 | tee log && echo done"
        )),
        vec![
            vec!["go", "test", "-v", "./..."],
            vec!["tee", "log"],
            vec!["echo", "done"]
        ]
    );
}

#[test]
fn includes_the_commands_of_substitutions() {
    assert_eq!(
        commands(reading("npm ci --prefix $(pwd)/web")),
        vec![vec!["npm", "ci", "--prefix", "?"], vec!["pwd"]]
    );
}

#[test]
fn removes_quotes_from_literal_words() {
    assert_eq!(
        commands(reading("go test -run 'Test A' \"-v\"")),
        vec![vec!["go", "test", "-run", "Test A", "-v"]]
    );
}

#[test]
fn keeps_the_literal_start_of_a_word_with_a_hole_in_it() {
    let r = with_hole(false, "go test -count=", "");
    let last = r.commands[0].args.last().unwrap();
    assert_eq!(r.commands.len(), 1);
    assert_eq!(
        (&*last.prefix, last.literal, last.single),
        ("-count=", false, true)
    );
}

#[test]
fn marks_an_unquoted_expansion_as_possibly_several_fields() {
    let r = reading(r#"go test $FLAGS "$ONE""#);
    assert_eq!(r.commands.len(), 1);
    let single: Vec<bool> = r.commands[0].args.iter().map(|w| w.single).collect();
    assert_eq!(single, [true, false, true]);
}

#[test]
fn marks_the_command_reading_stopped_in_as_cut() {
    let cut = |r: ShellReading| r.commands.iter().map(|c| c.cut).collect::<Vec<_>>();
    assert_eq!(cut(with_hole(true, "go test -run ", "")), [true]);
    assert_eq!(cut(reading("go test")), [false]);
}

/// The words of the first command, name first.
fn words_of(src: &str) -> Vec<ShellWord> {
    let command = reading(src).commands.remove(0);
    [vec![command.name], command.args].concat()
}

/// Whether the n-th word is literal, plain, and a single field.
fn flags(n: usize, src: &str) -> (bool, bool, bool) {
    let w = &words_of(src)[n];
    (w.literal, w.plain, w.single)
}

// quoting (spec 6.6)

#[test]
fn removes_single_quotes_keeping_everything_inside_them_as_it_is() {
    assert_eq!(
        commands(reading("echo 'a $b `c` \\d'")),
        vec![vec!["echo", "a $b `c` \\d"]]
    );
}

#[test]
fn removes_double_quotes_and_the_backslash_before_and_a_newline() {
    assert_eq!(
        commands(reading("echo \"a\\$b\\`c\\\"d\\\\e\"")),
        vec![vec!["echo", "a$b`c\"d\\e"]]
    );
}

#[test]
fn keeps_a_backslash_in_double_quotes_before_any_other_character() {
    assert_eq!(
        commands(reading("echo \"a\\nb\"")),
        vec![vec!["echo", "a\\nb"]]
    );
}

#[test]
fn removes_a_backslash_outside_quotes_keeping_the_character_after_it() {
    assert_eq!(
        commands(reading("echo a\\ b \\|c")),
        vec![vec!["echo", "a b", "|c"]]
    );
}

#[test]
fn keeps_a_lone_backslash_at_the_end_as_itself() {
    assert_eq!(commands(reading("echo a\\")), vec![vec!["echo", "a\\"]]);
}

#[test]
fn joins_quoted_and_unquoted_parts_into_one_word() {
    assert_eq!(
        commands(reading("echo a'b'\"c\"d")),
        vec![vec!["echo", "abcd"]]
    );
}

#[test]
fn reports_a_single_or_double_quote_left_open() {
    assert_eq!(
        problem("echo 'a").as_deref(),
        Some("unterminated quoted region")
    );
    assert_eq!(
        problem("echo \"a").as_deref(),
        Some("unterminated quoted region")
    );
    assert_eq!(
        problem("echo \"a\\\"").as_deref(),
        Some("unterminated quoted region")
    );
}

// what each word is marked as (spec 6.6)

#[test]
fn marks_a_word_with_nothing_special_as_literal_plain_and_single() {
    assert_eq!(flags(1, "echo abc"), (true, true, true));
}

#[test]
fn marks_a_quoted_or_escaped_word_as_literal_and_single_not_plain() {
    assert_eq!(flags(1, "echo 'a b'"), (true, false, true));
    assert_eq!(flags(1, "echo a\\ b"), (true, false, true));
}

#[test]
fn marks_an_unquoted_parameter_expansion_as_possibly_several_fields() {
    assert_eq!(flags(1, "echo $x"), (false, false, false));
    assert_eq!(flags(1, "echo ${x}"), (false, false, false));
    assert_eq!(flags(1, "echo $(date)"), (false, false, false));
}

#[test]
fn marks_a_quoted_expansion_as_one_field() {
    assert_eq!(flags(1, "echo \"$x\""), (false, false, true));
    assert_eq!(flags(1, "echo \"$(date)\""), (false, false, true));
}

#[test]
fn marks_an_arithmetic_expansion_as_one_field() {
    assert_eq!(flags(1, "echo $((1 + 2))"), (false, false, true));
}

#[test]
fn marks_a_pattern_as_possibly_several_fields_keeping_its_literal_start() {
    let words = words_of("ls src/*.c");
    let w = &words[1];
    assert_eq!((&*w.prefix, w.literal, w.single), ("src/", false, false));
}

#[test]
fn marks_a_tilde_at_the_start_of_a_word_as_an_expansion_and_not_one_inside() {
    assert!(!flags(1, "ls ~/x").0);
    assert!(flags(1, "ls a~b").0);
}

#[test]
fn marks_a_hole_as_one_field_not_literal() {
    let r = with_hole(false, "echo pre", "post");
    assert_eq!((r.commands.len(), r.commands[0].args.len()), (1, 1));
    let w = &r.commands[0].args[0];
    assert_eq!((&*w.prefix, w.literal, w.single), ("pre", false, true));
}

#[test]
fn reads_special_parameters_as_expansions() {
    for p in ["$@", "$*", "$#", "$?", "$$", "$!", "$-", "$0", "$1"] {
        assert!(!flags(1, &format!("echo {p}")).0, "{p}");
    }
}

#[test]
fn reads_a_that_starts_nothing_as_itself() {
    assert_eq!(
        commands(reading("echo a$ $ $%")),
        vec![vec!["echo", "a$", "$", "$%"]]
    );
}

// expansions read to their end (spec 6.6)

#[test]
fn reads_with_braces_quotes_and_escapes_inside_it() {
    assert_eq!(problem("echo ${x:-{a}} ok").as_deref(), None);
    assert_eq!(problem("echo ${x:-'}'} ok").as_deref(), None);
    assert_eq!(problem("echo ${x:-\"}\"} ok").as_deref(), None);
    assert_eq!(problem("echo ${x:-\\}} ok").as_deref(), None);
    assert_eq!(
        commands(reading("echo ${x:-'}'} ok")),
        vec![vec!["echo", "?", "ok"]]
    );
}

#[test]
fn reports_left_open() {
    assert_eq!(
        problem("echo ${x").as_deref(),
        Some("unterminated parameter expansion")
    );
}

#[test]
fn reads_with_nested_parentheses() {
    assert_eq!(problem("echo $(( (1 + 2) * 3 )) ok").as_deref(), None);
    assert_eq!(
        problem("echo $(( (1 + 2) * 3 )").as_deref(),
        Some("unterminated arithmetic expansion")
    );
}

#[test]
fn reads_the_commands_of_a_backquoted_substitution_with_its_escapes() {
    assert!(names(&reading(r"echo `date \`id\``")).contains(&"date"));
    assert_eq!(
        problem("echo `date").as_deref(),
        Some("unterminated command substitution")
    );
}

#[test]
fn reads_a_substitution_inside_double_quotes() {
    assert!(names(&reading(r#"echo "$(git rev-parse HEAD)""#)).contains(&"git"));
}

#[test]
fn reports_a_substitution_left_open() {
    assert_eq!(
        problem("echo $(date").as_deref(),
        Some("unterminated command substitution")
    );
}

#[test]
fn reports_an_error_inside_a_backquoted_substitution() {
    assert!(problem("echo `a &&`").as_deref().is_some());
}

#[test]
fn stops_at_which_only_some_shells_have() {
    assert!(!names(&reading("echo $'a' && rm x")).contains(&"rm"));
}

// redirections (spec 6.6)

#[test]
fn reads_every_posix_redirection_operator_leaving_its_target_out_of_the() {
    for op in [">", ">>", "<", "<>", ">|", ">&", "<&", "2>", "10>"] {
        let src = format!("cat {op} t x");
        assert_eq!(commands(reading(&src)), vec![vec!["cat", "x"]], "{src}");
        assert_eq!(problem(&src), None, "{src}");
    }
}

#[test]
fn reads_digits_right_before_an_operator_as_its_descriptor_not_a_word() {
    assert_eq!(commands(reading("cmd 2>/dev/null 1>&2")), vec![vec!["cmd"]]);
}

#[test]
fn reads_digits_that_are_not_right_before_it_as_a_word() {
    assert_eq!(
        commands(reading("cmd 2 >/dev/null")),
        vec![vec!["cmd", "2"]]
    );
}

#[test]
fn reports_a_redirection_followed_by_another_or_by_an_operator() {
    assert!(problem("cmd > > x").as_deref().is_some());
    assert!(problem("cmd > && x").as_deref().is_some());
}

#[test]
fn stops_at_a_here_document_and_at_process_substitution_at_its_edges() {
    for src in ["cat <<EOF", "diff <(a) <(b)", "tee >(a)"] {
        assert_eq!(problem(src), None, "{src}");
    }
}

#[test]
fn reads_a_redirection_with_no_command_as_one() {
    assert_eq!(problem("> out").as_deref(), None);
}

// comments (spec 6.6)

#[test]
fn reads_at_the_start_of_a_word_as_a_comment_and_inside_one_as_text() {
    assert_eq!(
        commands(reading("echo a # b && c")),
        vec![vec!["echo", "a"]]
    );
    assert_eq!(commands(reading("echo a#b")), vec![vec!["echo", "a#b"]]);
}

#[test]
fn ends_a_comment_at_a_newline() {
    assert_eq!(
        commands(reading("# a && b\necho c")),
        vec![vec!["echo", "c"]]
    );
}

#[test]
fn stops_at_a_hole_in_a_comment_which_may_hold_a_newline() {
    let r = with_hole(false, "echo a # ", " && rm x");
    assert_eq!(r.problem, None);
    assert_eq!(names(&r), ["echo"]);
}

// holes (spec 6.6)

#[test]
fn stops_at_a_raw_hole_in_quotes_in_an_expansion_and_after_an_escape() {
    for (before, after) in [
        ("echo '", "' && rm x"),
        ("echo \"", "\" && rm x"),
        ("echo ${y:-", "} && rm x"),
        ("echo $((", ")) && rm x"),
        ("echo \\", " && rm x"),
        ("echo `", "` && rm x"),
    ] {
        let r = with_hole(true, before, after);
        assert!(!names(&r).contains(&"rm"), "{before}");
    }
}

#[test]
fn reads_an_escaped_hole_as_part_of_a_word() {
    let r = with_hole(false, "echo \\", " && ls");
    assert_eq!(r.problem, None);
    assert_eq!(names(&r), ["echo", "ls"]);
}

// lists and groups (spec 6.6)

#[test]
fn reads_as_an_operator_which_only_case_takes() {
    assert!(problem("a ;; b").as_deref().is_some());
}

#[test]
fn lists_and_groups_stops_at_which_only_some_shells_have() {
    assert_eq!(problem("a |& b"), None);
}

#[test]
fn reads_a_group_followed_by_a_redirection_and_stops_at_a_word_after_it() {
    assert_eq!(problem("(a) > out"), None);
    assert_eq!(problem("(a) b"), None);
}

#[test]
fn stops_at_a_inside_a_word_as_in_a_function_definition() {
    assert_eq!(problem("f() { a; }"), None);
}

#[test]
fn reads_a_carriage_return_as_a_newline() {
    assert!(problem("a\r\nb").as_deref().is_some());
}
