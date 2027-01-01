//! Tokens (spec chapter 3, with the lexical parts of command
//! expressions, 6.6, and environment heads, 6.7).

use crate::number::Number;
use crate::span::{Span, Spanned};
use std::sync::Arc;

/// A name or a piece of text, shared by everything that mentions it.
pub type Name = Arc<str>;

macro_rules! spelled {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($variant),* }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// As it is written in the source.
            pub fn text(self) -> &'static str {
                match self { $($name::$variant => $text),* }
            }
        }
    };
}

spelled! {
    /// Reserved words (spec 3.3). `true`, `false` and `null` are
    /// literal tokens instead.
    Keyword {
        Import = "import",
        Export = "export",
        Internal = "internal",
        From = "from",
        As = "as",
        Type = "type",
        Command = "command",
        Do = "do",
        Async = "async",
        Await = "await",
        If = "if",
        Else = "else",
        Case = "case",
        For = "for",
        Return = "return",
        Try = "try",
        Catch = "catch",
        Finally = "finally",
    }
}

impl Keyword {
    pub fn from_text(word: &str) -> Option<Keyword> {
        Keyword::ALL.iter().copied().find(|k| k.text() == word)
    }
}

spelled! {
    /// Operators (spec 6.2). `Not` is the only unary one.
    Op {
        Not = "!",
        Mul = "*",
        Div = "/",
        Add = "+",
        Sub = "-",
        Eq = "==",
        Ne = "!=",
        Lt = "<",
        Le = "<=",
        Gt = ">",
        Ge = ">=",
        And = "&&",
        Or = "||",
        PipeR = "|>",
        PipeL = "<|",
        CompR = ">>",
        CompL = "<<",
    }
}

/// A piece of an interpreted string or of a command string.
#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    /// Literal text, with the span it was lexed from. A position inside
    /// it is found by walking its text from the start of the span, which
    /// is exact except across an escape. No candidate for a command word
    /// contains an escape (spec 10.9).
    Chunk(Span, Name),
    /// `#{...}`, with its own tokens.
    Interp(Vec<Spanned<Token>>),
    /// `#!{...}` in a command string (spec 6.6), substituted without
    /// escaping, for the shell to parse.
    RawInterp(Vec<Spanned<Token>>),
}

/// The part of a command's result an expression selects (spec 6.6):
/// `$` and `$1` the output, `$2` the error output, `$*` all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CmdStream {
    Out,
    Err,
    All,
}

/// A command expression as lexed.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandToken {
    pub stream: CmdStream,
    /// The tokens of `[env]`.
    pub env: Option<Vec<Spanned<Token>>>,
    pub parts: Vec<StrPart>,
    /// Closed by braces, `${ ... }`, so that the line goes on after it.
    pub braced: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Number(Number),
    RawString(Name),
    Str(Vec<StrPart>),
    Bool(bool),
    Null,
    LowerId(Name),
    UpperId(Name),
    /// What follows `#`: `local`, `alpine:3.12`.
    EnvHead(Name),
    Command(Box<CommandToken>),
    Kw(Keyword),
    Op(Op),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Colon,
    Semi,
    Dot,
    Arrow,
    Assign,
    Backslash,
    DashDash,
    /// `!!`, the marker of a secret binding (spec 6.10): one lexeme,
    /// never read as two `!`.
    BangBang,
    Ellipsis,
    /// `|` between the members of a union (spec 4.2).
    Pipe,
    /// `&` between access constraints (spec 5).
    Amp,
    /// `?` after an optional field (spec 4.2), or of `c ? a : b`.
    Question,
    Newline,
}

impl Token {
    /// Whether a newline after this token continues the statement
    /// (spec 6.5).
    pub fn continues_after(&self) -> bool {
        matches!(
            self,
            Token::Assign
                | Token::Amp
                | Token::Comma
                | Token::Colon
                | Token::Question
                | Token::Arrow
                | Token::Op(_)
        )
    }

    /// Whether a line that begins with this token continues the
    /// statement before it (spec 6.5).
    pub fn continues_before(&self) -> bool {
        match self {
            Token::Op(op) => *op != Op::Not,
            Token::Question | Token::Colon => true,
            Token::Kw(Keyword::Else | Keyword::Catch | Keyword::Finally) => true,
            _ => false,
        }
    }

    /// The token as an error message shows it.
    ///
    /// ```
    /// use lask_syntax::{token::{Keyword, Token}, number::Number};
    /// assert_eq!(Token::Number("42".parse::<Number>().unwrap()).render(), "42");
    /// assert_eq!(Token::Kw(Keyword::Import).render(), "import");
    /// ```
    pub fn render(&self) -> String {
        match self {
            Token::Number(n) => n.to_string(),
            Token::RawString(s) => format!("'{s}'"),
            Token::Bool(b) => b.to_string(),
            Token::LowerId(n) | Token::UpperId(n) => n.to_string(),
            Token::EnvHead(n) => format!("#{n}"),
            _ => self.kind().to_string(),
        }
    }

    /// What kind of token this is, which for one that is always written
    /// alike is how it is written.
    pub fn kind(&self) -> &'static str {
        match self {
            Token::Number(_) => "number",
            Token::RawString(_) | Token::Str(_) => "string",
            Token::Bool(true) => "true",
            Token::Bool(false) => "false",
            Token::Null => "null",
            Token::LowerId(_) => "identifier",
            Token::UpperId(_) => "type name",
            Token::EnvHead(_) => "environment expression",
            Token::Command(_) => "command",
            Token::Kw(k) => k.text(),
            Token::Op(o) => o.text(),
            Token::LParen => "(",
            Token::RParen => ")",
            Token::LBracket => "[",
            Token::RBracket => "]",
            Token::LBrace => "{",
            Token::RBrace => "}",
            Token::Comma => ",",
            Token::Colon => ":",
            Token::Semi => ";",
            Token::Dot => ".",
            Token::Arrow => "->",
            Token::Assign => "=",
            Token::Backslash => "\\",
            Token::DashDash => "--",
            Token::BangBang => "!!",
            Token::Ellipsis => "...",
            Token::Pipe => "|",
            Token::Amp => "&",
            Token::Question => "?",
            Token::Newline => "newline",
        }
    }

    /// Whether this is the word `word`, which is a keyword only where
    /// the grammar reads it as one (spec 3.3).
    pub fn is_word(&self, word: &str) -> bool {
        matches!(self, Token::LowerId(n) if &**n == word)
    }

    /// The token with every span in it erased.
    pub fn without_spans(&self) -> Token {
        match self {
            Token::Str(parts) => Token::Str(parts.iter().map(StrPart::without_spans).collect()),
            Token::Command(c) => Token::Command(Box::new(CommandToken {
                stream: c.stream,
                env: c.env.as_deref().map(spanless),
                parts: c.parts.iter().map(StrPart::without_spans).collect(),
                braced: c.braced,
            })),
            _ => self.clone(),
        }
    }
}

impl StrPart {
    fn without_spans(&self) -> StrPart {
        match self {
            StrPart::Chunk(_, t) => StrPart::Chunk(Span::NONE, t.clone()),
            StrPart::Interp(ts) => StrPart::Interp(spanless(ts)),
            StrPart::RawInterp(ts) => StrPart::RawInterp(spanless(ts)),
        }
    }
}

fn spanless(ts: &[Spanned<Token>]) -> Vec<Spanned<Token>> {
    ts.iter()
        .map(|t| Spanned::new(Span::NONE, t.value.without_spans()))
        .collect()
}

/// The tokens alone, every span in them erased.
pub fn without_spans(ts: &[Spanned<Token>]) -> Vec<Token> {
    ts.iter().map(|t| t.value.without_spans()).collect()
}
