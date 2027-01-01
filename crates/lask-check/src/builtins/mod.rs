//! The names the language provides without an import (spec chapter 15).
//! They are listed in `builtins.txt`, with their signatures and their
//! documentation.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use lask_syntax::ast::{DeclKind, SBound, SType, STypeKind};
use lask_syntax::parser::parse_module;
use lask_syntax::token::Name;
use lask_syntax::types::{Bound, Field, NamedBound, Type};

/// The reserved identifier of the standard input (spec 9.3), which is a
/// value and not a function.
pub const STDIN: &str = "stdin";

/// The type aliases no declaration may take the name of (spec 5).
pub const TYPE_ALIASES: &[&str] = &[
    "CommandOption",
    "CommandResult",
    "CommandSchema",
    "CommandSpec",
    "Error",
];

/// A type a built-in alias stands for.
pub fn type_alias(name: &str) -> Option<Type> {
    Some(match name {
        "CommandOption" => Type::command_option(),
        "CommandResult" => Type::command_result(),
        "CommandSchema" => Type::command_schema(),
        "CommandSpec" => Type::command_spec(),
        "Error" => Type::error(),
        _ => return None,
    })
}

/// Whether no declaration, parameter or binding may take this name.
pub fn is_unbindable(name: &str) -> bool {
    name == STDIN
}

/// The symbols with an effect outside the program (spec 15.1), which the
/// environment of a command declaration may reach none of (spec 5).
pub fn is_effectful(name: &str) -> bool {
    const EFFECTFUL: &[&str] = &[
        "run",
        "with_container",
        "read_file",
        "write_file",
        "file_exists",
        "remove_file",
        "make_dir",
        "list_dir",
        "glob",
        "log",
        "uuid",
        "random_string",
        "backoff_jitter",
        "retry",
        "retry_if",
        "until",
        "timeout",
        STDIN,
    ];
    EFFECTFUL.contains(&name)
}

/// The type of a function that may have type parameters. Each use puts
/// types in for them (spec 4.4), which satisfy their bounds (4.2).
#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub vars: Vec<Name>,
    pub params: Vec<Type>,
    pub result: Type,
    pub bounds: BTreeMap<Name, Bound>,
}

impl Scheme {
    pub fn function_type(&self) -> Type {
        Type::fun(self.params.clone(), self.result.clone())
    }
}

/// A built-in symbol.
pub struct Builtin {
    /// The section of the specification that defines it.
    pub section: &'static str,
    /// Its documentation, in Markdown.
    pub paragraphs: Vec<&'static str>,
    signature: &'static str,
    scheme: LazyLock<Option<Scheme>, Box<dyn FnOnce() -> Option<Scheme> + Send>>,
}

impl Builtin {
    /// Its type, unless it is no function, as `stdin` is not.
    pub fn scheme(&self) -> Option<&Scheme> {
        self.scheme.as_ref()
    }

    /// Its documentation with the section it is from, in Markdown.
    pub fn documentation(&self) -> String {
        let section = format!("*Built-in (spec {})*", self.section);
        let paragraphs = self.paragraphs.iter().copied();
        paragraphs
            .chain([&*section])
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// Every built-in symbol, by its name. Each resolves at the lowest rank
/// (spec 7.2), and any but `stdin` can be shadowed: sugar refers to the
/// built-in functions it stands for whatever their names are bound to
/// (7.6).
pub fn all() -> &'static BTreeMap<&'static str, Builtin> {
    static ALL: LazyLock<BTreeMap<&'static str, Builtin>> = LazyLock::new(|| {
        let mut all = BTreeMap::new();
        let mut section = "";
        let mut lines = include_str!("builtins.txt").lines().peekable();
        while let Some(line) = lines.next() {
            if let Some(number) = line.strip_prefix("## ") {
                section = number;
            } else if !line.is_empty() && !line.starts_with('#') {
                let mut paragraphs = Vec::new();
                while let Some(p) = lines.peek().and_then(|l| l.strip_prefix("    ")) {
                    paragraphs.push(p);
                    lines.next();
                }
                let builtin = Builtin {
                    section,
                    paragraphs,
                    signature: line,
                    scheme: LazyLock::new(Box::new(move || parse_signature(line))),
                };
                all.insert(builtin.name(), builtin);
            }
        }
        all
    });
    &ALL
}

impl Builtin {
    fn name(&self) -> &'static str {
        let end = self.signature.find(['<', '(', ':']);
        &self.signature[..end.expect("a signature gives a type")]
    }
}

/// The type of a built-in function.
pub fn scheme(name: &str) -> Option<&'static Scheme> {
    all().get(name)?.scheme()
}

/// Reads `name<T: bound>(A, B): R`.
fn parse_signature(signature: &str) -> Option<Scheme> {
    let (head, result) = signature.rsplit_once("): ")?;
    let (head, params) = head.split_once('(')?;
    let vars = head.find('<').map_or("", |i| &head[i..]);
    let comma = if params.is_empty() { "" } else { ", " };
    let alias = format!("type F{vars} = Function<{params}{comma}{result}>");
    let parsed = parse_module("builtins.txt", &alias);
    let mut module = parsed.unwrap_or_else(|e| panic!("{signature}: {e:?}"));
    let DeclKind::TypeAlias(_, vars, body) = module.decls.remove(0).kind else {
        unreachable!("the declaration is an alias")
    };
    let bounds = vars.iter().filter_map(|v| {
        let bound = match v.bound.as_ref()? {
            SBound::Named(n) => Bound::Named(NamedBound::from_text(&n.value)?),
            SBound::Type(t) => Bound::Type(type_of(t)),
            _ => return None,
        };
        Some((v.name.value.clone(), bound))
    });
    let bounds = bounds.collect();
    let Type::Fun(params, result) = type_of(&body) else {
        unreachable!("the alias is of a function type")
    };
    Some(Scheme {
        vars: vars.into_iter().map(|v| v.name.value).collect(),
        params: params.to_vec(),
        result: (*result).clone(),
        bounds,
    })
}

/// The type that is written in a signature, where a name is a type
/// parameter or a built-in alias.
fn type_of(t: &SType) -> Type {
    match &t.kind {
        STypeKind::Any => Type::Any,
        STypeKind::Number => Type::Number,
        STypeKind::String => Type::String,
        STypeKind::Bool => Type::Bool,
        STypeKind::Null => Type::Null,
        STypeKind::Void => Type::Void,
        STypeKind::Environment => Type::Environment,
        STypeKind::Runnable => Type::Runnable,
        STypeKind::Array(e) => Type::array(type_of(e)),
        STypeKind::Map(k, v) => Type::map(type_of(k), type_of(v)),
        STypeKind::AsyncHandle(e) => Type::handle(type_of(e)),
        STypeKind::Function(ps, r) => {
            Type::fun(ps.iter().map(type_of).collect::<Vec<_>>(), type_of(r))
        }
        STypeKind::Record(fields) => Type::record(fields.iter().map(|f| {
            let ty = type_of(&f.ty);
            let optional = f.optional;
            (f.name.value.clone(), Field { optional, ty })
        })),
        STypeKind::Union(ts) => Type::union(ts.iter().map(type_of)),
        STypeKind::Named(_, name, _) => type_alias(name).unwrap_or_else(|| Type::Var(name.clone())),
        STypeKind::Refined(_, t, _) => type_of(t),
    }
}
