//! Regular expressions (spec 15.3): POSIX extended ones, with `\d`, `\w`
//! and `\s`. A match is the leftmost one, and the longest there.
//!
//! No pattern makes a match backtrack: a task runs unattended, and one
//! that did would stall it instead of reporting an error. The text is
//! searched once, with every way to match followed at the same time.
//! What the groups matched is found after, inside the match.

mod captures;
mod parse;
mod program;

use program::Program;

pub struct Regex {
    program: Program,
}

/// The ranges of a match: the whole of it, then each group that took
/// part, in characters.
struct Match {
    groups: Vec<Option<(usize, usize)>>,
}

impl Match {
    fn whole(&self) -> (usize, usize) {
        self.groups[0].unwrap_or_default()
    }

    /// The text of a group; empty for one that took no part.
    fn text(&self, chars: &[char], i: usize) -> String {
        let (start, end) = self.groups[i].unwrap_or_default();
        chars[start..end].iter().collect()
    }
}

impl Regex {
    /// Compiles a pattern, or says why it cannot be.
    pub fn new(pattern: &str) -> Result<Regex, String> {
        let ere = translate(pattern)?;
        let (tree, groups) = parse::parse(&ere)
            .ok_or_else(|| format!("malformed regular expression: '{pattern}'"))?;
        Ok(Regex {
            program: Program::new(&tree, groups),
        })
    }

    pub fn is_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        self.program.find(&chars, 0).is_some()
    }

    /// Whether the pattern matches the whole text. Matching is
    /// leftmost-longest, so when some match spans the text, the one found
    /// does.
    pub fn is_full_match(&self, text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        self.program.find(&chars, 0) == Some((0, chars.len()))
    }

    /// The whole match followed by what each group matched, or nothing
    /// when the pattern does not match. A group that took no part gives
    /// the empty string.
    pub fn groups(&self, text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        match self.find(&chars, 0) {
            Some(m) => (0..m.groups.len()).map(|i| m.text(&chars, i)).collect(),
            None => vec![],
        }
    }

    /// Replaces every match, from left to right, none over another. `$0`
    /// to `$9` stand for the whole match and the groups, and `$$` for a
    /// `$`.
    pub fn replace_all(&self, text: &str, replacement: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut at = 0;
        while at <= chars.len()
            && let Some(m) = self.find(&chars, at)
        {
            let (start, end) = m.whole();
            out.extend(&chars[at..start]);
            expand(&mut out, replacement, &m, &chars);
            at = end;
            if start == end {
                // An empty match moves on by one character, so that the
                // scan does not stand still on it.
                out.extend(chars.get(end));
                at += 1;
            }
        }
        out.extend(chars.get(at..).unwrap_or_default());
        out
    }

    fn find(&self, chars: &[char], from: usize) -> Option<Match> {
        let (start, end) = self.program.find(chars, from)?;
        Some(Match {
            groups: captures::groups(&self.program, chars, start, end),
        })
    }
}

fn expand(out: &mut String, replacement: &str, m: &Match, chars: &[char]) {
    let mut rest = replacement.chars().peekable();
    while let Some(c) = rest.next() {
        let group = rest.peek().and_then(|d| d.to_digit(10));
        match (c, group) {
            ('$', Some(i)) => {
                rest.next();
                let i = i as usize;
                if i < m.groups.len() {
                    out.push_str(&m.text(chars, i));
                }
            }
            ('$', None) if rest.next_if_eq(&'$').is_some() => out.push('$'),
            _ => out.push(c),
        }
    }
}

/// The set that an escape POSIX lacks stands for, and whether it is that
/// set or every other character.
fn class_of(escaped: char) -> Option<(bool, &'static str)> {
    let set = match escaped.to_ascii_lowercase() {
        'd' => "0-9",
        'w' => "0-9A-Za-z_",
        's' => " \t\n\r\x0c\x0b",
        _ => return None,
    };
    Some((escaped.is_ascii_lowercase(), set))
}

/// Rewrites the escapes that POSIX lacks into what they stand for.
/// Everything else is passed on as it is, escaped characters included.
///
/// ```
/// use lask_check::regex::translate;
/// assert_eq!(translate(r"^\d+$").unwrap(), "^[0-9]+$");
/// assert_eq!(translate(r"[\d.]").unwrap(), "[0-9.]");
/// assert!(translate(r"[\D]").is_err());
/// ```
pub fn translate(pattern: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = pattern.chars();
    while let Some(c) = rest.next() {
        match c {
            '\\' => {
                let Some(c) = rest.next() else {
                    return Err("regular expression ends in a trailing backslash".into());
                };
                match class_of(c) {
                    Some((true, set)) => out.extend(["[", set, "]"]),
                    Some((false, set)) => out.extend(["[^", set, "]"]),
                    None => out.extend(['\\', c]),
                }
            }
            '[' => {
                out.push('[');
                translate_bracket(&mut rest, &mut out)?;
            }
            _ => out.push(c),
        }
    }
    Ok(out)
}

/// Inside a bracket expression an escape stands for its set without
/// brackets of its own. A negated one has no such form.
fn translate_bracket(rest: &mut std::str::Chars, out: &mut String) -> Result<(), String> {
    let mut leading = true;
    while let Some(c) = rest.next() {
        match c {
            ']' if !leading => {
                out.push(']');
                return Ok(());
            }
            '^' if leading => {
                out.push('^');
                continue;
            }
            '\\' => match rest.next() {
                Some(c) => match class_of(c) {
                    Some((true, set)) => out.push_str(set),
                    Some((false, _)) => {
                        return Err(format!("'\\{c}' cannot be used inside a character class"));
                    }
                    None => out.extend(['\\', c]),
                },
                None => out.push('\\'),
            },
            _ => out.push(c),
        }
        leading = false;
    }
    Err("unterminated character class in a regular expression".into())
}
