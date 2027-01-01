//! The scopes of cancellation (spec 15.7): what a body starts with
//! `async`, however deeply, is cancelled with it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lask_eval::task::{Evaluated, Task};
use lask_eval::value::Value;

/// What the computations of a test recorded.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<String>>>);

impl Seen {
    /// A computation that waits a second, and records whether it was
    /// stopped before then.
    fn sleeper(&self, tag: &str) -> impl FnOnce(&Task) -> Evaluated + Send + 'static {
        let (seen, tag) = (self.clone(), tag.to_string());
        move |task| {
            let slept = task.sleep(Duration::from_secs(1));
            let how = if slept.is_ok() { "end" } else { "stop" };
            seen.0.lock().unwrap().push(format!("{how} {tag}"));
            slept.map(|()| Value::Void)
        }
    }

    #[track_caller]
    fn are(&self, expected: &[&str]) {
        assert_eq!(*self.0.lock().unwrap(), expected);
    }
}

/// Time for what was started to be under way.
fn settle(task: &Task) {
    task.sleep(Duration::from_millis(20)).unwrap();
}

#[test]
fn cancels_what_was_started_inside_it() {
    let (task, seen) = (Task::new(), Seen::default());
    task.in_scope(|scope| {
        task.spawn(seen.sleeper("a"));
        settle(&task);
        assert_eq!(task.cancel_scope(scope).unwrap().len(), 1);
    });
    seen.are(&["stop a"]);
}

#[test]
fn cancels_what_a_computation_started_inside_it_started_in_turn() {
    let (task, seen) = (Task::new(), Seen::default());
    task.in_scope(|scope| {
        let inner = seen.sleeper("inner");
        task.spawn(|task| {
            let inner = task.spawn(inner);
            task.result(&inner)
        });
        settle(&task);
        task.cancel_scope(scope).unwrap();
    });
    seen.are(&["stop inner"]);
}

#[test]
fn leaves_alone_what_was_started_outside_it() {
    let (task, seen) = (Task::new(), Seen::default());
    let outside = task.spawn(seen.sleeper("outside"));
    task.in_scope(|scope| {
        task.spawn(seen.sleeper("inside"));
        settle(&task);
        task.cancel_scope(scope).unwrap();
    });
    task.result(&outside).unwrap();
    seen.are(&["stop inside", "end outside"]);
}

#[test]
fn cancels_an_inner_scopes_members_with_the_outer_one_and_not_the_reverse() {
    let (task, seen) = (Task::new(), Seen::default());
    task.in_scope(|outer| {
        task.spawn(seen.sleeper("outer"));
        task.in_scope(|inner| {
            task.spawn(seen.sleeper("inner"));
            settle(&task);
            task.cancel_scope(inner).unwrap();
            settle(&task);
            seen.are(&["stop inner"]);
        });
        task.cancel_scope(outer).unwrap();
    });
    seen.are(&["stop inner", "stop outer"]);
}

#[test]
fn has_no_members_once_it_is_closed() {
    let task = Task::new();
    let closed = task.in_scope(|scope| {
        let a = task.spawn(|_| Ok(Value::Void));
        task.result(&a).unwrap();
        scope.clone()
    });
    assert!(task.cancel_scope(&closed).unwrap().is_empty());
}

#[test]
fn lets_a_member_that_has_finished_be_cancelled_without_effect() {
    let task = Task::new();
    task.in_scope(|scope| {
        let a = task.spawn(|_| Ok(Value::Bool(true)));
        task.result(&a).unwrap();
        task.cancel_scope(scope).unwrap();
        assert!(matches!(task.result(&a), Ok(Value::Bool(true))));
    });
}

#[test]
fn does_not_take_in_what_another_run_starts() {
    let (task, other, seen) = (Task::new(), Task::new(), Seen::default());
    task.in_scope(|scope| {
        let a = other.spawn(seen.sleeper("other"));
        assert!(task.cancel_scope(scope).unwrap().is_empty());
        other.result(&a).unwrap();
    });
    seen.are(&["end other"]);
}
