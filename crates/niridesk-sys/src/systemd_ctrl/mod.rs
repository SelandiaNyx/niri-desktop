//! Bounded user and system service management for Studio. Discovery merges loaded
//! states with installed files. Every change uses a reviewed transaction with identity,
//! owner, install links and readback checks. No commands run on the GTK main thread.
//! Boot performance and read-only Snapper reports stay independent of service control.

mod boot_and_snapper;
mod catalog;
mod drop_ins;
mod install;
mod journal;
mod snapshot;
#[cfg(test)]
mod tests;
mod transaction;
mod transport;
mod units;

pub use crate::timers_smart::list_timer_schedules;
pub(crate) use boot_and_snapper::is_safe_snapper_config_name;
pub use boot_and_snapper::{
    BootBlameEntry, BootPerformanceReport, BootTimeSummary, SnapperSnapshotEntry,
    parse_snapper_configs_json, parse_snapper_json, parse_systemd_analyze_blame,
    parse_systemd_analyze_time, parse_systemd_duration_ms, probe_boot_performance,
    probe_snapper_snapshots,
};
pub(crate) use catalog::inventory_name;
pub use catalog::{
    ServiceCatalog, ServiceEntry, list_service_catalog, list_systemd_unit_enablement,
    lookup_unit_enablement, parse_unit_files_json,
};
pub use snapshot::ServiceStatus;
pub use transaction::{
    ServiceOutcome, ServicePlan, apply_service_action, prepare_package_service_action,
    prepare_service_action, prepare_service_enablement, prepare_service_undo, prepare_timer_run,
};
pub use transport::ServiceError;
pub(crate) use transport::read as read_systemctl;
pub use units::{
    MAX_UNIT_DEFINITION_BYTES, build_systemd_control_invocation, check_service_action,
    control_systemd_unit, inspect_systemd_unit_definition, is_protected_critical_system_unit,
    is_restart_fatal_system_unit, is_valid_systemd_unit_name,
};
