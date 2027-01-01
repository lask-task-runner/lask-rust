//! Path operations (spec 15.10): lexical, and POSIX whatever the host
//! is, so that a path computed here means the same inside a container.

pub fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// The parts joined and normalized. An absolute part discards what is
/// before it.
pub fn join<S: AsRef<str>>(parts: impl IntoIterator<Item = S>) -> String {
    let mut joined = String::new();
    for part in parts {
        let part = part.as_ref();
        if is_absolute(part) {
            joined.clear();
        } else if !part.is_empty() && !joined.is_empty() {
            joined.push('/');
        }
        joined.push_str(part);
    }
    normalize(&joined)
}

/// Without its trailing separators, unless it is nothing else.
fn trimmed(path: &str) -> &str {
    match path.trim_end_matches('/') {
        "" => path,
        rest => rest,
    }
}

/// What is before the last component: `.` for one alone, and `/` for a
/// child of the root and the root itself.
pub fn dirname(path: &str) -> &str {
    let root_or_here = if is_absolute(path) { "/" } else { "." };
    match trimmed(path).rsplit_once('/') {
        None | Some((_, "")) => root_or_here,
        Some((parent, _)) if parent.trim_end_matches('/').is_empty() => "/",
        Some((parent, _)) => trimmed(parent),
    }
}

/// The last component, whatever separators follow it.
pub fn basename(path: &str) -> &str {
    match trimmed(path).rsplit('/').next() {
        Some("") | None if is_absolute(path) => "/",
        Some("") | None => path,
        Some(name) => name,
    }
}

/// The last extension of the last component, with its dot. A name whose
/// only dot is its first character has none, and nor has `..`.
pub fn extname(path: &str) -> &str {
    let name = basename(path);
    match name.rfind('.') {
        None | Some(0) => "",
        Some(_) if name == ".." => "",
        Some(at) => &name[at..],
    }
}

/// Without repeated separators and `.`, and with each `..` resolved as
/// far as it can be: one that starts a relative path stays.
pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let absolute = is_absolute(path);
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            part => parts.push(part),
        }
    }
    match (absolute, parts.join("/")) {
        (true, joined) => format!("/{joined}"),
        (false, joined) if joined.is_empty() => ".".into(),
        (false, joined) => joined,
    }
}
