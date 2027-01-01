//! Run-time values (spec 8.2) and failures (8.10).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use lask_check::core::{EnvKind, Lambda};
use lask_check::resolve::Key;
use lask_syntax::code::ErrorCode;
use lask_syntax::number::Number;
use lask_syntax::span::Span;
use lask_syntax::text::quote_string;
use lask_syntax::token::Name;

use crate::task::Handle;

pub type Record = BTreeMap<Name, Value>;
pub type Map = BTreeMap<MapKey, Value>;

/// A value. Cloning one shares what it holds.
#[derive(Clone, Debug)]
pub enum Value {
    Number(Number),
    String(Arc<str>),
    Bool(bool),
    Null,
    Void,
    Array(Arc<[Value]>),
    /// A map (spec 4.2). Its keys are all of one keyable type, which the
    /// checker and `cast` ensure (4.4, 15.8).
    Map(Arc<Map>),
    Record(Arc<Record>),
    Closure(Arc<Closure>),
    /// A built-in function, by its name.
    Builtin(Name),
    Async(Handle),
    Env(Arc<EnvValue>),
}

/// A key of a map: a value of a keyable type (spec 4.4). One map holds
/// keys of one type, in the order of 15.4: code points for a string, and
/// value for a number.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapKey {
    String(Arc<str>),
    Number(Number),
}

impl MapKey {
    pub fn value(&self) -> Value {
        match self {
            MapKey::String(s) => Value::String(s.clone()),
            MapKey::Number(n) => Value::Number(n.clone()),
        }
    }

    /// The text a key is written as (spec 13.1): a string as itself, and
    /// a number as its canonical text.
    pub fn text(&self) -> Arc<str> {
        match self {
            MapKey::String(s) => s.clone(),
            MapKey::Number(n) => n.fixed().into(),
        }
    }

    /// The number a key's text is the canonical text of (spec 15.8):
    /// only the text that writing a number gives reads back.
    pub fn number(text: &str) -> Option<MapKey> {
        // Written out, `1e1000000000` would be a gigabyte.
        if text.contains(['e', 'E']) {
            return None;
        }
        let n: Number = text.parse().ok()?;
        (n.fixed() == text).then_some(MapKey::Number(n))
    }
}

/// A function and the scope it was written in.
#[derive(Debug)]
pub struct Closure {
    pub lambda: Arc<Lambda>,
    pub scope: Scope,
    /// The top-level declaration whose code wrote the lambda, whose
    /// access constraints cover what it runs (spec 10.11).
    pub owner: Option<Key>,
}

/// What the locals of an expression are bound to. Extending a scope
/// leaves the one extended as it is.
#[derive(Clone, Default)]
pub struct Scope(Option<Arc<Binding>>);

struct Binding {
    name: Name,
    value: Value,
    outer: Scope,
}

impl Drop for Scope {
    fn drop(&mut self) {
        // A scope may hold functions, which hold scopes, as deep as a
        // recursion went.
        if let Some(binding) = self.0.take().and_then(Arc::into_inner) {
            crate::deep(|| drop(binding));
        }
    }
}

impl Scope {
    pub fn get(&self, name: &str) -> Option<&Value> {
        let mut at = self;
        while let Some(binding) = &at.0 {
            if *binding.name == *name {
                return Some(&binding.value);
            }
            at = &binding.outer;
        }
        None
    }

    pub fn with(&self, name: Name, value: Value) -> Scope {
        Scope(Some(Arc::new(Binding {
            name,
            value,
            outer: self.clone(),
        })))
    }
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut names = Vec::new();
        let mut at = self;
        while let Some(binding) = &at.0 {
            names.push(&binding.name);
            at = &binding.outer;
        }
        f.debug_tuple("Scope").field(&names).finish()
    }
}

/// What an environment value is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Local,
    Docker,
    /// The container a `with_container` keeps for its body (spec 15.5).
    Session,
}

impl Kind {
    pub fn text(self) -> &'static str {
        match self {
            Kind::Local => "local",
            Kind::Docker => "docker",
            Kind::Session => "session",
        }
    }
}

impl From<EnvKind> for Kind {
    fn from(kind: EnvKind) -> Kind {
        match kind {
            EnvKind::Local => Kind::Local,
            EnvKind::Docker => Kind::Docker,
        }
    }
}

/// An environment: its kind and its arguments (spec 8.8). An option
/// given `null` is not set, and is not among them.
#[derive(Clone, Debug)]
pub struct EnvValue {
    pub kind: Kind,
    pub params: Record,
}

/// The parameters that name the image of an environment (spec 10.2). Any
/// other is a run option.
pub const IMAGE_PARAMS: [&str; 7] = [
    "image",
    "dockerfile",
    "context",
    "inputs",
    "build_args",
    "platform",
    "build_network",
];

impl EnvValue {
    pub fn local() -> EnvValue {
        EnvValue {
            kind: Kind::Local,
            params: Record::new(),
        }
    }

    /// The environment with its run options (spec 8.8, 15.5). One of
    /// `local` takes none.
    pub fn with_options(
        &self,
        options: impl IntoIterator<Item = (Name, Value)>,
    ) -> Result<EnvValue, Failure> {
        let mut params = self.params.clone();
        let set = options
            .into_iter()
            .filter(|(_, v)| !matches!(v, Value::Null));
        for (name, value) in set {
            if self.kind == Kind::Local {
                return Err(Failure::runtime(
                    ErrorCode::RuntimeValue,
                    "a local environment takes no run options",
                ));
            }
            params.insert(name, value);
        }
        Ok(EnvValue {
            kind: self.kind,
            params,
        })
    }

    /// Whether this is a runnable and not an environment (spec 4.4): one
    /// with a run option set, or a session (15.5).
    pub fn is_only_runnable(&self) -> bool {
        self.kind == Kind::Session
            || self
                .params
                .keys()
                .any(|k| !IMAGE_PARAMS.contains(&k.as_ref()))
    }

    /// The text of a parameter that is a string.
    pub fn text(&self, name: &str) -> Option<&Arc<str>> {
        self.params.get(name)?.as_text()
    }
}

/// Structural equality (spec 6.2, 8.8). Functions and handles, which
/// the checker lets nothing compare, equal nothing.
impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Null, Value::Null) => true,
            (Value::Array(a), Value::Array(b)) => a == b,
            (Value::Map(a), Value::Map(b)) => a == b,
            (Value::Record(a), Value::Record(b)) => a == b,
            (Value::Env(a), Value::Env(b)) => a.kind == b.kind && a.params == b.params,
            _ => false,
        }
    }
}

impl From<Number> for Value {
    fn from(n: Number) -> Value {
        Value::Number(n)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::String(s.into())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::String(s.into())
    }
}

impl From<Arc<str>> for Value {
    fn from(s: Arc<str>) -> Value {
        Value::String(s)
    }
}

impl From<Vec<Value>> for Value {
    fn from(items: Vec<Value>) -> Value {
        Value::Array(items.into())
    }
}

impl From<Map> for Value {
    fn from(map: Map) -> Value {
        Value::Map(Arc::new(map))
    }
}

impl From<Record> for Value {
    fn from(record: Record) -> Value {
        Value::Record(Arc::new(record))
    }
}

impl From<EnvValue> for Value {
    fn from(env: EnvValue) -> Value {
        Value::Env(Arc::new(env))
    }
}

impl Value {
    pub fn int(n: i64) -> Value {
        Value::Number(Number::new(n, 0))
    }

    pub fn record<K: Into<Name>>(fields: impl IntoIterator<Item = (K, Value)>) -> Value {
        Value::from(
            fields
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect::<Record>(),
        )
    }

    /// A map whose keys are strings.
    pub fn string_map<K: Into<Arc<str>>>(entries: impl IntoIterator<Item = (K, Value)>) -> Value {
        let entries = entries.into_iter();
        Value::from(
            entries
                .map(|(k, v)| (MapKey::String(k.into()), v))
                .collect::<Map>(),
        )
    }

    pub fn strings<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Value {
        Value::Array(items.into_iter().map(|s| s.as_ref().into()).collect())
    }

    /// The `Error` record (spec 8.10).
    pub fn error(code: Number, message: impl Into<Arc<str>>) -> Value {
        Value::record([
            ("code", Value::Number(code)),
            ("message", Value::String(message.into())),
        ])
    }

    /// The key a value is, when it is of a keyable type.
    pub fn key(&self) -> Option<MapKey> {
        match self {
            Value::String(s) => Some(MapKey::String(s.clone())),
            Value::Number(n) => Some(MapKey::Number(n.clone())),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&Arc<str>> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<&Number> {
        match self {
            Value::Number(n) => Some(n),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The fields of a record, or the entries of a map by the text of
    /// their keys, in the order of the keys: what an object is made of
    /// (spec 13.1, 15.8).
    pub fn entries(&self) -> Option<Vec<(Arc<str>, &Value)>> {
        match self {
            Value::Record(fields) => Some(fields.iter().map(|(k, v)| (k.clone(), v)).collect()),
            Value::Map(map) => Some(map.iter().map(|(k, v)| (k.text(), v)).collect()),
            _ => None,
        }
    }

    /// The text an interpolation puts in (spec 6.6). The checker lets
    /// only a value with one in.
    pub fn interpolated(&self) -> Arc<str> {
        match self {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.fixed().into(),
            Value::Bool(true) => "true".into(),
            Value::Bool(false) => "false".into(),
            Value::Null => "null".into(),
            other => crate::json::to_json(other).to_string().into(),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Number(_) => "Number",
            Value::String(_) => "String",
            Value::Bool(_) => "Bool",
            Value::Null => "Null",
            Value::Void => "Void",
            Value::Array(_) => "Array",
            Value::Map(_) => "Map",
            Value::Record(_) => "Record",
            Value::Closure(_) | Value::Builtin(_) => "Function",
            Value::Async(_) => "AsyncHandle",
            Value::Env(e) if e.is_only_runnable() => "Runnable",
            Value::Env(_) => "Environment",
        }
    }
}

/// The entries of a map by its keys, when every one is a string: only
/// such a map may be read as a record (spec 15.8).
pub fn string_keyed(map: &Map) -> Option<Record> {
    map.iter()
        .map(|(k, v)| match k {
            MapKey::String(s) => Some((s.clone(), v.clone())),
            MapKey::Number(_) => None,
        })
        .collect()
}

/// A failure in flight: the `Error` value a program sees (spec 8.10),
/// its code for diagnostics and events (chapter 14), and the calls it
/// has come out of (12.3).
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// None for `fail(err)`, which keeps the value given to it.
    pub code: Option<ErrorCode>,
    pub error: Value,
    /// Innermost first: `name (module:line:column)`.
    pub frames: Vec<String>,
    /// Where the failure arose, or the call it came out of, in the
    /// innermost function not yet in `frames`.
    pub at: Option<Span>,
}

impl Failure {
    pub fn new(code: Option<ErrorCode>, error: Value) -> Failure {
        Failure {
            code,
            error,
            frames: Vec::new(),
            at: None,
        }
    }

    /// An error of evaluation, of code 2 (spec 8.10).
    pub fn runtime(code: ErrorCode, message: impl Into<Arc<str>>) -> Failure {
        Failure::new(Some(code), Value::error(Number::new(2, 0), message))
    }

    /// An error of external input and output, of code 3 (spec 8.10).
    pub fn io(code: ErrorCode, message: impl Into<Arc<str>>) -> Failure {
        Failure::new(Some(code), Value::error(Number::new(3, 0), message))
    }

    /// An argument outside the domain of a built-in (spec 14.5).
    pub fn domain(message: impl Into<Arc<str>>) -> Failure {
        Failure::runtime(ErrorCode::RuntimeValue, message)
    }

    /// Record the call the failure leaves (spec 12.3), whose position it
    /// takes. The caller's frame gets its own.
    pub fn push_frame(&mut self, frame: String) {
        self.frames.push(frame);
        self.at = None;
    }

    /// Record the expression the failure comes out of, unless it is at
    /// one inside (spec 12.4).
    pub fn placed_at(&mut self, span: &Span) {
        if self.at.is_none() && !span.is_none() {
            self.at = Some(span.clone());
        }
    }

    /// The message shown for it (spec 14.3): the `message` of the error,
    /// or the whole error as JSON when `fail` was given something else.
    ///
    /// The message of a failed command is its standard error (6.6),
    /// which many tools leave empty. What is shown then says what
    /// happened; the value a program reads is left alone.
    pub fn message(&self) -> String {
        if let Value::Record(fields) = &self.error
            && let Some(Value::String(message)) = fields.get("message")
        {
            if self.code != Some(ErrorCode::RuntimeCommandNonzero) || !message.trim().is_empty() {
                return message.to_string();
            }
            let code = match fields.get("code") {
                Some(code) => crate::json::plain_text(code),
                None => "?".into(),
            };
            return format!(
                "the command exited with code {code} and wrote nothing to stderr; \
                 its output is in the command log"
            );
        }
        crate::json::to_json(&self.error).to_string()
    }
}

/// A value as a message shows it: a string as a literal writes it, a
/// scalar as an interpolation does, and anything else as JSON, cut short.
pub fn shown_briefly(value: &Value) -> String {
    let text = match value {
        Value::String(s) => quote_string(s),
        Value::Number(_) | Value::Bool(_) | Value::Null => value.interpolated().to_string(),
        other => crate::json::to_json(other).to_string(),
    };
    if text.chars().count() > 60 {
        let mut cut: String = text.chars().take(57).collect();
        cut.push_str("...");
        cut
    } else {
        text
    }
}
