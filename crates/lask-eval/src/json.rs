//! Values as JSON (spec chapter 13). `Void`, environments and functions
//! are written as tagged objects, which reading does not restore (13.1).

use std::sync::Arc;

use lask_check::core::Lambda;
use lask_syntax::json::Json;
use lask_syntax::number::Number;

use crate::value::{EnvValue, Kind, Record, Value};

pub fn to_json(value: &Value) -> Json {
    let tagged = |tag: &str| Json::object([("$type", Json::string(tag))]);
    match value {
        Value::Number(n) => Json::Number(n.clone()),
        Value::String(s) => Json::String(s.clone()),
        Value::Bool(b) => Json::Bool(*b),
        Value::Null => Json::Null,
        Value::Void => tagged("Void"),
        Value::Array(items) => Json::Array(items.iter().map(to_json).collect()),
        Value::Map(map) => Json::object(map.iter().map(|(k, v)| (k.text(), to_json(v)))),
        Value::Record(fields) => record_json(fields),
        Value::Closure(closure) => function_ref(&closure.lambda),
        Value::Builtin(name) => Json::object([
            ("$type", Json::string("FunctionRef")),
            ("module", Json::string("<builtin>")),
            ("name", Json::String(name.clone())),
        ]),
        Value::Async(_) => tagged("AsyncHandle"),
        Value::Env(env) => env_json(env),
    }
}

fn record_json(fields: &Record) -> Json {
    Json::object(fields.iter().map(|(k, v)| (k.clone(), to_json(v))))
}

/// An environment (spec 13.1). One with a run option is a runnable, and a
/// session, whose container is no value outside the run, is written as
/// what it was started on.
pub fn env_json(env: &EnvValue) -> Json {
    if env.kind == Kind::Session
        && let Some(Value::Env(origin)) = env.params.get("origin")
    {
        return env_json(origin);
    }
    let tag = if env.is_only_runnable() {
        "Runnable"
    } else {
        "Environment"
    };
    Json::object([
        ("$type", Json::string(tag)),
        ("kind", Json::string(env.kind.text())),
        ("params", record_json(&env.params)),
    ])
}

/// What refers to a function (spec 13.2).
pub fn function_ref(lambda: &Lambda) -> Json {
    let variadic = lambda.variadic.is_some();
    let arity = lambda.positional.len() + usize::from(variadic);
    let mut fields = vec![
        ("$type", Json::string("FunctionRef")),
        ("module", Json::String(lambda.module.clone())),
        ("name", Json::String(lambda.name.clone())),
        ("arity", Json::Number(Number::new(arity as i64, 0))),
        ("type", Json::string(lambda.ty.to_string())),
    ];
    if variadic {
        fields.push(("variadic", Json::Bool(true)));
    }
    Json::object(fields)
}

/// Plain data as a value, its objects as records (spec 15.8), or the
/// first number in it beyond the range of Number (4.1).
pub fn from_json(json: &Json) -> Result<Value, Number> {
    Ok(match json {
        Json::Number(n) => Value::Number(n.clone().fit().ok_or_else(|| n.clone())?),
        Json::String(s) => Value::String(s.clone()),
        Json::Bool(b) => Value::Bool(*b),
        Json::Null => Value::Null,
        Json::Array(items) => Value::Array(items.iter().map(from_json).collect::<Result<_, _>>()?),
        Json::Object(fields) => Value::from(
            fields
                .iter()
                .map(|(k, v)| Ok((k.clone(), from_json(v)?)))
                .collect::<Result<Record, Number>>()?,
        ),
    })
}

/// Why a text is not the JSON of a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    NotJson(String),
    /// An object gives this key twice (spec 13.1), and nothing says which
    /// value it means.
    DuplicateKey(Arc<str>),
    /// A number beyond the range of Number (spec 4.1).
    BeyondNumber(Number),
}

pub fn read_json(text: &str) -> Result<Value, Problem> {
    let (json, duplicate) = Json::parse_noting_duplicates(text).map_err(Problem::NotJson)?;
    if let Some(key) = duplicate {
        return Err(Problem::DuplicateKey(key));
    }
    from_json(&json).map_err(Problem::BeyondNumber)
}

/// The `text` form of a value (spec 13.1): a string without quotes, and
/// anything else as JSON.
pub fn plain_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.to_string(),
        Value::Number(n) => n.fixed(),
        other => to_json(other).to_string(),
    }
}
