//! Reading the answers of a store.

use std::collections::BTreeMap;

use lask_syntax::json::Json;

/// What is at a path of keys.
pub fn at<'a>(json: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(json, |json, key| json.get(key))
}

pub fn text_at<'a>(json: &'a Json, path: &[&str]) -> Option<&'a str> {
    at(json, path)?.as_str()
}

pub fn int_at(json: &Json, path: &[&str]) -> Option<i64> {
    at(json, path)?.as_i64()
}

pub fn items_at<'a>(json: &'a Json, path: &[&str]) -> &'a [Json] {
    at(json, path).and_then(Json::as_array).unwrap_or_default()
}

/// The strings of the array at a path.
pub fn texts_at<'a>(json: &'a Json, path: &[&str]) -> Vec<&'a str> {
    let items = items_at(json, path).iter();
    items.filter_map(Json::as_str).collect()
}

/// The fields of a secret that is an object: strings as they are, other
/// values as JSON, and none for null.
pub fn fields(json: &Json) -> Option<BTreeMap<String, String>> {
    let field = |(name, value): (&std::sync::Arc<str>, &Json)| {
        let value = match value {
            Json::Null => return None,
            Json::String(text) => text.to_string(),
            other => other.to_string(),
        };
        Some((name.to_string(), value))
    };
    Some(json.as_object()?.iter().filter_map(field).collect())
}
