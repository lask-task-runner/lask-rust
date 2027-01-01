//! Confirmation before a dangerous task runs (spec 5, 11.2).
//!
//! The project file names the functions that ask for a typed
//! confirmation, and may do so only for some values of their arguments.
//! Those names are checked against the program, so that a protection never
//! silently stops applying. It prevents mistakes of operation, and is no
//! security boundary.

use std::collections::BTreeMap;

use lask_check::core::CoreKind;
use lask_check::deps::file::{ConfirmRule, PROJECT_FILE};
use lask_check::elaborate::{CoreDecl, CoreProgram};
use lask_check::loader::Program;
use lask_check::paths::join;
use lask_check::resolve::{Key, Scopes, entry_public_values};
use lask_eval::cast::cast;
use lask_eval::json::{from_json, plain_text, to_json};
use lask_eval::value::Value;
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::json::Json;
use lask_syntax::span::Span;
use lask_syntax::token::Name;
use lask_syntax::types::Type;

/// What to ask before a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub function: Name,
    /// The arguments that matched a condition, as `name=value`.
    pub matched: Vec<String>,
    /// What has to be typed.
    pub phrase: String,
}

/// Every entry of `confirm` in the project file, checked against the
/// program: the function is there and is public, the parameters that
/// `when` names are, its values are of their types, and the parameters
/// that `phrase` interpolates are there. Whether anything calls the
/// function does not matter.
pub fn check_confirm(program: &Program, scopes: &Scopes, core: &CoreProgram) -> Vec<Diagnostic> {
    let Some(project) = &program.project else {
        return vec![];
    };
    let public = entry_public_values(program, scopes);
    let mut errors = Vec::new();
    for (name, rule) in &project.confirm {
        let error = |why: String| {
            let span = match rule.at {
                Some(at) => Span::between(&join(&program.base, PROJECT_FILE).into(), at, at),
                None => Span::NONE,
            };
            let code = ErrorCode::ModuleConfirmTarget;
            let message = format!("confirm '{name}': {why}");
            Diagnostic::new(code, Stage::Static, span, message)
        };
        let key = public.iter().find(|(n, _)| n == name).map(|(_, key)| key);
        let Some(decl) = key.and_then(|key| core.decls.get(key)) else {
            let why = format!("no public function of that name in {}", program.entry);
            errors.push(error(why).suggesting(name, public.iter().map(|(n, _)| n)));
            continue;
        };
        let read = rule.phrase.as_deref().map_or(vec![], interpolated);
        let Some(named) = parameter_types(decl) else {
            if !rule.when.is_empty() || !read.is_empty() {
                let why = format!("'{name}' takes no named parameters to refer to");
                errors.push(error(why));
            }
            continue;
        };
        for (parameter, values) in &rule.when {
            let Some(ty) = named.get(parameter) else {
                let why =
                    format!("'when' names '{parameter}', which is not a parameter of '{name}'");
                errors.push(error(why).suggesting(parameter, parameters(decl)));
                continue;
            };
            for value in values {
                if let Some(why) = misfit(parameter, ty, value) {
                    errors.push(error(format!("'when' value {}{why}", json_text(value))));
                }
            }
        }
        for parameter in read {
            if !named.contains_key(parameter) {
                errors.push(error(format!(
                    "'phrase' interpolates '{parameter}', which is not a parameter of '{name}'"
                )));
            }
        }
    }
    errors
}

fn misfit(parameter: &str, ty: &Type, value: &Json) -> Option<String> {
    match from_json(value) {
        Err(n) => Some(format!(
            " has the number {n}, outside the range of Number (about 1.8e308)"
        )),
        Ok(value) => {
            let mismatch = cast(ty, &value).err()?;
            Some(format!(" does not fit the type of '{parameter}'{mismatch}"))
        }
    }
}

/// The rule that applies to a declaration, with the name it is public by.
/// A rule belongs to the declaration that its name resolves to, so that a
/// re-export is the same function.
pub fn rule_for<'p>(
    program: &'p Program,
    scopes: &Scopes,
    key: &Key,
) -> Option<(&'p Name, &'p ConfirmRule)> {
    let public = entry_public_values(program, scopes);
    let is_it = |name: &Name| {
        public
            .iter()
            .find(|(n, _)| n == name)
            .is_some_and(|(_, k)| k == key)
    };
    let mut rules = program.project.as_ref()?.confirm.iter();
    rules.find(|(name, _)| is_it(name))
}

/// Whether a call by the command line with these arguments asks for
/// confirmation, and what. A keyword argument it leaves out has its
/// default when that is a literal. Any other default is known only once
/// the run has started, so a condition on it is taken to hold: a check
/// that cannot tell asks.
pub fn confirmation(
    name: &Name,
    rule: &ConfirmRule,
    decl: &CoreDecl,
    positional: &[Value],
    keywords: &[(Name, Value)],
) -> Option<Prompt> {
    let given = bound_arguments(decl, positional, keywords);
    let mut matched = Vec::new();
    for (parameter, values) in &rule.when {
        let value = given.get(parameter).and_then(Option::as_ref);
        if value.is_none_or(|v| values.contains(&to_json(v))) {
            matched.push((parameter, value));
        }
    }
    if matched.is_empty() && !rule.when.is_empty() {
        return None;
    }
    let phrase = match &rule.phrase {
        Some(phrase) => interpolate(&given, phrase),
        None => matched.iter().find_map(|(_, v)| v.map(plain_text)),
    };
    let shown = matched.iter().map(|(parameter, value)| match value {
        Some(value) => format!("{parameter}={}", plain_text(value)),
        None => format!("{parameter}=<default>"),
    });
    Some(Prompt {
        function: name.clone(),
        matched: shown.collect(),
        phrase: phrase.unwrap_or_else(|| name.to_string()),
    })
}

/// What a rule asks, for help and hover: `requires confirmation when env
/// is prod or production`.
pub fn describe_rule(rule: &ConfirmRule) -> String {
    let condition = |(parameter, values): &(Name, Vec<Json>)| {
        let values: Vec<String> = values.iter().map(json_text).collect();
        format!("{parameter} is {}", values.join(" or "))
    };
    let conditions: Vec<String> = rule.when.iter().map(condition).collect();
    match &conditions[..] {
        [] => "requires confirmation".into(),
        all => format!("requires confirmation when {}", all.join(", or ")),
    }
}

fn parameters(decl: &CoreDecl) -> impl Iterator<Item = &Name> {
    let params = decl.params.iter();
    params.flat_map(|p| p.positional.iter().chain(&p.keywords).map(|(n, _)| n))
}

/// The parameters that a condition may name, with the types the command
/// line gives them: a type parameter is any type, as it is decoded.
fn parameter_types(decl: &CoreDecl) -> Option<BTreeMap<Name, Type>> {
    let params = decl.params.as_ref()?;
    let any = decl.type_vars.iter().map(|v| (v.clone(), Type::Any));
    let any = any.collect();
    let all = params.positional.iter().chain(&params.keywords);
    Some(all.map(|(n, t)| (n.clone(), t.substitute(&any))).collect())
}

/// The value of each parameter, or none for a default that is no literal.
fn bound_arguments(
    decl: &CoreDecl,
    positional: &[Value],
    keywords: &[(Name, Value)],
) -> BTreeMap<Name, Option<Value>> {
    let mut given = BTreeMap::new();
    if let CoreKind::Lambda(lambda) = &*decl.core.kind {
        for (name, default) in &lambda.keywords {
            if let Some(default) = default {
                let value = match &*default.kind {
                    CoreKind::Text(t) => Some(t.clone().into()),
                    CoreKind::Number(n) => Some(n.clone().into()),
                    CoreKind::Bool(b) => Some((*b).into()),
                    CoreKind::Null => Some(Value::Null),
                    _ => None,
                };
                given.insert(name.clone(), value);
            }
        }
    }
    let names = decl.params.iter().flat_map(|p| &p.positional);
    for ((name, _), value) in names.zip(positional) {
        given.insert(name.clone(), Some(value.clone()));
    }
    for (name, value) in keywords {
        given.insert(name.clone(), Some(value.clone()));
    }
    given
}

/// A phrase in parts: each text, and the parameter that `#{name}` after it
/// names.
fn phrase_parts(phrase: &str) -> Vec<(&str, Option<&str>)> {
    let mut parts = Vec::new();
    let mut rest = phrase;
    while let Some((before, after)) = rest.split_once("#{") {
        let (name, after) = after.split_once('}').unwrap_or((after, ""));
        parts.push((before, Some(name.trim())));
        rest = after;
    }
    parts.push((rest, None));
    parts
}

/// The parameters that a phrase names.
///
/// ```
/// use lask_compile::confirm::interpolated;
/// assert_eq!(interpolated("reset #{db} on #{host}"), ["db", "host"]);
/// ```
pub fn interpolated(phrase: &str) -> Vec<&str> {
    let closed = match phrase.rfind("#{") {
        Some(last) if !phrase[last..].contains('}') => &phrase[..last],
        _ => phrase,
    };
    let parts = phrase_parts(closed).into_iter();
    parts.filter_map(|(_, name)| name).collect()
}

/// A phrase with its parameters filled in, unless one of them is not known
/// before the run.
fn interpolate(given: &BTreeMap<Name, Option<Value>>, phrase: &str) -> Option<String> {
    let mut out = String::new();
    for (text, name) in phrase_parts(phrase) {
        out.push_str(text);
        if let Some(name) = name {
            out.push_str(&plain_text(given.get(name)?.as_ref()?));
        }
    }
    Some(out)
}

fn json_text(json: &Json) -> String {
    match json.as_str() {
        Some(text) => text.to_string(),
        None => json.to_string(),
    }
}
