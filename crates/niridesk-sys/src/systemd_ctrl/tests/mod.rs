//! Unit tests for systemd unit validation, enablement parsing, boot profiler, and Snapper JSON:
//!
//! - **What this module owns**: Submodule wiring splitting parsing tests from action/guard tests.
//! - **Explicitly does NOT touch**: Never mutates system units or requires privileges.

mod actions_and_guards;
pub(super) mod transactions;
mod unit_parse;
