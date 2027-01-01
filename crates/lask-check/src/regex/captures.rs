//! What the groups of a pattern matched, inside a match that is known.
//!
//! The POSIX rule is that each part, from the left, takes the longest
//! text that lets the rest match still. So the match is divided from the
//! outside in: of a sequence, where the rest can begin is found by
//! reading backward from the end, and each part takes all it can of that.

use super::program::Direction::{Backward, Forward};
use super::program::{Kind, Node, Program};

type Groups = Vec<Option<(usize, usize)>>;

pub(super) fn groups(program: &Program, chars: &[char], start: usize, end: usize) -> Groups {
    let mut found = Divider {
        program,
        chars,
        groups: vec![None; program.groups + 1],
    };
    found.divide(&program.root, start, end);
    found.groups[0] = Some((start, end));
    found.groups
}

struct Divider<'p> {
    program: &'p Program,
    chars: &'p [char],
    groups: Groups,
}

/// One place of a range.
fn only(at: usize, (lo, hi): (usize, usize)) -> Vec<bool> {
    let mut places = vec![false; hi - lo + 1];
    places[at - lo] = true;
    places
}

impl Divider<'_> {
    /// Find the groups of a part that matched from one place to another.
    fn divide(&mut self, node: &Node, start: usize, end: usize) {
        if !node.has_groups {
            return;
        }
        match &node.kind {
            Kind::Leaf => {}
            Kind::Group(n, inner) => {
                // A group matched again forgets what those inside it did.
                self.forget(inner);
                self.groups[*n] = Some((start, end));
                self.divide(inner, start, end);
            }
            Kind::Either(branches) => {
                let matches = |b: &&Node| self.longest(b, start, &only(end, (start, end)), end);
                if let Some(b) = branches.iter().find(|b| matches(b) == Some(end)) {
                    self.divide(b, start, end);
                }
            }
            Kind::Concat(parts) => self.divide_sequence(parts, start, end),
            Kind::Repeat {
                item,
                min,
                max,
                only_empty,
            } => {
                if *only_empty {
                    self.divide(item, start, end);
                } else {
                    self.divide_repeat(item, *min, *max, start, end);
                }
            }
        }
    }

    fn divide_sequence(&mut self, parts: &[Node], start: usize, end: usize) {
        // Where the parts after each can begin.
        let mut rests = vec![only(end, (start, end))];
        for p in parts.iter().skip(1).rev() {
            let rest = &rests[rests.len() - 1];
            let before = self
                .program
                .reach(p, Backward, self.chars, (start, end), rest);
            rests.push(before);
        }
        let mut at = start;
        for (p, rest) in parts.iter().zip(rests.iter().rev()) {
            let Some(to) = self.longest(p, at, &rest[at - start..], end) else {
                return;
            };
            self.divide(p, at, to);
            at = to;
        }
    }

    /// The groups of a repeated item hold what its last repetition
    /// matched. One past the required ones matches some text, except that
    /// an item which may be left out and can match the empty text does so
    /// once.
    fn divide_repeat(
        &mut self,
        item: &Node,
        min: usize,
        max: Option<usize>,
        start: usize,
        end: usize,
    ) {
        let range = (start, end);
        let back = |to: &[bool]| self.program.reach(item, Backward, self.chars, range, to);
        let or = |a: &[bool], b: &[bool]| -> Vec<bool> {
            a.iter().zip(b).map(|(a, b)| *a || *b).collect()
        };
        // Where what is left can begin, by how many repetitions are left.
        // With no limit that grows until it stays the same.
        let last = only(end, range);
        let mut optional = vec![last.clone()];
        loop {
            let most = &optional[optional.len() - 1];
            if max.is_some_and(|max| optional.len() > max - min) {
                break;
            }
            let more = or(&last, &back(most));
            if more == *most {
                break;
            }
            optional.push(more);
        }
        let mut required = vec![optional[optional.len() - 1].clone()];
        for _ in 1..min {
            let rest = back(&required[required.len() - 1]);
            required.push(rest);
        }
        let mut at = start;
        let mut done = 0;
        let mut matched = None;
        while done < min.max(1) || at < end {
            let rest = if done < min {
                &required[min - 1 - done]
            } else {
                let left = match max {
                    Some(max) => max.saturating_sub(done + 1),
                    None => usize::MAX,
                };
                &optional[left.min(optional.len() - 1)]
            };
            let Some(to) = self.longest(item, at, &rest[at - start..], end) else {
                break;
            };
            matched = Some((at, to));
            done += 1;
            if to == at && done >= min {
                break;
            }
            at = to;
        }
        if let Some((from, to)) = matched {
            self.divide(item, from, to);
        }
    }

    /// The farthest place a part matches to from another, of those the
    /// rest can begin at.
    fn longest(&self, node: &Node, at: usize, rest: &[bool], end: usize) -> Option<usize> {
        let range = (at, end);
        let from = only(at, range);
        let reached = self.program.reach(node, Forward, self.chars, range, &from);
        let both = |i: &usize| reached[*i] && rest[*i];
        (0..reached.len()).rev().find(both).map(|i| at + i)
    }

    fn forget(&mut self, node: &Node) {
        if !node.has_groups {
            return;
        }
        match &node.kind {
            Kind::Leaf => {}
            Kind::Group(n, inner) => {
                self.groups[*n] = None;
                self.forget(inner);
            }
            Kind::Concat(parts) | Kind::Either(parts) => {
                for p in parts {
                    self.forget(p);
                }
            }
            Kind::Repeat { item, .. } => self.forget(item),
        }
    }
}
