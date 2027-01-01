//! The computations a run starts (spec 6.3): those that no `await`, `all`
//! or `race` consumed by its end are waited for rather than cut short,
//! and reported as `W-ASYNC-UNAWAITED`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use lask_syntax::token::Name;

use crate::task::{Evaluated, Handle, Task};
use crate::value::Value;

/// Where a computation was started.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub module: Name,
    /// The line and column of the `async`. A named function given to
    /// `spawn` has none.
    pub position: Option<(u32, u32)>,
    pub name: Name,
}

impl Site {
    /// The site of the function given to `spawn`. What `async e` makes is
    /// named after the position of the `async` (13.2).
    pub fn of(function: &Value) -> Site {
        match function {
            Value::Closure(closure) => Site {
                module: closure.lambda.module.clone(),
                position: position_in(&closure.lambda.name),
                name: closure.lambda.name.clone(),
            },
            Value::Builtin(name) => Site {
                module: "".into(),
                position: None,
                name: name.clone(),
            },
            _ => Site {
                module: "".into(),
                position: None,
                name: "<async>".into(),
            },
        }
    }
}

fn position_in(name: &str) -> Option<(u32, u32)> {
    let at = name
        .strip_prefix("<async@")
        .or_else(|| name.strip_prefix("<lambda@"))?;
    let (line, column) = at.strip_suffix('>')?.split_once(':')?;
    Some((line.parse().ok()?, column.parse().ok()?))
}

/// `main.lask:2:7` for an `async`, and `deploy (main.lask)` for a named
/// function.
impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.position {
            Some((line, column)) => write!(f, "{}:{line}:{column}", self.module),
            None if self.module.is_empty() => f.write_str(&self.name),
            None => write!(f, "{} ({})", self.name, self.module),
        }
    }
}

/// Those not consumed yet.
#[derive(Default)]
pub struct Started(Mutex<Pending>);

#[derive(Default)]
struct Pending {
    count: u64,
    /// By the address of each, with its place in the order they started.
    handles: BTreeMap<usize, (u64, Site, Handle)>,
}

impl Started {
    fn pending(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add(&self, site: Site, handle: &Handle) {
        let mut pending = self.pending();
        pending.count += 1;
        let entry = (pending.count, site, handle.clone());
        pending.handles.insert(handle.address(), entry);
    }

    pub fn consumed(&self, handle: &Handle) {
        self.pending().handles.remove(&handle.address());
    }

    /// Wait for every computation not consumed, and for any that those
    /// start in turn, and give them in the order they were started.
    pub fn drain(&self, task: &Task) -> Evaluated<Vec<(Site, Evaluated)>> {
        let mut ended = Vec::new();
        loop {
            let handles = std::mem::take(&mut self.pending().handles);
            if handles.is_empty() {
                return Ok(ended);
            }
            let mut handles: Vec<_> = handles.into_values().collect();
            handles.sort_by_key(|(place, ..)| *place);
            for (_, site, handle) in handles {
                let (_, result) = task.first_of(std::slice::from_ref(&handle))?;
                ended.push((site, result));
            }
        }
    }
}
