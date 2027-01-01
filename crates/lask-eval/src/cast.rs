//! The check of a value against a type at run time: `cast` (spec 15.8),
//! the type heads of a `case` (6.4), and the arguments of the command
//! line (11.2).

use std::fmt;
use std::sync::Arc;

use lask_syntax::token::Name;
use lask_syntax::types::{Fields, Type};

use crate::value::{Map, MapKey, Record, Value, string_keyed};

/// Why a value is not of a type.
#[derive(Clone, Debug)]
pub struct Mismatch {
    /// The way to the innermost part that is not: empty when the value
    /// itself is of another kind.
    pub path: Vec<String>,
    pub expected: Type,
    pub got: Value,
}

/// The tail of a message, after what names the check that failed:
/// ` at a.b: expected T, got U`.
impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if !self.path.is_empty() {
            write!(f, " at {}", self.path.join("."))?;
        }
        write!(
            f,
            ": expected {}, got {}",
            self.expected,
            self.got.type_name()
        )
    }
}

/// The value as one of the type. A record and a map stand for each other,
/// and where the type is `Any` nothing is checked.
pub fn cast(ty: &Type, value: &Value) -> Result<Value, Mismatch> {
    let mut path = Vec::new();
    cast_at(&mut path, ty, value).map_err(|(expected, got)| Mismatch {
        path,
        expected,
        got,
    })
}

/// A mismatch leaves `path` at the part it is in.
fn cast_at(path: &mut Vec<String>, ty: &Type, value: &Value) -> Result<Value, (Type, Value)> {
    let mismatch = || (ty.clone(), value.clone());
    match (ty, value) {
        (Type::Array(ty), Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(i, item)| cast_in(path, || format!("[{i}]"), ty, item))
            .collect::<Result<Arc<[Value]>, _>>()
            .map(Value::Array),
        (Type::Map(key, ty), Value::Map(_) | Value::Record(_)) => {
            let entries = keyed_entries(key, value).ok_or_else(mismatch)?;
            let map = entries.into_iter().map(|(key, value)| {
                let value = cast_in(path, || key.text().to_string(), ty, value)?;
                Ok((key, value))
            });
            Ok(Value::from(map.collect::<Result<Map, _>>()?))
        }
        (Type::Record(fields), Value::Record(record)) => cast_record(path, ty, fields, record),
        (Type::Record(fields), Value::Map(map)) => match string_keyed(map) {
            Some(record) => cast_record(path, ty, fields, &record),
            None => Err(mismatch()),
        },
        // The first member that matches decides, which matters only where
        // two can accept one value, as a record and a map can.
        (Type::Union(members), _) => match members.iter().find(|t| matches(t, value)) {
            Some(member) => cast_at(path, member, value),
            None => Err(mismatch()),
        },
        _ if matches(ty, value) => Ok(value.clone()),
        _ => Err(mismatch()),
    }
}

fn cast_in(
    path: &mut Vec<String>,
    part: impl FnOnce() -> String,
    ty: &Type,
    value: &Value,
) -> Result<Value, (Type, Value)> {
    path.push(part());
    let cast = cast_at(path, ty, value)?;
    path.pop();
    Ok(cast)
}

fn cast_record(
    path: &mut Vec<String>,
    ty: &Type,
    fields: &Fields,
    record: &Record,
) -> Result<Value, (Type, Value)> {
    if !has_fields(fields, record) {
        return Err((ty.clone(), Value::from(record.clone())));
    }
    let record = record.iter().map(|(name, value)| {
        let value = cast_in(path, || name.to_string(), &fields[name].ty, value)?;
        Ok((name.clone(), value))
    });
    Ok(Value::from(record.collect::<Result<Record, _>>()?))
}

/// Whether every required field is there, and no other than the type has.
fn has_fields(fields: &Fields, record: &Record) -> bool {
    let is_there = |name: &Name| record.contains_key(name);
    fields.iter().all(|(name, f)| f.optional || is_there(name))
        && record.keys().all(|name| fields.contains_key(name))
}

/// The entries of an object whose keys are of a map's key type: a string
/// as itself, and as a number when it is the canonical text of one.
fn keyed_entries<'a>(key: &Type, object: &'a Value) -> Option<Vec<(MapKey, &'a Value)>> {
    let read = |k: &MapKey| match (key, k) {
        (Type::String, MapKey::String(_)) | (Type::Number, MapKey::Number(_)) => Some(k.clone()),
        (Type::Number, MapKey::String(text)) => MapKey::number(text),
        _ => None,
    };
    match object {
        Value::Map(map) => map.iter().map(|(k, v)| Some((read(k)?, v))).collect(),
        Value::Record(record) => record
            .iter()
            .map(|(k, v)| Some((read(&MapKey::String(k.clone()))?, v)))
            .collect(),
        _ => None,
    }
}

/// Whether [`cast`] accepts the value.
pub fn matches(ty: &Type, value: &Value) -> bool {
    match (ty, value) {
        (Type::Any, _)
        | (Type::Number, Value::Number(_))
        | (Type::String, Value::String(_))
        | (Type::Bool, Value::Bool(_))
        | (Type::Null, Value::Null)
        | (Type::Runnable, Value::Env(_)) => true,
        // One with run options is not an environment (spec 4.4).
        (Type::Environment, Value::Env(env)) => !env.is_only_runnable(),
        (Type::Array(ty), Value::Array(items)) => items.iter().all(|item| matches(ty, item)),
        (Type::Map(key, ty), Value::Map(_) | Value::Record(_)) => keyed_entries(key, value)
            .is_some_and(|entries| entries.iter().all(|(_, value)| matches(ty, value))),
        (Type::Record(fields), Value::Record(record)) => record_matches(fields, record),
        (Type::Record(fields), Value::Map(map)) => {
            string_keyed(map).is_some_and(|record| record_matches(fields, &record))
        }
        (Type::Union(members), _) => members.iter().any(|ty| matches(ty, value)),
        _ => false,
    }
}

fn record_matches(fields: &Fields, record: &Record) -> bool {
    has_fields(fields, record)
        && record
            .iter()
            .all(|(name, value)| matches(&fields[name].ty, value))
}
