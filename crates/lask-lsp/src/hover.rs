//! Hover: the type of the name under the cursor, with the comments above
//! its declaration.

use lask_check::builtins;
use lask_check::core::refined_type;
use lask_check::elaborate::HoverInfo;
use lask_check::resolve::Key;
use lask_compile::confirm::{describe_rule, rule_for};
use lask_compile::editor::EditorCache;
use lask_compile::program::Compiled;
use lask_syntax::ast::{DeclKind, render_type_params};
use lask_syntax::doc::block_above;
use lask_syntax::lexer::lex;
use lask_syntax::span::{Pos, Span, Spanned};
use lask_syntax::token::{Keyword, Name, Token};
use lask_syntax::types::Type;

use crate::document::Document;
use crate::protocol::{Hover, Position};

/// What is known of a position of a document that checks: of a word of a
/// command that has a schema, of a name that is used there, or of the name
/// of a declaration.
pub fn hover(cache: &mut EditorCache, doc: &Document, at: Position) -> Option<Hover> {
    let compiled = cache.compile(&doc.path, doc.text).ok()?;
    let page = Page {
        doc,
        pos: doc.lines.pos(at),
        compiled,
    };
    let (span, contents) = page.schema_word().or_else(|| {
        let names = page.compiled.core.hover.iter();
        let names = names.filter(|h| page.is_at(&h.span));
        match names.min_by_key(|h| size(&h.span)) {
            Some(name) => Some((name.span.clone(), page.name(name))),
            None => page.declaration_name(),
        }
    })?;
    Some(Hover {
        contents,
        range: doc.lines.range(&span),
    })
}

/// How much a span covers, to find the innermost.
pub fn size(span: &Span) -> (u32, i64) {
    span.0.as_ref().map_or((u32::MAX, i64::MAX), |r| {
        let columns = i64::from(r.end.column) - i64::from(r.start.column);
        (r.end.line - r.start.line, columns)
    })
}

/// The body of a hover, in Markdown: a name with its type, then its
/// documentation.
///
/// ```
/// use lask_lsp::hover::markdown;
/// assert_eq!(markdown("x", "Number", None), "```lask\nx: Number\n```");
/// assert_eq!(
///     markdown("x", "Number", Some("The answer.")),
///     "```lask\nx: Number\n```\n\n---\n\nThe answer."
/// );
/// ```
pub fn markdown(name: &str, ty: &str, documentation: Option<&str>) -> String {
    let mut out = format!("```lask\n{name}: {ty}\n```");
    if let Some(text) = documentation {
        out.push_str("\n\n---\n\n");
        out.push_str(text);
    }
    out
}

struct Page<'a> {
    doc: &'a Document<'a>,
    pos: Pos,
    compiled: Compiled,
}

impl Page<'_> {
    fn is_at(&self, span: &Span) -> bool {
        self.doc.place(self.pos).is_in(span)
    }

    /// A word of a command that is checked against a command schema (spec
    /// appendix A): the command, option, value or subcommand that it is,
    /// with what the schema says of it.
    fn schema_word(&self) -> Option<(Span, String)> {
        let uses = || self.compiled.core.schema_uses.iter();
        if let Some(u) = uses().find(|u| self.is_at(&u.command.name.span)) {
            let mut text = format!("`{}` — command", u.word);
            if let Some(description) = u.schema.description() {
                text.push_str(&format!("\n\n{description}"));
            }
            return Some((u.command.name.span.clone(), text));
        }
        uses().find_map(|u| {
            let walk = u.schema.walk(&u.word, &u.command.args);
            let (word, role) = walk.roles.iter().find(|(w, _)| self.is_at(&w.span))?;
            Some((word.span.clone(), u.schema.describe(&u.word, role)))
        })
    }

    fn name(&self, name: &HoverInfo) -> String {
        if let Some(builtin) = &name.builtin {
            let shown = format!("{}{}", name.name, builtin_params(builtin, &name.ty));
            let found = builtins::all().get(&**builtin);
            let text = found.map(|b| b.documentation());
            return markdown(&shown, &name.ty.to_string(), text.as_deref());
        }
        let decl = name.decl.as_ref();
        let params = decl.and_then(|key| self.type_params(key));
        let shown = format!("{}{}", name.name, params.unwrap_or_default());
        // A refined type is shown with its predicates as written (4.7).
        let ty = refined_type(&name.ty, name.contract.as_deref());
        markdown(
            &shown,
            &ty,
            decl.and_then(|k| self.documentation(k)).as_deref(),
        )
    }

    /// The name of a declaration where it is declared, which is no use of
    /// it: at the start of a line, past a marker of visibility. Any other
    /// word that is the same, as a key of a record, is not it.
    fn declaration_name(&self) -> Option<(Span, String)> {
        let tokens = lex(&self.doc.path, self.doc.text).ok()?;
        let at = tokens.iter().position(|t| self.is_at(&t.span))?;
        let token = &tokens[at];
        let Token::LowerId(name) = &token.value else {
            return None;
        };
        let start = token.span.start()?;
        let after_marker = at > 0 && is_marker(&tokens[at - 1], start.line);
        if start.column != 1 && !after_marker {
            return None;
        }
        let key = (self.compiled.core.entry.clone(), name.clone());
        let decl = self.compiled.core.decls.get(&key)?;
        let ty = refined_type(&decl.ty, decl.contract().map(|c| &**c));
        let text = markdown(name, &ty, self.documentation(&key).as_deref());
        Some((token.span.clone(), text))
    }

    /// The type parameters of a declaration, as written.
    fn type_params(&self, (module, name): &Key) -> Option<String> {
        let module = self.compiled.program.modules.get(module)?;
        module.module.decls.iter().find_map(|d| match &d.kind {
            DeclKind::Function(f) if f.name == *name => Some(render_type_params(&f.type_params)),
            _ => None,
        })
    }

    /// The comments above a declaration, and the confirmation that the
    /// project file asks for before it runs (spec 5).
    fn documentation(&self, key: &Key) -> Option<String> {
        let Compiled {
            program, scopes, ..
        } = &self.compiled;
        let note = rule_for(program, scopes, key)
            .map(|(_, rule)| format!("**Confirmation:** {} (`lask.json`)", describe_rule(rule)));
        let paragraphs: Vec<String> = self.comments(key).into_iter().chain(note).collect();
        (!paragraphs.is_empty()).then(|| paragraphs.join("\n\n"))
    }

    fn comments(&self, (module, name): &Key) -> Option<String> {
        let module = self.compiled.program.modules.get(module)?;
        let declares = |kind: &DeclKind| match kind {
            DeclKind::Value(v) => v.name == *name,
            DeclKind::Function(f) => f.name == *name,
            _ => false,
        };
        let decl = module.module.decls.iter().find(|d| declares(&d.kind))?;
        let line = decl.span.start()?.line;
        block_above(&module.source, &module.comments, line)
    }
}

/// Whether a token is a marker of visibility at the start of a line.
fn is_marker(token: &Spanned<Token>, line: u32) -> bool {
    matches!(token.value, Token::Kw(Keyword::Export | Keyword::Internal))
        && token.span.start() == Some(Pos::new(line, 1))
}

/// The type parameters of a built-in with their bounds, as a declaration
/// would write them: `<T: orderable>` for `sort`. A use at a given type
/// (spec 4.4) has none left.
fn builtin_params(name: &Name, ty: &Type) -> String {
    let scheme = builtins::scheme(name);
    let Some(scheme) = scheme.filter(|s| !s.vars.is_empty() && s.function_type() == *ty) else {
        return String::new();
    };
    let vars = scheme.vars.iter().map(|v| match scheme.bounds.get(v) {
        Some(bound) => format!("{v}: {bound}"),
        None => v.to_string(),
    });
    format!("<{}>", vars.collect::<Vec<_>>().join(", "))
}
