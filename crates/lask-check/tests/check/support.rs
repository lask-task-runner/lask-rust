//! Elaborating programs held in memory.

use lask_check::elaborate::{CoreProgram, elaborate};
use lask_check::lint::lint_program;
use lask_check::loader::{InMemory, load};
use lask_check::resolve::resolve_program;
use lask_syntax::code::ErrorCode;
use lask_syntax::diagnostic::Diagnostic;

pub type Files<'a> = &'a [(&'a str, &'a str)];

/// The whole front end over files in memory, entered at main.lask.
/// Whatever it accepts must pass the checks of the core form as well.
pub fn elab(files: Files) -> Result<CoreProgram, Vec<Diagnostic>> {
    let sources = InMemory::new(files.iter().copied());
    let program = load(&sources, "main.lask")?;
    let (errors, scopes) = resolve_program(&program);
    if !errors.is_empty() {
        return Err(errors);
    }
    let core = elaborate(&program, &scopes)?;
    assert_eq!(lint_program(&core), Vec::<String>::new());
    Ok(core)
}

/// What a program of one file is rejected with, nothing if it is not.
pub fn diagnostics_of(src: &str) -> Vec<Diagnostic> {
    elab(&[("main.lask", src)]).err().unwrap_or_default()
}

pub fn messages_of(src: &str) -> Vec<String> {
    let found = diagnostics_of(src).into_iter();
    found.map(|d| d.message).collect()
}

#[track_caller]
pub fn accepted(files: Files) -> CoreProgram {
    elab(files).unwrap_or_else(|ds| panic!("expected success, got {ds:#?}"))
}

#[track_caller]
pub fn accepts(src: &str) {
    accepted(&[("main.lask", src)]);
}

#[track_caller]
pub fn rejects(src: &str, code: ErrorCode) {
    rejects_files(&[("main.lask", src)], code);
}

#[track_caller]
pub fn accepts_files(files: Files) {
    accepted(files);
}

#[track_caller]
pub fn rejects_files(files: Files, code: ErrorCode) {
    let Err(found) = elab(files) else {
        panic!("expected {code}, but it is accepted");
    };
    let codes: Vec<ErrorCode> = found.iter().map(|d| d.code).collect();
    assert!(codes.contains(&code), "expected {code}, got {found:#?}");
}

/// The type of a declaration of main.lask.
#[track_caller]
pub fn has_type(src: &str, name: &str, expected: &str) {
    has_type_files(&[("main.lask", src)], name, expected);
}

#[track_caller]
pub fn has_type_files(files: Files, name: &str, expected: &str) {
    let core = accepted(files);
    let decl = &core.decls[&("main.lask".into(), name.into())];
    assert_eq!(decl.ty.to_string(), expected);
}
