//! What the string functions count as white space (spec 15.3).

/// The text without the white space around it.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// A space, or one of the line and tab characters of ASCII. The line
/// separators of Unicode are not.
fn is_space(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}')
}
