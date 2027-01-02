//! Completion: what may be written next.
//!
//! The source is half-written whenever it is asked for, so what is being
//! written is replaced by something that parses before it is compiled.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_check::builtins;
use lask_check::command_schema::{Offer, OfferKind};
use lask_check::elaborate::{IMAGE_OPTIONS, read_field_type, run_options};
use lask_check::loader::ModulePath;
use lask_check::resolve::{GlobalScope, Key, Publics, TypeTarget, ValueTarget, namespace_member};
use lask_compile::editor::EditorCache;
use lask_compile::program::Partial;
use lask_compile::within;
use lask_syntax::ast::{
    BUILTIN_TYPE_NAMES, DeclKind, Expr, ExprKind, Module, Param, ParamKind, TextPart,
};
use lask_syntax::lexer::lex;
use lask_syntax::scope::{enclosing_call, locals_at};
use lask_syntax::shell::read_shell;
use lask_syntax::span::{Pos, Span, Spanned};
use lask_syntax::token::{Keyword, Name, Op, Token};
use lask_syntax::types::Type;

use crate::context::{Context, Fields, context_at};
use crate::document::{Document, chars};
use crate::hover::size;
use crate::protocol::{CompletionItem, CompletionKind, Position, Range, TextEdit};

/// What may be written at a position: the options, subcommands and values
/// of a command in a command string that has a schema, and otherwise the
/// names and words of the language.
pub fn completion(cache: &mut EditorCache, doc: &Document, at: Position) -> Vec<CompletionItem> {
    let pos = doc.lines.pos(at);
    in_command(cache, doc, pos).unwrap_or_else(|| in_language(cache, doc, pos))
}

/// The same for a request that the editor makes on its own, when a trigger
/// character is typed. A space is typed everywhere, and brings only what a
/// command offers: every name after each space would be in the way.
pub fn triggered_completion(
    cache: &mut EditorCache,
    doc: &Document,
    at: Position,
    trigger: Option<&str>,
) -> Vec<CompletionItem> {
    if trigger == Some(" ") {
        in_command(cache, doc, doc.lines.pos(at)).unwrap_or_default()
    } else {
        completion(cache, doc, at)
    }
}

/// The length of the longest end of a text made of such characters.
fn tail(text: &str, belongs: impl Fn(char) -> bool) -> u32 {
    text.chars().rev().take_while(|c| belongs(*c)).count() as u32
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The characters of a line before a column.
fn up_to(line: &str, column: u32) -> &str {
    chars(line, 0, column as usize - 1)
}

/// The characters of a line from a column on.
fn from(line: &str, column: u32) -> &str {
    &line[up_to(line, column).len()..]
}

// In a command string

/// Completion in a command that dispatch gives an environment and whose
/// word has a command schema (spec appendix A): the options and
/// subcommands that may come next, or the values of an option that awaits
/// one. None anywhere else, which is left to the language.
fn in_command(cache: &mut EditorCache, doc: &Document, pos: Pos) -> Option<Vec<CompletionItem>> {
    let line = doc.lines.get(pos.line);
    let before = up_to(line, pos.column);
    let length = before.chars().count() as u32;
    let word_at = length + 1 - tail(before, |c| c != ' ');
    let word = from(before, word_at);
    // The word being written becomes a hole, at which the reading of the
    // command stops (6.6): neither half a word nor an option that still
    // awaits its value keeps the rest from compiling.
    let held = doc.with_line(pos.line, |l| {
        format!("{}#!{{\"\"}}{}", up_to(l, word_at), from(l, pos.column))
    });
    let core = cache.compile_partial(&doc.path, &held).core?;
    let start = core.command_uses.iter().find_map(|u| {
        let start = u.span.start()?;
        let holds = u.env.is_some()
            && doc.is_of(&u.span)
            && start.line == pos.line
            && start.column < word_at;
        holds.then_some(start)
    })?;
    // After the `$` and its stream selector (6.6).
    let written = from(up_to(line, word_at), start.column + 1);
    let body = written.trim_start_matches(['1', '2', '*']);
    let skipped = written.chars().count() - body.chars().count();
    let body_at = Pos::new(pos.line, start.column + 1 + skipped as u32);
    let reading = read_shell(&command_parts(doc, body_at, body));
    let command = reading.commands.last()?;
    let name = &command.name;
    // The cursor is to be in that command, past its last word.
    let last = command.args.last().unwrap_or(name).span.end()?;
    let between = from(up_to(line, word_at), last.column);
    let follows = last.line == pos.line && last.column < word_at;
    if !follows || between.chars().any(|c| c != ' ') || !name.literal || !name.plain {
        return None;
    }
    let words = core.commands.get(&*doc.path)?;
    let schema = words.get(&*name.prefix)?.schema.as_ref()?;
    let (offers, edit_at) = match word.split_once('=') {
        Some((option, _)) if option.starts_with('-') => (
            schema.values_of(&name.prefix, &command.args, option),
            word_at + option.chars().count() as u32 + 1,
        ),
        _ => (schema.offers_after(&name.prefix, &command.args), word_at),
    };
    let range = Range {
        start: doc.lines.position(Pos::new(pos.line, edit_at)),
        end: doc.lines.position(pos),
    };
    Some(offers.into_iter().map(|o| offered(o, range)).collect())
}

fn offered(offer: Offer, range: Range) -> CompletionItem {
    CompletionItem {
        kind: match offer.kind {
            OfferKind::Option => CompletionKind::Property,
            OfferKind::Subcommand => CompletionKind::Keyword,
            OfferKind::Value => CompletionKind::Value,
        },
        detail: None,
        documentation: offer.description,
        sort_text: offer.text.to_string(),
        filter_text: Some(offer.text.clone()),
        insert_text: None,
        text_edit: Some(TextEdit {
            range,
            new_text: offer.text.to_string(),
        }),
        label: offer.text,
    }
}

/// The parts of a command string as its source has them, each hole up to
/// the brace that closes it.
fn command_parts(doc: &Document, start: Pos, text: &str) -> Vec<TextPart> {
    let file: Arc<str> = (*doc.path).into();
    let mut parts = Vec::new();
    let mut at = start;
    let mut rest = text;
    while !rest.is_empty() {
        let is_hole = rest.starts_with("#{") || rest.starts_with("#!{");
        let length = if is_hole {
            hole_length(rest)
        } else {
            // The backslash of an escaped hole is no part of the text, and
            // a chunk begins after it.
            rest = rest
                .strip_prefix('\\')
                .filter(|r| r.starts_with("#{") || r.starts_with("#!{"))
                .inspect(|_| at.column += 1)
                .unwrap_or(rest);
            let first = rest.chars().next().map_or(0, char::len_utf8);
            let next = ["#{", "#!{", "\\#{", "\\#!{"].into_iter();
            let next = next.filter_map(|o| Some(rest[first..].find(o)? + first));
            next.min().unwrap_or(rest.len())
        };
        let (part, after) = rest.split_at(length);
        let end = Pos::new(at.line, at.column + part.chars().count() as u32);
        let span = Span::between(&file, at, end);
        parts.push(if is_hole {
            let value = Expr::new(span, ExprKind::Var("_".into()));
            if part.starts_with("#!") {
                TextPart::Raw(value)
            } else {
                TextPart::Interp(value)
            }
        } else {
            TextPart::Chunk(span, part.into())
        });
        (at, rest) = (end, after);
    }
    parts
}

fn hole_length(text: &str) -> usize {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 1 => return i + 1,
            '}' => depth -= 1,
            _ => {}
        }
    }
    text.len()
}

// In the language

/// A candidate. Its rank is that of name resolution (spec 7.2), by which
/// the editor sorts it; what fits the place best comes first.
struct Candidate {
    label: Name,
    kind: CompletionKind,
    detail: Option<String>,
    /// What is written in place of the label.
    insert: Option<String>,
    rank: u8,
}

impl Candidate {
    fn new(label: impl Into<Name>, kind: CompletionKind, rank: u8) -> Candidate {
        Candidate {
            label: label.into(),
            kind,
            detail: None,
            insert: None,
            rank,
        }
    }

    /// A value or a function, with its type when that is known.
    fn value(label: impl Into<Name>, ty: Option<&Type>, rank: u8) -> Candidate {
        let kind = match ty {
            Some(Type::Fun(..)) => CompletionKind::Function,
            _ => CompletionKind::Variable,
        };
        Candidate {
            detail: ty.map(Type::to_string),
            ..Candidate::new(label, kind, rank)
        }
    }

    /// The name of something given a value, with what stands between.
    fn field(name: &str, kind: CompletionKind, separator: &str) -> Candidate {
        Candidate {
            insert: Some(format!("{name}{separator}")),
            ..Candidate::new(name, kind, 0)
        }
    }
}

/// The words that are keywords only where the grammar puts them (spec
/// 3.3), and the literals.
const OTHER_WORDS: &[&str] = &[
    "true", "false", "null", "access", "class", "instance", "on", "schema", "where", "within",
];

/// Completion of the language itself, by what may be written at the
/// position: an annotation offers types, `within` the access constraints,
/// and the braces of an environment or a constraint their fields.
///
/// What is offered does not depend on how much of a word is written: an
/// editor matches it in its own way, and keeps one answer for the whole
/// word.
fn in_language(cache: &mut EditorCache, doc: &Document, pos: Pos) -> Vec<CompletionItem> {
    let line = doc.lines.get(pos.line);
    let before = up_to(line, pos.column);
    let start = Pos::new(pos.line, pos.column - tail(before, is_name_char));
    let tokens = lex(&doc.path, doc.text).ok();
    let context = context_at(doc, tokens.as_deref(), start);
    // What the word being written is replaced by while it is compiled.
    let placeholder = match context {
        Context::Type | Context::CaseHead => "Any",
        // A constraint keeps the declaration whole.
        Context::Within => "{}",
        Context::Expr | Context::Fields(..) => "_",
    };
    let mut compile = |from: u32, placeholder: &str, to: u32| {
        let held = doc.with_line(pos.line, |l| {
            format!("{}{placeholder}{}", up_to(l, from), self::from(l, to))
        });
        cache.compile_partial(&doc.path, &held)
    };
    let scope = |partial| Scope {
        doc,
        start,
        partial,
    };
    let receiver = up_to(line, start.column).strip_suffix('.');
    let candidates = if let Some(receiver) = receiver {
        let dot = start.column - 1;
        let qualifier = tail(receiver, is_name_char);
        // The dot is left out with the name after it, so that what is
        // before it keeps its own type. A namespace is neither a type nor
        // a constraint, and is replaced as well.
        let partial = match context {
            Context::Type | Context::Within => compile(dot - qualifier, placeholder, pos.column),
            _ => compile(dot, "", pos.column),
        };
        let chain = up_to(receiver, dot - qualifier);
        if qualifier == 0 || chain.ends_with(['.', ')', ']']) {
            // No single name to look up: nothing is better than a guess.
            vec![]
        } else {
            let qualifier = from(receiver, dot - qualifier).into();
            scope(partial).members(&context, &qualifier, Pos::new(pos.line, dot - 1))
        }
    } else if let Context::Fields(fields, seen) = &context {
        fixed_fields(*fields, seen)
    } else {
        let mut partial = compile(start.column, placeholder, pos.column);
        if partial.program.is_none() && partial.module.is_none() {
            // Half a declaration, say. Without its line the rest of the
            // source can still be read.
            let trivial = format!("{}_ = null", " ".repeat(start.column as usize - 1));
            partial = compile(1, &trivial, line.chars().count() as u32 + 1);
        }
        let scope = scope(partial);
        match context {
            Context::Type => scope.types(),
            Context::CaseHead => {
                let mut types = scope.types();
                types.push(Candidate::new("else", CompletionKind::Keyword, 6));
                types
            }
            Context::Within => scope.constraints(),
            _ => scope.values(tokens.as_deref().unwrap_or_default()),
        }
    };
    items(candidates)
}

/// Each name once, as it is reached nearest.
fn items(candidates: Vec<Candidate>) -> Vec<CompletionItem> {
    let mut nearest: BTreeMap<Name, Candidate> = BTreeMap::new();
    for candidate in candidates {
        let known = nearest.get(&candidate.label);
        // The placeholder is a name of the source that was compiled.
        if &*candidate.label != "_" && known.is_none_or(|k| candidate.rank < k.rank) {
            nearest.insert(candidate.label.clone(), candidate);
        }
    }
    let items = nearest.into_values().map(|c| CompletionItem {
        sort_text: format!("{}-{}", c.rank, c.label),
        label: c.label,
        kind: c.kind,
        detail: c.detail,
        documentation: None,
        filter_text: None,
        insert_text: c.insert,
        text_edit: None,
    });
    items.collect()
}

/// The fields of a literal whose fields are fixed, without those already
/// written. The option of an image is a named argument.
fn fixed_fields(fields: Fields, seen: &[Name]) -> Vec<Candidate> {
    let (names, separator) = match fields {
        Fields::Access => (within::FIELD_NAMES.to_vec(), ": "),
        Fields::RunOptions => (run_options().into_iter().map(|(n, _)| n).collect(), ": "),
        Fields::ImageOptions => (IMAGE_OPTIONS.to_vec(), " = "),
    };
    let names = names.iter().filter(|n| !seen.iter().any(|s| **s == ***n));
    names
        .map(|n| Candidate::field(n, CompletionKind::Field, separator))
        .collect()
}

/// What is in scope at the word being written.
struct Scope<'a> {
    doc: &'a Document<'a>,
    /// Where the word starts.
    start: Pos,
    partial: Partial,
}

impl Scope<'_> {
    fn globals(&self) -> Option<&GlobalScope> {
        self.partial.scopes.get(&*self.doc.path)
    }

    fn module(&self, path: &ModulePath) -> Option<&Module> {
        if **path == *self.doc.path {
            return self.partial.module.as_deref();
        }
        let program = self.partial.program.as_ref()?;
        Some(&program.modules.get(path)?.module)
    }

    fn type_of(&self, key: &Key) -> Option<&Type> {
        Some(&self.partial.core.as_ref()?.decls.get(key)?.ty)
    }

    /// How near a declaration is: in the document, or imported.
    fn rank(&self, (module, _): &Key) -> u8 {
        if **module == *self.doc.path { 2 } else { 3 }
    }

    fn values(&self, tokens: &[Spanned<Token>]) -> Vec<Candidate> {
        let mut out = Vec::new();
        let builtin = |label: &str, name: &str| {
            let ty = builtins::scheme(name).map(|s| s.function_type());
            Candidate::value(label, ty.as_ref(), 5)
        };
        if let Some(module) = &self.partial.module {
            let locals = locals_at(module, self.doc.place(self.start)).into_iter();
            out.extend(locals.map(|n| Candidate::new(n, CompletionKind::Variable, 1)));
        }
        if let Some(scope) = self.globals() {
            out.extend(scope.values.iter().map(|(name, target)| match target {
                ValueTarget::TopLevel(key) => {
                    Candidate::value(name.clone(), self.type_of(key), self.rank(key))
                }
                ValueTarget::Builtin(b) => builtin(name, b),
            }));
            out.extend(namespaces(scope.namespaces.keys()));
        } else {
            let decls = self.partial.module.iter().flat_map(|m| &m.decls);
            let names = decls.filter_map(|d| match &d.kind {
                DeclKind::Value(v) => Some(&v.name),
                DeclKind::Function(f) => Some(&f.name),
                _ => None,
            });
            out.extend(names.map(|n| Candidate::new(n.clone(), CompletionKind::Function, 2)));
            out.extend(builtins::all().keys().map(|n| builtin(n, n)));
        }
        // Names that the lexer alone sees, for when neither the loader nor
        // the parser gets through the source.
        let written = names_in(tokens).into_iter();
        out.extend(written.map(|n| Candidate::new(n, CompletionKind::Function, 2)));
        let keywords = Keyword::ALL.iter().map(|k| k.text());
        let words = keywords.chain(OTHER_WORDS.iter().copied());
        out.extend(words.map(|w| Candidate::new(w, CompletionKind::Keyword, 6)));
        let keywords = self.call_keywords();
        let keywords = keywords.iter();
        out.extend(keywords.map(|n| Candidate::field(n, CompletionKind::Property, " = ")));
        out
    }

    /// The keyword parameters of the call being written, without those
    /// that it already binds.
    fn call_keywords(&self) -> Vec<Name> {
        let module = self.partial.module.as_ref();
        let call = module.and_then(|m| enclosing_call(m, self.doc.place(self.start)));
        let Some(call) = call else { return vec![] };
        let scope = self.globals();
        let of = |key: Option<Key>| key.map_or(vec![], |k| self.keywords_of(&k));
        let mut names = match &call.callee[..] {
            [name] => match scope.and_then(|s| s.values.get(name)) {
                Some(ValueTarget::TopLevel(key)) => of(Some(key.clone())),
                // The run options are its keyword parameters (spec 15.5).
                Some(ValueTarget::Builtin(b)) if &**b == "runnable" => {
                    run_options().into_iter().map(|(n, _)| n.into()).collect()
                }
                Some(ValueTarget::Builtin(_)) => vec![],
                None => of(Some(((*self.doc.path).into(), name.clone()))),
            },
            [namespace, name] => {
                let module = scope.and_then(|s| s.namespaces.get(namespace));
                of(module.map(|m| namespace_member(&self.partial.scopes, m, name)))
            }
            _ => vec![],
        };
        names.retain(|n| !call.keywords.contains(n));
        names
    }

    fn keywords_of(&self, (module, name): &Key) -> Vec<Name> {
        let decls = self.module(module).into_iter().flat_map(|m| &m.decls);
        let mut params = decls.filter_map(|d| match &d.kind {
            DeclKind::Function(f) if f.name == *name => Some(&f.params),
            DeclKind::Value(v) if v.name == *name => match &*v.body.kind {
                ExprKind::Lambda(l) => Some(&l.params),
                _ => None,
            },
            _ => None,
        });
        let is_keyword = |p: &&Param| matches!(p.kind, ParamKind::Keyword(_));
        let params = params.next().into_iter().flatten().filter(is_keyword);
        params.map(|p| p.name.clone()).collect()
    }

    /// What a name has after a dot: the public members of a namespace, or
    /// else the fields of a record.
    fn members(&self, context: &Context, name: &Name, last: Pos) -> Vec<Candidate> {
        let namespace = self.globals().and_then(|s| s.namespaces.get(name));
        let constraint = |n| Candidate::new(n, CompletionKind::Constant, 4);
        match context {
            Context::Within => {
                let names = namespace.map_or(vec![], |m| self.public_constraints(m));
                names.into_iter().map(constraint).collect()
            }
            Context::Type => {
                let publics = namespace.and_then(|m| self.publics(m));
                public_types(publics.as_ref()).collect()
            }
            _ => {
                let members = namespace.and_then(|m| Some((m, self.publics(m)?)));
                let Some((module, publics)) = members else {
                    return self.fields(last);
                };
                let values = publics.values.iter().map(|n| {
                    let key = namespace_member(&self.partial.scopes, module, n);
                    Candidate::value(n.clone(), self.type_of(&key), 4)
                });
                values.chain(public_types(Some(&publics))).collect()
            }
        }
    }

    fn publics(&self, module: &ModulePath) -> Option<Publics> {
        let program = self.partial.program.as_ref()?;
        Some(Publics::of(program.modules.get(module)?))
    }

    /// The fields of the record that the innermost expression at a
    /// position is.
    fn fields(&self, last: Pos) -> Vec<Candidate> {
        let found = self.partial.core.iter().flat_map(|c| &c.hover);
        let found = found.filter(|h| self.doc.place(last).is_in(&h.span));
        let Some(Type::Record(fields)) = found.min_by_key(|h| size(&h.span)).map(|h| &h.ty) else {
            return vec![];
        };
        let fields = fields.iter().map(|(name, field)| Candidate {
            // An optional field reads as `T | Null` (spec 6.8).
            detail: Some(read_field_type(field).to_string()),
            ..Candidate::new(name.clone(), CompletionKind::Field, 4)
        });
        fields.collect()
    }

    /// The types in scope, the type parameters of the declaration being
    /// written, the namespaces that may qualify a type, and the types of
    /// the grammar. An access constraint is not a type.
    fn types(&self) -> Vec<Candidate> {
        let interface = |n: &Name, rank| Candidate::new(n.clone(), CompletionKind::Interface, rank);
        let parameter = |n| Candidate::new(n, CompletionKind::TypeParameter, 1);
        let mut out: Vec<Candidate> = self.type_params().into_iter().map(parameter).collect();
        if let Some(scope) = self.globals() {
            let types = scope.types.iter().filter(|(_, t)| !self.is_constraint(t));
            out.extend(types.map(|(n, t)| interface(n, self.type_rank(t))));
            out.extend(namespaces(scope.namespaces.keys()));
        } else {
            let decls = self.partial.module.iter().flat_map(|m| &m.decls);
            out.extend(decls.filter_map(|d| match &d.kind {
                DeclKind::TypeAlias(name, ..) => Some(interface(name, 2)),
                _ => None,
            }));
        }
        let builtin = BUILTIN_TYPE_NAMES.iter();
        out.extend(builtin.map(|n| Candidate::new(*n, CompletionKind::Class, 5)));
        out
    }

    fn type_rank(&self, target: &TypeTarget) -> u8 {
        match target {
            TypeTarget::Alias(key) => self.rank(key),
            TypeTarget::Builtin(_) => 5,
        }
    }

    /// The type parameters of the declaration that is being written.
    fn type_params(&self) -> Vec<Name> {
        let decls = self.partial.module.iter().flat_map(|m| &m.decls);
        let params = decls.filter_map(|d| {
            let r = d.span.0.as_ref()?;
            if self.start < r.start || r.end < self.start {
                return None;
            }
            match &d.kind {
                DeclKind::Function(f) => Some(&f.type_params),
                DeclKind::TypeAlias(_, params, _) => Some(params),
                _ => None,
            }
        });
        params.flatten().map(|p| p.name.value.clone()).collect()
    }

    /// The access constraints in scope, and the namespaces that have one.
    fn constraints(&self) -> Vec<Candidate> {
        let constraint = |n: &Name, rank| Candidate::new(n.clone(), CompletionKind::Constant, rank);
        let Some(scope) = self.globals() else {
            let decls = self.partial.module.iter().flat_map(|m| &m.decls);
            let declared = decls.filter_map(|d| match &d.kind {
                DeclKind::Access(name, _) => Some(constraint(name, 2)),
                _ => None,
            });
            return declared.collect();
        };
        let named = scope.types.iter().filter(|(_, t)| self.is_constraint(t));
        let named = named.map(|(n, t)| constraint(n, self.type_rank(t)));
        let holders = scope.namespaces.iter();
        let holders = holders.filter(|(_, m)| !self.public_constraints(m).is_empty());
        named.chain(namespaces(holders.map(|(n, _)| n))).collect()
    }

    fn public_constraints(&self, module: &ModulePath) -> Vec<Name> {
        let types = self
            .publics(module)
            .map_or_else(Default::default, |p| p.types);
        let scope = self.partial.scopes.get(module);
        let target = |name: &Name| scope.and_then(|s| s.types.get(name));
        let is_one = |name: &Name| target(name).is_some_and(|t| self.is_constraint(t));
        types.into_iter().filter(is_one).collect()
    }

    fn is_constraint(&self, target: &TypeTarget) -> bool {
        let TypeTarget::Alias((module, name)) = target else {
            return false;
        };
        let mut decls = self.module(module).into_iter().flat_map(|m| &m.decls);
        decls.any(|d| matches!(&d.kind, DeclKind::Access(n, _) if n == name))
    }
}

fn namespaces<'n>(names: impl Iterator<Item = &'n Name>) -> impl Iterator<Item = Candidate> {
    names.map(|n| Candidate::new(n.clone(), CompletionKind::Module, 4))
}

fn public_types(publics: Option<&Publics>) -> impl Iterator<Item = Candidate> {
    let types = publics.into_iter().flat_map(|p| &p.types);
    types.map(|n| Candidate::new(n.clone(), CompletionKind::Interface, 4))
}

/// The top-level and imported names that the tokens of a source show. The
/// lexer accepts much that the parser does not, so that what is already
/// written is offered while the rest is half-written: a declaration is a
/// name before `(`, `=` or `:` that is at the start of a line or after a
/// marker of visibility.
fn names_in(tokens: &[Spanned<Token>]) -> Vec<Name> {
    let name = |t: &Token| match t {
        Token::LowerId(n) | Token::UpperId(n) => Some(n.clone()),
        _ => None,
    };
    let marker = |t: &Token| matches!(t, Token::Kw(Keyword::Export | Keyword::Internal));
    let mut out = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1).map(|t| &t.value);
        let declares = matches!(next, Some(Token::LParen | Token::Assign | Token::Colon))
            && (token.span.start().is_some_and(|s| s.column == 1)
                || i > 0 && marker(&tokens[i - 1].value));
        if declares {
            out.extend(name(&token.value));
        }
        if let Token::Kw(Keyword::Import | Keyword::Export) = token.value {
            out.extend(imported_names(&tokens[i + 1..]));
        }
    }
    out
}

/// The names that an import or a re-export binds, from the tokens after
/// its keyword: `* as m`, or `{ a, b as c }`.
fn imported_names(tokens: &[Spanned<Token>]) -> Vec<Name> {
    let values: Vec<&Token> = tokens
        .iter()
        .map(|t| &t.value)
        .filter(|t| **t != Token::Newline)
        // What is not closed yet ends where a declaration begins.
        .take_while(|t| {
            !matches!(
                t,
                Token::RBrace
                    | Token::Kw(Keyword::From)
                    | Token::LParen
                    | Token::Assign
                    | Token::Colon
            )
        })
        .collect();
    let bound = |spec: &[&Token]| match spec {
        [
            _,
            Token::Kw(Keyword::As),
            Token::LowerId(n) | Token::UpperId(n),
            ..,
        ]
        | [Token::LowerId(n) | Token::UpperId(n), ..] => Some(n.clone()),
        _ => None,
    };
    match &values[..] {
        [Token::Op(Op::Mul), ..] => bound(&values).into_iter().collect(),
        [Token::LBrace, specs @ ..] => specs
            .split(|t| **t == Token::Comma)
            .filter_map(bound)
            .collect(),
        _ => vec![],
    }
}
