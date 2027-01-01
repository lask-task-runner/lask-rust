//! What a run reaches outside itself (spec chapters 10 to 12): the
//! processes of its commands, the containers and images they run in, the
//! stores its secrets are in, and the telemetry that reports it all.

pub mod container;
pub mod declared;
pub mod environment;
mod files;
pub mod glob;
pub mod http;
pub mod process;
pub mod reaper;
pub mod secret;
pub mod shutdown;
pub mod telemetry;
