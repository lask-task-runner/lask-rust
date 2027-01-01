//! Property tests: a property is checked on random inputs, and a failure
//! names the seed that gives its input again.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

/// How many inputs a property is checked on.
pub const CASES: u64 = 100;

/// A source of random input. `size` grows over the cases of a property,
/// from 0 to 99.
pub struct Gen {
    rng: fastrand::Rng,
    pub size: usize,
}

/// Checks a property on [`CASES`] inputs, or on that of `LASK_SEED`.
pub fn check(property: impl Fn(&mut Gen)) {
    check_cases(CASES, property);
}

pub fn check_cases(cases: u64, property: impl Fn(&mut Gen)) {
    let given = std::env::var("LASK_SEED").ok().map(|s| {
        let (seed, size) = s.split_once('/').expect("LASK_SEED is SEED/SIZE");
        (seed.parse().unwrap(), size.parse().unwrap())
    });
    let (cases, first) = match given {
        Some(_) => (1, 0),
        None => (cases, fastrand::u64(..)),
    };
    for i in 0..cases {
        let (seed, size) = given.unwrap_or((first.wrapping_add(i), (i * 100 / cases) as usize));
        let mut g = Gen {
            rng: fastrand::Rng::with_seed(seed),
            size,
        };
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| property(&mut g))) {
            eprintln!("case {i} failed: run it again with LASK_SEED={seed}/{size}");
            resume_unwind(e);
        }
    }
}

impl Gen {
    /// A number from `low` to `high`, both included.
    pub fn int(&mut self, low: i64, high: i64) -> i64 {
        self.rng.i64(low..=high)
    }

    pub fn index(&mut self, len: usize) -> usize {
        self.rng.usize(0..len)
    }

    pub fn bool(&mut self) -> bool {
        self.rng.bool()
    }

    /// Whether something that is `n` times in `of` is the case.
    pub fn chance(&mut self, n: usize, of: usize) -> bool {
        self.index(of) < n
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.index(items.len())]
    }

    /// One of several numbers, each as likely as its weight says. What
    /// it is used for is matched on by the caller.
    pub fn weighted(&mut self, weights: &[usize]) -> usize {
        let mut n = self.index(weights.iter().sum());
        for (i, w) in weights.iter().enumerate() {
            if n < *w {
                return i;
            }
            n -= w;
        }
        unreachable!("the weights add up to their sum")
    }

    pub fn maybe<T>(&mut self, f: impl FnOnce(&mut Gen) -> T) -> Option<T> {
        self.bool().then(|| f(self))
    }

    /// From `low` to `high` items.
    pub fn many<T>(&mut self, low: usize, high: usize, mut f: impl FnMut(&mut Gen) -> T) -> Vec<T> {
        let n = self.int(low as i64, high as i64);
        (0..n).map(|_| f(self)).collect()
    }

    /// Any character, mostly those of ASCII.
    pub fn char(&mut self) -> char {
        if self.chance(3, 4) {
            self.rng.u8(..128) as char
        } else {
            self.rng.char(..)
        }
    }

    /// A list as long as the size allows.
    pub fn list<T>(&mut self, f: impl FnMut(&mut Gen) -> T) -> Vec<T> {
        self.many(0, self.size, f)
    }

    /// Any text.
    pub fn text(&mut self) -> String {
        self.list(Gen::char).into_iter().collect()
    }
}
