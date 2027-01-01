//! YAML (spec 15.8): read by the rules of YAML 1.1 for what a plain
//! scalar is, and written in block style.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::number::Number;
use num_bigint::BigInt;
use num_traits::Num;

use self::parse::{Node, Properties};
use self::scan::Style;
use super::{beyond_number, invalid};
use crate::value::{Failure, Record, Value};

mod emit;
mod parse;
mod scan;

pub use emit::encode;

pub fn decode(text: &str) -> Result<Value, Failure> {
    let documents = parse::parse(text).map_err(|e| {
        let context = match e.context {
            "" => String::new(),
            context => format!(",\n{context}"),
        };
        invalid(format!(
            "invalid YAML: YAML parse exception at line {}, column {}{context}:\n{}",
            e.at.line, e.at.column, e.problem
        ))
    })?;
    match &documents[..] {
        [] => Ok(Value::Null),
        [root] => Reader::default().node(root),
        _ => Err(invalid(
            "invalid YAML: Multiple YAML documents encountered".into(),
        )),
    }
}

/// What the nodes with an anchor are, as far as the document was read.
#[derive(Default)]
struct Reader {
    anchors: BTreeMap<String, Value>,
}

/// What `NULL`, `yes` and the like are written as: in lower case, in
/// upper case, or with a capital.
const TRUE: [&str; 11] = [
    "y", "Y", "yes", "Yes", "YES", "on", "On", "ON", "true", "True", "TRUE",
];
const FALSE: [&str; 11] = [
    "n", "N", "no", "No", "NO", "off", "Off", "OFF", "false", "False", "FALSE",
];
const NULL: [&str; 5] = ["null", "Null", "NULL", "~", ""];

impl Reader {
    fn node(&mut self, node: &Node) -> Result<Value, Failure> {
        crate::deep(|| {
            let (properties, value) = match node {
                Node::Alias(name) => return self.alias(name),
                Node::Scalar(properties, text, style) => {
                    (properties, scalar(text, *style, properties)?)
                }
                Node::Sequence(properties, items) => {
                    let items = items.iter().map(|item| self.node(item));
                    let items = items.collect::<Result<Vec<_>, _>>()?;
                    (properties, Value::from(items))
                }
                Node::Mapping(properties, entries) => {
                    (properties, Value::from(self.mapping(entries)?))
                }
            };
            if let Some(anchor) = &properties.anchor {
                self.anchors.insert(anchor.clone(), value.clone());
            }
            Ok(value)
        })
    }

    fn alias(&self, name: &str) -> Result<Value, Failure> {
        let known = self.anchors.get(name).cloned();
        known.ok_or_else(|| invalid(format!("invalid YAML: Unknown alias `{name}`")))
    }

    /// The key a node is: the text of a scalar, whatever it would be of
    /// as a value.
    fn key(&mut self, node: &Node) -> Result<Arc<str>, Failure> {
        match node {
            Node::Scalar(properties, text, style) => {
                if let Some(anchor) = &properties.anchor {
                    let value = scalar(text, *style, properties)?;
                    self.anchors.insert(anchor.clone(), value);
                }
                return Ok(text.as_str().into());
            }
            Node::Alias(name) => {
                if let Value::String(text) = self.alias(name)? {
                    return Ok(text);
                }
            }
            _ => {}
        }
        Err(invalid(
            "invalid YAML: Non-string keys are not supported".into(),
        ))
    }

    /// The fields of a mapping. The value of a `<<` is merged into it: a
    /// mapping, or a sequence of them, the first of which wins. A field
    /// of the mapping's own stays, and one further on replaces a merged
    /// one.
    fn mapping(&mut self, entries: &[(Node, Node)]) -> Result<Record, Failure> {
        let mut fields = Record::new();
        for (key, value) in entries {
            let key = self.key(key)?;
            let value = self.node(value)?;
            match &value {
                Value::Record(given) if *key == *"<<" => add_missing(&mut fields, given),
                Value::Array(items) if *key == *"<<" => {
                    for item in items.iter() {
                        if let Value::Record(given) = item {
                            add_missing(&mut fields, given);
                        }
                    }
                }
                _ => {
                    fields.insert(key, value);
                }
            }
        }
        Ok(fields)
    }
}

fn add_missing(fields: &mut Record, given: &Record) {
    for (key, value) in given {
        fields.entry(key.clone()).or_insert_with(|| value.clone());
    }
}

fn scalar(text: &str, style: Style, properties: &Properties) -> Result<Value, Failure> {
    let is_string = matches!(
        style,
        Style::SingleQuoted | Style::DoubleQuoted | Style::Folded
    ) || properties.tag.as_deref() == Some("tag:yaml.org,2002:str");
    if is_string {
        return Ok(text.into());
    }
    if NULL.contains(&text) {
        return Ok(Value::Null);
    }
    if TRUE.contains(&text) {
        return Ok(true.into());
    }
    if FALSE.contains(&text) {
        return Ok(false.into());
    }
    match number(text) {
        Some(n) => match n.clone().fit() {
            Some(n) => Ok(n.into()),
            None => Err(beyond_number("YAML", &n)),
        },
        None => Ok(text.into()),
    }
}

/// The number a plain scalar is: in decimal, `1.` included, or after `0x`
/// or `0o`.
fn number(text: &str) -> Option<Number> {
    let in_radix = |digits: &str, radix| {
        let well_formed = !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        let n = well_formed.then(|| BigInt::from_str_radix(digits, radix).ok())??;
        Some(Number::new(n, 0))
    };
    if let Some(digits) = text.strip_prefix("0x") {
        return in_radix(digits, 16);
    }
    if let Some(digits) = text.strip_prefix("0o") {
        return in_radix(digits, 8);
    }
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) {
        return None;
    }
    let exponent = match exponent {
        None => 0,
        Some(e) => {
            let unsigned = e.strip_prefix(['+', '-']).unwrap_or(e);
            if unsigned.is_empty() || !digits(unsigned) {
                return None;
            }
            // Past any number there is, however many digits it has.
            let limit = i64::MAX / 4;
            let magnitude = unsigned.parse::<i64>().unwrap_or(limit).min(limit);
            if e.starts_with('-') {
                -magnitude
            } else {
                magnitude
            }
        }
    };
    let coefficient: BigInt = format!("{whole}{fraction}").parse().ok()?;
    let coefficient = if negative { -coefficient } else { coefficient };
    Some(Number::new(coefficient, exponent - fraction.len() as i64))
}
