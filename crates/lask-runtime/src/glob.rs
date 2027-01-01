//! The patterns of the built-in `glob` (spec 15.11). Matching looks at no
//! file, so that the files of the host and those that `find` lists in a
//! container are matched alike.

/// Whether a path matches a pattern. A name that begins with `.` is matched
/// only by a component that does too.
pub fn matches(pattern: &str, path: &str) -> bool {
    components(&parts(pattern), &parts(path))
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|p| !p.is_empty()).collect()
}

fn components(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern, path) {
        ([], path) => path.is_empty(),
        (["**", rest @ ..], path) => {
            components(rest, path)
                || matches!(path, [c, below @ ..]
                    if !c.starts_with('.') && components(pattern, below))
        }
        ([p, rest @ ..], [c, below @ ..]) => component(p, c) && components(rest, below),
        (_, []) => false,
    }
}

/// The directory a traversal starts from: the leading components of the
/// pattern that are not patterns themselves, and not the last, which is
/// what is matched. It is rooted where the pattern is, and empty where that
/// is the working directory.
pub fn root(pattern: &str) -> String {
    let mut parts = parts(pattern);
    parts.pop();
    let literal = parts.iter().take_while(|p| !p.contains(['*', '?', '[']));
    let literal = literal.copied().collect::<Vec<_>>().join("/");
    let root = if pattern.starts_with('/') { "/" } else { "" };
    format!("{root}{literal}")
}

fn component(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let (pattern, name): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), name.chars().collect());
    characters(&pattern, &name)
}

fn characters(pattern: &[char], name: &[char]) -> bool {
    match (pattern, name) {
        ([], name) => name.is_empty(),
        (['*', rest @ ..], name) => (0..=name.len()).any(|n| characters(rest, &name[n..])),
        (_, []) => false,
        (['?', rest @ ..], [_, name @ ..]) => characters(rest, name),
        (['[', rest @ ..], [c, name @ ..]) if Class::parse(rest).is_some() => {
            let (class, rest) = Class::parse(rest).expect("as the guard says");
            class.holds(*c) && characters(rest, name)
        }
        ([p, rest @ ..], [c, name @ ..]) => p == c && characters(rest, name),
    }
}

/// `[...]`: characters and ranges of them, negated with `!` or `^`. A `]`
/// that comes first is one of the characters, and a class that does not end
/// is none.
struct Class {
    negated: bool,
    ranges: Vec<(char, char)>,
}

impl Class {
    fn parse(after: &[char]) -> Option<(Class, &[char])> {
        let (negated, mut rest) = match after {
            ['!' | '^', rest @ ..] => (true, rest),
            rest => (false, rest),
        };
        let mut ranges = Vec::new();
        if let [']', after @ ..] = rest {
            ranges.push((']', ']'));
            rest = after;
        }
        loop {
            rest = match rest {
                [] => return None,
                [']', rest @ ..] => return Some((Class { negated, ranges }, rest)),
                [a, '-', b, rest @ ..] if *b != ']' => {
                    ranges.push((*a, *b));
                    rest
                }
                [a, rest @ ..] => {
                    ranges.push((*a, *a));
                    rest
                }
            };
        }
    }

    fn holds(&self, c: char) -> bool {
        self.ranges.iter().any(|(a, b)| (*a..=*b).contains(&c)) != self.negated
    }
}
