//! The parser (spec chapters 4 to 6): recursive descent over the tokens
//! [`crate::layout`] leaves, in which every newline is an end.
//!
//! An error is reported where the parser got furthest. Where it has to
//! try a reading and go back, in [`Parser::attempt`], the error of the
//! reading it gave up is kept only while nothing better is known: when
//! the next reading succeeds, it is forgotten.

use crate::ast::*;
use crate::code::{ErrorCode, Stage};
use crate::diagnostic::Diagnostic;
use crate::layout::layout;
use crate::lexer::{lex_layout, lex_with_comments};
use crate::span::{Pos, Span, Spanned};
use crate::token::{CommandToken, Keyword, Name, Op, StrPart, Token};
use crate::types::Refinement;

/// Parses a module. Each top-level declaration with a syntax error is
/// reported (spec 14.3); a lexical error is the only one reported.
pub fn parse_module(file: &str, src: &str) -> Result<Module, Vec<Diagnostic>> {
    parse_module_with_comments(file, src).map(|(module, _)| module)
}

/// [`parse_module`], with the spans of the comments, which the lexer
/// finds on the way.
pub fn parse_module_with_comments(
    file: &str,
    src: &str,
) -> Result<(Module, Vec<Span>), Vec<Diagnostic>> {
    let (tokens, comments) = lex_with_comments(file, src).map_err(|d| vec![d])?;
    let tokens = layout(tokens);
    let mut parser = Parser::new(&tokens);
    match parser.module() {
        Ok(module) => Ok((module, comments)),
        Err(errors) => {
            let mut ds: Vec<Diagnostic> = errors.iter().map(|e| parser.diagnostic(e)).collect();
            attach_hints(&command_hints(&tokens), &mut ds);
            Err(ds)
        }
    }
}

/// Parses an expression, which is all of the source.
pub fn parse_expr(file: &str, src: &str) -> Result<Expr, Diagnostic> {
    let tokens = lex_layout(file, src)?;
    let mut parser = Parser::new(&tokens);
    parser.whole_expr().map_err(|e| {
        let mut ds = vec![parser.diagnostic(&e)];
        attach_hints(&command_hints(&tokens), &mut ds);
        ds.remove(0)
    })
}

// Errors --------------------------------------------------------------------

/// An error: at which token, and either what was said of it or what
/// could have been there.
#[derive(Clone, Debug)]
struct ParseError {
    at: usize,
    message: Option<String>,
    expected: Vec<&'static str>,
}

impl ParseError {
    /// Of two errors, the one further on; of two at one place, both.
    fn or(self, other: ParseError) -> ParseError {
        if self.at != other.at {
            return if self.at > other.at { self } else { other };
        }
        let message = match (self.message, other.message) {
            (Some(a), Some(b)) if a != b => Some(format!("{a}\n{b}")),
            (a, b) => a.or(b),
        };
        let mut expected = self.expected;
        expected.extend(other.expected);
        ParseError {
            at: self.at,
            message,
            expected,
        }
    }
}

type Parsed<T> = Result<T, ParseError>;

/// Gives each hint to the first error at or after the line it names,
/// where the bracket the command took is missed, or else to the last.
fn attach_hints(hints: &[(u32, String)], ds: &mut [Diagnostic]) {
    for (line, hint) in hints {
        let after = |d: &Diagnostic| d.span.start().is_some_and(|p| p.line >= *line);
        let i = ds.iter().position(after).unwrap_or(ds.len() - 1);
        ds[i].notes.push(hint.clone());
    }
}

/// A command string runs to the end of its line (spec 6.6), closing
/// brackets included, so that a command inside the brackets of a call
/// takes the `)` of the call with it. The parse then fails at a place
/// that says nothing about why, so each command with a closing bracket
/// it never opened is named.
fn command_hints(tokens: &[Spanned<Token>]) -> Vec<(u32, String)> {
    let mut hints = Vec::new();
    for t in tokens {
        let (Token::Command(c), Some(start)) = (&t.value, t.span.start()) else {
            continue;
        };
        if c.braced {
            continue;
        }
        let chunk = |p: &StrPart| match p {
            StrPart::Chunk(_, t) => Some(t.to_string()),
            _ => None,
        };
        let text: String = c.parts.iter().filter_map(chunk).collect();
        if let Some(closer) = unopened_closer(&text) {
            let line = start.line;
            hints.push((line, format!("the command on line {line} runs to the end of its line, so its closing '{closer}' was read as part of the command; to end it before the bracket, close it with braces: ${{ ... }}")));
        }
    }
    hints
}

/// The first closing bracket no opening one before it matches, outside
/// quotes.
///
/// ```
/// use lask_syntax::parser::unopened_closer;
/// assert_eq!(unopened_closer("ls)"), Some(')'));
/// assert_eq!(unopened_closer("echo '(' \")\" $(date)"), None);
/// ```
pub fn unopened_closer(text: &str) -> Option<char> {
    let mut open = Vec::new();
    let mut quote = None;
    for c in text.chars() {
        match c {
            _ if quote == Some(c) => quote = None,
            _ if quote.is_some() => {}
            '\'' | '"' => quote = Some(c),
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' => open.push('}'),
            ')' | ']' | '}' if open.pop() != Some(c) => return Some(c),
            _ => {}
        }
    }
    None
}

// The parser ----------------------------------------------------------------

struct Parser<'a> {
    tokens: &'a [Spanned<Token>],
    at: usize,
    /// What is left of a `>>` or a `>=` whose first `>` closed a type
    /// argument list: the token the next match reads.
    split: Option<Spanned<Token>>,
    /// What could have been at a token, for the error message.
    expected: (usize, Vec<&'static str>),
}

const NEWLINE: &str = "newline";

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Spanned<Token>]) -> Parser<'a> {
        Parser {
            tokens,
            at: 0,
            split: None,
            expected: (0, Vec::new()),
        }
    }

    fn diagnostic(&self, e: &ParseError) -> Diagnostic {
        let span = match self.tokens.get(e.at) {
            Some(t) => at_point(&t.span, t.span.start()),
            None => match self.tokens.last() {
                Some(t) => at_point(&t.span, t.span.end()),
                None => Span::NONE,
            },
        };
        Diagnostic::new(
            ErrorCode::SyntaxUnexpectedToken,
            Stage::Syntax,
            span,
            self.message(e),
        )
    }

    fn message(&self, e: &ParseError) -> String {
        if let Some(m) = &e.message {
            return m.clone();
        }
        let found = match self.tokens.get(e.at) {
            Some(t) => t.value.render(),
            None => "end of input".to_string(),
        };
        let mut expected = e.expected.clone();
        expected.sort_unstable();
        expected.dedup();
        let wanted = match expected.as_slice() {
            [] => return format!("unexpected {found}"),
            [one] => one.to_string(),
            [a, b] => format!("{a} or {b}"),
            [most @ .., last] => format!("{}, or {last}", most.join(", ")),
        };
        format!("unexpected {found}\nexpecting {wanted}")
    }

    // Tokens

    fn peek(&self) -> Option<&Token> {
        match &self.split {
            Some(t) => Some(&t.value),
            None => self.tokens.get(self.at).map(|t| &t.value),
        }
    }

    /// The token after the next one.
    fn peek_second(&self) -> Option<&Token> {
        let next = if self.split.is_some() { 0 } else { 1 };
        self.tokens.get(self.at + next).map(|t| &t.value)
    }

    fn advance(&mut self) -> Option<Spanned<Token>> {
        if let Some(t) = self.split.take() {
            return Some(t);
        }
        let t = self.tokens.get(self.at)?.clone();
        self.at += 1;
        Some(t)
    }

    /// Notes that `label` could have been here.
    fn expect(&mut self, label: &'static str) {
        if self.expected.0 != self.at {
            self.expected = (self.at, Vec::new());
        }
        self.expected.1.push(label);
    }

    /// An error at the next token, which is nothing that could be here.
    fn unexpected<T>(&mut self, label: &'static str) -> Parsed<T> {
        self.expect(label);
        Err(ParseError {
            at: self.at,
            message: None,
            expected: self.expected.1.clone(),
        })
    }

    fn fail<T>(&self, message: impl Into<String>) -> Parsed<T> {
        self.fail_at(self.at, message)
    }

    fn fail_at<T>(&self, at: usize, message: impl Into<String>) -> Parsed<T> {
        Err(ParseError {
            at,
            message: Some(message.into()),
            expected: Vec::new(),
        })
    }

    /// Takes the next token if `read` can read it.
    fn take<T>(
        &mut self,
        label: &'static str,
        read: impl FnOnce(&Token) -> Option<T>,
    ) -> Parsed<Spanned<T>> {
        match self.peek().and_then(read) {
            Some(value) => {
                let t = self.advance().expect("a token that was read");
                Ok(Spanned::new(t.span, value))
            }
            None => self.unexpected(label),
        }
    }

    fn sym(&mut self, token: Token) -> Parsed<Span> {
        let found = self.take(token.kind(), |t| (*t == token).then_some(()))?;
        Ok(found.span)
    }

    fn kw(&mut self, k: Keyword) -> Parsed<Span> {
        self.sym(Token::Kw(k))
    }

    fn op(&mut self, o: Op) -> Parsed<Span> {
        self.sym(Token::Op(o))
    }

    /// Whether the next token is this one, noting that it could be.
    fn next_is(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        if !found {
            self.expect(token.kind());
        }
        found
    }

    fn eat(&mut self, token: Token) -> Option<Span> {
        self.next_is(&token)
            .then(|| self.advance().expect("the next token").span)
    }

    /// A word that is a keyword only where it is read here (spec 3.3).
    fn word(&mut self, word: &'static str) -> Parsed<Span> {
        Ok(self.take(word, |t| t.is_word(word).then_some(()))?.span)
    }

    fn lower_id(&mut self) -> Parsed<Spanned<Name>> {
        self.take("identifier", |t| match t {
            Token::LowerId(n) => Some(n.clone()),
            _ => None,
        })
    }

    fn upper_id(&mut self) -> Parsed<Spanned<Name>> {
        self.take("type name", |t| match t {
            Token::UpperId(n) => Some(n.clone()),
            _ => None,
        })
    }

    /// A string without interpolation.
    fn string_literal(&mut self, label: &'static str) -> Parsed<Spanned<Name>> {
        self.take(label, |t| match t {
            Token::RawString(s) => Some(s.clone()),
            Token::Str(parts) => {
                let mut text = String::new();
                for p in parts {
                    match p {
                        StrPart::Chunk(_, t) => text.push_str(t),
                        _ => return None,
                    }
                }
                Some(text.into())
            }
            _ => None,
        })
    }

    /// Closes a type argument list with `>`, or with the first half of a
    /// `>>` or a `>=`, whose other half is then the next token.
    fn close_angle(&mut self) -> Parsed<Span> {
        let t = self.take("'>'", |t| match t {
            Token::Op(Op::Gt) => Some(None),
            Token::Op(Op::CompR) => Some(Some(Token::Op(Op::Gt))),
            Token::Op(Op::Ge) => Some(Some(Token::Assign)),
            _ => None,
        })?;
        self.split = t.value.map(|half| Spanned::new(t.span.clone(), half));
        Ok(t.span)
    }

    fn end(&mut self) -> Parsed<()> {
        if self.split.is_some() {
            return self.fail("unexpected trailing token");
        }
        if self.at < self.tokens.len() {
            return self.unexpected("end of input");
        }
        Ok(())
    }

    fn terminator(&mut self) -> bool {
        self.eat(Token::Newline).is_some() || self.eat(Token::Semi).is_some()
    }

    fn terminators(&mut self) -> bool {
        let any = self.terminator();
        while any && self.terminator() {}
        any
    }

    // Combinators

    /// A reading that, when it fails before it takes a token, is not
    /// there.
    fn optional<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<Option<T>> {
        let start = self.at;
        match read(self) {
            Ok(x) => Ok(Some(x)),
            Err(_) if self.at == start => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Goes back to where it began when the reading fails.
    fn attempt<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        let (start, expected) = (self.at, self.expected.clone());
        read(self).inspect_err(|_| {
            self.at = start;
            self.expected = expected;
        })
    }

    /// Reads what follows without taking it.
    fn look_ahead<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        let (start, split, expected) = (self.at, self.split.clone(), self.expected.clone());
        let found = read(self);
        self.at = start;
        self.split = split;
        self.expected = expected;
        found
    }

    /// Items with a separator between them, and maybe one after the last.
    fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Parsed<T>,
        mut separator: impl FnMut(&mut Self) -> bool,
    ) -> Parsed<Vec<T>> {
        let mut items = Vec::new();
        while let Some(x) = self.optional(&mut item)? {
            items.push(x);
            if !separator(self) {
                break;
            }
        }
        Ok(items)
    }

    fn commas<T>(&mut self, item: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        self.list(item, |p| p.eat(Token::Comma).is_some())
    }

    /// [`Parser::commas`] of at least one.
    fn commas1<T>(&mut self, mut item: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        let mut items = vec![item(self)?];
        if self.eat(Token::Comma).is_some() {
            items.extend(self.commas(item)?);
        }
        Ok(items)
    }

    // Declarations

    fn module(&mut self) -> Result<Module, Vec<ParseError>> {
        let mut module = Module::default();
        let mut errors: Vec<ParseError> = Vec::new();
        loop {
            self.terminators();
            if self.split.is_none() && self.at == self.tokens.len() {
                break;
            }
            match self.top_level_item() {
                Ok((decl, internal)) => {
                    if internal {
                        declare_internal(&mut module, &decl.kind);
                    }
                    module.decls.push(decl);
                }
                Err(e) => {
                    errors.push(e);
                    if self.at == self.tokens.len() {
                        break;
                    }
                    self.skip_declaration();
                }
            }
        }
        if errors.is_empty() {
            Ok(module)
        } else {
            errors.sort_by_key(|e| e.at);
            Err(errors)
        }
    }

    fn top_level_item(&mut self) -> Parsed<(Decl, bool)> {
        let item = self.top_level()?;
        let ended = matches!(self.peek(), Some(Token::Newline | Token::Semi));
        if !ended {
            self.expect(NEWLINE);
            self.expect(";");
            self.end()?;
        }
        Ok(item)
    }

    /// Skips what is left of a declaration with a syntax error, up to
    /// the next token in column 1, where the next one starts. A closing
    /// bracket there still belongs to the one being skipped. Inside a
    /// bracket that was never closed there are no newlines left to go by
    /// (spec 6.5), so the column is all there is.
    fn skip_declaration(&mut self) {
        self.split = None;
        self.at += 1;
        let starts = |t: &Spanned<Token>| {
            t.span.start().is_some_and(|p| p.column == 1)
                && !matches!(
                    t.value,
                    Token::RBrace | Token::RParen | Token::RBracket | Token::Newline
                )
        };
        while self.tokens.get(self.at).is_some_and(|t| !starts(t)) {
            self.at += 1;
        }
    }

    /// A declaration, and whether it is marked `internal`.
    fn top_level(&mut self) -> Parsed<(Decl, bool)> {
        if self.next_is(&Token::Kw(Keyword::Command)) {
            return Ok((self.command_decl()?, false));
        }
        let not_within = match self.look_ahead(Self::module_within_start) {
            Ok(()) => return Ok((self.module_within()?, false)),
            Err(e) => e,
        };
        if let Some(start) = self.eat(Token::Kw(Keyword::Export)) {
            return Ok((self.exported(start)?, false));
        }
        if self.eat(Token::Kw(Keyword::Internal)).is_some() {
            if self.next_is(&Token::Kw(Keyword::Command)) {
                return Ok((self.command_decl()?, true));
            }
            return Ok((self.marked_decl()?, true));
        }
        let decl = self.decl().map_err(|e| e.or(not_within))?;
        Ok((decl, false))
    }

    /// A declaration after `export` or `internal`. An instance has no
    /// name for a marker to make public or internal (spec 4.6).
    fn marked_decl(&mut self) -> Parsed<Decl> {
        if self.look_ahead(Self::instance_start).is_ok() {
            return Err(ParseError {
                at: self.at,
                message: None,
                expected: Vec::new(),
            });
        }
        self.decl()
    }

    fn exported(&mut self, start: Span) -> Parsed<Decl> {
        let decl = |end: Span, kind| {
            Ok(Decl {
                span: start.to(&end),
                kind,
            })
        };
        if self.eat(Token::LBrace).is_some() {
            let specs = self.import_specs()?;
            let path = self.path_after_from("export path")?;
            return decl(path.span, DeclKind::ExportFrom(specs, path.value));
        }
        if self.eat(Token::Op(Op::Mul)).is_some() {
            self.kw(Keyword::As)?;
            let alias = self.lower_id()?.value;
            let path = self.path_after_from("export path")?;
            return decl(path.span, DeclKind::ExportNamespace(alias, path.value));
        }
        if self.eat(Token::Kw(Keyword::Command)).is_some() {
            let words = self.command_words()?;
            if self.next_is(&Token::Kw(Keyword::From)) {
                let path = self.path_after_from("export path")?;
                return decl(path.span, DeclKind::ExportCommandsFrom(words, path.value));
            }
            return self.command_on(start, words);
        }
        self.marked_decl()
    }

    fn decl(&mut self) -> Parsed<Decl> {
        match self.peek().cloned() {
            Some(Token::Kw(Keyword::Import)) => self.import(),
            Some(Token::Kw(Keyword::Type)) => self.type_alias(),
            Some(t) if t.is_word("access") && self.followed_by_upper() => self.access_decl(),
            Some(t) if t.is_word("class") && self.followed_by_lower() => self.class_decl(),
            Some(t) if t.is_word("instance") => match self.look_ahead(Self::instance_start) {
                Ok(()) => self.instance_decl(),
                Err(e) => self.value_or_function().map_err(|e2| e2.or(e)),
            },
            _ => {
                self.next_is(&Token::Kw(Keyword::Import));
                self.next_is(&Token::Kw(Keyword::Type));
                for word in ["access", "class", "instance"] {
                    self.expect(word);
                }
                self.value_or_function()
            }
        }
    }

    fn followed_by_lower(&self) -> bool {
        matches!(self.peek_second(), Some(Token::LowerId(_)))
    }

    fn followed_by_upper(&self) -> bool {
        matches!(self.peek_second(), Some(Token::UpperId(_)))
    }

    /// `class name<T: bound> { methods }` (spec 4.6). `class` is a
    /// keyword only before a lower-case word, which follows no
    /// declaration of that name.
    fn class_decl(&mut self) -> Parsed<Decl> {
        let start = self.word("class")?;
        let name = self.lower_id()?.value;
        self.op(Op::Lt)?;
        let param = self.type_param()?;
        self.close_angle()?;
        self.sym(Token::LBrace)?;
        self.terminators();
        let methods = self.list(Self::class_method, Self::terminators)?;
        let end = self.sym(Token::RBrace)?;
        Ok(Decl {
            span: start.to(&end),
            kind: DeclKind::Class(ClassDecl {
                name,
                param,
                methods,
            }),
        })
    }

    /// A signature, `m(a: T): R`, or a method written as a value,
    /// `m: Function<T, R>`, each with an optional default.
    fn class_method(&mut self) -> Parsed<ClassMethod> {
        let name = self.lower_id()?;
        let params = if self.next_is(&Token::LParen) {
            Some(self.param_list()?)
        } else {
            None
        };
        self.sym(Token::Colon)?;
        let ty = self.ty()?;
        let default = self.default_value()?;
        let end = default.as_ref().map_or(&ty.span, |e| &e.span);
        let span = name.span.to(end);
        Ok(match params {
            Some(params) => ClassMethod {
                span,
                name,
                params,
                result: ty,
                default,
                value_form: None,
            },
            None => ClassMethod::from_value(span, name, ty, default),
        })
    }

    /// `= e`, if it is there.
    fn default_value(&mut self) -> Parsed<Option<Expr>> {
        self.optional(|p| {
            p.sym(Token::Assign)?;
            p.expr()
        })
    }

    /// `instance<T: bound> ns.name<Type> { methods }` (spec 4.6).
    fn instance_decl(&mut self) -> Parsed<Decl> {
        let start = self.word("instance")?;
        let type_params = self.type_params()?;
        let qualifier = self.qualifier()?;
        let class = self.lower_id()?;
        self.op(Op::Lt)?;
        let ty = self.ty()?;
        self.close_angle()?;
        self.sym(Token::LBrace)?;
        self.terminators();
        let methods = self.list(Self::value_or_function, Self::terminators)?;
        let end = self.sym(Token::RBrace)?;
        Ok(Decl {
            span: start.to(&end),
            kind: DeclKind::Instance(InstanceDecl {
                type_params,
                qualifier,
                class,
                ty,
                methods,
            }),
        })
    }

    /// What begins an instance: the word, type parameters, and the name
    /// of the class. A declaration named `instance` is followed by `(`,
    /// `=`, `:` or `!!` instead.
    fn instance_start(&mut self) -> Parsed<()> {
        self.word("instance")?;
        self.type_params()?;
        self.lower_id()?;
        Ok(())
    }

    /// `ns.`, if it is there.
    fn qualifier(&mut self) -> Parsed<Option<Spanned<Name>>> {
        if !matches!(self.peek(), Some(Token::LowerId(_)))
            || self.peek_second() != Some(&Token::Dot)
        {
            self.expect("identifier");
            return Ok(None);
        }
        let name = self.lower_id()?;
        self.sym(Token::Dot)?;
        Ok(Some(name))
    }

    fn type_param(&mut self) -> Parsed<TypeParam> {
        let name = self.upper_id()?;
        let bound = self.optional(|p| {
            p.sym(Token::Colon)?;
            p.bound()
        })?;
        Ok(TypeParam { name, bound })
    }

    /// The type parameters a declaration binds (spec 4.2).
    fn type_params(&mut self) -> Parsed<Vec<TypeParam>> {
        if self.eat(Token::Op(Op::Lt)).is_none() {
            return Ok(Vec::new());
        }
        let params = self.commas1(Self::type_param)?;
        self.close_angle()?;
        Ok(params)
    }

    /// A bound (spec 4.2): a lower-case word names a predicate or a
    /// class, and anything else is a type, as no type is written in lower
    /// case. `a + b` is several.
    fn bound(&mut self) -> Parsed<SBound> {
        let first = self.single_bound()?;
        let mut all = vec![first];
        while self.eat(Token::Op(Op::Add)).is_some() {
            all.push(self.single_bound()?);
        }
        Ok(if all.len() == 1 {
            all.remove(0)
        } else {
            SBound::All(all)
        })
    }

    fn single_bound(&mut self) -> Parsed<SBound> {
        let qualified = |p: &mut Self| {
            let q = p.lower_id()?;
            p.sym(Token::Dot)?;
            Ok(SBound::Qualified(q, p.lower_id()?))
        };
        let given_up = match self.attempt(qualified) {
            Ok(b) => return Ok(b),
            Err(e) => e,
        };
        if matches!(self.peek(), Some(Token::LowerId(_))) && self.peek_second() != Some(&Token::Dot)
        {
            return Ok(SBound::Named(self.lower_id()?));
        }
        self.ty().map(SBound::Type).map_err(|e| e.or(given_up))
    }

    fn command_decl(&mut self) -> Parsed<Decl> {
        let start = self.kw(Keyword::Command)?;
        let words = self.command_words()?;
        self.command_on(start, words)
    }

    /// `on e [schema e]` after the words of a command declaration. Both
    /// words are keywords only here (spec 5).
    fn command_on(&mut self, start: Span, words: Vec<Spanned<Name>>) -> Parsed<Decl> {
        self.word("on")?;
        let on = self.expr()?;
        let schema = self.optional(|p| {
            p.word("schema")?;
            p.expr()
        })?;
        let end = schema.as_ref().map_or(&on.span, |e| &e.span);
        Ok(Decl {
            span: start.to(end),
            kind: DeclKind::Command { words, on, schema },
        })
    }

    /// `{ "go", "gofmt" }`. A bare list, the form before braces were
    /// required, is told how it is written now.
    fn command_words(&mut self) -> Parsed<Vec<Spanned<Name>>> {
        if self.eat(Token::LBrace).is_some() {
            let words = self.commas1(|p| p.string_literal("command name"))?;
            self.sym(Token::RBrace)?;
            return Ok(words);
        }
        let at = self.at;
        let word = self.attempt(|p| p.string_literal("command name"))?.value;
        self.fail_at(
            at,
            format!("command words are written in braces: command {{ \"{word}\" }}"),
        )
    }

    fn import(&mut self) -> Parsed<Decl> {
        let start = self.kw(Keyword::Import)?;
        let (span, kind) = if self.eat(Token::Kw(Keyword::Command)).is_some() {
            let words = self.command_words()?;
            let path = self.path_after_from("import path")?;
            (path.span, DeclKind::ImportCommands(words, path.value))
        } else if self.eat(Token::Op(Op::Mul)).is_some() {
            self.kw(Keyword::As)?;
            let alias = self.lower_id()?.value;
            let path = self.path_after_from("import path")?;
            (path.span, DeclKind::ImportNamespace(alias, path.value))
        } else {
            self.sym(Token::LBrace)?;
            let specs = self.import_specs()?;
            let path = self.path_after_from("import path")?;
            (path.span, DeclKind::ImportNamed(specs, path.value))
        };
        Ok(Decl {
            span: start.to(&span),
            kind,
        })
    }

    fn path_after_from(&mut self, label: &'static str) -> Parsed<Spanned<Name>> {
        self.kw(Keyword::From)?;
        self.string_literal(label)
    }

    /// The names after the `{` of an import, and its `}`.
    fn import_specs(&mut self) -> Parsed<Vec<ImportSpec>> {
        let specs = self.commas1(Self::import_spec)?;
        self.sym(Token::RBrace)?;
        Ok(specs)
    }

    fn import_spec(&mut self) -> Parsed<ImportSpec> {
        let any_id = |p: &mut Self| {
            p.take("identifier", |t| match t {
                Token::LowerId(n) | Token::UpperId(n) => Some(n.clone()),
                _ => None,
            })
        };
        let name = any_id(self)?;
        if self.eat(Token::Kw(Keyword::As)).is_none() {
            return Ok(ImportSpec {
                span: name.span,
                name: name.value,
                alias: None,
            });
        }
        let alias = any_id(self)?;
        let upper = |n: &Name| n.starts_with(|c: char| c.is_ascii_uppercase());
        if upper(&name.value) != upper(&alias.value) {
            return self.fail("renamed import must keep the identifier kind");
        }
        Ok(ImportSpec {
            span: name.span.to(&alias.span),
            name: name.value,
            alias: Some(alias.value),
        })
    }

    fn type_alias(&mut self) -> Parsed<Decl> {
        let start = self.kw(Keyword::Type)?;
        let name = self.upper_id()?.value;
        let params = self.type_params()?;
        self.sym(Token::Assign)?;
        let ty = self.refined_type()?;
        Ok(Decl {
            span: start.to(&ty.span),
            kind: DeclKind::TypeAlias(name, params, ty),
        })
    }

    fn value_or_function(&mut self) -> Parsed<Decl> {
        let name = self.lower_id()?;
        let generic = self.next_is(&Token::Op(Op::Lt));
        if generic || self.next_is(&Token::LParen) {
            let type_params = self.type_params()?;
            let params = self.param_list()?;
            let result = self.annotation()?;
            let within = self.within()?;
            self.sym(Token::Assign)?;
            let body = self.expr()?;
            return Ok(Decl {
                span: name.span.to(&body.span),
                kind: DeclKind::Function(FunctionDecl {
                    name: name.value,
                    type_params,
                    params,
                    result,
                    within,
                    body,
                }),
            });
        }
        let secret = self.secret_mark();
        let ty = self.annotation()?;
        let within = self.within()?;
        self.sym(Token::Assign)?;
        let body = self.expr()?;
        Ok(Decl {
            span: name.span.to(&body.span),
            kind: DeclKind::Value(ValueDecl {
                name: name.value,
                secret,
                ty,
                within,
                body,
            }),
        })
    }

    /// The `!!` after the name of a secret binding (spec 6.10).
    fn secret_mark(&mut self) -> bool {
        self.eat(Token::BangBang).is_some()
    }

    /// `: Type`, if it is there.
    fn annotation(&mut self) -> Parsed<Option<SType>> {
        match self.eat(Token::Colon) {
            Some(_) => self.refined_type().map(Some),
            None => Ok(None),
        }
    }

    // Access constraints

    /// `within { ... }` or `within Name`, if it is there (spec 5).
    fn within(&mut self) -> Parsed<Option<Access>> {
        self.optional(|p| {
            p.word("within")?;
            Ok(p.access()?.1)
        })
    }

    /// What begins a module constraint: `within` followed by what no
    /// declaration of that name is followed by.
    fn module_within_start(&mut self) -> Parsed<()> {
        self.word("within")?;
        match self.peek() {
            Some(Token::LBrace | Token::UpperId(_)) => Ok(()),
            _ => {
                self.lower_id()?;
                self.sym(Token::Dot)?;
                Ok(())
            }
        }
    }

    fn module_within(&mut self) -> Parsed<Decl> {
        let start = self.word("within")?;
        let (end, access) = self.access()?;
        Ok(Decl {
            span: start.to(&end),
            kind: DeclKind::Within(access),
        })
    }

    fn access_decl(&mut self) -> Parsed<Decl> {
        let start = self.word("access")?;
        let name = self.upper_id()?.value;
        self.sym(Token::Assign)?;
        let (end, access) = self.access()?;
        Ok(Decl {
            span: start.to(&end),
            kind: DeclKind::Access(name, access),
        })
    }

    /// One term, or several joined by `&` (spec 5), with the span of all
    /// of it.
    fn access(&mut self) -> Parsed<(Span, Access)> {
        let (first, term) = self.access_term()?;
        let mut span = first;
        let mut terms = vec![term];
        while self.eat(Token::Amp).is_some() {
            let (end, term) = self.access_term()?;
            span = span.to(&end);
            terms.push(term);
        }
        let access = if terms.len() == 1 {
            terms.remove(0)
        } else {
            Access::All(terms)
        };
        Ok((span, access))
    }

    fn access_term(&mut self) -> Parsed<(Span, Access)> {
        if let Some(open) = self.eat(Token::LBrace) {
            let fields = self.commas(|p| {
                let name = p.lower_id()?;
                p.sym(Token::Colon)?;
                Ok((name, p.expr()?))
            })?;
            let span = open.to(&self.sym(Token::RBrace)?);
            return Ok((span.clone(), Access::Fields(span, fields)));
        }
        let qualifier = self.qualifier()?;
        let name = self.upper_id()?;
        let span = match &qualifier {
            Some(q) => q.span.to(&name.span),
            None => name.span,
        };
        let qualifier = qualifier.map(|q| q.value);
        Ok((span.clone(), Access::Named(span, qualifier, name.value)))
    }

    // Parameters

    /// The parameters with their parentheses, in the order the grammar
    /// has them (spec 6.1): positional, one variadic, keyword.
    fn param_list(&mut self) -> Parsed<Vec<Param>> {
        self.sym(Token::LParen)?;
        let params = self.commas(Self::param)?;
        let mut stage = 0;
        for p in &params {
            stage = match p.kind {
                ParamKind::Positional if stage == 0 => 0,
                ParamKind::Positional => {
                    return self.fail("positional parameters must come first");
                }
                ParamKind::Variadic if stage == 0 => 1,
                ParamKind::Variadic => {
                    return self.fail("at most one variadic parameter, before keyword parameters");
                }
                ParamKind::Keyword(_) => 2,
            };
        }
        self.sym(Token::RParen)?;
        Ok(params)
    }

    fn param(&mut self) -> Parsed<Param> {
        if let Some(start) = self.eat(Token::DashDash) {
            let name = self.lower_id()?;
            let secret = self.secret_mark();
            let ty = self.annotation()?;
            let default = self.default_value()?;
            let end = match (&default, &ty) {
                (Some(e), _) => &e.span,
                (None, Some(t)) => &t.span,
                (None, None) => &name.span,
            };
            return Ok(Param {
                span: start.to(end),
                kind: ParamKind::Keyword(default),
                name: name.value,
                secret,
                ty,
            });
        }
        if let Some(start) = self.eat(Token::Ellipsis) {
            let name = self.lower_id()?;
            if self.secret_mark() {
                return self.fail("a variadic parameter cannot be marked '!!'");
            }
            let ty = match self.eat(Token::Colon) {
                Some(_) => Some(self.ty()?),
                None => None,
            };
            if ty
                .as_ref()
                .is_some_and(|t| !matches!(t.kind, STypeKind::Array(_)))
            {
                return self.fail("variadic parameter type must have the form Array<T>");
            }
            return Ok(Param {
                span: start.to(ty.as_ref().map_or(&name.span, |t| &t.span)),
                kind: ParamKind::Variadic,
                name: name.value,
                secret: false,
                ty,
            });
        }
        let name = self.lower_id()?;
        let secret = self.secret_mark();
        let ty = self.annotation()?;
        Ok(Param {
            span: name.span.to(ty.as_ref().map_or(&name.span, |t| &t.span)),
            kind: ParamKind::Positional,
            name: name.value,
            secret,
            ty,
        })
    }

    // Types

    /// A type (spec 4.2). A union of one member is that member.
    fn ty(&mut self) -> Parsed<SType> {
        let first = self.single_type()?;
        let mut members = vec![first];
        while self.eat(Token::Pipe).is_some() {
            members.push(self.single_type()?);
        }
        if members.len() == 1 {
            return Ok(members.remove(0));
        }
        let span = members[0].span.to(&members[members.len() - 1].span);
        Ok(SType {
            span,
            kind: STypeKind::Union(members),
        })
    }

    /// The outermost type of an annotation or an alias, which may carry
    /// a refinement (spec 4.7). `where` is a keyword only here, where no
    /// identifier can follow a type.
    fn refined_type(&mut self) -> Parsed<SType> {
        let ty = self.ty()?;
        let refinement = self.optional(|p| {
            p.word("where")?;
            let r = match p.eat(Token::BangBang) {
                Some(_) => Refinement::Assumed,
                None => Refinement::Proved,
            };
            Ok((r, p.expr()?))
        })?;
        Ok(match refinement {
            Some((r, e)) => SType {
                span: ty.span.to(&e.span),
                kind: STypeKind::Refined(r, Box::new(ty), e),
            },
            None => ty,
        })
    }

    fn single_type(&mut self) -> Parsed<SType> {
        if let Some(Token::LowerId(_)) = self.peek() {
            let qualifier = self.lower_id()?;
            self.sym(Token::Dot)?;
            let name = self.upper_id()?;
            let (args, end) = self.type_args(&name.span)?;
            return Ok(SType {
                span: qualifier.span.to(&end),
                kind: STypeKind::Named(Some(qualifier.value), name.value, args),
            });
        }
        self.expect("identifier");
        let name = self.upper_id()?;
        let mut end = name.span.clone();
        let kind = match &*name.value {
            "Any" => STypeKind::Any,
            "Number" => STypeKind::Number,
            "String" => STypeKind::String,
            "Bool" => STypeKind::Bool,
            "Null" => STypeKind::Null,
            "Void" => STypeKind::Void,
            "Environment" => STypeKind::Environment,
            "Runnable" => STypeKind::Runnable,
            "Array" | "AsyncHandle" => {
                self.op(Op::Lt)?;
                let element = Box::new(self.ty()?);
                self.eat(Token::Comma);
                end = self.close_angle()?;
                if &*name.value == "Array" {
                    STypeKind::Array(element)
                } else {
                    STypeKind::AsyncHandle(element)
                }
            }
            "Map" => {
                self.op(Op::Lt)?;
                let key = self.ty()?;
                // One argument is the form maps had before keys were
                // typed.
                if self.eat(Token::Comma).is_none() {
                    return self.fail("Map takes a key type and a value type: write Map<String, T> for a map with string keys");
                }
                let value = self.ty()?;
                self.eat(Token::Comma);
                end = self.close_angle()?;
                STypeKind::Map(Box::new(key), Box::new(value))
            }
            "Record" => {
                self.op(Op::Lt)?;
                let fields = self.commas(Self::record_field)?;
                end = self.close_angle()?;
                STypeKind::Record(fields)
            }
            "Function" => {
                self.op(Op::Lt)?;
                let mut types = self.commas1(Self::ty)?;
                end = self.close_angle()?;
                let result = types.pop().expect("at least one type");
                STypeKind::Function(types, Box::new(result))
            }
            _ => {
                let (args, last) = self.type_args(&name.span)?;
                end = last;
                STypeKind::Named(None, name.value, args)
            }
        };
        Ok(SType {
            span: name.span.to(&end),
            kind,
        })
    }

    /// The arguments of a named type, and where it ends.
    fn type_args(&mut self, name: &Span) -> Parsed<(Vec<SType>, Span)> {
        if self.eat(Token::Op(Op::Lt)).is_none() {
            return Ok((Vec::new(), name.clone()));
        }
        let args = self.commas1(Self::ty)?;
        Ok((args, self.close_angle()?))
    }

    /// A field of a record type. The `?` is about the key, not the type
    /// (spec 4.2).
    fn record_field(&mut self) -> Parsed<SField> {
        let name = self.key("field name")?;
        let optional = self.eat(Token::Question).is_some();
        self.sym(Token::Colon)?;
        let ty = self.ty()?;
        Ok(SField { name, optional, ty })
    }

    fn key(&mut self, label: &'static str) -> Parsed<Spanned<Name>> {
        match self.peek() {
            Some(Token::LowerId(_)) => self.lower_id(),
            _ => {
                self.expect("identifier");
                self.string_literal(label)
            }
        }
    }

    // Expressions

    fn whole_expr(&mut self) -> Parsed<Expr> {
        let e = self.expr()?;
        self.end()?;
        Ok(e)
    }

    /// An expression. `c ? a : b` binds more loosely than every binary
    /// operator, and associates to the right (spec 6.2).
    fn expr(&mut self) -> Parsed<Expr> {
        let condition = self.pipes()?;
        if self.eat(Token::Question).is_none() {
            return Ok(condition);
        }
        let yes = self.expr()?;
        self.sym(Token::Colon)?;
        let no = self.expr()?;
        Ok(Expr::new(
            condition.span.to(&no.span),
            ExprKind::Cond(condition, yes, no),
        ))
    }

    /// The application operators, below composition (spec 6.2).
    fn pipes(&mut self) -> Parsed<Expr> {
        self.directed(Op::PipeR, Op::PipeL, |p| {
            p.directed(Op::CompR, Op::CompL, |p| p.binary(0))
        })
    }

    /// A forward operator, which associates to the left, and its
    /// backward twin, which associates to the right (spec 6.2): each
    /// reads in the direction its arrow points. The two cannot be mixed,
    /// as neither reading of `x |> f <| y` is the obvious one.
    fn directed(
        &mut self,
        forward: Op,
        backward: Op,
        operand: impl Fn(&mut Self) -> Parsed<Expr>,
    ) -> Parsed<Expr> {
        let mut operands = vec![operand(self)?];
        let mut direction = None;
        let mut mixed = None;
        loop {
            let at = self.at;
            let op = if self.eat(Token::Op(forward)).is_some() {
                forward
            } else if self.eat(Token::Op(backward)).is_some() {
                backward
            } else {
                break;
            };
            if *direction.get_or_insert(op) != op && mixed.is_none() {
                mixed = Some(at);
            }
            operands.push(operand(self)?);
        }
        if let Some(at) = mixed {
            let (f, b) = (forward.text(), backward.text());
            return self.fail_at(at, format!("'{f}' and '{b}' associate in opposite directions and cannot be mixed without parentheses: parenthesize the part meant to go first"));
        }
        if direction == Some(backward) {
            let last = operands.pop().expect("at least one operand");
            let all = operands.into_iter().rev();
            return Ok(all.fold(last, |b, a| binary(backward, a, b)));
        }
        let all = operands.into_iter();
        Ok(all
            .reduce(|a, b| binary(forward, a, b))
            .expect("at least one operand"))
    }

    /// The operators that associate to the left, loosest first.
    fn binary(&mut self, level: usize) -> Parsed<Expr> {
        const LEVELS: [&[Op]; 5] = [
            &[Op::Or],
            &[Op::And],
            &[Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge],
            &[Op::Add, Op::Sub],
            &[Op::Mul, Op::Div],
        ];
        let Some(ops) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        while let Some(op) = ops
            .iter()
            .copied()
            .find(|o| self.eat(Token::Op(*o)).is_some())
        {
            let right = self.binary(level + 1)?;
            left = binary(op, left, right);
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Expr> {
        type Prefix = fn(Expr) -> ExprKind;
        let prefixes: [(Token, Prefix); 4] = [
            (Token::Op(Op::Not), ExprKind::Not),
            (Token::Op(Op::Sub), ExprKind::Neg),
            (Token::Kw(Keyword::Async), ExprKind::Async),
            (Token::Kw(Keyword::Await), ExprKind::Await),
        ];
        for (token, make) in prefixes {
            if let Some(start) = self.eat(token) {
                let e = self.unary()?;
                return Ok(Expr::new(start.to(&e.span), make(e)));
            }
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Parsed<Expr> {
        let mut e = self.primary()?;
        loop {
            let (end, kind) = if self.eat(Token::Dot).is_some() {
                let name = self.lower_id()?;
                (name.span.clone(), ExprKind::Dot(e.clone(), name))
            } else if self.eat(Token::LBracket).is_some() {
                let index = self.expr()?;
                let end = self.sym(Token::RBracket)?;
                (end, ExprKind::Index(e.clone(), index))
            } else if self.eat(Token::LParen).is_some() {
                let args = self.commas(Self::arg)?;
                let end = self.sym(Token::RParen)?;
                (end, ExprKind::Call(e.clone(), args))
            } else {
                return Ok(e);
            };
            e = Expr::new(e.span.to(&end), kind);
        }
    }

    fn arg(&mut self) -> Parsed<Arg> {
        let keyword = |p: &mut Self| {
            let name = p.lower_id()?;
            p.sym(Token::Assign)?;
            let value = p.expr()?;
            Ok(Arg {
                span: name.span.to(&value.span),
                keyword: Some(name.value),
                value,
            })
        };
        let given_up = match self.attempt(keyword) {
            Ok(arg) => return Ok(arg),
            Err(e) => e,
        };
        let value = self.expr().map_err(|e| e.or(given_up))?;
        Ok(Arg {
            span: value.span.clone(),
            keyword: None,
            value,
        })
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let Some(token) = self.peek().cloned() else {
            return self.not_an_expr();
        };
        let literal = match &token {
            Token::Null => Some(ExprKind::Null),
            Token::Bool(b) => Some(ExprKind::Bool(*b)),
            Token::Number(n) => Some(ExprKind::Number(n.clone())),
            Token::LowerId(n) => Some(ExprKind::Var(n.clone())),
            _ => None,
        };
        if let Some(kind) = literal {
            let t = self.advance().expect("the token that was peeked");
            return Ok(Expr::new(t.span, kind));
        }
        match token {
            Token::RawString(text) => {
                let span = self.advance().expect("the token that was peeked").span;
                let parts = vec![TextPart::Chunk(span.clone(), text)];
                Ok(Expr::new(span, ExprKind::Text(parts)))
            }
            Token::Str(parts) => {
                let span = self.advance().expect("the token that was peeked").span;
                let parts = self.text_parts(&parts)?;
                Ok(Expr::new(span, ExprKind::Text(parts)))
            }
            Token::EnvHead(head) => self.environment(head),
            Token::Command(c) => self.command(&c),
            Token::LParen => {
                let start = self.sym(Token::LParen)?;
                let e = self.expr()?;
                let end = self.sym(Token::RParen)?;
                Ok(Expr {
                    span: start.to(&end),
                    kind: e.kind,
                })
            }
            Token::LBracket => {
                let start = self.sym(Token::LBracket)?;
                let items = self.commas(Self::expr)?;
                let end = self.sym(Token::RBracket)?;
                Ok(Expr::new(start.to(&end), ExprKind::Array(items)))
            }
            Token::LBrace => {
                let start = self.sym(Token::LBrace)?;
                let fields = self.commas(|p| {
                    let key = p.key("object key")?;
                    p.sym(Token::Colon)?;
                    Ok((key, p.expr()?))
                })?;
                let end = self.sym(Token::RBrace)?;
                Ok(Expr::new(start.to(&end), ExprKind::Object(fields)))
            }
            Token::Backslash => {
                let start = self.sym(Token::Backslash)?;
                let type_params = self.type_params()?;
                let params = self.param_list()?;
                let result = match self.eat(Token::Colon) {
                    Some(_) => Some(self.ty()?),
                    None => None,
                };
                self.sym(Token::Arrow)?;
                let body = self.expr()?;
                Ok(Expr::new(
                    start.to(&body.span),
                    ExprKind::Lambda(Lambda {
                        type_params,
                        params,
                        result,
                        body,
                    }),
                ))
            }
            Token::Kw(Keyword::Do) => {
                let start = self.kw(Keyword::Do)?;
                let block = self.block()?;
                Ok(Expr::new(start.to(&block.span), ExprKind::Do(block)))
            }
            Token::Kw(Keyword::If) => self.if_expr(),
            Token::Kw(Keyword::Case) => self.case_expr(),
            Token::Kw(Keyword::For) => {
                let start = self.kw(Keyword::For)?;
                self.sym(Token::LParen)?;
                let name = self.lower_id()?;
                self.sym(Token::Colon)?;
                let items = self.expr()?;
                self.sym(Token::RParen)?;
                let block = self.block()?;
                Ok(Expr::new(
                    start.to(&block.span),
                    ExprKind::For(name, items, block),
                ))
            }
            Token::Kw(Keyword::Try) => self.try_expr(),
            _ => self.not_an_expr(),
        }
    }

    fn not_an_expr<T>(&mut self) -> Parsed<T> {
        self.unexpected("expression")
    }

    fn text_parts(&mut self, parts: &[StrPart]) -> Parsed<Vec<TextPart>> {
        parts
            .iter()
            .map(|p| {
                Ok(match p {
                    StrPart::Chunk(span, text) => TextPart::Chunk(span.clone(), text.clone()),
                    StrPart::Interp(tokens) => TextPart::Interp(self.nested(tokens)?),
                    StrPart::RawInterp(tokens) => TextPart::Raw(self.nested(tokens)?),
                })
            })
            .collect()
    }

    /// The expression that the tokens nested in one token are. An error
    /// in it is reported after that token.
    fn nested(&mut self, tokens: &[Spanned<Token>]) -> Parsed<Expr> {
        let mut inner = Parser::new(tokens);
        match inner.whole_expr() {
            Ok(e) => Ok(e),
            Err(e) => self.fail(inner.message(&e)),
        }
    }

    /// `#head(args){ options }`: each list directly follows what is
    /// before it (spec 6.7).
    fn environment(&mut self, head: Name) -> Parsed<Expr> {
        let mut span = self.advance().expect("the head").span;
        let args = self.adjacent(&mut span, Token::LParen, Token::RParen, Self::arg)?;
        let options = self.adjacent(&mut span, Token::LBrace, Token::RBrace, |p| {
            let name = p.lower_id()?;
            p.sym(Token::Colon)?;
            let value = p.expr()?;
            Ok(Arg {
                span: name.span.to(&value.span),
                keyword: Some(name.value),
                value,
            })
        })?;
        let kind = ExprKind::Env {
            head,
            args,
            options,
        };
        Ok(Expr::new(span, kind))
    }

    /// A bracketed list that starts where `before` ends, which it then
    /// extends.
    fn adjacent<T>(
        &mut self,
        before: &mut Span,
        open: Token,
        close: Token,
        item: impl FnMut(&mut Self) -> Parsed<T>,
    ) -> Parsed<Option<Vec<T>>> {
        let next = match &self.split {
            Some(t) => Some(t),
            None => self.tokens.get(self.at),
        };
        let here = next.is_some_and(|t| t.value == open && t.span.start() == before.end());
        if !here {
            return Ok(None);
        }
        self.sym(open)?;
        let items = self.commas(item)?;
        *before = before.to(&self.sym(close)?);
        Ok(Some(items))
    }

    fn command(&mut self, c: &CommandToken) -> Parsed<Expr> {
        let span = self.advance().expect("the command").span;
        let env = match &c.env {
            Some(tokens) => Some(self.nested(tokens)?),
            None => None,
        };
        let parts = self.text_parts(&c.parts)?;
        Ok(Expr::new(span, ExprKind::Command(c.stream, env, parts)))
    }

    /// `if`, with or without an `else` (spec 6.4). In a `case`, an
    /// `else ->` is the arm, and not the end of an `if` before it.
    fn if_expr(&mut self) -> Parsed<Expr> {
        let start = self.kw(Keyword::If)?;
        self.sym(Token::LParen)?;
        let condition = self.expr()?;
        self.sym(Token::RParen)?;
        let yes = self.block()?;
        let arm = self.peek_second() == Some(&Token::Arrow);
        let no = if !arm && self.eat(Token::Kw(Keyword::Else)).is_some() {
            Some(self.block()?)
        } else {
            None
        };
        let end = &no.as_ref().unwrap_or(&yes).span;
        let span = start.to(end);
        Ok(Expr::new(span, ExprKind::If(condition, yes, no)))
    }

    /// `case` (spec 6.4). The newline before an `else` arm is optional,
    /// as the layout drops one before a line that begins with `else`.
    fn case_expr(&mut self) -> Parsed<Expr> {
        let start = self.kw(Keyword::Case)?;
        let scrutinee = match self.eat(Token::LParen) {
            Some(_) => {
                let e = self.expr()?;
                self.sym(Token::RParen)?;
                Some(e)
            }
            None => None,
        };
        self.sym(Token::LBrace)?;
        self.terminators();
        let arms = self.list(Self::case_arm, |p| {
            p.terminators();
            true
        })?;
        let end = self.sym(Token::RBrace)?;
        Ok(Expr::new(start.to(&end), ExprKind::Case(scrutinee, arms)))
    }

    /// An arm. Its first token tells the kind of its heads: a type name
    /// begins a type, and no expression (spec 6.4). A type head is never
    /// a union: an arm has several heads instead.
    fn case_arm(&mut self) -> Parsed<CaseArm> {
        let is_else = self.peek() == Some(&Token::Kw(Keyword::Else))
            && self.peek_second() == Some(&Token::Arrow);
        let (start, heads) = if is_else {
            (self.kw(Keyword::Else)?, None)
        } else if matches!(self.peek(), Some(Token::UpperId(_))) {
            let types = self.heads(Self::single_type)?;
            (types[0].span.clone(), Some(CaseHeads::Types(types)))
        } else {
            let values = self.heads(Self::expr)?;
            (values[0].span.clone(), Some(CaseHeads::Values(values)))
        };
        self.sym(Token::Arrow)?;
        let body = self.expr()?;
        Ok(CaseArm {
            span: start.to(&body.span),
            heads,
            body,
        })
    }

    fn heads<T>(&mut self, mut head: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        let mut heads = vec![head(self)?];
        while self.eat(Token::Comma).is_some() {
            heads.push(head(self)?);
        }
        Ok(heads)
    }

    fn try_expr(&mut self) -> Parsed<Expr> {
        let start = self.kw(Keyword::Try)?;
        let body = self.block()?;
        let catch = match self.eat(Token::Kw(Keyword::Catch)) {
            Some(_) => {
                self.sym(Token::LParen)?;
                let name = self.lower_id()?;
                self.sym(Token::RParen)?;
                Some((name, self.block()?))
            }
            None => None,
        };
        let finally = if catch.is_none() {
            self.kw(Keyword::Finally)?;
            Some(self.block()?)
        } else if self.eat(Token::Kw(Keyword::Finally)).is_some() {
            Some(self.block()?)
        } else {
            None
        };
        let last = finally.as_ref().or(catch.as_ref().map(|(_, b)| b));
        let span = start.to(&last.expect("a catch or a finally").span);
        let kind = ExprKind::Try {
            body,
            catch,
            finally,
        };
        Ok(Expr::new(span, kind))
    }

    // Blocks

    fn block(&mut self) -> Parsed<Block> {
        let start = self.sym(Token::LBrace)?;
        self.terminators();
        let stmts = self.list(Self::stmt, Self::terminators)?;
        let end = self.sym(Token::RBrace)?;
        Ok(Block {
            span: start.to(&end),
            stmts,
        })
    }

    fn stmt(&mut self) -> Parsed<Stmt> {
        let at = self.at;
        if self.eat(Token::Kw(Keyword::Return)).is_some() {
            // Reserved so that a program written as in another language
            // is told what to write instead (spec 6.5).
            return self.fail_at(at, "Lask has no return: the value of a block is its last statement; choose between values with if/else, case, or c ? a : b");
        }
        let bind = match self.attempt(Self::bind_stmt) {
            Ok(s) => return Ok(s),
            Err(e) => e,
        };
        let function = match self.attempt(Self::function_stmt) {
            Ok(s) => return Ok(s),
            Err(e) => e,
        };
        let e = self.expr().map_err(|e| e.or(function).or(bind))?;
        Ok(Stmt {
            span: e.span.clone(),
            kind: StmtKind::Expr(e),
        })
    }

    /// A binding, in the form of a value declaration (spec 6.5).
    fn bind_stmt(&mut self) -> Parsed<Stmt> {
        let name = self.lower_id()?;
        let secret = self.secret_mark();
        let ty = self.annotation()?;
        self.sym(Token::Assign)?;
        let value = self.expr()?;
        Ok(Stmt {
            span: name.span.to(&value.span),
            kind: StmtKind::Bind {
                name: name.value,
                secret,
                ty,
                value,
            },
        })
    }

    /// A function declared in a block (spec 6.5). No expression is
    /// followed by `=`, so a call that is, is a declaration.
    fn function_stmt(&mut self) -> Parsed<Stmt> {
        let name = self.lower_id()?;
        let type_params = self.type_params()?;
        let params = self.param_list()?;
        let result = self.annotation()?;
        self.sym(Token::Assign)?;
        let body = self.expr()?;
        Ok(Stmt {
            span: name.span.to(&body.span),
            kind: StmtKind::Function(
                name.value,
                Lambda {
                    type_params,
                    params,
                    result,
                    body,
                },
            ),
        })
    }
}

fn binary(op: Op, a: Expr, b: Expr) -> Expr {
    Expr::new(a.span.to(&b.span), ExprKind::Binary(op, a, b))
}

fn at_point(span: &Span, at: Option<Pos>) -> Span {
    match (span.file(), at) {
        (Some(file), Some(at)) => Span::between(file, at, at),
        _ => Span::NONE,
    }
}

fn declare_internal(module: &mut Module, decl: &DeclKind) {
    match decl {
        DeclKind::Value(ValueDecl { name, .. })
        | DeclKind::Function(FunctionDecl { name, .. })
        | DeclKind::TypeAlias(name, ..)
        | DeclKind::Access(name, _) => {
            module.internal.insert(name.clone());
        }
        // An internal class keeps its methods internal with it.
        DeclKind::Class(c) => {
            module.internal.insert(c.name.clone());
            let methods = c.methods.iter().map(|m| m.name.value.clone());
            module.internal.extend(methods);
        }
        DeclKind::Command { words, .. } => {
            let words = words.iter().map(|w| w.value.clone());
            module.internal_commands.extend(words);
        }
        _ => {}
    }
}
