//! Values computed when they are first looked at.

use std::cell::LazyCell;
use std::rc::Rc;

type Thunk<'a, T> = Box<dyn FnOnce() -> T + 'a>;

/// A value shared by what needs it, computed at most once.
pub(crate) struct Lazy<'a, T>(Rc<LazyCell<T, Thunk<'a, T>>>);

impl<'a, T: 'a> Lazy<'a, T> {
    pub fn new(compute: impl FnOnce() -> T + 'a) -> Lazy<'a, T> {
        Lazy(Rc::new(LazyCell::new(Box::new(compute))))
    }

    pub fn of(value: T) -> Lazy<'a, T> {
        Lazy::new(move || value)
    }

    /// Computing one may compute others, as deep as a program nests.
    pub fn get(&self) -> &T {
        lask_eval::deep(|| &**self.0)
    }

    pub fn is(&self, other: &Lazy<'a, T>) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Clone for Lazy<'_, T> {
    fn clone(&self) -> Self {
        Lazy(self.0.clone())
    }
}
