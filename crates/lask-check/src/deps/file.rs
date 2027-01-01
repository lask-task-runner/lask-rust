//! The project file `lask.json` (spec chapter 5): where the external
//! sources come from, and which functions ask before they run. It says
//! what is wanted; the lock file says what that was found to be.

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::code::ErrorCode;
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::json::Json;
use lask_syntax::span::Pos;

use super::{document, object, read_if_present, text};

pub const PROJECT_FILE: &str = "lask.json";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectFile {
    pub dependencies: BTreeMap<Arc<str>, Source>,
    /// The functions that ask for confirmation (spec 11.2), by name.
    pub confirm: BTreeMap<Arc<str>, ConfirmRule>,
}

/// Where a dependency comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A repository, and a tag or a commit of it.
    Git { url: Arc<str>, rev: Arc<str> },
    /// An archive, or one `.lask` file.
    Url(Arc<str>),
}

impl Source {
    /// Whether it is one module and not a tree of them.
    pub fn is_single_file(&self) -> bool {
        matches!(self, Source::Url(url) if url.ends_with(".lask"))
    }

    /// Whether the source can be handed to `git` and `curl`. Each part
    /// is one argument of their command lines, where a value that starts
    /// with `-` would be read as an option: `git ls-remote
    /// --upload-pack=<command>` runs the command.
    pub fn validate(&self, name: &str) -> Result<(), Diagnostic> {
        let bad = |key: &str, value: &str, why: &str| {
            Err(error(format!(
                "dependency '{name}': '{key}' {why}: '{value}'"
            )))
        };
        let word = |key: &str, value: &str| {
            if value.starts_with('-') {
                bad(key, value, "must not start with '-'")
            } else if value.contains(|c: char| c.is_whitespace() || c.is_control()) {
                bad(
                    key,
                    value,
                    "must not contain whitespace or control characters",
                )
            } else {
                Ok(())
            }
        };
        match self {
            Source::Git { url, rev } => word("git", url).and_then(|()| word("rev", rev)),
            Source::Url(url) => {
                word("url", url)?;
                let schemes = ["https://", "http://", "file://"];
                if schemes.iter().any(|s| url.starts_with(s)) {
                    Ok(())
                } else {
                    bad("url", url, "must be an https://, http:// or file:// URL")
                }
            }
        }
    }
}

/// An entry of `confirm`. What it names, a function, its parameters and
/// their values, is checked against the program and not here.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfirmRule {
    /// Parameters, and the values of each that ask. None: it always
    /// asks.
    pub when: Vec<(Arc<str>, Vec<Json>)>,
    /// What has to be typed, if not the default.
    pub phrase: Option<Arc<str>>,
    /// Where the key of the entry is written.
    pub at: Option<Pos>,
}

impl ProjectFile {
    /// Reads the file, if there is one.
    pub fn load(path: &str) -> Result<Option<ProjectFile>, Diagnostic> {
        let bytes = read_if_present(path).map_err(error)?;
        bytes.map(|b| ProjectFile::parse(&b)).transpose()
    }

    pub fn parse(bytes: &[u8]) -> Result<ProjectFile, Diagnostic> {
        let root = document(bytes).map_err(error)?;
        let root = object("the project file", &root).map_err(error)?;
        // A misspelt `confirm` must not turn every confirmation off
        // unnoticed.
        if let Some(key) = unknown(root, &["dependencies", "confirm"]) {
            return Err(error(format!(
                "unknown key: '{key}' (the project file takes 'dependencies' and 'confirm')"
            )));
        }
        let mut file = ProjectFile::default();
        if let Some(json) = root.get("dependencies") {
            for (name, json) in object("'dependencies'", json).map_err(error)? {
                file.dependencies.insert(name.clone(), source(name, json)?);
            }
        }
        if let Some(json) = root.get("confirm") {
            for (name, json) in object("'confirm'", json).map_err(error)? {
                let mut rule = confirm_rule(name, json).map_err(error)?;
                rule.at = key_position(bytes, name);
                file.confirm.insert(name.clone(), rule);
            }
        }
        Ok(file)
    }

    pub fn render(&self) -> String {
        let dependencies = self.dependencies.iter().map(|(name, source)| {
            let source = match source {
                Source::Git { url, rev } => Json::object([
                    ("git", Json::string(url.clone())),
                    ("rev", Json::string(rev.clone())),
                ]),
                Source::Url(url) => Json::object([("url", Json::string(url.clone()))]),
            };
            (name.clone(), source)
        });
        let mut root = vec![("dependencies", Json::object(dependencies))];
        if !self.confirm.is_empty() {
            let confirm = self.confirm.iter().map(|(name, rule)| {
                let mut entry = Vec::new();
                if !rule.when.is_empty() {
                    let when = rule.when.iter();
                    let when = when.map(|(p, vs)| (p.clone(), Json::Array(vs.clone())));
                    entry.push(("when", Json::object(when)));
                }
                if let Some(phrase) = &rule.phrase {
                    entry.push(("phrase", Json::string(phrase.clone())));
                }
                (name.clone(), Json::object(entry))
            });
            root.push(("confirm", Json::object(confirm)));
        }
        Json::object(root).pretty()
    }
}

fn error(message: impl Into<String>) -> Diagnostic {
    super::error(ErrorCode::ModuleUnresolved, message)
}

fn unknown<'a>(fields: &'a super::Fields, known: &[&str]) -> Option<&'a str> {
    let mut keys = fields.keys().map(|k| &**k);
    keys.find(|k| !known.contains(k))
}

fn source(name: &str, json: &Json) -> Result<Source, Diagnostic> {
    let fail = |why: &str| Err(error(format!("dependency '{name}': {why}")));
    // The names of dependencies are identifiers (spec 3.2).
    if !lask_syntax::types::is_lower_id(name) {
        return Err(error(format!(
            "dependency name must be a lower-case identifier: '{name}'"
        )));
    }
    let fields = object(&format!("dependency '{name}'"), json).map_err(error)?;
    let source = match (text(fields, "git"), text(fields, "url")) {
        (Some(url), None) => match text(fields, "rev") {
            Some(rev) => Source::Git { url, rev },
            None => return fail("'git' requires 'rev'"),
        },
        (None, Some(_)) if fields.contains_key("rev") => {
            return fail("'rev' is only valid with 'git'");
        }
        (None, Some(url)) => Source::Url(url),
        (Some(_), Some(_)) => return fail("'git' and 'url' are mutually exclusive"),
        (None, None) => return fail("needs exactly one source ('git' or 'url')"),
    };
    source.validate(name)?;
    // `hash` was once written here. It is the lock file's now, and is
    // tolerated.
    match unknown(fields, &["git", "rev", "url", "hash"]) {
        Some(key) => fail(&format!("unknown key '{key}'")),
        None => Ok(source),
    }
}

fn confirm_rule(name: &str, json: &Json) -> Result<ConfirmRule, String> {
    let fields = object(&format!("confirm '{name}'"), json)?;
    if let Some(key) = unknown(fields, &["when", "phrase"]) {
        return Err(format!(
            "confirm '{name}': unknown key '{key}' (an entry takes 'when' and 'phrase')"
        ));
    }
    let mut when = Vec::new();
    if let Some(json) = fields.get("when") {
        for (param, values) in object(&format!("confirm '{name}': 'when'"), json)? {
            match values.as_array() {
                Some(values) if !values.is_empty() => when.push((param.clone(), values.to_vec())),
                _ => {
                    return Err(format!(
                        "confirm '{name}': 'when' maps a parameter to a non-empty array of values ('{param}')"
                    ));
                }
            }
        }
    }
    let phrase = match fields.get("phrase") {
        None => None,
        Some(Json::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "confirm '{name}': 'phrase' must be a non-empty string"
            ));
        }
    };
    Ok(ConfirmRule {
        when,
        phrase,
        at: None,
    })
}

/// Where the key of a confirm entry is written: the first place after
/// the key `confirm` that has it, since JSON keeps no positions.
fn key_position(bytes: &[u8], name: &str) -> Option<Pos> {
    let text = String::from_utf8_lossy(bytes);
    let confirm = text.find("\"confirm\"")? + 1;
    let at = confirm + text[confirm..].find(&format!("\"{name}\""))?;
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next()?.chars().count() + 1;
    Some(Pos::new(line as u32, column as u32))
}
