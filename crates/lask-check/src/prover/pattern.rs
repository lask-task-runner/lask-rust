//! The patterns of `regex_test` and `regex_full_test` (spec 15.3) as
//! regular expressions of SMT-LIB, so that the prover knows which strings
//! a pattern matches (spec 4.7). A pattern is read as the engine reads it
//! ([`crate::regex`]): POSIX ERE, after the `\d` `\w` `\s` escapes are
//! rewritten, with `^` and `$` also matching at the start and the end of
//! a line, and with `.` and a negated bracket expression not matching a
//! newline.
//!
//! What is not read here exactly is not read at all: a pattern with an
//! anchor inside it, a named class other than `[:digit:]` and
//! `[:xdigit:]`, or a backslash in a bracket expression gives nothing,
//! and the prover knows of it only that it gives one answer of one
//! string.

use super::smt::string;
use crate::regex::translate;

const NEWLINE: &str = "(str.to_re \"\\u{a}\")";

/// The language of the strings in which a pattern matches somewhere.
///
/// ```
/// use lask_check::prover::pattern::search_language;
/// assert_eq!(
///     search_language("^[a-z]+$").unwrap(),
///     "(re.++ (re.union (str.to_re \"\") (re.++ re.all (str.to_re \"\\u{a}\"))) \
///      (re.+ (re.range \"a\" \"z\")) \
///      (re.union (str.to_re \"\") (re.++ (str.to_re \"\\u{a}\") re.all)))"
/// );
/// assert_eq!(
///     search_language("ab").unwrap(),
///     "(re.++ re.all (re.++ (str.to_re \"a\") (str.to_re \"b\")) re.all)"
/// );
/// assert_eq!(search_language("a^b"), None);
/// assert_eq!(search_language("[[:alpha:]]"), None);
/// ```
pub fn search_language(pattern: &str) -> Option<String> {
    let line_start = format!("(re.union (str.to_re \"\") (re.++ re.all {NEWLINE}))");
    let line_end = format!("(re.union (str.to_re \"\") (re.++ {NEWLINE} re.all))");
    let all = || String::from("re.all");
    let search = |b: Branch| {
        let before = if b.at_start {
            line_start.clone()
        } else {
            all()
        };
        let after = if b.at_end { line_end.clone() } else { all() };
        sequence(vec![before, b.body, after])
    };
    Some(union(branches(pattern)?.into_iter().map(search).collect()))
}

/// The language of the strings a pattern matches the whole of. There a
/// `^` that begins an alternative is at the start of the string and a `$`
/// that ends one at its end, so both always match.
///
/// ```
/// use lask_check::prover::pattern::whole_language;
/// assert_eq!(whole_language("^[a-z]+$").unwrap(), "(re.+ (re.range \"a\" \"z\"))");
/// assert_eq!(
///     whole_language("ab|^c").unwrap(),
///     "(re.union (re.++ (str.to_re \"a\") (str.to_re \"b\")) (str.to_re \"c\"))"
/// );
/// assert_eq!(whole_language("a^b"), None);
/// ```
pub fn whole_language(pattern: &str) -> Option<String> {
    Some(union(
        branches(pattern)?.into_iter().map(|b| b.body).collect(),
    ))
}

/// A top-level alternative of a pattern: whether a `^` begins it and a
/// `$` ends it, and the language of what is between.
struct Branch {
    at_start: bool,
    body: String,
    at_end: bool,
}

fn branches(pattern: &str) -> Option<Vec<Branch>> {
    let pattern: Vec<char> = translate(pattern).ok()?.chars().collect();
    let branch = |mut s: &[char]| {
        let at_start = s.first() == Some(&'^');
        if at_start {
            s = &s[1..];
        }
        let at_end = match s.split_last() {
            // A dollar is escaped when an odd number of backslashes
            // comes before it.
            Some(('$', before)) => before.iter().rev().take_while(|c| **c == '\\').count() % 2 == 0,
            _ => false,
        };
        if at_end {
            s = &s[..s.len() - 1];
        }
        let mut reader = Reader(s);
        let body = reader.alternation()?;
        reader.0.is_empty().then_some(Branch {
            at_start,
            body,
            at_end,
        })
    };
    top_level(&pattern)?.into_iter().map(branch).collect()
}

/// The top-level alternatives of a pattern, split at the bars outside
/// groups and bracket expressions.
fn top_level(pattern: &[char]) -> Option<Vec<&[char]>> {
    let (mut out, mut start, mut depth, mut at) = (Vec::new(), 0, 0, 0);
    while let Some(c) = pattern.get(at) {
        match c {
            '\\' if at + 1 < pattern.len() => at += 1,
            '[' => at += bracket_end(&pattern[at + 1..])?,
            '(' => depth += 1,
            ')' => depth -= 1,
            '|' if depth == 0 => {
                out.push(&pattern[start..at]);
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    (depth == 0).then(|| {
        out.push(&pattern[start..]);
        out
    })
}

/// How long a bracket expression is after its `[`, its `]` included.
fn bracket_end(s: &[char]) -> Option<usize> {
    let mut at = usize::from(s.first() == Some(&'^'));
    if s.get(at) == Some(&']') {
        at += 1;
    }
    loop {
        match s.get(at)? {
            ']' => return Some(at + 1),
            '[' if s.get(at + 1) == Some(&':') => {
                let name = s[at + 2..].windows(2).position(|w| w == [':', ']'])?;
                at += 2 + name + 2;
            }
            _ => at += 1,
        }
    }
}

/// Reads a pattern with no anchors, from its start on.
struct Reader<'a>(&'a [char]);

impl Reader<'_> {
    fn take(&mut self) -> Option<char> {
        let (c, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*c)
    }

    fn alternation(&mut self) -> Option<String> {
        let first = self.sequence()?;
        if self.0.first() != Some(&'|') {
            return Some(first);
        }
        self.take();
        Some(union(vec![first, self.alternation()?]))
    }

    fn sequence(&mut self) -> Option<String> {
        let mut parts = Vec::new();
        while !matches!(self.0.first(), None | Some('|' | ')')) {
            let atom = self.atom()?;
            parts.push(self.quantified(atom)?);
        }
        Some(sequence(parts))
    }

    fn atom(&mut self) -> Option<String> {
        match self.take()? {
            '(' => {
                let inner = self.alternation()?;
                (self.take() == Some(')')).then_some(inner)
            }
            '[' => {
                let (body, rest) = self.0.split_at(bracket_end(self.0)?);
                self.0 = rest;
                bracket(&body[..body.len() - 1])
            }
            '.' => Some(format!("(re.diff re.allchar {NEWLINE})")),
            '\\' => self.take().map(literal),
            '^' | '$' | '*' | '+' | '?' => None,
            c => Some(literal(c)),
        }
    }

    fn quantified(&mut self, atom: String) -> Option<String> {
        let mut r = atom;
        loop {
            r = match self.0.first() {
                Some('*') => format!("(re.* {r})"),
                Some('+') => format!("(re.+ {r})"),
                Some('?') => format!("(re.opt {r})"),
                Some('{') => match bound(&self.0[1..]) {
                    Some((low, high, length)) => {
                        self.0 = &self.0[length..];
                        let times = |low, high| format!("((_ re.loop {low} {high}) {r})");
                        match high {
                            High::Bound(high) if high < low => return None,
                            High::Bound(high) => times(low, high),
                            High::None => sequence(vec![times(low, low), format!("(re.* {r})")]),
                        }
                    }
                    // Not a bound: the brace is a character, as the
                    // engine reads it.
                    None => return Some(r),
                },
                _ => return Some(r),
            };
            self.take();
        }
    }
}

enum High {
    Bound(u32),
    None,
}

/// `m}`, `m,}` or `m,n}` at the start of a text, with its length.
fn bound(s: &[char]) -> Option<(u32, High, usize)> {
    fn number(s: &[char]) -> Option<(u32, &[char])> {
        let digits = s.iter().take_while(|c| c.is_ascii_digit()).count();
        let text: String = s[..digits].iter().collect();
        let read = (1..=4).contains(&digits).then(|| text.parse().ok());
        Some((read??, &s[digits..]))
    }
    let (low, rest) = number(s)?;
    let (high, rest) = match rest {
        ['}', rest @ ..] => (High::Bound(low), rest),
        [',', '}', rest @ ..] => (High::None, rest),
        [',', rest @ ..] => match number(rest)? {
            (high, ['}', rest @ ..]) => (High::Bound(high), rest),
            _ => return None,
        },
        _ => return None,
    };
    Some((low, high, s.len() - rest.len()))
}

/// The body of a bracket expression, its brackets taken off.
fn bracket(body: &[char]) -> Option<String> {
    if let ['^', rest @ ..] = body {
        let mut excluded = vec![NEWLINE.to_string()];
        excluded.extend(members(rest)?);
        return Some(format!("(re.diff re.allchar {})", union(excluded)));
    }
    members(body).map(union)
}

fn members(mut s: &[char]) -> Option<Vec<String>> {
    let range = |a: char, b: char| {
        let end = |c: char| string(c.encode_utf8(&mut [0; 4]));
        format!("(re.range {} {})", end(a), end(b))
    };
    let mut out = Vec::new();
    loop {
        s = match s {
            [] => return Some(out),
            ['\\', ..] | ['[', '=' | '.', ..] => return None,
            ['[', ':', rest @ ..] => {
                let end = rest.iter().position(|c| *c == ':')?;
                let name: String = rest[..end].iter().collect();
                out.push(match &*name {
                    "digit" => range('0', '9'),
                    "xdigit" => union(vec![range('0', '9'), range('a', 'f'), range('A', 'F')]),
                    _ => return None,
                });
                match &rest[end..] {
                    [':', ']', rest @ ..] => rest,
                    _ => return None,
                }
            }
            [a, '-', b, rest @ ..] if *b != ']' => {
                if a > b {
                    return None;
                }
                out.push(range(*a, *b));
                rest
            }
            [c, rest @ ..] => {
                out.push(literal(*c));
                rest
            }
        }
    }
}

fn literal(c: char) -> String {
    format!("(str.to_re {})", string(c.encode_utf8(&mut [0; 4])))
}

fn union(mut languages: Vec<String>) -> String {
    match languages.len() {
        0 => "re.none".into(),
        1 => languages.remove(0),
        _ => format!("(re.union {})", languages.join(" ")),
    }
}

fn sequence(mut languages: Vec<String>) -> String {
    match languages.len() {
        0 => "(str.to_re \"\")".into(),
        1 => languages.remove(0),
        _ => format!("(re.++ {})", languages.join(" ")),
    }
}
