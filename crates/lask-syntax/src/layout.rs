//! Which newlines end a statement or a declaration (spec 3.3, 6.5).
//!
//! The lexer gives every newline. This pass drops those that continue
//! what is before them, so that the parser can take each one left as an
//! end. A newline is dropped when
//!
//! - a `(`, a `[` or the `{` of an object is open. The braces of a block
//!   do not count: what is in a block is ended by newlines;
//! - the token before it, or the one after it, continues a statement;
//! - it is before or after the `where` of a refinement (4.7);
//! - the next token is a `within` or the `=` of a function or value
//!   declaration whose header is still open (5). Ending the declaration
//!   there would leave it without an `=`, which is an error, so no
//!   program that parses changes its meaning;
//! - an end is optional there: at the start and the end of the input,
//!   after the `{` of a block, before a `}`, and after a `;`.
//!
//! The brace of a block is told by the token before it: `do`, `try`,
//! `finally`, `else`, `case`, or the `)` of a header. A brace anywhere
//! else is an object's, as no expression can directly follow another.
//! The braces of a class or an instance (4.6) are a block too, told by
//! the word that begins the declaration.

use crate::span::Spanned;
use crate::token::{Keyword, Op, Token};

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Paren,
    Bracket,
    Object,
    Block,
}

#[derive(Default)]
struct State {
    /// In the header of a class or an instance, whose brace opens a
    /// block.
    class_header: bool,
    /// The previous token is the `where` of a refinement, or the `!!`
    /// right after it.
    refining: bool,
    /// In the header of a top-level function or value, before its `=`.
    signature: bool,
    open: Vec<Open>,
    before: Option<Token>,
    previous: Option<Token>,
}

pub fn layout(tokens: Vec<Spanned<Token>>) -> Vec<Spanned<Token>> {
    let mut state = State::default();
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while let Some(t) = tokens.get(i) {
        i += 1;
        if t.value != Token::Newline {
            state.token(&t.value);
            out.push(t.clone());
            continue;
        }
        while tokens.get(i).is_some_and(|t| t.value == Token::Newline) {
            i += 1;
        }
        if state.ends(&tokens[i..]) {
            state.class_header = false;
            state.refining = false;
            state.signature = false;
            state.before = state.previous.replace(Token::Newline);
            out.push(t.clone());
        }
    }
    out
}

impl State {
    fn token(&mut self, t: &Token) {
        let declares = self.open.is_empty()
            && matches!(
                self.previous,
                None | Some(Token::Newline | Token::Semi)
                    | Some(Token::Kw(Keyword::Export | Keyword::Internal))
            );
        self.refining = if t.is_word("where") {
            self.ends_type()
        } else {
            *t == Token::BangBang && self.refining
        };
        if declares {
            self.signature = matches!(t, Token::LowerId(n)
                if !matches!(&**n, "class" | "instance" | "access" | "within"));
        } else if self.open.is_empty() && *t == Token::Assign {
            self.signature = false;
        }
        match t {
            Token::LParen => self.open.push(Open::Paren),
            Token::LBracket => self.open.push(Open::Bracket),
            Token::LBrace => self.open.push(self.brace()),
            Token::RParen => self.close(&[Open::Paren]),
            Token::RBracket => self.close(&[Open::Bracket]),
            Token::RBrace => self.close(&[Open::Object, Open::Block]),
            _ => {}
        }
        self.class_header = if declares && (t.is_word("class") || t.is_word("instance")) {
            true
        } else {
            self.class_header && in_class_header(t)
        };
        self.before = self.previous.replace(t.clone());
    }

    fn close(&mut self, kinds: &[Open]) {
        if self.open.last().is_some_and(|o| kinds.contains(o)) {
            self.open.pop();
        }
    }

    fn brace(&self) -> Open {
        let block = self.class_header
            || matches!(
                self.previous,
                Some(Token::RParen)
                    | Some(Token::Kw(
                        Keyword::Do
                            | Keyword::Case
                            | Keyword::Try
                            | Keyword::Finally
                            | Keyword::Else
                    ))
            );
        if block { Open::Block } else { Open::Object }
    }

    /// Whether a newline, with these tokens after it, is an end.
    fn ends(&self, next: &[Spanned<Token>]) -> bool {
        if self.refining || self.refinement_next(next) {
            return false;
        }
        let first = next.first().map(|t| &t.value);
        let body = |t: &Token| *t == Token::Assign || t.is_word("within");
        if self.signature && self.open.is_empty() && first.is_some_and(body) {
            return false;
        }
        if self.open.last().is_some_and(|o| *o != Open::Block) {
            return false;
        }
        match (&self.previous, first) {
            (None | Some(Token::Semi | Token::LBrace), _) | (_, None | Some(Token::RBrace)) => {
                false
            }
            (Some(p), _) if p.continues_after() && !self.closes_type() => false,
            (_, Some(n)) => !n.continues_before(),
        }
    }

    /// Whether the next line begins with the `where` of a refinement of
    /// the type this one ends with: one followed by `=` or `:` declares a
    /// value of that name, as `where!! =` does a secret one.
    fn refinement_next(&self, next: &[Spanned<Token>]) -> bool {
        let mut next = next.iter().map(|t| &t.value).peekable();
        if !next.next().is_some_and(|t| t.is_word("where")) || !self.ends_type() {
            return false;
        }
        next.next_if(|t| **t == Token::BangBang);
        !matches!(next.next(), Some(Token::Assign | Token::Colon))
    }

    fn ends_type(&self) -> bool {
        matches!(self.previous, Some(Token::UpperId(_))) || self.closes_type()
    }

    /// Whether the previous token is a `>` or a `>>` that closes type
    /// arguments, and compares or composes nothing: it is after a type
    /// name, another closing angle, the `<` of `Record<>`, or a comma.
    /// None of them can be before an operator.
    fn closes_type(&self) -> bool {
        matches!(self.previous, Some(Token::Op(Op::Gt | Op::CompR)))
            && matches!(
                self.before,
                Some(Token::UpperId(_) | Token::Comma | Token::Op(Op::Gt | Op::CompR | Op::Lt))
            )
    }
}

/// What the header of a class or an instance is made of.
fn in_class_header(t: &Token) -> bool {
    matches!(
        t,
        Token::LowerId(_)
            | Token::UpperId(_)
            | Token::Dot
            | Token::Colon
            | Token::Comma
            | Token::Pipe
            | Token::Question
            | Token::Op(Op::Lt | Op::Gt | Op::CompR)
    )
}
