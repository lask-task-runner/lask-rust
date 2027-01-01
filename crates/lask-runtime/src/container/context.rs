//! The files the build of a recipe is given (spec 10.2, 10.3): those its
//! `inputs` name, and no others. The tag of the image covers what is in
//! them. Both come from one reading, so that no file a build could copy is
//! left out of the tag.

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use lask_check::deps::hash::hash_bytes;
use sha2::{Digest, Sha256};

/// A link is not followed: it is the text of its target, as the engine
/// copies it. Of the mode of a file only whether it can be executed is of
/// the project, and the rest is of the machine.
#[derive(Clone, Copy, PartialEq)]
enum Entry {
    File { executable: bool },
    Link,
}

/// The hash of the files the inputs name, under the directory of the
/// context.
pub fn hash(root: &Path, inputs: &[String]) -> io::Result<String> {
    visit(root, inputs, |_, _, _| Ok(()))
}

/// Copies the files the inputs name to a directory, and gives the hash of
/// what was copied.
pub fn stage(root: &Path, inputs: &[String], dest: &Path) -> io::Result<String> {
    visit(root, inputs, |path, entry, bytes| {
        let to = dest.join(path);
        let mut dir = dest.to_path_buf();
        for part in path.parent().into_iter().flatten() {
            dir.push(part);
            if !dir.is_dir() {
                fs::create_dir(&dir)?;
                // Whatever the umask.
                fs::set_permissions(&dir, Permissions::from_mode(0o755))?;
            }
        }
        match entry {
            Entry::Link => symlink(fs::read_link(root.join(path))?, to),
            Entry::File { executable } => {
                fs::write(&to, bytes)?;
                let mode = if executable { 0o755 } else { 0o644 };
                fs::set_permissions(&to, Permissions::from_mode(mode))
            }
        }
    })
}

/// Reads every file the inputs name, in the order of their paths, and
/// hashes them: of each its path, its kind and its content.
fn visit(
    root: &Path,
    inputs: &[String],
    mut each: impl FnMut(&Path, Entry, &[u8]) -> io::Result<()>,
) -> io::Result<String> {
    let real_root = root.canonicalize().map_err(|e| at(root, e))?;
    let mut entries = BTreeMap::new();
    for input in inputs {
        // One reached over a link that leads out of the context would bring
        // in what the project does not hold.
        let whole = input == ".";
        let path = if whole {
            root.to_path_buf()
        } else {
            root.join(input)
        };
        let holder = if whole { Some(root) } else { path.parent() };
        let holder = holder.unwrap_or(root);
        if !holder
            .canonicalize()
            .map_err(|e| at(&path, e))?
            .starts_with(&real_root)
        {
            return Err(io::Error::other(format!(
                "'{input}' leads out of the build context"
            )));
        }
        let relative = if whole {
            PathBuf::new()
        } else {
            PathBuf::from(input)
        };
        walk(root, relative, &mut entries)?;
    }
    let mut hashed = Vec::new();
    for (path, (relative, entry)) in &entries {
        let full = root.join(relative);
        let bytes = match entry {
            Entry::File { .. } => fs::read(&full),
            Entry::Link => fs::read_link(&full).map(|t| t.to_string_lossy().into_owned().into()),
        };
        let bytes = bytes.map_err(|e| at(&full, e))?;
        each(relative, *entry, &bytes)?;
        hashed.extend(Sha256::digest(path));
        hashed.push(match entry {
            Entry::File { executable: false } => b'f',
            Entry::File { executable: true } => b'x',
            Entry::Link => b'l',
        });
        hashed.extend(Sha256::digest(&bytes));
    }
    Ok(hash_bytes(&hashed).to_string())
}

/// The entries found, by their paths as text, whose order is that of the
/// hash.
type Entries = BTreeMap<String, (PathBuf, Entry)>;

fn walk(root: &Path, relative: PathBuf, entries: &mut Entries) -> io::Result<()> {
    // The context may itself be a link, and is then what it leads to.
    let whole = relative.as_os_str().is_empty();
    let path = if whole {
        root.join(".")
    } else {
        root.join(&relative)
    };
    let found = fs::symlink_metadata(&path).map_err(|e| at(&path, e))?;
    let entry = if found.is_symlink() {
        Entry::Link
    } else if found.is_file() {
        Entry::File {
            executable: found.permissions().mode() & 0o100 != 0,
        }
    } else if found.is_dir() {
        for child in fs::read_dir(&path).map_err(|e| at(&path, e))? {
            let name = child.map_err(|e| at(&path, e))?.file_name();
            if name != ".git" {
                walk(root, relative.join(name), entries)?;
            }
        }
        return Ok(());
    } else {
        return Err(io::Error::other(format!(
            "'{}' is not a file, a directory or a symbolic link",
            relative.display()
        )));
    };
    let name = relative.to_string_lossy().into_owned();
    entries.insert(name, (relative, entry));
    Ok(())
}

fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}
