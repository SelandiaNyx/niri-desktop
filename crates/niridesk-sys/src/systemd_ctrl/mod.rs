//! Full User + System systemd unit governance, enablement discovery, unit definition
//! inspection, `systemd-analyze` boot profiler, and read-only Snapper snapshot overview.
//!
//! Designed for universal `x86_64` Arch Linux derivatives: dynamically probes host capabilities,
//! enforces strict unit identifier validation and critical-unit safety guards before Polkit
//! elevation, and degrades gracefully on containers, VMs, or non-Btrfs installations.
//!
//! Submodules:
//! - [`units`]: Unit name validation, critical/fatal unit guards, `control_systemd_unit`,
//!   enablement discovery, and bounded `systemctl cat` inspection.
//! - [`boot_and_snapper`]: `systemd-analyze time/blame` profiler and read-only Snapper overview.

mod boot_and_snapper;
mod units;
#[cfg(test)]
mod tests;

pub(crate) use boot_and_snapper::is_safe_snapper_config_name;
pub use boot_and_snapper::{
    BootBlameEntry, BootPerformanceReport, BootTimeSummary, SnapperSnapshotEntry,
    parse_snapper_configs_json, parse_snapper_json, parse_systemd_analyze_blame,
    parse_systemd_analyze_time, parse_systemd_duration_ms, probe_boot_performance,
    probe_snapper_snapshots,
};
pub use units::{
    MAX_UNIT_DEFINITION_BYTES, build_systemd_control_invocation, control_systemd_unit,
    inspect_systemd_unit_definition, is_protected_critical_system_unit,
    is_restart_fatal_system_unit, is_valid_systemd_unit_name, list_systemd_unit_enablement,
    lookup_unit_enablement, parse_unit_files_json,
};
