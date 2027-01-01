//! The masking of secrets in what lask writes to stderr (spec 12.8): the
//! logs, the events and the diagnostics of a run.
//!
//! A value is a secret once it is bound with `!!` or given to
//! `mark_secret` (spec 6.10), and nothing else makes one. It is found by
//! its text, so a value a program made from a secret no longer matches.
//! A value the program goes on to use is never masked.

use std::sync::{Arc, Mutex, PoisonError};

use lask_check::shell::{Escape, Quoting};
use lask_syntax::json::Json;

use crate::value::{EnvValue, Failure, MapKey, Value};

const MASK: &str = "***";

/// A value, or a line of one, shorter than this is a word rather than a
/// credential.
const WHOLE: usize = 8;

/// The values one run masks.
#[derive(Default)]
pub struct Secrets(Mutex<Vec<Arc<str>>>);

impl Secrets {
    /// Mask a value from here on: itself, each way a command string
    /// (spec 6.6) or `shell_quote` writes it, and each of its lines that
    /// is long enough, since output is relayed a line at a time.
    pub fn register(&self, value: &str) {
        if value.is_empty() {
            return;
        }
        let quotings = [Quoting::Single, Quoting::Double].map(|q| Escape::For(q).apply(value));
        let mut forms = vec![value.to_string()];
        for form in std::iter::once(value.to_string()).chain(quotings) {
            forms.push(Escape::Backquotes.apply(&form));
            forms.push(form);
        }
        if value.contains('\n') {
            let lines = value.split('\n').map(|l| l.trim_end_matches('\r'));
            forms.extend(
                lines
                    .filter(|l| l.chars().count() >= WHOLE)
                    .map(str::to_string),
            );
        }
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for form in forms {
            if !known.iter().any(|k| **k == *form) {
                known.push(form.into());
            }
        }
        // The longest first, so that a secret inside another leaves no
        // part of that one.
        known.sort_by_key(|k| std::cmp::Reverse(k.chars().count()));
    }

    /// The text with every secret in it masked: one of eight characters
    /// or more wherever it is, and a shorter one where it stands as a
    /// word of its own.
    pub fn mask(&self, text: &str) -> String {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut text = text.to_string();
        for secret in known.iter().filter(|s| !s.is_empty()) {
            if !text.contains(&**secret) {
                continue;
            }
            text = if secret.chars().count() < WHOLE {
                replace_whole(secret, MASK, &text)
            } else {
                text.replace(&**secret, MASK)
            };
        }
        text
    }

    /// Every string of a document masked, its keys among them.
    pub fn mask_json(&self, json: &Json) -> Json {
        match json {
            Json::String(s) => Json::string(self.mask(s)),
            Json::Array(items) => Json::Array(items.iter().map(|j| self.mask_json(j)).collect()),
            Json::Object(fields) => Json::object(
                fields
                    .iter()
                    .map(|(k, v)| (self.mask(k), self.mask_json(v))),
            ),
            other => other.clone(),
        }
    }

    /// Every string a value holds masked, the keys of maps among them.
    pub fn mask_value(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => self.mask(s).into(),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.mask_value(v)).collect()),
            Value::Map(map) => Value::Map(Arc::new(
                map.iter()
                    .map(|(k, v)| {
                        let key = match k {
                            MapKey::String(s) => MapKey::String(self.mask(s).into()),
                            MapKey::Number(_) => k.clone(),
                        };
                        (key, self.mask_value(v))
                    })
                    .collect(),
            )),
            Value::Record(fields) => {
                Value::record(fields.iter().map(|(k, v)| (k.clone(), self.mask_value(v))))
            }
            Value::Env(env) => Value::from(EnvValue {
                kind: env.kind,
                params: env
                    .params
                    .iter()
                    .map(|(k, v)| (k.clone(), self.mask_value(v)))
                    .collect(),
            }),
            other => other.clone(),
        }
    }

    /// A failure as a diagnostic reports it (spec 14.3).
    pub fn mask_failure(&self, failure: &Failure) -> Failure {
        Failure {
            error: self.mask_value(&failure.error),
            frames: failure.frames.iter().map(|f| self.mask(f)).collect(),
            ..failure.clone()
        }
    }
}

/// Replace the occurrences that stand as words of their own: with no
/// letter, digit or `_` before or after them. The letters around the mask
/// of a short value inside another word would give it away
/// (`none***istent`).
///
/// ```
/// use lask_eval::secrets::replace_whole;
/// assert_eq!(
///     replace_whole("x", "***", "x nonexistent x-ray box"),
///     "*** nonexistent ***-ray box"
/// );
/// assert_eq!(replace_whole("x", "***", "xx x"), "xx ***");
/// ```
pub fn replace_whole(needle: &str, replacement: &str, text: &str) -> String {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, found) in text.match_indices(needle) {
        let end = at + found.len();
        let alone = !text[..at].ends_with(in_word) && !text[end..].starts_with(in_word);
        out.push_str(&text[copied..at]);
        out.push_str(if alone { replacement } else { found });
        copied = end;
    }
    out.push_str(&text[copied..]);
    out
}
