//! Escaping of values for the shell (spec 6.6, 15.5), against the shell.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use lask_check::shell::{Atom, Escape, Place, Quoting, hole_places};
use lask_testing::random::{Gen, check_cases};

/// What `sh` prints for a command, which must succeed.
#[track_caller]
fn sh(command: &str) -> String {
    let out = Command::new("sh").args(["-c", command]).output().unwrap();
    assert!(out.status.success(), "{command}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Values with every character the shell treats specially.
const NASTY: &[&str] = &[
    "",
    "plain",
    "a b",
    "it's",
    "say \"hi\"",
    "$HOME $(echo pwned) `echo pwned`",
    "back\\slash\\",
    "semi; rm -rf / && echo | cat > x",
    "*?[a]~#!{a,b}",
    "line\nbreak\ttab",
    "'\"'\"\\'",
];

/// A command string with a hole at each `@`.
fn holes(command: &str) -> Vec<Atom> {
    let mut holes = 0..;
    let atom = |c| match c {
        '@' => Atom::Hole(holes.next().unwrap()),
        _ => Atom::Char(c),
    };
    command.chars().map(atom).collect()
}

/// The command a string with holes runs as when each has this value, or
/// why it does not run.
fn filled(command: &str, v: &str) -> Result<String, &'static str> {
    let atoms = holes(command);
    let places = hole_places(atoms.clone());
    let part = |atom| match atom {
        Atom::Char(c) => Ok(String::from(c)),
        Atom::Raw => Ok(String::new()),
        Atom::Hole(i) => match places.get(&i) {
            Some(&Place::At {
                quoting,
                backquoted,
            }) => {
                let escaped = Escape::For(quoting).apply(v);
                Ok(match backquoted {
                    true => Escape::Backquotes.apply(&escaped),
                    false => escaped,
                })
            }
            Some(Place::Refused(why)) => Err(*why),
            None => Err("not placed"),
        },
    };
    atoms.into_iter().map(part).collect()
}

/// Commands that print the value of their one hole, alone.
const PRINTING: &[&str] = &[
    "printf %s @",
    "printf %s \"@\"",
    "printf %s '@'",
    "printf %s \"$(printf %s @)\"",
    "printf %s \"$NOPE_X@\"",
    "printf %s \"$(printf %s \"@\")\"",
    "printf %s \"$(printf %s '@')\"",
    "printf %s \"$(printf %s \"$(printf %s \"@\")\")\"",
    "printf %s \"`printf %s @`\"",
    "printf %s \"`printf %s '@'`\"",
    "printf %s \"`printf %s \\\"@\\\"`\"",
    "printf %s \"$(printf %s `printf %s ok >/dev/null` @)\"",
    "true | # it's a comment\nprintf %s @",
    "true $'it is' && printf %s @",
    r"cat <<EOF >/dev/null && printf %s @
it's (
EOF",
    r#"cat <<'E F' >/dev/null
it's
E F
printf %s "@""#,
    "true \"${HOME:-\"it's\"}\" ${HOME:-'\"'}; printf %s @",
    "true $((1 + (2))) && printf %s '@'",
    "case a in a) printf %s @;; esac",
    "( (printf %s @) )",
];

/// Commands with a hole no escaping makes safe.
const REFUSED: &[&str] = &[
    "echo a # @",
    r"cat <<EOF
@
EOF",
    r"cat <<'EOF'
hello @
EOF",
    "echo $((1 + @))",
    "echo \"$((1 + @))\"",
    "echo $[1 + @]",
    "echo \"${X:-@}\"",
    "echo ${X:-\"$(echo @)\"}",
    "echo $'@'",
    "echo $'it\\'s' @",
    "echo $@",
    "echo \\@",
    "echo \"\\@\"",
    "echo `echo \\`echo @\\``",
    "echo $(case a in a) echo;; esac; echo @)",
    "echo $(echo # it's\necho @)",
    r"echo $(cat <<EOF
)'
EOF
) @",
];

#[test]
fn quotes_a_value_outside_quotes_as_one_word_that_expands_to_it() {
    for v in NASTY {
        let word = Escape::For(Quoting::None).apply(v);
        assert_eq!(sh(&format!("printf %s {word}")), *v);
    }
}

#[test]
fn escapes_a_value_inside_single_quotes_so_that_they_expand_to_it() {
    for v in NASTY {
        let inner = Escape::For(Quoting::Single).apply(v);
        assert_eq!(sh(&format!("printf %s '{inner}'")), *v);
    }
}

#[test]
fn escapes_a_value_inside_double_quotes_so_that_they_expand_to_it() {
    for v in NASTY {
        let inner = Escape::For(Quoting::Double).apply(v);
        assert_eq!(sh(&format!("printf %s \"{inner}\"")), *v);
    }
}

#[test]
fn names_a_distinct_internal_builtin_for_each_quoting() {
    let names = Escape::ALL.map(Escape::builtin);
    let expected = [
        "%shellWord",
        "%shellSingle",
        "%shellDouble",
        "%shellReopened",
        "%shellBackquoted",
    ];
    assert_eq!(names, expected);
}

#[test]
fn places_a_hole_so_that_its_value_arrives_as_it_is() {
    for command in PRINTING {
        for v in NASTY {
            assert_eq!(sh(&filled(command, v).unwrap()), *v, "{command}");
        }
    }
}

#[test]
fn refuses_a_hole_that_no_escaping_makes_safe() {
    for command in REFUSED {
        assert!(filled(command, "v").is_err(), "{command}");
    }
}

/// A value that prints `INJ` wherever a shell runs any part of it.
fn hostile(g: &mut Gen) -> String {
    const BODY: &str = "printf 'I%sJ' N >&2";
    let run = [
        format!(";{BODY};"),
        format!("$({BODY})"),
        format!("`{BODY}`"),
    ];
    let text = [
        "'", "\"", "\\", "`", "$", "(", ")", "}", "#", " ", "\n", "EOF", "\nEOF\n", "a", ";",
        "\\'", "''", "]", "a[",
    ];
    let part = |g: &mut Gen| match g.weighted(&[text.len(), 5, 2]) {
        0 => String::from(*g.pick(&text)),
        1 => run[0].clone(),
        _ => g.pick(&run[1..]).clone(),
    };
    g.many(1, 20, part).concat()
}

/// What `template` puts together.
const FRAGMENTS: &[&str] = &[
    "echo ",
    " ",
    "\n",
    ";",
    "|",
    "&&",
    "(",
    ")",
    "$(",
    "`",
    "\\`",
    "\"",
    "'",
    "\\",
    "\\\"",
    "$",
    "$'",
    "${",
    "}",
    "$((",
    "))",
    "$[",
    "]",
    "#",
    " # ",
    "x",
    "a",
    "${x:-",
    "${x#",
    "<<EOF",
    "<<'EOF'",
    "<<-EOF",
    r"
EOF
",
    "EOF",
    "case x in ",
    "x) ",
    ";;",
    " esac ",
    "it's",
    "\\\n",
    "$x",
    "\"$(",
    ")\"",
    "`\"",
];

/// A command string built with no regard to whether it makes sense.
fn template(g: &mut Gen) -> String {
    let part = |g: &mut Gen| match g.weighted(&[2, 5]) {
        0 => "@",
        _ => g.pick(FRAGMENTS),
    };
    g.many(1, 30, part).concat()
}

/// What a command prints, or nothing if it takes more than five seconds.
fn output_of(shell: &str, command: &str) -> String {
    let piped = Command::new(shell)
        .args(["-c", command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = piped.unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let read = |stream: &mut dyn Read| {
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    thread::scope(|s| {
        let out = s.spawn(|| read(&mut out));
        let err = s.spawn(|| read(&mut err));
        let end = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                child.kill().unwrap();
                child.wait().unwrap();
                return String::new();
            }
            thread::sleep(Duration::from_millis(1));
        }
        out.join().unwrap() + &err.join().unwrap()
    })
}

#[test]
fn places_holes_so_that_no_shell_runs_any_of_a_value_whatever_is_around_it() {
    // Others, as "bash dash", for a longer run by hand.
    let shells = std::env::var("LASK_TEST_SHELLS").unwrap_or("sh".into());
    check_cases(300, |g| {
        let command = loop {
            if let (t, v) = (template(g), hostile(g))
                && t.contains('@')
                && let Ok(command) = filled(&t, &v)
            {
                break command;
            }
        };
        for shell in shells.split_whitespace() {
            let out = output_of(shell, &command);
            assert!(!out.contains("INJ"), "{shell}: {command}");
        }
    });
}
