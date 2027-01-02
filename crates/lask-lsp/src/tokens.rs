//! Semantic tokens: what each part of a source is, read from the lexer,
//! with the comments and what strings and commands hold in their holes.

use lask_compile::editor::EditorCache;
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::lexer::lex_with_comments;
use lask_syntax::span::{Pos, Span, Spanned};
use lask_syntax::token::{CommandToken, Keyword, Op, StrPart, Token};

use crate::document::Document;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Type,
    Variable,
    Function,
    Macro,
    Keyword,
    Comment,
    String,
    Number,
    Operator,
}

impl TokenKind {
    /// The kinds in the order of the legend that the editor is given.
    pub const LEGEND: [(TokenKind, &str); 9] = [
        (TokenKind::Type, "type"),
        (TokenKind::Variable, "variable"),
        (TokenKind::Function, "function"),
        (TokenKind::Macro, "macro"),
        (TokenKind::Keyword, "keyword"),
        (TokenKind::Comment, "comment"),
        (TokenKind::String, "string"),
        (TokenKind::Number, "number"),
        (TokenKind::Operator, "operator"),
    ];
}

/// A token within one line, in the units of the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticToken {
    pub line: u32,
    pub start: u32,
    pub length: u32,
    pub kind: TokenKind,
}

/// The tokens of a document, with the command words that gave a command
/// its environment (spec 10.9) as references: a reader sees which word
/// decides where the line runs, and a line where none is marked has no
/// environment. They come from the dispatch itself, and not from a second
/// matching of the editor's own.
///
/// # Errors
/// The error of a document that the lexer does not get through.
pub fn semantic_tokens(
    cache: &mut EditorCache,
    doc: &Document,
) -> Result<Vec<SemanticToken>, Diagnostic> {
    let core = cache.compile_partial(&doc.path, doc.text).core;
    let uses = core.iter().flat_map(|c| &c.command_uses);
    let words = uses.flat_map(|u| &u.words).map(|w| w.span.clone());
    tokens_with(words.collect(), doc)
}

/// The tokens that the lexer alone tells.
///
/// # Errors
/// That of the lexer.
pub fn lexical_tokens(doc: &Document) -> Result<Vec<SemanticToken>, Diagnostic> {
    tokens_with(vec![], doc)
}

/// The data of the protocol: five numbers for each token, its position
/// being relative to the token before it.
pub fn encoded(tokens: &[SemanticToken]) -> Vec<u32> {
    let (mut line, mut start) = (0, 0);
    let mut out = Vec::with_capacity(tokens.len() * 5);
    for t in tokens {
        if t.line != line {
            start = 0;
        }
        let kind = TokenKind::LEGEND.iter().position(|(k, _)| *k == t.kind);
        let kind = kind.expect("the legend has every kind") as u32;
        out.extend([t.line - line, t.start - start, t.length, kind, 0]);
        (line, start) = (t.line, t.start);
    }
    out
}

/// A part of the source that is one kind of thing.
struct Atom {
    start: Pos,
    end: Pos,
    kind: TokenKind,
}

impl Atom {
    fn of(span: &Span, kind: TokenKind) -> Option<Atom> {
        let r = span.0.as_ref()?;
        Some(Atom {
            start: r.start,
            end: r.end,
            kind,
        })
    }
}

fn tokens_with(words: Vec<Span>, doc: &Document) -> Result<Vec<SemanticToken>, Diagnostic> {
    let (tokens, comments) = lex_with_comments(&doc.path, doc.text)?;
    let marks = keyword_marks(&tokens);
    let mut reader = Reader {
        doc,
        words,
        atoms: vec![],
    };
    for (i, token) in tokens.iter().enumerate() {
        if marks[i] {
            reader
                .atoms
                .extend(Atom::of(&token.span, TokenKind::Keyword));
        } else {
            reader.token(token);
        }
    }
    let comments = comments.iter();
    let mut atoms = reader.atoms;
    atoms.extend(comments.filter_map(|c| Atom::of(c, TokenKind::Comment)));
    atoms.sort_by_key(|a| (a.start, a.end));
    atoms.dedup_by_key(|a| (a.start, a.end));
    Ok(atoms.iter().flat_map(|a| by_line(doc, a)).collect())
}

/// The protocol has no token of several lines: one is split into a token
/// for each.
fn by_line(doc: &Document, atom: &Atom) -> Vec<SemanticToken> {
    let mut out = Vec::new();
    for line in atom.start.line..=atom.end.line {
        let from = if line == atom.start.line {
            atom.start
        } else {
            Pos::new(line, 1)
        };
        let to = if line == atom.end.line {
            atom.end
        } else {
            Pos::new(line, doc.lines.get(line).chars().count() as u32 + 1)
        };
        let (from, to) = (doc.lines.position(from), doc.lines.position(to));
        if from < to {
            out.push(SemanticToken {
                line: from.line,
                start: from.character,
                length: to.character - from.character,
                kind: atom.kind,
            });
        }
    }
    out
}

struct Reader<'a> {
    doc: &'a Document<'a>,
    /// The command words that gave a command its environment.
    words: Vec<Span>,
    atoms: Vec<Atom>,
}

impl Reader<'_> {
    fn token(&mut self, token: &Spanned<Token>) {
        let kind = match &token.value {
            Token::Str(parts) => {
                let from = self.atoms.len();
                self.holes(parts);
                if let Some(r) = &token.span.0 {
                    self.fill(from, r.start, r.end);
                }
                return;
            }
            Token::Command(command) => return self.command(&token.span, command),
            Token::UpperId(_) => TokenKind::Type,
            Token::Op(_) => TokenKind::Operator,
            Token::LowerId(_) => TokenKind::Variable,
            Token::Kw(_) => TokenKind::Keyword,
            Token::Null | Token::Bool(_) | Token::EnvHead(_) => TokenKind::Macro,
            Token::Number(_) => TokenKind::Number,
            Token::RawString(_) => TokenKind::String,
            _ => return,
        };
        self.atoms.extend(Atom::of(&token.span, kind));
    }

    fn holes(&mut self, parts: &[StrPart]) {
        for part in parts {
            if let StrPart::Interp(tokens) | StrPart::RawInterp(tokens) = part {
                tokens.iter().for_each(|t| self.token(t));
            }
        }
    }

    /// A command: its `$` with the stream as a function, and its shell
    /// text as a string. The brackets of its environment and the braces
    /// around it are punctuation.
    fn command(&mut self, span: &Span, command: &CommandToken) {
        let Some(r) = &span.0 else { return };
        let past = |pos: Pos, by: u32| Pos::new(pos.line, pos.column + by);
        let selected = self.doc.lines.char_at(past(r.start, 1));
        let has_stream = matches!(selected, Some('1' | '2' | '*'));
        let head_end = past(r.start, if has_stream { 2 } else { 1 });
        self.atoms.push(Atom {
            start: r.start,
            end: head_end,
            kind: TokenKind::Function,
        });
        let mut body = head_end;
        if let Some(env) = &command.env {
            env.iter().for_each(|t| self.token(t));
            let last = env.iter().filter_map(|t| t.span.end()).max();
            let last = last.unwrap_or(past(head_end, 1));
            body = self.just_past(']', last).unwrap_or(last);
        }
        let mut end = r.end;
        if command.braced
            && let Some(open) = self.just_past('{', body)
        {
            body = open;
            end.column -= 1;
        }
        let from = self.atoms.len();
        self.holes(&command.parts);
        let words = self.words.iter().filter(|w| span.contains(w));
        let words = words.filter_map(|w| Atom::of(w, TokenKind::Function));
        self.atoms.extend(words);
        self.fill(from, body, end);
    }

    /// The position just past the first such character of a line, at or
    /// after a position.
    fn just_past(&self, wanted: char, from: Pos) -> Option<Pos> {
        let rest = self.doc.lines.get(from.line).chars();
        let mut rest = rest.skip(from.column as usize - 1);
        let skipped = rest.position(|c| c == wanted)? as u32;
        Some(Pos::new(from.line, from.column + skipped + 1))
    }

    /// Makes what the atoms from an index on leave of a range string text.
    fn fill(&mut self, from: usize, start: Pos, end: Pos) {
        self.atoms[from..].sort_by_key(|a| (a.start, a.end));
        let mut at = start;
        let mut gaps = Vec::new();
        let mut gap = |start: Pos, end: Pos| {
            if start < end {
                gaps.push(Atom {
                    start,
                    end,
                    kind: TokenKind::String,
                });
            }
        };
        for atom in &self.atoms[from..] {
            gap(at, atom.start);
            at = at.max(atom.end);
        }
        gap(at, end);
        self.atoms.extend(gaps);
    }
}

/// Which tokens are the words that are keywords only where the grammar
/// puts them (spec 3.3), and identifiers everywhere else.
fn keyword_marks(tokens: &[Spanned<Token>]) -> Vec<bool> {
    let mut marks = vec![false; tokens.len()];
    let value = |i: usize| tokens.get(i).map(|t| &t.value);
    for i in 0..tokens.len() {
        match &tokens[i].value {
            Token::Kw(Keyword::Command) if value(i + 1) == Some(&Token::LBrace) => {
                mark_command(tokens, i + 2, &mut marks);
            }
            Token::LowerId(word) => {
                let after_dot = i > 0 && tokens[i - 1].value == Token::Dot;
                let declares = matches!(
                    (&**word, value(i + 1), value(i + 2)),
                    ("within", Some(Token::LBrace | Token::UpperId(_)), _)
                        | ("within", Some(Token::LowerId(_)), Some(Token::Dot))
                        | ("access", Some(Token::UpperId(_)), _)
                        | ("class" | "instance", Some(Token::LowerId(_)), _)
                );
                if declares && !after_dot {
                    marks[i] = true;
                }
                if &**word == "where" && refines(tokens, i) {
                    marks[i] = true;
                    // The `!!` of an assumed refinement is part of its
                    // keyword (spec 4.7).
                    let next = i + 1 + newlines(&tokens[i + 1..]);
                    if value(next) == Some(&Token::BangBang) {
                        marks[next] = true;
                    }
                }
            }
            _ => {}
        }
    }
    marks
}

fn newlines(tokens: &[Spanned<Token>]) -> usize {
    let others = tokens.iter().position(|t| t.value != Token::Newline);
    others.unwrap_or(tokens.len())
}

/// Marks the `on` and the `schema` of a command declaration (spec 5),
/// whose words begin at an index. `schema` follows the environment, so it
/// is the first one outside brackets that is not the environment itself
/// nor a field of it.
fn mark_command(tokens: &[Spanned<Token>], words: usize, marks: &mut [bool]) {
    let Some(close) = tokens[words..]
        .iter()
        .position(|t| t.value == Token::RBrace)
    else {
        return;
    };
    let on = words + close + 1;
    if !tokens.get(on).is_some_and(|t| t.value.is_word("on")) {
        return;
    }
    marks[on] = true;
    let mut depth = 0u32;
    for i in on + 1..tokens.len() {
        match &tokens[i].value {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => depth = depth.saturating_sub(1),
            _ if depth > 0 || i == on + 1 => {}
            Token::Newline => return,
            t if t.is_word("schema") && tokens[i - 1].value != Token::Dot => {
                marks[i] = true;
                return;
            }
            _ => {}
        }
    }
}

/// Whether the `where` at an index refines a type (spec 4.7), which it
/// does directly after the type of an annotation or an alias. In an
/// expression no identifier follows an upper-case name, and a `>` there
/// has no `<` after an upper-case name to close. On the line after a type
/// it refines it too, unless an `=` or a `:` follows, which declares a
/// value of that name (6.5).
fn refines(tokens: &[Spanned<Token>], at: usize) -> bool {
    let mut end = at;
    while end > 0 && tokens[end - 1].value == Token::Newline {
        end -= 1;
    }
    if end < at {
        let marked = tokens.get(at + 1).map(|t| &t.value) == Some(&Token::BangBang);
        let next = tokens.get(at + 1 + usize::from(marked)).map(|t| &t.value);
        if matches!(next, Some(Token::Assign | Token::Colon)) {
            return false;
        }
    }
    ends_type(&tokens[..end])
}

fn ends_type(tokens: &[Spanned<Token>]) -> bool {
    let mut open = match tokens.last().map(|t| &t.value) {
        Some(Token::UpperId(_)) => return true,
        Some(Token::Op(Op::Gt)) => 1,
        Some(Token::Op(Op::CompR)) => 2,
        _ => return false,
    };
    let mut before = tokens[..tokens.len() - 1].iter().rev().map(|t| &t.value);
    while let Some(token) = before.next() {
        match token {
            Token::Op(Op::Gt) => open += 1,
            // Two closing brackets, as the parser reads it.
            Token::Op(Op::CompR) => open += 2,
            Token::Op(Op::Lt) if open == 1 => {
                return matches!(before.next(), Some(Token::UpperId(_)));
            }
            Token::Op(Op::Lt) => open -= 1,
            Token::Assign | Token::LBrace | Token::RBrace | Token::Newline => return false,
            _ => {}
        }
    }
    false
}
