//! The syntax of extended regular expressions.

/// A place between two characters, or what is around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Assertion {
    LineStart,
    LineEnd,
    TextStart,
    TextEnd,
    WordStart,
    WordEnd,
    WordEdge,
    NotWordEdge,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Set {
    pub negated: bool,
    pub ranges: Vec<(char, char)>,
}

impl Set {
    /// Neither `.` nor a negated set holds a newline.
    pub fn contains(&self, c: char) -> bool {
        let listed = self.ranges.iter().any(|(a, b)| *a <= c && c <= *b);
        if self.negated {
            !listed && c != '\n'
        } else {
            listed
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Tree {
    Empty,
    Assert(Assertion),
    Set(Set),
    /// A group, with its number from 1.
    Group(usize, Box<Tree>),
    Concat(Vec<Tree>),
    Either(Vec<Tree>),
    Repeat {
        item: Box<Tree>,
        min: usize,
        max: Option<usize>,
    },
}

impl Tree {
    /// Whether it can match nothing but the empty text.
    pub fn is_only_empty(&self) -> bool {
        match self {
            Tree::Empty => true,
            // An anchor written as an escape is not taken for one.
            Tree::Assert(a) => matches!(a, Assertion::LineStart | Assertion::LineEnd),
            Tree::Set(_) => false,
            Tree::Group(_, t) => t.is_only_empty(),
            Tree::Concat(ts) | Tree::Either(ts) => ts.iter().all(Tree::is_only_empty),
            Tree::Repeat { item, max, .. } => *max == Some(0) || item.is_only_empty(),
        }
    }
}

/// The tree of a pattern, and how many groups it has.
pub(super) fn parse(pattern: &str) -> Option<(Tree, usize)> {
    let mut p = Parser {
        chars: pattern.chars().collect(),
        at: 0,
        groups: 0,
    };
    let tree = p.either()?;
    (p.at == p.chars.len()).then_some((tree, p.groups))
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.chars[self.at..]
            .iter()
            .copied()
            .take(text.len())
            .eq(text.chars());
        if found {
            self.at += text.len();
        }
        found
    }

    fn either(&mut self) -> Option<Tree> {
        let mut branches = vec![self.branch()?];
        while self.eat("|") {
            branches.push(self.branch()?);
        }
        Some(match branches.len() {
            1 => branches.remove(0),
            _ => Tree::Either(branches),
        })
    }

    /// One piece or more: an empty one is written `()`.
    fn branch(&mut self) -> Option<Tree> {
        let mut pieces = vec![self.piece()?];
        while !matches!(self.peek(), None | Some('|' | ')')) {
            pieces.push(self.piece()?);
        }
        Some(match pieces.len() {
            1 => pieces.remove(0),
            _ => Tree::Concat(pieces),
        })
    }

    fn piece(&mut self) -> Option<Tree> {
        let item = self.atom()?;
        let (min, max) = if self.eat("?") {
            (0, Some(1))
        } else if self.eat("+") {
            (1, None)
        } else if self.eat("*") {
            (0, None)
        } else if let Some(bounds) = self.bounds() {
            bounds
        } else {
            return Some(item);
        };
        let item = Box::new(item);
        Some(Tree::Repeat { item, min, max })
    }

    /// `{n}`, `{n,}` or `{n,m}`. Anything else is left where it is.
    fn bounds(&mut self) -> Option<(usize, Option<usize>)> {
        let start = self.at;
        let found = (|| {
            let min = self.eat("{").then(|| self.number())??;
            let max = if !self.eat(",") {
                Some(min)
            } else if self.peek()?.is_ascii_digit() {
                Some(self.number().filter(|max| min <= *max)?)
            } else {
                None
            };
            self.eat("}").then_some((min, max))
        })();
        if found.is_none() {
            self.at = start;
        }
        found
    }

    fn number(&mut self) -> Option<usize> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        let digits: String = self.chars[start..self.at].iter().collect();
        digits.parse().ok()
    }

    fn atom(&mut self) -> Option<Tree> {
        let one = |c| {
            Tree::Set(Set {
                negated: false,
                ranges: vec![(c, c)],
            })
        };
        Some(match self.next()? {
            '^' => Tree::Assert(Assertion::LineStart),
            '$' => Tree::Assert(Assertion::LineEnd),
            '(' => {
                self.groups += 1;
                let number = self.groups;
                let inner = if self.peek() == Some(')') {
                    Tree::Empty
                } else {
                    self.either()?
                };
                self.eat(")")
                    .then(|| Tree::Group(number, Box::new(inner)))?
            }
            '[' => self.bracket()?,
            '.' => Tree::Set(Set {
                negated: true,
                ranges: vec![],
            }),
            '\\' => match self.next()? {
                '`' => Tree::Assert(Assertion::TextStart),
                '\'' => Tree::Assert(Assertion::TextEnd),
                '<' => Tree::Assert(Assertion::WordStart),
                '>' => Tree::Assert(Assertion::WordEnd),
                'b' => Tree::Assert(Assertion::WordEdge),
                'B' => Tree::Assert(Assertion::NotWordEdge),
                c => one(c),
            },
            '{' if self.peek().is_some_and(|c| c.is_ascii_digit()) => return None,
            '|' | ')' | '*' | '+' | '?' => return None,
            c => one(c),
        })
    }

    fn bracket(&mut self) -> Option<Tree> {
        let negated = self.eat("^");
        let mut ranges = Vec::new();
        if self.eat("]") {
            ranges.push((']', ']'));
        } else if self.peek() == Some(']') {
            return None;
        }
        loop {
            if let Some(name) = self.named("[:", ":]") {
                ranges.extend_from_slice(class(&name));
            } else if let Some(characters) = self.named("[=", "=]") {
                ranges.extend(characters.chars().map(|c| (c, c)));
            } else if self.named("[.", ".]").is_some() {
                // No collating element matches anything.
            } else {
                match self.next()? {
                    ']' => break,
                    start => match self.chars[self.at..] {
                        ['-', end, ..] if end != ']' => {
                            self.at += 2;
                            (start <= end).then(|| ranges.push((start, end)))?;
                        }
                        _ => ranges.push((start, start)),
                    },
                }
            }
        }
        Some(Tree::Set(Set { negated, ranges }))
    }

    /// What is between the two marks, neither of whose characters is in
    /// it.
    fn named(&mut self, open: &str, close: &str) -> Option<String> {
        let start = self.at;
        if self.eat(open) {
            let from = self.at;
            while self.peek().is_some_and(|c| !close.contains(c)) {
                self.at += 1;
            }
            let name: String = self.chars[from..self.at].iter().collect();
            if !name.is_empty() && self.eat(close) {
                return Some(name);
            }
        }
        self.at = start;
        None
    }
}

/// The characters of a POSIX class; none for a name that is none.
fn class(name: &str) -> &'static [(char, char)] {
    match name {
        "alnum" => &[('0', '9'), ('A', 'Z'), ('a', 'z')],
        "digit" => &[('0', '9')],
        "punct" => &[('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
        "alpha" => &[('A', 'Z'), ('a', 'z')],
        "graph" => &[('!', '~')],
        "space" => &[('\t', '\r'), (' ', ' ')],
        "blank" => &[('\t', '\t'), (' ', ' ')],
        "lower" => &[('a', 'z')],
        "upper" => &[('A', 'Z')],
        "cntrl" => &[('\0', '\x1f'), ('\x7f', '\x7f')],
        "print" => &[(' ', '~')],
        "xdigit" => &[('0', '9'), ('A', 'F'), ('a', 'f')],
        "word" => &[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')],
        _ => &[],
    }
}
