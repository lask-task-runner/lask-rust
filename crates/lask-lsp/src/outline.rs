//! Document symbols: the outline of the top-level declarations of a
//! module, a class and an instance with their methods.

use lask_check::elaborate::CoreProgram;
use lask_compile::editor::EditorCache;
use lask_syntax::ast::{Decl, DeclKind, ExprKind};
use lask_syntax::lexer::lex;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::text::quote_string;
use lask_syntax::token::{Name, Token};

use crate::document::Document;
use crate::navigation::name_span;
use crate::protocol::{DocumentSymbol, SymbolKind};

/// The outline of a document. One that does not parse has none.
pub fn document_symbols(cache: &mut EditorCache, doc: &Document) -> Vec<DocumentSymbol> {
    let partial = cache.compile_partial(&doc.path, doc.text);
    let Some(module) = &partial.module else {
        return vec![];
    };
    let outline = Outline {
        doc,
        tokens: lex(&doc.path, doc.text).unwrap_or_default(),
        core: partial.core,
    };
    let decls = module.decls.iter();
    decls.filter_map(|d| outline.declaration(d)).collect()
}

struct Outline<'a> {
    doc: &'a Document<'a>,
    tokens: Vec<Spanned<Token>>,
    core: Option<CoreProgram>,
}

impl Outline<'_> {
    fn declaration(&self, decl: &Decl) -> Option<DocumentSymbol> {
        use SymbolKind as Kind;
        let leaf = |name: &Name, kind, detail| self.named(name, kind, detail, &decl.span);
        Some(match &decl.kind {
            DeclKind::Function(f) => leaf(&f.name, Kind::Function, self.type_of(&f.name)),
            DeclKind::Value(v) => {
                let is_function = matches!(&*v.body.kind, ExprKind::Lambda(_));
                let kind = if is_function {
                    Kind::Function
                } else {
                    Kind::Variable
                };
                leaf(&v.name, kind, self.type_of(&v.name))
            }
            DeclKind::TypeAlias(name, _, ty) => leaf(name, Kind::Interface, Some(ty.to_string())),
            DeclKind::Access(name, _) => leaf(name, Kind::Constant, None),
            DeclKind::Class(class) => {
                let mut symbol = leaf(&class.name, Kind::Class, None);
                let methods = class.methods.iter().map(|m| {
                    let detail = self.type_of(&m.name.value);
                    self.symbol(&m.name.value, Kind::Method, detail, &m.span, &m.name.span)
                });
                symbol.children = methods.collect();
                symbol
            }
            DeclKind::Instance(instance) => {
                let qualifier = instance.qualifier.iter().map(|q| format!("{}.", q.value));
                let class = &instance.class;
                let name = format!(
                    "{}{}<{}>",
                    qualifier.collect::<String>(),
                    class.value,
                    instance.ty
                );
                let mut symbol = self.symbol(&name, Kind::Object, None, &decl.span, &class.span);
                let methods = instance.methods.iter().filter_map(|m| match &m.kind {
                    DeclKind::Function(f) => Some(self.named(&f.name, Kind::Method, None, &m.span)),
                    DeclKind::Value(v) => Some(self.named(&v.name, Kind::Method, None, &m.span)),
                    _ => None,
                });
                symbol.children = methods.collect();
                symbol
            }
            DeclKind::Command { words, .. } => {
                let quoted: Vec<String> = words.iter().map(|w| quote_string(&w.value)).collect();
                let name = format!("command {{ {} }}", quoted.join(", "));
                let span = words.first().map_or(&decl.span, |w| &w.span);
                self.symbol(&name, Kind::Event, None, &decl.span, span)
            }
            DeclKind::ImportNamespace(name, path) | DeclKind::ExportNamespace(name, path) => {
                leaf(name, Kind::Module, Some(quote_string(path)))
            }
            _ => return None,
        })
    }

    fn type_of(&self, name: &Name) -> Option<String> {
        let key = ((*self.doc.path).into(), name.clone());
        Some(self.core.as_ref()?.decls.get(&key)?.ty.to_string())
    }

    /// A symbol whose name is written somewhere in its span.
    fn named(
        &self,
        name: &str,
        kind: SymbolKind,
        detail: Option<String>,
        span: &Span,
    ) -> DocumentSymbol {
        self.symbol(
            name,
            kind,
            detail,
            span,
            &name_span(&self.tokens, span, name),
        )
    }

    fn symbol(
        &self,
        name: &str,
        kind: SymbolKind,
        detail: Option<String>,
        span: &Span,
        name_span: &Span,
    ) -> DocumentSymbol {
        DocumentSymbol {
            // The protocol has no symbol without a name.
            name: if name.is_empty() { "_" } else { name }.into(),
            detail,
            kind,
            range: self.doc.lines.range(span),
            selection_range: self.doc.lines.range(name_span),
            children: vec![],
        }
    }
}
