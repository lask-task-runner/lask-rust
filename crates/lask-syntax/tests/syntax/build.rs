//! Short ways to write a syntax tree without spans.

use lask_syntax::ast::*;
use lask_syntax::number::Number;
use lask_syntax::parser::{parse_expr, parse_module};
use lask_syntax::span::{Span, Spanned};
use lask_syntax::token::{CmdStream, CommandToken, Name, Op, StrPart, Token};
use lask_syntax::types::Refinement;

/// The declarations of a module, without spans, or why it has none.
pub fn module(src: &str) -> Result<Vec<DeclKind>, String> {
    let module = parse_module("test.lask", src).map_err(|ds| format!("{ds:?}"))?;
    let decls = module.without_spans().decls;
    Ok(decls.into_iter().map(|d| d.kind).collect())
}

/// The top-level names marked `internal` (spec 5).
pub fn internal_names(src: &str) -> Vec<String> {
    let module = parse_module("test.lask", src).unwrap();
    module.internal.iter().map(|n| n.to_string()).collect()
}

pub fn expression(src: &str) -> Result<ExprKind, String> {
    let e = parse_expr("test.lask", src).map_err(|d| format!("{d:?}"))?;
    Ok((*e.without_spans().kind).clone())
}

pub fn spanned<T>(value: T) -> Spanned<T> {
    Spanned::new(Span::NONE, value)
}

pub fn word(text: &str) -> Spanned<Name> {
    spanned(text.into())
}

// Tokens

pub fn number(n: &str) -> Token {
    Token::Number(n.parse().unwrap())
}

pub fn lower(name: &str) -> Token {
    Token::LowerId(name.into())
}

pub fn upper(name: &str) -> Token {
    Token::UpperId(name.into())
}

pub fn env_head(text: &str) -> Token {
    Token::EnvHead(text.into())
}

pub fn raw_string(text: &str) -> Token {
    Token::RawString(text.into())
}

pub fn chunk(text: &str) -> StrPart {
    StrPart::Chunk(Span::NONE, text.into())
}

/// A hole with these tokens in it.
pub fn hole(tokens: Vec<Token>) -> StrPart {
    StrPart::Interp(tokens.into_iter().map(spanned).collect())
}

pub fn raw_hole(tokens: Vec<Token>) -> StrPart {
    StrPart::RawInterp(tokens.into_iter().map(spanned).collect())
}

fn command_token(
    stream: CmdStream,
    env: Option<Vec<Token>>,
    parts: Vec<StrPart>,
    braced: bool,
) -> Token {
    Token::Command(Box::new(CommandToken {
        stream,
        env: env.map(|ts| ts.into_iter().map(spanned).collect()),
        parts,
        braced,
    }))
}

pub fn command(stream: CmdStream, env: Option<Vec<Token>>, parts: Vec<StrPart>) -> Token {
    command_token(stream, env, parts, false)
}

pub fn braced_command(stream: CmdStream, env: Option<Vec<Token>>, parts: Vec<StrPart>) -> Token {
    command_token(stream, env, parts, true)
}

// Expressions

pub fn ex(kind: ExprKind) -> Expr {
    Expr::new(Span::NONE, kind)
}

pub fn num(n: i64) -> Expr {
    ex(ExprKind::Number(Number::new(n, 0)))
}

pub fn text(t: &str) -> TextPart {
    TextPart::Chunk(Span::NONE, t.into())
}

pub fn string(t: &str) -> Expr {
    ex(ExprKind::Text(vec![text(t)]))
}

pub fn var(name: &str) -> Expr {
    ex(ExprKind::Var(name.into()))
}

pub fn binary(op: Op, a: Expr, b: Expr) -> ExprKind {
    ExprKind::Binary(op, a, b)
}

pub fn call(f: Expr, args: Vec<Arg>) -> ExprKind {
    ExprKind::Call(f, args)
}

pub fn arg(value: Expr) -> Arg {
    Arg {
        span: Span::NONE,
        keyword: None,
        value,
    }
}

pub fn keyword_arg(name: &str, value: Expr) -> Arg {
    Arg {
        keyword: Some(name.into()),
        ..arg(value)
    }
}

pub fn dot(e: Expr, name: &str) -> ExprKind {
    ExprKind::Dot(e, word(name))
}

pub fn object(fields: Vec<(&str, Expr)>) -> ExprKind {
    ExprKind::Object(fields.into_iter().map(|(k, e)| (word(k), e)).collect())
}

pub fn environment(head: &str, args: Option<Vec<Arg>>, options: Option<Vec<Arg>>) -> ExprKind {
    ExprKind::Env {
        head: head.into(),
        args,
        options,
    }
}

pub fn lambda(
    type_params: Vec<TypeParam>,
    params: Vec<Param>,
    result: Option<SType>,
    body: Expr,
) -> ExprKind {
    ExprKind::Lambda(Lambda {
        type_params,
        params,
        result,
        body,
    })
}

pub fn block(stmts: Vec<StmtKind>) -> Block {
    let stmt = |kind| Stmt {
        span: Span::NONE,
        kind,
    };
    Block {
        span: Span::NONE,
        stmts: stmts.into_iter().map(stmt).collect(),
    }
}

pub fn bind(name: &str, secret: bool, ty: Option<SType>, value: Expr) -> StmtKind {
    StmtKind::Bind {
        name: name.into(),
        secret,
        ty,
        value,
    }
}

pub fn local_function(
    name: &str,
    type_params: Vec<TypeParam>,
    params: Vec<Param>,
    result: Option<SType>,
    body: Expr,
) -> StmtKind {
    let lambda = Lambda {
        type_params,
        params,
        result,
        body,
    };
    StmtKind::Function(name.into(), lambda)
}

/// An arm of a `case` by the values it is for.
pub fn value_arm(heads: Vec<Expr>, body: Expr) -> CaseArm {
    CaseArm {
        span: Span::NONE,
        heads: Some(CaseHeads::Values(heads)),
        body,
    }
}

pub fn type_arm(heads: Vec<STypeKind>, body: Expr) -> CaseArm {
    CaseArm {
        span: Span::NONE,
        heads: Some(CaseHeads::Types(heads.into_iter().map(ty).collect())),
        body,
    }
}

pub fn else_arm(body: Expr) -> CaseArm {
    CaseArm {
        span: Span::NONE,
        heads: None,
        body,
    }
}

pub fn try_(body: Block, catch: Option<(&str, Block)>, finally: Option<Block>) -> ExprKind {
    ExprKind::Try {
        body,
        catch: catch.map(|(name, b)| (word(name), b)),
        finally,
    }
}

// Types

pub fn ty(kind: STypeKind) -> SType {
    SType {
        span: Span::NONE,
        kind,
    }
}

pub fn array(t: SType) -> STypeKind {
    STypeKind::Array(Box::new(t))
}

pub fn map(key: SType, value: SType) -> STypeKind {
    STypeKind::Map(Box::new(key), Box::new(value))
}

pub fn function_type(params: Vec<SType>, result: SType) -> STypeKind {
    STypeKind::Function(params, Box::new(result))
}

pub fn named(qualifier: Option<&str>, name: &str) -> STypeKind {
    applied(qualifier, name, vec![])
}

pub fn applied(qualifier: Option<&str>, name: &str, args: Vec<SType>) -> STypeKind {
    STypeKind::Named(qualifier.map(Name::from), name.into(), args)
}

pub fn refined(held: Refinement, t: SType, predicate: Expr) -> STypeKind {
    STypeKind::Refined(held, Box::new(t), predicate)
}

pub fn field(name: &str, optional: bool, ty: SType) -> SField {
    SField {
        name: word(name),
        optional,
        ty,
    }
}

pub fn type_param(name: &str, bound: Option<SBound>) -> TypeParam {
    TypeParam {
        name: word(name),
        bound,
    }
}

pub fn bound(name: &str) -> SBound {
    SBound::Named(word(name))
}

pub fn qualified_bound(qualifier: &str, name: &str) -> SBound {
    SBound::Qualified(word(qualifier), word(name))
}

// Declarations

pub fn value(
    name: &str,
    secret: bool,
    ty: Option<SType>,
    within: Option<Access>,
    body: Expr,
) -> DeclKind {
    DeclKind::Value(ValueDecl {
        name: name.into(),
        secret,
        ty,
        within,
        body,
    })
}

pub fn function(
    name: &str,
    type_params: Vec<TypeParam>,
    params: Vec<Param>,
    result: Option<SType>,
    within: Option<Access>,
    body: Expr,
) -> DeclKind {
    DeclKind::Function(FunctionDecl {
        name: name.into(),
        type_params,
        params,
        result,
        within,
        body,
    })
}

pub fn alias(name: &str, params: Vec<TypeParam>, t: SType) -> DeclKind {
    DeclKind::TypeAlias(name.into(), params, t)
}

pub fn class(name: &str, param: TypeParam, methods: Vec<ClassMethod>) -> DeclKind {
    DeclKind::Class(ClassDecl {
        name: name.into(),
        param,
        methods,
    })
}

pub fn method(
    name: &str,
    params: Vec<Param>,
    result: SType,
    default: Option<Expr>,
    value_form: Option<(SType, Option<Expr>)>,
) -> ClassMethod {
    ClassMethod {
        span: Span::NONE,
        name: word(name),
        params,
        result,
        default,
        value_form,
    }
}

pub fn instance(
    type_params: Vec<TypeParam>,
    qualifier: Option<&str>,
    class: &str,
    ty: SType,
    methods: Vec<DeclKind>,
) -> DeclKind {
    let decl = |kind| Decl {
        span: Span::NONE,
        kind,
    };
    DeclKind::Instance(InstanceDecl {
        type_params,
        qualifier: qualifier.map(word),
        class: word(class),
        ty,
        methods: methods.into_iter().map(decl).collect(),
    })
}

fn param(kind: ParamKind, name: &str, secret: bool, ty: Option<SType>) -> Param {
    Param {
        span: Span::NONE,
        kind,
        name: name.into(),
        secret,
        ty,
    }
}

pub fn positional(name: &str, secret: bool, ty: Option<SType>) -> Param {
    param(ParamKind::Positional, name, secret, ty)
}

pub fn variadic(name: &str, ty: Option<SType>) -> Param {
    param(ParamKind::Variadic, name, false, ty)
}

pub fn keyword(name: &str, secret: bool, ty: Option<SType>, default: Option<Expr>) -> Param {
    param(ParamKind::Keyword(default), name, secret, ty)
}

pub fn import_spec(name: &str, alias: Option<&str>) -> ImportSpec {
    ImportSpec {
        span: Span::NONE,
        name: name.into(),
        alias: alias.map(Name::from),
    }
}

pub fn words(names: &[&str]) -> Vec<Spanned<Name>> {
    names.iter().map(|n| word(n)).collect()
}

pub fn command_decl(names: &[&str], on: Expr, schema: Option<Expr>) -> DeclKind {
    DeclKind::Command {
        words: words(names),
        on,
        schema,
    }
}

pub fn access(fields: Vec<(&str, Expr)>) -> Access {
    let fields = fields.into_iter().map(|(k, e)| (word(k), e)).collect();
    Access::Fields(Span::NONE, fields)
}

pub fn access_ref(qualifier: Option<&str>, name: &str) -> Access {
    Access::Named(Span::NONE, qualifier.map(Name::from), name.into())
}
