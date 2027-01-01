//! The formatter behind `lask fmt` (spec 11.11).
//!
//! The tree drops what a formatter has to keep: comments, blank lines,
//! how a literal was spelt. So a module is printed from its tree with
//! the source beside it:
//!
//! - literals, command strings and import paths are copied from the
//!   source by their spans, and so are the parentheses around an
//!   expression, which the parser keeps only in its span;
//! - a comment is claimed by the declaration, statement, arm or list item
//!   it is before or after. An item with a comment in it that nothing
//!   claimed is copied from the source, so no comment is ever lost, or
//!   moved within a line;
//! - whether a list has one item per line, and whether a line breaks
//!   around an operator, `=` or `->`, follows the source. Every break
//!   stays between the tokens it was between, so the newline rules of
//!   spec 6.5 read the result as they read the source.
//!
//! The result is checked before it is returned: it must have the same
//! tokens and comments as the source, and parse to the same module.

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::lex_with_comments;
use crate::parser::parse_module;
use crate::span::{Pos, Span, Spanned};
use crate::token::{Keyword, Op, StrPart, Token, without_spans};
use crate::types::Refinement;

#[derive(Clone, Debug, PartialEq)]
pub enum FormatError {
    /// The source does not parse, and is left as it is.
    Syntax(Vec<Diagnostic>),
    /// What the formatter made is not the program it was given: a bug in
    /// the formatter, reported instead of written.
    Internal(String),
}

/// Formats a module. Formatting a formatted module changes nothing.
pub fn format_source(file: &str, src: &str) -> Result<String, FormatError> {
    let module = parse_module(file, src).map_err(FormatError::Syntax)?;
    let (tokens, comments) =
        lex_with_comments(file, src).map_err(|d| FormatError::Syntax(vec![d]))?;
    let lines: Vec<&str> = src.split('\n').collect();
    let comments = comments
        .iter()
        .map(|span| {
            let (start, end) = (start_of(span), end_of(span));
            let text = slice(&lines, start, end);
            Comment { start, end, text }
        })
        .collect();
    let mut printer = Printer {
        lines,
        tokens: placed(&tokens),
        comments,
    };
    let out = render(&printer.module(&module));
    verify(file, src, module, &out)?;
    Ok(out)
}

/// The formatted source must be the same program, token for token and
/// comment for comment. Newlines, `;` and a comma before a closing
/// bracket are all it may add or drop, and `>>` and `>=` may be spelt
/// apart where they close a type.
fn verify(file: &str, src: &str, module: Module, out: &str) -> Result<(), FormatError> {
    let internal = |m: String| Err(FormatError::Internal(m));
    let again = match parse_module(file, out) {
        Ok(m) => m,
        Err(ds) => return internal(format!("the result does not parse: {}", ds[0].message)),
    };
    if again.without_spans() != module.without_spans() {
        return internal("the result parses to a different module".into());
    }
    let read = |src: &str| {
        let (tokens, comments) = lex_with_comments(file, src).map_err(|d| {
            FormatError::Internal(format!("the result does not lex: {}", d.message))
        })?;
        let comments: Vec<String> = comments.iter().map(|c| c.text(src)).collect();
        Ok((essential(&tokens), comments))
    };
    let (before, after) = (read(src)?, read(out)?);
    if before.0 != after.0 {
        return internal("the result has different tokens".into());
    }
    if before.1 != after.1 {
        return internal("the result has different comments".into());
    }
    Ok(())
}

/// The tokens formatting may not change.
fn essential(tokens: &[Spanned<Token>]) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    for t in without_spans(tokens) {
        let parts = match t {
            Token::Newline | Token::Semi => continue,
            Token::Op(Op::CompR) => vec![Token::Op(Op::Gt), Token::Op(Op::Gt)],
            Token::Op(Op::Ge) => vec![Token::Op(Op::Gt), Token::Assign],
            t => vec![t],
        };
        let closes = matches!(
            parts[0],
            Token::RParen | Token::RBracket | Token::RBrace | Token::Op(Op::Gt)
        );
        if closes && out.last() == Some(&Token::Comma) {
            out.pop();
        }
        out.extend(parts);
    }
    out
}

// Documents -----------------------------------------------------------------

/// A layout whose breaks are fixed: a line breaks at a `Line`, and the
/// indentation is two spaces deeper in a `Nest`.
#[derive(Clone, Debug)]
enum Doc {
    Text(String),
    Line,
    Nest(Box<Doc>),
    Cat(Vec<Doc>),
    /// What follows must begin a line: this ended a line comment or a
    /// command, which run to the end of theirs.
    Eol,
}

fn text(t: impl Into<String>) -> Doc {
    Doc::Text(t.into())
}

fn nest(d: Doc) -> Doc {
    Doc::Nest(Box::new(d))
}

fn nothing() -> Doc {
    Doc::Cat(Vec::new())
}

macro_rules! cat {
    ($($part:expr),* $(,)?) => { Doc::Cat(vec![$(Doc::from($part)),*]) };
}

impl From<&str> for Doc {
    fn from(t: &str) -> Doc {
        text(t)
    }
}

impl From<String> for Doc {
    fn from(t: String) -> Doc {
        text(t)
    }
}

impl From<Option<Doc>> for Doc {
    fn from(d: Option<Doc>) -> Doc {
        d.unwrap_or_else(nothing)
    }
}

fn separated(separator: &str, docs: Vec<Doc>) -> Doc {
    let mut out = Vec::new();
    for (i, d) in docs.into_iter().enumerate() {
        if i > 0 {
            out.push(text(separator));
        }
        out.push(d);
    }
    Doc::Cat(out)
}

impl Doc {
    /// How wide the document is, if it has no line break.
    fn flat_width(&self) -> Option<usize> {
        match self {
            Doc::Text(t) if t.contains('\n') => None,
            Doc::Text(t) => Some(t.chars().count()),
            Doc::Cat(ds) => ds.iter().map(Doc::flat_width).sum(),
            Doc::Nest(d) => d.flat_width(),
            Doc::Line | Doc::Eol => None,
        }
    }

    fn breaks(&self) -> bool {
        match self {
            Doc::Line | Doc::Eol => true,
            Doc::Nest(d) => d.breaks(),
            Doc::Cat(ds) => ds.iter().any(Doc::breaks),
            Doc::Text(_) => false,
        }
    }
}

/// Writes a document. Line breaks in a row leave one blank line at most,
/// and the output ends with a newline unless it is empty.
fn render(doc: &Doc) -> String {
    #[derive(Default)]
    struct Out {
        text: String,
        pending: usize,
        eol: bool,
    }
    fn go(out: &mut Out, indent: usize, doc: &Doc) {
        match doc {
            Doc::Cat(ds) => ds.iter().for_each(|d| go(out, indent, d)),
            Doc::Nest(d) => go(out, indent + 2, d),
            Doc::Line => out.pending += 1,
            Doc::Eol => out.eol = true,
            Doc::Text(t) if t.is_empty() => {}
            Doc::Text(t) => {
                let lines = out.pending.max(out.eol as usize).min(2);
                if lines > 0 && !out.text.is_empty() {
                    out.text.push_str(&"\n".repeat(lines));
                    out.text.push_str(&" ".repeat(indent));
                    out.text.push_str(t.trim_start());
                } else {
                    out.text.push_str(t);
                }
                out.pending = 0;
                out.eol = false;
            }
        }
    }
    let mut out = Out::default();
    go(&mut out, 0, doc);
    if !out.text.is_empty() {
        out.text.push('\n');
    }
    out.text
}

// Source --------------------------------------------------------------------

#[derive(Clone)]
struct Comment {
    start: Pos,
    end: Pos,
    text: String,
}

impl Comment {
    fn within(&self, a: Pos, b: Pos) -> bool {
        self.start >= a && self.end <= b
    }

    fn doc(&self) -> Doc {
        if self.text.starts_with("//") {
            cat![self.text.clone(), Doc::Eol]
        } else {
            text(self.text.clone())
        }
    }
}

/// A token and where it is.
#[derive(Clone, Debug)]
struct Placed {
    start: Pos,
    end: Pos,
    token: Token,
}

fn placed(tokens: &[Spanned<Token>]) -> Vec<Placed> {
    tokens
        .iter()
        .filter(|t| t.value != Token::Newline)
        .map(|t| Placed {
            start: start_of(&t.span),
            end: end_of(&t.span),
            token: t.value.clone(),
        })
        .collect()
}

const ORIGIN: Pos = Pos { line: 0, column: 0 };

fn start_of(span: &Span) -> Pos {
    span.start().unwrap_or(ORIGIN)
}

fn end_of(span: &Span) -> Pos {
    span.end().unwrap_or(ORIGIN)
}

/// The byte in a line of the character at a column.
fn byte_at(line: &str, column: u32) -> usize {
    line.char_indices()
        .nth(column.saturating_sub(1) as usize)
        .map_or(line.len(), |(i, _)| i)
}

fn slice(lines: &[&str], a: Pos, b: Pos) -> String {
    let line = |l: u32| {
        lines
            .get((l as usize).wrapping_sub(1))
            .copied()
            .unwrap_or("")
    };
    let (first, last) = (line(a.line), line(b.line));
    let (from, to) = (byte_at(first, a.column), byte_at(last, b.column));
    if a.line == b.line {
        return first[from..to.max(from)].to_string();
    }
    let mut out = first[from..].to_string();
    for l in a.line + 1..b.line {
        out.push('\n');
        out.push_str(line(l));
    }
    out.push('\n');
    out.push_str(&last[..to]);
    out
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// A piece of a sequence or a list, printed when its turn comes.
struct Item<'e> {
    start: Pos,
    end: Pos,
    doc: Box<dyn FnOnce(&mut Printer) -> Doc + 'e>,
}

impl<'e> Item<'e> {
    fn new(span: &Span, doc: impl FnOnce(&mut Printer) -> Doc + 'e) -> Item<'e> {
        Item {
            start: start_of(span),
            end: end_of(span),
            doc: Box::new(doc),
        }
    }
}

/// What is around the items of [`Printer::entries`].
struct Around {
    /// Every item is on a line of its own.
    always: bool,
    lead: &'static str,
    separator: &'static str,
    last: &'static str,
}

struct Printer<'a> {
    lines: Vec<&'a str>,
    /// In order.
    tokens: Vec<Placed>,
    /// Those nothing has claimed yet, in order.
    comments: Vec<Comment>,
}

impl Printer<'_> {
    fn source(&self, a: Pos, b: Pos) -> String {
        slice(&self.lines, a, b)
    }

    fn source_of(&self, span: &Span) -> String {
        self.source(start_of(span), end_of(span))
    }

    /// The index of the first token that starts at or after a position.
    fn index(&self, p: Pos) -> usize {
        self.tokens.partition_point(|t| t.start < p)
    }

    fn token_at(&self, p: Pos) -> Option<&Placed> {
        self.tokens.get(self.index(p)).filter(|t| t.start == p)
    }

    /// Where the first token of a kind at or after a position starts and
    /// ends.
    fn token_from(&self, token: &Token, p: Pos) -> (Pos, Pos) {
        self.tokens[self.index(p)..]
            .iter()
            .find(|t| t.token == *token)
            .map_or((p, p), |t| (t.start, t.end))
    }

    fn token_before(&self, p: Pos) -> Option<&Placed> {
        self.index(p).checked_sub(1).map(|i| &self.tokens[i])
    }

    fn start_before(&self, p: Pos) -> Pos {
        self.token_before(p).map_or(p, |t| t.start)
    }

    /// Whether the source breaks the line just before the token at a
    /// position.
    fn broken_before(&self, p: Pos) -> bool {
        self.token_before(p).is_some_and(|t| t.end.line < p.line)
    }

    // Comments

    fn claim_where(&mut self, test: impl Fn(&Comment) -> bool) -> Vec<Comment> {
        let all = std::mem::take(&mut self.comments);
        let (mine, rest) = all.into_iter().partition(test);
        self.comments = rest;
        mine
    }

    fn claim(&mut self, a: Pos, b: Pos) -> Vec<Comment> {
        self.claim_where(|c| c.within(a, b))
    }

    fn any_comment(&self, a: Pos, b: Pos) -> bool {
        self.comments.iter().any(|c| c.within(a, b))
    }

    /// The source between two positions as written, with its comments.
    fn verbatim(&mut self, a: Pos, b: Pos) -> Doc {
        self.claim(a, b);
        let t = self.source(a, b).trim_end_matches(blank).to_string();
        match self.token_before(b) {
            Some(Placed {
                token: Token::Command(c),
                ..
            }) if !c.braced => cat![t, Doc::Eol],
            _ => text(t),
        }
    }

    /// Prints an item, or copies it from the source when it holds a
    /// comment the printing found no place for.
    fn item(&mut self, item: Item) -> Doc {
        let Item { start, end, doc } = item;
        let d = doc(self);
        // A comment that was claimed is not among these, and copying
        // the item brings it back with the rest of the text.
        if self.any_comment(start, end) {
            self.verbatim(start, end)
        } else {
            d
        }
    }

    // Sequences and lists

    /// Items one per line between two positions: the declarations of a
    /// module, the statements of a block, the arms of a `case`.
    fn sequence(&mut self, a: Pos, b: Pos, items: Vec<Item>) -> Doc {
        let around = Around {
            always: true,
            lead: "",
            separator: "",
            last: "",
        };
        self.entries(&around, a, b, items).0
    }

    /// Items between two positions, each after the comments above it and
    /// before those that end its line, and then the comments after the
    /// last one. An item is on a line of its own when every one is, when
    /// a comment is above it, or when the source has it so. A blank line
    /// in the source stays one blank line.
    ///
    /// Gives the document, whether it breaks a line, and where in the
    /// source the last thing in it ends.
    fn entries(&mut self, around: &Around, a: Pos, b: Pos, items: Vec<Item>) -> (Doc, bool, Pos) {
        // Comments on the line that opens the sequence stay on it. One
        // after the start of an item is placed with the item.
        let first = items.first().map_or(b, |it| it.start);
        let opening =
            self.claim_where(|c| c.start.line == a.line && c.start >= a && c.end <= first);
        let mut out = trailing_comments(a, &opening, 0);
        let mut from = opening.last().map_or(a, |c| c.end);
        let mut nothing_yet = opening.is_empty();
        let mut broken = false;
        let blank_line = |nothing_yet: bool, from: Pos, p: Pos| {
            (!nothing_yet && p.line >= from.line + 2).then_some(Doc::Line)
        };

        let mut items = items.into_iter().peekable();
        while let Some(it) = items.next() {
            let (start, end) = (it.start, it.end);
            let leading = self.claim(from, start);
            let d = self.item(it);
            let next = items.peek().map_or(b, |it| it.start);
            let trailing =
                self.claim_where(|c| c.start >= end && c.start.line == end.line && c.end <= next);
            let breaks = around.always || !leading.is_empty() || {
                let above = leading.last().map_or(from, |c| c.end);
                start.line > above.line
            };
            for c in &leading {
                out.extend(blank_line(nothing_yet, from, c.start));
                out.push(cat![Doc::Line, c.doc()]);
                nothing_yet = false;
                from = c.end;
            }
            if breaks {
                out.extend(blank_line(nothing_yet, from, start));
                out.push(Doc::Line);
            } else {
                out.push(text(if nothing_yet { around.lead } else { " " }));
            }
            let separator = if items.peek().is_some() {
                around.separator
            } else {
                around.last
            };
            out.push(d);
            out.push(text(separator));
            out.extend(trailing_comments(end, &trailing, separator.len()));
            from = trailing.last().map_or(end, |c| c.end);
            nothing_yet = false;
            broken |= breaks;
        }
        for c in self.claim(from, b) {
            out.extend(blank_line(nothing_yet, from, c.start));
            out.push(cat![Doc::Line, c.doc()]);
            nothing_yet = false;
            from = c.end;
            broken = true;
        }
        (Doc::Cat(out), broken, from)
    }

    /// A bracketed list, given where its bracket opens and what closes
    /// it. Lines break where the source breaks them, and the items of a
    /// list that breaks are indented. A comma after the last item (spec
    /// 5) stays where the closing bracket begins a line.
    fn list(
        &mut self,
        brackets: [&str; 2],
        padded: bool,
        open_end: Pos,
        close: &Token,
        items: Vec<Item>,
    ) -> Doc {
        let [open, shut] = brackets;
        let last_end = items.last().map(|it| it.end);
        let (close_start, _) = self.token_from(close, last_end.unwrap_or(open_end));
        let comma = match (self.token_before(close_start), last_end) {
            (Some(t), Some(end)) => t.token == Token::Comma && t.start >= end,
            _ => false,
        };
        let keep = comma && close_start.line > last_end.unwrap_or(open_end).line;
        let pad = if padded && !items.is_empty() { " " } else { "" };
        let around = Around {
            always: false,
            lead: pad,
            separator: ",",
            last: if keep { "," } else { "" },
        };
        let (body, broken, end) = self.entries(&around, open_end, close_start, items);
        let close_broken = close_start.line > end.line;
        let before_close = if close_broken { Doc::Line } else { text(pad) };
        let body = if broken || close_broken {
            nest(body)
        } else {
            body
        };
        cat![open, body, before_close, shut]
    }

    /// `lhs sep rhs`, broken after `sep` where the source is. The right
    /// side is told whether it begins a line.
    fn join_after(
        &mut self,
        lhs: Doc,
        separator: &str,
        rhs_start: Pos,
        rhs: impl FnOnce(&mut Self, bool) -> Doc,
    ) -> Doc {
        let broken = self.broken_before(rhs_start);
        let d = rhs(self, broken);
        if broken {
            cat![lhs, format!(" {separator}"), nest(cat![Doc::Line, d])]
        } else {
            cat![lhs, format!(" {separator} "), d]
        }
    }

    /// `lhs op rhs`, broken before and after `op` where the source is. A
    /// line that begins with `op` is indented, unless the expression
    /// itself begins a line (`flat`), whose indentation it then keeps:
    ///
    /// ```text
    /// ask(prompt) =
    ///   with_server(prompt)
    ///   |> trim
    ///
    /// x = with_server(prompt)
    ///   |> trim
    /// ```
    fn infix(&mut self, flat: bool, lhs: Doc, op: &str, op_start: Pos, r: &Expr) -> Doc {
        let before = self.broken_before(op_start);
        let after = self.broken_before(start_of(&r.span));
        // An operand on a line of its own begins it, and so does a
        // lambda after an `op` that does: its body goes on at the
        // indentation of the lines of `|>`.
        let lambda = matches!(*r.kind, ExprKind::Lambda(_));
        let dr = self.expr_on(r, after || (before && lambda));
        let hang = |d| if flat { d } else { nest(d) };
        match (before, after) {
            (false, false) => cat![lhs, format!(" {op} "), dr],
            (true, false) => cat![lhs, hang(cat![Doc::Line, format!("{op} "), dr])],
            (false, true) => cat![lhs, format!(" {op}"), nest(cat![Doc::Line, dr])],
            (true, true) => {
                let rest = nest(cat![Doc::Line, dr]);
                cat![lhs, hang(cat![Doc::Line, op, rest])]
            }
        }
    }

    // Declarations

    fn module(&mut self, m: &Module) -> Doc {
        let items = m.decls.iter().map(|d| self.decl_item(d)).collect();
        let end = Pos::new(self.lines.len() as u32 + 1, 1);
        // Nothing opens a module, so no comment is on its opening line.
        self.sequence(ORIGIN, end, items)
    }

    /// A declaration, with the marker before it that the parser keeps
    /// out of its span.
    fn decl_item<'e>(&self, d: &'e Decl) -> Item<'e> {
        let mut item = Item::new(&d.span, move |p| p.decl(d));
        let marker = self.token_before(item.start);
        if let Some(Placed {
            start,
            token: Token::Kw(k @ (Keyword::Export | Keyword::Internal)),
            ..
        }) = marker
        {
            let prefix = format!("{} ", k.text());
            item.start = *start;
            item.doc = Box::new(move |p| cat![prefix, p.decl(d)]);
        }
        item
    }

    fn decl(&mut self, d: &Decl) -> Doc {
        let start = start_of(&d.span);
        match &d.kind {
            DeclKind::ImportNamed(specs, _) => {
                let names = self.import_specs(start, specs);
                cat!["import ", names, " from ", self.path(d)]
            }
            DeclKind::ExportFrom(specs, _) => {
                let names = self.import_specs(start, specs);
                cat!["export ", names, " from ", self.path(d)]
            }
            DeclKind::ImportNamespace(alias, _) => {
                cat![format!("import * as {alias} from "), self.path(d)]
            }
            DeclKind::ExportNamespace(alias, _) => {
                cat![format!("export * as {alias} from "), self.path(d)]
            }
            DeclKind::TypeAlias(name, params, t) => {
                let head = cat![format!("type {name}"), self.type_params(params)];
                self.join_after(head, "=", start_of(&t.span), |p, _| p.ty(t))
            }
            DeclKind::Value(v) => {
                let mark = if v.secret { "!!" } else { "" };
                let ty = self.annotation(&v.ty);
                let within = self.within(&v.within);
                let head = cat![format!("{}{mark}", v.name), ty, within];
                self.decl_body(head, &v.body)
            }
            DeclKind::Function(f) => {
                let type_params = self.type_params(&f.type_params);
                let params = self.params(start, &f.params);
                let result = self.annotation(&f.result);
                let within = self.within(&f.within);
                let head = cat![&*f.name, type_params, params, result, within];
                self.decl_body(head, &f.body)
            }
            DeclKind::Within(w) => cat!["within ", self.access(w)],
            DeclKind::Access(name, w) => cat![format!("access {name} = "), self.access(w)],
            DeclKind::Command { words, on, schema } => {
                // `export command { ... } on e` is the only declaration
                // whose span begins at its `export`.
                let exported = self
                    .token_at(start)
                    .is_some_and(|t| t.token == Token::Kw(Keyword::Export));
                let words = self.command_words(start, words);
                let on = self.expr(on);
                let schema = schema.as_ref().map(|e| cat![" schema ", self.expr(e)]);
                let export = if exported { "export " } else { "" };
                cat![export, "command ", words, " on ", on, schema]
            }
            DeclKind::ImportCommands(words, _) => {
                let words = self.command_words(start, words);
                cat!["import command ", words, " from ", self.path(d)]
            }
            DeclKind::ExportCommandsFrom(words, _) => {
                let words = self.command_words(start, words);
                cat!["export command ", words, " from ", self.path(d)]
            }
            DeclKind::Class(c) => {
                let param = self.type_params(std::slice::from_ref(&c.param));
                let methods = c.methods.iter();
                let methods = methods.map(|m| Item::new(&m.span, move |p| p.class_method(m)));
                let body = self.braced(&d.span, methods.collect());
                cat![format!("class {}", c.name), param, " ", body]
            }
            DeclKind::Instance(i) => {
                let params = self.type_params(&i.type_params);
                let ty = self.ty(&i.ty);
                let methods = i.methods.iter();
                let methods = methods.map(|m| Item::new(&m.span, move |p| p.decl(m)));
                let body = self.braced(&d.span, methods.collect());
                let qualifier = match &i.qualifier {
                    Some(q) => format!("{}.", q.value),
                    None => String::new(),
                };
                let class = format!(" {qualifier}{}<", i.class.value);
                cat!["instance", params, class, ty, "> ", body]
            }
        }
    }

    /// The braces of a class or an instance: its members, one per line.
    fn braced(&mut self, decl: &Span, items: Vec<Item>) -> Doc {
        let (_, open) = self.token_from(&Token::LBrace, start_of(decl));
        let close = self.start_before(end_of(decl));
        if items.is_empty() && !self.any_comment(open, close) {
            return text("{}");
        }
        let body = self.sequence(open, close, items);
        cat!["{", nest(body), Doc::Line, "}"]
    }

    fn class_method(&mut self, m: &ClassMethod) -> Doc {
        let name = &*m.name.value;
        let head = match &m.value_form {
            Some((t, _)) => cat![name, ": ", self.ty(t)],
            None => {
                let params = self.params(start_of(&m.span), &m.params);
                cat![name, params, ": ", self.ty(&m.result)]
            }
        };
        match m.written_default() {
            Some(e) => self.join_after(head, "=", start_of(&e.span), |p, flat| p.expr_on(e, flat)),
            None => head,
        }
    }

    /// The path that ends a declaration, spelt as the source spells it.
    fn path(&self, d: &Decl) -> Doc {
        let end = end_of(&d.span);
        text(self.source(self.start_before(end), end))
    }

    fn import_specs(&mut self, start: Pos, specs: &[ImportSpec]) -> Doc {
        let items = specs.iter().map(|s| {
            Item::new(&s.span, move |_| match &s.alias {
                Some(a) => text(format!("{} as {a}", s.name)),
                None => text(&*s.name),
            })
        });
        let (_, open) = self.token_from(&Token::LBrace, start);
        self.list(["{", "}"], true, open, &Token::RBrace, items.collect())
    }

    fn command_words(&mut self, start: Pos, words: &[Spanned<crate::token::Name>]) -> Doc {
        let items = words
            .iter()
            .map(|w| Item::new(&w.span, move |p| text(p.source_of(&w.span))));
        let (_, open) = self.token_from(&Token::LBrace, start);
        self.list(["{", "}"], true, open, &Token::RBrace, items.collect())
    }

    /// The `within` of a declaration, on the line before it or at the
    /// start of its own, as the source has it (spec 5).
    fn within(&mut self, w: &Option<Access>) -> Doc {
        let Some(w) = w else {
            return nothing();
        };
        let keyword = self.start_before(start_of(w.first_span()));
        let leading = self.broken_before(keyword);
        let access = self.access(w);
        if leading {
            nest(cat![Doc::Line, "within ", access])
        } else {
            cat![" within ", access]
        }
    }

    /// The `= body` of a declaration. The `=` may begin a line (spec 5),
    /// and then still does.
    fn decl_body(&mut self, head: Doc, e: &Expr) -> Doc {
        let start = start_of(&e.span);
        let leading = self.broken_before(self.start_before(start));
        if !leading {
            return self.join_after(head, "=", start, |p, flat| p.expr_on(e, flat));
        }
        let body = self.join_after(nothing(), "=", start, |p, flat| p.expr_on(e, flat));
        cat![head, nest(cat![Doc::Line, body])]
    }

    fn access(&mut self, w: &Access) -> Doc {
        match w {
            Access::Fields(span, fields) => {
                let items = fields.iter().map(|(name, e)| {
                    let span = name.span.to(&e.span);
                    Item::new(&span, move |p| cat![format!("{}: ", name.value), p.expr(e)])
                });
                let (_, open) = self.token_from(&Token::LBrace, start_of(span));
                self.list(["{", "}"], true, open, &Token::RBrace, items.collect())
            }
            Access::Named(_, Some(q), name) => text(format!("{q}.{name}")),
            Access::Named(_, None, name) => text(&**name),
            Access::All(terms) => {
                let mut terms = terms.iter();
                let mut out = Doc::from(terms.next().map(|t| self.access(t)));
                for t in terms {
                    let start = start_of(t.first_span());
                    out = self.join_after(out, "&", start, |p, _| p.access(t));
                }
                out
            }
        }
    }

    fn annotation(&mut self, t: &Option<SType>) -> Doc {
        Doc::from(t.as_ref().map(|t| cat![": ", self.ty(t)]))
    }

    /// The parameters whose `(` is the first at or after a position.
    fn params(&mut self, from: Pos, params: &[Param]) -> Doc {
        let items = params.iter().map(|param| {
            Item::new(&param.span, move |p| {
                let dots = match param.kind {
                    ParamKind::Positional => "",
                    ParamKind::Variadic => "...",
                    ParamKind::Keyword(_) => "--",
                };
                let mark = if param.secret { "!!" } else { "" };
                let ty = p.annotation(&param.ty);
                let head = cat![format!("{dots}{}{mark}", param.name), ty];
                match &param.kind {
                    ParamKind::Keyword(Some(e)) => {
                        p.join_after(head, "=", start_of(&e.span), |p, flat| p.expr_on(e, flat))
                    }
                    _ => head,
                }
            })
        });
        let (_, open) = self.token_from(&Token::LParen, from);
        self.list(["(", ")"], false, open, &Token::RParen, items.collect())
    }

    fn type_params(&mut self, params: &[TypeParam]) -> Doc {
        if params.is_empty() {
            return nothing();
        }
        let params = params
            .iter()
            .map(|p| match &p.bound {
                Some(b) => cat![format!("{}: ", p.name.value), self.bound(b)],
                None => text(&*p.name.value),
            })
            .collect();
        cat!["<", separated(", ", params), ">"]
    }

    fn bound(&mut self, b: &SBound) -> Doc {
        match b {
            SBound::Type(t) => self.ty(t),
            SBound::All(bs) => {
                let bs = bs.iter().map(|b| self.bound(b)).collect();
                separated(" + ", bs)
            }
            b => text(b.to_string()),
        }
    }

    // Types

    /// A type on one line, or as written when the source spreads it over
    /// several or has a comment in it. A refinement (spec 4.7) breaks
    /// around its `where` as a binary operator does.
    fn ty(&mut self, t: &SType) -> Doc {
        let (a, b) = (start_of(&t.span), end_of(&t.span));
        if let STypeKind::Refined(r, t, e) = &t.kind {
            let d = self.ty(t);
            // The `where`, before the `!!` of an assumed refinement.
            let mut keyword = self.start_before(start_of(&e.span));
            if *r == Refinement::Assumed {
                keyword = self.start_before(keyword);
            }
            return self.infix(false, d, r.keyword(), keyword, e);
        }
        if a.line != b.line || self.any_comment(a, b) {
            self.verbatim(a, b)
        } else {
            text(self.type_text(t))
        }
    }

    fn type_text(&self, t: &SType) -> String {
        let args = |ts: &mut dyn Iterator<Item = &SType>| {
            let ts: Vec<String> = ts.map(|t| self.type_text(t)).collect();
            ts.join(", ")
        };
        match &t.kind {
            STypeKind::Array(t) => format!("Array<{}>", self.type_text(t)),
            STypeKind::AsyncHandle(t) => format!("AsyncHandle<{}>", self.type_text(t)),
            STypeKind::Map(k, t) => {
                format!("Map<{}, {}>", self.type_text(k), self.type_text(t))
            }
            STypeKind::Function(ps, r) => {
                format!("Function<{}>", args(&mut ps.iter().chain([&**r])))
            }
            STypeKind::Named(_, _, ts) if !ts.is_empty() => {
                let bare = SType {
                    span: Span::NONE,
                    kind: match &t.kind {
                        STypeKind::Named(q, n, _) => {
                            STypeKind::Named(q.clone(), n.clone(), Vec::new())
                        }
                        kind => kind.clone(),
                    },
                };
                format!("{bare}<{}>", args(&mut ts.iter()))
            }
            STypeKind::Record(fields) => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|f| {
                        // A quoted key stays quoted.
                        let name = self.source_of(&f.name.span);
                        let mark = if f.optional { "?" } else { "" };
                        format!("{name}{mark}: {}", self.type_text(&f.ty))
                    })
                    .collect();
                format!("Record<{}>", fields.join(", "))
            }
            STypeKind::Union(ts) => {
                let ts: Vec<String> = ts.iter().map(|t| self.type_text(t)).collect();
                ts.join(" | ")
            }
            // Only the outermost type of an annotation is refined.
            STypeKind::Refined(..) => self.source_of(&t.span),
            _ => t.to_string(),
        }
    }

    // Expressions

    /// How many pairs of parentheses are around an expression, and where
    /// what is in them starts and ends. The parser keeps parentheses only
    /// by widening the span, so an expression whose span starts at a `(`
    /// its first operand does not start at is in parentheses.
    fn parentheses(&self, e: &Expr) -> (usize, Pos, Pos) {
        let first = match &*e.kind {
            ExprKind::Binary(_, x, _)
            | ExprKind::Cond(x, ..)
            | ExprKind::Call(x, _)
            | ExprKind::Dot(x, _)
            | ExprKind::Index(x, _) => Some(start_of(&x.span)),
            _ => None,
        };
        let (mut n, mut a, mut b) = (0, start_of(&e.span), end_of(&e.span));
        while Some(a) != first {
            match self.token_at(a) {
                Some(t) if t.token == Token::LParen => {
                    let inner = self.tokens.get(self.index(t.end));
                    a = inner.map_or(t.end, |t| t.start);
                }
                _ => break,
            }
            let close = self.start_before(b);
            b = self.token_before(close).map_or(close, |t| t.end);
            n += 1;
        }
        (n, a, b)
    }

    fn expr(&mut self, e: &Expr) -> Doc {
        self.expr_on(e, false)
    }

    /// An expression, told whether it begins a line, which
    /// [`Printer::infix`] asks. In parentheses it does not.
    fn expr_on(&mut self, e: &Expr, flat: bool) -> Doc {
        let (n, a, b) = self.parentheses(e);
        let d = self.expr_body(flat && n == 0, a, b, &e.kind);
        cat!["(".repeat(n), d, ")".repeat(n)]
    }

    fn arg_items<'e>(args: &'e [Arg]) -> Vec<Item<'e>> {
        let item = |arg: &'e Arg| {
            Item::new(&arg.span, move |p: &mut Printer| match &arg.keyword {
                Some(k) => {
                    let start = start_of(&arg.value.span);
                    p.join_after(text(&**k), "=", start, |p, flat| {
                        p.expr_on(&arg.value, flat)
                    })
                }
                None => p.expr(&arg.value),
            })
        };
        args.iter().map(item).collect()
    }

    /// An expression without its parentheses, from `a` to `b`.
    fn expr_body(&mut self, flat: bool, a: Pos, b: Pos, kind: &ExprKind) -> Doc {
        match kind {
            ExprKind::Null => text("null"),
            ExprKind::Bool(x) => text(x.to_string()),
            ExprKind::Number(_) | ExprKind::Text(_) => self.verbatim(a, b),
            ExprKind::Command(_, env, parts) => self.command(a, b, env.as_ref(), parts),
            ExprKind::Var(n) => text(&**n),
            ExprKind::Array(es) => {
                let items = es.iter().map(|e| Item::new(&e.span, move |p| p.expr(e)));
                let (_, open) = self.token_from(&Token::LBracket, a);
                self.list(["[", "]"], false, open, &Token::RBracket, items.collect())
            }
            ExprKind::Object(fields) => {
                let items = fields.iter().map(|(key, e)| {
                    let span = key.span.to(&e.span);
                    // A quoted key stays quoted.
                    Item::new(&span, move |p| {
                        cat![p.source_of(&key.span), ": ", p.expr(e)]
                    })
                });
                let (_, open) = self.token_from(&Token::LBrace, a);
                self.list(["{", "}"], true, open, &Token::RBrace, items.collect())
            }
            ExprKind::Lambda(l) => {
                let type_params = self.type_params(&l.type_params);
                let params = self.params(a, &l.params);
                let result = self.annotation(&l.result);
                let head = cat!["\\", type_params, params, result];
                self.join_after(head, "->", start_of(&l.body.span), |p, broken| {
                    p.expr_on(&l.body, broken || flat)
                })
            }
            ExprKind::Call(f, args) => {
                let callee = self.expr(f);
                let (_, open) = self.token_from(&Token::LParen, end_of(&f.span));
                let items = Self::arg_items(args);
                let args = self.list(["(", ")"], false, open, &Token::RParen, items);
                cat![callee, args]
            }
            ExprKind::Dot(e, name) => cat![self.expr(e), format!(".{}", name.value)],
            ExprKind::Index(e, i) => cat![self.expr(e), "[", self.expr(i), "]"],
            ExprKind::Binary(op, l, r) => {
                let left = self.expr_on(l, flat);
                let (at, _) = self.token_from(&Token::Op(*op), end_of(&l.span));
                self.infix(flat, left, op.text(), at, r)
            }
            ExprKind::Not(e) => self.prefix('!', e),
            ExprKind::Neg(e) => self.prefix('-', e),
            ExprKind::Do(b) => cat!["do ", self.block(b)],
            ExprKind::If(c, yes, no) => {
                let (c, yes) = (self.expr(c), self.block(yes));
                let no = no.as_ref().map(|b| cat![" else ", self.block(b)]);
                cat!["if (", c, ") ", yes, no]
            }
            ExprKind::Cond(c, x, y) => {
                let dc = self.expr_on(c, flat);
                let (question, _) = self.token_from(&Token::Question, end_of(&c.span));
                // Unlike an operator, a `?` or a `:` that begins a line
                // is always indented.
                let dx = self.infix(false, dc, "?", question, x);
                let (colon, _) = self.token_from(&Token::Colon, end_of(&x.span));
                self.infix(false, dx, ":", colon, y)
            }
            ExprKind::For(x, xs, b) => {
                let xs = self.expr(xs);
                cat![format!("for ({}: ", x.value), xs, ") ", self.block(b)]
            }
            ExprKind::Case(scrutinee, arms) => self.case(a, b, scrutinee.as_ref(), arms),
            ExprKind::Try {
                body,
                catch,
                finally,
            } => {
                let body = self.block(body);
                let catch = catch
                    .as_ref()
                    .map(|(name, b)| cat![format!(" catch ({}) ", name.value), self.block(b)]);
                let finally = finally.as_ref().map(|b| cat![" finally ", self.block(b)]);
                cat!["try ", body, catch, finally]
            }
            ExprKind::Async(e) => cat!["async ", self.expr(e)],
            ExprKind::Await(e) => cat!["await ", self.expr(e)],
            ExprKind::Env {
                head,
                args,
                options,
            } => self.environment(a, head, args.as_deref(), options.as_deref()),
        }
    }

    /// A `!` or a `-`. Two in a row would lex as one token.
    fn prefix(&mut self, op: char, e: &Expr) -> Doc {
        let space = if self.source_of(&e.span).starts_with(op) {
            " "
        } else {
            ""
        };
        cat![format!("{op}{space}"), self.expr(e)]
    }

    /// `#head(args){ options }`: the lists hug the head, as they must
    /// (spec 6.7).
    fn environment(
        &mut self,
        a: Pos,
        head: &crate::token::Name,
        args: Option<&[Arg]>,
        options: Option<&[Arg]>,
    ) -> Doc {
        let (_, mut end) = self.token_from(&Token::EnvHead(head.clone()), a);
        let args = args.map(|args| {
            let (_, open) = self.token_from(&Token::LParen, end);
            let last = args.last().map_or(open, |arg| end_of(&arg.span));
            let items = Self::arg_items(args);
            let d = self.list(["(", ")"], false, open, &Token::RParen, items);
            end = self.token_from(&Token::RParen, last).1;
            d
        });
        let options = options.map(|options| {
            let (_, open) = self.token_from(&Token::LBrace, end);
            let items = options.iter().map(|o| {
                Item::new(&o.span, move |p| {
                    let name = o.keyword.as_deref().unwrap_or_default();
                    cat![format!("{name}: "), p.expr(&o.value)]
                })
            });
            self.list(["{", "}"], true, open, &Token::RBrace, items.collect())
        });
        cat![format!("#{head}"), args, options]
    }

    /// A command (spec 6.6). Its command string is the command, so it is
    /// copied; but the environment in `[...]` and the expressions of its
    /// holes are Lask, and are formatted, each on the tokens nested in
    /// the command. A braced command on one line has one space inside its
    /// braces, which the lexer trims. A command string on the line after
    /// its head stays there, one level deeper. An environment or a hole
    /// that is not on one line, and a command with a comment in it, are
    /// copied as written.
    fn command(&mut self, a: Pos, b: Pos, env: Option<&Expr>, parts: &[TextPart]) -> Doc {
        let token = match self.token_at(a) {
            Some(Placed {
                token: Token::Command(c),
                ..
            }) if !self.any_comment(a, b) => c.clone(),
            _ => return self.verbatim(a, b),
        };
        let src = self.source(a, b);
        let offset = |p: &Self, at: Pos| p.source(a, at).len();

        // Each piece of Lask in the command, by its tokens.
        let mut pieces: Vec<(&[Spanned<Token>], &Expr)> = Vec::new();
        if let (Some(tokens), Some(e)) = (&token.env, env) {
            pieces.push((tokens, e));
        }
        let holes = token.parts.iter().filter_map(|p| match p {
            StrPart::Interp(ts) | StrPart::RawInterp(ts) => Some(ts.as_slice()),
            StrPart::Chunk(..) => None,
        });
        let exprs = parts.iter().filter_map(|p| match p {
            TextPart::Interp(e) | TextPart::Raw(e) => Some(e),
            TextPart::Chunk(..) => None,
        });
        pieces.extend(holes.zip(exprs));
        let mut nested: Vec<Placed> = pieces.iter().flat_map(|(ts, _)| placed(ts)).collect();
        nested.sort_by_key(|t| t.start);
        let outer = std::mem::replace(&mut self.tokens, nested);
        let mut formatted: Vec<(usize, usize, Doc)> = Vec::new();
        for (tokens, e) in &pieces {
            let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
                continue;
            };
            let from = offset(self, start_of(&first.span));
            let to = offset(self, end_of(&last.span));
            if src[from..to].contains('\n') {
                continue;
            }
            let d = self.expr(e);
            // A line break would end the command there.
            if !d.breaks() {
                formatted.push((from, to, d));
            }
        }
        self.tokens = outer;

        // Where the command string opens, after the `$`, its stream and
        // its `[env]`.
        let head_end = match token.env.as_ref().and_then(|ts| ts.last()) {
            Some(last) => {
                let end = offset(self, end_of(&last.span));
                src[end..].find(']').map_or(src.len(), |i| end + i + 1)
            }
            None => 1 + src[1..].starts_with(['1', '2', '*']) as usize,
        };
        let after_head = src[head_end..].trim_start_matches(blank);
        let opens = src.len() - after_head.len();
        let pad = token.braced && after_head.starts_with('{') && !after_head.contains('\n') && {
            let content = after_head[1..after_head.len() - 1].trim();
            !content.is_empty() && !content.ends_with('\\')
        };
        let next_line = !token.braced && after_head.starts_with(['\n', '\r']);

        let mut out = Vec::new();
        let count = formatted.len();
        let mut from = 0;
        let ends = formatted.iter().map(|(a, b, _)| (*a, *b));
        let ends: Vec<(usize, usize)> = ends.chain([(src.len(), src.len())]).collect();
        let mut formatted = formatted.into_iter();
        for (i, (to, next)) in ends.into_iter().enumerate() {
            let has_open = from <= opens && opens < to;
            let mut gap = src[from..to].to_string();
            if pad && has_open {
                let (head, rest) = gap.split_at(opens + 1 - from);
                gap = format!("{head} {}", rest.trim_start_matches(blank));
            }
            if i > 0 {
                gap = gap.trim_start_matches(blank).to_string();
            }
            if i < count || !token.braced {
                gap.truncate(gap.trim_end_matches(blank).len());
            } else if pad {
                gap.pop();
                gap.truncate(gap.trim_end_matches(blank).len());
                gap.push_str(" }");
            }
            if next_line && has_open {
                let (head, rest) = gap.split_once('\n').unwrap_or((&gap, ""));
                let head = head.trim_end_matches(|c| blank(c) || c == '\r');
                let rest = rest.trim_start_matches(blank);
                out.push(cat![head, nest(cat![Doc::Line, rest])]);
            } else {
                out.push(text(gap));
            }
            out.extend(formatted.next().map(|(_, _, d)| d));
            from = next;
        }
        if !token.braced {
            out.push(Doc::Eol);
        }
        Doc::Cat(out)
    }

    /// A `case`: arms one per line, or on the line of the `case`, with
    /// `;` between them, when the source has them there. Arms whose `->`
    /// the source has in one column keep them in one.
    fn case(&mut self, a: Pos, b: Pos, scrutinee: Option<&Expr>, arms: &[CaseArm]) -> Doc {
        let scrutinee_doc = scrutinee.map(|e| cat!["(", self.expr(e), ") "]);
        let header = cat!["case ", scrutinee_doc];
        let after = scrutinee.map_or(a, |e| end_of(&e.span));
        let (open_start, open_end) = self.token_from(&Token::LBrace, after);
        let close = self.start_before(b);
        let commented = self.any_comment(open_end, close);
        if arms.is_empty() && !commented {
            return cat![header, "{}"];
        }
        let items = |width: usize| -> Vec<Item> {
            arms.iter()
                .map(|arm| Item::new(&arm.span, move |p| p.case_arm(width, arm)))
                .collect()
        };
        if open_start.line == close.line && !commented {
            let arms = items(0).into_iter().map(|it| self.item(it)).collect();
            return cat![header, "{ ", separated("; ", arms), " }"];
        }
        let arrows: Vec<u32> = arms.iter().map(|arm| self.arrow_column(arm)).collect();
        let aligned = arrows.len() > 1 && arrows.iter().all(|c| *c == arrows[0]);
        let width = if aligned {
            // Measured without claiming the comments in them, which the
            // arms claim when they are printed.
            let unclaimed = self.comments.clone();
            let mut widths = Vec::new();
            for arm in arms {
                widths.extend(self.heads(arm).flat_width());
                self.comments.clone_from(&unclaimed);
            }
            widths.into_iter().max().unwrap_or(0)
        } else {
            0
        };
        let body = self.sequence(open_end, close, items(width));
        cat![header, "{", nest(body), Doc::Line, "}"]
    }

    fn arrow_column(&self, arm: &CaseArm) -> u32 {
        let from = match &arm.heads {
            None => start_of(&arm.span),
            Some(_) => head_end(arm),
        };
        self.token_from(&Token::Arrow, from).0.column
    }

    fn heads(&mut self, arm: &CaseArm) -> Doc {
        let heads = match &arm.heads {
            None => return text("else"),
            Some(CaseHeads::Values(es)) => es.iter().map(|e| self.expr(e)).collect(),
            Some(CaseHeads::Types(ts)) => ts.iter().map(|t| self.ty(t)).collect(),
        };
        separated(", ", heads)
    }

    /// An arm, its heads padded to `width` when they are on one line.
    fn case_arm(&mut self, width: usize, arm: &CaseArm) -> Doc {
        let heads = self.heads(arm);
        let pad = heads.flat_width().map_or(0, |w| width.saturating_sub(w));
        let heads = cat![heads, " ".repeat(pad)];
        let start = start_of(&arm.body.span);
        self.join_after(heads, "->", start, |p, flat| p.expr_on(&arm.body, flat))
    }

    /// A block: statements one per line, or `{ s }` when the source has
    /// its only statement on the line of its braces.
    fn block(&mut self, b: &Block) -> Doc {
        let start = start_of(&b.span);
        let open = Pos::new(start.line, start.column + 1);
        let close = self.start_before(end_of(&b.span));
        if !self.any_comment(open, close) {
            match b.stmts.as_slice() {
                [] => return text("{}"),
                [s] if open.line == close.line => return cat!["{ ", self.stmt(s), " }"],
                _ => {}
            }
        }
        let items = b.stmts.iter();
        let items = items.map(|s| Item::new(&s.span, move |p| p.stmt(s)));
        let body = self.sequence(open, close, items.collect());
        cat!["{", nest(body), Doc::Line, "}"]
    }

    fn stmt(&mut self, s: &Stmt) -> Doc {
        let (head, e) = match &s.kind {
            StmtKind::Expr(e) => return self.expr_on(e, true),
            StmtKind::Bind {
                name,
                secret,
                ty,
                value,
            } => {
                let mark = if *secret { "!!" } else { "" };
                (cat![format!("{name}{mark}"), self.annotation(ty)], value)
            }
            StmtKind::Function(name, l) => {
                let type_params = self.type_params(&l.type_params);
                let params = self.params(start_of(&s.span), &l.params);
                let result = self.annotation(&l.result);
                (cat![&**name, type_params, params, result], &l.body)
            }
        };
        self.join_after(head, "=", start_of(&e.span), |p, flat| p.expr_on(e, flat))
    }
}

/// Comments after something that ends at `from`, each with the space the
/// source has before it, so that a column of them stays one. `taken` is
/// how much of the first space a separator took.
fn trailing_comments(mut from: Pos, comments: &[Comment], mut taken: usize) -> Vec<Doc> {
    let mut out = Vec::new();
    for c in comments {
        let gap = c.start.column.saturating_sub(from.column) as usize;
        out.push(text(" ".repeat(gap.saturating_sub(taken).max(1))));
        out.push(c.doc());
        from = c.end;
        taken = 0;
    }
    out
}

/// Where the heads of an arm end.
fn head_end(arm: &CaseArm) -> Pos {
    match &arm.heads {
        None => start_of(&arm.span),
        Some(CaseHeads::Values(es)) => es.last().map_or(ORIGIN, |e| end_of(&e.span)),
        Some(CaseHeads::Types(ts)) => ts.last().map_or(ORIGIN, |t| end_of(&t.span)),
    }
}
