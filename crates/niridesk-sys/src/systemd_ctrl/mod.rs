//! Bounded user and system service management for Studio. Discovery merges loaded
//! states with installed files. Every change uses a reviewed transaction with identity,
//! owner, install links and readback checks. No commands run on the GTK main thread.
//! Boot performance stays independent of service control.

mod boot_profile;
mod catalog;
mod journal;
mod oneshot;
mod snapshot;
#[cfg(test)]
mod tests;
mod transaction;
mod transport;
mod units;

pub use crate::timers_smart::list_timer_schedules;
pub use boot_profile::{
    BootBlameEntry, BootPerformanceReport, BootTimeSummary, parse_systemd_analyze_blame,
    parse_systemd_analyze_time, parse_systemd_duration_ms, probe_boot_performance,
};
pub(crate) use catalog::inventory_name;
pub use catalog::{
    ServiceCatalog, ServiceEntry, list_service_catalog, list_systemd_unit_enablement,
    lookup_unit_enablement, parse_unit_files_json,
};
pub use snapshot::ServiceStatus;
pub(crate) use snapshot::{ServiceRelations, observe_package_service};
pub use transaction::{
    DesktopServiceScope, ServiceOutcome, ServicePlan, apply_service_action,
    prepare_package_service_action, prepare_service_action, prepare_service_enablement,
    prepare_service_undo, prepare_timer_run,
};
pub(crate) use transaction::{
    apply_container_service, apply_firewall_service, apply_remote_action,
    apply_service_action_guarded, container_receipt, review_container_action,
    review_container_undo, review_firewall_action, review_firewall_undo, review_remote_action,
    review_remote_undo,
};
pub use transport::ServiceError;
pub(crate) use transport::read as read_systemctl;
#[cfg(test)]
pub(crate) use units::build_systemd_control_invocation;
pub use units::{
    MAX_UNIT_DEFINITION_BYTES, check_service_action, control_systemd_unit,
    inspect_systemd_unit_definition, is_protected_critical_system_unit,
    is_restart_fatal_system_unit, is_valid_systemd_unit_name,
};
