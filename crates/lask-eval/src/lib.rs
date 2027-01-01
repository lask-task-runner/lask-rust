//! The evaluator of Lask (spec chapter 8): values, the built-in library
//! (15), and the cancellation of what a program started.

pub mod builtins;
pub mod cast;
pub mod eval;
pub mod events;
pub mod format;
pub mod guard;
pub mod host;
pub mod json;
pub mod path;
pub mod secrets;
pub mod started;
pub mod task;
pub mod text;
pub mod value;

/// Call a function that may recurse as deep as a program's data or calls
/// do, with more stack when little is left.
pub fn deep<T>(body: impl FnOnce() -> T) -> T {
    const LEFT: usize = 128 * 1024;
    const MORE: usize = 2 * 1024 * 1024;
    stacker::maybe_grow(LEFT, MORE, body)
}
