//! The static analysis of Lask (spec chapters 4, 5, 7 and 8): from the
//! files of a program to its core form.

pub mod access;
pub mod builtins;
pub mod command_schema;
pub mod core;
pub mod deps;
pub mod elaborate;
pub mod lint;
pub mod loader;
pub mod paths;
pub mod prove;
pub mod prover;
pub mod regex;
pub mod resolve;
pub mod shell;
