//! `NAME=value` lines.

use super::not_representable;
use crate::text::strip;
use crate::value::{Failure, Value};

pub fn decode(text: &str) -> Value {
    Value::record(text.split('\n').filter_map(|line| {
        let line = strip(line);
        if line.starts_with('#') {
            return None;
        }
        let (name, value) = line.split_once('=')?;
        Some((strip(name), Value::from(unquoted(strip(value)))))
    }))
}

/// The text without the one pair of quotes around it.
fn unquoted(text: &str) -> &str {
    let inside = |quote| text.strip_prefix(quote)?.strip_suffix(quote);
    inside('"').or_else(|| inside('\'')).unwrap_or(text)
}

pub fn encode(value: &Value) -> Result<String, Failure> {
    let entries = value
        .entries()
        .ok_or_else(|| not_representable("dotenv requires an object at the top level"))?;
    let mut out = String::new();
    for (name, value) in entries {
        let Value::String(text) = value else {
            return Err(not_representable(format!(
                "dotenv cannot represent {}",
                value.type_name()
            )));
        };
        out.push_str(&format!("{name}={}\n", quoted(text)));
    }
    Ok(out)
}

fn quoted(text: &str) -> String {
    if text.is_empty() {
        "''".into()
    } else if text.contains([' ', '\t', '"', '\'', '#', '=', '\n', '\r']) {
        format!("'{}'", text.replace('\'', "'\\''"))
    } else {
        text.into()
    }
}
