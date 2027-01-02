//! Signature help: the parameters of the function whose arguments the
//! cursor is in, and the one that the argument being written binds.
//!
//! The call is found in the tokens before the cursor, since its
//! parenthesis is usually unclosed while it is being written. The callee
//! is resolved as go to definition resolves it, in the document or, when
//! that does not load, in the document with the call closed.

use lask_check::builtins;
use lask_compile::editor::EditorCache;
use lask_syntax::ast::{DeclKind, ExprKind, Param, ParamKind, SType};
use lask_syntax::doc::block_above;
use lask_syntax::lexer::lex;
use lask_syntax::span::{Pos, Span, Spanned};
use lask_syntax::token::{Name, Token};
use lask_syntax::types::Type;

use crate::document::{Document, utf16_len};
use crate::navigation::{Nav, Symbol};
use crate::protocol::{Position, SignatureHelp};

/// The signature of the call whose arguments a position is in.
pub fn signature_help(
    cache: &mut EditorCache,
    doc: &Document,
    at: Position,
) -> Option<SignatureHelp> {
    let pos = doc.lines.pos(at);
    let tokens = lex(&doc.path, &doc.before(pos)).ok()?;
    let call = OpenCall::before(&tokens)?;
    let (name_token, before) = tokens[..call.paren].split_last()?;
    let Token::LowerId(name) = &name_token.value else {
        return None;
    };
    let paren = tokens[call.paren].span.start()?;
    let callee = name_token.span.0.as_ref()?;
    if callee.end != paren {
        return None;
    }
    let mut find = |doc: &Document| {
        let nav = Nav::load(cache, doc)?;
        let symbol = nav.symbol_at(doc, callee.start)?;
        Some((nav, symbol))
    };
    let found = find(doc).or_else(|| {
        let closed = with_call_closed(doc, paren, pos.line);
        find(&Document::new(&doc.path, &closed))
    });
    let signature = match &found {
        Some((nav, Symbol::Top((module, name)))) => declared(nav, module, name)?,
        Some(_) => return None,
        None if before.last().is_some_and(|t| t.value == Token::Dot) => return None,
        None => builtin(name)?,
    };
    Some(signature.help(&call))
}

/// The text with a call closed right after its parenthesis, and without
/// what follows up to the end of the line of the cursor.
fn with_call_closed(doc: &Document, paren: Pos, last: u32) -> String {
    let after = Pos::new(paren.line, paren.column + 1);
    let rest = doc.text.split('\n').skip(last as usize);
    let rest: String = rest.flat_map(|l| ["\n", l]).collect();
    format!("{}){rest}", doc.before(after))
}

/// An argument already written.
#[derive(Clone, Debug, PartialEq)]
enum Written {
    Positional,
    Keyword(Name),
}

/// A call whose arguments are being written.
struct OpenCall {
    /// The index of its parenthesis.
    paren: usize,
    /// The arguments before the one at the cursor, in no order that
    /// matters.
    before: Vec<Written>,
    current: Written,
}

impl OpenCall {
    /// The innermost parenthesis that these tokens leave open, unless a
    /// bracket of another kind is open within it.
    fn before(tokens: &[Spanned<Token>]) -> Option<OpenCall> {
        let mut depth = 0;
        let mut end = tokens.len();
        // From the last to the first.
        let mut arguments = Vec::new();
        for (i, token) in tokens.iter().enumerate().rev() {
            match token.value {
                Token::RParen | Token::RBracket | Token::RBrace => depth += 1,
                Token::LBracket | Token::LBrace if depth == 0 => return None,
                Token::LParen | Token::Comma if depth == 0 => {
                    arguments.push(written(&tokens[i + 1..end]));
                    end = i;
                    if token.value == Token::LParen {
                        return Some(OpenCall {
                            paren: i,
                            current: arguments.remove(0),
                            before: arguments,
                        });
                    }
                }
                Token::LParen | Token::LBracket | Token::LBrace => depth -= 1,
                _ => {}
            }
        }
        None
    }
}

fn written(argument: &[Spanned<Token>]) -> Written {
    let tokens = argument.iter().map(|t| &t.value);
    let mut tokens = tokens.filter(|t| **t != Token::Newline);
    match (tokens.next(), tokens.next()) {
        (Some(Token::LowerId(name)), Some(Token::Assign)) => Written::Keyword(name.clone()),
        _ => Written::Positional,
    }
}

struct Signature {
    name: Name,
    /// Each parameter as it is shown, with the keyword that binds it.
    params: Vec<(String, Binds)>,
    result: Option<String>,
    documentation: Option<String>,
}

#[derive(PartialEq)]
enum Binds {
    Positional,
    Variadic,
    Keyword(Name),
}

impl Signature {
    /// What is shown of it in a call.
    fn help(self, call: &OpenCall) -> SignatureHelp {
        let mut label = format!("{}(", self.name);
        let mut parameters = Vec::new();
        for (i, (text, _)) in self.params.iter().enumerate() {
            if i > 0 {
                label.push_str(", ");
            }
            let start = utf16_len(&label);
            label.push_str(text);
            parameters.push((start, utf16_len(&label)));
        }
        label.push(')');
        if let Some(result) = &self.result {
            label.push_str(&format!(": {result}"));
        }
        SignatureHelp {
            label,
            parameters,
            documentation: self.documentation.clone(),
            active_parameter: self.active(call),
        }
    }

    /// The parameter that the argument at the cursor binds. Past the
    /// positional ones and without a variadic one, it is the first keyword
    /// parameter not yet bound, which is likely written next.
    fn active(&self, call: &OpenCall) -> Option<usize> {
        let position = |wanted: &dyn Fn(&Binds) -> bool| {
            self.params.iter().position(|(_, binds)| wanted(binds))
        };
        if let Written::Keyword(name) = &call.current {
            return position(&|b| matches!(b, Binds::Keyword(n) if n == name));
        }
        let before = call.before.iter();
        let given = before.filter(|w| **w == Written::Positional).count();
        let mut positional =
            (0..self.params.len()).filter(|&i| !matches!(self.params[i].1, Binds::Keyword(_)));
        let unbound = |binds: &Binds| match binds {
            Binds::Keyword(name) => !call.before.contains(&Written::Keyword(name.clone())),
            _ => false,
        };
        positional
            .nth(given)
            .or_else(|| position(&|b| *b == Binds::Variadic))
            .or_else(|| position(&unbound))
    }
}

/// The signature of a declaration, with its parameters as written.
fn declared(nav: &Nav, module: &Name, name: &Name) -> Option<Signature> {
    let loaded = nav.program.modules.get(module)?;
    let inferred = || {
        let core = nav.core.as_ref()?;
        let decl = core.decls.get(&(module.clone(), name.clone()))?;
        match &decl.ty {
            Type::Fun(_, result) => Some(result.to_string()),
            _ => None,
        }
    };
    let result = |written: &Option<SType>| match written {
        Some(t) => Some(t.to_string()),
        None => inferred(),
    };
    let found = loaded.module.decls.iter().find_map(|decl| {
        let (span, params, result): (&Span, &[Param], _) = match &decl.kind {
            DeclKind::Function(f) if f.name == *name => (&decl.span, &f.params, result(&f.result)),
            DeclKind::Value(v) if v.name == *name => match &*v.body.kind {
                ExprKind::Lambda(l) => (&decl.span, &l.params, result(&l.result)),
                _ => return None,
            },
            DeclKind::Class(c) => {
                let method = c.methods.iter().find(|m| m.name.value == *name)?;
                let result = Some(method.result.to_string());
                (&method.span, &method.params, result)
            }
            _ => return None,
        };
        Some((span, params, result))
    });
    let (span, params, result) = found?;
    let shown = |p: &Param| {
        let text = p.span.text(&loaded.source);
        let binds = match &p.kind {
            ParamKind::Positional => Binds::Positional,
            ParamKind::Variadic => Binds::Variadic,
            ParamKind::Keyword(_) => Binds::Keyword(p.name.clone()),
        };
        let words: Vec<&str> = text.split_whitespace().collect();
        (words.join(" "), binds)
    };
    let line = span.start().map(|s| s.line);
    Some(Signature {
        name: name.clone(),
        params: params.iter().map(shown).collect(),
        result,
        documentation: line.and_then(|l| block_above(&loaded.source, &loaded.comments, l)),
    })
}

/// The signature of a built-in, whose parameters have only types.
fn builtin(name: &Name) -> Option<Signature> {
    let builtin = builtins::all().get(&**name)?;
    let scheme = builtin.scheme()?;
    let params = scheme.params.iter();
    Some(Signature {
        name: name.clone(),
        params: params.map(|t| (t.to_string(), Binds::Positional)).collect(),
        result: Some(scheme.result.to_string()),
        documentation: Some(builtin.documentation()),
    })
}
