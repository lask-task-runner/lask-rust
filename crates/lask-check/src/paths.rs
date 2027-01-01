//! Paths as text. A module is known by its path, which appears in
//! diagnostics and in lock files, so the form of a path matters.

/// Without `.` and repeated separators, and with `..` applied to the
/// directory before it, without asking the file system.
///
/// ```
/// use lask_check::paths::collapse;
/// assert_eq!(collapse("./a/../b//c.lask"), "b/c.lask");
/// assert_eq!(collapse("../a"), "../a");
/// assert_eq!(collapse("/"), "/");
/// assert_eq!(collapse("a/.."), ".");
/// ```
pub fn collapse(path: &str) -> String {
    let root = if path.starts_with('/') { "/" } else { "" };
    let mut kept: Vec<&str> = Vec::new();
    for part in parts(path) {
        match part {
            ".." if kept.last().is_some_and(|k| *k != "..") => {
                kept.pop();
            }
            ".." if !root.is_empty() && kept.is_empty() => kept.push(part),
            _ => kept.push(part),
        }
    }
    let joined = kept.join("/");
    if root.is_empty() && joined.is_empty() {
        ".".into()
    } else {
        format!("{root}{joined}")
    }
}

/// The names a path is made of, without `.`.
pub fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|p| !p.is_empty() && *p != ".")
}

/// A path in a directory. An absolute one is not in it.
///
/// ```
/// use lask_check::paths::join;
/// assert_eq!(join("a", "b"), "a/b");
/// assert_eq!(join("/", "b"), "/b");
/// assert_eq!(join("a", "/b"), "/b");
/// assert_eq!(join("", "b"), "b");
/// ```
pub fn join(dir: &str, path: &str) -> String {
    if path.starts_with('/') || dir.is_empty() {
        path.into()
    } else if dir.ends_with('/') {
        format!("{dir}{path}")
    } else {
        format!("{dir}/{path}")
    }
}

/// The directory a path is in.
///
/// ```
/// use lask_check::paths::directory;
/// assert_eq!(directory("a/b.lask"), "a");
/// assert_eq!(directory("b.lask"), ".");
/// assert_eq!(directory("/b.lask"), "/");
/// ```
pub fn directory(path: &str) -> &str {
    match path.rfind('/') {
        None => ".",
        Some(0) => "/",
        Some(i) => path[..i].trim_end_matches('/'),
    }
}

/// Whether a path is in a directory, or is the directory.
///
/// ```
/// use lask_check::paths::is_in;
/// assert!(is_in("/a/b", "/a"));
/// assert!(!is_in("/ab", "/a"));
/// ```
pub fn is_in(path: &str, dir: &str) -> bool {
    path.starts_with('/') == dir.starts_with('/') && {
        let mut of_path = parts(path);
        parts(dir).all(|d| of_path.next() == Some(d))
    }
}
