//! What a module has to propose to a shell (spec 11.13), as its source
//! tells by itself.

use std::collections::BTreeMap;

use lask_syntax::ast::{
    Decl, DeclKind, Expr, ExprKind, Module, ParamKind as Written, SType, STypeKind,
};
use lask_syntax::parser::parse_module_with_comments;
use lask_syntax::span::Span;
use lask_syntax::token::Name;

use crate::help::{declared_name, doc_of, is_function, parameters};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outline {
    /// The top-level values, of which some are functions.
    pub functions: Vec<Function>,
    /// The command words, each with the environment as it is written, or
    /// with the module it is from.
    pub commands: Vec<(String, Option<String>)>,
    /// The keys written in each map.
    pub maps: BTreeMap<String, Vec<String>>,
    /// What it re-exports: the name it publishes, the name there, and the
    /// path of the module.
    pub reexports: Vec<(String, String, String)>,
    /// The namespaces it re-exports, with the paths of the modules.
    pub namespaces: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub is_callable: bool,
    /// Marked `@hidden`.
    pub hidden: bool,
    pub internal: bool,
    pub summary: Option<String>,
    pub params: Vec<Param>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    pub is_environment: bool,
    pub ty: Option<String>,
    pub doc: Option<String>,
    pub values: Values,
    /// Whether the command line gives it without a value (spec 11.2).
    pub flag: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    Positional,
    Variadic,
    Keyword,
}

/// What a parameter can be given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Values {
    Unknown,
    OneOf(Vec<String>),
    /// The keys of a map of the module.
    KeysOf(String),
    Path(Paths),
}

/// Which paths there are to choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paths {
    Any,
    Directories,
    /// Directories, and the files that end in this.
    Suffix(String),
}

impl Function {
    /// Whether the command line can call it and is to say so. One with a
    /// positional parameter that is an environment gets no argument for it
    /// (spec 11.2).
    pub fn is_offered(&self) -> bool {
        let needs_environment = |p: &Param| p.kind == ParamKind::Positional && p.is_environment;
        let is_open = self.is_callable && !self.hidden && !self.internal;
        is_open && !self.params.iter().any(needs_environment)
    }
}

impl Outline {
    /// One that does not parse, as while it is edited, is read by its
    /// lines.
    pub fn of(path: &str, source: &str) -> Outline {
        match parse_module_with_comments(path, source) {
            Ok((module, comments)) => Outline::of_module(source, &module, &comments),
            Err(_) => Outline::of_lines(source),
        }
    }

    fn of_module(source: &str, module: &Module, comments: &[Span]) -> Outline {
        let mut outline = Outline::default();
        for decl in &module.decls {
            if let Some(name) = declared_name(decl) {
                let internal = module.internal.contains(name);
                let function = function(source, comments, decl, name, internal);
                outline.functions.push(function);
            }
            match &decl.kind {
                DeclKind::Command { words, on, .. } => {
                    let env = on.span.text(source).trim().to_string();
                    let env = (!env.is_empty()).then_some(env);
                    let words = words.iter().map(|w| (w.value.to_string(), env.clone()));
                    outline.commands.extend(words);
                }
                DeclKind::ImportCommands(words, from)
                | DeclKind::ExportCommandsFrom(words, from) => {
                    let words = words
                        .iter()
                        .map(|w| (w.value.to_string(), Some(imported(from))));
                    outline.commands.extend(words);
                }
                DeclKind::Value(value) => {
                    if let ExprKind::Object(fields) = &*value.body.kind {
                        let keys = fields.iter().map(|(key, _)| key.value.to_string());
                        outline.maps.insert(value.name.to_string(), keys.collect());
                    }
                }
                DeclKind::ExportFrom(specs, from) => {
                    let names = specs.iter().map(|s| {
                        (
                            s.bound_name().to_string(),
                            s.name.to_string(),
                            from.to_string(),
                        )
                    });
                    outline.reexports.extend(names);
                }
                DeclKind::ExportNamespace(name, from) => {
                    outline
                        .namespaces
                        .push((name.to_string(), from.to_string()));
                }
                _ => {}
            }
        }
        outline
    }

    /// The heads of the declarations that begin a line, with the keyword
    /// parameters on it.
    fn of_lines(source: &str) -> Outline {
        let mut outline = Outline::default();
        for line in source.lines() {
            outline.functions.extend(function_of_line(line));
            outline.commands.extend(commands_of_line(line));
            if let ["export", "*", "as", name, "from", from] =
                line.split_whitespace().collect::<Vec<_>>()[..]
            {
                outline
                    .namespaces
                    .push((name.into(), unquoted(from).into()));
            }
            let export = line.strip_prefix("export").and_then(braced);
            if let Some((names, from)) = export {
                let Some(from) = from.strip_prefix("from") else {
                    continue;
                };
                let from = unquoted(from.trim());
                for name in names.split(',') {
                    let (original, name) = match name.split_whitespace().collect::<Vec<_>>()[..] {
                        [name] => (name, name),
                        [original, "as", name] => (original, name),
                        _ => continue,
                    };
                    let export = (name.into(), original.into(), from.into());
                    outline.reexports.push(export);
                }
            }
        }
        outline
    }
}

/// How a command word of another module is described: its environment is
/// not in this one.
fn imported(from: &str) -> String {
    format!("from \"{from}\"")
}

fn function(source: &str, comments: &[Span], decl: &Decl, name: &Name, internal: bool) -> Function {
    let doc = doc_of(source, comments, decl);
    let params = parameters(decl).iter().map(|param| {
        let ty = param.ty.as_ref();
        let of_param = |(name, _): &&(String, String)| **name == *param.name;
        let tag = doc.complete.iter().find(|(name, _)| **name == *param.name);
        Param {
            name: param.name.to_string(),
            kind: match param.kind {
                Written::Positional => ParamKind::Positional,
                Written::Variadic => ParamKind::Variadic,
                Written::Keyword(_) => ParamKind::Keyword,
            },
            is_environment: ty
                .is_some_and(|ty| matches!(ty.kind, STypeKind::Environment | STypeKind::Runnable)),
            ty: ty.map(SType::to_string),
            doc: doc.params.iter().find(of_param).map(|(_, doc)| doc.clone()),
            values: match tag {
                Some((_, words)) => tagged(words),
                None if ty.is_some_and(|ty| ty.kind == STypeKind::Bool) => {
                    Values::OneOf(vec!["true".into(), "false".into()])
                }
                None => Values::Unknown,
            },
            flag: matches!(&param.kind, Written::Keyword(default) if is_flag(ty, default.as_ref())),
        }
    });
    Function {
        name: name.to_string(),
        is_callable: is_function(decl),
        hidden: doc.hidden,
        internal,
        params: params.collect(),
        summary: doc.summary,
    }
}

/// Whether a keyword parameter is a flag, by its annotation or else by its
/// default.
fn is_flag(ty: Option<&SType>, default: Option<&Expr>) -> bool {
    match ty.map(|ty| &ty.kind) {
        Some(STypeKind::Bool) => true,
        Some(STypeKind::Union(types)) => matches!(
            &types.iter().map(|t| &t.kind).collect::<Vec<_>>()[..],
            [STypeKind::Bool, STypeKind::Null] | [STypeKind::Null, STypeKind::Bool]
        ),
        Some(_) => false,
        None => default.is_some_and(|e| matches!(&*e.kind, ExprKind::Bool(_))),
    }
}

/// What a `@complete` tag says (spec 3.1). One of a kind that is not known
/// says nothing.
fn tagged(words: &[String]) -> Values {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match &words[..] {
        ["@keys", map] => Values::KeysOf(map.to_string()),
        ["@dir"] => Values::Path(Paths::Directories),
        ["@file", pattern] if pattern.starts_with("*.") => {
            Values::Path(Paths::Suffix(pattern[1..].into()))
        }
        ["@file", ..] => Values::Path(Paths::Any),
        [] => Values::Unknown,
        words if words.iter().any(|word| word.starts_with('@')) => Values::Unknown,
        words => Values::OneOf(words.iter().map(|word| word.to_string()).collect()),
    }
}

// By lines ------------------------------------------------------------------

/// What is in the braces that a text begins with, and what follows them.
fn braced(text: &str) -> Option<(&str, &str)> {
    let (inside, after) = text.trim_start().strip_prefix('{')?.split_once('}')?;
    Some((inside, after.trim()))
}

fn unquoted(text: &str) -> &str {
    text.trim_matches('"')
}

fn commands_of_line(line: &str) -> Vec<(String, Option<String>)> {
    let heads = [
        "command",
        "export command",
        "internal command",
        "import command",
    ];
    let after = heads.iter().find_map(|head| line.strip_prefix(head));
    let Some((words, after)) = after.and_then(braced) else {
        return vec![];
    };
    let env = after.strip_prefix("on ").map(|env| env.trim().to_string());
    let from = after.strip_prefix("from ");
    let about = env.or_else(|| from.map(|from| imported(unquoted(from.trim()))));
    let words = words.split(',').map(|word| unquoted(word.trim()));
    words
        .filter(|word| !word.is_empty() && !word.contains('"'))
        .map(|word| (word.into(), about.clone()))
        .collect()
}

fn function_of_line(line: &str) -> Option<Function> {
    line.starts_with(|c: char| c == '_' || c.is_ascii_lowercase())
        .then_some(())?;
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let (name, body) = line.split_at(line.find(|c| !is_name(c)).unwrap_or(line.len()));
    let body = body.trim_start_matches(' ');
    if !body.starts_with(['(', '=', ':']) {
        return None;
    }
    let mut params: Vec<Param> = vec![];
    for option in body
        .split([' ', ',', '('])
        .filter_map(|w| w.strip_prefix("--"))
    {
        let name: String = option.chars().take_while(|c| is_name(*c)).collect();
        if !name.is_empty() && !params.iter().any(|p| p.name == name) {
            params.push(Param {
                name,
                kind: ParamKind::Keyword,
                is_environment: false,
                ty: None,
                doc: None,
                values: Values::Unknown,
                flag: false,
            });
        }
    }
    Some(Function {
        name: name.into(),
        is_callable: body.starts_with('('),
        hidden: false,
        internal: false,
        summary: None,
        params,
    })
}
