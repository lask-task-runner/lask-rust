//! Where the holes of a command string sit, as the shell will read them
//! (spec 6.6, "Escaping"): the quoting each value has to be escaped for,
//! or why no escaping keeps the value from being read as something else.
//!
//! The reading in `lask_syntax::shell` stops where it cannot go on. This
//! one has to answer for every hole. Where shells read a construct
//! differently, or where its end cannot be told, the holes after it are
//! refused: what is not known to be safe is an error, never a guess.

use std::collections::BTreeMap;

/// A character of the literal text, or a hole by its number. A hole
/// written `#!{e}` is shell source of the author's, and is `Raw`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Atom {
    Char(char),
    Hole(usize),
    Raw,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quoting {
    None,
    Single,
    Double,
    /// In double quotes that are closed for the value and opened again:
    /// right after a `$` or the name of a variable, which the value
    /// would continue, and in a command substitution, where the bash 3.2
    /// of macOS expands the braces of a value in plain double quotes.
    Reopened,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    At {
        quoting: Quoting,
        /// Inside backquotes, which take one more escaping.
        backquoted: bool,
    },
    Refused(&'static str),
}

pub fn hole_places(atoms: Vec<Atom>) -> BTreeMap<usize, Place> {
    let mut reader = Reader {
        atoms,
        at: 0,
        places: BTreeMap::new(),
        lost: None,
    };
    reader.script(Around::default(), false);
    reader.places
}

/// What surrounds the text being read.
#[derive(Clone, Copy, Default)]
struct Around {
    backquotes: bool,
    /// Any command substitution, whose end shells find in different
    /// ways.
    substitution: bool,
    /// Something no hole can be in, and why.
    refuse: Option<&'static str>,
}

struct Reader {
    atoms: Vec<Atom>,
    at: usize,
    places: BTreeMap<usize, Place>,
    /// Why nothing further can be placed.
    lost: Option<&'static str>,
}

/// The word being read.
enum Word {
    Empty,
    Literal(String),
    /// One with something quoted or expanded in it.
    Opaque,
}

struct Document {
    strip: bool,
    quoted: bool,
    end: String,
}

use Atom::{Char, Hole, Raw};

impl Reader {
    fn next(&mut self) -> Option<Atom> {
        let atom = self.atoms.get(self.at).copied();
        self.at += usize::from(atom.is_some());
        atom
    }

    fn ahead(&self, n: usize) -> Option<Atom> {
        self.atoms.get(self.at + n).copied()
    }

    fn ahead_is(&self, n: usize, c: char) -> bool {
        self.ahead(n) == Some(Char(c))
    }

    fn skip(&mut self, n: usize) {
        self.at = (self.at + n).min(self.atoms.len());
    }

    fn lose(&mut self, why: &'static str) {
        self.lost.get_or_insert(why);
    }

    fn refuse(&mut self, hole: usize, why: &'static str) {
        self.places.insert(hole, Place::Refused(why));
    }

    fn place(&mut self, around: Around, hole: usize, quoting: Quoting) {
        match around.refuse.or(self.lost) {
            Some(why) => self.refuse(hole, why),
            None => {
                let backquoted = around.backquotes;
                self.places.insert(
                    hole,
                    Place::At {
                        quoting,
                        backquoted,
                    },
                );
            }
        }
    }

    /// Refuse the holes up to the next `end`, which is not consumed, and
    /// give what was passed.
    fn refuse_until(&mut self, end: char, why: &'static str) -> Vec<Atom> {
        let passed: Vec<Atom> = self.atoms[self.at..]
            .iter()
            .copied()
            .take_while(|a| *a != Char(end))
            .collect();
        for atom in &passed {
            if let Hole(i) = atom {
                self.refuse(*i, why);
            }
        }
        self.skip(passed.len());
        passed
    }

    /// A script: the whole string, the inside of backquotes, or with
    /// `paren` the inside of `$(`, up to its `)`.
    fn script(&mut self, around: Around, paren: bool) {
        let nested = Around {
            substitution: true,
            ..around
        };
        let mut depth = 0usize;
        // Whether a command may begin at this word.
        let mut start = true;
        let mut word = Word::Empty;
        let mut documents: Vec<Document> = Vec::new();
        while let Some(atom) = self.next() {
            let starts_after = match &word {
                Word::Empty => start,
                Word::Literal(t) => start && (RESERVED.contains(&t.as_str()) || t.contains('=')),
                Word::Opaque => false,
            };
            let ends_in_case = paren && start && matches!(&word, Word::Literal(t) if t == "case");
            let c = match atom {
                Raw => {
                    word = Word::Opaque;
                    continue;
                }
                Hole(i) => {
                    self.place(around, i, Quoting::None);
                    word = Word::Opaque;
                    continue;
                }
                Char(c) => c,
            };
            if ends_in_case && " \t\n;&|()<>".contains(c) {
                self.lose(AFTER_CASE);
            }
            match c {
                '\\' => match self.ahead(0) {
                    Some(Char('\n')) => self.skip(1),
                    next => {
                        self.skip(1);
                        if let Some(Hole(i)) = next {
                            self.refuse(i, AFTER_BACKSLASH);
                        }
                        word = Word::Opaque;
                    }
                },
                '\'' => {
                    self.single(around);
                    word = Word::Opaque;
                }
                '"' => {
                    self.double(around);
                    word = Word::Opaque;
                }
                '`' => {
                    self.backquoted(around, false);
                    word = Word::Opaque;
                }
                '$' => {
                    match self.ahead(0) {
                        Some(Char('\'')) => {
                            self.skip(1);
                            let inside = self.refuse_until('\'', IN_ANSI);
                            // With a backslash in it, where it ends
                            // depends on whether the shell has this
                            // quoting.
                            if inside.contains(&Char('\\')) {
                                self.lose(AFTER_ANSI);
                            }
                            self.skip(1);
                        }
                        Some(Hole(i)) => {
                            self.skip(1);
                            self.refuse(i, AFTER_DOLLAR);
                        }
                        _ => {
                            self.expansion(around, false);
                        }
                    }
                    word = Word::Opaque;
                }
                '#' if matches!(word, Word::Empty) => {
                    self.refuse_until('\n', IN_COMMENT);
                    // Some shells look for the end of a substitution
                    // through the quotes of a comment.
                    if around.substitution {
                        self.lose(AFTER_NESTED_COMMENT);
                    }
                }
                '\n' => {
                    for document in documents.drain(..) {
                        self.document(&document);
                    }
                    (start, word) = (true, Word::Empty);
                }
                ' ' | '\t' => (start, word) = (starts_after, Word::Empty),
                ';' | '&' | '|' => (start, word) = (true, Word::Empty),
                '(' if matches!(word, Word::Empty) && start && self.ahead_is(0, '(') => {
                    self.skip(1);
                    self.arithmetic(around, '(', ')', 2);
                    (start, word) = (false, Word::Opaque);
                }
                '(' => {
                    depth += 1;
                    (start, word) = (true, Word::Empty);
                }
                ')' if paren && depth == 0 => return,
                ')' => {
                    depth = depth.saturating_sub(1);
                    (start, word) = (true, Word::Empty);
                }
                '<' if self.ahead_is(0, '<') && self.ahead_is(1, '<') => {
                    self.skip(2);
                    (start, word) = (starts_after, Word::Empty);
                }
                '<' if self.ahead_is(0, '<') => {
                    self.skip(1);
                    if around.substitution {
                        self.lose(AFTER_NESTED_DOCUMENT);
                    }
                    documents.extend(self.delimiter());
                    (start, word) = (starts_after, Word::Empty);
                }
                '<' | '>' if self.ahead_is(0, '(') => {
                    self.skip(1);
                    self.script(nested, true);
                    (start, word) = (starts_after, Word::Opaque);
                }
                '<' | '>' => (start, word) = (starts_after, Word::Empty),
                _ => match &mut word {
                    Word::Empty => word = Word::Literal(c.into()),
                    Word::Literal(t) => t.push(c),
                    Word::Opaque => {}
                },
            }
        }
    }

    /// The rest of a single-quoted region.
    fn single(&mut self, around: Around) {
        while let Some(atom) = self.next() {
            match atom {
                Char('\'') => return,
                Hole(i) => self.place(around, i, Quoting::Single),
                _ => {}
            }
        }
    }

    /// The rest of a double-quoted region.
    fn double(&mut self, around: Around) {
        // Whether what was just read is a `$` or a variable's name.
        let mut joins = false;
        while let Some(atom) = self.next() {
            let joined = std::mem::take(&mut joins);
            match atom {
                Char('"') => return,
                Char('\\') => {
                    if let Some(Hole(i)) = self.ahead(0) {
                        self.refuse(i, AFTER_BACKSLASH);
                    }
                    self.skip(1);
                }
                Char('`') => self.backquoted(around, true),
                Char('$') => joins = self.expansion(around, true),
                Hole(i) => {
                    let reopened = joined || around.substitution;
                    let quoting = if reopened {
                        Quoting::Reopened
                    } else {
                        Quoting::Double
                    };
                    self.place(around, i, quoting);
                }
                _ => {}
            }
        }
    }

    /// What follows a `$`. Gives whether a value written next would
    /// continue it.
    fn expansion(&mut self, around: Around, quoted: bool) -> bool {
        let Some(Char(c)) = self.ahead(0) else {
            return true;
        };
        match c {
            '(' if self.ahead_is(1, '(') => {
                self.skip(2);
                self.arithmetic(around, '(', ')', 2);
            }
            '(' => {
                self.skip(1);
                let nested = Around {
                    substitution: true,
                    ..around
                };
                self.script(nested, true);
            }
            '[' => {
                self.skip(1);
                self.arithmetic(around, '[', ']', 1);
            }
            '{' => {
                self.skip(1);
                self.parameter(around, quoted);
            }
            _ if c == '_' || c.is_ascii_alphabetic() => {
                while matches!(self.ahead(0), Some(Char(c)) if c == '_' || c.is_ascii_alphanumeric())
                {
                    self.skip(1);
                }
                return true;
            }
            _ if "@*#?$!-".contains(c) || c.is_ascii_digit() => self.skip(1),
            // The caller reads it: a quote, or an ordinary character.
            _ => {}
        }
        false
    }

    /// The rest of an arithmetic expansion, whose value the shell
    /// evaluates: a subscript in it runs commands in some shells.
    fn arithmetic(&mut self, around: Around, open: char, close: char, mut depth: usize) {
        let around = Around {
            refuse: Some(IN_ARITHMETIC),
            ..around
        };
        while depth > 0 {
            match self.next() {
                None => return,
                Some(Hole(i)) => self.place(around, i, Quoting::None),
                Some(Char(c)) if c == open => depth += 1,
                Some(Char(c)) if c == close => depth -= 1,
                Some(Char('$')) => {
                    self.expansion(around, true);
                }
                Some(Char('`')) => self.backquoted(around, true),
                Some(Char('\'' | '"' | '\\')) => self.lose(AFTER_ARITHMETIC),
                _ => {}
            }
        }
    }

    /// The rest of a parameter expansion `${...}`.
    fn parameter(&mut self, around: Around, quoted: bool) {
        let around = Around {
            refuse: Some(IN_PARAMETER),
            ..around
        };
        while let Some(atom) = self.next() {
            match atom {
                Hole(i) => self.place(around, i, Quoting::None),
                Char('}') => return,
                Char('\\') => {
                    if !matches!(self.ahead(0), Some(Hole(_))) {
                        self.skip(1);
                    }
                }
                // Whether it quotes in double quotes depends on the
                // shell.
                Char('\'') if quoted => self.lose(AFTER_PARAMETER),
                Char('\'') => self.single(around),
                Char('"') => self.double(around),
                Char('$') => {
                    self.expansion(around, quoted);
                }
                Char('`') => self.backquoted(around, quoted),
                Char('{') => self.lose(AFTER_PARAMETER),
                _ => {}
            }
        }
    }

    /// A backquoted substitution: its text goes to the next unescaped
    /// backquote, a backslash is removed before what it escapes there,
    /// and what is left is a script.
    fn backquoted(&mut self, around: Around, quoted: bool) {
        let mut body = Vec::new();
        while let Some(atom) = self.next() {
            match (atom, self.ahead(0)) {
                (Char('`'), _) => break,
                (Char('\\'), Some(Char(c))) if "\\`$".contains(c) || (quoted && c == '"') => {
                    self.skip(1);
                    body.push(Char(c));
                }
                _ => body.push(atom),
            }
        }
        let twice = around.backquotes.then_some(IN_BACKQUOTES);
        let inner = Around {
            backquotes: true,
            substitution: true,
            refuse: around.refuse.or(twice),
        };
        let rest = std::mem::replace(&mut self.atoms, body);
        let at = std::mem::take(&mut self.at);
        self.script(inner, false);
        self.atoms = rest;
        self.at = at;
    }

    /// The delimiter after `<<`.
    fn delimiter(&mut self) -> Option<Document> {
        let strip = self.ahead_is(0, '-');
        if strip {
            self.skip(1);
        }
        while self.ahead_is(0, ' ') || self.ahead_is(0, '\t') {
            self.skip(1);
        }
        let mut end = String::new();
        let mut quoted = false;
        let mut known = true;
        while let Some(atom) = self.ahead(0) {
            // A hole in it is still to be placed, and refused.
            let Char(c) = atom else {
                known = false;
                break;
            };
            match (c, self.ahead(1)) {
                ('\\', Some(Char(next))) => {
                    self.skip(2);
                    end.push(next);
                    quoted = true;
                }
                ('\'' | '"', _) => {
                    self.skip(1);
                    quoted = true;
                    while let Some(inner) = self.next() {
                        match inner {
                            Char(i) if i == c => break,
                            Char(i) => {
                                known &= !"$`\\\n".contains(i);
                                end.push(i);
                            }
                            _ => known = false,
                        }
                    }
                }
                (' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')', _) => break,
                ('$' | '`', _) => {
                    self.skip(1);
                    known = false;
                }
                _ => {
                    self.skip(1);
                    end.push(c);
                }
            }
        }
        if !known || end.is_empty() {
            self.lose(AFTER_DOCUMENT);
            return None;
        }
        Some(Document { strip, quoted, end })
    }

    /// The lines of a here-document, up to its delimiter. A value may
    /// hold a line that is the delimiter, which nothing can escape.
    fn document(&mut self, document: &Document) {
        while self.at < self.atoms.len() {
            let line = self.refuse_until('\n', IN_DOCUMENT);
            self.skip(1);
            let mut text: String = line
                .iter()
                .filter_map(|a| match a {
                    Char(c) => Some(*c),
                    _ => None,
                })
                .collect();
            if document.strip {
                text = text.trim_start_matches('\t').to_string();
            }
            let literal = line.iter().all(|a| matches!(a, Char(_)));
            if literal && text == document.end {
                return;
            }
            // The next line continues this one, so it may not be the
            // end.
            let backslashes = text.chars().rev().take_while(|c| *c == '\\').count();
            if !document.quoted && backslashes % 2 == 1 {
                self.lose(AFTER_DOCUMENT);
            }
        }
    }
}

const RESERVED: [&str; 10] = [
    "if", "then", "elif", "else", "while", "until", "do", "!", "{", "time",
];

macro_rules! variable {
    ($where:literal) => {
        concat!(
            $where,
            "give the value to a shell variable before it (v=#{...}; ...) and write \"$v\" there"
        )
    };
}

macro_rules! moved {
    ($where:literal) => {
        concat!(
            $where,
            "; give the value to a shell variable before it (v=#{...}; ...) and write \"$v\" here"
        )
    };
}

const AFTER_BACKSLASH: &str =
    "right after a backslash, which would escape the first character of the value";
const AFTER_DOLLAR: &str = "right after a '$', with which the value would be read as an expansion; write '\\$' for the character";
const IN_COMMENT: &str = "in a comment, which a newline in the value would end";
const IN_ANSI: &str = "in $'...', where shells read a value differently; use '...' or \"...\"";
const AFTER_ANSI: &str = "after a $'...' that holds a backslash, whose end depends on the shell; use '...' or \"...\" for it";
const IN_ARITHMETIC: &str =
    "in an arithmetic expression, which the shell evaluates; compute the value in lask";
const AFTER_ARITHMETIC: &str =
    moved!("after an arithmetic expression that holds quotes, whose end depends on the shell");
const IN_PARAMETER: &str = variable!("in a parameter expansion ${...}; ");
const AFTER_PARAMETER: &str =
    moved!("after a parameter expansion ${...} whose end depends on the shell");
const IN_BACKQUOTES: &str = "in backquotes inside backquotes; use $(...)";
const IN_DOCUMENT: &str = variable!("in a here-document, which a line of the value could end; ");
const AFTER_DOCUMENT: &str = moved!("after a here-document whose end cannot be told");
const AFTER_CASE: &str =
    moved!("after 'case' in a command substitution, whose end depends on the shell");
const AFTER_NESTED_COMMENT: &str =
    moved!("after a comment in a command substitution, whose end depends on the shell");
const AFTER_NESTED_DOCUMENT: &str =
    moved!("after a here-document in a command substitution, whose end depends on the shell");
