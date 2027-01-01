//! JSON whose numbers are exact (spec 13.1), and whose objects are in the
//! order of their keys.

use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::sync::Arc;

use crate::number::Number;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(Number),
    String(Arc<str>),
    Array(Vec<Json>),
    Object(BTreeMap<Arc<str>, Json>),
}

impl Json {
    pub fn string(text: impl Into<Arc<str>>) -> Json {
        Json::String(text.into())
    }

    pub fn object<K: Into<Arc<str>>>(fields: impl IntoIterator<Item = (K, Json)>) -> Json {
        Json::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// The value of a key of an object.
    pub fn get(&self, key: &str) -> Option<&Json> {
        self.as_object()?.get(key)
    }

    pub fn as_object(&self) -> Option<&BTreeMap<Arc<str>, Json>> {
        match self {
            Json::Object(fields) => Some(fields),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Number(n) => n.to_i64(),
            _ => None,
        }
    }

    /// Reads a document. A key an object gives twice has its last value.
    ///
    /// ```
    /// use lask_syntax::json::Json;
    /// let doc = Json::parse(r#"{"b": [1.50, "\u00e9"], "a": null}"#).unwrap();
    /// assert_eq!(doc.to_string(), r#"{"a":null,"b":[1.5,"é"]}"#);
    /// assert!(Json::parse("[1,]").is_err());
    /// ```
    pub fn parse(text: &str) -> Result<Json, String> {
        Json::parse_noting_duplicates(text).map(|(json, _)| json)
    }

    /// Reads a document, and the first key that an object of it gives
    /// twice.
    pub fn parse_noting_duplicates(text: &str) -> Result<(Json, Option<Arc<str>>), String> {
        let mut parser = Parser {
            text,
            at: 0,
            duplicate: None,
        };
        let json = parser.value()?;
        parser.space();
        if parser.at < text.len() {
            return parser.fail("unexpected text after the value");
        }
        Ok((json, parser.duplicate))
    }

    /// The document over several lines, each level indented by four
    /// spaces.
    ///
    /// ```
    /// use lask_syntax::json::Json;
    /// let doc = Json::parse(r#"{"a": [1, {}]}"#).unwrap();
    /// assert_eq!(doc.pretty(), "{\n    \"a\": [\n        1,\n        {}\n    ]\n}");
    /// ```
    pub fn pretty(&self) -> String {
        let mut out = String::new();
        self.write_pretty(&mut out, 0);
        out
    }

    fn write_pretty(&self, out: &mut String, depth: usize) {
        let line = |out: &mut String, depth: usize| {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', depth * 4));
        };
        match self {
            Json::Array(items) if !items.is_empty() => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, depth + 1);
                    item.write_pretty(out, depth + 1);
                }
                line(out, depth);
                out.push(']');
            }
            Json::Object(fields) if !fields.is_empty() => {
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, depth + 1);
                    write_string(out, key).expect("writing to a string does not fail");
                    out.push_str(": ");
                    value.write_pretty(out, depth + 1);
                }
                line(out, depth);
                out.push('}');
            }
            Json::Number(n) if n.abs() > Number::new(1, 19) => out.push_str(&n.generic()),
            json => write!(out, "{json}").expect("writing to a string does not fail"),
        }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Number(n) if (0..=1024).contains(&n.exponent()) => f.write_str(&n.fixed()),
            Json::Number(n) => f.write_str(&n.generic()),
            Json::String(s) => write_string(f, s),
            Json::Array(items) => {
                f.write_char('[')?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_char(']')
            }
            Json::Object(fields) => {
                f.write_char('{')?;
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_char(',')?;
                    }
                    write_string(f, key)?;
                    write!(f, ":{value}")?;
                }
                f.write_char('}')
            }
        }
    }
}

fn write_string(out: &mut impl Write, text: &str) -> fmt::Result {
    out.write_char('"')?;
    for c in text.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c if c < ' ' => write!(out, "\\u{:04x}", c as u32)?,
            c => out.write_char(c)?,
        }
    }
    out.write_char('"')
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    duplicate: Option<Arc<str>>,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn fail<T>(&self, why: &str) -> Result<T, String> {
        let before = &self.text[..self.at];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        Err(format!("line {line}, column {column}: {why}"))
    }

    fn space(&mut self) {
        let rest = self.rest();
        self.at += rest.len() - rest.trim_start_matches([' ', '\n', '\r', '\t']).len();
    }

    fn take(&mut self, token: &str) -> bool {
        let found = self.rest().starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn value(&mut self) -> Result<Json, String> {
        self.space();
        match self.rest().chars().next() {
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"') => Ok(Json::String(self.string()?)),
            Some('-' | '0'..='9') => self.number(),
            _ if self.take("null") => Ok(Json::Null),
            _ if self.take("true") => Ok(Json::Bool(true)),
            _ if self.take("false") => Ok(Json::Bool(false)),
            Some(_) => self.fail("expected a value"),
            None => self.fail("expected a value, and the text ends"),
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.at += 1;
        let mut fields = BTreeMap::new();
        self.space();
        if self.take("}") {
            return Ok(Json::Object(fields));
        }
        loop {
            self.space();
            if !self.rest().starts_with('"') {
                return self.fail("expected a key");
            }
            let key = self.string()?;
            if self.duplicate.is_none() && fields.contains_key(&key) {
                self.duplicate = Some(key.clone());
            }
            self.space();
            if !self.take(":") {
                return self.fail("expected ':'");
            }
            let value = self.value()?;
            fields.insert(key, value);
            self.space();
            if self.take("}") {
                return Ok(Json::Object(fields));
            }
            if !self.take(",") {
                return self.fail("expected ',' or '}'");
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.take("]") {
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.space();
            if self.take("]") {
                return Ok(Json::Array(items));
            }
            if !self.take(",") {
                return self.fail("expected ',' or ']'");
            }
        }
    }

    fn string(&mut self) -> Result<Arc<str>, String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = self.rest();
            let plain = rest.find(|c| c == '"' || c == '\\' || c < ' ');
            let Some(plain) = plain else {
                return self.fail("the string does not end");
            };
            out.push_str(&rest[..plain]);
            self.at += plain;
            if self.take("\"") {
                return Ok(out.into());
            }
            if !self.take("\\") {
                return self.fail("a control character in a string");
            }
            let escape = self.rest().chars().next();
            self.at += escape.map_or(0, char::len_utf8);
            out.push(match escape {
                Some(c @ ('"' | '\\' | '/')) => c,
                Some('b') => '\u{8}',
                Some('f') => '\u{c}',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('u') => self.code_point()?,
                _ => return self.fail("an unknown escape"),
            });
        }
    }

    /// What follows `\u`: four digits, or the two halves of a surrogate
    /// pair.
    fn code_point(&mut self) -> Result<char, String> {
        let first = self.four_digits()?;
        let code = if (0xd800..0xdc00).contains(&first) && self.take("\\u") {
            let second = self.four_digits()?;
            if !(0xdc00..0xe000).contains(&second) {
                return self.fail("half of a surrogate pair");
            }
            0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
        } else {
            first
        };
        char::from_u32(code).map_or_else(|| self.fail("half of a surrogate pair"), Ok)
    }

    fn four_digits(&mut self) -> Result<u32, String> {
        let digits = self.rest().get(..4).unwrap_or("");
        if !digits.chars().all(|c| c.is_ascii_hexdigit()) || digits.is_empty() {
            return self.fail("expected four hexadecimal digits");
        }
        let code = u32::from_str_radix(digits, 16).expect("they are hexadecimal digits");
        self.at += 4;
        Ok(code)
    }

    fn number(&mut self) -> Result<Json, String> {
        let bytes = self.rest().as_bytes();
        let digits = |from: usize| {
            let digits = bytes[from..].iter().take_while(|b| b.is_ascii_digit());
            from + digits.count()
        };
        let start = usize::from(bytes[0] == b'-');
        let mut end = digits(start);
        if end == start || (bytes[start] == b'0' && end > start + 1) {
            return self.fail("not a number");
        }
        if bytes.get(end) == Some(&b'.') {
            let fraction = digits(end + 1);
            if fraction == end + 1 {
                return self.fail("a number without digits after its point");
            }
            end = fraction;
        }
        if let Some(b'e' | b'E') = bytes.get(end) {
            let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
            let exponent = digits(end + 1 + sign);
            if exponent == end + 1 + sign {
                return self.fail("a number without digits in its exponent");
            }
            end = exponent;
        }
        match self.rest()[..end].parse() {
            Ok(number) => {
                self.at += end;
                Ok(Json::Number(number))
            }
            Err(_) => self.fail("not a number"),
        }
    }
}
