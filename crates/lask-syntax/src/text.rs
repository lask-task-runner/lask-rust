//! Names as the command line writes them, and text made fit for a
//! terminal.

use std::collections::BTreeSet;

/// The declaration a name on the command line designates (spec 11.2):
/// identifiers have no `-`.
///
/// ```
/// assert_eq!(lask_syntax::text::kebab_to_snake("show-version"), "show_version");
/// ```
pub fn kebab_to_snake(name: &str) -> String {
    name.replace('-', "_")
}

/// How the command line writes a name (spec 11.6). A leading `_` is
/// kept, since a word that begins with `-` is read as an option.
///
/// ```
/// use lask_syntax::text::snake_to_kebab;
/// assert_eq!(snake_to_kebab("show_version"), "show-version");
/// assert_eq!(snake_to_kebab("_build_all"), "_build-all");
/// ```
pub fn snake_to_kebab(name: &str) -> String {
    let rest = name.trim_start_matches('_');
    format!(
        "{}{}",
        &name[..name.len() - rest.len()],
        rest.replace('_', "-")
    )
}

/// How the command line writes a qualified name (spec 11.2, 11.6).
///
/// ```
/// assert_eq!(lask_syntax::text::cli_path("db_tools.run_migrations"), "db-tools run-migrations");
/// ```
pub fn cli_path(name: &str) -> String {
    name.split('.')
        .map(snake_to_kebab)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The namespaces that qualified names go through.
///
/// ```
/// let ns = lask_syntax::text::namespaces_of(["db.tools.migrate", "build"]);
/// assert_eq!(ns.into_iter().collect::<Vec<_>>(), ["db", "db.tools"]);
/// ```
pub fn namespaces_of<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for n in names {
        let n = n.as_ref();
        out.extend(n.match_indices('.').map(|(i, _)| n[..i].to_string()));
    }
    out
}

/// The function path at the head of the words of a command line (spec
/// 11.2): the first word, and each word after it while what has been
/// read names a namespace. Returns the path as declared, and how many
/// words it took.
///
/// ```
/// use lask_syntax::text::{function_path, namespaces_of};
/// let ns = namespaces_of(["db.migrate"]);
/// assert_eq!(function_path(&ns, &["db", "migrate", "--dry-run"]), ("db.migrate".into(), 2));
/// assert_eq!(function_path(&ns, &["db.migrate", "x"]), ("db.migrate".into(), 1));
/// ```
pub fn function_path<S: AsRef<str>>(namespaces: &BTreeSet<String>, words: &[S]) -> (String, usize) {
    let Some(first) = words.first() else {
        return (String::new(), 0);
    };
    let mut path = kebab_to_snake(first.as_ref());
    let mut taken = 1;
    while let Some(w) = words.get(taken)
        && namespaces.contains(&path)
        && !w.as_ref().starts_with('-')
    {
        path = format!("{path}.{}", kebab_to_snake(w.as_ref()));
        taken += 1;
    }
    (path, taken)
}

/// A diagnostic as a terminal may be shown it (spec 14.3): what it
/// quotes cannot move the cursor, retitle the window or write over the
/// line. Color sequences are dropped, and any other control character
/// but a newline and a tab is written as its escape.
///
/// ```
/// use lask_syntax::text::terminal_text;
/// assert_eq!(terminal_text("\x1b[31mred\x1b[0m\tok\nnext"), "red\tok\nnext");
/// assert_eq!(
///     terminal_text("real\rfake \x1b[2J \x1b]0;title\x07"),
///     "real\\rfake \\x1b[2J \\x1b]0;title\\x07"
/// );
/// assert_eq!(terminal_text("dos\r\nlines"), "dos\nlines");
/// ```
pub fn terminal_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\n' | '\t' => out.push(c),
            '\x1b' if let Some(after) = color(rest) => rest = after,
            '\r' if rest.starts_with('\n') => {}
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn color(s: &str) -> Option<&str> {
    s.strip_prefix('[')?
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == ';' || c == ':')
        .strip_prefix('m')
}

/// A string as an interpreted literal of the language writes it (spec
/// 3): quotes and backslashes escaped, the escapes the language has for a
/// newline, a return and a tab, `\\u{...}` for any other control
/// character, and the `#` of a `#{` escaped, so that it does not read as
/// an interpolation.
///
/// ```
/// use lask_syntax::text::quote_string;
/// let quoted = quote_string("a\"b\\c\n日\0#{x}");
/// assert_eq!(quoted, r##""a\"b\\c\n日\u{0}\u{23}{x}""##);
/// ```
pub fn quote_string(s: &str) -> String {
    let mut out = String::from("\"");
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' if chars.peek() == Some(&'{') => out.push_str("\\u{23}"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0'..' ' | '\x7f' => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}
