//! A project on the disk: its files, what its modules import, and how the
//! listings show what belongs to it (spec 11.4, 11.5, 11.7).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use lask_check::deps::cache::{cache_dir, cached_path};
use lask_check::deps::file::{PROJECT_FILE, ProjectFile, Source};
use lask_check::deps::lock::{LOCK_FILE, LockEntry, LockFile};
use lask_check::loader::read_source;
use lask_check::paths::join;
use lask_syntax::parser::parse_module;

use crate::common::{Common, Done, save};
use crate::fetch::{Resolved, is_commit, remove};
use crate::reached::Requirer;
use crate::table::{Cell, table};

pub struct Project<'c> {
    common: &'c Common,
    pub base: String,
    /// What `lask.json` says, if it is there.
    pub file: Option<ProjectFile>,
    pub cache: String,
    /// Whether the cache is that of the project, and not one that
    /// `LASK_CACHE_DIR` names, which others may share. Only the project's
    /// own is rid of what the project no longer needs.
    owns_cache: bool,
}

impl<'c> Project<'c> {
    pub fn open(common: &'c Common) -> Done<Project<'c>> {
        let base = common.base();
        let file =
            ProjectFile::load(&join(&base, PROJECT_FILE)).map_err(|d| common.refuse(&[d]))?;
        let named = std::env::var_os("LASK_CACHE_DIR").unwrap_or_default();
        Ok(Project {
            common,
            cache: cache_dir(&base),
            base,
            file,
            owns_cache: named.is_empty(),
        })
    }

    pub fn declared(&self) -> BTreeMap<Arc<str>, Source> {
        let file = self.file.as_ref();
        file.map_or(BTreeMap::new(), |f| f.dependencies.clone())
    }

    /// The lock, if there is one that can be read.
    pub fn prior_lock(&self) -> Option<LockFile> {
        LockFile::load(&join(&self.base, LOCK_FILE)).ok().flatten()
    }

    /// Writes `lask.json` with these dependencies.
    pub fn save_file(&self, dependencies: BTreeMap<Arc<str>, Source>) -> Done {
        let file = ProjectFile {
            dependencies,
            ..self.file.clone().unwrap_or_default()
        };
        save(self.common, &join(&self.base, PROJECT_FILE), &file.render())
    }

    pub fn save_lock(&self, lock: &LockFile) -> Done {
        save(self.common, &join(&self.base, LOCK_FILE), &lock.render())
    }

    /// Removes the entries of the cache that modules had and none has any
    /// more. What the lock never named is left alone.
    pub fn clean_cache<'l>(
        &self,
        kept: &BTreeMap<Arc<str>, LockEntry>,
        gone: impl IntoIterator<Item = &'l LockEntry>,
    ) {
        if !self.owns_cache {
            return;
        }
        let kept: BTreeSet<&Arc<str>> = kept.values().map(|entry| &entry.hash).collect();
        for entry in gone.into_iter().filter(|entry| !kept.contains(&entry.hash)) {
            for single in [false, true] {
                remove(Path::new(&cached_path(&self.cache, &entry.hash, single)));
            }
        }
    }

    /// Every import of a dependency in the `.lask` files under the
    /// directory of the project, whether the entry module reaches them or
    /// not, so that a module run with `--module` keeps what it imports.
    /// Hidden directories, `node_modules` and projects of their own are not
    /// looked into.
    pub fn imports(&self) -> Vec<Import> {
        let mut files = Vec::new();
        lask_files(Path::new(&self.base), true, &mut files);
        files.iter().flat_map(|f| self.imports_in(f)).collect()
    }

    fn imports_in(&self, file: &str) -> Vec<Import> {
        let Ok(source) = read_source(file) else {
            return vec![];
        };
        let inside = Path::new(file).strip_prefix(&self.base);
        let shown = inside.map_or(file.into(), |p| p.to_string_lossy().into_owned());
        let import = |line: u32, path: &str| {
            let is_external = !path.is_empty()
                && !["./", "../", "/"]
                    .iter()
                    .any(|start| path.starts_with(start));
            is_external.then(|| Import {
                dependency: path.split('/').next().unwrap_or_default().into(),
                file: shown.clone(),
                line,
            })
        };
        match parse_module(file, &source) {
            Ok(module) => (module.decls.iter())
                .filter_map(|decl| {
                    let line = decl.span.start().map_or(0, |at| at.line);
                    import(line, decl.kind.imported_path()?)
                })
                .collect(),
            // One that does not parse keeps what it names in its text.
            Err(_) => (1..)
                .zip(source.lines())
                .flat_map(|(n, line)| {
                    let quoted = line.split("from \"").skip(1);
                    let quoted = quoted.map(|rest| rest.split('"').next().unwrap_or_default());
                    quoted
                        .filter_map(move |path| import(n, path))
                        .collect::<Vec<_>>()
                })
                .collect(),
        }
    }
}

/// An import of a dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub dependency: String,
    pub file: String,
    pub line: u32,
}

fn lask_files(dir: &Path, is_root: bool, out: &mut Vec<String>) {
    if !is_root && dir.join(PROJECT_FILE).is_file() {
        return;
    }
    let names = fs::read_dir(dir).into_iter().flatten().flatten();
    let names = names.map(|e| e.file_name().to_string_lossy().into_owned());
    let mut names: Vec<String> = names
        .filter(|n| !n.starts_with('.') && n != "node_modules")
        .collect();
    names.sort();
    let paths: Vec<_> = names.iter().map(|n| dir.join(n)).collect();
    let (dirs, files): (Vec<_>, Vec<_>) = paths.iter().partition(|p| p.is_dir());
    let files = files
        .into_iter()
        .filter(|f| f.extension().is_some_and(|e| e == "lask"));
    out.extend(files.map(|f| f.to_string_lossy().into_owned()));
    for dir in dirs {
        lask_files(dir, false, out);
    }
}

/// The modules of a lock in which everything resolved. What was asked for
/// is kept beside the commit that it was.
pub fn locked_modules(resolved: &[Resolved]) -> BTreeMap<Arc<str>, LockEntry> {
    let entry = |r: &Resolved| {
        let pinned = r.result.as_ref().ok()?;
        let (git, url, requested) = match &r.source {
            Source::Git { url, rev } => (Some(url.clone()), None, Some(rev.clone())),
            Source::Url(url) => (None, Some(url.clone()), None),
        };
        let written = requested.clone().filter(|rev| is_commit(rev));
        let entry = LockEntry {
            git,
            url,
            requested,
            rev: pinned.rev.clone().or(written),
            hash: pinned.hash.clone(),
        };
        Some((r.path.clone(), entry))
    };
    resolved.iter().filter_map(entry).collect()
}

/// Whether a path in the lock is of a dependency, or of one under it.
pub fn is_under(name: &str, path: &str) -> bool {
    path.strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('>'))
}

// How things are shown ------------------------------------------------------

/// What a table has where there is nothing.
pub const NONE: &str = "—";

/// `git github.com/org/repo`, `url example.com/x.lask`.
pub fn source_text(source: &Source) -> String {
    match source {
        Source::Git { url, .. } => format!("git {}", bare(url)),
        Source::Url(url) => format!("url {}", bare(url)),
    }
}

pub fn locked_source_text(entry: &LockEntry) -> String {
    match (&entry.git, &entry.url) {
        (Some(url), _) => format!("git {}", bare(url)),
        (_, Some(url)) => format!("url {}", bare(url)),
        _ => NONE.into(),
    }
}

fn bare(url: &str) -> &str {
    let schemes = ["https://", "http://", "file://"];
    let url = schemes
        .iter()
        .find_map(|s| url.strip_prefix(s))
        .unwrap_or(url);
    url.strip_suffix(".git").unwrap_or(url)
}

/// What a source asks for.
pub fn requested(source: &Source) -> &str {
    match source {
        Source::Git { rev, .. } => rev,
        Source::Url(_) => NONE,
    }
}

pub fn short_rev(rev: Option<&str>) -> String {
    rev.map_or(NONE.into(), |rev| rev.chars().take(7).collect())
}

/// Shows modules by what a reader knows them by: a file of the project by
/// its path, and a dependency by its name in the lock.
pub struct Labels {
    base: String,
    names: BTreeMap<Arc<str>, Arc<str>>,
}

impl Labels {
    pub fn new(base: &str, lock: Option<&LockFile>) -> Labels {
        let modules = lock.into_iter().flat_map(|lock| &lock.modules);
        Labels {
            base: base.into(),
            names: modules
                .map(|(path, entry)| (entry.hash.clone(), path.clone()))
                .collect(),
        }
    }

    pub fn module(&self, path: &str) -> String {
        let hashes = path.split('/').filter(|part| part.starts_with("sha256-"));
        if let Some(name) = hashes.into_iter().find_map(|hash| self.names.get(hash)) {
            return name.to_string();
        }
        let inside = Path::new(path).strip_prefix(&self.base);
        inside.map_or(path.into(), |p| p.to_string_lossy().into_owned())
    }

    /// Where a head is written: the module, the declaration, and the
    /// parameter it is the default of.
    pub fn requirer(&self, requirer: &Requirer) -> String {
        let default = requirer.default.as_ref();
        let default = default.map_or(String::new(), |p| format!(" (default --{p})"));
        format!(
            "{}: {}{default}",
            self.module(&requirer.module),
            requirer.what
        )
    }
}

/// The cell of what requires something: two, and how many more.
pub fn required_cell(labels: &[String]) -> String {
    let labels: BTreeSet<&str> = labels.iter().map(String::as_str).collect();
    let more = labels.len().saturating_sub(2);
    let shown = labels.into_iter().take(2).collect::<Vec<_>>().join(", ");
    match more {
        0 => shown,
        n => format!("{shown}, +{n} more"),
    }
}

/// How many there are of each status, in the order they are first seen:
/// `6 pulled, 2 present`.
pub fn tally(statuses: &[&str]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for status in statuses {
        match counts.iter_mut().find(|(s, _)| s == status) {
            Some((_, n)) => *n += 1,
            None => counts.push((status, 1)),
        }
    }
    let counts = counts.iter().map(|(status, n)| format!("{n} {status}"));
    counts.collect::<Vec<_>>().join(", ")
}

/// Prints a table to standard output.
pub fn print_table(common: &Common, header: &[&str], rows: &[Vec<Cell>]) {
    let color = common.colors(&std::io::stdout());
    for line in table(color, header, rows) {
        crate::common::print(&line);
    }
}
