//! The command line as its users see it: the built lask, run on projects
//! that are made for one test each.

mod harness;

mod arguments;
mod check_fmt;
mod cmd;
mod collector;
mod commands;
mod completion;
mod concurrency;
mod confirm;
mod deps;
mod deps_commands;
mod engines;
mod envs;
mod envs_reach;
mod exit;
mod fmt;
mod git_pin;
mod help;
mod images;
mod interrupt;
mod invocation;
mod kit;
mod log_export;
mod logs;
mod lsp_protocol;
mod modules;
mod namespaces;
mod progress;
mod reaper;
mod repl;
mod retry;
mod secret_refs;
mod secrets;
mod servers;
mod signal;
mod trace_export;
