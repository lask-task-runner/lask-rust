//! What `--help` says of a function, and of the functions of a module (spec
//! 11.6).
//!
//! The names, the kinds and the defaults of the parameters are from the
//! syntax, the types from the check, and the prose from the documentation
//! comment (3.1). Nothing is evaluated: a default is shown as it is
//! written.

use std::collections::BTreeSet;
use std::sync::Arc;

use lask_check::core::{Contract, CoreKind, Lambda, aliased_type, refined_type};
use lask_check::elaborate::CoreDecl;
use lask_check::loader::read_source;
use lask_check::resolve::{Key, entry_public_values, internal_declared_in};
use lask_compile::confirm::{describe_rule, rule_for};
use lask_compile::{Partial, compile_partial};
use lask_syntax::ast::{Decl, DeclKind, ExprKind, Param, ParamKind, SType, STypeKind, TypeParam};
use lask_syntax::doc::{Doc, block_above};
use lask_syntax::json::Json;
use lask_syntax::lexer::lex_with_comments;
use lask_syntax::span::Span;
use lask_syntax::text::{cli_path, namespaces_of, snake_to_kebab};
use lask_syntax::token::Name;
use lask_syntax::types::{Type, var_display};

use crate::codec::is_flag;
use crate::common::{Common, Done, INVALID, integer, or_null, print, say, strings};
use crate::functions::{Named, internal, no_such_function, not_a_function};
use crate::reached::{EnvRef, environments};
use crate::table::columns;

/// A declaration of a value, with its source.
struct Described {
    /// The name the module publishes, which a re-export may have changed.
    name: Name,
    module: String,
    source: Arc<str>,
    comments: Arc<[Span]>,
    decl: Decl,
    key: Key,
}

/// The parameters of a function, or of a value that is a lambda.
pub fn parameters(decl: &Decl) -> &[Param] {
    match &decl.kind {
        DeclKind::Function(f) => &f.params,
        DeclKind::Value(v) => match &*v.body.kind {
            ExprKind::Lambda(l) => &l.params,
            _ => &[],
        },
        _ => &[],
    }
}

/// Whether a declaration is written as a function.
pub fn is_function(decl: &Decl) -> bool {
    match &decl.kind {
        DeclKind::Function(_) => true,
        DeclKind::Value(v) => matches!(&*v.body.kind, ExprKind::Lambda(_)),
        _ => false,
    }
}

fn type_params(decl: &Decl) -> &[TypeParam] {
    match &decl.kind {
        DeclKind::Function(f) => &f.type_params,
        DeclKind::Value(v) => match &*v.body.kind {
            ExprKind::Lambda(l) => &l.type_params,
            _ => &[],
        },
        _ => &[],
    }
}

/// The type of the result as it is annotated.
fn written_result(decl: &Decl) -> Option<&SType> {
    match &decl.kind {
        DeclKind::Function(f) => f.result.as_ref(),
        DeclKind::Value(v) if parameters(decl).is_empty() => v.ty.as_ref(),
        _ => None,
    }
}

pub fn declared_name(decl: &Decl) -> Option<&Name> {
    match &decl.kind {
        DeclKind::Function(f) => Some(&f.name),
        DeclKind::Value(v) => Some(&v.name),
        _ => None,
    }
}

/// The documentation of a declaration.
pub fn doc_of(source: &str, comments: &[Span], decl: &Decl) -> Doc {
    let at = decl.span.start();
    let block = at.and_then(|at| block_above(source, comments, at.line));
    block.map_or_else(Doc::default, |block| Doc::parse(&block))
}

struct ParamHelp {
    name: Name,
    kind: Kind,
    /// None when the module did not check far enough to tell.
    ty: Option<String>,
    /// As the usage has it: without the predicates of a refinement (4.7).
    usage_type: Option<String>,
    default: Option<String>,
    required: bool,
    flag: bool,
    secret: bool,
    doc: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Positional,
    Variadic,
    Keyword,
}

impl Kind {
    fn prefix(self) -> &'static str {
        match self {
            Kind::Positional => "",
            Kind::Variadic => "...",
            Kind::Keyword => "--",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Kind::Positional => "positional",
            Kind::Variadic => "variadic",
            Kind::Keyword => "keyword",
        }
    }
}

struct FunctionHelp {
    name: Name,
    /// The type parameters with their bounds (4.2). They are shown where the
    /// function is described, and not in what is to be typed.
    type_params: Vec<String>,
    module: String,
    line: Option<u32>,
    doc: Doc,
    params: Vec<ParamHelp>,
    result: Option<String>,
    environments: Vec<EnvRef>,
    /// A plain value is not one.
    is_function: bool,
    /// What the project file asks before it runs (spec 5).
    confirm: Option<String>,
}

/// What the check found of a declaration.
struct Checked<'c> {
    decl: &'c CoreDecl,
    lambda: Option<&'c Lambda>,
}

impl<'c> Checked<'c> {
    fn of(decl: &'c CoreDecl) -> Checked<'c> {
        let lambda = match &*decl.core.kind {
            CoreKind::Lambda(lambda) => Some(&**lambda),
            _ => None,
        };
        Checked { decl, lambda }
    }

    fn contract(&self, parameter: &Name) -> Option<&'c Contract> {
        let mut checks = self.lambda?.checks.iter();
        let check = checks.find(|c| c.name == *parameter)?;
        Some(&check.contract)
    }

    fn result(&self, has_params: bool) -> Option<String> {
        match &self.decl.ty {
            Type::Fun(_, result) => {
                let contract = match self.lambda.map(|l| &*l.body.kind) {
                    Some(CoreKind::Check(_, contract, _)) => Some(&**contract),
                    _ => None,
                };
                Some(refined_type(result, contract))
            }
            ty if !has_params => {
                let contract = self.decl.contract().map(|k| &**k);
                Some(refined_type(ty, contract))
            }
            _ => None,
        }
    }
}

impl Described {
    fn help(&self, partial: &Partial, environments: Vec<EnvRef>) -> FunctionHelp {
        let core = partial.core.as_ref();
        let checked = core.and_then(|c| c.decls.get(&self.key));
        let checked = checked.map(|d| Checked::of(d));
        let doc = doc_of(&self.source, &self.comments, &self.decl);
        let written = type_params(&self.decl).iter().map(|p| match &p.bound {
            Some(bound) => format!("{}: {bound}", p.name.value),
            None => p.name.value.to_string(),
        });
        // Those that inference made (4.3) come after.
        let vars = checked.iter().flat_map(|c| &c.decl.type_vars);
        let inferred = vars.filter(|v| v.ends_with('%')).map(|v| {
            let bound = checked.as_ref().and_then(|c| c.decl.bounds.get(v));
            let bound = bound.map_or(String::new(), |b| format!(": {b}"));
            format!("{}{bound}", var_display(v))
        });
        let written_params = parameters(&self.decl);
        let params = (written_params.iter())
            .map(|p| self.param(p, checked.as_ref(), &doc))
            .collect();
        let result = match &checked {
            Some(checked) => checked.result(!written_params.is_empty()),
            None => written_result(&self.decl).map(SType::to_string),
        };
        let is_function = is_function(&self.decl)
            || checked
                .as_ref()
                .is_some_and(|c| matches!(c.decl.ty, Type::Fun(..)));
        let program = partial.program.as_ref();
        let rule = program.and_then(|p| rule_for(p, &partial.scopes, &self.key));
        FunctionHelp {
            name: self.name.clone(),
            type_params: written.chain(inferred).collect(),
            module: self.module.clone(),
            line: self.decl.span.start().map(|at| at.line),
            doc,
            params,
            result,
            environments,
            is_function,
            confirm: rule.map(|(_, rule)| describe_rule(rule)),
        }
    }

    fn param(&self, p: &Param, checked: Option<&Checked>, doc: &Doc) -> ParamHelp {
        let params = checked.and_then(|c| c.decl.params.as_ref());
        let contract = checked.and_then(|c| c.contract(&p.name));
        let (kind, ty) = match &p.kind {
            ParamKind::Positional => (Kind::Positional, params.map(|ps| &ps.positional)),
            ParamKind::Variadic => (Kind::Variadic, None),
            ParamKind::Keyword(_) => (Kind::Keyword, params.map(|ps| &ps.keywords)),
        };
        let ty = match (kind, params) {
            (Kind::Variadic, Some(params)) => params
                .variadic
                .as_ref()
                .map(|(_, t)| Type::array(t.clone())),
            _ => ty
                .and_then(|all| all.iter().find(|(n, _)| *n == p.name))
                .map(|(_, t)| t.clone()),
        };
        let written = p.ty.as_ref().filter(|_| params.is_none());
        let unrefined = written.map(|t| match &t.kind {
            STypeKind::Refined(_, base, _) => base.to_string(),
            _ => t.to_string(),
        });
        let shown = match &ty {
            Some(ty) => Some(refined_type(ty, contract)),
            None => written.map(SType::to_string),
        };
        let usage_type = match &ty {
            Some(ty) if kind != Kind::Variadic => Some(aliased_type(ty, contract)),
            Some(_) => shown.clone(),
            None => unrefined,
        };
        let default = match &p.kind {
            ParamKind::Keyword(default) => default.as_ref(),
            _ => None,
        };
        let flag = match &ty {
            Some(ty) => is_flag(ty),
            None => written.is_some_and(|t| ["Bool", "Bool | Null"].contains(&&*t.to_string())),
        };
        let described = doc.params.iter().find(|(name, _)| **name == *p.name);
        ParamHelp {
            name: p.name.clone(),
            kind,
            ty: shown,
            usage_type,
            required: matches!(p.kind, ParamKind::Keyword(None)),
            flag: kind == Kind::Keyword && flag,
            secret: p.secret,
            // What a secret is bound to is never shown (spec 12.8).
            default: default
                .map(|e| match p.secret {
                    true => "<secret>".into(),
                    false => e.span.text(&self.source).trim().to_string(),
                })
                .filter(|text| !text.is_empty()),
            doc: described.map(|(_, text)| text.clone()),
        }
    }
}

// Text ----------------------------------------------------------------------

fn section(title: &str, lines: impl IntoIterator<Item = String>) -> String {
    let mut out = title.to_string();
    for line in lines {
        out.push_str(&format!("\n  {line}"));
    }
    out
}

fn described(line: String, doc: Option<&String>) -> Vec<String> {
    let doc = doc.into_iter().flat_map(|d| d.lines());
    [line]
        .into_iter()
        .chain(doc.map(|l| format!("    {l}")))
        .collect()
}

impl ParamHelp {
    fn usage(&self) -> String {
        let name = snake_to_kebab(&self.name);
        match self.kind {
            Kind::Positional => format!("<{name}>"),
            Kind::Variadic => format!("[<{name}> ...]"),
            Kind::Keyword => {
                let ty = self.usage_type.as_deref().unwrap_or("?");
                let given = match self.flag {
                    true => format!("--{name}"),
                    false => format!("--{name} <{ty}>"),
                };
                match self.required {
                    true => given,
                    false => format!("[{given}]"),
                }
            }
        }
    }

    fn lines(&self) -> Vec<String> {
        let signature = self.signature(&snake_to_kebab(&self.name), " : ");
        let required = if self.required { "  (required)" } else { "" };
        described(format!("{signature}{required}"), self.doc.as_ref())
    }

    fn signature(&self, name: &str, colon: &str) -> String {
        let ty = self.ty.as_deref().unwrap_or("?");
        let default = self
            .default
            .as_ref()
            .map_or(String::new(), |d| format!(" = {d}"));
        format!("{}{name}{colon}{ty}{default}", self.kind.prefix())
    }
}

impl FunctionHelp {
    /// Its name as the command line writes it, with its type parameters.
    fn title(&self) -> String {
        match self.type_params.is_empty() {
            true => cli_path(&self.name),
            false => format!("{}<{}>", cli_path(&self.name), self.type_params.join(", ")),
        }
    }

    fn text(&self, verb: &str) -> String {
        let mut sections = vec![match &self.doc.summary {
            Some(summary) => format!("{} - {summary}", self.title()),
            None => self.title(),
        }];
        let usage: Vec<String> = [format!("lask {verb} {}", cli_path(&self.name))]
            .into_iter()
            .chain(self.params.iter().map(ParamHelp::usage))
            .collect();
        sections.push(section("Usage:", [usage.join(" ")]));
        sections.extend(self.doc.description.clone().filter(|d| !d.is_empty()));
        if !self.params.is_empty() {
            let lines = self.params.iter().flat_map(ParamHelp::lines);
            sections.push(section("Parameters:", lines));
        }
        if let Some(ty) = &self.result {
            let lines = described(ty.clone(), self.doc.returns.as_ref());
            sections.push(section("Returns:", lines));
        }
        if let Some(asks) = &self.confirm {
            let how = "(lask.json); pass --confirm to approve without a terminal";
            sections.push(section("Confirmation:", [format!("{asks} {how}")]));
        }
        // That a function runs on the host only says nothing.
        if self.environments.iter().any(|e| e.kind != "local") {
            let rows = self.environments.iter();
            let rows: Vec<_> = rows.map(|e| vec![e.head.clone(), e.kind.into()]).collect();
            sections.push(section("Environments:", columns(&rows)));
        }
        if !self.doc.examples.is_empty() {
            let lines = self.doc.examples.iter().flat_map(|e| e.lines());
            sections.push(section("Examples:", lines.map(str::to_string)));
        }
        if let Some(line) = self.line {
            sections.push(format!("Defined at {}:{line}", self.module));
        }
        sections.join("\n\n")
    }

    /// Whether a listing has it.
    fn is_listed(&self) -> bool {
        self.is_function && !self.doc.hidden
    }

    fn json(&self) -> Json {
        let param = |p: &ParamHelp| {
            Json::object([
                ("name", Json::String(p.name.clone())),
                ("kind", Json::string(p.kind.text())),
                ("type", or_null(p.ty.as_ref())),
                ("default", or_null(p.default.as_ref())),
                ("required", Json::Bool(p.required)),
                ("secret", Json::Bool(p.secret)),
                ("doc", or_null(p.doc.as_ref())),
            ])
        };
        let environment = |e: &EnvRef| {
            Json::object([
                ("environment", Json::string(e.head.as_str())),
                ("kind", Json::string(e.kind)),
            ])
        };
        let location = |line: u32| Json::object([("line", integer(line)), ("column", integer(1))]);
        let result = |ty: &String| {
            Json::object([
                ("type", Json::string(ty.as_str())),
                ("doc", or_null(self.doc.returns.as_ref())),
            ])
        };
        Json::object([
            ("kind", Json::string("function-help")),
            ("module", Json::string(self.module.as_str())),
            ("function", Json::String(self.name.clone())),
            ("location", self.line.map_or(Json::Null, location)),
            ("summary", or_null(self.doc.summary.as_ref())),
            ("description", or_null(self.doc.description.as_ref())),
            (
                "params",
                Json::Array(self.params.iter().map(param).collect()),
            ),
            ("returns", self.result.as_ref().map_or(Json::Null, result)),
            (
                "environments",
                Json::Array(self.environments.iter().map(environment).collect()),
            ),
            ("examples", strings(&self.doc.examples)),
            ("confirm", or_null(self.confirm.as_ref())),
        ])
    }

    /// `build(target: String, --out: String = "dist"): String`
    fn signature(&self) -> String {
        let params: Vec<String> = (self.params.iter())
            .map(|p| p.signature(&p.name, ": "))
            .collect();
        let result = self
            .result
            .as_ref()
            .map_or(String::new(), |t| format!(": {t}"));
        format!("{}({}){result}", self.name, params.join(", "))
    }
}

/// The functions of a module, or of a namespace in it.
fn list(common: &Common, of: &str, all: &[FunctionHelp]) -> Option<String> {
    let listed = all.iter().filter(|f| f.is_listed());
    if common.json() {
        let entry = |f: &FunctionHelp| {
            Json::object([
                ("name", Json::String(f.name.clone())),
                ("summary", or_null(f.doc.summary.as_ref())),
                ("signature", Json::string(f.signature())),
            ])
        };
        common.print_json(&Json::object([
            ("kind", Json::string("function-list")),
            ("module", Json::string(common.module.as_str())),
            ("functions", Json::Array(listed.map(entry).collect())),
        ]));
        return None;
    }
    let row = |f: &FunctionHelp| vec![f.title(), f.doc.summary.clone().unwrap_or_default()];
    let rows: Vec<Vec<String>> = listed.map(row).collect();
    (!rows.is_empty()).then(|| section(&format!("Functions in {of}:"), columns(&rows)))
}

// The command ---------------------------------------------------------------

/// The public values of the module, and of the modules it re-exports from,
/// each described by the file that declares it. Of a module whose program
/// cannot be loaded, only its own are known.
fn public_declarations(common: &Common, partial: &Partial) -> Vec<Described> {
    if let Some(program) = &partial.program {
        let public = entry_public_values(program, &partial.scopes);
        let describe = |(name, key): (Name, Key)| {
            let module = program.modules.get(&key.0)?;
            let mut decls = module.module.decls.iter();
            Some(Described {
                decl: decls.find(|d| declared_name(d) == Some(&key.1))?.clone(),
                module: match key.0 == program.entry {
                    true => common.module.clone(),
                    false => key.0.to_string(),
                },
                source: module.source.clone(),
                comments: module.comments.clone(),
                name,
                key,
            })
        };
        return public.into_iter().filter_map(describe).collect();
    }
    let Some(module) = &partial.module else {
        return vec![];
    };
    let source = read_source(&common.module).unwrap_or_default();
    let lexed = lex_with_comments(&common.module, &source);
    let comments: Arc<[Span]> = lexed.map_or_else(|_| [].into(), |(_, comments)| comments.into());
    let describe = |decl: &Decl| {
        let name = declared_name(decl).filter(|n| !module.internal.contains(*n))?;
        Some(Described {
            name: name.clone(),
            module: common.module.clone(),
            source: source.clone(),
            comments: comments.clone(),
            decl: decl.clone(),
            key: (common.module.as_str().into(), name.clone()),
        })
    };
    module.decls.iter().filter_map(describe).collect()
}

/// `lask run --help` and `lask run <function> --help`. Errors of the module
/// do not hide the help: its usage is wanted most when it does not compile.
pub fn help(common: &Common, verb: &str, options: &str, words: &[String]) -> Done {
    let (errors, partial) = compile_partial(&lask_check::loader::Files, &common.module);
    if !errors.is_empty() {
        say(&common.diagnostics(&errors));
    }
    let public = public_declarations(common, &partial);
    let of = |d: &Described| d.help(&partial, vec![]);
    if words.is_empty() {
        print(options);
        let all: Vec<FunctionHelp> = public.iter().map(of).collect();
        if let Some(list) = list(common, &common.module, &all) {
            print(&format!("\n{list}"));
        }
        return Ok(());
    }
    if partial.module.is_none() {
        return Err(INVALID);
    }
    let namespaces: BTreeSet<String> = namespaces_of(public.iter().map(|d| &d.name));
    let named = Named::read(&namespaces, words);
    let name = &*named.name;
    if namespaces.contains(name) {
        let inside = |d: &&Described| {
            d.name
                .strip_prefix(name)
                .is_some_and(|n| n.starts_with('.'))
        };
        let all: Vec<FunctionHelp> = public.iter().filter(inside).map(of).collect();
        if let Some(list) = list(common, &cli_path(name), &all) {
            print(&list);
        }
        return Ok(());
    }
    let Some(found) = public.iter().find(|d| *d.name == *name) else {
        let module = match &partial.program {
            Some(program) => internal_declared_in(program, name),
            None => None,
        };
        if let Some(module) = module {
            return Err(internal(common, &named.words, &module));
        }
        let functions = public.iter().filter(|d| of(d).is_function);
        let functions: Vec<&Name> = functions.map(|d| &d.name).collect();
        return Err(no_such_function(common, &named.words, &functions));
    };
    if !of(found).is_function {
        return Err(not_a_function(common, &named.words));
    }
    let core = partial.core.as_ref();
    let environments = core.map_or(BTreeSet::new(), |c| environments(c, &found.key));
    let help = found.help(&partial, environments.into_iter().collect());
    if common.json() {
        common.print_json(&help.json());
    } else {
        print(&help.text(verb));
    }
    Ok(())
}
