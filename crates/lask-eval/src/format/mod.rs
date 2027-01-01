//! The formats of `encode` and `decode` (spec 15.8).
//!
//! A format selects a syntax, not a schema: each decodes to the ordinary
//! kinds of value, an object always as a record, and `cast` moves the
//! result to a type.

use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;

use crate::json::{self, Problem, to_json};
use crate::value::{Failure, Value};

mod csv;
mod dotenv;
mod toml;
mod yaml;

/// Every format that `encode` and `decode` accept, as messages list them.
pub const FORMATS: [&str; 6] = ["json", "pretty-json", "yaml", "toml", "csv", "dotenv"];

/// The text of a value in a format.
pub fn encode(format: &str, value: &Value) -> Result<String, Failure> {
    match format {
        "json" => Ok(to_json(value).to_string()),
        "pretty-json" => Ok(to_json(value).pretty()),
        "yaml" => Ok(yaml::encode(&to_json(value))),
        "toml" => toml::encode(value),
        "csv" => csv::encode(value),
        "dotenv" => dotenv::encode(value),
        _ => Err(unsupported(format)),
    }
}

/// The value a text in a format is of.
pub fn decode(format: &str, text: &str) -> Result<Value, Failure> {
    match format {
        "json" | "pretty-json" => decode_json(text),
        "yaml" => yaml::decode(text),
        "toml" => toml::decode(text),
        "csv" => Ok(csv::decode(text)),
        "dotenv" => Ok(dotenv::decode(text)),
        _ => Err(unsupported(format)),
    }
}

fn decode_json(text: &str) -> Result<Value, Failure> {
    json::read_json(text).map_err(|problem| match problem {
        Problem::NotJson(why) => invalid(format!("invalid JSON: {why}")),
        Problem::DuplicateKey(key) => invalid(format!(
            "invalid JSON: an object has the key '{key}' more than once"
        )),
        Problem::BeyondNumber(n) => beyond_number("JSON", &n),
    })
}

fn unsupported(format: &str) -> Failure {
    invalid(format!(
        "unsupported format: '{format}' (expected one of {})",
        FORMATS.join(", ")
    ))
}

/// The failure of a text that is not in the format.
fn invalid(message: String) -> Failure {
    Failure::io(ErrorCode::IoDataDecode, message)
}

/// The failure of a number in a text that `Number` does not reach (4.1).
fn beyond_number(format: &str, n: &Number) -> Failure {
    invalid(format!(
        "{format} number {} is outside the range of Number (about 1.8e308)",
        n.generic()
    ))
}

/// The failure of a value that the format has no way to write.
fn not_representable(message: impl Into<String>) -> Failure {
    Failure::runtime(ErrorCode::RuntimeValue, message.into())
}
