//! Random well-formed modules, and a printer whose output the parser
//! reads back as the module it was printed from.
//!
//! The printer is not the formatter, which formats a source it is given.
//! This one writes every token apart, every block one statement per line,
//! and the parentheses the grammar needs, so that the parser is checked
//! against something simple. A few spellings follow from the module
//! rather than from chance, so that they are covered all the same:
//!
//! - a declaration whose name starts with `pub` is exported, and so is a
//!   command declaration whose first word is `npm`;
//! - a string whose only chunk has a quote or a backslash, and no single
//!   quote, is raw;
//! - a command that ends a line is written without braces.

use crate::random::Gen;
use lask_syntax::ast::*;
use lask_syntax::lexer::lex;
use lask_syntax::number::Number;
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::{CmdStream, Keyword, Name, Op};
use lask_syntax::types::{Refinement, is_lower_id};
use num_bigint::BigInt;

/// Value names, among them the contextual keywords, which stay usable as
/// identifiers (spec 3.3).
const LOWER: &[&str] = &[
    "a", "b", "x", "xs", "f", "go_2", "_tmp", "pub_v", "on", "schema", "within", "access",
];
const UPPER: &[&str] = &["Foo", "Bar", "Pair", "T2"];
const TYPE_VARS: &[&str] = &["T", "U", "Elem"];
const NAMESPACES: &[&str] = &["ns", "lib"];
/// Some of these keys have to be quoted.
const KEYS: &[&str] = &[
    "a",
    "on",
    "if",
    "true",
    "Foo",
    "b-c",
    "with space",
    "q\"uote",
    "back\\slash",
    "",
];
const ENV_HEADS: &[&str] = &[
    "local",
    "alpine:3.12",
    "golang:1.25",
    "ghcr.io/org/img@sha256:ab12",
    "node-20",
];
const COMMAND_WORDS: &[&str] = &["go", "gofmt", "npm", "x-y"];
const PATHS: &[&str] = &["./lib", "../shared/x.lask", "github.com/org/repo@v1"];
/// No `{`, so that no `#{` ever forms.
const STRING_CHARS: &str = "ab z09_-./:'\"\\\n\t#}é字😀";
/// Nothing a command string treats specially.
const COMMAND_CHARS: &str = "abc -_./=:|'\"$()*0\t";

fn ex(kind: ExprKind) -> Expr {
    Expr::new(Span::NONE, kind)
}

fn sp(name: impl Into<Name>) -> Spanned<Name> {
    Spanned::new(Span::NONE, name.into())
}

fn ty(kind: STypeKind) -> SType {
    SType {
        span: Span::NONE,
        kind,
    }
}

fn name(g: &mut Gen, names: &[&str]) -> Name {
    (*g.pick(names)).into()
}

fn binary_ops() -> Vec<Op> {
    let ops = Op::ALL.iter().copied();
    ops.filter(|o| *o != Op::Not).collect()
}

// Modules -------------------------------------------------------------------

pub fn module(g: &mut Gen) -> Module {
    let depth = (g.size / 20).min(4) as i32;
    let count = 2 + g.size / 10;
    let mut m = Module::default();
    for _ in 0..g.int(0, count as i64) {
        let decl = decl(g, depth);
        if g.chance(1, 5) {
            if let DeclKind::Command { words, .. } = &decl.kind {
                let words = words.iter().map(|w| w.value.clone());
                m.internal_commands.extend(words);
            }
            m.internal.extend(decl_name(&decl).cloned());
        }
        m.decls.push(decl);
    }
    m
}

fn decl_name(d: &Decl) -> Option<&Name> {
    match &d.kind {
        DeclKind::Value(d) => Some(&d.name),
        DeclKind::Function(d) => Some(&d.name),
        DeclKind::TypeAlias(n, ..) | DeclKind::Access(n, _) => Some(n),
        _ => None,
    }
}

fn decl(g: &mut Gen, d: i32) -> Decl {
    let words = |g: &mut Gen| g.many(1, 3, |g| sp(name(g, COMMAND_WORDS)));
    let specs = |g: &mut Gen| g.many(1, 3, import_spec);
    let kind = match g.weighted(&[4, 4, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1]) {
        0 => DeclKind::Value(ValueDecl {
            name: name(g, LOWER),
            secret: g.chance(1, 5),
            ty: g.maybe(|g| annotation_type(g, d)),
            within: if g.chance(1, 5) {
                Some(access(g, d))
            } else {
                None
            },
            body: expr(g, d),
        }),
        1 => DeclKind::Function(FunctionDecl {
            name: name(g, LOWER),
            type_params: type_params(g, d),
            params: params(g, d),
            result: g.maybe(|g| annotation_type(g, d)),
            within: g.maybe(|g| access(g, d)),
            body: expr(g, d),
        }),
        2 => DeclKind::TypeAlias(name(g, UPPER), type_params(g, d), annotation_type(g, d)),
        3 => DeclKind::ImportNamed(specs(g), name(g, PATHS)),
        4 => DeclKind::ImportNamespace(name(g, NAMESPACES), name(g, PATHS)),
        5 => DeclKind::ExportFrom(specs(g), name(g, PATHS)),
        6 => DeclKind::ExportNamespace(name(g, NAMESPACES), name(g, PATHS)),
        7 => DeclKind::Within(access(g, d)),
        8 => DeclKind::Access(name(g, UPPER), access(g, d)),
        9 => DeclKind::Command {
            words: words(g),
            on: environment(g, d),
            schema: g.maybe(|g| expr(g, d)),
        },
        10 => DeclKind::ImportCommands(words(g), name(g, PATHS)),
        _ => DeclKind::ExportCommandsFrom(words(g), name(g, PATHS)),
    };
    Decl {
        span: Span::NONE,
        kind,
    }
}

fn import_spec(g: &mut Gen) -> ImportSpec {
    let pool = if g.bool() { UPPER } else { LOWER };
    ImportSpec {
        span: Span::NONE,
        name: name(g, pool),
        alias: g.maybe(|g| name(g, pool)),
    }
}

fn access(g: &mut Gen, d: i32) -> Access {
    if g.chance(4, 5) {
        access_term(g, d)
    } else {
        Access::All(g.many(2, 3, |g| access_term(g, d)))
    }
}

fn access_term(g: &mut Gen, d: i32) -> Access {
    if g.bool() {
        let fields = g.many(0, 3, |g| (sp(name(g, LOWER)), expr(g, d - 1)));
        Access::Fields(Span::NONE, fields)
    } else {
        let qualifier = g.maybe(|g| name(g, NAMESPACES));
        Access::Named(Span::NONE, qualifier, name(g, UPPER))
    }
}

// Types ---------------------------------------------------------------------

fn any_type(g: &mut Gen, d: i32) -> SType {
    if g.chance(5, 6) {
        single_type(g, d)
    } else {
        ty(STypeKind::Union(g.many(2, 3, |g| single_type(g, d - 1))))
    }
}

/// The outermost type of an annotation or of an alias, which may carry a
/// refinement (spec 4.7).
fn annotation_type(g: &mut Gen, d: i32) -> SType {
    if g.chance(4, 5) {
        return any_type(g, d);
    }
    let held = *g.pick(&[Refinement::Proved, Refinement::Assumed]);
    let inner = Box::new(any_type(g, d));
    ty(STypeKind::Refined(held, inner, predicate(g, d)))
}

fn predicate(g: &mut Gen, d: i32) -> Expr {
    let choice = if d <= 0 {
        0
    } else {
        g.weighted(&[3, 3, 1, 1, 1, 1, 1])
    };
    let d = d - 1;
    ex(match choice {
        0 => match g.weighted(&[3, 1, 2]) {
            0 => ExprKind::Var("it".into()),
            1 => ExprKind::Number(number(g)),
            _ => return leaf(g),
        },
        1 => ExprKind::Binary(*g.pick(&binary_ops()), predicate(g, d), predicate(g, d)),
        2 => ExprKind::Not(predicate(g, d)),
        3 => ExprKind::Neg(predicate(g, d)),
        4 => {
            let callee = ex(ExprKind::Var(name(g, LOWER)));
            let args = g.many(0, 3, |g| Arg {
                span: Span::NONE,
                keyword: None,
                value: predicate(g, d),
            });
            ExprKind::Call(callee, args)
        }
        5 => ExprKind::Array(g.many(0, 3, |g| predicate(g, d))),
        _ => ExprKind::Cond(predicate(g, d), predicate(g, d), predicate(g, d)),
    })
}

fn single_type(g: &mut Gen, d: i32) -> SType {
    if g.chance(3, 4) {
        return head_type(g, d);
    }
    let qualifier = Some(name(g, NAMESPACES));
    let name = name(g, &[UPPER, &["Array"]].concat());
    let args = if d > 0 && g.chance(1, 4) {
        g.many(1, 3, |g| any_type(g, d - 1))
    } else {
        Vec::new()
    };
    ty(STypeKind::Named(qualifier, name, args))
}

/// A type that may head an arm of a `case` (spec 6.4): one that begins
/// with a type name, and is no union.
fn head_type(g: &mut Gen, d: i32) -> SType {
    let choice = if d <= 0 {
        0
    } else {
        g.weighted(&[3, 1, 1, 1, 1, 1, 1])
    };
    let sub = |g: &mut Gen| any_type(g, d - 1);
    ty(match choice {
        0 => {
            let builtin = [
                STypeKind::Any,
                STypeKind::Number,
                STypeKind::String,
                STypeKind::Bool,
                STypeKind::Null,
                STypeKind::Void,
                STypeKind::Environment,
                STypeKind::Runnable,
            ];
            let names = [UPPER, TYPE_VARS].concat();
            match g.index(builtin.len() + names.len()) {
                i if i < builtin.len() => builtin[i].clone(),
                i => STypeKind::Named(None, names[i - builtin.len()].into(), Vec::new()),
            }
        }
        1 => STypeKind::Array(Box::new(sub(g))),
        2 => STypeKind::Map(Box::new(sub(g)), Box::new(sub(g))),
        3 => STypeKind::AsyncHandle(Box::new(sub(g))),
        4 => STypeKind::Record(g.many(0, 3, |g| SField {
            name: sp(name(g, KEYS)),
            optional: g.bool(),
            ty: sub(g),
        })),
        5 => STypeKind::Function(g.many(0, 3, sub), Box::new(sub(g))),
        _ => STypeKind::Named(None, name(g, UPPER), g.many(1, 3, sub)),
    })
}

fn type_params(g: &mut Gen, d: i32) -> Vec<TypeParam> {
    if g.chance(3, 4) {
        return Vec::new();
    }
    g.many(1, 3, |g| TypeParam {
        name: sp(name(g, TYPE_VARS)),
        bound: g.maybe(|g| {
            if g.bool() {
                SBound::Named(sp(name(g, &["orderable", "comparable"])))
            } else {
                SBound::Type(any_type(g, d - 1))
            }
        }),
    })
}

/// Positional parameters, at most one variadic, and keyword ones (spec
/// 6.1).
fn params(g: &mut Gen, d: i32) -> Vec<Param> {
    let d = d - 1;
    let param = |kind, name, secret, ty| Param {
        span: Span::NONE,
        kind,
        name,
        secret,
        ty,
    };
    let mut out = g.many(0, 3, |g| {
        let (name, secret) = (name(g, LOWER), g.chance(1, 5));
        let ty = g.maybe(|g| annotation_type(g, d));
        param(ParamKind::Positional, name, secret, ty)
    });
    out.extend(g.maybe(|g| {
        let element = g.maybe(|g| ty(STypeKind::Array(Box::new(any_type(g, d)))));
        param(ParamKind::Variadic, name(g, LOWER), false, element)
    }));
    out.extend(g.many(0, 3, |g| {
        let (name, secret) = (name(g, LOWER), g.chance(1, 5));
        let ty = g.maybe(|g| annotation_type(g, d));
        let default = g.maybe(|g| expr(g, d));
        param(ParamKind::Keyword(default), name, secret, ty)
    }));
    out
}

// Expressions ---------------------------------------------------------------

pub fn expr(g: &mut Gen, d: i32) -> Expr {
    if d <= 0 {
        return leaf(g);
    }
    let d = d - 1;
    let weights = [
        4, 2, 2, 2, 2, 3, 2, 1, 4, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 1,
    ];
    ex(match g.weighted(&weights) {
        0 => return leaf(g),
        1 => ExprKind::Text(string_parts(g, d)),
        2 => ExprKind::Array(g.many(0, 3, |g| expr(g, d))),
        3 => ExprKind::Object(g.many(0, 3, |g| (sp(name(g, KEYS)), expr(g, d)))),
        4 => ExprKind::Lambda(Lambda {
            type_params: type_params(g, d),
            params: params(g, d),
            result: g.maybe(|g| any_type(g, d)),
            body: expr(g, d),
        }),
        5 => ExprKind::Call(expr(g, d), g.many(0, 3, |g| arg(g, d))),
        6 => ExprKind::Dot(expr(g, d), sp(name(g, LOWER))),
        7 => ExprKind::Index(expr(g, d), expr(g, d)),
        8 => ExprKind::Binary(*g.pick(&binary_ops()), expr(g, d), expr(g, d)),
        9 => ExprKind::Not(expr(g, d)),
        10 => ExprKind::Neg(expr(g, d)),
        11 => ExprKind::Do(block(g, d)),
        12 => ExprKind::If(expr(g, d), block(g, d), g.maybe(|g| block(g, d))),
        13 => ExprKind::Cond(expr(g, d), expr(g, d), expr(g, d)),
        14 => ExprKind::For(sp(name(g, LOWER)), expr(g, d), block(g, d)),
        15 => case(g, d),
        16 => {
            let body = block(g, d);
            let catch = g.maybe(|g| (sp(name(g, LOWER)), block(g, d)));
            let finally = if catch.is_none() || g.bool() {
                Some(block(g, d))
            } else {
                None
            };
            ExprKind::Try {
                body,
                catch,
                finally,
            }
        }
        17 => ExprKind::Async(expr(g, d)),
        18 => ExprKind::Await(expr(g, d)),
        19 => {
            let stream = *g.pick(&[CmdStream::Out, CmdStream::Err, CmdStream::All]);
            let env = if g.chance(1, 3) {
                Some(expr(g, d))
            } else {
                None
            };
            let parts = g.many(1, 3, |g| match g.weighted(&[3, 1, 1]) {
                0 => chunk(g, COMMAND_CHARS),
                1 => TextPart::Interp(expr(g, d)),
                _ => TextPart::Raw(expr(g, d)),
            });
            ExprKind::Command(stream, env, command_parts(parts))
        }
        _ => return environment(g, d),
    })
}

fn leaf(g: &mut Gen) -> Expr {
    ex(match g.weighted(&[1, 1, 2, 2, 4, 1]) {
        0 => ExprKind::Null,
        1 => ExprKind::Bool(g.bool()),
        2 => ExprKind::Number(number(g)),
        3 => ExprKind::Text(string_parts(g, -1)),
        4 => ExprKind::Var(name(g, LOWER)),
        _ => ExprKind::Env {
            head: name(g, ENV_HEADS),
            args: None,
            options: None,
        },
    })
}

fn number(g: &mut Gen) -> Number {
    match g.index(3) {
        0 => Number::new(g.int(0, 1000), 0),
        1 => Number::new(g.int(0, 100_000), g.int(-4, -1)),
        _ => {
            let low = BigInt::from(g.int(0, 999_999_999_999_999));
            Number::new(low * g.int(0, 999_999_999_999_999), 0)
        }
    }
}

fn arg(g: &mut Gen, d: i32) -> Arg {
    Arg {
        span: Span::NONE,
        keyword: g.maybe(|g| name(g, LOWER)),
        value: expr(g, d),
    }
}

/// The parts of an interpreted string as the lexer leaves them: no two
/// chunks in a row, and none empty.
fn string_parts(g: &mut Gen, d: i32) -> Vec<TextPart> {
    let parts = g.many(0, 3, |g| {
        if d >= 0 && g.chance(1, 4) {
            TextPart::Interp(expr(g, d))
        } else {
            chunk(g, STRING_CHARS)
        }
    });
    // The empty raw string is the one chunk that is empty.
    if parts.is_empty() && g.chance(1, 10) {
        return vec![TextPart::Chunk(Span::NONE, "".into())];
    }
    merge_chunks(parts)
}

fn chunk(g: &mut Gen, chars: &str) -> TextPart {
    let chars: Vec<char> = chars.chars().collect();
    let text: String = g.many(1, 6, |g| *g.pick(&chars)).into_iter().collect();
    TextPart::Chunk(Span::NONE, text.into())
}

fn merge_chunks(parts: Vec<TextPart>) -> Vec<TextPart> {
    let mut out: Vec<TextPart> = Vec::new();
    for p in parts {
        match (out.last_mut(), &p) {
            (_, TextPart::Chunk(_, t)) if t.is_empty() => {}
            (Some(TextPart::Chunk(_, a)), TextPart::Chunk(_, b)) => {
                *a = format!("{a}{b}").into();
            }
            _ => out.push(p),
        }
    }
    out
}

/// The parts of a command string as the lexer leaves them: chunks
/// merged, and no whitespace at either end. Never empty.
fn command_parts(parts: Vec<TextPart>) -> Vec<TextPart> {
    let blank = [' ', '\t'];
    let mut parts = merge_chunks(parts);
    if let Some(TextPart::Chunk(_, t)) = parts.first_mut() {
        *t = t.trim_start_matches(blank).into();
    }
    if let Some(TextPart::Chunk(_, t)) = parts.last_mut() {
        *t = t.trim_end_matches(blank).into();
    }
    let parts = merge_chunks(parts);
    if parts.is_empty() {
        return vec![TextPart::Chunk(Span::NONE, "ls".into())];
    }
    parts
}

fn environment(g: &mut Gen, d: i32) -> Expr {
    ex(ExprKind::Env {
        head: name(g, ENV_HEADS),
        args: g.maybe(|g| g.many(0, 3, |g| arg(g, d - 1))),
        options: g.maybe(|g| {
            g.many(0, 3, |g| Arg {
                span: Span::NONE,
                keyword: Some(name(g, LOWER)),
                value: expr(g, d - 1),
            })
        }),
    })
}

fn block(g: &mut Gen, d: i32) -> Block {
    let stmts = g.many(0, 3, |g| {
        let kind = match g.index(3) {
            0 => StmtKind::Bind {
                name: name(g, LOWER),
                secret: g.chance(1, 5),
                ty: g.maybe(|g| annotation_type(g, d)),
                value: expr(g, d),
            },
            1 => StmtKind::Function(
                name(g, LOWER),
                Lambda {
                    type_params: type_params(g, d),
                    params: params(g, d),
                    result: g.maybe(|g| annotation_type(g, d)),
                    body: expr(g, d),
                },
            ),
            _ => StmtKind::Expr(expr(g, d)),
        };
        Stmt {
            span: Span::NONE,
            kind,
        }
    });
    Block {
        span: Span::NONE,
        stmts,
    }
}

fn case(g: &mut Gen, d: i32) -> ExprKind {
    let arm = |heads, body| CaseArm {
        span: Span::NONE,
        heads,
        body,
    };
    let scrutinee = g.maybe(|g| expr(g, d));
    let mut arms = g.many(0, 3, |g| {
        let heads = if g.bool() {
            CaseHeads::Values(g.many(1, 3, |g| expr(g, d)))
        } else {
            CaseHeads::Types(g.many(1, 3, |g| head_type(g, d)))
        };
        arm(Some(heads), expr(g, d))
    });
    arms.extend(g.maybe(|g| arm(None, expr(g, d))));
    ExprKind::Case(scrutinee, arms)
}

// Printing ------------------------------------------------------------------

/// Where an expression is printed: on lines at an indentation, or in an
/// interpolation or the environment of a command, whose newlines the
/// lexer drops, so that blocks there separate statements with `;`.
#[derive(Clone, Copy)]
enum Mode {
    Lines(usize),
    Inline,
}

const TOP: Mode = Mode::Lines(0);

pub fn render_module(m: &Module) -> String {
    let marker = |d: &Decl| {
        if let DeclKind::Command { words, .. } = &d.kind {
            return if words.iter().all(|w| m.internal_commands.contains(&w.value)) {
                "internal "
            } else if &*words[0].value == "npm" {
                "export "
            } else {
                ""
            };
        }
        match decl_name(d) {
            Some(n) if m.internal.contains(n) => "internal ",
            Some(n) if n.starts_with("pub") => "export ",
            _ => "",
        }
    };
    m.decls
        .iter()
        .map(|d| format!("{}{}\n", marker(d), render_decl(d)))
        .collect()
}

fn commas(items: impl IntoIterator<Item = String>) -> String {
    items.into_iter().collect::<Vec<_>>().join(", ")
}

fn render_decl(d: &Decl) -> String {
    let specs = |specs: &[ImportSpec]| {
        let specs = specs.iter().map(|s| match &s.alias {
            Some(a) => format!("{} as {a}", s.name),
            None => s.name.to_string(),
        });
        format!("{{ {} }}", commas(specs))
    };
    let words = |words: &[Spanned<Name>]| {
        format!("{{ {} }}", commas(words.iter().map(|w| quoted(&w.value))))
    };
    let within = |w: &Option<Access>| match w {
        Some(w) => format!(" within {}", render_access(w)),
        None => String::new(),
    };
    match &d.kind {
        DeclKind::ImportNamed(s, p) => format!("import {} from {}", specs(s), quoted(p)),
        DeclKind::ImportNamespace(a, p) => format!("import * as {a} from {}", quoted(p)),
        DeclKind::ExportFrom(s, p) => format!("export {} from {}", specs(s), quoted(p)),
        DeclKind::ExportNamespace(a, p) => format!("export * as {a} from {}", quoted(p)),
        DeclKind::TypeAlias(n, ps, t) => {
            format!("type {n}{} = {}", render_type_params(ps), render_type(t))
        }
        DeclKind::Value(d) => format!(
            "{}{}{}{} = {}",
            d.name,
            mark(d.secret),
            annotation(&d.ty),
            within(&d.within),
            line_end(TOP, &d.body)
        ),
        DeclKind::Function(d) => format!(
            "{}{}{}{}{} = {}",
            d.name,
            render_type_params(&d.type_params),
            render_params(TOP, &d.params),
            annotation(&d.result),
            within(&d.within),
            line_end(TOP, &d.body)
        ),
        DeclKind::Within(w) => format!("within {}", render_access(w)),
        DeclKind::Access(n, w) => format!("access {n} = {}", render_access(w)),
        DeclKind::Command {
            words: ws,
            on,
            schema,
        } => {
            let schema = schema
                .as_ref()
                .map(|e| format!(" schema {}", whole(TOP, e)));
            let on = whole(TOP, on);
            format!(
                "command {} on {on}{}",
                words(ws),
                schema.unwrap_or_default()
            )
        }
        DeclKind::ImportCommands(ws, p) => {
            format!("import command {} from {}", words(ws), quoted(p))
        }
        DeclKind::ExportCommandsFrom(ws, p) => {
            format!("export command {} from {}", words(ws), quoted(p))
        }
        DeclKind::Class(_) | DeclKind::Instance(_) => unreachable!("none is generated"),
    }
}

fn render_access(w: &Access) -> String {
    match w {
        Access::Fields(_, fields) if fields.is_empty() => "{}".into(),
        Access::Fields(_, fields) => {
            let fields = fields
                .iter()
                .map(|(k, v)| format!("{}: {}", k.value, whole(TOP, v)));
            format!("{{ {} }}", commas(fields))
        }
        Access::Named(_, Some(q), n) => format!("{q}.{n}"),
        Access::Named(_, None, n) => n.to_string(),
        Access::All(ws) => {
            let ws: Vec<String> = ws.iter().map(render_access).collect();
            ws.join(" & ")
        }
    }
}

fn mark(secret: bool) -> &'static str {
    if secret { "!!" } else { "" }
}

fn annotation(t: &Option<SType>) -> String {
    t.as_ref()
        .map(|t| format!(": {}", render_type(t)))
        .unwrap_or_default()
}

fn render_type_params(ps: &[TypeParam]) -> String {
    if ps.is_empty() {
        return String::new();
    }
    let ps = ps.iter().map(|p| match &p.bound {
        Some(SBound::Type(t)) => format!("{}: {}", p.name.value, render_type(t)),
        Some(b) => format!("{}: {b}", p.name.value),
        None => p.name.value.to_string(),
    });
    format!("<{}>", commas(ps))
}

fn render_params(m: Mode, ps: &[Param]) -> String {
    let ps = ps.iter().map(|p| {
        let (dots, default) = match &p.kind {
            ParamKind::Positional => ("", String::new()),
            ParamKind::Variadic => ("...", String::new()),
            ParamKind::Keyword(None) => ("--", String::new()),
            ParamKind::Keyword(Some(e)) => ("--", format!(" = {}", whole(m, e))),
        };
        let secret = mark(p.secret);
        format!("{dots}{}{secret}{}{default}", p.name, annotation(&p.ty))
    });
    format!("({})", commas(ps))
}

fn render_type(t: &SType) -> String {
    let list = |ts: &[SType]| commas(ts.iter().map(render_type));
    match &t.kind {
        STypeKind::Array(t) => format!("Array<{}>", render_type(t)),
        STypeKind::AsyncHandle(t) => format!("AsyncHandle<{}>", render_type(t)),
        STypeKind::Map(k, t) => format!("Map<{}, {}>", render_type(k), render_type(t)),
        STypeKind::Record(fields) => {
            let fields = fields.iter().map(|f| {
                let mark = if f.optional { "?" } else { "" };
                format!("{}{mark}: {}", key(&f.name.value), render_type(&f.ty))
            });
            format!("Record<{}>", commas(fields))
        }
        STypeKind::Function(ps, r) => {
            let all = ps.iter().chain([&**r]).map(render_type);
            format!("Function<{}>", commas(all))
        }
        STypeKind::Named(q, n, args) => {
            let q = q.as_ref().map(|q| format!("{q}.")).unwrap_or_default();
            if args.is_empty() {
                format!("{q}{n}")
            } else {
                format!("{q}{n}<{}>", list(args))
            }
        }
        STypeKind::Union(ts) => {
            let ts: Vec<String> = ts.iter().map(render_type).collect();
            ts.join(" | ")
        }
        STypeKind::Refined(r, t, e) => {
            let e = whole(Mode::Inline, e);
            format!("{} {} {e}", render_type(t), r.keyword())
        }
        _ => t.to_string(),
    }
}

/// A key as an identifier where it is one, and quoted otherwise.
fn key(k: &str) -> String {
    let reserved = Keyword::from_text(k).is_some() || ["true", "false", "null"].contains(&k);
    if is_lower_id(k) && !reserved {
        k.to_string()
    } else {
        string(&[TextPart::Chunk(Span::NONE, k.into())])
    }
}

fn quoted(t: &str) -> String {
    format!("\"{}\"", escaped(t))
}

/// A character that may be wider than a column.
fn wide(c: char) -> bool {
    c as u32 >= 0x1100
}

fn escaped(t: &str) -> String {
    let mut out = String::new();
    for c in t.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if wide(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn string(parts: &[TextPart]) -> String {
    if let [TextPart::Chunk(_, t)] = parts
        && !t.contains('\'')
        && !t.contains(wide)
        && (t.is_empty() || t.contains(['\\', '"']))
    {
        return format!("'{t}'");
    }
    let parts: String = parts
        .iter()
        .map(|p| match p {
            TextPart::Chunk(_, t) => escaped(t),
            TextPart::Interp(e) => format!("#{{{}}}", whole(Mode::Inline, e)),
            TextPart::Raw(e) => format!("#!{{{}}}", whole(Mode::Inline, e)),
        })
        .collect();
    format!("\"{parts}\"")
}

/// How tightly an expression binds: the conditional loosest, then the
/// rows of the operator table (spec 6.2), the prefix operators, and the
/// postfix forms.
fn level(e: &ExprKind) -> u8 {
    match e {
        ExprKind::Cond(..) => 0,
        ExprKind::Binary(o, ..) => op_level(*o),
        ExprKind::Not(_) | ExprKind::Neg(_) | ExprKind::Async(_) | ExprKind::Await(_) => 8,
        _ => 9,
    }
}

fn op_level(o: Op) -> u8 {
    match o {
        Op::Mul | Op::Div => 7,
        Op::Add | Op::Sub => 6,
        Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => 5,
        Op::And => 4,
        Op::Or => 3,
        Op::CompR | Op::CompL => 2,
        Op::PipeR | Op::PipeL | Op::Not => 1,
    }
}

/// The backward operators associate to the right (spec 6.2).
fn right_associative(o: Op) -> bool {
    matches!(o, Op::PipeL | Op::CompL)
}

/// An expression where nothing is around it.
fn whole(m: Mode, e: &Expr) -> String {
    render_expr(m, 0, false, e)
}

/// An expression where it must bind at least as tightly as `level`, told
/// whether more of the expression around it follows.
fn render_expr(m: Mode, at_least: u8, more: bool, e: &Expr) -> String {
    // Whatever follows one of these on the line would be read as part of
    // its last expression.
    let open_ended = matches!(*e.kind, ExprKind::Lambda(_) | ExprKind::Cond(..));
    if level(&e.kind) < at_least || (open_ended && more) {
        format!("({})", render_kind(m, false, &e.kind))
    } else {
        render_kind(m, more, &e.kind)
    }
}

fn render_kind(m: Mode, more: bool, e: &ExprKind) -> String {
    // An environment head takes in the characters after it, and a list
    // right after it is its own (spec 6.7).
    let base = |e: &Expr| match &*e.kind {
        ExprKind::Env { .. } => format!("({})", whole(m, e)),
        _ => render_expr(m, 9, true, e),
    };
    // `!!` is the secret marker, and `--` the mark of a keyword parameter.
    let prefix = |op: &str, e: &Expr| {
        let e = render_expr(m, 8, more, e);
        let space = if e.starts_with(op) { " " } else { "" };
        format!("{op}{space}{e}")
    };
    match e {
        ExprKind::Null => "null".into(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Number(n) => n.to_string(),
        ExprKind::Text(parts) => string(parts),
        ExprKind::Var(n) => n.to_string(),
        ExprKind::Array(es) => format!("[{}]", commas(es.iter().map(|e| whole(m, e)))),
        ExprKind::Object(fields) if fields.is_empty() => "{}".into(),
        ExprKind::Object(fields) => {
            let fields = fields
                .iter()
                .map(|(k, e)| format!("{}: {}", key(&k.value), whole(m, e)));
            format!("{{ {} }}", commas(fields))
        }
        ExprKind::Lambda(l) => format!(
            "\\{}{}{} -> {}",
            render_type_params(&l.type_params),
            render_params(m, &l.params),
            annotation(&l.result),
            render_expr(m, 0, more, &l.body)
        ),
        ExprKind::Call(f, args) => format!("{}({})", base(f), render_args(m, args)),
        ExprKind::Dot(e, n) => format!("{}.{}", base(e), n.value),
        ExprKind::Index(e, i) => format!("{}[{}]", base(e), whole(m, i)),
        ExprKind::Binary(o, a, b) => {
            // An operand on the side the operator associates to may be
            // another use of it, but not of its twin, which associates
            // the other way.
            let at = op_level(*o);
            let side = |e: &Expr| match &*e.kind {
                ExprKind::Binary(p, ..)
                    if op_level(*p) == at && right_associative(*p) != right_associative(*o) =>
                {
                    at + 1
                }
                _ => at,
            };
            let (left, right) = if right_associative(*o) {
                (at + 1, side(b))
            } else {
                (side(a), at + 1)
            };
            let a = render_expr(m, left, true, a);
            format!("{a} {} {}", o.text(), render_expr(m, right, more, b))
        }
        ExprKind::Not(e) => prefix("!", e),
        ExprKind::Neg(e) => prefix("-", e),
        ExprKind::Do(b) => format!("do {}", render_block(m, b)),
        ExprKind::If(c, yes, no) => {
            let no = no.as_ref().map(|b| format!(" else {}", render_block(m, b)));
            let yes = render_block(m, yes);
            format!("if ({}) {yes}{}", whole(m, c), no.unwrap_or_default())
        }
        ExprKind::Cond(c, a, b) => format!(
            "{} ? {} : {}",
            render_expr(m, 1, true, c),
            whole(m, a),
            render_expr(m, 0, more, b)
        ),
        ExprKind::For(x, xs, b) => {
            format!("for ({}: {}) {}", x.value, whole(m, xs), render_block(m, b))
        }
        ExprKind::Case(e, arms) => render_case(m, e.as_ref(), arms),
        ExprKind::Try {
            body,
            catch,
            finally,
        } => {
            let mut out = format!("try {}", render_block(m, body));
            if let Some((n, b)) = catch {
                out += &format!(" catch ({}) {}", n.value, render_block(m, b));
            }
            if let Some(b) = finally {
                out += &format!(" finally {}", render_block(m, b));
            }
            out
        }
        ExprKind::Async(e) => format!("async {}", render_expr(m, 8, more, e)),
        ExprKind::Await(e) => format!("await {}", render_expr(m, 8, more, e)),
        ExprKind::Command(stream, env, parts) => {
            let (head, text) = render_command(*stream, env, parts);
            format!("{head}{{{text}}}")
        }
        ExprKind::Env {
            head,
            args,
            options,
        } => {
            let args = args.as_ref().map(|a| format!("({})", render_args(m, a)));
            let options = options.as_ref().map(|os| {
                let os = os.iter().map(|o| {
                    let name = o.keyword.as_ref().expect("the name of a run option");
                    format!("{name}: {}", whole(m, &o.value))
                });
                format!("{{{}}}", commas(os))
            });
            let (args, options) = (args.unwrap_or_default(), options.unwrap_or_default());
            format!("#{head}{args}{options}")
        }
    }
}

fn render_args(m: Mode, args: &[Arg]) -> String {
    commas(args.iter().map(|a| match &a.keyword {
        Some(k) => format!("{k} = {}", whole(m, &a.value)),
        None => whole(m, &a.value),
    }))
}

fn render_command(stream: CmdStream, env: &Option<Expr>, parts: &[TextPart]) -> (String, String) {
    let stream = match stream {
        CmdStream::Out => "",
        CmdStream::Err => "2",
        CmdStream::All => "*",
    };
    let env = env
        .as_ref()
        .map(|e| format!("[{}]", whole(Mode::Inline, e)));
    let text = parts.iter().map(|p| match p {
        TextPart::Chunk(_, t) => t.to_string(),
        TextPart::Interp(e) => format!("#{{{}}}", whole(Mode::Inline, e)),
        TextPart::Raw(e) => format!("#!{{{}}}", whole(Mode::Inline, e)),
    });
    (
        format!("${stream}{}", env.unwrap_or_default()),
        text.collect(),
    )
}

/// What ends a line: a command there runs to the end of it.
fn line_end(m: Mode, e: &Expr) -> String {
    match (m, &*e.kind) {
        (Mode::Lines(_), ExprKind::Command(stream, env, parts)) => {
            let (head, text) = render_command(*stream, env, parts);
            format!("{head} {text}")
        }
        _ => whole(m, e),
    }
}

/// What begins a line. One that begins with a binary operator would
/// continue the line before it (spec 6.5), and `-` is one.
fn line_start(t: String) -> String {
    if t.starts_with('-') {
        format!("({t})")
    } else {
        t
    }
}

fn braces(m: Mode, items: Vec<String>) -> String {
    match m {
        _ if items.is_empty() => "{}".into(),
        Mode::Inline => format!("{{ {} }}", items.join("; ")),
        Mode::Lines(i) => {
            let indent = " ".repeat(i);
            let items: String = items.iter().map(|s| format!("{indent}  {s}\n")).collect();
            format!("{{\n{items}{indent}}}")
        }
    }
}

fn deeper(m: Mode) -> Mode {
    match m {
        Mode::Lines(i) => Mode::Lines(i + 2),
        Mode::Inline => Mode::Inline,
    }
}

fn render_block(m: Mode, b: &Block) -> String {
    let inner = deeper(m);
    let stmts = b.stmts.iter().map(|s| match &s.kind {
        StmtKind::Bind {
            name,
            secret,
            ty,
            value,
        } => {
            let (mark, ty) = (mark(*secret), annotation(ty));
            format!("{name}{mark}{ty} = {}", line_end(inner, value))
        }
        StmtKind::Function(name, l) => format!(
            "{name}{}{}{} = {}",
            render_type_params(&l.type_params),
            render_params(inner, &l.params),
            annotation(&l.result),
            line_end(inner, &l.body)
        ),
        StmtKind::Expr(e) => line_start(line_end(inner, e)),
    });
    braces(m, stmts.collect())
}

fn render_case(m: Mode, scrutinee: Option<&Expr>, arms: &[CaseArm]) -> String {
    let inner = deeper(m);
    let arms = arms.iter().map(|a| {
        let heads = match &a.heads {
            None => "else".to_string(),
            Some(CaseHeads::Types(ts)) => commas(ts.iter().map(render_type)),
            Some(CaseHeads::Values(es)) => {
                let mut es: Vec<String> = es.iter().map(|e| whole(inner, e)).collect();
                es[0] = line_start(std::mem::take(&mut es[0]));
                es.join(", ")
            }
        };
        format!("{heads} -> {}", line_end(inner, &a.body))
    });
    let scrutinee = scrutinee.map(|e| format!("({}) ", whole(m, e)));
    let arms = braces(m, arms.collect());
    format!("case {}{arms}", scrutinee.unwrap_or_default())
}

// Noise and mutations -------------------------------------------------------

/// Text that is mostly pieces of Lask, with stray characters between
/// them.
pub fn noise(g: &mut Gen) -> String {
    let pieces = g.list(|g| {
        if g.chance(4, 5) {
            (*g.pick(FRAGMENTS)).to_string()
        } else {
            g.char().to_string()
        }
    });
    pieces.concat()
}

const FRAGMENTS: &[&str] = &[
    "import", "export", "internal", "from", "as", "type", "command", "do", "async", "await", "if",
    "else", "case", "for", "return", "try", "catch", "finally", "true", "null", "within", "access",
    "on", "schema", "x", "Foo", "Array", "Record", "1", "1.5", " ", " ", "\n", "\n", "\t", "\r\n",
    "(", ")", "[", "]", "{", "}", "<", ">", ">>", ">=", ",", ":", ";", ".", "...", "->", "=", "==",
    "\\", "--", "!!", "!", "|", "|>", "?", "+", "-", "*", "/", "&&", "||", "\"", "'", "#", "#{",
    "#!{", "#local", "$", "${", "$[", "$2", "\\u{", "\\#{", "ffff", "//", "/*", "*/",
];

/// A program with some of its tokens deleted, duplicated or swapped, or
/// with noise before one of them.
pub fn mutation(g: &mut Gen, src: &str) -> String {
    let mut src = src.to_string();
    for _ in 0..g.int(1, 3) {
        let tokens = token_ranges(&src);
        if tokens.is_empty() {
            src += &noise(g);
            continue;
        }
        let (a, b) = *g.pick(&tokens);
        src = match g.index(4) {
            0 => format!("{}{}", &src[..a], &src[b..]),
            1 => format!("{} {}{}", &src[..b], &src[a..b], &src[b..]),
            2 => {
                let other = *g.pick(&tokens);
                if other.0 == a {
                    continue;
                }
                let ((p, q), (r, s)) = if a < other.0 {
                    ((a, b), other)
                } else {
                    (other, (a, b))
                };
                let (first, second) = (&src[p..q], &src[r..s]);
                format!("{}{second}{}{first}{}", &src[..p], &src[q..r], &src[s..])
            }
            _ => format!("{}{}{}", &src[..a], noise(g), &src[a..]),
        };
    }
    src
}

/// Where each token of a source starts and ends, in bytes, if it lexes.
fn token_ranges(src: &str) -> Vec<(usize, usize)> {
    let Ok(tokens) = lex("mutate.lask", src) else {
        return Vec::new();
    };
    let mut starts = vec![0];
    starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
    let offset = |p: lask_syntax::span::Pos| {
        let line = starts[p.line as usize - 1];
        let mut chars = src[line..].char_indices();
        let found = chars.nth(p.column as usize - 1);
        line + found.map_or(src.len() - line, |(i, _)| i)
    };
    tokens
        .iter()
        .filter_map(|t| Some((offset(t.span.start()?), offset(t.span.end()?))))
        .collect()
}
