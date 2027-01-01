//! The front end of Lask as a whole: from the path of a module to a
//! checked program, with what it takes a whole program to check: what the
//! uses of environments reach (spec 10.11), the refinements of its
//! constants (4.7) and the project file (5).

pub mod check;
pub mod confirm;
pub mod editor;
pub mod facts;
pub mod image;
mod lazy;
pub mod program;
pub mod reach;
pub mod refine;
pub mod uses;
pub mod within;

pub use program::{Checked, Compiled, Partial, compile, compile_partial, compile_unconstrained};
