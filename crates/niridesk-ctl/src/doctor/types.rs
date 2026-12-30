//! Serializable diagnostic report data types shared across `niridesk-ctl doctor` submodules.
//!
//! - **Owns**: [`CheckSeverity`], [`DoctorCheck`], [`DoctorGpuEntry`], [`DoctorTopology`],
//!   [`NiriValidateResult`], [`DoctorUnitStatus`], [`DoctorShellProbe`], [`DoctorEnvAudit`],
//!   and [`DoctorReport`].
//! - **Does NOT own**: Live probing (`collect.rs`, `topology.rs`), check synthesis (`checks.rs`),
//!   redaction (`redact/`), or archive serialization (`archive.rs`).
//! - **Safety boundaries**: Pure data structures; zero GTK, zero `niridesk-sys`, zero I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::stage_probe::DoctorStageProbe;

/// Severity level for synthesized doctor health checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckSeverity {
    Ok,
    Warn,
    Fail,
}

/// One synthesized health check entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub severity: CheckSeverity,
    pub detail: String,
}

/// Safe DRM GPU summary (strictly avoids waking D3cold-suspended devices).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorGpuEntry {
    pub card: String,
    pub vendor_id: String,
    pub device_id: String,
    pub driver: String,
    pub runtime_status: String,
    pub connected_connectors: Option<usize>,
}

/// Dynamic hardware & kernel topology snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorTopology {
    pub os_pretty_name: String,
    pub kernel_release: String,
    pub arch: String,
    pub mem_total_mib: u64,
    pub mem_available_mib: u64,
    pub zram_active: bool,
    pub cpu_model: String,
    pub cpu_online: String,
    pub cpu_core_list: Option<String>,
    pub cpu_atom_list: Option<String>,
    pub cpu_lowpower_list: Option<String>,
    pub scaling_governor: Option<String>,
    pub sched_ext_state: String,
    pub sched_ext_ops: Option<String>,
    pub gpus: Vec<DoctorGpuEntry>,
}

/// Result of `niri validate -c <config.kdl>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NiriValidateResult {
    pub status: String,
    pub config_path: String,
    pub ok: bool,
    pub output: String,
}

/// Status of one systemd `--user` unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorUnitStatus {
    pub id: String,
    pub load_state: String,
    pub active_state: String,
    pub sub_state: String,
    pub result: String,
    pub n_restarts: u32,
    pub memory_current_bytes: Option<u64>,
}

/// Strictly non-PII subset of `niridesk-shell` live state snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DoctorShellProbe {
    pub reachable: bool,
    pub error: Option<String>,
    pub ipc_rtt_us: Option<u64>,
    pub uptime_ms: Option<u64>,
    pub rail_visible: Option<bool>,
    pub rail_edge: Option<String>,
    pub rail_style: Option<String>,
    pub rail_show_telemetry: Option<bool>,
    pub open_surfaces: Vec<String>,
    pub perf_mode: Option<String>,
    pub perf_auto: Option<bool>,
    pub idle_inhibited: Option<bool>,
    pub dnd_enabled: Option<bool>,
    pub unread_notifications: Option<u32>,
    pub active_theme_preset: Option<String>,
    pub dark_mode: Option<bool>,
    pub locale: Option<String>,
    pub recording_active: Option<bool>,
    pub tray_item_count: Option<u32>,
    pub running_window_count: Option<u32>,
    pub active_cast_count: Option<u32>,
    pub active_cast_dynamic: Option<bool>,
    pub overview_open: Option<bool>,
}

/// Allowlisted environment variables and key binary availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorEnvAudit {
    pub vars: BTreeMap<String, String>,
    pub niri_socket_set: bool,
    pub dbus_session_set: bool,
    pub binaries: BTreeMap<String, bool>,
}

/// Complete sanitized diagnostic report produced by `niridesk-ctl doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub version: String,
    pub redactions_applied: usize,
    pub topology: DoctorTopology,
    pub niri_validate: NiriValidateResult,
    pub units: Vec<DoctorUnitStatus>,
    pub shell: DoctorShellProbe,
    #[serde(default)]
    pub stage: DoctorStageProbe,
    pub env_audit: DoctorEnvAudit,
    pub journal_included: bool,
    pub journal_warning_lines: usize,
    pub journal_digest: String,
    pub checks: Vec<DoctorCheck>,
}
