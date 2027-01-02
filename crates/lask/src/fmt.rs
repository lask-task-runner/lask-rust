//! `lask fmt` (spec 11.11).

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use lask_check::loader::read_source;
use lask_syntax::code::ErrorCode;
use lask_syntax::json::Json;
use lask_syntax::printer::{FormatError, format_source};
use lask_syntax::text::terminal_text;

use crate::args::Matches;
use crate::common::{Common, Done, Exit, INVALID, IO, print, say, strings, write};

pub fn fmt(given: &Matches) -> Done {
    let common = &Common::new(given);
    let checks = given.has("check");
    if given.has("stdin") {
        if !given.words.is_empty() {
            return Err(common.usage_error("--stdin formats standard input and takes no PATH"));
        }
        return fmt_stdin(common, checks);
    }
    let mut files = Vec::new();
    let base = [common.base()];
    let roots = if given.words.is_empty() {
        &base[..]
    } else {
        &given.words
    };
    for root in roots {
        let path = Path::new(root);
        if path.is_dir() {
            lask_files(path, &mut files);
        } else if path.exists() {
            files.push(path.components().collect());
        } else {
            return Err(common.usage_error(&format!("no such file or directory: {root}")));
        }
    }
    let mut changed = Vec::new();
    let mut failed = None;
    for file in files {
        let file = file.to_string_lossy().into_owned();
        match fmt_file(common, checks, &file) {
            Ok(false) => {}
            Ok(true) => changed.push(file),
            Err(exit) => failed = failed.or(Some(exit)),
        }
    }
    if common.json() {
        common.print_json(&strings(&changed));
    } else {
        changed.iter().for_each(|file| print(file));
    }
    match failed {
        Some(exit) => Err(exit),
        None if checks && !changed.is_empty() => Err(INVALID),
        None => Ok(()),
    }
}

/// The `.lask` files under a directory, in order. What begins with a dot is
/// left out, as `.lask`, where the dependencies are, and so are symbolic
/// links: what one leads to is formatted where it is, if it is part of the
/// project at all.
pub fn lask_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut names: Vec<_> = entries.map(|e| e.file_name()).collect();
    names.sort();
    for name in names {
        // Without the `.` of the directory.
        let path: PathBuf = dir.components().filter(|c| c.as_os_str() != ".").collect();
        let path = path.join(&name);
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            if !name.to_string_lossy().starts_with('.') {
                lask_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "lask") {
            out.push(path);
        }
    }
}

/// Formats a file. Whether it was not formatted, or with `--check`, is not.
fn fmt_file(common: &Common, checks: bool, path: &str) -> Done<bool> {
    let failed = |why: String| {
        say(&if common.log_json {
            let fields = [
                ("code", Json::string(ErrorCode::IoFs.text())),
                ("file", Json::string(path)),
                ("message", Json::string(why)),
            ];
            Json::object(fields).to_string()
        } else {
            terminal_text(&format!("{}: {path}: {why}", ErrorCode::IoFs))
        });
        IO
    };
    let source = read_source(path).map_err(|why| {
        let why = why.strip_prefix(&format!("{path}: ")).unwrap_or(&why);
        // The limit is none that a reader of a source file would think of.
        let is_long = why.starts_with("longer than");
        failed(
            if is_long {
                "too long to be a source file"
            } else {
                why
            }
            .into(),
        )
    })?;
    let formatted = format_source(path, &source).map_err(|e| report(common, path, e))?;
    if *formatted == *source {
        return Ok(false);
    }
    if !checks {
        fs::write(path, formatted).map_err(|e| failed(e.to_string()))?;
    }
    Ok(true)
}

fn fmt_stdin(common: &Common, checks: bool) -> Done {
    let mut bytes = Vec::new();
    let source = match io::stdin().lock().read_to_end(&mut bytes) {
        Ok(_) => String::from_utf8(bytes).ok(),
        Err(_) => None,
    };
    let Some(source) = source else {
        say(&format!(
            "{}: standard input is not UTF-8 text",
            ErrorCode::IoFs
        ));
        return Err(IO);
    };
    let file = "<stdin>";
    let formatted = format_source(file, &source).map_err(|e| report(common, file, e))?;
    if !checks {
        write(&mut io::stdout().lock(), &formatted);
        Ok(())
    } else if formatted == source {
        Ok(())
    } else {
        Err(INVALID)
    }
}

/// A file that does not parse is reported as `lask check` does. What the
/// formatter got wrong is reported as the bug it is.
fn report(common: &Common, path: &str, error: FormatError) -> Exit {
    match error {
        FormatError::Syntax(errors) => common.refuse(&errors),
        FormatError::Internal(why) => {
            say(&if common.log_json {
                let message = Json::string(format!("internal error: {why}"));
                Json::object([("file", Json::string(path)), ("message", message)]).to_string()
            } else {
                format!(
                    "{path}: internal error: {why}; the file is left as it is (please report this)"
                )
            });
            INVALID
        }
    }
}
