//! The command-word scan of spec 10.9.
//!
//! Given the parts of a command string, this finds the words that stand
//! in command position, so that dispatch can look them up in the
//! module's command declarations. It is a lexical procedure, not an
//! interpretation of shell syntax: beyond the regions and separators
//! named in 10.9 nothing is given meaning.
//!
//! The determinacy principle of 10.9 governs every rule here. The scan
//! decides only where the text alone determines the command words, and
//! reports nothing elsewhere.

use crate::ast::{Expr, TextPart};
use crate::span::Span;

/// A word found in command position.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandWord {
    pub span: Span,
    pub text: String,
    /// Whether the word may name a declared command (10.9): it has no
    /// quotation character, backslash, hole or nested region, and no
    /// `/`.
    pub candidate: bool,
}

/// A region left open, so that the string cannot be segmented at all
/// (10.9).
#[derive(Clone, Debug, PartialEq)]
pub struct Unanalysable {
    /// Where the region opens.
    pub span: Span,
    pub reason: &'static str,
}

/// The command words of a command string, in source order.
pub fn command_words(parts: &[TextPart]) -> Result<Vec<CommandWord>, Unanalysable> {
    analyse(segment, &|_, _| String::new(), parts)
}

/// The programs a command string runs, for `lask envs commands` (spec
/// 11.4): its command words, except that a shell reserved word or a
/// redirection in command position is looked past, and that each hole is
/// part of a word's text, as `shown` writes it (`true` for a raw hole).
/// Dispatch gives neither a meaning (10.9), so this is for listing only.
pub fn program_words(
    shown: &dyn Fn(bool, &Expr) -> String,
    parts: &[TextPart],
) -> Result<Vec<CommandWord>, Unanalysable> {
    analyse(program_segment, shown, parts)
}

/// Whether a string literal is usable as a command name (spec 5):
/// alone as a whole command string it must be exactly one candidate.
pub fn valid_command_name(name: &str) -> bool {
    match command_words(&[TextPart::Chunk(Span::NONE, name.into())]) {
        Ok(words) => matches!(&words[..], [w] if w.candidate && w.text == name),
        Err(_) => false,
    }
}

/// Finds the command word of a segment.
type Segment = fn(&[Word]) -> Option<(usize, CommandWord)>;

fn analyse(
    segment: Segment,
    shown: &dyn Fn(bool, &Expr) -> String,
    parts: &[TextPart],
) -> Result<Vec<CommandWord>, Unanalysable> {
    let mut found = Vec::new();
    scan(segment, &atoms(shown, parts), &mut found)?;
    found.sort_by_key(|(i, _)| *i);
    Ok(found.into_iter().map(|(_, w)| w).collect())
}

// Atoms ---------------------------------------------------------------------

/// A source character, or an opaque hole (10.9: it may expand to any
/// text, so no rule may look through one).
#[derive(Clone, Debug)]
struct Atom {
    /// Its place in the command string, which orders the words of a
    /// nested region against the words around it.
    index: usize,
    span: Span,
    what: Piece,
}

#[derive(Clone, Debug)]
enum Piece {
    Char(char),
    /// A hole, with the text it is shown as.
    Hole(String),
}

impl Atom {
    fn char(&self) -> Option<char> {
        match self.what {
            Piece::Char(c) => Some(c),
            Piece::Hole(_) => None,
        }
    }
}

/// The characters of a chunk, each with its span.
pub(crate) fn chars_with_spans(span: &Span, text: &str) -> Vec<(Span, char)> {
    let mut at = span.start();
    let mut out = Vec::new();
    for c in text.chars() {
        let here = match (&mut at, span.file()) {
            (Some(pos), Some(file)) => {
                let start = *pos;
                if c == '\n' {
                    pos.line += 1;
                    pos.column = 1;
                } else {
                    pos.column += 1;
                }
                Span::between(file, start, *pos)
            }
            _ => Span::NONE,
        };
        out.push((here, c));
    }
    out
}

fn atoms(shown: &dyn Fn(bool, &Expr) -> String, parts: &[TextPart]) -> Vec<Atom> {
    let mut pieces = Vec::new();
    for part in parts {
        match part {
            TextPart::Chunk(span, text) => {
                let chars = chars_with_spans(span, text).into_iter();
                pieces.extend(chars.map(|(span, c)| (span, Piece::Char(c))));
            }
            TextPart::Interp(e) => pieces.push((Span::NONE, Piece::Hole(shown(false, e)))),
            TextPart::Raw(e) => pieces.push((Span::NONE, Piece::Hole(shown(true, e)))),
        }
    }
    let atom = |(index, (span, what))| Atom { index, span, what };
    pieces.into_iter().enumerate().map(atom).collect()
}

// Words ---------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Word {
    atoms: Vec<Atom>,
    /// Still eligible to be a candidate.
    plain: bool,
}

impl Word {
    fn new() -> Word {
        Word {
            atoms: Vec::new(),
            plain: true,
        }
    }

    fn text(&self) -> String {
        let mut text = String::new();
        for a in &self.atoms {
            match &a.what {
                Piece::Char(c) => text.push(*c),
                Piece::Hole(shown) => text.push_str(shown),
            }
        }
        text
    }

    fn command(&self) -> (usize, CommandWord) {
        let text = self.text();
        let span = |s: Span, a: &Atom| s.to(&a.span);
        let word = CommandWord {
            span: self.atoms.iter().fold(Span::NONE, span),
            candidate: self.plain && !text.contains('/'),
            text,
        };
        (self.atoms.first().map_or(0, |a| a.index), word)
    }

    /// A word naming a variable to assign, which stands before a command
    /// word rather than being one (10.9).
    fn is_assignment(&self) -> bool {
        is_assignment(&self.text())
    }
}

pub(crate) fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

// Scanning ------------------------------------------------------------------

/// Walks the atoms, gathering words and segments and going into nested
/// regions. Each command word found comes with the place of its first
/// atom, so that the caller can restore source order.
fn scan(
    segment: Segment,
    atoms: &[Atom],
    found: &mut Vec<(usize, CommandWord)>,
) -> Result<(), Unanalysable> {
    let mut word = Word::new();
    let mut words: Vec<Word> = Vec::new();
    let mut i = 0;
    while let Some(atom) = atoms.get(i) {
        let rest = &atoms[i + 1..];
        let next = rest.first().and_then(Atom::char);
        i += 1;
        let Some(c) = atom.char() else {
            word.plain = false;
            word.atoms.push(atom.clone());
            continue;
        };
        match c {
            '\'' | '"' => {
                let len = quoted(atom, rest, c)?;
                word.plain = false;
                word.atoms.push(atom.clone());
                word.atoms.extend_from_slice(&rest[..len]);
                i += len;
            }
            '\\' => {
                word.plain = false;
                word.atoms.push(atom.clone());
                word.atoms.extend(rest.first().cloned());
                i += 1;
            }
            '(' | '`' | '$' if c != '$' || next == Some('(') => {
                let open = usize::from(c == '$');
                let inner = &rest[open..];
                let len = if c == '`' {
                    inner.iter().position(|a| a.char() == Some('`'))
                } else {
                    closing_paren(inner)
                };
                let len = len.ok_or(Unanalysable {
                    span: atom.span.clone(),
                    reason: "unterminated nested region",
                })?;
                scan(segment, &inner[..len], found)?;
                // It occupies part of one word of the text around it.
                word.plain = false;
                word.atoms.push(atom.clone());
                word.atoms.extend_from_slice(&rest[..open + len + 1]);
                i += open + len + 1;
            }
            // The & or | of a redirection joins the word (10.9).
            '&' | '|' if in_redirection(c, &word, next) => word.atoms.push(atom.clone()),
            '&' | '|' | ';' | '\n' | '\r' => {
                finish(&mut word, &mut words);
                found.extend(segment(&words));
                words.clear();
                if matches!(c, '&' | '|') && next == Some(c) {
                    i += 1;
                }
            }
            ' ' | '\t' => finish(&mut word, &mut words),
            _ => word.atoms.push(atom.clone()),
        }
    }
    finish(&mut word, &mut words);
    found.extend(segment(&words));
    Ok(())
}

fn finish(word: &mut Word, words: &mut Vec<Word>) {
    if !word.atoms.is_empty() {
        words.push(std::mem::replace(word, Word::new()));
    }
    word.plain = true;
}

/// How many atoms a quoted region takes after its opening quote.
fn quoted(open: &Atom, rest: &[Atom], quote: char) -> Result<usize, Unanalysable> {
    let mut i = 0;
    while let Some(atom) = rest.get(i) {
        i += match atom.char() {
            Some(c) if c == quote => return Ok(i + 1),
            Some('\\') if quote == '"' => 2,
            _ => 1,
        };
    }
    Err(Unanalysable {
        span: open.span.clone(),
        reason: "unterminated quoted region",
    })
}

/// Where the parenthesis that closes a nested region is.
fn closing_paren(atoms: &[Atom]) -> Option<usize> {
    let mut depth = 1;
    atoms.iter().position(|a| {
        match a.char() {
            Some('(') => depth += 1,
            Some(')') => depth -= 1,
            _ => {}
        }
        depth == 0
    })
}

/// `>&`, `<&` and `>|` follow a redirection character in the same word;
/// `&>` precedes one.
fn in_redirection(c: char, word: &Word, next: Option<char>) -> bool {
    match word.atoms.last().and_then(Atom::char) {
        Some('>') => true,
        Some('<') if c == '&' => true,
        _ => c == '&' && next == Some('>'),
    }
}

// Segments ------------------------------------------------------------------

/// The command word of a segment: the first word that is no assignment
/// (10.9).
fn segment(words: &[Word]) -> Option<(usize, CommandWord)> {
    words.iter().find(|w| !w.is_assignment()).map(Word::command)
}

/// Words a command follows.
const PASSED: &[&str] = &[
    "!", "{", "}", "if", "then", "elif", "else", "fi", "while", "until", "do", "done", "esac",
];

/// Words that only words that are not commands follow.
const STOPS: &[&str] = &["for", "case", "select", "in"];

/// The program of a segment (spec 11.4): its command word, looking past
/// a reserved word that a command follows and a redirection.
fn program_segment(words: &[Word]) -> Option<(usize, CommandWord)> {
    let mut words = words.iter().skip_while(|w| w.is_assignment()).peekable();
    while let Some(word) = words.next() {
        let text = word.text();
        if STOPS.contains(&text.as_str()) {
            return None;
        }
        if !PASSED.contains(&text.as_str()) {
            match redirection(&text) {
                // An operator standing alone takes the next word.
                Some("") => drop(words.next()),
                Some(_) => {}
                None => return Some(word.command()),
            }
        }
        while words.next_if(|w| w.is_assignment()).is_some() {}
    }
    None
}

/// The target written in a redirection word (`>out`, `2>&1`, `<`),
/// empty when the target is the next word.
fn redirection(word: &str) -> Option<&str> {
    let rest = word.trim_start_matches(|c: char| c.is_ascii_digit());
    let target = rest.trim_start_matches(['<', '>', '&', '|']);
    let op = &rest[..rest.len() - target.len()];
    (op.contains(['<', '>']) && !op.starts_with('|')).then_some(target)
}
