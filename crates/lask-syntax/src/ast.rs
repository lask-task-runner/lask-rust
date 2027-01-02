//! The syntax tree (spec chapters 4 to 6), as the source writes it: no
//! sugar is taken out here, so that the formatter and the editor see
//! what was written.

use crate::number::Number;
use crate::span::{Span, Spanned};
use crate::token::{CmdStream, Name, Op};
use crate::types::{Refinement, separated};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Module {
    pub decls: Vec<Decl>,
    /// Top-level names marked `internal` (spec 5).
    pub internal: BTreeSet<Name>,
    /// Command words declared by an `internal` command declaration.
    /// Command words have a namespace of their own.
    pub internal_commands: BTreeSet<Name>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decl {
    pub span: Span,
    pub kind: DeclKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DeclKind {
    /// `import { a, b as c } from "path"`
    ImportNamed(Vec<ImportSpec>, Name),
    /// `import * as m from "path"`
    ImportNamespace(Name, Name),
    /// `export { a, b as c } from "path"`
    ExportFrom(Vec<ImportSpec>, Name),
    /// `export * as m from "path"`
    ExportNamespace(Name, Name),
    /// `type Name<A, B> = Type` (spec 4.2)
    TypeAlias(Name, Vec<TypeParam>, SType),
    Value(ValueDecl),
    Function(FunctionDecl),
    /// `within { ... }` or `within Name`: the module constraint (spec 5).
    Within(Access),
    /// `access Name = { ... }` (spec 5)
    Access(Name, Access),
    /// `command { "go", "gofmt" } on #golang:1.25 [schema e]` (spec 5)
    Command {
        words: Vec<Spanned<Name>>,
        on: Expr,
        schema: Option<Expr>,
    },
    /// `import command { "go" } from "path"`
    ImportCommands(Vec<Spanned<Name>>, Name),
    /// `export command { "go" } from "path"`
    ExportCommandsFrom(Vec<Spanned<Name>>, Name),
    Class(ClassDecl),
    Instance(InstanceDecl),
}

impl DeclKind {
    /// The path of the module this declaration imports or re-exports
    /// from.
    pub fn imported_path(&self) -> Option<&Name> {
        match self {
            DeclKind::ImportNamed(_, path)
            | DeclKind::ImportNamespace(_, path)
            | DeclKind::ExportFrom(_, path)
            | DeclKind::ExportNamespace(_, path)
            | DeclKind::ImportCommands(_, path)
            | DeclKind::ExportCommandsFrom(_, path) => Some(path),
            _ => None,
        }
    }
}

/// `name[!!] [: Type] [within { ... }] = expr`
#[derive(Clone, Debug, PartialEq)]
pub struct ValueDecl {
    pub name: Name,
    pub secret: bool,
    pub ty: Option<SType>,
    pub within: Option<Access>,
    pub body: Expr,
}

/// `name<T>(params) [: Type] [within { ... }] = expr`
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionDecl {
    pub name: Name,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub result: Option<SType>,
    pub within: Option<Access>,
    pub body: Expr,
}

/// `class name<T: bound> { methods }` (spec 4.6)
#[derive(Clone, Debug, PartialEq)]
pub struct ClassDecl {
    pub name: Name,
    pub param: TypeParam,
    pub methods: Vec<ClassMethod>,
}

/// `instance<T: bound> ns.name<Type> { methods }` (spec 4.6)
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceDecl {
    pub type_params: Vec<TypeParam>,
    pub qualifier: Option<Spanned<Name>>,
    pub class: Spanned<Name>,
    pub ty: SType,
    /// Each a value or a function declaration.
    pub methods: Vec<Decl>,
}

/// A method of a class (spec 4.6): its signature, and its body when it
/// has a default.
///
/// One written as a value, `m: Function<A, R> [= e]`, keeps its type and
/// its default as written in `value_form`, and has here the parameters
/// and the result of that function type. Its default is then the body of
/// `e` when `e` is a lambda of those parameters, and otherwise `e`
/// applied to them, with names no source can write. One whose type is no
/// function type has no parameters and that type as its result, which
/// the check of the class rejects.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassMethod {
    pub span: Span,
    pub name: Spanned<Name>,
    pub params: Vec<Param>,
    pub result: SType,
    pub default: Option<Expr>,
    pub value_form: Option<(SType, Option<Expr>)>,
}

impl ClassMethod {
    /// A method written as a value.
    pub fn from_value(
        span: Span,
        name: Spanned<Name>,
        ty: SType,
        default: Option<Expr>,
    ) -> ClassMethod {
        let value_form = Some((ty.clone(), default.clone()));
        let STypeKind::Function(types, result) = ty.kind else {
            return ClassMethod {
                span,
                name,
                params: Vec::new(),
                result: ty,
                default,
                value_form,
            };
        };
        let (mut params, default) = match default {
            Some(e) => {
                let (params, body) = function_of_value(types.len(), &e);
                (params, Some(body))
            }
            None => {
                let params = (1..).zip(&types);
                let params = params.map(|(i, t)| hidden_param(t.span.clone(), i));
                (params.collect(), None)
            }
        };
        for (p, t) in params.iter_mut().zip(types) {
            p.ty = Some(t);
        }
        ClassMethod {
            span,
            name,
            params,
            result: *result,
            default,
            value_form,
        }
    }

    /// The default as the source writes it.
    pub fn written_default(&self) -> Option<&Expr> {
        match &self.value_form {
            Some((_, e)) => e.as_ref(),
            None => self.default.as_ref(),
        }
    }
}

/// The name of the `i`-th parameter of a method written as a value: no
/// identifier, so that no name in the source is captured by it.
pub fn method_param_name(i: usize) -> Name {
    format!("%{i}").into()
}

fn hidden_param(span: Span, i: usize) -> Param {
    Param {
        span,
        kind: ParamKind::Positional,
        name: method_param_name(i),
        secret: false,
        ty: None,
    }
}

/// A function value as the parameters and the body of a declaration of
/// `arity` positional parameters (spec 4.6): those of a lambda that has
/// exactly so many, unannotated, and no type of its own; anything else
/// is applied to parameters no source can name.
pub fn function_of_value(arity: usize, e: &Expr) -> (Vec<Param>, Expr) {
    if let ExprKind::Lambda(l) = &*e.kind
        && l.type_params.is_empty()
        && l.result.is_none()
        && l.params.len() == arity
        && l.params
            .iter()
            .all(|p| p.kind == ParamKind::Positional && !p.secret && p.ty.is_none())
    {
        return (l.params.clone(), l.body.clone());
    }
    let params: Vec<Param> = (1..=arity)
        .map(|i| hidden_param(e.span.clone(), i))
        .collect();
    let args = params
        .iter()
        .map(|p| Arg {
            span: e.span.clone(),
            keyword: None,
            value: Expr::new(e.span.clone(), ExprKind::Var(p.name.clone())),
        })
        .collect();
    let call = ExprKind::Call(e.clone(), args);
    (params, Expr::new(e.span.clone(), call))
}

/// An access constraint (spec 5, 10.11). Its braces build no value, and
/// its name is no type.
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    /// `{ field: value, ... }`, with the span of the braces.
    Fields(Span, Vec<(Spanned<Name>, Expr)>),
    /// The name of an `access` declaration, and the namespace it is
    /// qualified by.
    Named(Span, Option<Name>, Name),
    /// `A & { ... }`: two or more, none of them an `All`.
    All(Vec<Access>),
}

impl Access {
    /// Where the constraint begins.
    pub fn first_span(&self) -> &Span {
        match self {
            Access::Fields(span, _) | Access::Named(span, ..) => span,
            Access::All(terms) => terms.first().map_or(&Span::NONE, Access::first_span),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportSpec {
    pub span: Span,
    pub name: Name,
    pub alias: Option<Name>,
}

impl ImportSpec {
    /// The name this module knows it by.
    pub fn bound_name(&self) -> &Name {
        self.alias.as_ref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub span: Span,
    pub kind: ParamKind,
    pub name: Name,
    /// Marked `!!` (spec 6.10). Only the binding is marked; the type is
    /// unaffected. Never true of a variadic parameter (6.1).
    pub secret: bool,
    pub ty: Option<SType>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamKind {
    Positional,
    /// `...name: Array<T>`
    Variadic,
    /// `--name: T = default`. Without a default it is required (7.5).
    Keyword(Option<Expr>),
}

/// A type parameter with its bound (spec 4.2): `T`, `T: orderable`,
/// `T: Number | String`.
#[derive(Clone, Debug, PartialEq)]
pub struct TypeParam {
    pub name: Spanned<Name>,
    pub bound: Option<SBound>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SBound {
    /// A named bound or a class.
    Named(Spanned<Name>),
    /// A class of the module a namespace names, `m.ord`.
    Qualified(Spanned<Name>, Spanned<Name>),
    Type(SType),
    /// Never written: the class an inferred type parameter is bound by
    /// (spec 4.3), by the module that declares it and its name.
    Class(Name, Name),
    /// `a + b`
    All(Vec<SBound>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SType {
    pub span: Span,
    pub kind: STypeKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum STypeKind {
    Any,
    Number,
    String,
    Bool,
    Null,
    Void,
    Environment,
    Runnable,
    Array(Box<SType>),
    Map(Box<SType>, Box<SType>),
    Record(Vec<SField>),
    AsyncHandle(Box<SType>),
    /// Parameter types, and the result.
    Function(Vec<SType>, Box<SType>),
    /// `Name<A>` or `ns.Name<A>`
    Named(Option<Name>, Name, Vec<SType>),
    /// At least two members, as written.
    Union(Vec<SType>),
    /// `T where e` or `T where!! e` (spec 4.7), `it` naming the value.
    /// Only the outermost type of an annotation or of an alias is one.
    Refined(Refinement, Box<SType>, Expr),
}

/// A field of a record type as written (spec 4.2).
#[derive(Clone, Debug, PartialEq)]
pub struct SField {
    pub name: Spanned<Name>,
    pub optional: bool,
    pub ty: SType,
}

/// The type names the grammar knows (spec 4.2), which no alias declares.
pub const BUILTIN_TYPE_NAMES: &[&str] = &[
    "Any",
    "Number",
    "String",
    "Bool",
    "Null",
    "Void",
    "Environment",
    "Runnable",
    "Array",
    "Map",
    "AsyncHandle",
    "Record",
    "Function",
];

/// An expression. Its clones share its parts.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub span: Span,
    pub kind: Arc<ExprKind>,
}

impl Expr {
    pub fn new(span: Span, kind: ExprKind) -> Expr {
        Expr {
            span,
            kind: Arc::new(kind),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Null,
    Bool(bool),
    Number(Number),
    /// An interpreted string, or a raw one as a single chunk.
    Text(Vec<TextPart>),
    Var(Name),
    Array(Vec<Expr>),
    Object(Vec<(Spanned<Name>, Expr)>),
    Lambda(Lambda),
    Call(Expr, Vec<Arg>),
    Dot(Expr, Spanned<Name>),
    Index(Expr, Expr),
    Binary(Op, Expr, Expr),
    Not(Expr),
    Neg(Expr),
    Do(Block),
    /// Without an `else`, the value when the condition is false is
    /// `null`, or nothing for a `Void` block (spec 6.4).
    If(Expr, Block, Option<Block>),
    /// `c ? a : b` (spec 6.2)
    Cond(Expr, Expr, Expr),
    For(Spanned<Name>, Expr, Block),
    /// `case (e) { p -> b ... else -> b }` (spec 6.4). Without a
    /// scrutinee the heads are conditions.
    Case(Option<Expr>, Vec<CaseArm>),
    Try {
        body: Block,
        catch: Option<(Spanned<Name>, Block)>,
        finally: Option<Block>,
    },
    Async(Expr),
    Await(Expr),
    Command(CmdStream, Option<Expr>, Vec<TextPart>),
    /// `#head(args){ options }` (spec 6.7). An option `k: v` is the
    /// keyword argument `k = v` of the `runnable` call it stands for.
    Env {
        head: Name,
        args: Option<Vec<Arg>>,
        options: Option<Vec<Arg>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lambda {
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub result: Option<SType>,
    pub body: Expr,
}

/// A piece of a string or of a command string.
#[derive(Clone, Debug, PartialEq)]
pub enum TextPart {
    /// Text with the span it was lexed from, so that a position in it
    /// can be found by walking it (spec 10.9).
    Chunk(Span, Name),
    Interp(Expr),
    /// `#!{e}`, which only a command string has (spec 6.6): the shell
    /// parses its value.
    Raw(Expr),
}

/// An arm of a `case`. Without heads it is the `else` arm.
#[derive(Clone, Debug, PartialEq)]
pub struct CaseArm {
    pub span: Span,
    pub heads: Option<CaseHeads>,
    pub body: Expr,
}

/// The heads of an arm (spec 6.4): values to compare the scrutinee with,
/// or types to tell it by. One arm never mixes them.
#[derive(Clone, Debug, PartialEq)]
pub enum CaseHeads {
    Values(Vec<Expr>),
    Types(Vec<SType>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    pub span: Span,
    pub keyword: Option<Name>,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub span: Span,
    pub stmts: Vec<Stmt>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub span: Span,
    pub kind: StmtKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// `name[!!] [: Type] = expr`
    Bind {
        name: Name,
        secret: bool,
        ty: Option<SType>,
        value: Expr,
    },
    /// `name<T>(params) [: Type] = expr` (spec 6.5), which binds what
    /// `name = \<T>(params): Type -> expr` binds.
    Function(Name, Lambda),
    Expr(Expr),
}

impl StmtKind {
    /// A function declared in a block as the binding it stands for.
    pub fn as_binding(&self, span: &Span) -> StmtKind {
        match self {
            StmtKind::Function(name, lambda) => StmtKind::Bind {
                name: name.clone(),
                secret: false,
                ty: None,
                value: Expr::new(span.clone(), ExprKind::Lambda(lambda.clone())),
            },
            kind => kind.clone(),
        }
    }
}

// How types are shown -------------------------------------------------------

impl fmt::Display for SType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |f: &mut fmt::Formatter<'_>, ts: &[SType]| {
            separated(f, ", ", ts, |f, t| write!(f, "{t}"))
        };
        match &self.kind {
            STypeKind::Any => f.write_str("Any"),
            STypeKind::Number => f.write_str("Number"),
            STypeKind::String => f.write_str("String"),
            STypeKind::Bool => f.write_str("Bool"),
            STypeKind::Null => f.write_str("Null"),
            STypeKind::Void => f.write_str("Void"),
            STypeKind::Environment => f.write_str("Environment"),
            STypeKind::Runnable => f.write_str("Runnable"),
            STypeKind::Array(t) => write!(f, "Array<{t}>"),
            STypeKind::Map(k, t) => write!(f, "Map<{k}, {t}>"),
            STypeKind::AsyncHandle(t) => write!(f, "AsyncHandle<{t}>"),
            STypeKind::Record(fields) => {
                f.write_str("Record<")?;
                separated(f, ", ", fields, |f, field| {
                    let mark = if field.optional { "?" } else { "" };
                    write!(f, "{}{mark}: {}", field.name.value, field.ty)
                })?;
                f.write_str(">")
            }
            STypeKind::Function(params, result) => {
                f.write_str("Function<")?;
                list(f, params)?;
                let comma = if params.is_empty() { "" } else { ", " };
                write!(f, "{comma}{result}>")
            }
            STypeKind::Named(qualifier, name, args) => {
                if let Some(q) = qualifier {
                    write!(f, "{q}.")?;
                }
                f.write_str(name)?;
                if !args.is_empty() {
                    f.write_str("<")?;
                    list(f, args)?;
                    f.write_str(">")?;
                }
                Ok(())
            }
            STypeKind::Union(ts) => separated(f, " | ", ts, |f, t| write!(f, "{t}")),
            STypeKind::Refined(r, t, e) => {
                write!(f, "{t} {} {}", r.keyword(), render_predicate(e))
            }
        }
    }
}

impl fmt::Display for SBound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SBound::Named(n) => f.write_str(&n.value),
            SBound::Qualified(q, n) => write!(f, "{}.{}", q.value, n.value),
            SBound::Type(t) => write!(f, "{t}"),
            SBound::Class(_, n) => f.write_str(n),
            SBound::All(bs) => separated(f, " + ", bs, |f, b| write!(f, "{b}")),
        }
    }
}

/// The type parameters as a declaration writes them, `<T: orderable>`,
/// or nothing when there are none (spec 11.6).
pub fn render_type_params(params: &[TypeParam]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let params: Vec<String> = params
        .iter()
        .map(|p| match &p.bound {
            Some(b) => format!("{}: {b}", p.name.value),
            None => p.name.value.to_string(),
        })
        .collect();
    format!("<{}>", params.join(", "))
}

/// The predicate of a refinement (spec 4.7) on one line, parenthesized
/// only where precedence needs it. What a predicate cannot be made of,
/// which the checker rejects, is shown as `...`.
///
/// ```
/// use lask_syntax::{ast::render_predicate, parser::parse_expr};
/// let shown = |source: &str| render_predicate(&parse_expr("p.lask", source).unwrap());
/// assert_eq!(shown("!(a)"), "!a");
/// assert_eq!(shown("!(a || b)"), "!(a || b)");
/// ```
pub fn render_predicate(e: &Expr) -> String {
    fn list(es: &[Expr]) -> String {
        let es: Vec<String> = es.iter().map(|e| go(0, e)).collect();
        es.join(", ")
    }
    fn paren(needed: bool, text: String) -> String {
        if needed { format!("({text})") } else { text }
    }
    fn go(context: u8, e: &Expr) -> String {
        match &*e.kind {
            ExprKind::Null => "null".into(),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Number(n) => n.generic(),
            ExprKind::Text(parts) => {
                let mut out = String::from("\"");
                for p in parts {
                    if let TextPart::Chunk(_, t) = p {
                        out.push_str(&t.replace('\\', "\\\\").replace('"', "\\\""));
                    }
                }
                out + "\""
            }
            ExprKind::Var(v) => v.to_string(),
            ExprKind::Array(es) => format!("[{}]", list(es)),
            ExprKind::Call(f, args) => {
                let args = args.iter().filter(|a| a.keyword.is_none());
                let args: Vec<Expr> = args.map(|a| a.value.clone()).collect();
                format!("{}({})", go(9, f), list(&args))
            }
            ExprKind::Not(e) => format!("!{}", go(8, e)),
            ExprKind::Neg(e) => format!("-{}", go(8, e)),
            ExprKind::Cond(c, a, b) => {
                let text = format!("{} ? {} : {}", go(1, c), go(0, a), go(0, b));
                paren(context > 0, text)
            }
            ExprKind::Binary(op, a, b) => {
                let p = match op {
                    Op::Or => 2,
                    Op::And => 3,
                    Op::Eq | Op::Ne => 4,
                    Op::Lt | Op::Le | Op::Gt | Op::Ge => 5,
                    Op::Add | Op::Sub => 6,
                    Op::Mul | Op::Div => 7,
                    _ => return "...".into(),
                };
                let text = format!("{} {} {}", go(p, a), op.text(), go(p + 1, b));
                paren(context > p, text)
            }
            _ => "...".into(),
        }
    }
    go(0, e)
}

// Erasing spans -------------------------------------------------------------

/// Takes out where things were written, to compare what was written.
pub trait EraseSpans {
    fn erase_spans(&mut self);

    fn without_spans(mut self) -> Self
    where
        Self: Sized,
    {
        self.erase_spans();
        self
    }
}

impl<T: EraseSpans> EraseSpans for Vec<T> {
    fn erase_spans(&mut self) {
        self.iter_mut().for_each(T::erase_spans);
    }
}

impl<T: EraseSpans> EraseSpans for Option<T> {
    fn erase_spans(&mut self) {
        self.iter_mut().for_each(T::erase_spans);
    }
}

impl<T: EraseSpans> EraseSpans for Box<T> {
    fn erase_spans(&mut self) {
        (**self).erase_spans();
    }
}

impl<A: EraseSpans, B: EraseSpans> EraseSpans for (A, B) {
    fn erase_spans(&mut self) {
        self.0.erase_spans();
        self.1.erase_spans();
    }
}

impl EraseSpans for Span {
    fn erase_spans(&mut self) {
        *self = Span::NONE;
    }
}

impl EraseSpans for Spanned<Name> {
    fn erase_spans(&mut self) {
        self.span = Span::NONE;
    }
}

/// Erases each of some parts.
macro_rules! erase {
    ($($part:expr),* $(,)?) => {{ $( $part.erase_spans(); )* }};
}

impl EraseSpans for Module {
    fn erase_spans(&mut self) {
        self.decls.erase_spans();
    }
}

impl EraseSpans for Decl {
    fn erase_spans(&mut self) {
        self.span = Span::NONE;
        match &mut self.kind {
            DeclKind::ImportNamed(specs, _) | DeclKind::ExportFrom(specs, _) => {
                specs.iter_mut().for_each(|s| s.span = Span::NONE);
            }
            DeclKind::ImportNamespace(..) | DeclKind::ExportNamespace(..) => {}
            DeclKind::TypeAlias(_, params, t) => erase!(params, t),
            DeclKind::Value(d) => erase!(d.ty, d.within, d.body),
            DeclKind::Function(d) => {
                erase!(d.type_params, d.params, d.result, d.within, d.body)
            }
            DeclKind::Within(w) | DeclKind::Access(_, w) => w.erase_spans(),
            DeclKind::Command { words, on, schema } => erase!(words, on, schema),
            DeclKind::ImportCommands(words, _) | DeclKind::ExportCommandsFrom(words, _) => {
                words.erase_spans();
            }
            DeclKind::Class(d) => erase!(d.param, d.methods),
            DeclKind::Instance(d) => {
                erase!(d.type_params, d.qualifier, d.class, d.ty, d.methods)
            }
        }
    }
}

impl EraseSpans for ClassMethod {
    fn erase_spans(&mut self) {
        erase!(
            self.span,
            self.name,
            self.params,
            self.result,
            self.default,
            self.value_form
        );
    }
}

impl EraseSpans for Access {
    fn erase_spans(&mut self) {
        match self {
            Access::Fields(span, fields) => erase!(span, fields),
            Access::Named(span, ..) => span.erase_spans(),
            Access::All(terms) => terms.erase_spans(),
        }
    }
}

impl EraseSpans for TypeParam {
    fn erase_spans(&mut self) {
        erase!(self.name, self.bound);
    }
}

impl EraseSpans for SBound {
    fn erase_spans(&mut self) {
        match self {
            SBound::Named(n) => n.erase_spans(),
            SBound::Qualified(q, n) => erase!(q, n),
            SBound::Type(t) => t.erase_spans(),
            SBound::Class(..) => {}
            SBound::All(bs) => bs.erase_spans(),
        }
    }
}

impl EraseSpans for Param {
    fn erase_spans(&mut self) {
        erase!(self.span, self.ty);
        if let ParamKind::Keyword(default) = &mut self.kind {
            default.erase_spans();
        }
    }
}

impl EraseSpans for SType {
    fn erase_spans(&mut self) {
        self.span = Span::NONE;
        match &mut self.kind {
            STypeKind::Array(t) | STypeKind::AsyncHandle(t) => t.erase_spans(),
            STypeKind::Map(k, t) => erase!(k, t),
            STypeKind::Record(fields) => {
                for f in fields {
                    erase!(f.name, f.ty);
                }
            }
            STypeKind::Function(params, result) => erase!(params, result),
            STypeKind::Named(_, _, args) => args.erase_spans(),
            STypeKind::Union(ts) => ts.erase_spans(),
            STypeKind::Refined(_, t, e) => erase!(t, e),
            _ => {}
        }
    }
}

impl EraseSpans for Expr {
    fn erase_spans(&mut self) {
        self.span = Span::NONE;
        match Arc::make_mut(&mut self.kind) {
            ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) | ExprKind::Var(_) => {}
            ExprKind::Text(parts) => parts.erase_spans(),
            ExprKind::Array(es) => es.erase_spans(),
            ExprKind::Object(fields) => fields.erase_spans(),
            ExprKind::Lambda(l) => l.erase_spans(),
            ExprKind::Call(f, args) => erase!(f, args),
            ExprKind::Dot(e, n) => erase!(e, n),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => erase!(a, b),
            ExprKind::Not(e) | ExprKind::Neg(e) | ExprKind::Async(e) | ExprKind::Await(e) => {
                e.erase_spans();
            }
            ExprKind::Do(b) => b.erase_spans(),
            ExprKind::If(c, t, e) => erase!(c, t, e),
            ExprKind::Cond(c, a, b) => erase!(c, a, b),
            ExprKind::For(x, xs, b) => erase!(x, xs, b),
            ExprKind::Case(e, arms) => erase!(e, arms),
            ExprKind::Try {
                body,
                catch,
                finally,
            } => erase!(body, catch, finally),
            ExprKind::Command(_, env, parts) => erase!(env, parts),
            ExprKind::Env { args, options, .. } => erase!(args, options),
        }
    }
}

impl EraseSpans for Lambda {
    fn erase_spans(&mut self) {
        erase!(self.type_params, self.params, self.result, self.body);
    }
}

impl EraseSpans for TextPart {
    fn erase_spans(&mut self) {
        match self {
            TextPart::Chunk(span, _) => span.erase_spans(),
            TextPart::Interp(e) | TextPart::Raw(e) => e.erase_spans(),
        }
    }
}

impl EraseSpans for CaseArm {
    fn erase_spans(&mut self) {
        erase!(self.span, self.body);
        match &mut self.heads {
            Some(CaseHeads::Values(es)) => es.erase_spans(),
            Some(CaseHeads::Types(ts)) => ts.erase_spans(),
            None => {}
        }
    }
}

impl EraseSpans for Arg {
    fn erase_spans(&mut self) {
        erase!(self.span, self.value);
    }
}

impl EraseSpans for Block {
    fn erase_spans(&mut self) {
        erase!(self.span, self.stmts);
    }
}

impl EraseSpans for Stmt {
    fn erase_spans(&mut self) {
        self.span = Span::NONE;
        match &mut self.kind {
            StmtKind::Bind { ty, value, .. } => erase!(ty, value),
            StmtKind::Function(_, l) => l.erase_spans(),
            StmtKind::Expr(e) => e.erase_spans(),
        }
    }
}
