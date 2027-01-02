//! Navigation: go to definition, find references and rename.
//!
//! All three stand on one question: what does the word at a position of a
//! module stand for. It is answered as the checker answers it (spec 7.2):
//! a local binding visible there first, then the scope of the module, and
//! a qualified name through the namespaces it is written with, one module
//! after the next. The answer is a [`Symbol`]: a definition is where the
//! symbol is declared, its references are the words of every module of the
//! program that stand for it, and a rename rewrites those that the project
//! owns.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use lask_check::builtins::is_unbindable;
use lask_check::elaborate::CoreProgram;
use lask_check::loader::{LoadedModule, ModulePath, Program};
use lask_check::paths::{is_in, join};
use lask_check::resolve::{Key, Scopes, TypeTarget, ValueTarget};
use lask_compile::editor::EditorCache;
use lask_syntax::ast::{DeclKind, ImportSpec};
use lask_syntax::lexer::lex;
use lask_syntax::scope::{Place, local_binding_sites, local_bindings_at};
use lask_syntax::span::{Pos, Span, Spanned};
use lask_syntax::token::{Name, Op, StrPart, Token};

use crate::document::{Document, Lines};
use crate::protocol::{Location, Position, Range, TextEdit, WorkspaceEdit, file_uri};

/// What a word stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Symbol {
    /// A top-level declaration: a value, a function, a type alias, an
    /// access constraint, a class or a method of one.
    Top(Key),
    /// A local binding, by its module and the span of its name.
    Local(ModulePath, Span),
    /// A namespace, by the module that binds it and its name there.
    Namespace(Key),
    /// A module, named by the path of an import.
    Module(ModulePath),
    /// A command word, by the module whose command declaration has it.
    Command(Key),
}

/// A place in a module, or nowhere in it, for the module itself.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    module: ModulePath,
    span: Span,
}

/// A word of a module, and what it stands for.
#[derive(Clone, Debug)]
struct Occurrence {
    at: Target,
    text: Name,
    symbol: Symbol,
}

/// The program a document belongs to, as navigation reads it.
pub struct Nav {
    pub program: Program,
    pub core: Option<CoreProgram>,
    scopes: Scopes,
    /// Of each module, read when it is first asked for: a program may have
    /// dependencies of megabytes, most of which no question touches.
    words: BTreeMap<ModulePath, OnceCell<Words>>,
}

struct Words {
    /// Each token, followed by those written inside it. That one of a
    /// string or a command is without them.
    tokens: Vec<Spanned<Token>>,
    /// The name of each local binding.
    sites: BTreeMap<Span, Name>,
}

impl Words {
    fn of(module: &LoadedModule) -> Words {
        let mut tokens = Vec::new();
        for token in lex(&module.path, &module.source).unwrap_or_default() {
            flatten(token, &mut tokens);
        }
        let sites = local_binding_sites(&module.module).into_iter();
        let sites = sites.map(|(name, span)| (name_span(&tokens, &span, &name), name));
        Words {
            sites: sites.collect(),
            tokens,
        }
    }
}

/// A token, then the tokens of the environment of a command and of the
/// holes of a string or a command. Their order is that of the source.
fn flatten(token: Spanned<Token>, out: &mut Vec<Spanned<Token>>) {
    let (env, parts) = match token.value {
        Token::Str(parts) => (None, parts),
        Token::Command(command) => (command.env, command.parts),
        _ => return out.push(token),
    };
    out.push(Spanned::new(token.span, Token::Str(vec![])));
    let holes = parts.into_iter().filter_map(|p| match p {
        StrPart::Interp(tokens) | StrPart::RawInterp(tokens) => Some(tokens),
        StrPart::Chunk(..) => None,
    });
    for nested in env.into_iter().chain(holes).flatten() {
        flatten(nested, out);
    }
}

fn name_of(token: &Token) -> Option<&Name> {
    match token {
        Token::LowerId(n) | Token::UpperId(n) => Some(n),
        _ => None,
    }
}

/// Where a declaration or a binding writes its name: the first time in its
/// span, past any marker or keyword before it.
pub fn name_span(tokens: &[Spanned<Token>], span: &Span, name: &str) -> Span {
    let from = tokens.partition_point(|t| t.span.start() < span.start());
    let inside = tokens[from..]
        .iter()
        .take_while(|t| t.span.start() < span.end());
    let mut inside = inside.filter(|t| span.contains(&t.span));
    let found = inside.find(|t| name_of(&t.value).is_some_and(|n| **n == *name));
    found.map_or(span, |t| &t.span).clone()
}

impl Nav {
    pub fn load(cache: &mut EditorCache, doc: &Document) -> Option<Nav> {
        let partial = cache.compile_partial(&doc.path, doc.text);
        let program = partial.program?;
        let words = program.modules.keys();
        Some(Nav {
            words: words.map(|m| (m.clone(), OnceCell::new())).collect(),
            core: partial.core,
            scopes: partial.scopes,
            program,
        })
    }

    fn words(&self, module: &LoadedModule) -> &Words {
        self.words[&module.path].get_or_init(|| Words::of(module))
    }

    /// What the word at a position stands for.
    pub fn symbol_at(&self, doc: &Document, pos: Pos) -> Option<Symbol> {
        self.occurrence_at(doc, pos).map(|o| o.symbol)
    }

    /// The word under the cursor, or the name that ends right at it, as
    /// when the cursor is just past a name.
    fn occurrence_at(&self, doc: &Document, pos: Pos) -> Option<Occurrence> {
        let module = self.program.modules.get(&*doc.path)?;
        let covers = |span: &Span| doc.place(pos).is_in(span);
        let ends = |span: &Span| span.end() == Some(pos);
        let mut commands = self.command_words(module).into_iter();
        let command = commands.find(|o| covers(&o.at.span) || ends(&o.at.span));
        let tokens = &self.words(module).tokens;
        let first = |wanted: &dyn Fn(&Spanned<Token>) -> bool| {
            let found = (0..tokens.len()).filter(|&i| wanted(&tokens[i]));
            found.filter_map(|i| self.resolve(module, i)).next()
        };
        let named = |t: &Spanned<Token>| name_of(&t.value).is_some();
        command
            .or_else(|| first(&|t| named(t) && covers(&t.span)))
            .or_else(|| first(&|t| named(t) && ends(&t.span)))
            .or_else(|| first(&|t| covers(&t.span)))
    }

    /// What a token of a module stands for, if anything.
    fn resolve(&self, module: &LoadedModule, at: usize) -> Option<Occurrence> {
        let token = &self.words(module).tokens[at];
        let (text, symbol) = match &token.value {
            Token::Str(_) | Token::RawString(_) => {
                let (_, path) = import_around(module, &token.span)?;
                let imported = module.imports.get(path)?;
                ("".into(), Symbol::Module(imported.clone()))
            }
            value => {
                let name = name_of(value)?;
                (name.clone(), self.resolve_name(module, at, name)?)
            }
        };
        let at = Target {
            module: module.path.clone(),
            span: token.span.clone(),
        };
        Some(Occurrence { at, text, symbol })
    }

    fn resolve_name(&self, module: &LoadedModule, at: usize, name: &Name) -> Option<Symbol> {
        let words = self.words(module);
        let span = &words.tokens[at].span;
        if words.sites.get(span) == Some(name) {
            return Some(Symbol::Local(module.path.clone(), span.clone()));
        }
        let dotted = words.tokens.get(at + 1).map(|t| &t.value) == Some(&Token::Dot);
        // The name an import writes is that of the module it comes from,
        // and so is the name it is bound to here.
        if let Some((decl, path)) = import_around(module, span) {
            if let DeclKind::ImportNamespace(..) | DeclKind::ExportNamespace(..) = decl {
                return Some(Symbol::Namespace((module.path.clone(), name.clone())));
            }
            let imported = module.imports.get(path);
            let there = imported.and_then(|m| self.in_scope(m, name, dotted));
            return there.or_else(|| self.in_scope(&module.path, name, dotted));
        }
        let local = |name: &Name| {
            let place = Place {
                file: &module.path,
                pos: span.start()?,
            };
            let bindings = local_bindings_at(&module.module, place);
            let (_, binding) = bindings.into_iter().find(|(n, _)| n == name)?;
            let site = name_span(&words.tokens, &binding, name);
            Some(Symbol::Local(module.path.clone(), site))
        };
        let qualifiers = qualifiers(&words.tokens[..at]);
        if let Some(first) = qualifiers.first() {
            // A local binding is no namespace.
            if local(first).is_some() {
                return None;
            }
            let mut key = &module.path;
            for q in &qualifiers {
                key = self.scopes.get(key)?.namespaces.get(q)?;
            }
            return self.in_scope(key, name, dotted);
        }
        if is_key(&words.tokens, at) {
            return None;
        }
        local(name).or_else(|| self.in_scope(&module.path, name, dotted))
    }

    /// What a name is in the scope of a module. One before a dot is a
    /// namespace when it can be.
    fn in_scope(&self, module: &ModulePath, name: &Name, dotted: bool) -> Option<Symbol> {
        let scope = self.scopes.get(module)?;
        let namespace = scope.namespaces.contains_key(name);
        let namespace = namespace.then(|| Symbol::Namespace((module.clone(), name.clone())));
        if dotted && namespace.is_some() {
            return namespace;
        }
        if let Some(ValueTarget::TopLevel(key)) = scope.values.get(name) {
            return Some(Symbol::Top(key.clone()));
        }
        if let Some(TypeTarget::Alias(key)) = scope.types.get(name) {
            return Some(Symbol::Top(key.clone()));
        }
        namespace
    }

    /// The command words of a module: those that gave a command its
    /// environment (spec 10.9), and those that a command declaration or an
    /// import of command words writes.
    fn command_words(&self, module: &LoadedModule) -> Vec<Occurrence> {
        let uses = self.core.iter().flat_map(|c| &c.command_uses);
        let used = uses.flat_map(|u| &u.words);
        let used = used.filter(|w| w.span.file() == Some(&module.path));
        let written = module.module.decls.iter().flat_map(|d| match &d.kind {
            DeclKind::Command { words, .. }
            | DeclKind::ImportCommands(words, _)
            | DeclKind::ExportCommandsFrom(words, _) => &words[..],
            _ => &[],
        });
        let found = used.chain(written).filter_map(|word| {
            let declarer = self.command_declarer(&module.path, &word.value, &mut vec![])?;
            Some(Occurrence {
                at: Target {
                    module: module.path.clone(),
                    span: word.span.clone(),
                },
                text: word.value.clone(),
                symbol: Symbol::Command((declarer, word.value.clone())),
            })
        });
        found.collect()
    }

    /// The module whose command declaration has a word, followed from a
    /// module through the imports that bring it there.
    fn command_declarer(
        &self,
        key: &ModulePath,
        word: &Name,
        seen: &mut Vec<ModulePath>,
    ) -> Option<ModulePath> {
        if seen.contains(key) {
            return None;
        }
        seen.push(key.clone());
        let module = self.program.modules.get(key)?;
        let decls = || module.module.decls.iter().map(|d| &d.kind);
        let has = |words: &[Spanned<Name>]| words.iter().any(|w| w.value == *word);
        if decls().any(|d| matches!(d, DeclKind::Command { words, .. } if has(words))) {
            return Some(key.clone());
        }
        decls().find_map(|d| match d {
            DeclKind::ImportCommands(words, path) | DeclKind::ExportCommandsFrom(words, path)
                if has(words) =>
            {
                self.command_declarer(module.imports.get(path)?, word, seen)
            }
            _ => None,
        })
    }

    /// Where a symbol is declared. A namespace is where its module is.
    fn declaration(&self, symbol: &Symbol) -> Option<Target> {
        let of_module = |module: &ModulePath| Target {
            module: module.clone(),
            span: Span::NONE,
        };
        let span = match symbol {
            Symbol::Local(module, span) => {
                return Some(Target {
                    module: module.clone(),
                    span: span.clone(),
                });
            }
            Symbol::Module(module) => return Some(of_module(module)),
            Symbol::Namespace((module, name)) => {
                let scope = self.scopes.get(module)?;
                return scope.namespaces.get(name).map(of_module);
            }
            Symbol::Top((module, name)) => self.top_declaration(module, name)?,
            Symbol::Command((module, word)) => {
                let decls = &self.program.modules.get(module)?.module.decls;
                let words = decls.iter().flat_map(|d| match &d.kind {
                    DeclKind::Command { words, .. } => &words[..],
                    _ => &[],
                });
                let mut words = words.filter(|w| w.value == *word);
                words.next()?.span.clone()
            }
        };
        let (Symbol::Top((module, _)) | Symbol::Command((module, _))) = symbol else {
            unreachable!("the others are answered above");
        };
        Some(Target {
            module: module.clone(),
            span,
        })
    }

    /// The name of a top-level declaration where its module writes it.
    fn top_declaration(&self, module: &ModulePath, name: &Name) -> Option<Span> {
        let module = self.program.modules.get(module)?;
        let decls = &module.module.decls;
        let declared = decls.iter().find(|d| {
            let declares = match &d.kind {
                DeclKind::Value(v) => &v.name,
                DeclKind::Function(f) => &f.name,
                DeclKind::TypeAlias(n, ..) | DeclKind::Access(n, _) => n,
                DeclKind::Class(c) => &c.name,
                _ => return false,
            };
            declares == name
        });
        if let Some(decl) = declared {
            return Some(name_span(&self.words(module).tokens, &decl.span, name));
        }
        let methods = decls.iter().flat_map(|d| match &d.kind {
            DeclKind::Class(c) => &c.methods[..],
            _ => &[],
        });
        let mut methods = methods.filter(|m| m.name.value == *name);
        methods.next().map(|m| m.name.span.clone())
    }

    /// The words of the program that stand for a symbol, in the order of
    /// the modules and their sources.
    fn occurrences(&self, symbol: &Symbol) -> Vec<Occurrence> {
        let modules = || self.program.modules.values();
        let mut found: Vec<Occurrence> = match symbol {
            Symbol::Command(_) => modules().flat_map(|m| self.command_words(m)).collect(),
            Symbol::Module(_) => {
                let is_text = |t: &Token| matches!(t, Token::Str(_) | Token::RawString(_));
                modules().flat_map(|m| self.resolved(m, &is_text)).collect()
            }
            Symbol::Local(module, _) => {
                let name = self.symbol_name(symbol);
                let module = self.program.modules.get(module);
                let named = |t: &Token| name_of(t) == Some(&name);
                module.map_or(vec![], |m| self.resolved(m, &named))
            }
            Symbol::Top((_, name)) | Symbol::Namespace((_, name)) => modules()
                .filter(|m| m.source.contains(&**name))
                .flat_map(|m| {
                    // Also the names that the imports of the module give it.
                    let specs = m.module.decls.iter().flat_map(|d| match &d.kind {
                        DeclKind::ImportNamed(specs, _) | DeclKind::ExportFrom(specs, _) => {
                            &specs[..]
                        }
                        _ => &[],
                    });
                    let specs = specs.filter(|s| s.name == *name);
                    let names: BTreeSet<&Name> =
                        specs.map(ImportSpec::bound_name).chain([name]).collect();
                    self.resolved(m, &|t| name_of(t).is_some_and(|n| names.contains(n)))
                })
                .collect(),
        };
        found.retain(|o| o.symbol == *symbol);
        found
    }

    fn resolved(&self, module: &LoadedModule, wanted: &dyn Fn(&Token) -> bool) -> Vec<Occurrence> {
        let tokens = self.words(module).tokens.iter().enumerate();
        let tokens = tokens.filter(|(_, t)| wanted(&t.value));
        tokens
            .filter_map(|(i, _)| self.resolve(module, i))
            .collect()
    }

    fn symbol_name(&self, symbol: &Symbol) -> Name {
        match symbol {
            Symbol::Top((_, name)) | Symbol::Namespace((_, name)) | Symbol::Command((_, name)) => {
                name.clone()
            }
            Symbol::Module(_) => "".into(),
            Symbol::Local(module, span) => {
                let module = self.program.modules.get(module);
                let name = module.and_then(|m| self.words(m).sites.get(span));
                name.cloned().unwrap_or_default()
            }
        }
    }

    /// Where targets are, each once.
    fn locations(&self, targets: impl IntoIterator<Item = Target>) -> Vec<Location> {
        let mut lines: BTreeMap<ModulePath, Lines> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for target in targets {
            let lines = lines.entry(target.module.clone()).or_insert_with(|| {
                let module = self.program.modules.get(&target.module);
                Lines::of(module.map_or("", |m| &*m.source))
            });
            let range = lines.range(&target.span);
            if seen.insert((target.module.clone(), range)) {
                out.push(Location {
                    uri: file_uri(&target.module),
                    range,
                });
            }
        }
        out
    }

    /// The name that a rename of an occurrence would change, or why it
    /// cannot be renamed.
    fn renamable(&self, o: &Occurrence) -> Result<Name, String> {
        match &o.symbol {
            Symbol::Module(_) => return Err("A module is renamed by renaming its file.".into()),
            Symbol::Command(_) => {
                return Err(
                    "A command word names the program it runs, and cannot be renamed.".into(),
                );
            }
            Symbol::Local(module, span) if self.is_keyword(module, span) => {
                return Err("A keyword parameter is written by its callers and on the \
                            command line; it cannot be renamed here."
                    .into());
            }
            _ => {}
        }
        let old = self.symbol_name(&o.symbol);
        if o.text != old {
            return Err(format!(
                "'{}' is the name an import gives '{old}'; rename it there.",
                o.text
            ));
        }
        // A namespace is bound where it is imported, not in its module.
        let declared_in = match &o.symbol {
            Symbol::Namespace((module, _)) => Some(module.clone()),
            symbol => self.declaration(symbol).map(|t| t.module),
        };
        let absolute = |path: &str| join(&self.program.base, path);
        let cache = absolute(&self.program.cache_dir);
        if declared_in.is_some_and(|m| is_in(&absolute(&m), &cache)) {
            return Err(format!(
                "'{old}' is declared in a dependency, which is read-only."
            ));
        }
        Ok(old)
    }

    /// Whether a local binding is a parameter written `--name`.
    fn is_keyword(&self, module: &ModulePath, span: &Span) -> bool {
        let Some(module) = self.program.modules.get(module) else {
            return false;
        };
        let tokens = &self.words(module).tokens;
        tokens
            .windows(2)
            .any(|w| w[0].value == Token::DashDash && w[1].span == *span)
    }

    /// Why a rename would make a name mean something else, if it would:
    /// the new name may be taken in a module that writes it, or a local
    /// binding of one of the two names may take a word from what it stands
    /// for.
    fn collision(&self, symbol: &Symbol, new: &Name, sites: &[Occurrence]) -> Option<String> {
        let at = |span: &Span| match &span.0 {
            Some(r) => format!("{}:{}:{}", r.file, r.start.line, r.start.column),
            None => "?".into(),
        };
        // The local bindings of a name that a word would be taken for.
        let bindings = |module: &LoadedModule, span: &Span, name: &Name| -> Vec<Symbol> {
            let Some(pos) = span.start() else {
                return vec![];
            };
            let place = Place {
                file: &module.path,
                pos,
            };
            let bindings = local_bindings_at(&module.module, place).into_iter();
            let tokens = &self.words(module).tokens;
            bindings
                .filter(|(n, _)| n == name)
                .map(|(n, s)| Symbol::Local(module.path.clone(), name_span(tokens, &s, &n)))
                .collect()
        };
        if !matches!(symbol, Symbol::Local(..)) {
            for site in sites {
                let scope = self.scopes.get(&site.at.module)?;
                if scope.values.contains_key(new)
                    || scope.types.contains_key(new)
                    || scope.namespaces.contains_key(new)
                {
                    return Some(format!(
                        "E-NAME-DUPLICATE: '{new}' is already a name in {}.",
                        site.at.module
                    ));
                }
            }
        }
        for site in sites {
            let module = self.program.modules.get(&site.at.module)?;
            if bindings(module, &site.at.span, new)
                .iter()
                .any(|b| b != symbol)
            {
                return Some(format!(
                    "'{new}' is a local binding at {}, which would take this name.",
                    at(&site.at.span)
                ));
            }
        }
        let Symbol::Local(module, _) = symbol else {
            return None;
        };
        let module = self.program.modules.get(module)?;
        let old = self.symbol_name(symbol);
        let taken = self.resolved(module, &|t| name_of(t) == Some(new));
        let taken = taken
            .iter()
            .find(|o| o.symbol != *symbol && bindings(module, &o.at.span, &old).contains(symbol))?;
        Some(format!(
            "'{new}' at {} would then stand for the renamed binding.",
            at(&taken.at.span)
        ))
    }
}

/// The import or re-export that a span is in, with the path it names.
fn import_around<'m>(module: &'m LoadedModule, span: &Span) -> Option<(&'m DeclKind, &'m Name)> {
    let decls = module.module.decls.iter();
    decls
        .filter(|d| d.span.contains(span))
        .find_map(|d| Some((&d.kind, d.kind.imported_path()?)))
}

/// The namespaces that a name after these tokens is qualified with, the
/// outermost first: `a.b.`, with nothing between.
fn qualifiers(mut before: &[Spanned<Token>]) -> Vec<Name> {
    let mut out = Vec::new();
    while let [rest @ .., name, dot] = before
        && let Token::LowerId(n) = &name.value
        && dot.value == Token::Dot
        && name.span.end() == dot.span.start()
    {
        out.insert(0, n.clone());
        before = rest;
    }
    out
}

/// Whether a name is the key of a record or of the field of a type, a
/// keyword argument, or an option of an environment: words that name no
/// binding.
fn is_key(tokens: &[Spanned<Token>], at: usize) -> bool {
    let Some(before) = at.checked_sub(1).map(|i| &tokens[i].value) else {
        return false;
    };
    let after = |n: usize| tokens.get(at + n).map(|t| &t.value);
    let field = match after(1) {
        Some(Token::Colon) => true,
        Some(Token::Question) => after(2) == Some(&Token::Colon),
        Some(Token::Assign) => return matches!(before, Token::LParen | Token::Comma),
        _ => false,
    };
    field
        && matches!(
            before,
            Token::LBrace | Token::Comma | Token::Newline | Token::Op(Op::Lt)
        )
}

/// Where the name at a position is declared, in the document or in any
/// module that the program loads.
pub fn definitions(cache: &mut EditorCache, doc: &Document, at: Position) -> Vec<Location> {
    let found = Nav::load(cache, doc).and_then(|nav| {
        let symbol = nav.symbol_at(doc, doc.lines.pos(at))?;
        Some(nav.locations(nav.declaration(&symbol)))
    });
    found.unwrap_or_default()
}

/// Every place of the program that refers to what is at a position, with
/// its declaration first when asked for.
pub fn references(
    cache: &mut EditorCache,
    doc: &Document,
    at: Position,
    with_declaration: bool,
) -> Vec<Location> {
    let Some(nav) = Nav::load(cache, doc) else {
        return vec![];
    };
    let Some(symbol) = nav.symbol_at(doc, doc.lines.pos(at)) else {
        return vec![];
    };
    let declaration = nav.declaration(&symbol);
    let occurrences = nav.occurrences(&symbol).into_iter().map(|o| o.at);
    let others = occurrences.filter(|t| Some(t) != declaration.as_ref());
    let first = declaration.clone().filter(|_| with_declaration);
    nav.locations(first.into_iter().chain(others))
}

const NOT_LOADED: &str = "The document does not load.";
const NO_NAME: &str = "There is no name here.";

/// The range that a rename at a position rewrites, with the name there: a
/// local binding, a namespace, or a declaration of the project's own.
///
/// # Errors
/// Why nothing there can be renamed.
pub fn prepare_rename(
    cache: &mut EditorCache,
    doc: &Document,
    at: Position,
) -> Result<(Range, Name), String> {
    let nav = Nav::load(cache, doc).ok_or(NOT_LOADED)?;
    let found = nav.occurrence_at(doc, doc.lines.pos(at)).ok_or(NO_NAME)?;
    nav.renamable(&found)?;
    Ok((doc.lines.range(&found.at.span), found.text))
}

/// The edits that rename what is at a position: of every word that stands
/// for it under its own name, in each module that writes one.
///
/// # Errors
/// Why it is refused: nothing there can be renamed, the new name is not
/// one of the same kind, or it would collide with another.
pub fn rename(
    cache: &mut EditorCache,
    doc: &Document,
    at: Position,
    new: &str,
) -> Result<WorkspaceEdit, String> {
    let nav = Nav::load(cache, doc).ok_or(NOT_LOADED)?;
    let found = nav.occurrence_at(doc, doc.lines.pos(at)).ok_or(NO_NAME)?;
    let old = nav.renamable(&found)?;
    let new: Name = new.into();
    check_kind(&old, &new)?;
    let symbol = found.symbol;
    let mut sites = nav.occurrences(&symbol);
    sites.retain(|o| o.text == old);
    // The declaration of a namespace is its module, and not a word.
    if !matches!(symbol, Symbol::Namespace(_))
        && let Some(at) = nav.declaration(&symbol)
        && !sites.iter().any(|o| o.at == at)
    {
        sites.push(Occurrence {
            at,
            text: old,
            symbol: symbol.clone(),
        });
    }
    if let Some(problem) = nav.collision(&symbol, &new, &sites) {
        return Err(problem);
    }
    let mut edits: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
    for Location { uri, range } in nav.locations(sites.into_iter().map(|o| o.at)) {
        let new_text = new.to_string();
        let edit = TextEdit { range, new_text };
        edits.entry(uri).or_default().push(edit);
    }
    Ok(WorkspaceEdit(edits.into_iter().collect()))
}

/// A new name is to be of the kind of the old one: a lower-case identifier
/// for a value, an upper-case one for a type or an access constraint, and
/// neither a keyword nor a reserved identifier.
fn check_kind(old: &str, new: &str) -> Result<(), String> {
    let is_upper = |name: &str| match lex("rename", name).as_deref() {
        Ok([t]) => match t.value {
            Token::LowerId(_) => Some(false),
            Token::UpperId(_) => Some(true),
            _ => None,
        },
        _ => None,
    };
    if is_upper(new).is_some() && is_upper(new) == is_upper(old) && !is_unbindable(new) {
        return Ok(());
    }
    Err(format!("'{new}' is not a name that can stand for '{old}'."))
}
