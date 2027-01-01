//! What the proofs of refinements (spec 4.7) say to Z3 and read from it.
//! The proofs themselves are in `prove`.

pub mod affix;
pub mod integral;
pub mod pattern;
pub mod smt;
mod solve;

pub use solve::{Answer, RESOURCE_LIMIT, solve, solve_within};
