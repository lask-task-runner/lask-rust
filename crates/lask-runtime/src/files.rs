//! The built-ins that work on files (spec 15.11), on the host and, each
//! through one short command, in a container.

use std::fs;
use std::io;

use lask_check::paths::join;
use lask_eval::host::FileOp;
use lask_eval::task::Evaluated;
use lask_eval::text::strip;
use lask_eval::value::{Failure, Value};
use lask_syntax::code::ErrorCode;

use crate::glob;
use crate::process::Output;

/// A failure names the path and the environment: a path that is not in a
/// container is often on the host. What is in a file is never in one.
fn failure(env: &str, path: &str, why: &str) -> Failure {
    let why = match strip(why) {
        "" => "filesystem access failed",
        why => why,
    };
    Failure::io(
        ErrorCode::IoFs,
        format!("cannot access '{path}' in {env}: {why}"),
    )
}

fn decoded(env: &str, path: &str, bytes: Vec<u8>) -> Result<Value, Failure> {
    String::from_utf8(bytes).map(Value::from).map_err(|_| {
        Failure::io(
            ErrorCode::IoDataDecode,
            format!("file is not valid UTF-8: '{path}' in {env}"),
        )
    })
}

fn sorted(mut names: Vec<String>) -> Value {
    names.sort();
    Value::from(names.into_iter().map(Value::from).collect::<Vec<_>>())
}

/// The paths that match, in the same order in every environment. Those
/// found are from the root of the traversal, or have it in them already.
fn matching(pattern: &str, root: &str, found: Vec<String>) -> Value {
    let whole = |path: String| {
        if root.is_empty() || lask_check::paths::is_in(&path, root) {
            path
        } else {
            join(root, &path)
        }
    };
    let found = found.into_iter().map(whole);
    sorted(found.filter(|p| glob::matches(pattern, p)).collect())
}

pub(crate) fn on_host(base: &str, env: &str, op: FileOp) -> Result<Value, Failure> {
    let at = |path: &str| join(base, path);
    let is_dir = |path: &str| fs::metadata(path).is_ok_and(|m| m.is_dir());
    let failed = |path: &str, e: io::Error| failure(env, path, &cause(&e));
    match op {
        FileOp::Read(path) => {
            let bytes = fs::read(at(path)).map_err(|e| failed(path, e))?;
            decoded(env, path, bytes)
        }
        FileOp::Write(path, contents) => {
            fs::write(at(path), contents).map_err(|e| failed(path, e))?;
            Ok(Value::Void)
        }
        FileOp::Exists(path) => Ok(fs::metadata(at(path)).is_ok().into()),
        // Removing what is not there succeeds, so that a clean-up needs no
        // test before it.
        FileOp::Remove(path) => match fs::metadata(at(path)) {
            Ok(found) if found.is_dir() => Err(failure(env, path, "path is a directory")),
            Ok(_) => {
                fs::remove_file(at(path)).map_err(|e| failed(path, e))?;
                Ok(Value::Void)
            }
            Err(_) => Ok(Value::Void),
        },
        FileOp::MakeDir(path) => {
            fs::create_dir_all(at(path)).map_err(|e| failed(path, e))?;
            Ok(Value::Void)
        }
        FileOp::ListDir(path) => {
            if !is_dir(&at(path)) {
                return Err(failure(env, path, "not a directory"));
            }
            let names = names(&at(path)).map_err(|e| failed(path, e))?;
            Ok(sorted(names))
        }
        FileOp::Glob(pattern) => {
            let root = glob::root(pattern);
            let mut found = Vec::new();
            if is_dir(&at(&root)) {
                walk(&at(&root), "", &mut found).map_err(|e| failed(pattern, e))?;
            }
            Ok(matching(pattern, &root, found))
        }
    }
}

fn names(dir: &str) -> io::Result<Vec<String>> {
    let name = |entry: io::Result<fs::DirEntry>| {
        entry.map(|e| e.file_name().to_string_lossy().into_owned())
    };
    fs::read_dir(dir)?.map(name).collect()
}

/// Every path under a directory, from there. A link is not followed, so one
/// that leads back up is no harm.
fn walk(root: &str, under: &str, found: &mut Vec<String>) -> io::Result<()> {
    for name in names(&join(root, under))? {
        let path = join(under, &name);
        let is_dir = fs::symlink_metadata(join(root, &path)).is_ok_and(|m| m.is_dir());
        found.push(path.clone());
        if is_dir {
            walk(root, &path, found)?;
        }
    }
    Ok(())
}

/// An error of the system, without its number.
fn cause(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "no such file or directory".into(),
        io::ErrorKind::PermissionDenied => "permission denied".into(),
        io::ErrorKind::AlreadyExists => "already exists".into(),
        io::ErrorKind::StorageFull => "no space left on device".into(),
        _ => {
            let text = e.to_string();
            let end = text.find(" (os error").unwrap_or(text.len());
            text[..end].to_lowercase()
        }
    }
}

/// `run` runs a command of the shell, with what it is to read.
pub(crate) fn in_container(
    env: &str,
    op: FileOp,
    run: impl Fn(&str, Option<&str>) -> Evaluated<Output>,
) -> Evaluated {
    // A command that fails has said why about the path.
    let checked = |path: &str, command: String, input: Option<&str>| -> Evaluated<Vec<u8>> {
        let output = run(&command, input)?;
        if output.code == 0 {
            return Ok(output.stdout);
        }
        let why = String::from_utf8_lossy(&output.stderr);
        Err(failure(env, path, &why).into())
    };
    let lines = |bytes: Vec<u8>| -> Vec<String> {
        let text = String::from_utf8_lossy(&bytes);
        let lines = text.split('\n').filter(|l| !l.is_empty());
        lines.map(str::to_string).collect()
    };
    match op {
        FileOp::Read(path) => {
            let bytes = checked(path, format!("cat -- {}", quoted(path)), None)?;
            Ok(decoded(env, path, bytes)?)
        }
        // What is written goes on standard input, so that it need not fit
        // in a command line.
        FileOp::Write(path, contents) => {
            checked(path, format!("cat > {}", quoted(path)), Some(contents))?;
            Ok(Value::Void)
        }
        FileOp::Exists(path) => {
            let output = run(&format!("test -e {}", quoted(path)), None)?;
            Ok((output.code == 0).into())
        }
        FileOp::Remove(path) => {
            checked(path, format!("rm -f -- {}", quoted(path)), None)?;
            Ok(Value::Void)
        }
        FileOp::MakeDir(path) => {
            checked(path, format!("mkdir -p -- {}", quoted(path)), None)?;
            Ok(Value::Void)
        }
        FileOp::ListDir(path) => {
            let dir = quoted(path);
            let command = format!("if [ -d {dir} ]; then ls -A -- {dir}; else exit 2; fi");
            Ok(sorted(lines(checked(path, command, None)?)))
        }
        FileOp::Glob(pattern) => {
            let root = glob::root(pattern);
            let dir = quoted(if root.is_empty() { "." } else { &root });
            // A root that is not there matches nothing.
            let command = format!("if [ -e {dir} ]; then find {dir} -print; fi");
            let found = lines(checked(pattern, command, None)?).into_iter();
            let found = found.map(|p| p.strip_prefix("./").map_or(p.clone(), str::to_string));
            Ok(matching(pattern, &root, found.collect()))
        }
    }
}

/// A value as one word of a POSIX shell.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}
