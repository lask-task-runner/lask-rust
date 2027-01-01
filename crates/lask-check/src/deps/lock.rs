//! The lock file `lask.lock.json` (spec chapter 5): what the
//! dependencies of a project, and theirs in turn, were resolved to, and
//! the container images it runs (10.3).

use std::collections::BTreeMap;
use std::sync::Arc;

use lask_syntax::code::ErrorCode;
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::json::Json;

use super::file::Source;
use super::{document, object, read_if_present, text};

pub const LOCK_FILE: &str = "lask.lock.json";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockFile {
    /// By dependency path: `kit` for one the project declares, and
    /// `kit>notify` for one that is reached through it.
    pub modules: BTreeMap<Arc<str>, LockEntry>,
    pub images: BTreeMap<Arc<str>, LockImage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockEntry {
    pub git: Option<Arc<str>>,
    pub url: Option<Arc<str>>,
    /// What the project file asked for: a tag, or a commit.
    pub requested: Option<Arc<str>>,
    /// The commit that was.
    pub rev: Option<Arc<str>>,
    /// The hash of the content.
    pub hash: Arc<str>,
}

/// An image (spec 10.3): built from a recipe to a tag made of its
/// content, or a registry reference pinned to a digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockImage {
    pub kind: Arc<str>,
    pub reference: Option<Arc<str>>,
    pub tag: Option<Arc<str>>,
    pub digest: Option<Arc<str>>,
    /// Whether the image provides each command word declared on it
    /// (spec 11.7).
    pub commands: BTreeMap<Arc<str>, bool>,
}

/// The key of a dependency that is reached through another.
pub fn child_path(parent: &str, child: &str) -> Arc<str> {
    if parent.is_empty() {
        child.into()
    } else {
        format!("{parent}>{child}").into()
    }
}

impl LockFile {
    /// Reads the file, if there is one.
    pub fn load(path: &str) -> Result<Option<LockFile>, Diagnostic> {
        let bytes = read_if_present(path).map_err(error)?;
        bytes.map(|b| LockFile::parse(&b)).transpose()
    }

    pub fn parse(bytes: &[u8]) -> Result<LockFile, Diagnostic> {
        LockFile::read(bytes).map_err(error)
    }

    fn read(bytes: &[u8]) -> Result<LockFile, String> {
        let root = document(bytes)?;
        let root = object("the lock file", &root)?;
        let mut file = LockFile::default();
        if let Some(json) = root.get("modules") {
            for (path, json) in object("'modules'", json)? {
                file.modules.insert(path.clone(), entry(path, json)?);
            }
        }
        if let Some(json) = root.get("images") {
            for (key, json) in object("'images'", json)? {
                file.images.insert(key.clone(), image(key, json)?);
            }
        }
        Ok(file)
    }

    pub fn render(&self) -> String {
        fn fields(all: &[(&'static str, &Option<Arc<str>>)]) -> Vec<(&'static str, Json)> {
            let given = all.iter().filter_map(|(k, v)| Some((*k, (*v).clone()?)));
            given.map(|(k, v)| (k, Json::String(v))).collect()
        }
        let modules = self.modules.iter().map(|(path, e)| {
            let mut entry = fields(&[
                ("git", &e.git),
                ("url", &e.url),
                ("requested", &e.requested),
                ("rev", &e.rev),
            ]);
            entry.push(("hash", Json::string(e.hash.clone())));
            (path.clone(), Json::object(entry))
        });
        let images = self.images.iter().map(|(key, i)| {
            let mut entry = fields(&[
                ("ref", &i.reference),
                ("tag", &i.tag),
                ("digest", &i.digest),
            ]);
            entry.push(("kind", Json::string(i.kind.clone())));
            if !i.commands.is_empty() {
                let commands = i.commands.iter().map(|(word, present)| {
                    let state = if *present { "present" } else { "missing" };
                    (word.clone(), Json::string(state))
                });
                entry.push(("commands", Json::object(commands)));
            }
            (key.clone(), Json::object(entry))
        });
        let root = Json::object([
            ("lock_version", Json::Number(1i64.into())),
            ("modules", Json::object(modules)),
            ("images", Json::object(images)),
        ]);
        root.pretty() + "\n"
    }
}

impl LockEntry {
    /// How this entry disagrees with the source the project file
    /// declares, if it does (spec 5, 11.5). `lask sync` pins such an
    /// entry afresh, rather than hold the new content to its hash.
    pub fn disagreement(&self, source: &Source) -> Option<String> {
        match source {
            Source::Git { url, .. } if self.git.as_ref() != Some(url) => {
                Some("different source".into())
            }
            Source::Git { rev, .. } if self.requested.as_ref() != Some(rev) => {
                let locked = self.requested.as_deref().unwrap_or("-");
                Some(format!("locked {locked}, declared {rev}"))
            }
            Source::Url(url) if self.url.as_ref() != Some(url) => Some("different source".into()),
            _ => None,
        }
    }
}

fn error(message: impl Into<String>) -> Diagnostic {
    super::error(ErrorCode::ModuleLockStale, message)
}

fn entry(path: &str, json: &Json) -> Result<LockEntry, String> {
    let fields = object(&format!("lock entry '{path}'"), json)?;
    // The hash names a place in the cache, and the revision is an
    // argument of git: a hash such as `..` would name a directory
    // outside the cache, and a revision that starts with `-` would be
    // an option.
    let hash = text(fields, "hash").ok_or(format!("lock entry '{path}': missing 'hash'"))?;
    if !hash.strip_prefix("sha256-").is_some_and(|h| is_hex(h, 64)) {
        return Err(format!(
            "lock entry '{path}': 'hash' must be sha256- and 64 hexadecimal digits: '{hash}'"
        ));
    }
    let rev = text(fields, "rev");
    if let Some(rev) = rev.as_ref().filter(|r| !is_hex(r, 40)) {
        return Err(format!(
            "lock entry '{path}': 'rev' must be a full 40-digit commit SHA: '{rev}'"
        ));
    }
    Ok(LockEntry {
        git: text(fields, "git"),
        url: text(fields, "url"),
        requested: text(fields, "requested"),
        rev,
        hash,
    })
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn image(key: &str, json: &Json) -> Result<LockImage, String> {
    let fields = object(&format!("lock image '{key}'"), json)?;
    let mut commands = BTreeMap::new();
    if let Some(json) = fields.get("commands") {
        for (word, state) in object(&format!("the commands of lock image '{key}'"), json)? {
            let present = match state.as_str() {
                Some("present") => true,
                Some("missing") => false,
                _ => {
                    return Err(format!(
                        "lock image '{key}': the command '{word}' must be \"present\" or \"missing\""
                    ));
                }
            };
            commands.insert(word.clone(), present);
        }
    }
    Ok(LockImage {
        kind: text(fields, "kind").unwrap_or_else(|| "registry".into()),
        reference: text(fields, "ref"),
        tag: text(fields, "tag"),
        digest: text(fields, "digest"),
        commands,
    })
}
