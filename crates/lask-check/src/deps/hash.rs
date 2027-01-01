//! The hash of the content of a dependency (spec chapter 5),
//! `sha256-<hex>`: of the bytes of a file, or of a tree by the sorted
//! pairs of the path and the content of its files. Permissions and empty
//! directories do not count. A symbolic link is never followed: it
//! counts as its path and the text it points to, so that the hash of a
//! tree covers nothing outside it.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use sha2::{Digest, Sha256};

/// ```
/// let hash = lask_check::deps::hash::hash_bytes(b"");
/// assert!(hash.starts_with("sha256-e3b0c442"));
/// ```
pub fn hash_bytes(bytes: &[u8]) -> Arc<str> {
    format!("sha256-{}", hex(&Sha256::digest(bytes))).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hash_file(path: &Path) -> io::Result<Arc<str>> {
    Ok(hash_bytes(&fs::read(path)?))
}

/// The hash of a tree. A file counts as the hash of its path and the
/// hash of its content, so that no two trees give the same bytes.
pub fn hash_tree(dir: &Path) -> io::Result<Arc<str>> {
    let mut all = Sha256::new();
    for entry in walk(dir)? {
        let path = dir.join(&entry.path);
        let content = if entry.is_link {
            // Marked, so that it cannot be taken for a file with the
            // same text.
            let target = fs::read_link(path)?;
            [b"symlink\0", target.as_os_str().as_bytes()].concat()
        } else {
            fs::read(path)?
        };
        all.update(Sha256::digest(entry.path.as_bytes()));
        all.update(Sha256::digest(content));
    }
    Ok(format!("sha256-{}", hex(&all.finalize())).into())
}

/// What [`hash_tree`] would read of a file or a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stamp {
    File(u64, SystemTime),
    Link(Arc<Path>),
}

/// The size and the time of each file of a tree, and the target of each
/// link: while it stays the same, so does the hash.
pub fn tree_stamp(dir: &Path) -> io::Result<Vec<(String, Stamp)>> {
    let stamp = |entry: Entry| {
        let path = dir.join(&entry.path);
        let stamp = if entry.is_link {
            Stamp::Link(fs::read_link(path)?.into())
        } else {
            let found = fs::metadata(path)?;
            Stamp::File(found.len(), found.modified()?)
        };
        Ok((entry.path, stamp))
    };
    walk(dir)?.into_iter().map(stamp).collect()
}

/// The symbolic links in a tree, relative to its root.
pub fn symlinks_under(dir: &Path) -> io::Result<Vec<String>> {
    let links = walk(dir)?.into_iter().filter(|e| e.is_link);
    Ok(links.map(|e| e.path).collect())
}

struct Entry {
    /// Relative to the root.
    path: String,
    is_link: bool,
}

/// The files and the links under a directory, in order, without what
/// `.git` directories hold.
fn walk(dir: &Path) -> io::Result<Vec<Entry>> {
    fn step(dir: &Path, prefix: &str, found: &mut Vec<Entry>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            let path = format!("{prefix}{}", name.to_string_lossy());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                step(&entry.path(), &format!("{path}/"), found)?;
            } else {
                let is_link = kind.is_symlink();
                found.push(Entry { path, is_link });
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    step(dir, "", &mut found)?;
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}
