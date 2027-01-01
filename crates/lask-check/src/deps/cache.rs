//! The cache of fetched sources (spec chapter 5, 11.5), each under the
//! hash of its content. It is in the directory of the project, which can
//! so be copied whole to a machine without a network. Only `sync` and
//! `deps add` write to it, and what it holds is verified where it is
//! used, since it may be shared.

use std::env;
use std::path::Path;

use super::hash::{hash_file, hash_tree};
use crate::paths::{join, parts};

const DEFAULT: [&str; 2] = [".lask", "deps"];

/// The cache of the project in a directory: `.lask/deps` there, unless
/// `LASK_CACHE_DIR` names another.
pub fn cache_dir(base: &str) -> String {
    match env::var("LASK_CACHE_DIR") {
        Ok(dir) if !dir.is_empty() => dir,
        _ => join(base, &DEFAULT.join("/")),
    }
}

/// A path in the cache in a form that does not depend on where the cache
/// is, which is what lock files and hashes record.
pub fn in_cache(cache_dir: &str, path: &str) -> Option<String> {
    if cache_dir.starts_with('/') != path.starts_with('/') {
        return None;
    }
    let mut rest = parts(path);
    parts(cache_dir).all(|p| rest.next() == Some(p)).then(|| {
        DEFAULT
            .into_iter()
            .chain(rest)
            .collect::<Vec<_>>()
            .join("/")
    })
}

/// The file a path relative to the directory of a project names, where
/// one in the form of [`in_cache`] is in the cache.
pub fn resolve_in_base(base: &str, path: &str) -> String {
    let of_path: Vec<&str> = parts(path).collect();
    match of_path.strip_prefix(&DEFAULT) {
        Some([]) if !path.starts_with('/') => cache_dir(base),
        Some(rest) if !path.starts_with('/') => join(&cache_dir(base), &rest.join("/")),
        _ => join(base, path),
    }
}

/// Where the source with a hash is: a file, or a directory for a tree.
pub fn cached_path(cache_dir: &str, hash: &str, single_file: bool) -> String {
    let name = hash.replace(['/', '\\'], "_");
    let suffix = if single_file { ".lask" } else { "" };
    join(cache_dir, &format!("{name}{suffix}"))
}

/// Whether a place in the cache holds what its hash names. A symbolic
/// link does not: the hash would describe wherever it points.
pub fn holds(path: &str, hash: &str, single_file: bool) -> bool {
    let path = Path::new(path);
    let found = match path.symlink_metadata() {
        Ok(found) if single_file && found.is_file() => hash_file(path),
        Ok(found) if !single_file && found.is_dir() => hash_tree(path),
        _ => return false,
    };
    found.is_ok_and(|h| &*h == hash)
}
