//! Fetching dependencies and holding them to the lock (spec 5, 11.5). Only
//! `lask sync` and `lask deps add` do it, and nothing else in lask uses the
//! network for modules.
//!
//! What is fetched is fetched with `git` and `curl`, and unpacked with
//! `tar`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use lask_check::deps::cache::{cached_path, holds};
use lask_check::deps::file::{PROJECT_FILE, ProjectFile, Source};
use lask_check::deps::hash::{hash_file, hash_tree, symlinks_under};
use lask_check::deps::lock::{LockEntry, child_path};
use lask_check::paths::join;
use lask_runtime::process;
use lask_syntax::code::{ErrorCode, Stage};
use lask_syntax::diagnostic::Diagnostic;
use lask_syntax::span::Span;

use crate::common::io_error;

/// What a source resolved to: the hash of its content and, for git, the
/// commit it is from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pinned {
    pub hash: Arc<str>,
    pub rev: Option<Arc<str>>,
    /// Whether it was fetched now, and not found in the cache.
    pub fetched: bool,
}

/// A dependency by its path in the lock, `parent>child`, and what became of
/// it.
pub struct Resolved {
    pub path: Arc<str>,
    pub source: Source,
    pub result: Result<Pinned, Diagnostic>,
}

/// What is done around the fetch of each, for its progress.
pub type Around<'a> = dyn Fn(&str, &Source, &dyn Fn() -> Result<Pinned, Diagnostic>) -> Result<Pinned, Diagnostic>
    + 'a;

/// Resolves the dependencies of a project file, and those of each tree that
/// is fetched. Every failure is reported, and not the first alone.
pub fn sync_all<'l>(
    cache: &str,
    locked: impl Fn(&str) -> Option<&'l LockEntry>,
    around: &Around,
    declared: &BTreeMap<Arc<str>, Source>,
) -> Vec<Resolved> {
    let of =
        |parent: &str, all: &BTreeMap<Arc<str>, Source>| -> Vec<(Arc<str>, Arc<str>, Source)> {
            let entry = |(name, source): (&Arc<str>, &Source)| {
                (child_path(parent, name), name.clone(), source.clone())
            };
            all.iter().map(entry).collect()
        };
    let mut queue = VecDeque::from(of("", declared));
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    while let Some((path, name, source)) = queue.pop_front() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let result = around(&path, &source, &|| {
            ensure(cache, locked(&path), &name, &source)
        });
        let result = result.and_then(|pinned| {
            if source.is_single_file() {
                return Ok(pinned);
            }
            // A project file that is there and cannot be read leaves the
            // dependencies of the tree unknown, which fails it.
            let file = join(&cached_path(cache, &pinned.hash, false), PROJECT_FILE);
            let inner = ProjectFile::load(&file)
                .map_err(|d| d.note(format!("in the {PROJECT_FILE} of dependency '{path}'")))?;
            queue.extend(of(&path, &inner.unwrap_or_default().dependencies));
            Ok(pinned)
        });
        out.push(Resolved {
            path,
            source,
            result,
        });
    }
    out
}

/// Makes sure that a source is in the cache, as the lock has it.
///
/// A reference that the lock resolved to a commit is asked of the remote
/// first: one that names another commit now is an error, whatever the cache
/// holds. Otherwise the commit is fetched, and not the reference. One that
/// has no commit is always fetched, so that its commit and its hash are of
/// one checkout.
pub fn ensure(
    cache: &str,
    locked: Option<&LockEntry>,
    name: &str,
    source: &Source,
) -> Result<Pinned, Diagnostic> {
    let single = source.is_single_file();
    // The hash holds for the source it is from. One that now names another
    // repository, reference or URL is pinned anew: a mismatch is content
    // that changed under the same reference.
    let expected = locked.filter(|l| l.disagreement(source).is_none());
    let expected = expected.map(|l| &l.hash);
    let cached = || {
        let hash = expected?;
        holds(&cached_path(cache, hash, single), hash, single).then(|| hash.clone())
    };
    let Source::Git { url, rev } = source else {
        return match cached() {
            Some(hash) => Ok(Pinned {
                hash,
                rev: None,
                fetched: false,
            }),
            None => fetch(cache, expected, name, source),
        };
    };
    let pinned = locked.filter(|l| l.requested.as_ref() == Some(rev));
    let Some(old) = pinned.and_then(|l| l.rev.clone()) else {
        return fetch(cache, expected, name, source);
    };
    let names = resolve_rev(url, rev);
    if let Some((commit, others)) = &names
        && *commit != *old
        && !others.iter().any(|id| **id == *old)
    {
        let why = format!("dependency '{name}': {rev} now resolves to {commit} (locked: {old})");
        return Err(Diagnostic::new(
            ErrorCode::IoModuleRevMoved,
            Stage::Io,
            Span::NONE,
            why,
        ));
    }
    if let Some(hash) = cached() {
        // An earlier lock may have the object of an annotated tag, which
        // is replaced by the commit it is of.
        let rev = names.map_or(old, |(commit, _)| commit.into());
        return Ok(Pinned {
            hash,
            rev: Some(rev),
            fetched: false,
        });
    }
    let source = Source::Git {
        url: url.clone(),
        rev: old,
    };
    fetch(cache, expected, name, &source)
}

/// Fetches a source into the cache, if it is what the lock has.
fn fetch(
    cache: &str,
    expected: Option<&Arc<str>>,
    name: &str,
    source: &Source,
) -> Result<Pinned, Diagnostic> {
    let failed = |e: io::Error| io_error(format!("cannot write the module cache: {e}"));
    fs::create_dir_all(cache).map_err(failed)?;
    // In the cache directory, so that what is verified is moved into its
    // place at once.
    let place = Temporary::new(cache).map_err(failed)?;
    let (content, hash, rev) = fetch_into(&place.0, source).map_err(io_error)?;
    if let Some(locked) = expected.filter(|h| **h != hash) {
        let why =
            format!("dependency '{name}': content hash mismatch (locked {locked}, fetched {hash})");
        return Err(Diagnostic::new(
            ErrorCode::IoModuleHashMismatch,
            Stage::Io,
            Span::NONE,
            why,
        ));
    }
    let single = source.is_single_file();
    let target = cached_path(cache, &hash, single);
    if !holds(&target, &hash, single) {
        // Whatever is there is not what its name says.
        remove(Path::new(&target));
        if let Some(parent) = Path::new(&target).parent() {
            fs::create_dir_all(parent).map_err(failed)?;
        }
        fs::rename(&content, &target).map_err(failed)?;
    }
    Ok(Pinned {
        hash,
        rev,
        fetched: true,
    })
}

/// A directory that is gone when this is.
struct Temporary(PathBuf);

impl Temporary {
    fn new(parent: &str) -> io::Result<Temporary> {
        let id = lask_eval::events::hex(&lask_eval::events::random_bytes::<8>());
        let path = Path::new(parent).join(format!(".fetch{id}"));
        fs::create_dir(&path)?;
        Ok(Temporary(path))
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// Removes what is at a path, if anything is. A link is removed itself, and
/// not what it points to.
pub fn remove(path: &Path) {
    let Ok(metadata) = path.symlink_metadata() else {
        return;
    };
    let _left = if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
}

type Content = (PathBuf, Arc<str>, Option<Arc<str>>);

/// Fetches a source into a directory: where its content is, the hash of it
/// and the commit.
fn fetch_into(place: &Path, source: &Source) -> Result<Content, String> {
    let hashed = |path: &Path| hash_tree(path).map_err(|e| e.to_string());
    match source {
        Source::Git { url, rev } => {
            let root = place.join("src");
            let root_text = root.to_string_lossy().into_owned();
            // After `--` no URL is read as an option.
            tool("git", &["clone", "--quiet", "--", url, &root_text])
                .map_err(|e| format!("git clone failed for {url}: {e}"))?;
            tool("git", &["-C", &root_text, "checkout", "--quiet", rev])
                .map_err(|e| format!("git checkout {rev} failed: {e}"))?;
            let commit = tool("git", &["-C", &root_text, "rev-parse", "HEAD"]).ok();
            remove(&root.join(".git"));
            without_links(&root)?;
            let hash = hashed(&root)?;
            Ok((root, hash, commit.map(|c| c.trim().into())))
        }
        Source::Url(url) if source.is_single_file() => {
            let file = place.join("src.lask");
            download(url, &file)?;
            let hash = hash_file(&file).map_err(|e| e.to_string())?;
            Ok((file, hash, None))
        }
        Source::Url(url) => {
            let archive = place.join("archive");
            download(url, &archive)?;
            let root = place.join("extract");
            fs::create_dir(&root).map_err(|e| e.to_string())?;
            let (from, to) = (archive.to_string_lossy(), root.to_string_lossy());
            tool("tar", &["-xzf", &from, "-C", &to])
                .map_err(|e| format!("cannot unpack archive from {url}: {e}"))?;
            // The one directory that archives have by convention is the
            // root of the tree.
            let inside = fs::read_dir(&root).map_err(|e| e.to_string())?;
            let inside: Vec<PathBuf> = inside.filter_map(|e| Some(e.ok()?.path())).collect();
            let root = match &inside[..] {
                [one] if one.is_dir() => one.clone(),
                _ => root,
            };
            without_links(&root)?;
            let hash = hashed(&root)?;
            Ok((root, hash, None))
        }
    }
}

/// A symbolic link would let the content depend on what it points to where
/// it is read, which the hash does not cover (spec 5).
fn without_links(root: &Path) -> Result<(), String> {
    let links = symlinks_under(root).map_err(|e| e.to_string())?;
    if links.is_empty() {
        return Ok(());
    }
    let shown = links[..links.len().min(5)].join(", ");
    let more = if links.len() > 5 { ", ..." } else { "" };
    Err(format!(
        "the source contains symbolic links, which a dependency may not: {shown}{more}"
    ))
}

/// Downloads a URL of a scheme that a project file accepts. A redirect may
/// not lead from https to plain http, nor to a file of this machine.
fn download(url: &str, to: &Path) -> Result<(), String> {
    let redirects = if url.starts_with("http://") {
        "=https,http"
    } else {
        "=https"
    };
    let to = to.to_string_lossy();
    let args = [
        "-fsSL",
        "--proto",
        "=https,http,file",
        "--proto-redir",
        redirects,
        "--url",
        url,
        "-o",
        &to,
    ];
    let done = tool("curl", &args).map(drop);
    done.map_err(|e| format!("download failed for {url}: {e}"))
}

/// Runs a tool, and gives its output. The error has its exit code and what
/// it wrote to standard error.
fn tool(name: &str, args: &[&str]) -> Result<String, String> {
    let output =
        process::output(Command::new(name).args(args)).map_err(|e| format!("{name}: {e}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let code = process::exit_code(output.status);
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!("{code}: {}", stderr.trim()))
}

/// Whether a reference is a whole commit.
pub fn is_commit(rev: &str) -> bool {
    rev.len() == 40 && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The commit that a reference names now, with every other object that the
/// remote lists for it: for an annotated tag, the commit is that it is of,
/// and the tag itself is among the others. None when the remote does not
/// know it, or cannot be asked.
pub fn resolve_rev(url: &str, rev: &str) -> Option<(String, Vec<String>)> {
    if is_commit(rev) {
        return Some((rev.into(), vec![]));
    }
    let peeled = format!("{rev}^{{}}");
    let listed = tool("git", &["ls-remote", "--", url, rev, &peeled]).ok()?;
    let listed: Vec<(&str, &str)> = references(&listed)
        .filter(|(id, _)| is_commit(id))
        .collect();
    let commit = listed.iter().find(|(_, name)| name.ends_with("^{}"));
    let (commit, _) = commit.or(listed.first())?;
    let others = listed.iter().map(|(id, _)| id).filter(|id| *id != commit);
    Some((
        commit.to_string(),
        others.map(|id| id.to_string()).collect(),
    ))
}

/// The lines of `git ls-remote`: the object and the name.
fn references(listed: &str) -> impl Iterator<Item = (&str, &str)> {
    listed.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        Some((words.next()?, words.next()?))
    })
}

/// The latest release of a repository, for a `deps add` without `--rev`.
pub fn latest_tag(url: &str) -> Result<String, String> {
    let listed = tool("git", &["ls-remote", "--tags", "--refs", "--", url])
        .map_err(|e| format!("git ls-remote failed for {url}: {e}"))?;
    let tags = references(&listed).filter_map(|(_, name)| name.strip_prefix("refs/tags/"));
    latest_release(tags).map(str::to_string).ok_or_else(|| {
        format!(
            "no release tag (MAJOR.MINOR.PATCH, optionally prefixed with 'v') in {url}; give one \
             with --rev"
        )
    })
}

/// The highest of the tags that name a release. Of `v1.0.0` and `1.0.0` it
/// is always the same one.
///
/// ```
/// use lask::fetch::latest_release;
/// assert_eq!(latest_release(["v1.9.0", "v1.10.0", "v2.0.0-rc1"]), Some("v1.10.0"));
/// assert_eq!(latest_release(["main", "1.2"]), None);
/// ```
pub fn latest_release<'t>(tags: impl IntoIterator<Item = &'t str>) -> Option<&'t str> {
    let releases = tags
        .into_iter()
        .filter_map(|tag| Some((release(tag)?, tag)));
    releases.max().map(|(_, tag)| tag)
}

/// The numbers of a release, each so that longer ones are higher.
fn release(tag: &str) -> Option<[(usize, &str); 3]> {
    let parts: Vec<&str> = tag.strip_prefix('v').unwrap_or(tag).split('.').collect();
    let parts: [&str; 3] = parts.try_into().ok()?;
    let is_number = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    parts.iter().all(is_number).then(|| {
        parts.map(|p| {
            let digits = p.trim_start_matches('0');
            (digits.len(), digits)
        })
    })
}
