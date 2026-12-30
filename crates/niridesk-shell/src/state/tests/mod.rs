//! Unit tests for `crate::state` calendar math, theme resolution, `ShellModel`, and `events`:
//!
//! - **What this module owns**: Submodule wiring for display-free
//!   verification of `time_calendar`, `theme_catalog`, `model`, and `events`.
//! - **Explicitly does NOT touch**: Pure logic only; never initializes GTK or touches host files.

mod snapshot_and_model;
mod surfaces_and_sync;
