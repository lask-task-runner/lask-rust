//! The tables that the listings print: a row for each item, and the status
//! of each in color on a terminal.

use std::iter;

/// How a status reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    None,
    Ok,
    /// Worth a look.
    Warn,
    Bad,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell(pub String, pub Tone);

impl<S: Into<String>> From<S> for Cell {
    fn from(text: S) -> Cell {
        Cell(text.into(), Tone::None)
    }
}

impl Cell {
    fn painted(&self, color: bool) -> String {
        let code = match self.1 {
            _ if !color => return self.0.clone(),
            Tone::None => return self.0.clone(),
            Tone::Ok => 32,
            Tone::Warn => 33,
            Tone::Bad => 31,
        };
        format!("\x1b[{code}m{}\x1b[0m", self.0)
    }
}

/// Rows under a header, each column as wide as its widest cell. No line
/// ends in spaces.
pub fn table(color: bool, header: &[&str], rows: &[Vec<Cell>]) -> Vec<String> {
    let header: Vec<Cell> = header.iter().map(|h| Cell::from(*h)).collect();
    let all: Vec<&Vec<Cell>> = iter::once(&header).chain(rows).collect();
    aligned(color, &all)
}

/// Rows of text in columns.
pub fn columns(rows: &[Vec<String>]) -> Vec<String> {
    let rows: Vec<Vec<Cell>> = rows
        .iter()
        .map(|r| r.iter().map(|c| Cell::from(c.as_str())).collect())
        .collect();
    aligned(false, &rows.iter().collect::<Vec<_>>())
}

fn aligned(color: bool, rows: &[&Vec<Cell>]) -> Vec<String> {
    let length = |cell: &Cell| cell.0.chars().count();
    let count = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let width = |i: usize| rows.iter().filter_map(|r| r.get(i)).map(length).max();
    let widths: Vec<usize> = (0..count).map(|i| width(i).unwrap_or(0)).collect();
    let line = |row: &&Vec<Cell>| {
        let mut line = String::new();
        for (i, (cell, width)) in row.iter().zip(&widths).enumerate() {
            line.push_str(&cell.painted(color));
            if i + 1 < count {
                line.push_str(&" ".repeat(width - length(cell) + 2));
            }
        }
        line.trim_end().to_string()
    };
    rows.iter().map(line).collect()
}

/// A digest, a hash or the tag of a recipe, cut to twelve digits. What is
/// pinned to a digest is shown by it, and anything else is left as it is.
///
/// ```
/// use lask::table::short_digest;
/// assert_eq!(short_digest("lask/b61fd44bd7eb0123"), "lask/b61fd44bd7eb");
/// assert_eq!(short_digest("node@sha256:be7c8de0160a99"), "sha256:be7c8de0160a");
/// assert_eq!(short_digest("node:20"), "node:20");
/// ```
pub fn short_digest(text: &str) -> String {
    let digest = text.split_once('@').map_or(text, |(_, digest)| digest);
    for prefix in ["sha256:", "sha256-", "lask/"] {
        if let Some(hash) = digest.strip_prefix(prefix) {
            return format!("{prefix}{}", hash.chars().take(12).collect::<String>());
        }
    }
    digest.into()
}

/// A path with the hash of a cached dependency left out.
///
/// ```
/// let path = ".lask/deps/sha256-ab12/images/Dockerfile";
/// assert_eq!(lask::table::short_path(path), ".lask/deps/…/images/Dockerfile");
/// ```
pub fn short_path(path: &str) -> String {
    let short = |part: &'_ str| match part.starts_with("sha256-") {
        true => "…".to_string(),
        false => part.to_string(),
    };
    path.split('/').map(short).collect::<Vec<_>>().join("/")
}

/// `0.4s`, `14.2s`, `1m12s`.
pub fn seconds(time: f64) -> String {
    if time < 60.0 {
        return format!("{time:.1}s");
    }
    let total = time.round_ties_even() as u64;
    format!("{}m{:02}s", total / 60, total % 60)
}
