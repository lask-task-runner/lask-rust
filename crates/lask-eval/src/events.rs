//! What a run tells of itself (spec chapter 12): its trace and its
//! spans, and the events of its calls (12.5, 13.3).

use std::fmt::Write;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use lask_syntax::json::Json;

use crate::json::to_json;
use crate::value::Value;

/// A 128-bit identifier of a run, in hexadecimal (spec 12.4).
pub type TraceId = Arc<str>;

/// A 64-bit identifier of a call or a command, unique in its trace
/// (spec 12.10).
pub type SpanId = Arc<str>;

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system gives random bytes");
    bytes
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").expect("writing to a string does not fail");
    }
    out
}

pub fn new_trace_id() -> TraceId {
    hex(&random_bytes::<16>()).into()
}

pub fn new_span_id() -> SpanId {
    loop {
        // All zeros is no span (W3C trace context).
        let bytes = random_bytes::<8>();
        if bytes != [0; 8] {
            return hex(&bytes).into();
        }
    }
}

/// A time in UTC to the millisecond (spec 12.3).
///
/// ```
/// use std::time::{Duration, UNIX_EPOCH};
/// let t = UNIX_EPOCH + Duration::from_millis(1_784_801_704_123);
/// assert_eq!(lask_eval::events::timestamp(t), "2026-07-23T10:15:04.123Z");
/// ```
pub fn timestamp(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, secs) = (since.as_secs() / 86400, since.as_secs() % 86400);
    let (year, month, day) = date_of(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        since.subsec_millis()
    )
}

/// The date so many days after 1970-01-01, in the Gregorian calendar.
///
/// The year is taken to start in March, so that the day a leap year adds
/// is its last, and every 400 of them have the same 146,097 days.
pub fn date_of(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let in_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * in_year + 2) / 153;
    let day = (in_year - (153 * month + 2) / 5 + 1) as u32;
    let month = if month < 10 { month + 3 } else { month - 9 } as u32;
    (year + era * 400 + i64::from(month <= 2), month, day)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Call,
    Return,
    Fail,
}

/// An event of a call of a declared function.
#[derive(Clone, Debug)]
pub struct Event {
    pub kind: EventKind,
    pub trace: TraceId,
    pub time: SystemTime,
    /// What refers to the function (spec 13.2).
    pub function: Json,
    /// Its arguments, its result or its error, in short and masked.
    pub payload: Json,
    /// The same on every event of one call.
    pub span: SpanId,
    /// The call it was made in.
    pub parent: Option<SpanId>,
}

impl Event {
    pub fn to_json(&self) -> Json {
        let (kind, payload) = match self.kind {
            EventKind::Call => ("call", "args"),
            EventKind::Return => ("return", "result"),
            EventKind::Fail => ("fail", "error"),
        };
        let mut fields = vec![
            ("kind", Json::string(kind)),
            ("traceId", Json::String(self.trace.clone())),
            ("timestamp", Json::string(timestamp(self.time))),
            ("function", self.function.clone()),
            ("spanId", Json::String(self.span.clone())),
            (payload, self.payload.clone()),
        ];
        if let Some(parent) = &self.parent {
            fields.push(("parentSpanId", Json::String(parent.clone())));
        }
        Json::object(fields)
    }
}

/// A value in short, for an event (spec 12.7).
pub fn summary(value: &Value) -> Json {
    to_json(&limited(value, 3))
}

fn limited(value: &Value, depth: u32) -> Value {
    match value {
        Value::String(s) if s.chars().count() > 256 => {
            let mut cut: String = s.chars().take(253).collect();
            cut.push_str("...");
            cut.into()
        }
        Value::Array(items) if depth == 0 => format!("<array of {}>", items.len()).into(),
        Value::Map(_) if depth == 0 => "<map>".into(),
        Value::Record(_) if depth == 0 => "<record>".into(),
        Value::Array(items) => Value::Array(items.iter().map(|v| limited(v, depth - 1)).collect()),
        Value::Map(map) => Value::Map(Arc::new(
            map.iter()
                .map(|(k, v)| (k.clone(), limited(v, depth - 1)))
                .collect(),
        )),
        Value::Record(fields) => Value::record(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), limited(v, depth - 1))),
        ),
        other => other.clone(),
    }
}
