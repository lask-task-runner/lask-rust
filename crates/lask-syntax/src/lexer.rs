//! The lexer (spec chapter 3, with the lexical rules of command
//! expressions, 6.6, and environment expressions, 6.7).
//!
//! It gives a flat list of tokens in which newlines are explicit; the
//! rules by which a newline continues a statement (6.5) are applied
//! afterwards, by [`crate::layout`]. The tokens of an interpolation and
//! of the `[env]` of a command are nested in the token they are in, so
//! that the parser needs no modes.

use crate::code::{ErrorCode, Stage};
use crate::diagnostic::Diagnostic;
use crate::layout::layout;
use crate::number::Number;
use crate::span::{Pos, Span, Spanned};
use crate::token::{CmdStream, CommandToken, Keyword, Op, StrPart, Token};
use std::sync::Arc;

/// The tokens of a module, newlines included.
pub fn lex(file: &str, src: &str) -> Result<Vec<Spanned<Token>>, Diagnostic> {
    lex_with_comments(file, src).map(|(tokens, _)| tokens)
}

/// The tokens of a module, and the spans of its comments in order.
pub fn lex_with_comments(
    file: &str,
    src: &str,
) -> Result<(Vec<Spanned<Token>>, Vec<Span>), Diagnostic> {
    let mut lexer = Lexer::new(file, src);
    match lexer.module() {
        Ok(tokens) => Ok((tokens, lexer.comments)),
        Err(e) => Err(Diagnostic::new(
            ErrorCode::SyntaxUnexpectedToken,
            Stage::Syntax,
            Span::between(&lexer.file, e.at, e.at),
            e.message,
        )),
    }
}

/// The tokens of a module after the newline rules of spec 6.5.
pub fn lex_layout(file: &str, src: &str) -> Result<Vec<Spanned<Token>>, Diagnostic> {
    lex(file, src).map(layout)
}

struct LexError {
    at: Pos,
    message: String,
}

type Lexed<T> = Result<T, LexError>;

struct Lexer<'a> {
    file: Arc<str>,
    src: &'a str,
    offset: usize,
    line_start: usize,
    pos: Pos,
    comments: Vec<Span>,
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn line_end(c: char) -> bool {
    c == '\n' || c == '\r'
}

fn ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn env_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "/:.-_@".contains(c)
}

/// Punctuation by its lexemes: of two that begin alike, the longer one
/// first.
const PUNCTUATION: &[(&str, Token)] = &[
    ("...", Token::Ellipsis),
    ("->", Token::Arrow),
    ("--", Token::DashDash),
    ("|>", Token::Op(Op::PipeR)),
    ("||", Token::Op(Op::Or)),
    ("<|", Token::Op(Op::PipeL)),
    ("<<", Token::Op(Op::CompL)),
    ("<=", Token::Op(Op::Le)),
    (">>", Token::Op(Op::CompR)),
    (">=", Token::Op(Op::Ge)),
    ("==", Token::Op(Op::Eq)),
    ("!=", Token::Op(Op::Ne)),
    ("!!", Token::BangBang),
    ("&&", Token::Op(Op::And)),
    ("!", Token::Op(Op::Not)),
    ("<", Token::Op(Op::Lt)),
    (">", Token::Op(Op::Gt)),
    ("=", Token::Assign),
    ("+", Token::Op(Op::Add)),
    ("-", Token::Op(Op::Sub)),
    ("*", Token::Op(Op::Mul)),
    ("/", Token::Op(Op::Div)),
    ("(", Token::LParen),
    (")", Token::RParen),
    ("[", Token::LBracket),
    ("]", Token::RBracket),
    ("{", Token::LBrace),
    ("}", Token::RBrace),
    ("|", Token::Pipe),
    ("&", Token::Amp),
    ("?", Token::Question),
    (",", Token::Comma),
    (":", Token::Colon),
    (";", Token::Semi),
    (".", Token::Dot),
    ("\\", Token::Backslash),
];

impl<'a> Lexer<'a> {
    fn new(file: &str, src: &'a str) -> Lexer<'a> {
        Lexer {
            file: file.into(),
            src,
            offset: 0,
            line_start: 0,
            pos: Pos::new(1, 1),
            comments: Vec::new(),
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.offset..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.offset += c.len_utf8();
        if c == '\n' {
            self.pos = Pos::new(self.pos.line + 1, 1);
            self.line_start = self.offset;
        } else {
            self.pos.column += 1;
        }
        Some(c)
    }

    /// Takes `lexeme` if it is next.
    fn eat(&mut self, lexeme: &str) -> bool {
        let found = self.rest().starts_with(lexeme);
        if found {
            lexeme.chars().for_each(|_| {
                self.next();
            });
        }
        found
    }

    fn eat_newline(&mut self) -> bool {
        self.eat("\r\n") || self.eat("\n")
    }

    fn take_while(&mut self, test: impl Fn(char) -> bool) -> &'a str {
        let start = self.offset;
        while self.peek().is_some_and(&test) {
            self.next();
        }
        &self.src[start..self.offset]
    }

    fn span_from(&self, start: Pos) -> Span {
        Span::between(&self.file, start, self.pos)
    }

    fn fail<T>(&self, message: impl Into<String>) -> Lexed<T> {
        Err(LexError {
            at: self.pos,
            message: message.into(),
        })
    }

    /// An error at the next character, which is not what is wanted here.
    fn unexpected<T>(&self, expecting: &str) -> Lexed<T> {
        let found = match self.peek() {
            None => "end of input".to_string(),
            Some('\n') => "newline".to_string(),
            Some('\r') => "carriage return".to_string(),
            Some('\t') => "tab".to_string(),
            Some(c) => format!("'{c}'"),
        };
        self.fail(format!("unexpected {found}\nexpecting {expecting}"))
    }

    fn module(&mut self) -> Lexed<Vec<Spanned<Token>>> {
        let mut out = Vec::new();
        self.space()?;
        while self.peek().is_some() {
            out.push(self.token("a token")?);
            self.space()?;
        }
        Ok(out)
    }

    /// Skips spaces, tabs and comments, which nest (spec 3.1), but not
    /// newlines.
    fn space(&mut self) -> Lexed<()> {
        loop {
            self.take_while(blank);
            let start = self.pos;
            if self.eat("//") {
                self.take_while(|c| !line_end(c));
            } else if self.eat("/*") {
                let mut depth = 1;
                while depth > 0 {
                    if self.eat("*/") {
                        depth -= 1;
                    } else if self.eat("/*") {
                        depth += 1;
                    } else if self.next().is_none() {
                        return self.fail("unterminated block comment");
                    }
                }
            } else {
                return Ok(());
            }
            let span = self.span_from(start);
            self.comments.push(span);
        }
    }

    fn token(&mut self, expecting: &str) -> Lexed<Spanned<Token>> {
        let start = self.pos;
        let token = self.token_value(expecting)?;
        Ok(Spanned::new(self.span_from(start), token))
    }

    fn token_value(&mut self, expecting: &str) -> Lexed<Token> {
        match self.peek() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' => Ok(self.word()),
            Some(c) if c.is_ascii_digit() => self.number(),
            Some('$') => self.command(),
            Some('#') => {
                self.next();
                match self.take_while(env_char) {
                    "" => self.unexpected("environment character"),
                    head => Ok(Token::EnvHead(head.into())),
                }
            }
            Some('\'') => {
                self.next();
                let text = self.take_while(|c| c != '\'');
                if self.eat("'") {
                    Ok(Token::RawString(text.into()))
                } else {
                    self.unexpected("closing '")
                }
            }
            Some('"') => self.string(),
            _ if self.eat_newline() => Ok(Token::Newline),
            _ => {
                for (lexeme, token) in PUNCTUATION {
                    if self.eat(lexeme) {
                        return Ok(token.clone());
                    }
                }
                self.unexpected(expecting)
            }
        }
    }

    fn word(&mut self) -> Token {
        let word = self.take_while(ident_char);
        if let Some(k) = Keyword::from_text(word) {
            return Token::Kw(k);
        }
        match word {
            "true" => Token::Bool(true),
            "false" => Token::Bool(false),
            "null" => Token::Null,
            _ if word.starts_with(|c: char| c.is_ascii_uppercase()) => Token::UpperId(word.into()),
            _ => Token::LowerId(word.into()),
        }
    }

    /// A decimal with an optional fraction (spec 3.3): `1.foo` is the
    /// number 1 and an accessor.
    fn number(&mut self) -> Lexed<Token> {
        let (start, at) = (self.offset, self.pos);
        self.take_while(|c| c.is_ascii_digit());
        let mut after = self.rest().chars();
        if after.next() == Some('.') && after.next().is_some_and(|c| c.is_ascii_digit()) {
            self.next();
            self.take_while(|c| c.is_ascii_digit());
        }
        let value: Option<Number> = self.src[start..self.offset].parse().ok();
        match value.and_then(|n: Number| n.fit()) {
            Some(n) => Ok(Token::Number(n)),
            None => Err(LexError {
                at,
                message: "number literal is outside the range of Number (about 1.8e308)".into(),
            }),
        }
    }

    fn string(&mut self) -> Lexed<Token> {
        self.next();
        let mut parts = Parts::default();
        loop {
            let start = self.pos;
            if self.eat("#{") {
                let tokens = self.nested(Token::LBrace, Token::RBrace)?;
                parts.0.push(StrPart::Interp(tokens));
            } else if self.eat("\"") {
                return Ok(Token::Str(parts.finish()));
            } else if self.eat("\\") {
                let c = self.escape()?;
                parts.text(self.span_from(start), &c.to_string());
            } else if self.eat("#") {
                parts.text(self.span_from(start), "#");
            } else {
                let plain = |c| !matches!(c, '"' | '\\' | '\n' | '\r' | '#');
                match self.take_while(plain) {
                    "" => return self.unexpected("closing \""),
                    text => parts.text(self.span_from(start), text),
                }
            }
        }
    }

    /// What follows the `\` of an escape.
    fn escape(&mut self) -> Lexed<char> {
        let Some(c) = self.next() else {
            return self.unexpected("escape character");
        };
        match c {
            '\\' | '"' => Ok(c),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'u' => {
                if !self.eat("{") {
                    return self.unexpected("'{'");
                }
                let digits = self.take_while(|c| c.is_ascii_hexdigit());
                if digits.is_empty() {
                    return self.unexpected("hex digit");
                }
                if !self.eat("}") {
                    return self.unexpected("'}' or hex digit");
                }
                // Any number of leading zeros is fine, so they are not
                // what makes the value too large.
                let digits = digits.trim_start_matches('0');
                let code = match digits {
                    "" => Some(0),
                    d if d.len() > 6 => None,
                    d => u32::from_str_radix(d, 16).ok(),
                };
                match code {
                    Some(n @ 0..=0x10FFFF) => match char::from_u32(n) {
                        Some(c) => Ok(c),
                        None => {
                            self.fail("unicode escape names a surrogate, which is not a character")
                        }
                    },
                    _ => self.fail("unicode escape out of range"),
                }
            }
            _ => self.fail(format!("invalid escape sequence: \\{c}")),
        }
    }

    /// A command expression: `$`, a stream selector and `[env]`, which
    /// follow each other without a space, and the command string, which
    /// runs to the end of the line, or to the closing brace when it is
    /// in braces (spec 6.6).
    fn command(&mut self) -> Lexed<Token> {
        self.next();
        let stream = if self.eat("2") {
            CmdStream::Err
        } else if self.eat("*") {
            CmdStream::All
        } else {
            self.eat("1");
            CmdStream::Out
        };
        let env = if self.eat("[") {
            Some(self.nested(Token::LBracket, Token::RBracket)?)
        } else {
            None
        };
        self.take_while(blank);
        let line = self.pos.line;
        let braced = self.eat("{");
        let parts = if braced {
            self.braced_string(line)?
        } else {
            self.command_string()?
        };
        Ok(Token::Command(Box::new(CommandToken {
            stream,
            env,
            parts,
            braced,
        })))
    }

    /// The pieces both kinds of command string have.
    fn command_piece(&mut self, parts: &mut Parts) -> Lexed<bool> {
        let start = self.pos;
        for hole in ["#{", "#!{"] {
            if self.rest().starts_with('\\') && self.rest()[1..].starts_with(hole) {
                self.next();
                self.eat(hole);
                parts.text(self.span_from(start), hole);
                return Ok(true);
            }
        }
        let after = self.rest().strip_prefix('\\').unwrap_or("");
        if after.starts_with('\n') || after.starts_with("\r\n") {
            self.next();
            self.eat_newline();
            // A line continuation: nothing, but it has a place.
            parts.text(self.span_from(start), "");
        } else if self.eat("#{") {
            let tokens = self.nested(Token::LBrace, Token::RBrace)?;
            parts.0.push(StrPart::Interp(tokens));
        } else if self.eat("#!{") {
            let tokens = self.nested(Token::LBrace, Token::RBrace)?;
            parts.0.push(StrPart::RawInterp(tokens));
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// An unbraced command string. When nothing follows the head on its
    /// line, it is the next line, which must be indented deeper than the
    /// line of the head.
    fn command_string(&mut self) -> Lexed<Vec<StrPart>> {
        self.take_while(blank);
        self.command_on_next_line();
        let mut parts = Parts::default();
        loop {
            if self.command_piece(&mut parts)? {
                continue;
            }
            let start = self.pos;
            let text = self.take_while(|c| !matches!(c, '\n' | '\r' | '\\' | '#'));
            if !text.is_empty() {
                parts.text(self.span_from(start), text);
            } else if let Some(c @ ('\\' | '#')) = self.peek() {
                self.next();
                parts.text(self.span_from(start), &c.to_string());
            } else {
                break;
            }
        }
        let mut parts = parts.finish();
        trim_end(&mut parts, blank, false);
        if parts.is_empty() {
            return self.fail("a command cannot be empty: write it after the '$' on the same line, or on the next line indented deeper than this one");
        }
        Ok(parts)
    }

    fn command_on_next_line(&mut self) {
        let Some(next) = self
            .rest()
            .strip_prefix("\r\n")
            .or_else(|| self.rest().strip_prefix('\n'))
        else {
            return;
        };
        let indent = |s: &str| s.chars().take_while(|c| blank(*c)).count();
        let depth = indent(next);
        let empty = next[depth..].chars().next().is_none_or(line_end);
        if !empty && depth > indent(&self.src[self.line_start..]) {
            self.eat_newline();
            self.take_while(blank);
        }
    }

    /// The inside of `${ ... }`, through its closing brace. Braces are
    /// counted whatever the quoting of the shell; one after a `\` is not,
    /// and is kept as written, backslash and all.
    fn braced_string(&mut self, line: u32) -> Lexed<Vec<StrPart>> {
        self.take_while(|c| blank(c) || line_end(c));
        let mut depth = 0;
        let mut parts = Parts::default();
        loop {
            if self.command_piece(&mut parts)? {
                continue;
            }
            let start = self.pos;
            let plain = |c| !matches!(c, '\\' | '#' | '{' | '}' | '\r');
            let text = self.take_while(plain);
            if !text.is_empty() {
                parts.text(self.span_from(start), text);
                continue;
            }
            let text = match self.next() {
                None => {
                    return self.fail(format!(
                        "the command opened with '{{' on line {line} has no closing '}}'"
                    ));
                }
                Some('}') if depth == 0 => break,
                Some('}') => {
                    depth -= 1;
                    "}".to_string()
                }
                Some('{') => {
                    depth += 1;
                    "{".to_string()
                }
                Some('\\') => match self.peek() {
                    Some(c) if !line_end(c) => {
                        self.next();
                        format!("\\{c}")
                    }
                    _ => "\\".to_string(),
                },
                Some('\r') if self.eat("\n") => "\n".to_string(),
                Some(c) => c.to_string(),
            };
            parts.text(self.span_from(start), &text);
        }
        let mut parts = parts.finish();
        trim_end(&mut parts, |c| blank(c) || c == '\n', true);
        if parts.is_empty() {
            return self.fail("a command between braces cannot be empty");
        }
        Ok(parts)
    }

    /// The tokens up to the closing bracket, which is taken and left
    /// out. Newlines mean nothing inside brackets (spec 6.5).
    fn nested(&mut self, open: Token, close: Token) -> Lexed<Vec<Spanned<Token>>> {
        let mut out = Vec::new();
        let mut depth = 1;
        loop {
            self.space()?;
            let t = self.token("token before closing delimiter")?;
            if t.value == close {
                depth -= 1;
                if depth == 0 {
                    return Ok(out);
                }
            } else if t.value == open {
                depth += 1;
            } else if t.value == Token::Newline {
                continue;
            }
            out.push(t);
        }
    }
}

/// The parts of a string, neighbouring texts joined.
#[derive(Default)]
struct Parts(Vec<StrPart>);

impl Parts {
    fn text(&mut self, span: Span, text: &str) {
        if let Some(StrPart::Chunk(s, t)) = self.0.last_mut() {
            *s = s.to(&span);
            *t = format!("{t}{text}").into();
        } else {
            self.0.push(StrPart::Chunk(span, text.into()));
        }
    }

    fn finish(mut self) -> Vec<StrPart> {
        self.0
            .retain(|p| !matches!(p, StrPart::Chunk(_, t) if t.is_empty()));
        self.0
    }
}

/// Removes the whitespace that ends a command string, but not a space
/// written after a `\`, which the shell reads as part of a word (spec
/// 6.6). The backslash may itself be escaped.
fn trim_end(parts: &mut Vec<StrPart>, space: impl Fn(char) -> bool, through: bool) {
    while let Some(StrPart::Chunk(_, text)) = parts.last_mut() {
        let mut kept: &str = text;
        while let Some(shorter) = kept.strip_suffix(&space) {
            let backslashes = shorter.chars().rev().take_while(|c| *c == '\\').count();
            if backslashes % 2 == 1 {
                break;
            }
            kept = shorter;
        }
        if !kept.is_empty() {
            if kept.len() < text.len() {
                *text = kept.into();
            }
            return;
        }
        parts.pop();
        if !through {
            return;
        }
    }
}
