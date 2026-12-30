//! Unit tests for `niridesk_sys::arch_maintenance`.
//!
//! - **What this file owns**: Submodule declarations for
//!   [`pacnew_and_cache`] and [`aur_and_migrations`].
//! - **Safety boundaries**: Strictly temp-dir fixture tests; zero privileged system mutations.

mod aur_and_migrations;
mod pacnew_and_cache;
