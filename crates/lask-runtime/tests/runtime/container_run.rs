//! Running in a container environment (spec 10, 15.5, 15.11), with an
//! engine that runs everything on the host.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lask_eval::host::{FileOp, Host};
use lask_eval::task::{Evaluated, Task};
use lask_eval::value::{EnvValue, Failure, Record, Value};
use lask_runtime::container::image::Pins;
use lask_runtime::declared::Declared;
use lask_syntax::code::ErrorCode;
use lask_testing::{assert_contains, files::TempDir};

use crate::fake::{
    HostBackend, Machine, Recorder, alpine, code, docker, failure, no_pins, options, strings, table,
};

/// A machine with a backend, in a directory of its own.
fn machine_of(dir: &TempDir, backend: HostBackend) -> (Machine, Arc<HostBackend>) {
    let backend = Arc::new(backend);
    let machine = Machine::new(&dir.join(""), backend.clone(), no_pins(), vec![]);
    (machine, backend)
}

fn machine(dir: &TempDir) -> (Machine, Arc<HostBackend>) {
    machine_of(dir, HostBackend::new(&dir.join("")))
}

fn with_option(name: &str, value: Value) -> EnvValue {
    docker(options([("image", "alpine:3.20".into()), (name, value)]))
}

fn is_void(result: Evaluated) -> bool {
    matches!(result, Ok(Value::Void))
}

#[test]
fn files_are_worked_on_through_the_shell_of_the_container() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let file = |op| m.file(&alpine(), op);
    assert!(is_void(file(FileOp::Write("out.txt", "héllo\n"))));
    assert_eq!(file(FileOp::Read("out.txt")).unwrap(), "héllo\n".into());
    assert_eq!(file(FileOp::Exists("out.txt")).unwrap(), true.into());
    assert_eq!(file(FileOp::Exists("no.txt")).unwrap(), false.into());
    assert!(is_void(file(FileOp::MakeDir("src/deep"))));
    for path in ["src/b.txt", "src/a.txt", "src/deep/c.txt", "src/x.md"] {
        assert!(is_void(file(FileOp::Write(path, ""))));
    }
    assert_eq!(
        file(FileOp::ListDir("src")).unwrap(),
        strings(["a.txt", "b.txt", "deep", "x.md"])
    );
    let glob = |pattern| file(FileOp::Glob(pattern)).unwrap();
    assert_eq!(glob("src/*.txt"), strings(["src/a.txt", "src/b.txt"]));
    assert_eq!(
        glob("src/**/*.txt"),
        strings(["src/a.txt", "src/b.txt", "src/deep/c.txt"])
    );
    assert_eq!(glob("*.txt"), strings(["out.txt"]));
    assert_eq!(glob("nowhere/*.txt"), strings([]));
    assert!(is_void(file(FileOp::Remove("out.txt"))));
    assert!(!dir.path().join("out.txt").exists());
    // Removing what is not there is no failure.
    assert!(is_void(file(FileOp::Remove("out.txt"))));
}

#[test]
fn a_path_with_a_quote_in_it_is_one_word() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    assert!(is_void(
        m.file(&alpine(), FileOp::Write("it's here.txt", "x"))
    ));
    assert!(dir.path().join("it's here.txt").exists());
}

#[test]
fn a_file_that_cannot_be_read_is_reported_with_its_environment() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let missing = failure(m.file(&alpine(), FileOp::Read("missing.txt")));
    assert_eq!(missing.code, Some(ErrorCode::IoFs));
    assert!(
        missing
            .message()
            .starts_with("cannot access 'missing.txt' in #alpine:3.20: ")
    );
    assert_contains!(missing.message(), "No such file");
    let listed = m.file(&alpine(), FileOp::ListDir("missing"));
    assert_eq!(code(listed), ErrorCode::IoFs);
}

#[test]
fn a_file_that_is_not_utf_8_is_not_text() {
    let dir = TempDir::new();
    dir.write("bin.dat", b"\xff\xfe");
    let (m, _) = machine(&dir);
    let read = failure(m.file(&alpine(), FileOp::Read("bin.dat")));
    assert_eq!(read.code, Some(ErrorCode::IoDataDecode));
    assert_eq!(
        read.message(),
        "file is not valid UTF-8: 'bin.dat' in #alpine:3.20"
    );
}

#[test]
fn a_failure_of_the_engine_is_no_failure_of_a_file() {
    let dir = TempDir::new();
    let script = "echo 'no such image' >&2; exit 125";
    let (m, _) = machine_of(&dir, HostBackend::running(&dir.join(""), script));
    let refused = failure(m.file(&alpine(), FileOp::Exists("x")));
    assert_eq!(refused.code, Some(ErrorCode::IoEnvResolve));
    assert_eq!(refused.message(), "no such image");
    let (m, _) = machine_of(&dir, HostBackend::refusing(&dir.join("")));
    let cannot = failure(m.file(&alpine(), FileOp::Read("x")));
    assert_eq!(cannot.code, Some(ErrorCode::IoEnvResolve));
    assert!(cannot.message().starts_with("cannot launch docker: "));
}

/// What `body` gives within a fifth of a second.
fn briefly<T>(task: &Task, body: impl FnOnce() -> Evaluated<T>) -> Option<T> {
    task.timeout(Duration::from_millis(200), |_| {}, body)
        .unwrap()
}

#[test]
fn the_container_of_an_abandoned_file_operation_is_stopped() {
    let dir = TempDir::new();
    // To read a pipe that nobody writes to takes until it is stopped.
    let fifo = std::process::Command::new("mkfifo")
        .arg(dir.join("fifo"))
        .status();
    assert!(fifo.unwrap().success());
    let (m, backend) = machine(&dir);
    let task = Task::new();
    let read = briefly(&task, || {
        m.host.file(m.using(&task), &alpine(), FileOp::Read("fifo"))
    });
    assert!(read.is_none());
    assert_eq!(backend.stops.lock().unwrap().len(), 1);
}

#[test]
fn an_environment_that_cannot_be_used_is_refused_before_anything_runs() {
    let dir = TempDir::new();
    let backend = Arc::new(HostBackend::new(&dir.join("")));
    let locked = Pins::locked(Default::default());
    let m = Machine::new(&dir.join(""), backend, locked, vec![]);
    let read = FileOp::Read("x");
    assert_eq!(code(m.file(&alpine(), read)), ErrorCode::IoImageMissing);
    let (m, _) = machine(&dir);
    let access = table([(".", "rw".into()), ("nope", "ro".into())]);
    let absent = m.file(&with_option("base_access", access), read);
    assert_eq!(code(absent), ErrorCode::IoEnvResolve);
    let mode = m.file(&with_option("base_access", "sometimes".into()), read);
    assert_eq!(code(mode), ErrorCode::RuntimeValue);
    let egress = m.file(&with_option("egress", "x".into()), read);
    assert_eq!(code(egress), ErrorCode::RuntimeValue);
    let nothing = m.file(&docker(Record::new()), read);
    assert_eq!(code(nothing), ErrorCode::IoEnvResolve);
}

/// Runs a body with a session of an environment.
fn session(
    m: &Machine,
    env: &EnvValue,
    mut body: impl FnMut(&Task, EnvValue) -> Evaluated,
) -> Evaluated {
    let task = Task::new();
    m.host
        .with_session(m.using(&task), env, &mut |s| body(&task, s))
}

#[test]
fn a_session_runs_commands_and_works_on_files_until_its_body_is_over() {
    let dir = TempDir::new();
    let backend = Arc::new(HostBackend::new(&dir.join("")));
    let recorder = Arc::new(Recorder::default());
    let observers = vec![recorder.clone() as Arc<_>];
    let m = Machine::new(&dir.join(""), backend.clone(), no_pins(), observers);
    let saved = Mutex::new(None);
    let value = session(&m, &alpine(), |_, s| {
        let command = "echo in-session; echo $LASK_SESSION_EXEC | cut -c1-5";
        let (code, out, _) = m.run(&s, command)?;
        m.file(&s, FileOp::Write("s.txt", "from the session"))?;
        let read = m.file(&s, FileOp::Read("s.txt"))?;
        *saved.lock().unwrap() = Some(s);
        Ok(vec![format!("{code} {out}").into(), read].into())
    });
    assert_eq!(
        value.unwrap(),
        strings(["0 in-session\nlask-\n", "from the session"])
    );
    assert!(dir.path().join("s.txt").exists());
    let lines = recorder.lines.lock().unwrap().clone();
    assert_eq!(lines.len(), 2);
    assert_contains!(lines[0], "started on #alpine:3.20 for with_container");
    assert!(lines[1].ends_with("of with_container removed"));
    assert_eq!(backend.stops.lock().unwrap().len(), 1);
    let saved = saved.into_inner().unwrap().unwrap();
    assert_eq!(
        code(m.run(&saved, "echo late")),
        ErrorCode::RuntimeSessionClosed
    );
    assert_eq!(
        code(m.file(&saved, FileOp::Read("s.txt"))),
        ErrorCode::RuntimeSessionClosed
    );
}

#[test]
fn a_session_is_not_open_in_another_run() {
    let dir = TempDir::new();
    let ((m, _), (other, _)) = (machine(&dir), machine(&dir));
    let closed = ErrorCode::RuntimeSessionClosed;
    let value = session(&m, &alpine(), |_, s| {
        assert_eq!(code(other.run(&s, "echo in-session")), closed);
        assert_eq!(code(other.file(&s, FileOp::Read("x"))), closed);
        Ok(Value::Null)
    });
    assert_eq!(value.unwrap(), Value::Null);
}

#[test]
fn a_command_abandoned_in_a_session_is_stopped_alone() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let value = session(&m, &alpine(), |_, s| {
        let before = Instant::now();
        let other = std::thread::scope(|scope| {
            let other = scope.spawn(|| m.run(&s, "sleep 1; echo other-done"));
            let task = Task::new();
            let slept = briefly(&task, || m.host.run(m.using(&task), &s, "sleep 30"));
            assert!(slept.is_none());
            other.join().unwrap()
        });
        assert!(before.elapsed() < Duration::from_secs(20));
        let after = m.run(&s, "echo still-open")?;
        Ok(vec![other?.1.into(), after.1.into()].into())
    });
    assert_eq!(value.unwrap(), strings(["other-done\n", "still-open\n"]));
}

#[test]
fn the_host_and_a_session_are_given_to_the_body_as_they_are() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let local = session(&m, &EnvValue::local(), |_, s| Ok(s.into()));
    assert_eq!(local.unwrap(), EnvValue::local().into());
    let nested = session(&m, &alpine(), |_, outer| {
        session(&m, &outer.clone(), |_, inner| Ok((inner == outer).into()))
    });
    assert_eq!(nested.unwrap(), true.into());
}

fn not_started(dir: &TempDir, backend: HostBackend) -> Failure {
    let (m, _) = machine_of(dir, backend);
    failure(session(&m, &alpine(), |_, _| Ok(Value::Null)))
}

#[test]
fn a_container_that_does_not_start_is_reported_as_the_engine_put_it() {
    let dir = TempDir::new();
    let base = dir.join("");
    let refused = HostBackend::running(&base, "echo 'no space left' >&2; exit 125");
    let refused = not_started(&dir, refused);
    assert_eq!(refused.code, Some(ErrorCode::IoEnvResolve));
    assert_eq!(refused.message(), "no space left");
    let gone = HostBackend::running(&base, "echo 'went away' >&2; exit 1");
    assert_eq!(
        not_started(&dir, gone).message(),
        "the container of with_container did not start: went away"
    );
    let absent = |_: &_| Ok(std::process::Command::new("/nonexistent/client"));
    let absent = HostBackend::launching(&base, Box::new(absent));
    assert_eq!(
        not_started(&dir, absent).code,
        Some(ErrorCode::IoEnvResolve)
    );
    let refusing = not_started(&dir, HostBackend::refusing(&base));
    assert!(refusing.message().starts_with("cannot launch docker: "));
}

#[test]
fn a_session_needs_an_image_that_is_there() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let nothing = session(&m, &docker(Record::new()), |_, _| Ok(Value::Null));
    assert_eq!(code(nothing), ErrorCode::IoEnvResolve);
    let backend = Arc::new(HostBackend::new(&dir.join("")));
    let locked = Pins::locked(Default::default());
    let m = Machine::new(&dir.join(""), backend, locked, vec![]);
    let unpinned = session(&m, &alpine(), |_, _| Ok(Value::Null));
    assert_eq!(code(unpinned), ErrorCode::IoImageMissing);
}

#[test]
fn the_container_is_removed_when_the_body_fails() {
    let dir = TempDir::new();
    let (m, backend) = machine(&dir);
    let failed = session(&m, &alpine(), |_, _| {
        Err(Failure::runtime(ErrorCode::RuntimeValue, "body failed").into())
    });
    assert_eq!(failure(failed).message(), "body failed");
    assert_eq!(backend.stops.lock().unwrap().len(), 1);
}

#[test]
fn a_command_is_read_by_the_shell_of_the_container_from_its_input() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let command = r#"printf '%s' "$(pwd)" | wc -c >/dev/null; echo 'quoted "words"'; exit 4"#;
    let (code, out, _) = m.run(&alpine(), command).unwrap();
    assert_eq!((code, &*out), (4, "quoted \"words\"\n"));
}

#[test]
fn a_command_whose_engine_fails_is_not_resolved() {
    let dir = TempDir::new();
    let script = "cat >/dev/null; echo 'pull access denied' >&2; exit 125";
    let (m, _) = machine_of(&dir, HostBackend::running(&dir.join(""), script));
    let refused = failure(m.run(&alpine(), "true"));
    assert_eq!(refused.code, Some(ErrorCode::IoEnvResolve));
    assert_eq!(refused.message(), "pull access denied");
    let (m, _) = machine_of(&dir, HostBackend::refusing(&dir.join("")));
    assert_eq!(code(m.run(&alpine(), "true")), ErrorCode::IoEnvResolve);
}

fn declared(m: &Machine, env: &EnvValue, program: &str, args: &[&str]) -> Evaluated<i32> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    m.host.run_declared(&Declared {
        env,
        program,
        args: &args,
        relay: true,
        guard: &m.guard,
        secrets: &m.secrets,
    })
}

#[test]
fn a_declared_command_has_its_words_and_gives_its_exit_code() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    assert_eq!(declared(&m, &alpine(), "sh", &["-c", "exit 3"]).unwrap(), 3);
    let local = EnvValue::local();
    assert_eq!(declared(&m, &local, "sh", &["-c", "exit 5"]).unwrap(), 5);
}

#[test]
fn a_declared_command_does_not_start_in_an_environment_it_cannot_use() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let nothing = declared(&m, &docker(Record::new()), "true", &[]);
    assert_eq!(code(nothing), ErrorCode::IoEnvResolve);
    let wrong = with_option("base_access", "sometimes".into());
    assert_eq!(
        code(declared(&m, &wrong, "true", &[])),
        ErrorCode::RuntimeValue
    );
    let backend = Arc::new(HostBackend::new(&dir.join("")));
    let locked = Pins::locked(Default::default());
    let m = Machine::new(&dir.join(""), backend, locked, vec![]);
    assert_eq!(
        code(declared(&m, &alpine(), "true", &[])),
        ErrorCode::IoImageMissing
    );
}

#[test]
fn a_declared_command_that_is_not_there_is_not_resolved() {
    let dir = TempDir::new();
    let (m, _) = machine(&dir);
    let local = declared(&m, &EnvValue::local(), "/nonexistent/program", &[]);
    assert_eq!(code(local), ErrorCode::IoEnvResolve);
    let (m, _) = machine_of(&dir, HostBackend::refusing(&dir.join("")));
    let refused = declared(&m, &alpine(), "true", &[]);
    assert_eq!(code(refused), ErrorCode::IoEnvResolve);
}
