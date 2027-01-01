//! The predicate of a refinement (spec 4.7), and the fragment of the
//! language it is written in.

use lask_syntax::ast::{Arg, Expr, ExprKind, StmtKind, TextPart};
use lask_syntax::code::ErrorCode;
use lask_syntax::span::Span;
use lask_syntax::token::{Name, Op};
use lask_syntax::types::Type;

use super::state::{Elab, Res, Scope, diag, fail};
use crate::core::{Core, CoreKind, VarRef};

/// The built-ins a predicate may call.
const BUILTINS: &[&str] = &[
    "length",
    "size",
    "is_empty",
    "floor",
    "ceil",
    "abs",
    "min",
    "max",
    "clamp",
    "is_integer",
    "mod",
    "contains",
    "starts_with",
    "ends_with",
    "contains_array",
    "regex_test",
    "regex_full_test",
];

const BUILTIN_LIST: &str = "length, size, is_empty, floor, ceil, abs, min, max, clamp, is_integer, mod, contains, starts_with, ends_with, contains_array of a literal array, and regex_test and regex_full_test of a literal pattern";

impl Elab<'_> {
    /// A predicate of a type: in the fragment, a `Bool` with `it` of the
    /// type, reading nothing but `it`, the locals of the scope and the
    /// built-ins the fragment names.
    pub fn predicate(&mut self, scope: &Scope, base: &Type, e: &Expr) -> Res<Core> {
        Fragment { scope }.check(e)?;
        let inner = scope.with_local(&"it".into(), base.clone());
        let core = self.with_local_contracts(
            |contracts| contracts.clear(),
            |elab| elab.check(&inner, e, &Type::Bool),
        )?;
        for c in core.universe() {
            if let CoreKind::Index(..) = &*c.kind {
                return fail(
                    ErrorCode::TypeRefinement,
                    &c.span,
                    "an index of an array or a map cannot be written in a predicate: a predicate reads a field of a record only",
                );
            }
        }
        // A name of the fragment that a declaration of the program takes
        // is no longer the built-in the fragment means.
        for c in core.universe() {
            if let CoreKind::Var(VarRef::Top((_, n)) | VarRef::Instance((_, n), _)) = &*c.kind {
                let message = format!(
                    "'{n}' in a predicate is a declaration of the program, not the built-in: a predicate calls only {BUILTIN_LIST}"
                );
                return fail(ErrorCode::TypeRefinement, &c.span, message);
            }
        }
        Ok(core)
    }
}

struct Fragment<'s> {
    scope: &'s Scope,
}

fn is_chunk(p: &TextPart) -> bool {
    matches!(p, TextPart::Chunk(..))
}

fn is_literal(e: &Expr) -> bool {
    match &*e.kind {
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) => true,
        ExprKind::Neg(e) => is_literal(e),
        ExprKind::Text(parts) => parts.iter().all(is_chunk),
        _ => false,
    }
}

/// The name of a built-in of the fragment.
fn builtin(e: &Expr) -> Option<&Name> {
    match &*e.kind {
        ExprKind::Var(n) if BUILTINS.contains(&&**n) => Some(n),
        _ => None,
    }
}

fn outside(span: &Span, what: &str) -> Res<()> {
    let note = format!(
        "a predicate is written with literals, arrays and records of what it is written with, interpolated strings of it, it, the parameters declared before it, fields of records, + - * /, comparisons, && || !, ? : and an if of one expression a branch, |> into a built-in it calls, and calls of {BUILTIN_LIST}"
    );
    let message = format!("{what} cannot be written in a predicate");
    Err(diag(ErrorCode::TypeRefinement, span, message)
        .note(note)
        .into())
}

impl Fragment<'_> {
    fn all<'e>(&self, es: impl IntoIterator<Item = &'e Expr>) -> Res<()> {
        es.into_iter().try_for_each(|e| self.check(e))
    }

    fn check(&self, e: &Expr) -> Res<()> {
        let span = &e.span;
        match &*e.kind {
            ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) => Ok(()),
            ExprKind::Text(parts) => self.all(parts.iter().filter_map(|p| match p {
                TextPart::Chunk(..) => None,
                TextPart::Interp(e) | TextPart::Raw(e) => Some(e),
            })),
            ExprKind::Array(items) => self.all(items),
            ExprKind::Object(fields) => self.all(fields.iter().map(|(_, e)| e)),
            ExprKind::Var(v) if &**v == "it" || self.scope.locals.contains_key(v) => Ok(()),
            ExprKind::Var(v) => fail(
                ErrorCode::TypeRefinement,
                span,
                format!(
                    "a predicate reads only it and the parameters declared before it, and '{v}' is neither"
                ),
            ),
            // A pipe into a built-in with one argument is that call.
            ExprKind::Binary(Op::PipeR, x, f) | ExprKind::Binary(Op::PipeL, f, x)
                if builtin(f).is_some() =>
            {
                self.check(x)
            }
            ExprKind::Binary(Op::PipeR | Op::PipeL | Op::CompR | Op::CompL | Op::Not, ..) => {
                outside(span, "this operator")
            }
            ExprKind::Binary(_, a, b) => self.all([a, b]),
            ExprKind::Not(a) | ExprKind::Neg(a) | ExprKind::Dot(a, _) => self.check(a),
            ExprKind::Cond(c, a, b) => self.all([c, a, b]),
            // An if of one expression in each branch is a ?: (6.4).
            ExprKind::If(c, then, Some(or)) => {
                let (StmtKind::Expr(a), StmtKind::Expr(b)) = (match (&then.stmts[..], &or.stmts[..])
                {
                    ([a], [b]) => (&a.kind, &b.kind),
                    _ => return outside(span, "this expression"),
                }) else {
                    return outside(span, "this expression");
                };
                self.all([c, a, b])
            }
            // A field of a record by a string literal. Type checking
            // tells an index of an array or a map, which is not.
            ExprKind::Index(a, k) => match &*k.kind {
                ExprKind::Text(parts) if parts.iter().all(is_chunk) => self.check(a),
                _ => outside(span, "an index that is not a string literal"),
            },
            ExprKind::Call(f, args) => self.call(span, f, args),
            _ => outside(span, "this expression"),
        }
    }

    fn call(&self, span: &Span, f: &Expr, args: &[Arg]) -> Res<()> {
        let Some(name) = builtin(f).filter(|_| args.iter().all(|a| a.keyword.is_none())) else {
            return outside(span, "this call");
        };
        let args: Vec<&Expr> = args.iter().map(|a| &a.value).collect();
        match (&**name, &args[..]) {
            ("contains_array", [items, rest @ ..]) => match &*items.kind {
                ExprKind::Array(es) if es.iter().all(is_literal) => self.all(rest.iter().copied()),
                _ => outside(
                    &items.span,
                    "an array of contains_array that is not a literal",
                ),
            },
            ("regex_test" | "regex_full_test", [x, pattern]) => {
                self.check(x)?;
                match &*pattern.kind {
                    ExprKind::Text(parts) if parts.iter().all(is_chunk) => Ok(()),
                    _ => {
                        let what = format!("a pattern of {name} that is not a literal");
                        outside(&pattern.span, &what)
                    }
                }
            }
            _ => self.all(args),
        }
    }
}
