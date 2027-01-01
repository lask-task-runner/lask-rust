//! CSV (RFC 4180), whose first row names the fields.

use std::sync::Arc;

use super::not_representable;
use crate::value::{Failure, Value};

/// A record for each row after the first. Every field is a `String`: no
/// type is read into the text (spec 15.8).
pub fn decode(text: &str) -> Value {
    let mut rows = rows(text).into_iter();
    let Some(header) = rows.next() else {
        return Value::Array([].into());
    };
    let header: Vec<Arc<str>> = header.into_iter().map(Arc::from).collect();
    rows.filter(|cells| *cells != [""])
        .map(|cells| {
            let cells = cells.into_iter().chain(std::iter::repeat(String::new()));
            Value::record(header.iter().cloned().zip(cells.map(Value::from)))
        })
        .collect::<Vec<_>>()
        .into()
}

/// The cells of each row. A quoted cell may hold separators, newlines and
/// doubled quotes.
fn rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    // None until something of the cell is read, which tells an empty last
    // line from a row of one empty cell.
    let mut cell: Option<String> = None;
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.get_or_insert_default().push('"');
            }
            '"' => {
                cell.get_or_insert_default();
                quoted = !quoted;
            }
            ',' if !quoted => row.push(cell.take().unwrap_or_default()),
            '\r' | '\n' if !quoted => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                row.push(cell.take().unwrap_or_default());
                rows.push(std::mem::take(&mut row));
            }
            c => cell.get_or_insert_default().push(c),
        }
    }
    if !row.is_empty() || cell.is_some() {
        row.push(cell.unwrap_or_default());
        rows.push(row);
    }
    rows
}

pub fn encode(value: &Value) -> Result<String, Failure> {
    let not_objects = || not_representable("csv requires an array of objects");
    let items = value.as_array().ok_or_else(not_objects)?;
    let rows = items
        .iter()
        .map(|item| item.entries().ok_or_else(not_objects))
        .collect::<Result<Vec<_>, _>>()?;
    let Some(first) = rows.first() else {
        return Ok(String::new());
    };
    let header: Vec<Arc<str>> = first.iter().map(|(name, _)| name.clone()).collect();
    let mut out = line(&header);
    for row in &rows {
        // A ragged row would silently drop or invent a column.
        if !row.iter().map(|(name, _)| name).eq(&header) {
            return Err(not_representable(
                "every csv row must carry the same fields as the first",
            ));
        }
        let cells = row.iter().map(|(_, value)| match value {
            Value::String(_) | Value::Number(_) | Value::Bool(_) => Ok(value.interpolated()),
            other => Err(not_representable(format!(
                "csv cannot represent {}",
                other.type_name()
            ))),
        });
        out.push_str(&line(&cells.collect::<Result<Vec<_>, _>>()?));
    }
    Ok(out)
}

fn line(cells: &[Arc<str>]) -> String {
    let cells: Vec<String> = cells
        .iter()
        .map(|cell| {
            if cell.contains([',', '"', '\r', '\n']) {
                format!("\"{}\"", cell.replace('"', "\"\""))
            } else {
                cell.to_string()
            }
        })
        .collect();
    cells.join(",") + "\n"
}
