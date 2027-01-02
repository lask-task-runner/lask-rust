//! The functions that a command line can name (spec 11.2): the public ones
//! of the entry module, by their names there.

use std::collections::BTreeSet;
use std::sync::Arc;

use lask_check::elaborate::CoreDecl;
use lask_check::resolve::{Key, entry_public_values, internal_declared_in};
use lask_compile::Compiled;
use lask_syntax::suggest::suggest;
use lask_syntax::text::{cli_path, function_path, kebab_to_snake, namespaces_of};
use lask_syntax::token::Name;
use lask_syntax::types::Type;

use crate::common::{Common, Done, Exit};

/// A function that words of a command line name.
pub struct Named<'w> {
    /// Its name as declared, qualified by the namespaces it is in.
    pub name: String,
    /// The words that name it.
    pub words: String,
    /// The words after those.
    pub rest: &'w [String],
}

impl<'w> Named<'w> {
    pub fn read(namespaces: &BTreeSet<String>, words: &'w [String]) -> Named<'w> {
        let (name, taken) = function_path(namespaces, words);
        Named {
            name,
            words: words[..taken].join(" "),
            rest: &words[taken..],
        }
    }
}

/// Whether the command line can call a declaration: a function, or a value
/// that is one.
pub fn is_callable(decl: &CoreDecl) -> bool {
    decl.params.is_some() || matches!(decl.ty, Type::Fun(..))
}

/// The public values of the entry module.
pub struct Functions<'c> {
    compiled: &'c Compiled,
    public: Vec<(Name, Key)>,
    pub namespaces: BTreeSet<String>,
}

impl<'c> Functions<'c> {
    pub fn of(compiled: &'c Compiled) -> Functions<'c> {
        let public = entry_public_values(&compiled.program, &compiled.scopes);
        Functions {
            compiled,
            namespaces: namespaces_of(public.iter().map(|(name, _)| name)),
            public,
        }
    }

    fn callable(&self) -> impl Iterator<Item = (&Name, &Key, &'c Arc<CoreDecl>)> {
        let decls = &self.compiled.core.decls;
        let found = self.public.iter();
        let found = found.filter_map(|(name, key)| Some((name, key, decls.get(key)?)));
        found.filter(|(_, _, decl)| is_callable(decl))
    }

    /// The function that words name.
    pub fn find(&self, common: &Common, named: &Named) -> Done<(Key, &'c Arc<CoreDecl>)> {
        let name = &*named.name;
        if let Some((_, key, decl)) = self.callable().find(|(n, ..)| ***n == *name) {
            return Ok((key.clone(), decl));
        }
        let names: Vec<&Name> = self.callable().map(|(n, ..)| n).collect();
        let words = &*named.words;
        if self.namespaces.contains(name) {
            return Err(group_needed(common, words, name, &names));
        }
        if self.public.iter().any(|(n, _)| **n == *name) {
            return Err(not_a_function(common, words));
        }
        // One that is declared and not public is not reported as missing.
        if let Some(module) = internal_declared_in(&self.compiled.program, name) {
            return Err(internal(common, words, &module));
        }
        Err(no_such_function(common, words, &names))
    }

    /// The function that all of the words name, where nothing may follow.
    /// None without words.
    pub fn scope(&self, common: &Common, words: &[String]) -> Done<Option<Key>> {
        if words.is_empty() {
            return Ok(None);
        }
        let named = Named::read(&self.namespaces, words);
        let (key, _) = self.find(common, &named)?;
        match named.rest.first() {
            None => Ok(Some(key)),
            Some(word) => Err(common.usage_error(&format!(
                "unexpected argument '{word}' after the function '{}'",
                named.words
            ))),
        }
    }
}

/// The path stops at a namespace: the names that may follow are said.
fn group_needed(common: &Common, words: &str, name: &str, functions: &[&Name]) -> Exit {
    let mut members: Vec<String> = Vec::new();
    for function in functions {
        let inside = function
            .strip_prefix(name)
            .and_then(|n| n.strip_prefix('.'));
        let member = inside.and_then(|n| n.split('.').next()).map(cli_path);
        members.extend(member.filter(|m| !members.contains(m)));
    }
    let listed = match members.is_empty() {
        true => String::new(),
        false => format!(" ({})", members.join(", ")),
    };
    common.usage_error(&format!(
        "'{words}' is a group of functions: name one of them{listed}"
    ))
}

pub fn no_such_function<S: AsRef<str>>(common: &Common, words: &str, functions: &[S]) -> Exit {
    let near = suggest(&kebab_to_snake(&words.replace(' ', ".")), functions);
    let near: Vec<String> = near.iter().map(|n| cli_path(n)).collect();
    common.usage_error_near(&format!("no such function: '{words}'"), &near)
}

pub fn internal(common: &Common, words: &str, module: &str) -> Exit {
    common.usage_error(&format!(
        "'{words}' is internal: the command line calls the public functions of {module}; remove \
         'internal' from its declaration to call it"
    ))
}

pub fn not_a_function(common: &Common, words: &str) -> Exit {
    common.usage_error(&format!(
        "'{words}' is a value, not a function: the command line calls functions; declare it as \
         '{}()' to call it",
        kebab_to_snake(words)
    ))
}
