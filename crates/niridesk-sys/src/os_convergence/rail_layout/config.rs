//! Schema, validators, atomic backup-before-write persistence, and baseline restore for
//! `$XDG_STATE_HOME/niridesk/rail-layout.json`.
//!
//! - **Does NOT own**: Clock formatting (`clock_format.rs`) or live probe execution (`probes.rs`).
//! - **Safety invariants**: Deduplicates `end_controls_order`, clamps poll intervals (`5..=300s`),
//!   bounds custom capsules to `MAX_DECLARATIVE_CAPSULES` (`4`), and backs up before overwriting.

use std::fs;
use std::path::{Path, PathBuf};

use niridesk_ipc::UiLocale;
use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::fs_safe;
use crate::system_ops::{SystemOpsError, default_true_val};

use super::super::{backup_existing_file, backups_root};

/// Maximum number of declarative custom status capsules allowed on Spatial Rail.
pub const MAX_DECLARATIVE_CAPSULES: usize = 4;

/// Minimum allowed poll interval in seconds for declarative capsules.
pub const MIN_CAPSULE_INTERVAL_SECS: u16 = 5;

/// Maximum allowed poll interval in seconds for declarative capsules.
pub const MAX_CAPSULE_INTERVAL_SECS: u16 = 300;

/// Hard stdout/file byte read limit per declarative probe.
pub const MAX_CAPSULE_PROBE_BYTES: usize = 128;

const BACKUP_SPEC_ID: &str = "rail-layout";

fn default_capsule_interval_secs() -> u16 {
    15
}

fn default_thermal_warn_c() -> i16 {
    85
}

fn default_file_max_chars() -> u8 {
    10
}

fn default_control_order() -> Vec<RailControlSlot> {
    RailControlSlot::CANONICAL.to_vec()
}

/// Default distributed state path (`$XDG_STATE_HOME/niridesk/rail-layout.json`).
pub fn default_rail_layout_path() -> PathBuf {
    state_root_dir().join("rail-layout.json")
}

/// Clock display style rendered in the Spatial Rail Center Dynamic Island.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailClockFormat {
    #[default]
    Standard24,
    Clock12h,
    Date24,
    Compact24,
}

impl RailClockFormat {
    pub const ALL: [Self; 4] = [
        Self::Standard24,
        Self::Clock12h,
        Self::Date24,
        Self::Compact24,
    ];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Standard24 => "standard_24",
            Self::Clock12h => "clock_12h",
            Self::Date24 => "date_24",
            Self::Compact24 => "compact_24",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "standard_24" | "standard-24" | "24h" => Some(Self::Standard24),
            "clock_12h" | "clock-12h" | "12h" => Some(Self::Clock12h),
            "date_24" | "date-24" | "date" => Some(Self::Date24),
            "compact_24" | "compact-24" | "compact" => Some(Self::Compact24),
            _ => None,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Standard24, UiLocale::ZhCn) => "标准 24 时",
            (Self::Clock12h, UiLocale::ZhCn) => "12 小时",
            (Self::Date24, UiLocale::ZhCn) => "日期时间",
            (Self::Compact24, UiLocale::ZhCn) => "极简",
            (Self::Standard24, UiLocale::EnUs) => "24h + Day",
            (Self::Clock12h, UiLocale::EnUs) => "12h",
            (Self::Date24, UiLocale::EnUs) => "Date + 24h",
            (Self::Compact24, UiLocale::EnUs) => "Compact",
        }
    }
}

/// Reorderable control button slot inside Spatial Rail's End Island Controls Pod.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailControlSlot {
    Volume,
    Network,
    Bluetooth,
    WirelessBattery,
    PerfMode,
    Notifications,
}

impl RailControlSlot {
    pub const CANONICAL: [Self; 6] = [
        Self::Volume,
        Self::Network,
        Self::Bluetooth,
        Self::WirelessBattery,
        Self::PerfMode,
        Self::Notifications,
    ];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Volume => "vol",
            Self::Network => "net",
            Self::Bluetooth => "bt",
            Self::WirelessBattery => "batt",
            Self::PerfMode => "perf",
            Self::Notifications => "notif",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "vol" | "volume" => Some(Self::Volume),
            "net" | "network" => Some(Self::Network),
            "bt" | "bluetooth" => Some(Self::Bluetooth),
            "batt" | "battery" | "wireless_battery" => Some(Self::WirelessBattery),
            "perf" | "perf_mode" | "performance" => Some(Self::PerfMode),
            "notif" | "notifications" => Some(Self::Notifications),
            _ => None,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Volume, UiLocale::ZhCn) => "音量控制",
            (Self::Network, UiLocale::ZhCn) => "网络连接",
            (Self::Bluetooth, UiLocale::ZhCn) => "蓝牙设备",
            (Self::WirelessBattery, UiLocale::ZhCn) => "外设电量",
            (Self::PerfMode, UiLocale::ZhCn) => "性能档位",
            (Self::Notifications, UiLocale::ZhCn) => "通知中心",
            (Self::Volume, UiLocale::EnUs) => "Volume",
            (Self::Network, UiLocale::EnUs) => "Network",
            (Self::Bluetooth, UiLocale::EnUs) => "Bluetooth",
            (Self::WirelessBattery, UiLocale::EnUs) => "Peripheral Battery",
            (Self::PerfMode, UiLocale::EnUs) => "Performance Mode",
            (Self::Notifications, UiLocale::EnUs) => "Notifications",
        }
    }
}

/// Zero-script declarative status probe types supported by Spatial Rail capsules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeclarativeProbeKind {
    SystemdUnit {
        unit: String,
        #[serde(default)]
        user_bus: bool,
    },
    LocalTcpPort {
        port: u16,
    },
    SysfsThermal {
        #[serde(default)]
        zone_name: String,
        #[serde(default = "default_thermal_warn_c")]
        warn_c: i16,
    },
    FileText {
        path: String,
        #[serde(default = "default_file_max_chars")]
        max_chars: u8,
    },
}

/// Declarative zero-script status capsule definition persisted inside `rail-layout.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeStatusCapsule {
    pub id: String,
    pub label: String,
    #[serde(default = "default_true_val")]
    pub enabled: bool,
    #[serde(default = "default_capsule_interval_secs")]
    pub interval_secs: u16,
    #[serde(default)]
    pub hide_when_inactive: bool,
    pub probe: DeclarativeProbeKind,
}

/// Distributed Spatial Rail customization state (`$XDG_STATE_HOME/niridesk/rail-layout.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RailLayoutConfig {
    #[serde(default)]
    pub clock_format: RailClockFormat,
    #[serde(default)]
    pub show_lunar_in_clock: bool,
    #[serde(default = "default_true_val")]
    pub show_workspaces: bool,
    #[serde(default = "default_true_val")]
    pub show_running_apps: bool,
    #[serde(default = "default_true_val")]
    pub show_media_capsule: bool,
    #[serde(default = "default_true_val")]
    pub show_activity_dots: bool,
    #[serde(default = "default_true_val")]
    pub show_tray: bool,
    #[serde(default = "default_true_val")]
    pub show_wireless_battery: bool,
    #[serde(default = "default_true_val")]
    pub show_perf_button: bool,
    #[serde(default = "default_true_val")]
    pub show_ai_button: bool,
    #[serde(default = "default_control_order")]
    pub end_controls_order: Vec<RailControlSlot>,
    #[serde(default)]
    pub capsules: Vec<DeclarativeStatusCapsule>,
}

impl Default for RailLayoutConfig {
    fn default() -> Self {
        Self {
            clock_format: RailClockFormat::Standard24,
            show_lunar_in_clock: false,
            show_workspaces: true,
            show_running_apps: true,
            show_media_capsule: true,
            show_activity_dots: true,
            show_tray: true,
            show_wireless_battery: true,
            show_perf_button: true,
            show_ai_button: true,
            end_controls_order: default_control_order(),
            capsules: Vec::new(),
        }
    }
}

impl RailLayoutConfig {
    /// Return a normalized copy with unique canonical `end_controls_order` and bounded capsules.
    pub fn sanitized(&self) -> Self {
        let mut order = Vec::with_capacity(RailControlSlot::CANONICAL.len());
        for &slot in &self.end_controls_order {
            if !order.contains(&slot) {
                order.push(slot);
            }
        }
        for canonical in RailControlSlot::CANONICAL {
            if !order.contains(&canonical) {
                order.push(canonical);
            }
        }

        let mut seen_ids = Vec::with_capacity(MAX_DECLARATIVE_CAPSULES);
        let capsules = self
            .capsules
            .iter()
            .filter_map(|cap| {
                let id = cap.id.trim().to_ascii_lowercase();
                if !is_valid_capsule_id(&id) || seen_ids.contains(&id) {
                    return None;
                }
                let label = sanitize_single_line(&cap.label, 8);
                if label.is_empty() {
                    return None;
                }
                seen_ids.push(id.clone());
                let probe = match &cap.probe {
                    DeclarativeProbeKind::SystemdUnit { unit, user_bus } => {
                        DeclarativeProbeKind::SystemdUnit {
                            unit: unit.trim().to_string(),
                            user_bus: *user_bus,
                        }
                    }
                    DeclarativeProbeKind::LocalTcpPort { port } => {
                        DeclarativeProbeKind::LocalTcpPort { port: *port }
                    }
                    DeclarativeProbeKind::SysfsThermal { zone_name, warn_c } => {
                        DeclarativeProbeKind::SysfsThermal {
                            zone_name: sanitize_single_line(zone_name, 48),
                            warn_c: (*warn_c).clamp(40, 120),
                        }
                    }
                    DeclarativeProbeKind::FileText { path, max_chars } => {
                        DeclarativeProbeKind::FileText {
                            path: path.trim().to_string(),
                            max_chars: (*max_chars).clamp(1, 12),
                        }
                    }
                };
                Some(DeclarativeStatusCapsule {
                    id,
                    label,
                    enabled: cap.enabled,
                    interval_secs: cap
                        .interval_secs
                        .clamp(MIN_CAPSULE_INTERVAL_SECS, MAX_CAPSULE_INTERVAL_SECS),
                    hide_when_inactive: cap.hide_when_inactive,
                    probe,
                })
            })
            .take(MAX_DECLARATIVE_CAPSULES)
            .collect();

        Self {
            clock_format: self.clock_format,
            show_lunar_in_clock: self.show_lunar_in_clock,
            show_workspaces: self.show_workspaces,
            show_running_apps: self.show_running_apps,
            show_media_capsule: self.show_media_capsule,
            show_activity_dots: self.show_activity_dots,
            show_tray: self.show_tray,
            show_wireless_battery: self.show_wireless_battery,
            show_perf_button: self.show_perf_button,
            show_ai_button: self.show_ai_button,
            end_controls_order: order,
            capsules,
        }
    }

    /// Load and sanitize `rail-layout.json`, falling back safely to defaults on missing/corrupt input.
    pub fn load_from(path: &Path) -> Self {
        fs_safe::read_bytes_bounded_strict(path, 128 * 1024, true)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .map(|cfg| cfg.sanitized())
            .unwrap_or_default()
    }

    /// Snapshot any existing file into config backups, then atomically persist sanitized JSON.
    pub fn save_to(&self, path: &Path) -> Result<Self, SystemOpsError> {
        let clean = self.sanitized();
        backup_existing_file(BACKUP_SPEC_ID, path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = serde_json::to_vec_pretty(&clean)?;
        bytes.push(b'\n');
        fs_safe::atomic_write_bytes_strict(path, &bytes, 0o644, true)?;
        Ok(clean)
    }
}

/// Restore the newest backup snapshot for `rail-layout.json`, or save defaults if none exists.
/// Returns `(restored_config, restored_from_backup)`.
pub fn restore_rail_layout_baseline(path: &Path) -> Result<(RailLayoutConfig, bool), SystemOpsError> {
    let maybe_backup = backups_root().ok().and_then(|root| {
        let entries = fs::read_dir(&root).ok()?;
        let mut matches: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.symlink_metadata().is_ok_and(|m| m.is_file())
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(BACKUP_SPEC_ID))
            })
            .collect();
        matches.sort();
        matches.pop()
    });

    let (cfg, from_backup) = match maybe_backup {
        Some(bak_path) => match fs_safe::read_bytes_bounded_strict(&bak_path, 128 * 1024, true)
            .ok()
            .and_then(|b| serde_json::from_slice::<RailLayoutConfig>(&b).ok())
        {
            Some(parsed) => (parsed.sanitized(), true),
            None => (RailLayoutConfig::default(), false),
        },
        None => (RailLayoutConfig::default(), false),
    };

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = serde_json::to_vec_pretty(&cfg)?;
    bytes.push(b'\n');
    fs_safe::atomic_write_bytes_strict(path, &bytes, 0o644, true)?;
    Ok((cfg, from_backup))
}

/// Validate capsule ID (`1..=24` ASCII `[a-z0-9_-]`).
pub fn is_valid_capsule_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    (1..=24).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Validate a systemd unit name (`1..=128`, safe characters, no leading `-`, no `/`, not `.`, and no `..`).
pub fn is_valid_systemd_unit(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || matches!(trimmed, "." | "..")
        || trimmed.contains("..")
        || trimmed.contains('/')
    {
        return false;
    }
    trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b':' | b'-'))
}

/// Validate a thermal zone substring query (`0..=48`, safe ASCII characters).
pub fn is_valid_thermal_zone_query(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() <= 48
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b' '))
}

pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    crate::passkey::sanitize_label_text(raw, max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_valid_systemd_unit_rejects_lone_dot_and_dotdot() {
        for bad in [".", " . ", "\t.\n", "..", " .. ", "a..b", "../x", "-bad"] {
            assert!(!is_valid_systemd_unit(bad), "expected invalid unit {bad:?}");
        }
        assert!(is_valid_systemd_unit("sshd.service"));
        assert!(is_valid_systemd_unit("pipewire@1000.service"));
    }
}
