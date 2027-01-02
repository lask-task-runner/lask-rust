//! What may be written at a position, read from the tokens before it.
//!
//! Completion asks this before it gathers candidates, so that a type
//! annotation offers types, `within` offers access constraints, and the
//! braces of an environment or a constraint offer their fields, instead of
//! every name in scope. It reads tokens and not the syntax tree since the
//! source is half-written whenever completion is asked for: the tokens
//! before the cursor are there even when the declaration they belong to
//! does not parse yet.

use lask_syntax::lexer::lex;
use lask_syntax::span::{Pos, Spanned};
use lask_syntax::token::{Keyword, Name, Op, Token};

use crate::document::Document;

#[derive(Clone, Debug, PartialEq)]
pub enum Context {
    /// An expression: the names in scope.
    Expr,
    Type,
    /// The head of an arm of a `case` on a value: a type, or `else` (spec
    /// 6.9).
    CaseHead,
    /// The name of an access constraint, after `within` or the `&` of a
    /// bound, and after the dot of a namespace there (spec 10.11).
    Within,
    /// A field of a literal whose fields are fixed, and those already
    /// written in it.
    Fields(Fields, Vec<Name>),
}

/// A literal whose fields are fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fields {
    /// An access constraint, `{ files: "ro" }` (spec 10.11).
    Access,
    /// The run options of an environment, `#alpine{ network: "none" }`
    /// (spec 10.2).
    RunOptions,
    /// The options of an image, `#alpine(platform = ...)` (spec 6.7).
    ImageOptions,
}

/// What may be written at a position, where the word being written starts.
/// The tokens of the whole source are given when the lexer gets through
/// it, which saves reading what comes before the position again.
pub fn context_at(doc: &Document, tokens: Option<&[Spanned<Token>]>, pos: Pos) -> Context {
    let before;
    let tokens = match tokens {
        Some(tokens) => tokens,
        None => match lex(&doc.path, &doc.before(pos)) {
            Ok(tokens) => {
                before = tokens;
                &before
            }
            // In a string, say.
            Err(_) => return Context::Expr,
        },
    };
    let mut reader = Reader::default();
    for token in tokens {
        let Some(r) = &token.span.0 else { continue };
        if r.start >= pos {
            break;
        }
        if pos < r.end {
            return Context::Expr;
        }
        reader.read(&token.value);
    }
    reader.context()
}

/// An open bracket.
#[derive(Clone, Debug, PartialEq)]
enum Frame {
    Paren(Paren),
    Bracket,
    Angle,
    Brace(Brace),
}

/// What a parenthesis opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paren {
    /// The value of a `case`, whose braces hold arms with type heads.
    CaseValue,
    ImageOptions,
    /// The head of a block: `if (...) {`, `catch (e) {`.
    BlockHead,
    /// The head of a loop, `for (x: xs) {`: a value follows its colon.
    ForHead,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
enum Brace {
    Block,
    CaseArms,
    Fixed(Fields, Vec<Name>),
    /// A record or a map, whose keys are free.
    Literal,
}

/// What type may be there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum InType {
    #[default]
    No,
    /// One may come next.
    Next,
    /// One is being written: a name, or the closed arguments of one, which
    /// `|`, `.` or `<` may continue.
    Written,
}

#[derive(Default)]
struct Reader {
    stack: Vec<Frame>,
    /// The tokens of the line, but for the newlines within brackets.
    line: Vec<Token>,
    /// The last tokens, newlines included.
    recent: Vec<Token>,
    in_type: InType,
    /// What the parenthesis just closed had opened.
    closed: Option<Paren>,
}

impl Reader {
    fn read(&mut self, token: &Token) {
        self.advance(token);
        if *token == Token::Newline && self.stack.is_empty() {
            self.line.clear();
        } else {
            self.line.push(token.clone());
        }
        if self.recent.len() == 4 {
            self.recent.remove(0);
        }
        self.recent.push(token.clone());
    }

    fn advance(&mut self, token: &Token) {
        let closed = self.closed.take();
        let in_type = std::mem::take(&mut self.in_type);
        let starts_key = self.starts_key();
        match token {
            Token::LParen => {
                let paren = match self.recent.last() {
                    Some(Token::Kw(Keyword::Case)) => Paren::CaseValue,
                    Some(Token::EnvHead(_)) => Paren::ImageOptions,
                    Some(Token::Kw(Keyword::For)) => Paren::ForHead,
                    Some(Token::Kw(Keyword::If | Keyword::Catch)) => Paren::BlockHead,
                    _ => Paren::Other,
                };
                self.stack.push(Frame::Paren(paren));
            }
            Token::LBracket => self.stack.push(Frame::Bracket),
            Token::LBrace => {
                let brace = self.opened_brace(closed);
                self.stack.push(Frame::Brace(brace));
            }
            Token::RParen => {
                if let Some(Frame::Paren(paren)) = self.stack.pop() {
                    self.closed = Some(paren);
                }
            }
            Token::RBracket | Token::RBrace => {
                self.stack.pop();
            }
            Token::LowerId(name) => match self.stack.last_mut() {
                Some(Frame::Brace(Brace::Fixed(_, seen))) if starts_key => seen.push(name.clone()),
                Some(Frame::Paren(Paren::ImageOptions)) if starts_key => {}
                // The namespace of a qualified type.
                _ if in_type == InType::Next => self.in_type = InType::Written,
                _ => {}
            },
            Token::UpperId(_) if in_type == InType::Next => self.in_type = InType::Written,
            Token::Dot | Token::Pipe if in_type == InType::Written => self.in_type = InType::Next,
            Token::Question if in_type == InType::Written => self.in_type = InType::Written,
            Token::Op(Op::Lt) if in_type == InType::Written => {
                self.stack.push(Frame::Angle);
                self.in_type = InType::Next;
            }
            Token::Op(Op::Gt) if self.stack.last() == Some(&Frame::Angle) => {
                self.stack.pop();
                self.in_type = InType::Written;
            }
            Token::Comma if self.stack.last() == Some(&Frame::Angle) => {
                self.in_type = InType::Next;
            }
            Token::Colon => match self.stack.last() {
                // A value follows the key of a literal.
                Some(Frame::Brace(b)) if *b != Brace::Block => {}
                Some(Frame::Paren(Paren::ForHead)) => {}
                _ => self.in_type = InType::Next,
            },
            Token::Assign if self.stack.is_empty() => {
                if let [Token::Kw(Keyword::Type), ..] = self.declaration() {
                    self.in_type = InType::Next;
                }
            }
            _ => {}
        }
    }

    fn opened_brace(&self, closed: Option<Paren>) -> Brace {
        let access = || Brace::Fixed(Fields::Access, vec![]);
        let run_options = || Brace::Fixed(Fields::RunOptions, vec![]);
        match self.recent.last() {
            Some(Token::EnvHead(_)) => run_options(),
            Some(Token::Amp) => access(),
            Some(t) if t.is_word("within") => access(),
            Some(Token::Assign)
                if self
                    .declaration()
                    .first()
                    .is_some_and(|t| t.is_word("access")) =>
            {
                access()
            }
            Some(Token::Kw(
                Keyword::Do | Keyword::Try | Keyword::Finally | Keyword::Else | Keyword::Case,
            )) => Brace::Block,
            Some(Token::RParen) => match closed {
                Some(Paren::CaseValue) => Brace::CaseArms,
                Some(Paren::BlockHead | Paren::ForHead) => Brace::Block,
                Some(Paren::ImageOptions) => run_options(),
                _ => Brace::Literal,
            },
            _ => Brace::Literal,
        }
    }

    /// The line without a marker of visibility before it.
    fn declaration(&self) -> &[Token] {
        match &self.line[..] {
            [Token::Kw(Keyword::Export | Keyword::Internal), rest @ ..] => rest,
            line => line,
        }
    }

    /// Whether a key of a literal may come next.
    fn starts_key(&self) -> bool {
        matches!(
            self.recent.last(),
            Some(Token::LBrace | Token::LParen | Token::Comma | Token::Newline)
        )
    }

    fn context(&self) -> Context {
        if self.in_type == InType::Next {
            return Context::Type;
        }
        let opens_within = |t: &Token| *t == Token::Amp || t.is_word("within");
        match &self.recent[..] {
            [.., t] if opens_within(t) => return Context::Within,
            [.., t, Token::LowerId(_), Token::Dot] if opens_within(t) => return Context::Within,
            _ => {}
        }
        let new_line = self.recent.last() == Some(&Token::Newline);
        match self.stack.last() {
            Some(Frame::Brace(Brace::Fixed(fields, seen))) if self.starts_key() => {
                Context::Fields(*fields, seen.clone())
            }
            Some(Frame::Paren(Paren::ImageOptions)) if self.starts_key() => {
                Context::Fields(Fields::ImageOptions, vec![])
            }
            // An arm whose body is on the next line is not a new arm.
            Some(Frame::Brace(Brace::CaseArms))
                if new_line && self.recent.iter().rev().nth(1) == Some(&Token::Arrow) =>
            {
                Context::Expr
            }
            Some(Frame::Brace(Brace::CaseArms))
                if new_line || self.recent.last() == Some(&Token::LBrace) =>
            {
                Context::CaseHead
            }
            _ => Context::Expr,
        }
    }
}
