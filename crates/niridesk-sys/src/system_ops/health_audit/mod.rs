//! 7-Layer read-only OS Health Audit (`run_seven_layer_health_audit`) and transactional
//! Factory Defaults restorer (`restore_factory_defaults_transactional`).
//!
//! Submodules:
//! - [`types_and_guards`]: report types, THP parser, KDL structural/marker validators,
//!   isolated Niri guard inspector, session `environment.d` inspector, and Intel Xe PSR probe.
//! - [`gpu_vaapi`]: vendor-agnostic Layer 2 GPU & VA-API/NVDEC evaluator (multi-GPU safe).
//! - [`runner`]: concurrent 7-layer read-only health audit orchestrator.
//! - [`factory_reset`]: snapshot-first transactional factory defaults restorer with rollback.
//!
//! - **Explicitly does NOT touch**: Never overwrites user hardware/monitor/custom-bind/window-rule
//!   guards (`conf/display-settings.kdl`, `monitor.kdl`, `conf/00-environment.kdl`,
//!   `conf/render-guard.kdl`, `conf/custom-binds.kdl`, `conf/custom-window-rules.kdl`,
//!   `conf/local.kdl`) and never writes to `/etc`.

mod factory_reset;
mod gpu_vaapi;
mod runner;
mod types_and_guards;

#[cfg(test)]
mod tests;

pub use factory_reset::{FactoryResetOutcome, restore_factory_defaults_transactional};
#[cfg(test)]
pub(crate) use runner::run_seven_layer_health_audit_with_roots;
pub use runner::run_seven_layer_health_audit;
pub use types_and_guards::{AuditSeverity, HealthAuditItem, SystemHealthAuditReport};
