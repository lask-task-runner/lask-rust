//! The commands of a session, and `:reload` (spec 11.9).

use lask::repl::{Input, ReloadFailure, Session};
use lask_syntax::code::ErrorCode;
use lask_testing::files::TempDir;

#[test]
fn the_commands_have_short_forms() {
    for line in [":r", ":reload", " :reload "] {
        assert_eq!(Input::of(line), Input::Reload, "{line}");
    }
    for line in [":q", ":quit", ":exit"] {
        assert_eq!(Input::of(line), Input::Quit, "{line}");
    }
    for line in [":help", ":h", ":?"] {
        assert_eq!(Input::of(line), Input::Help, "{line}");
    }
}

#[test]
fn a_command_that_takes_no_arguments_refuses_them() {
    assert_eq!(
        Input::of(":r main.lask"),
        Input::BadArguments(":r".to_string())
    );
}

#[test]
fn an_unknown_command_is_no_code() {
    assert_eq!(
        Input::of(":load x"),
        Input::UnknownCommand(":load".to_string())
    );
}

#[test]
fn anything_else_is_code() {
    assert_eq!(Input::of("  1 + 2  "), Input::Code("1 + 2".to_string()));
    assert_eq!(Input::of("   "), Input::Blank);
}

fn session(base: &str, declarations: &[&str]) -> Session {
    Session {
        base: base.into(),
        declarations: declarations.iter().map(|d| d.to_string()).collect(),
    }
}

/// Reloads a session whose module is this now.
fn reloaded(module: &str, session: &Session) -> Result<Session, ReloadFailure> {
    let dir = TempDir::new();
    session.reloaded(&dir.write("main.lask", module))
}

#[test]
fn a_reload_reads_the_module_again_and_keeps_the_declarations() {
    let old = session("a(): Number = 1\n", &["b(): Number = a() + 1"]);
    let new = reloaded("a(): Number = 10\n", &old).unwrap();
    assert_eq!(
        new,
        session("a(): Number = 10\n", &["b(): Number = a() + 1"])
    );
}

#[test]
fn a_reload_names_the_declaration_that_the_module_has_now() {
    let typed = [
        "b(): Number = 2",
        "c(): Number = 3",
        "d(): Number = b() + c()",
    ];
    match reloaded("c(): Number = 30\n", &session("", &typed)) {
        Err(ReloadFailure::Conflict(declaration, errors)) => {
            assert_eq!(declaration, "c(): Number = 3");
            let codes: Vec<ErrorCode> = errors.iter().map(|e| e.code).collect();
            assert_eq!(codes, [ErrorCode::NameDuplicate]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reload_fails_when_what_a_declaration_uses_is_gone() {
    let old = session("a(): Number = 1\n", &["b(): Number = a()"]);
    match reloaded("z(): Number = 1\n", &old) {
        Err(ReloadFailure::Conflict(declaration, _)) => {
            assert_eq!(declaration, "b(): Number = a()");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reload_fails_when_the_module_does_not_compile() {
    match reloaded("a(): Number = \"x\"\n", &Session::default()) {
        Err(ReloadFailure::Invalid(errors)) => assert!(!errors.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reload_fails_when_the_module_is_gone() {
    let dir = TempDir::new();
    let old = session("a(): Number = 1\n", &[]);
    let failure = old.reloaded(&dir.join("main.lask"));
    assert!(matches!(failure, Err(ReloadFailure::Missing)));
}
