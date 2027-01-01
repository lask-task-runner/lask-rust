//! Command schemas (spec appendix A) by themselves: what makes one
//! valid, and how the words of a command are read against it. How the
//! elaborator finds a schema and reports what is found is tested in
//! `elaborate` and by the corpus.

use lask_check::command_schema::{Finding, Role, Schema, Static, StaticValue};
use lask_syntax::shell::{ShellWord, SimpleCommand};
use lask_syntax::span::Span;

fn known(value: StaticValue) -> Static {
    let span = Span::NONE;
    Static { span, value }
}

fn text(t: &str) -> Static {
    known(StaticValue::Text(t.into()))
}

fn flag(b: bool) -> Static {
    known(StaticValue::Bool(b))
}

fn arr(items: &[Static]) -> Static {
    known(StaticValue::Array(items.to_vec()))
}

fn obj(fields: &[(&str, Static)]) -> Static {
    let fields = fields.iter().map(|(k, v)| ((*k).into(), v.clone()));
    known(StaticValue::Object(fields.collect()))
}

/// An option of these names, with further fields.
fn opt(names: &[&str], more: &[(&str, Static)]) -> Static {
    let names: Vec<Static> = names.iter().map(|n| text(n)).collect();
    obj(&[&[("names", arr(&names))], more].concat())
}

/// A spec with these options, and further fields.
fn spec(options: &[Static], more: &[(&str, Static)]) -> Static {
    obj(&[&[("options", arr(options))], more].concat())
}

/// A schema with a root and subcommands by path.
fn schema(root: Static, subcommands: &[(&str, Static)]) -> Static {
    let mut fields = vec![("root", root)];
    if !subcommands.is_empty() {
        fields.push(("subcommands", obj(subcommands)));
    }
    obj(&fields)
}

#[track_caller]
fn valid(s: Static) -> Schema {
    Schema::from_static(&s).unwrap()
}

#[track_caller]
fn accepted(s: Static) {
    valid(s);
}

/// Rejected, with a message that mentions this.
#[track_caller]
fn rejected_for(needle: &str, s: Static) {
    let (_, message) = Schema::from_static(&s).unwrap_err();
    assert!(message.contains(needle), "{message}");
}

fn word(prefix: &str, literal: bool, single: bool) -> ShellWord {
    ShellWord {
        span: Span::NONE,
        prefix: prefix.into(),
        literal,
        plain: literal,
        single,
    }
}

/// A plain literal word.
fn lit(t: &str) -> ShellWord {
    word(t, true, true)
}

/// A word that begins with literal text and has a hole after it, which
/// expands to one field (spec 6.6).
fn holed(t: &str) -> ShellWord {
    word(t, false, true)
}

/// A word that may expand to other than one field: an unquoted parameter
/// expansion.
fn spread() -> ShellWord {
    word("", false, false)
}

/// The words of a command string written with literals alone.
fn words(t: &str) -> Vec<ShellWord> {
    t.split_whitespace().map(lit).collect()
}

fn found(s: &Schema, args: &[ShellWord], cut: bool) -> Option<Finding> {
    let (name, args) = (lit("tool"), args.to_vec());
    s.check("tool", &SimpleCommand { name, args, cut })
}

/// What checking the arguments finds, each as sure (an error) or not (an
/// advisory).
fn findings(s: &Schema, args: &[ShellWord]) -> Vec<bool> {
    found(s, args, false).iter().map(|f| f.sure).collect()
}

/// The same for a command the shell reading stopped inside.
fn findings_cut(s: &Schema, args: &[ShellWord]) -> Vec<bool> {
    found(s, args, true).iter().map(|f| f.sure).collect()
}

const OK: [bool; 0] = [];

/// The message of the one finding.
#[track_caller]
fn message(s: &Schema, args: &[ShellWord]) -> String {
    found(s, args, false).unwrap().message
}

/// Each word read, with what it was read as.
fn roles(s: &Schema, args: &[ShellWord]) -> Vec<(String, String)> {
    let within = |path: &str| match path {
        "" => String::new(),
        _ => format!(" in {path}"),
    };
    let role = |r| match r {
        Role::Option(path, name, _) => format!("option {name}{}", within(&path)),
        Role::Value(path, name, _) => format!("value of {name}{}", within(&path)),
        Role::Subcommand(path) => format!("subcommand {path}"),
        Role::Argument(path) => format!("argument{}", within(&path)),
    };
    let read = s.walk("tool", args).roles.into_iter();
    read.map(|(w, r)| (w.prefix, role(r))).collect()
}

#[track_caller]
fn reads(s: &Schema, args: &[ShellWord], expected: &[(&str, &str)]) {
    let read = roles(s, args);
    let read: Vec<(&str, &str)> = read.iter().map(|(w, r)| (&**w, &**r)).collect();
    assert_eq!(read, expected);
}

/// ls in the gnu style.
fn ls() -> Schema {
    let colors = arr(&[text("auto"), text("never")]);
    let options = [
        opt(&["-l"], &[]),
        opt(&["-a", "--all"], &[]),
        opt(&["-w", "--width"], &[("value", text("required"))]),
        opt(
            &["--color"],
            &[("value", text("optional")), ("values", colors)],
        ),
    ];
    valid(schema(spec(&options, &[("closed", flag(true))]), &[]))
}

/// The go of appendix A, single-dash, with subcommands.
fn go() -> Schema {
    let closed = || ("closed", flag(true));
    let modes = arr(&[text("set"), text("count"), text("atomic")]);
    let options = [
        opt(&["-v"], &[]),
        opt(&["-run"], &[("value", text("required"))]),
        opt(
            &["-covermode"],
            &[("value", text("required")), ("values", modes)],
        ),
    ];
    let root = obj(&[closed(), ("style", text("single-dash"))]);
    valid(schema(
        root,
        &[
            (
                "test",
                spec(&options, &[closed(), ("intermixed", flag(true))]),
            ),
            (
                "run",
                obj(&[closed(), ("stop_at_first_positional", flag(true))]),
            ),
            ("mod", obj(&[closed()])),
            ("mod tidy", spec(&[opt(&["-v"], &[])], &[closed()])),
        ],
    ))
}

/// java, whose options have a prefix.
fn java() -> Schema {
    let prefix = [("value", text("required")), ("prefix", flag(true))];
    let options = [
        opt(&["-D"], &prefix),
        opt(&["-X", "-XX:"], &prefix),
        opt(&["-version"], &[]),
    ];
    let more = [("closed", flag(true)), ("style", text("single-dash"))];
    valid(schema(spec(&options, &more), &[]))
}

/// A schema whose root is not closed, and which allows abbreviations.
fn open() -> Schema {
    let options = [
        opt(&["--dry-run"], &[]),
        opt(&["--debug"], &[]),
        opt(&["-o"], &[("value", text("required"))]),
    ];
    let root = spec(&options, &[("abbreviations", flag(true))]);
    valid(schema(root, &[("sub", obj(&[]))]))
}

/// A closed schema of a global option, a long one and a subcommand, with
/// further fields of its root.
fn mk(more: &[(&str, Static)]) -> Schema {
    let closed = || ("closed", flag(true));
    let options = [
        opt(&["-n", "--dry-run"], &[("global", flag(true))]),
        opt(&["--debug"], &[("value", text("optional"))]),
    ];
    let root = spec(&options, &[&[closed()], more].concat());
    valid(schema(root, &[("sub", obj(&[closed()]))]))
}

// a valid schema (appendix A)

#[test]
fn gives_a_root() {
    rejected_for("root", obj(&[]));
}

#[test]
fn has_the_style_gnu_or_single_dash() {
    accepted(schema(obj(&[("style", text("gnu"))]), &[]));
    accepted(schema(obj(&[("style", text("single-dash"))]), &[]));
    rejected_for("style", schema(obj(&[("style", text("posix"))]), &[]));
}

#[test]
fn has_the_value_none_required_or_optional() {
    accepted(schema(
        spec(&[opt(&["-o"], &[("value", text("none"))])], &[]),
        &[],
    ));
    rejected_for(
        "value",
        schema(spec(&[opt(&["-o"], &[("value", text("maybe"))])], &[]), &[]),
    );
}

#[test]
fn gives_an_option_at_least_one_name() {
    rejected_for(
        "at least one name",
        schema(spec(&[opt(&[], &[])], &[]), &[]),
    );
}

#[test]
fn begins_each_name_with_or_with_when_it_has_prefix() {
    rejected_for(
        "is not an option name",
        schema(spec(&[opt(&["v"], &[])], &[]), &[]),
    );
    rejected_for("'+'", schema(spec(&[opt(&["+v"], &[])], &[]), &[]));
    accepted(schema(
        spec(
            &[opt(
                &["+"],
                &[("value", text("required")), ("prefix", flag(true))],
            )],
            &[],
        ),
        &[],
    ));
}

#[test]
fn is_neither_nor_as_a_name() {
    rejected_for(
        "is not an option name",
        schema(spec(&[opt(&["-"], &[])], &[]), &[]),
    );
    rejected_for(
        "is not an option name",
        schema(spec(&[opt(&["--"], &[])], &[]), &[]),
    );
}

#[test]
fn has_no_whitespace_or_quotation_character_in_a_name() {
    for n in ["-a b", "--a=b", "-'a'", "-\"a\"", "-a\tb"] {
        let options = spec(&[opt(&[n], &[])], &[]);
        rejected_for("is not an option name", schema(options, &[]));
    }
}

#[test]
fn names_no_option_twice_in_one_spec() {
    rejected_for(
        "given twice",
        schema(
            spec(&[opt(&["-v"], &[]), opt(&["-x", "-v"], &[])], &[]),
            &[],
        ),
    );
}

#[test]
fn names_no_option_twice_together_with_the_global_options_of_its_ancestors() {
    let v = || spec(&[opt(&["-v"], &[])], &[]);
    let global = [("global", flag(true))];
    let root = || spec(&[opt(&["-v"], &global), opt(&["-q"], &[])], &[]);
    rejected_for("given twice", schema(root(), &[("sub", v())]));
    let deep = [("sub", obj(&[])), ("sub deep", v())];
    rejected_for("given twice", schema(root(), &deep));
    // An option that is not global is the root's own.
    let q = spec(&[opt(&["-q"], &[])], &[]);
    accepted(schema(root(), &[("sub", q)]));
}

#[test]
fn lists_at_least_one_value_and_none_for_an_option_that_takes_no_value() {
    rejected_for(
        "at least one value",
        schema(
            spec(
                &[opt(
                    &["-o"],
                    &[("value", text("required")), ("values", arr(&[]))],
                )],
                &[],
            ),
            &[],
        ),
    );
    rejected_for(
        "takes no value",
        schema(
            spec(&[opt(&["-o"], &[("values", arr(&[text("a")]))])], &[]),
            &[],
        ),
    );
    accepted(schema(
        spec(
            &[opt(
                &["-o"],
                &[("value", text("optional")), ("values", arr(&[text("a")]))],
            )],
            &[],
        ),
        &[],
    ));
}

#[test]
fn gives_an_option_with_prefix_a_value() {
    rejected_for(
        "prefix",
        schema(spec(&[opt(&["-W"], &[("prefix", flag(true))])], &[]), &[]),
    );
}

#[test]
fn writes_a_subcommand_path_as_words_separated_by_single_spaces_none() {
    let sub = |k| schema(obj(&[]), &[("a", obj(&[])), (k, obj(&[]))]);
    accepted(sub("a b"));
    for k in ["a  b", "a b ", " a", "-x", "a -b", "a 'b'", "a\tb"] {
        rejected_for("subcommand path", sub(k));
    }
}

#[test]
fn has_the_parent_path_of_a_subcommand_among_the_keys() {
    rejected_for(
        "needs its parent",
        schema(obj(&[]), &[("mod tidy", obj(&[]))]),
    );
    rejected_for(
        "needs its parent 'a b'",
        schema(obj(&[]), &[("a", obj(&[])), ("a b c", obj(&[]))]),
    );
}

// reading the words (appendix A)

#[test]
fn reads_a_value_after_an_option_that_requires_one_whatever_it_is() {
    assert_eq!(findings(&go(), &words("test -run -v")), OK);
    assert_eq!(findings(&go(), &words("test -run --")), OK);
    reads(
        &go(),
        &words("test -run -v"),
        &[
            ("test", "subcommand test"),
            ("-run", "option -run in test"),
            ("-v", "value of -run in test"),
        ],
    );
}

#[test]
fn checks_a_literal_value_against_the_values_listed_and_not_a_value_with_a() {
    assert_eq!(findings(&go(), &words("test -covermode count")), OK);
    assert_eq!(findings(&go(), &words("test -covermode fast")), [true]);
    assert_eq!(findings(&go(), &words("test -covermode=fast")), [true]);
    assert_eq!(
        findings(&go(), &[lit("test"), lit("-covermode"), holed("c")]),
        OK
    );
}

#[test]
fn says_which_values_the_option_takes() {
    assert_eq!(
        message(&go(), &words("test -covermode fast")),
        "the option '-covermode' of 'tool test' takes one of 'set', 'count', 'atomic', not 'fast'"
    );
}

#[test]
fn ends_at_an_option_with_stops_once_it_and_its_value_are_read() {
    let py = valid(schema(
        spec(
            &[
                opt(
                    &["-m"],
                    &[("value", text("required")), ("stops", flag(true))],
                ),
                opt(&["-u"], &[]),
            ],
            &[("closed", flag(true))],
        ),
        &[],
    ));
    assert_eq!(findings(&py, &words("-u -m pytest -k smoke --bogus")), OK);
    assert_eq!(findings(&py, &words("--bogus -m pytest")), [true]);
}

#[test]
fn ends_at_a_word_that_may_expand_to_other_than_one_field() {
    assert_eq!(findings(&ls(), &[lit("-l"), spread(), lit("--bogus")]), OK);
}

#[test]
fn ends_at_a_word_with_a_hole_unless_its_option_name_and_are_literal() {
    assert_eq!(findings(&ls(), &[holed("-"), lit("--bogus")]), OK);
    assert_eq!(findings(&ls(), &[holed("--width=")]), OK);
    assert_eq!(findings(&ls(), &[holed("--bogus=")]), [true]);
    assert_eq!(findings(&ls(), &[holed("-l=")]), OK);
}

#[test]
fn ends_at() {
    assert_eq!(findings(&ls(), &words("-l -- --bogus")), OK);
}

#[test]
fn reads_alone_as_an_argument() {
    reads(&ls(), &words("-"), &[("-", "argument")]);
}

// the gnu style (appendix A)

#[test]
fn reads_name_and_name_value_as_a_long_option() {
    assert_eq!(findings(&ls(), &words("--all --width 80 --width=80")), OK);
    assert_eq!(findings(&ls(), &words("--bogus")), [true]);
}

#[test]
fn reads_abc_as_single_letter_options_the_first_that_takes_a_value_taking() {
    reads(
        &ls(),
        &words("-law80"),
        &[
            ("-law80", "option -l"),
            ("-law80", "option -a"),
            ("-law80", "option -w"),
        ],
    );
    assert_eq!(findings(&ls(), &words("-lw")), [true]);
    assert_eq!(findings(&ls(), &words("-lx")), [true]);
}

#[test]
fn rejects_value_for_an_option_that_takes_no_value_whatever_the_spec_says() {
    assert_eq!(findings(&ls(), &words("--all=yes")), [true]);
    let open = valid(schema(spec(&[opt(&["--all"], &[])], &[]), &[]));
    assert_eq!(findings(&open, &words("--all=yes")), [true]);
}

#[test]
fn takes_an_optional_value_only_after() {
    assert_eq!(findings(&ls(), &words("--color dir")), OK);
    reads(
        &ls(),
        &words("--color dir"),
        &[("--color", "option --color"), ("dir", "argument")],
    );
    assert_eq!(findings(&ls(), &words("--color=always")), [true]);
}

#[test]
fn intermixes_options_and_arguments_by_default() {
    assert_eq!(findings(&ls(), &words("dir --bogus")), [true]);
}

#[test]
fn requires_a_value_at_the_end_unless_the_shell_reading_stopped_inside_the() {
    assert_eq!(findings(&ls(), &words("--width")), [true]);
    assert_eq!(findings_cut(&ls(), &words("--width")), OK);
}

// the single-dash style (appendix A)

#[test]
fn reads_name_and_name_value_as_an_option() {
    assert_eq!(findings(&go(), &words("test -run=X -v")), OK);
    assert_eq!(findings(&go(), &words("test -vv")), [true]);
}

#[test]
fn reads_name_as_name_unless_an_option_has_the_two_dash_name() {
    assert_eq!(findings(&go(), &words("test --run X --v")), OK);
    let java = valid(schema(
        spec(
            &[
                opt(&["-cp"], &[("value", text("required"))]),
                opt(&["--class-path"], &[("value", text("required"))]),
            ],
            &[("closed", flag(true)), ("style", text("single-dash"))],
        ),
        &[],
    ));
    reads(
        &java,
        &words("--class-path a --cp b"),
        &[
            ("--class-path", "option --class-path"),
            ("a", "value of --class-path"),
            ("--cp", "option -cp"),
            ("b", "value of -cp"),
        ],
    );
}

#[test]
fn does_not_intermix_by_default_and_does_where_the_spec_says_so() {
    let sd = valid(schema(
        spec(
            &[opt(&["-v"], &[])],
            &[("closed", flag(true)), ("style", text("single-dash"))],
        ),
        &[],
    ));
    assert_eq!(findings(&sd, &words("file -bogus")), OK);
    assert_eq!(findings(&go(), &words("test ./... -bogus")), [true]);
}

#[test]
fn inherits_the_style_of_its_parent() {
    reads(
        &go(),
        &words("mod tidy -v"),
        &[
            ("mod", "subcommand mod"),
            ("tidy", "subcommand mod tidy"),
            ("-v", "option -v in mod tidy"),
        ],
    );
}

// options with prefix (appendix A)

#[test]
fn reads_a_word_that_names_no_option_but_begins_with_the_name_of_one() {
    assert_eq!(
        findings(&java(), &words("-Dapp.env=prod -Xmx2g -version")),
        OK
    );
    assert_eq!(findings(&java(), &words("-Ymx2g")), [true]);
}

#[test]
fn takes_the_longest_of_several_names_a_word_begins_with() {
    reads(
        &java(),
        &words("-XX:+UseG1GC"),
        &[("-XX:+UseG1GC", "option -XX:")],
    );
}

#[test]
fn prefers_an_option_the_word_names_exactly() {
    reads(
        &java(),
        &words("-version"),
        &[("-version", "option -version")],
    );
}

#[test]
fn reads_a_word_as_the_option_named_with_and_otherwise_as_an_argument() {
    let rustup = valid(schema(
        spec(
            &[opt(
                &["+"],
                &[("value", text("required")), ("prefix", flag(true))],
            )],
            &[("closed", flag(true))],
        ),
        &[("show", obj(&[("closed", flag(true))]))],
    ));
    reads(
        &rustup,
        &words("+nightly show"),
        &[("+nightly", "option +"), ("show", "subcommand show")],
    );
    let plain = valid(schema(obj(&[("closed", flag(true))]), &[]));
    reads(&plain, &words("+x"), &[("+x", "argument")]);
}

#[test]
fn reads_a_gnu_style_word_that_begins_with_a_prefix_option_of_several() {
    let cc = valid(schema(
        spec(
            &[
                opt(
                    &["-isystem"],
                    &[("value", text("required")), ("prefix", flag(true))],
                ),
                opt(&["-c"], &[]),
            ],
            &[("closed", flag(true))],
        ),
        &[],
    ));
    assert_eq!(findings(&cc, &words("-isystem/usr/include -c")), OK);
    reads(
        &cc,
        &words("-isystem/usr/include"),
        &[("-isystem/usr/include", "option -isystem")],
    );
}

#[test]
fn reads_a_gnu_style_word_as_the_prefix_option_of_several_letters_even() {
    let cc = valid(schema(
        spec(
            &[
                opt(
                    &["-isystem"],
                    &[("value", text("required")), ("prefix", flag(true))],
                ),
                opt(&["-i"], &[]),
            ],
            &[("closed", flag(true))],
        ),
        &[],
    ));
    reads(
        &cc,
        &words("-isystem/usr/include"),
        &[("-isystem/usr/include", "option -isystem")],
    );
    reads(&cc, &words("-i"), &[("-i", "option -i")]);
}

// subcommands (appendix A)

#[test]
fn selects_a_subcommand_by_the_first_positional_argument() {
    assert_eq!(findings(&go(), &words("test -v")), OK);
    assert_eq!(findings(&go(), &words("tset")), [true]);
    assert_eq!(
        message(&go(), &words("tset")),
        "'tool' has no subcommand 'tset'; did you mean 'test'?"
    );
}

#[test]
fn selects_a_nested_subcommand_by_its_path() {
    assert_eq!(findings(&go(), &words("mod tidy -v")), OK);
    assert_eq!(findings(&go(), &words("mod tidy -x")), [true]);
    assert_eq!(findings(&go(), &words("mod vendor")), [true]);
}

#[test]
fn reads_the_words_after_a_positional_argument_as_arguments_not_subcommands() {
    let tool = valid(schema(
        obj(&[("closed", flag(true)), ("subcommand_optional", flag(true))]),
        &[("a", obj(&[("closed", flag(true))]))],
    ));
    reads(
        &tool,
        &words("x a"),
        &[("x", "argument"), ("a", "argument")],
    );
    reads(
        &tool,
        &words("a x"),
        &[("a", "subcommand a"), ("x", "argument in a")],
    );
}

#[test]
fn gives_a_subcommand_the_global_options_of_its_ancestors_and_not_their_own() {
    let tool = valid(schema(
        spec(
            &[opt(&["-g"], &[("global", flag(true))]), opt(&["-r"], &[])],
            &[("closed", flag(true))],
        ),
        &[
            ("sub", obj(&[("closed", flag(true))])),
            ("sub deep", obj(&[("closed", flag(true))])),
        ],
    ));
    assert_eq!(findings(&tool, &words("sub deep -g")), OK);
    assert_eq!(findings(&tool, &words("sub -r")), [true]);
    assert_eq!(findings(&tool, &words("-r -g sub")), OK);
}

#[test]
fn takes_an_argument_that_names_no_subcommand_where_the_subcommand_is() {
    let grype = valid(schema(
        obj(&[("closed", flag(true)), ("subcommand_optional", flag(true))]),
        &[("db", obj(&[("closed", flag(true))]))],
    ));
    reads(
        &grype,
        &words("alpine:3.20"),
        &[("alpine:3.20", "argument")],
    );
    reads(&grype, &words("db"), &[("db", "subcommand db")]);
}

#[test]
fn ends_at_the_first_positional_argument_where_the_spec_says_so() {
    assert_eq!(findings(&go(), &words("run ./cmd -anything")), OK);
}

// how sure a finding is (appendix A)

#[test]
fn is_an_advisory_for_an_unknown_option_or_subcommand_of_a_spec_that_is() {
    assert_eq!(findings(&open(), &words("--bogus")), [false]);
    assert_eq!(findings(&open(), &words("other")), [false]);
}

#[test]
fn is_an_advisory_for_an_ambiguous_abbreviation_of_a_spec_that_is_not() {
    assert_eq!(findings(&open(), &words("--d")), [false]);
    let closed = valid(schema(
        spec(
            &[opt(&["--dry-run"], &[]), opt(&["--debug"], &[])],
            &[("abbreviations", flag(true)), ("closed", flag(true))],
        ),
        &[],
    ));
    assert_eq!(findings(&closed, &words("--d")), [true]);
}

#[test]
fn is_an_error_for_a_missing_value_whatever_the_spec_says() {
    assert_eq!(findings(&open(), &words("-o")), [true]);
}

// abbreviations (appendix A)

#[test]
fn reads_a_unique_prefix_of_a_long_name_where_the_spec_allows_it() {
    reads(
        &mk(&[("abbreviations", flag(true))]),
        &words("--dry"),
        &[("--dry", "option --dry-run")],
    );
    assert_eq!(
        findings(
            &mk(&[("abbreviations", flag(true))]),
            &words("--deb=x --dr")
        ),
        OK
    );
}

#[test]
fn rejects_a_prefix_of_several() {
    assert_eq!(
        message(&mk(&[("abbreviations", flag(true))]), &words("--d")),
        "'--d' of 'tool' is ambiguous: it begins '--dry-run', '--debug'"
    );
}

#[test]
fn reads_none_by_default() {
    assert_eq!(findings(&mk(&[]), &words("--dry")), [true]);
}

#[test]
fn inherits_the_setting_of_the_parent() {
    assert_eq!(
        findings(&mk(&[("abbreviations", flag(true))]), &words("sub --dry")),
        OK
    );
}
