//! The language server (spec 11.13): what an editor shows of a module
//! while it is written. It answers from the same front end as the rest of
//! Lask, and never from a reading of its own.
//!
//! Each feature is a function from a [`Document`](document::Document) to
//! the types of [`protocol`]; [`server`] speaks the protocol around them.

pub mod completion;
mod context;
pub mod diagnostics;
pub mod document;
pub mod hints;
pub mod hover;
mod navigation;
mod outline;
pub mod protocol;
mod server;
mod signature;
pub mod tokens;

pub use navigation::{definitions, prepare_rename, references, rename};
pub use outline::document_symbols;
pub use server::{Config, serve};
pub use signature::signature_help;
