//! Isolated nested-compositor smoke test harness (`--smoke-nested`) and `/proc/self` telemetry.
//!
//! Decomposed into cohesive submodules:
//! - `report`: [`StageSmokeReport`] schema, report assembly, `STAGE_READY` JSON, and atomic writes.
//! - `proc_metrics`: `CLOCK_PROCESS_CPUTIME_ID` and `/proc/self/{smaps_rollup,status,fdinfo}` readers.
//! - `runner`: [`run_smoke_nested`] EGL/GLES 3.2 session setup, frame loop, drain, idle window, teardown.
//! - `tests`: Deterministic unit tests for `/proc` parsers, atomic report writes, and JSON schemas.
//!
//! - **Explicitly does NOT touch**: Live desktop daemon IPC loop (`wayland_host/mod.rs`).
//! - **Isolation**: Zero-GTK / Zero-`tokio`.

mod proc_metrics;
mod report;
mod runner;

#[cfg(test)]
mod tests;

pub use report::StageSmokeReport;
pub use runner::run_smoke_nested;
