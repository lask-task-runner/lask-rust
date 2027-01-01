//! Values written as YAML.

use lask_syntax::json::Json;

use super::scan::is_break;
use super::{FALSE, NULL, TRUE, number};

/// A value in block style, as libyaml writes it, which the reference
/// implementation uses: what a program wrote into a file before stays as
/// it was.
pub fn encode(json: &Json) -> String {
    let mut writer = Writer {
        out: String::new(),
        column: 0,
        indent: None,
        whitespace: true,
        indention: true,
        is_open: false,
    };
    writer.node(json, Place::Alone);
    writer.write_indent();
    if writer.is_open {
        writer.out.push_str("...\n");
    }
    writer.out
}

const INDENT: usize = 2;
const WIDTH: usize = 80;
/// A longer key is written after a `?`.
const SIMPLE_KEY: usize = 128;

/// Where a node is written.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// At the top, or as an item of a sequence.
    Alone,
    /// As the value of a key, or as a key after a `?`.
    Mapping,
    /// As a key before its `:`, which has to be on one line.
    SimpleKey,
}

struct Writer {
    out: String,
    column: usize,
    /// None outside of any block.
    indent: Option<usize>,
    /// Whether the last thing written was white space.
    whitespace: bool,
    /// Whether only the indentation and indicators are on the line.
    indention: bool,
    /// Whether the last block scalar ended in more than one newline, so
    /// that the end of the document has to be marked.
    is_open: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Plain,
    Single,
    Double,
    Literal,
}

impl Writer {
    fn node(&mut self, json: &Json, place: Place) {
        crate::deep(|| match json {
            Json::Null => self.scalar("null", Style::Plain, place),
            Json::Bool(true) => self.scalar("true", Style::Plain, place),
            Json::Bool(false) => self.scalar("false", Style::Plain, place),
            Json::Number(n) => {
                let text = if n.exponent() == 0 {
                    n.fixed()
                } else {
                    n.generic()
                };
                self.scalar(&text, Style::Plain, place);
            }
            Json::String(s) => self.string(s, place),
            Json::Array(items) if items.is_empty() => self.empty("[", "]"),
            Json::Object(fields) if fields.is_empty() => self.empty("{", "}"),
            Json::Array(items) => {
                // A sequence under its key is not indented.
                let outer = self.indent;
                if !(place == Place::Mapping && !self.indention) {
                    self.increase_indent();
                }
                for item in items.iter() {
                    self.write_indent();
                    self.indicator("-", true, false, true);
                    self.node(item, Place::Alone);
                }
                self.indent = outer;
            }
            Json::Object(fields) => {
                let outer = self.indent;
                self.increase_indent();
                for (key, value) in fields.iter() {
                    self.write_indent();
                    if key.len() <= SIMPLE_KEY && !key.contains(is_break) {
                        self.string(key, Place::SimpleKey);
                        self.indicator(":", false, false, false);
                    } else {
                        self.indicator("?", true, false, true);
                        self.string(key, Place::Mapping);
                        self.write_indent();
                        self.indicator(":", true, false, true);
                    }
                    self.node(value, Place::Mapping);
                }
                self.indent = outer;
            }
        });
    }

    fn increase_indent(&mut self) {
        self.indent = Some(self.indent.map_or(0, |n| n + INDENT));
    }

    fn empty(&mut self, open: &str, close: &str) {
        self.indicator(open, true, true, false);
        self.indicator(close, false, false, false);
    }

    fn string(&mut self, text: &str, place: Place) {
        let reads_as_other = text.is_empty()
            || text == "*"
            || NULL.contains(&text)
            || TRUE.contains(&text)
            || FALSE.contains(&text)
            || number(text).is_some();
        let style = if text.contains('\n') {
            Style::Literal
        } else if reads_as_other {
            Style::Single
        } else {
            Style::Plain
        };
        self.scalar(text, style, place);
    }

    /// Write a scalar in the style, or in the nearest that can hold it.
    fn scalar(&mut self, text: &str, mut style: Style, place: Place) {
        let fits = Fits::of(text);
        let on_one_line = place == Place::SimpleKey;
        if on_one_line && text.contains(is_break) {
            style = Style::Double;
        }
        if style == Style::Plain && !fits.plain {
            style = Style::Single;
        }
        if style == Style::Single && !fits.single {
            style = Style::Double;
        }
        if style == Style::Literal && (!fits.literal || on_one_line) {
            style = Style::Double;
        }
        let outer = self.indent;
        self.indent = Some(outer.map_or(INDENT, |n| n + INDENT));
        match style {
            Style::Plain => self.plain(text, !on_one_line),
            Style::Single => self.single(text, !on_one_line),
            Style::Double => self.double(text, !on_one_line),
            Style::Literal => self.literal(text),
        }
        self.indent = outer;
    }

    fn put(&mut self, c: char) {
        self.out.push(c);
        self.column += 1;
    }

    fn line_break(&mut self, c: char) {
        self.out.push(c);
        self.column = 0;
    }

    fn write_indent(&mut self) {
        let indent = self.indent.unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.line_break('\n');
        }
        while self.column < indent {
            self.put(' ');
        }
        self.whitespace = true;
        self.indention = true;
    }

    fn indicator(&mut self, text: &str, spaced: bool, is_space: bool, is_indention: bool) {
        if spaced && !self.whitespace {
            self.put(' ');
        }
        text.chars().for_each(|c| self.put(c));
        self.whitespace = is_space;
        self.indention = self.indention && is_indention;
    }

    fn plain(&mut self, text: &str, may_fold: bool) {
        if !self.whitespace {
            self.put(' ');
        }
        self.folded(text, may_fold, false);
        self.whitespace = false;
        self.indention = false;
    }

    fn single(&mut self, text: &str, may_fold: bool) {
        self.indicator("'", true, false, false);
        if self.folded(text, may_fold, true) {
            self.write_indent();
        }
        self.indicator("'", false, false, false);
        self.whitespace = false;
        self.indention = false;
    }

    /// Write a text that a line too long may be broken in, and say whether
    /// it ends in a newline.
    fn folded(&mut self, text: &str, may_fold: bool, quoted: bool) -> bool {
        let mut after_space = false;
        let mut after_break = false;
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let next = chars.peek().map(|(_, c)| *c);
            if c == ' ' {
                let at_end = quoted && (at == 0 || next.is_none());
                if may_fold && !after_space && self.column > WIDTH && !at_end && next != Some(' ') {
                    self.write_indent();
                } else {
                    self.put(c);
                }
                after_space = true;
            } else if is_break(c) {
                if !after_break && c == '\n' {
                    self.line_break('\n');
                }
                self.line_break(c);
                self.indention = true;
                after_break = true;
            } else {
                if after_break {
                    self.write_indent();
                }
                if quoted && c == '\'' {
                    self.put(c);
                }
                self.put(c);
                self.indention = false;
                after_space = false;
                after_break = false;
            }
        }
        after_break
    }

    fn double(&mut self, text: &str, may_fold: bool) {
        self.indicator("\"", true, false, false);
        let mut after_space = false;
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let next = chars.peek().map(|(_, c)| *c);
            if !is_printable(c) || is_break(c) || c == '"' || c == '\\' {
                self.escape(c);
                after_space = false;
            } else if c == ' ' {
                if may_fold && !after_space && self.column > WIDTH && at != 0 && next.is_some() {
                    self.write_indent();
                    if next == Some(' ') {
                        self.put('\\');
                    }
                } else {
                    self.put(c);
                }
                after_space = true;
            } else {
                self.put(c);
                after_space = false;
            }
        }
        self.indicator("\"", false, false, false);
        self.whitespace = false;
        self.indention = false;
    }

    fn escape(&mut self, c: char) {
        let escape = match c {
            '\0' => "\\0".into(),
            '\x07' => "\\a".into(),
            '\x08' => "\\b".into(),
            '\t' => "\\t".into(),
            '\n' => "\\n".into(),
            '\x0b' => "\\v".into(),
            '\x0c' => "\\f".into(),
            '\r' => "\\r".into(),
            '\x1b' => "\\e".into(),
            '"' => "\\\"".into(),
            '\\' => "\\\\".into(),
            '\u{85}' => "\\N".into(),
            '\u{a0}' => "\\_".into(),
            '\u{2028}' => "\\L".into(),
            '\u{2029}' => "\\P".into(),
            c => match u32::from(c) {
                n @ ..=0xff => format!("\\x{n:02X}"),
                n @ ..=0xffff => format!("\\u{n:04X}"),
                n => format!("\\U{n:08X}"),
            },
        };
        escape.chars().for_each(|c| self.put(c));
    }

    fn literal(&mut self, text: &str) {
        self.indicator("|", true, false, false);
        if text.starts_with(|c| c == ' ' || is_break(c)) {
            self.indicator(&INDENT.to_string(), false, false, false);
        }
        let mut from_end = text.chars().rev();
        self.is_open = false;
        match (from_end.next().is_some_and(is_break), from_end.next()) {
            (false, _) => self.indicator("-", false, false, false),
            (true, before) if before.is_none_or(is_break) => {
                self.indicator("+", false, false, false);
                self.is_open = true;
            }
            _ => {}
        }
        self.line_break('\n');
        self.indention = true;
        self.whitespace = true;
        let mut after_break = true;
        for c in text.chars() {
            if is_break(c) {
                self.line_break(c);
                self.indention = true;
                after_break = true;
            } else {
                if after_break {
                    self.write_indent();
                }
                self.put(c);
                self.indention = false;
                after_break = false;
            }
        }
    }
}

/// What may stand unescaped. Nothing past the first 65,536 characters may.
fn is_printable(c: char) -> bool {
    matches!(c, '\n' | ' '..='~' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}')
        && c != '\u{feff}'
}

/// The styles that can hold a text.
struct Fits {
    plain: bool,
    single: bool,
    literal: bool,
}

impl Fits {
    fn of(text: &str) -> Fits {
        let blank =
            |c: Option<char>| c.is_none_or(|c| matches!(c, ' ' | '\t' | '\0') || is_break(c));
        let mut indicator = text.starts_with("---") || text.starts_with("...");
        let mut special = false;
        // A space after a newline, and one before.
        let mut break_space = false;
        let mut space_break = false;
        let mut previous = None;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let before_blank = blank(chars.peek().copied());
            indicator |= match previous {
                None => "#,[]{}&*!|>'\"%@`".contains(c) || ("?:-".contains(c) && before_blank),
                Some(_) => (c == ':' && before_blank) || (c == '#' && blank(previous)),
            };
            special |= !is_printable(c);
            break_space |= c == ' ' && previous.is_some_and(is_break);
            space_break |= is_break(c) && previous == Some(' ');
            previous = Some(c);
        }
        let at_edge = |c: char| c == ' ' || is_break(c);
        let has_edge = text.starts_with(at_edge) || text.ends_with(at_edge);
        let has_break = text.contains(is_break);
        let single = !(break_space || space_break || special);
        Fits {
            plain: single && !(has_edge || has_break || indicator),
            single,
            literal: !(text.is_empty() || text.ends_with(' ') || space_break || special),
        }
    }
}
