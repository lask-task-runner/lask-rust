//! What a run reaches outside itself: processes, containers, images and
//! telemetry, without an engine.

mod container;
mod container_run;
mod egress;
mod environment;
mod fake;
mod files;
mod glob;
mod placement;
mod process_stop;
mod recipe;
mod secret_aws;
mod secret_resolver;
mod secret_tools;
mod secret_vault;
mod telemetry;
mod volumes;
