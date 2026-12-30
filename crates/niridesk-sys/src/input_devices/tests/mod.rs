//! Unit tests for `niridesk_sys::input_devices` (procfs parser, Fcitx5 diagnostics, MIME roles).
//!
//! - **What this file owns**: Submodule declarations for
//!   [`proc_parse`] and [`classify_and_edges`].
//! - **Safety boundaries**: Strictly read-only / temporary fixture directories; zero live daemon
//!   restarts or system mutations.

mod classify_and_edges;
mod proc_parse;
