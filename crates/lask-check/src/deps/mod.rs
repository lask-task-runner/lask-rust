//! External dependencies (spec chapter 5): the project file that
//! declares them, the lock file that pins them, and the cache that
//! holds them.

pub mod cache;
pub mod file;
pub mod hash;
pub mod lock;

use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::json::Json;
use lask_syntax::span::Span;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::sync::Arc;

fn error(code: ErrorCode, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, Stage::Static, Span::NONE, message)
}

type Fields = BTreeMap<Arc<str>, Json>;

/// The fields of an object, or the message that it is none.
fn object<'a>(what: &str, json: &'a Json) -> Result<&'a Fields, String> {
    json.as_object()
        .ok_or_else(|| format!("{what} must be a JSON object"))
}

/// A field that is a string with something in it.
fn text(fields: &Fields, key: &str) -> Option<Arc<str>> {
    match fields.get(key) {
        Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn document(bytes: &[u8]) -> Result<Json, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string());
    text.and_then(Json::parse)
        .map_err(|e| format!("invalid JSON: {e}"))
}

/// Reads a file that need not exist.
fn read_if_present(path: &str) -> Result<Option<Vec<u8>>, String> {
    match std::fs::metadata(path) {
        Ok(found) if found.is_file() => {}
        _ => return Ok(None),
    }
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {path}: {e}")),
    }
}
