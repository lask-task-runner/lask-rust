//! A pattern as instructions, which all the ways to match run through at
//! the same time.

use super::parse::{Assertion, Set, Tree};

#[derive(Debug)]
enum Step {
    /// Take a character of the set, and go on.
    Take(usize),
    Assert(Assertion),
    Split(usize, usize),
    Jump(usize),
}

/// The direction the text is read in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Forward,
    Backward,
}

/// The instructions of a part of the pattern: from the first to the one
/// after the last, which is reached when the part has matched.
#[derive(Clone, Copy, Debug)]
pub(super) struct Code {
    start: usize,
    end: usize,
}

/// A part of the pattern with its instructions in both directions.
#[derive(Debug)]
pub(super) struct Node {
    pub kind: Kind,
    /// Whether a group is in it.
    pub has_groups: bool,
    forward: Code,
    backward: Code,
}

#[derive(Debug)]
pub(super) enum Kind {
    Leaf,
    Group(usize, Box<Node>),
    Concat(Vec<Node>),
    Either(Vec<Node>),
    Repeat {
        item: Box<Node>,
        min: usize,
        max: Option<usize>,
        /// The repetition matches only the empty text, and so does its
        /// item once.
        only_empty: bool,
    },
}

pub(super) struct Program {
    pub root: Node,
    pub groups: usize,
    sets: Vec<Set>,
    forward: Vec<Step>,
    backward: Vec<Step>,
}

/// The ways to match that are followed, each at an instruction.
struct Threads {
    /// The instructions, with where each way started.
    at: Vec<(usize, usize)>,
    seen: Vec<usize>,
    round: usize,
}

impl Threads {
    fn new(steps: usize) -> Threads {
        Threads {
            at: vec![],
            seen: vec![0; steps + 1],
            round: 1,
        }
    }

    fn clear(&mut self) {
        self.at.clear();
        self.round += 1;
    }
}

impl Program {
    pub fn new(tree: &Tree, groups: usize) -> Program {
        let mut program = Program {
            root: Node {
                kind: Kind::Leaf,
                has_groups: false,
                forward: Code { start: 0, end: 0 },
                backward: Code { start: 0, end: 0 },
            },
            groups,
            sets: vec![],
            forward: vec![],
            backward: vec![],
        };
        program.root = program.node(tree);
        program
    }

    fn steps(&mut self, d: Direction) -> &mut Vec<Step> {
        match d {
            Direction::Forward => &mut self.forward,
            Direction::Backward => &mut self.backward,
        }
    }

    fn node(&mut self, tree: &Tree) -> Node {
        // The instructions of the parts of a part lie inside its own, so
        // the node of each is found again by walking both directions in
        // step; they are emitted once per direction.
        let forward = self.emit(tree, Direction::Forward);
        let backward = self.emit(tree, Direction::Backward);
        self.pair(tree, &forward, &backward)
    }

    fn pair(&mut self, tree: &Tree, f: &Emitted, b: &Emitted) -> Node {
        let mut parts = |trees: &[Tree]| -> Vec<Node> {
            let codes = f.parts.iter().zip(&b.parts);
            trees
                .iter()
                .zip(codes)
                .map(|(t, (f, b))| self.pair(t, f, b))
                .collect()
        };
        let kind = match tree {
            Tree::Empty | Tree::Assert(_) | Tree::Set(_) => Kind::Leaf,
            Tree::Group(n, t) => {
                let inner = parts(std::slice::from_ref(t)).remove(0);
                Kind::Group(*n, Box::new(inner))
            }
            Tree::Concat(ts) => Kind::Concat(parts(ts)),
            Tree::Either(ts) => Kind::Either(parts(ts)),
            Tree::Repeat { max: Some(0), .. } => Kind::Leaf,
            Tree::Repeat { item, min, max } => Kind::Repeat {
                item: Box::new(parts(std::slice::from_ref(item)).remove(0)),
                min: *min,
                max: *max,
                only_empty: item.is_only_empty(),
            },
        };
        let has_groups = match &kind {
            Kind::Leaf => false,
            Kind::Group(..) => true,
            Kind::Concat(ns) | Kind::Either(ns) => ns.iter().any(|n| n.has_groups),
            Kind::Repeat { item, .. } => item.has_groups,
        };
        Node {
            kind,
            has_groups,
            forward: f.code,
            backward: b.code,
        }
    }

    fn emit(&mut self, tree: &Tree, d: Direction) -> Emitted {
        let start = self.steps(d).len();
        let mut parts = Vec::new();
        match tree {
            Tree::Empty => {}
            Tree::Assert(a) => self.steps(d).push(Step::Assert(*a)),
            Tree::Set(set) => {
                let known = self.sets.iter().position(|s| s == set);
                let set = known.unwrap_or_else(|| {
                    self.sets.push(set.clone());
                    self.sets.len() - 1
                });
                self.steps(d).push(Step::Take(set));
            }
            Tree::Group(_, t) => parts.push(self.emit(t, d)),
            Tree::Concat(ts) if d == Direction::Backward => {
                parts = ts.iter().rev().map(|t| self.emit(t, d)).collect();
                parts.reverse();
            }
            Tree::Concat(ts) => parts = ts.iter().map(|t| self.emit(t, d)).collect(),
            Tree::Either(ts) => {
                let mut jumps = Vec::new();
                for (i, t) in ts.iter().enumerate() {
                    let split = self.steps(d).len();
                    let last = i + 1 == ts.len();
                    if !last {
                        self.steps(d).push(Step::Split(split + 1, 0));
                    }
                    parts.push(self.emit(t, d));
                    if !last {
                        jumps.push(self.steps(d).len());
                        self.steps(d).push(Step::Jump(0));
                        let next = self.steps(d).len();
                        self.steps(d)[split] = Step::Split(split + 1, next);
                    }
                }
                let end = self.steps(d).len();
                for jump in jumps {
                    self.steps(d)[jump] = Step::Jump(end);
                }
            }
            Tree::Repeat { max: Some(0), .. } => {}
            Tree::Repeat { item, min, max } => {
                // More of what matches only the empty text is no more.
                let (min, max) = if item.is_only_empty() {
                    (*min.min(&1), Some(1))
                } else {
                    (*min, *max)
                };
                for _ in 0..min {
                    parts.push(self.emit(item, d));
                }
                match max {
                    None => {
                        let split = self.steps(d).len();
                        self.steps(d).push(Step::Split(split + 1, 0));
                        parts.push(self.emit(item, d));
                        self.steps(d).push(Step::Jump(split));
                        let end = self.steps(d).len();
                        self.steps(d)[split] = Step::Split(split + 1, end);
                    }
                    Some(max) => {
                        let mut splits = Vec::new();
                        for _ in min..max {
                            splits.push(self.steps(d).len());
                            self.steps(d).push(Step::Jump(0));
                            parts.push(self.emit(item, d));
                        }
                        let end = self.steps(d).len();
                        for split in splits {
                            self.steps(d)[split] = Step::Split(split + 1, end);
                        }
                    }
                }
                // The copies are alike.
                parts.truncate(1);
            }
        }
        let end = self.steps(d).len();
        Emitted {
            code: Code { start, end },
            parts,
        }
    }

    /// The leftmost match at or after a place, the longest there.
    pub fn find(&self, chars: &[char], from: usize) -> Option<(usize, usize)> {
        let code = self.root.forward;
        let steps = &self.forward;
        let mut now = Threads::new(steps.len());
        let mut next = Threads::new(steps.len());
        let mut best: Option<(usize, usize)> = None;
        for at in from..=chars.len() {
            if best.is_none() {
                self.follow(steps, chars, at, (code.start, at), code.end, &mut now);
            }
            next.clear();
            for &(pc, start) in &now.at {
                // The ways are in the order of their starts.
                if best.is_some_and(|(s, _)| s < start) {
                    break;
                }
                if pc == code.end {
                    best = Some((start, at));
                } else if let Step::Take(set) = steps[pc]
                    && let Some(c) = chars.get(at)
                    && self.sets[set].contains(*c)
                {
                    self.follow(steps, chars, at + 1, (pc + 1, start), code.end, &mut next);
                }
            }
            std::mem::swap(&mut now, &mut next);
            if best.is_some() && now.at.is_empty() {
                break;
            }
        }
        best
    }

    /// Add an instruction and those reached from it without a character.
    fn follow(
        &self,
        steps: &[Step],
        chars: &[char],
        at: usize,
        (pc, start): (usize, usize),
        end: usize,
        threads: &mut Threads,
    ) {
        let mut left = vec![pc];
        while let Some(pc) = left.pop() {
            if threads.seen[pc] == threads.round {
                continue;
            }
            threads.seen[pc] = threads.round;
            if pc == end {
                threads.at.push((pc, start));
                continue;
            }
            match &steps[pc] {
                Step::Take(_) => threads.at.push((pc, start)),
                Step::Assert(a) if !holds(*a, chars, at) => {}
                Step::Assert(_) => left.push(pc + 1),
                Step::Split(a, b) => left.extend([*b, *a]),
                Step::Jump(a) => left.push(*a),
            }
        }
    }

    /// The places that a part of the pattern reaches from any of the
    /// given ones, inside a range: where it ends, reading forward, or
    /// where it starts, reading backward. Places are relative to the
    /// start of the range.
    pub fn reach(
        &self,
        node: &Node,
        d: Direction,
        chars: &[char],
        (lo, hi): (usize, usize),
        from: &[bool],
    ) -> Vec<bool> {
        let (steps, code) = match d {
            Direction::Forward => (&self.forward, node.forward),
            Direction::Backward => (&self.backward, node.backward),
        };
        let mut reached = vec![false; hi - lo + 1];
        let mut left = from.iter().filter(|b| **b).count();
        let mut now = Threads::new(steps.len());
        let mut next = Threads::new(steps.len());
        for i in 0..=hi - lo {
            let at = match d {
                Direction::Forward => lo + i,
                Direction::Backward => hi - i,
            };
            if from[at - lo] {
                left -= 1;
                self.follow(steps, chars, at, (code.start, 0), code.end, &mut now);
            }
            let taken = match d {
                Direction::Forward if at < hi => Some((chars[at], at + 1)),
                Direction::Backward if at > lo => Some((chars[at - 1], at - 1)),
                _ => None,
            };
            next.clear();
            for &(pc, _) in &now.at {
                if pc == code.end {
                    reached[at - lo] = true;
                } else if let Step::Take(set) = steps[pc]
                    && let Some((c, to)) = taken
                    && self.sets[set].contains(c)
                {
                    self.follow(steps, chars, to, (pc + 1, 0), code.end, &mut next);
                }
            }
            std::mem::swap(&mut now, &mut next);
            if left == 0 && now.at.is_empty() {
                break;
            }
        }
        reached
    }
}

/// The instructions of a part, and of its parts.
struct Emitted {
    code: Code,
    parts: Vec<Emitted>,
}

fn holds(a: Assertion, chars: &[char], at: usize) -> bool {
    let is_word = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
    let before = at.checked_sub(1).and_then(|i| chars.get(i));
    let after = chars.get(at);
    match a {
        Assertion::LineStart => before.is_none_or(|c| *c == '\n'),
        Assertion::LineEnd => after.is_none_or(|c| *c == '\n'),
        Assertion::TextStart => before.is_none(),
        Assertion::TextEnd => after.is_none(),
        Assertion::WordStart => !is_word(before) && is_word(after),
        Assertion::WordEnd => is_word(before) && !is_word(after),
        Assertion::WordEdge => is_word(before) != is_word(after),
        Assertion::NotWordEdge => is_word(before) == is_word(after),
    }
}
