//! Shared report models, kernel THP parser, KDL structural/window-rule validators, isolated
//! Niri guard inspector, session `environment.d` checker, and Intel Xe PSR probe.
//!
//! Submodules:
//! - [`models`]: `AuditSeverity`, `HealthAuditItem`, and `SystemHealthAuditReport`.
//! - [`kdl_syntax`]: pure-Rust KDL brace/comment/string validator and custom-window-rule checker.
//! - [`niri_guards`]: isolated Niri guard KDL inspector with concurrent timeout-bounded checks.
//! - [`env_and_kernel`]: THP sysfs parser, session `environment.d` validator, and Intel Xe PSR probe.
//!
//! - **Explicitly does NOT touch**: Never writes to disk, mutates configs, or invokes `pkexec`.

mod env_and_kernel;
mod kdl_syntax;
mod models;
mod niri_guards;

#[cfg(test)]
mod tests;

/// Upper bound on any single config/drop-in/modprobe file read during health auditing.
pub(super) const MAX_AUDIT_CONFIG_BYTES: u64 = 512 * 1024;

pub use models::{AuditSeverity, HealthAuditItem, SystemHealthAuditReport};

pub(super) use env_and_kernel::{
    SessionEnvAudit, has_active_xe_psr_guard, inspect_session_env_dropins,
    read_transparent_hugepage_mode,
};
pub(super) use niri_guards::{NiriGuardsAudit, inspect_niri_guard_kdls};

#[cfg(test)]
pub(super) use env_and_kernel::parse_transparent_hugepage_mode;
#[cfg(test)]
pub(super) use kdl_syntax::validate_kdl_structural_syntax;
#[cfg(test)]
pub(super) use niri_guards::join_niri_guard_validations;
