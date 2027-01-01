//! TOML (spec 15.8): read as TOML 1.1, and written with a section for
//! each table that needs one.

use std::sync::Arc;

use lask_syntax::number::Number;
use num_bigint::BigInt;
use num_traits::Num;
use toml::de::{DeTable, DeValue};
use toml_datetime::{Date, Datetime, Offset, Time};

use super::{beyond_number, invalid, not_representable};
use crate::value::{Failure, Value};

pub fn decode(text: &str) -> Result<Value, Failure> {
    let table = DeTable::parse(text).map_err(|e| {
        let before = &text[..e.span().map_or(0, |span| span.start).min(text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        invalid(format!("invalid TOML: {line}:{column}: {}", e.message()))
    })?;
    table_value(table.get_ref())
}

fn table_value(table: &DeTable) -> Result<Value, Failure> {
    let fields = table
        .iter()
        .map(|(key, value)| {
            let key: Arc<str> = key.get_ref().as_ref().into();
            Ok((key, value_of(value.get_ref())?))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    Ok(Value::record(fields))
}

/// A date or a time is a `String`: the language has no type of dates.
/// `inf` and `nan` are no numbers of it (spec 4.1).
fn value_of(value: &DeValue) -> Result<Value, Failure> {
    let number = |n: Number| match n.clone().fit() {
        Some(n) => Ok(Value::Number(n)),
        None => Err(beyond_number("TOML", &n)),
    };
    match value {
        DeValue::String(s) => Ok(s.as_ref().into()),
        DeValue::Integer(n) => {
            let n = BigInt::from_str_radix(&n.as_str().replace('_', ""), n.radix())
                .map_err(|e| invalid(format!("invalid TOML: {e}")))?;
            number(Number::new(n, 0))
        }
        DeValue::Float(x) => {
            let x: f64 = x
                .as_str()
                .replace('_', "")
                .parse()
                .map_err(|e| invalid(format!("invalid TOML: {e}")))?;
            match Number::from_f64(x) {
                Some(n) => number(n),
                None => Err(invalid(format!("TOML float {x} is not a Number"))),
            }
        }
        DeValue::Boolean(b) => Ok((*b).into()),
        DeValue::Datetime(at) => Ok(date_text(at).into()),
        DeValue::Array(items) => {
            let items = items.iter().map(|item| value_of(item.get_ref()));
            Ok(Value::from(items.collect::<Result<Vec<_>, _>>()?))
        }
        DeValue::Table(table) => table_value(table),
    }
}

/// `2026-07-23 10:15:04.5 +0900`, as far as it is given.
fn date_text(at: &Datetime) -> String {
    let date = at
        .date
        .map(|Date { year, month, day }| format!("{year:04}-{month:02}-{day:02}"));
    let time = at.time.map(|time| {
        let Time { hour, minute, .. } = time;
        let second = time.second.unwrap_or(0);
        let fraction = match time.nanosecond.unwrap_or(0) {
            0 => String::new(),
            n => format!(".{}", format!("{n:09}").trim_end_matches('0')),
        };
        format!("{hour:02}:{minute:02}:{second:02}{fraction}")
    });
    let offset = at.offset.map(|offset| {
        let minutes = match offset {
            Offset::Z => 0,
            Offset::Custom { minutes } => minutes,
        };
        let sign = if minutes < 0 { '-' } else { '+' };
        let minutes = minutes.abs();
        format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
    });
    let parts: Vec<String> = [date, time, offset].into_iter().flatten().collect();
    parts.join(" ")
}

/// A value as TOML has it.
enum Toml {
    /// A number, a truth value: what has one way to be written.
    Word(String),
    Text(Arc<str>),
    List(Vec<Toml>),
    Table(Table),
}

type Table = Vec<(Arc<str>, Toml)>;

pub fn encode(value: &Value) -> Result<String, Failure> {
    let entries = value
        .entries()
        .ok_or_else(|| not_representable("toml requires an object at the top level"))?;
    let mut sections = Vec::new();
    write_sections(None, &[], &table(entries)?, &mut sections);
    Ok(sections.join("\n"))
}

fn table(entries: Vec<(Arc<str>, &Value)>) -> Result<Table, Failure> {
    entries
        .into_iter()
        .map(|(key, value)| Ok((key, toml(value)?)))
        .collect()
}

fn toml(value: &Value) -> Result<Toml, Failure> {
    Ok(match value {
        Value::String(s) => Toml::Text(s.clone()),
        Value::Bool(b) => Toml::Word(b.to_string()),
        // An integer of TOML is of 64 bits. Any other number is a double,
        // the nearest that TOML can hold.
        Value::Number(n) => Toml::Word(match n.to_i64() {
            Some(n) => n.to_string(),
            None => Number::from_f64(n.to_f64())
                .unwrap_or_else(|| n.clone())
                .generic(),
        }),
        Value::Array(items) => Toml::List(items.iter().map(toml).collect::<Result<_, _>>()?),
        other => match other.entries() {
            Some(entries) => Toml::Table(table(entries)?),
            None => {
                return Err(not_representable(format!(
                    "toml cannot represent {}",
                    value.type_name()
                )));
            }
        },
    })
}

impl Toml {
    /// Whether it stands after a `=` wherever it is.
    fn is_always_simple(&self) -> bool {
        match self {
            Toml::Word(_) | Toml::Text(_) => true,
            Toml::Table(_) => false,
            Toml::List(items) => {
                items.is_empty() || !items.iter().all(|item| matches!(item, Toml::Table(_)))
            }
        }
    }

    /// Whether it can: a table of one such value is written as a dotted
    /// key.
    fn is_simple(&self) -> bool {
        match self {
            Toml::Table(fields) => matches!(&fields[..], [(_, value)] if value.is_simple()),
            other => other.is_always_simple(),
        }
    }
}

/// Write a table, and those inside it that need a section, each as one of
/// `sections`.
fn write_sections(
    is_item: Option<bool>,
    path: &[Arc<str>],
    fields: &Table,
    sections: &mut Vec<String>,
) {
    let all_simple = fields.iter().all(|(_, value)| value.is_simple());
    let (simple, nested): (Vec<_>, Vec<_>) = fields
        .iter()
        .partition(|(_, value)| all_simple || value.is_always_simple());
    let mut lines = String::new();
    if let Some(is_item) = is_item
        && (all_simple || is_item || !simple.is_empty())
    {
        let path: Vec<String> = path.iter().map(|key| key_text(key)).collect();
        let path = path.join(".");
        lines = if is_item {
            format!("[[{path}]]\n")
        } else {
            format!("[{path}]\n")
        };
    }
    for (key, value) in simple {
        lines.push_str(&layout::render(assignment(key, value)));
        lines.push('\n');
    }
    if !lines.is_empty() {
        sections.push(lines);
    }
    for (key, value) in nested {
        let path = [path, std::slice::from_ref(key)].concat();
        match value {
            Toml::Table(fields) => write_sections(Some(false), &path, fields, sections),
            Toml::List(items) => {
                for item in items {
                    if let Toml::Table(fields) = item {
                        write_sections(Some(true), &path, fields, sections);
                    }
                }
            }
            Toml::Word(_) | Toml::Text(_) => {}
        }
    }
}

fn assignment(key: &str, value: &Toml) -> Vec<Layout> {
    let mut path = key_text(key);
    let mut value = value;
    while let Toml::Table(fields) = value
        && let [(key, inner)] = &fields[..]
    {
        path = format!("{path}.{}", key_text(key));
        value = inner;
    }
    let mut out = vec![Layout::Text(path + " = ")];
    out.extend(right_side(value));
    out
}

fn right_side(value: &Toml) -> Vec<Layout> {
    match value {
        Toml::Word(word) => vec![Layout::Text(word.clone())],
        Toml::Text(text) if text.contains('\n') => vec![Layout::Lines(text.clone())],
        Toml::Text(text) => vec![Layout::Text(string(text))],
        Toml::List(items) => vec![Layout::List(items.iter().map(right_side).collect())],
        Toml::Table(fields) => {
            let mut out = vec![Layout::Text("{".into())];
            for (i, (key, value)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(Layout::Text(", ".into()));
                }
                out.extend(assignment(key, value));
            }
            out.push(Layout::Text("}".into()));
            out
        }
    }
}

fn key_text(key: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if !key.is_empty() && key.chars().all(bare) {
        key.into()
    } else {
        string(key)
    }
}

fn string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => push_escaped(&mut out, c),
        }
    }
    out.push('"');
    out
}

/// The text between triple quotes, its newlines as they are.
fn lines(text: &str) -> String {
    let mut out = String::from("\"\"\"\n");
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("\"\"\"") {
            out.push_str("\"\"\\\"");
            rest = after;
            continue;
        }
        rest = &rest[c.len_utf8()..];
        match c {
            '\n' => out.push('\n'),
            '\r' if rest.starts_with('\n') => out.push('\r'),
            '\r' => out.push_str("\\r"),
            '"' => out.push('"'),
            c => push_escaped(&mut out, c),
        }
    }
    out.push_str("\"\"\"");
    out
}

fn push_escaped(out: &mut String, c: char) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\x08' => out.push_str("\\b"),
        '\x1b' => out.push_str("\\e"),
        '\x0c' => out.push_str("\\f"),
        '\t' => out.push_str("\\t"),
        c if is_printable(c) => out.push(c),
        c => match u32::from(c) {
            n @ ..=0xff => out.push_str(&format!("\\x{n:02X}")),
            n @ ..=0xffff => out.push_str(&format!("\\u{n:04X}")),
            n => out.push_str(&format!("\\U{n:08X}")),
        },
    }
}

fn is_printable(c: char) -> bool {
    if c == '\'' {
        return true;
    }
    if c.is_whitespace() {
        return !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}');
    }
    // What a debug print escapes, except that it also escapes a mark at
    // the start of a text.
    let mut buffer = String::from("a");
    buffer.push(c);
    buffer.escape_debug().nth(1) == Some(c)
}

use layout::Layout;

/// How a right-hand side is broken into lines of 80 characters.
mod layout {
    use std::sync::Arc;

    const WIDTH: usize = 80;

    pub enum Layout {
        Text(String),
        /// A string with newlines: between triple quotes when it is too
        /// long for the rest of the line.
        Lines(Arc<str>),
        /// On one line when what follows it up to the next newline fits
        /// too, and otherwise an item on each.
        List(Vec<Vec<Layout>>),
    }

    /// What is left to write, as a list that shares its end.
    enum Rest<'a> {
        End,
        Then(Item<'a>, &'a Rest<'a>),
    }

    #[derive(Clone, Copy)]
    enum Item<'a> {
        All(&'a [Layout]),
        /// The same with every list in it on one line.
        Flat(&'a [Layout]),
        Text(&'a str),
        /// The items of a list after the first, each on a line of its own.
        Items(&'a [Vec<Layout>]),
        FlatItems(&'a [Vec<Layout>]),
    }

    pub fn render(layout: Vec<Layout>) -> String {
        let mut out = String::new();
        write(&layout, &Rest::End, &mut out);
        out
    }

    fn column(out: &str) -> usize {
        out.chars().rev().take_while(|c| *c != '\n').count()
    }

    fn write(layout: &[Layout], rest: &Rest, out: &mut String) {
        for (i, part) in layout.iter().enumerate() {
            let after = Rest::Then(Item::All(&layout[i + 1..]), rest);
            match part {
                Layout::Text(text) => out.push_str(text),
                Layout::Lines(text) => out.push_str(&lines(text, column(out))),
                Layout::List(items) => {
                    let at = column(out);
                    let close = Rest::Then(Item::Text("]"), &after);
                    let items_flat = Rest::Then(Item::FlatItems(items), &close);
                    if fits(at, Item::Text("["), &items_flat) {
                        out.push('[');
                        write_flat_items(items, out);
                        out.push(']');
                        continue;
                    }
                    let end = Rest::Then(Item::Text(" ]"), &after);
                    out.push_str("[ ");
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            out.push('\n');
                            out.push_str(&" ".repeat(at));
                            out.push_str(", ");
                        }
                        let others = Rest::Then(Item::Items(&items[i + 1..]), &end);
                        write(item, &others, out);
                    }
                    out.push_str(" ]");
                }
            }
        }
    }

    fn lines(text: &str, at: usize) -> String {
        if text.chars().count() + at > WIDTH {
            super::lines(text)
        } else {
            super::string(text)
        }
    }

    fn write_flat_items(items: &[Vec<Layout>], out: &mut String) {
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            write_flat(item, out);
        }
    }

    fn write_flat(layout: &[Layout], out: &mut String) {
        for part in layout {
            match part {
                Layout::Text(text) => out.push_str(text),
                Layout::Lines(text) => out.push_str(&super::string(text)),
                Layout::List(items) => {
                    out.push('[');
                    write_flat_items(items, out);
                    out.push(']');
                }
            }
        }
    }

    /// Whether the rest of the line stays within the width.
    fn fits(at: usize, item: Item, rest: &Rest) -> bool {
        let after = |at| match rest {
            Rest::End => at <= WIDTH,
            Rest::Then(item, rest) => fits(at, *item, rest),
        };
        if at > WIDTH {
            return false;
        }
        match item {
            Item::Text(text) => after(at + text.chars().count()),
            Item::Items([]) | Item::FlatItems([]) | Item::All([]) | Item::Flat([]) => after(at),
            // A newline comes next.
            Item::Items(..) => true,
            Item::FlatItems([only]) => fits(at, Item::Flat(only), rest),
            Item::FlatItems([first, others @ ..]) => {
                let others = Rest::Then(Item::FlatItems(others), rest);
                let comma = Rest::Then(Item::Text(", "), &others);
                fits(at, Item::Flat(first), &comma)
            }
            Item::All([part, others @ ..]) => {
                let others = Rest::Then(Item::All(others), rest);
                match part {
                    Layout::Text(text) => fits(at, Item::Text(text), &others),
                    Layout::Lines(text) => {
                        let text = lines(text, at);
                        match text.split_once('\n') {
                            Some((first, _)) => at + first.chars().count() <= WIDTH,
                            None => fits(at, Item::Text(&text), &others),
                        }
                    }
                    Layout::List(items) => {
                        let close = Rest::Then(Item::Text("]"), &others);
                        let flat = Rest::Then(Item::FlatItems(items), &close);
                        if fits(at, Item::Text("["), &flat) {
                            return true;
                        }
                        let [first, more @ ..] = &items[..] else {
                            return false;
                        };
                        let end = Rest::Then(Item::Text(" ]"), &others);
                        let more = Rest::Then(Item::Items(more), &end);
                        let first = Rest::Then(Item::All(first), &more);
                        fits(at, Item::Text("[ "), &first)
                    }
                }
            }
            Item::Flat([part, others @ ..]) => {
                let others = Rest::Then(Item::Flat(others), rest);
                match part {
                    Layout::Text(text) => fits(at, Item::Text(text), &others),
                    Layout::Lines(text) => fits(at, Item::Text(&super::string(text)), &others),
                    Layout::List(items) => {
                        let close = Rest::Then(Item::Text("]"), &others);
                        let flat = Rest::Then(Item::FlatItems(items), &close);
                        fits(at, Item::Text("["), &flat)
                    }
                }
            }
        }
    }
}
