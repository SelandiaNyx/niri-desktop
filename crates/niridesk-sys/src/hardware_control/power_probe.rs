//! Read-only probes for laptop battery health/threshold, `systemd-logind` power/lid policy,
//! ZRAM compressed swap, and maintenance units (`systemd-oomd`, `fstrim.timer`).
//!
//! - **What this file owns**: Drop-in path constants, `PowerKeyAction`, `PowerHardwareStatus`,
//!   `PowerProbePaths`, `probe_power_hardware_status_in`, and `probe_power_hardware_status`.
//! - **Explicitly does NOT touch**: Never writes to `/etc` or invokes `pkexec`.
//! - **Safety boundary**: Skips peripheral HID device batteries (`scope == "Device"`),
//!   prioritizes `BAT*`, and gracefully defaults when batteries, drop-ins, or `systemctl` are absent.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::deep_kernel::{
    read_trimmed_file, read_u64_file, run_command_timeout, strip_bidi_and_control,
};
use crate::system_ops::ensure_command_available;

pub const LOGIND_POWER_DROPIN_PATH: &str = "/etc/systemd/logind.conf.d/50-niridesk-power.conf";
pub const BATTERY_THRESHOLD_TMPFILES_PATH: &str =
    "/etc/tmpfiles.d/98-niridesk-battery-threshold.conf";
/// Isolated `zram-generator` drop-in path (preferred over mutating monolithic `/etc/systemd/zram-generator.conf`).
pub const ZRAM_GENERATOR_DROPIN_PATH: &str = niridesk_config::zram::DROPIN_PATH;
/// Legacy monolithic `zram-generator` path retained for read-only fallback detection.
pub const ZRAM_GENERATOR_CONF_PATH: &str = "/etc/systemd/zram-generator.conf";

pub(super) const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
const LOGIND_CONF_PATH: &str = "/etc/systemd/logind.conf";
const LOGIND_CONF_D_DIR: &str = "/etc/systemd/logind.conf.d";
const PROC_SWAPS_PATH: &str = "/proc/swaps";
const ZRAM0_SYSFS_DIR: &str = "/sys/block/zram0";

const SUBPROCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Supported `systemd-logind` actions for `HandlePowerKey` and `HandleLidSwitch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerKeyAction {
    Poweroff,
    Suspend,
    Hibernate,
    Lock,
    Ignore,
}

impl PowerKeyAction {
    pub const ALL: [Self; 5] = [
        Self::Poweroff,
        Self::Suspend,
        Self::Hibernate,
        Self::Lock,
        Self::Ignore,
    ];

    /// Return the exact `logind.conf(5)` directive value.
    pub const fn as_logind_value(self) -> &'static str {
        match self {
            Self::Poweroff => "poweroff",
            Self::Suspend => "suspend",
            Self::Hibernate => "hibernate",
            Self::Lock => "lock",
            Self::Ignore => "ignore",
        }
    }

    /// Parse a `logind.conf(5)` action string case-insensitively.
    pub fn from_logind_value(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "poweroff" => Some(Self::Poweroff),
            "suspend" => Some(Self::Suspend),
            "hibernate" => Some(Self::Hibernate),
            "lock" => Some(Self::Lock),
            "ignore" => Some(Self::Ignore),
            _ => None,
        }
    }

    /// Pure single-language human label.
    pub const fn label(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::Poweroff => "关机",
                Self::Suspend => "睡眠挂起",
                Self::Hibernate => "休眠",
                Self::Lock => "锁屏",
                Self::Ignore => "忽略",
            }
        } else {
            match self {
                Self::Poweroff => "Power Off",
                Self::Suspend => "Suspend",
                Self::Hibernate => "Hibernate",
                Self::Lock => "Lock Screen",
                Self::Ignore => "Ignore",
            }
        }
    }
}

/// Unified snapshot of laptop battery health/charge limit, `logind` power policy, ZRAM, and
/// proactive maintenance units (`systemd-oomd`, `fstrim.timer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerHardwareStatus {
    pub battery_name: Option<String>,
    pub battery_percent: Option<u8>,
    pub battery_status: Option<String>,
    pub charge_threshold_supported: bool,
    pub charge_threshold_end: Option<u8>,
    pub handle_power_key: PowerKeyAction,
    pub handle_lid_switch: PowerKeyAction,
    pub zram_size_expr: String,
    pub zram_algo: String,
    pub zram_active: bool,
    pub oomd_active: bool,
    pub fstrim_timer_active: bool,
}

fn parse_ini_section_map(raw: &str, target_section: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut in_target = false;
    for line in raw.lines() {
        let uncommented = line.split(['#', ';']).next().unwrap_or("").trim();
        if uncommented.is_empty() {
            continue;
        }
        if uncommented.starts_with('[') && uncommented.ends_with(']') && uncommented.len() > 2 {
            let sec = uncommented[1..uncommented.len() - 1].trim();
            in_target = sec.eq_ignore_ascii_case(target_section);
            continue;
        }
        if !in_target {
            continue;
        }
        if let Some((k, v)) = uncommented.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

fn probe_battery_in(
    power_supply_root: &Path,
) -> (Option<String>, Option<u8>, Option<String>, bool, Option<u8>) {
    let Ok(entries) = fs::read_dir(power_supply_root) else {
        return (None, None, None, false, None);
    };
    let mut candidates: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !path.is_dir() {
                return None;
            }
            let name = e.file_name().to_str()?.to_string();
            let ptype = read_trimmed_file(&path.join("type"))?;
            if !ptype.eq_ignore_ascii_case("battery") {
                return None;
            }
            // Skip peripheral HID device batteries (`scope == "Device"`) when scanning system battery.
            if read_trimmed_file(&path.join("scope"))
                .is_some_and(|s| s.eq_ignore_ascii_case("device"))
            {
                return None;
            }
            Some((name, path))
        })
        .collect();

    // Prioritize `BAT*` primary laptop batteries before arbitrary ACPI battery names.
    candidates.sort_by(|a, b| {
        (!a.0.starts_with("BAT"))
            .cmp(&(!b.0.starts_with("BAT")))
            .then_with(|| a.0.cmp(&b.0))
    });

    let Some((bat_name, bat_dir)) = candidates.into_iter().next() else {
        return (None, None, None, false, None);
    };

    let percent = read_u64_file(&bat_dir.join("capacity")).map(|v| v.min(100) as u8);
    let status = read_trimmed_file(&bat_dir.join("status"))
        .map(|s| strip_bidi_and_control(&s))
        .filter(|s| !s.is_empty());

    let threshold_val = read_u64_file(&bat_dir.join("charge_control_end_threshold"))
        .or_else(|| read_u64_file(&bat_dir.join("charge_stop_threshold")));
    let threshold_supported = bat_dir.join("charge_control_end_threshold").exists()
        || bat_dir.join("charge_stop_threshold").exists();
    let threshold_end = threshold_val.map(|v| v.min(100) as u8);

    (
        Some(bat_name),
        percent,
        status,
        threshold_supported,
        threshold_end,
    )
}

fn probe_logind_policy_in(
    logind_conf_path: &Path,
    logind_dropin_dir: &Path,
) -> (PowerKeyAction, PowerKeyAction) {
    let mut power_key = PowerKeyAction::Poweroff;
    let mut lid_switch = PowerKeyAction::Suspend;

    let mut files = Vec::new();
    if logind_conf_path.is_file() {
        files.push(logind_conf_path.to_path_buf());
    }
    if let Ok(entries) = fs::read_dir(logind_dropin_dir) {
        let mut dropins: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("conf") && p.is_file())
            .collect();
        dropins.sort();
        files.extend(dropins);
    }

    for path in files {
        let Ok(raw) = crate::fs_safe::read_string_bounded_strict(&path, 256 * 1024, false) else {
            continue;
        };
        let fields = parse_ini_section_map(&raw, "Login");
        if let Some(val) = fields.get("HandlePowerKey")
            && let Some(parsed) = PowerKeyAction::from_logind_value(val)
        {
            power_key = parsed;
        }
        if let Some(val) = fields.get("HandleLidSwitch")
            && let Some(parsed) = PowerKeyAction::from_logind_value(val)
        {
            lid_switch = parsed;
        }
    }

    (power_key, lid_switch)
}

fn parse_bracketed_zram_algo(raw: &str) -> Option<String> {
    for tok in raw.split_whitespace() {
        if let Some(active) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && !active.is_empty()
            && active.len() <= 32
            && active
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'_'))
        {
            return Some(active.to_string());
        }
    }
    None
}

/// Current capacity in bytes and selected compression of the one managed
/// device. Never treat a configured value as a measurement. Run on a worker.
pub fn probe_zram0_runtime() -> (Option<u64>, Option<String>) {
    probe_zram0_runtime_in(Path::new(ZRAM0_SYSFS_DIR))
}

pub(super) fn probe_zram0_runtime_in(dir: &Path) -> (Option<u64>, Option<String>) {
    let bytes = read_u64_file(&dir.join("disksize")).filter(|n| *n > 0);
    let algorithm = bytes
        .and_then(|_| read_trimmed_file(&dir.join("comp_algorithm")))
        .and_then(|raw| parse_bracketed_zram_algo(&raw));
    (bytes, algorithm)
}

fn probe_zram_in(
    zram_conf_path: &Path,
    proc_swaps_path: &Path,
    zram0_sysfs_dir: &Path,
) -> (String, String, bool) {
    let conf_map = crate::fs_safe::read_string_bounded_strict(zram_conf_path, 256 * 1024, false)
        .map(|raw| parse_ini_section_map(&raw, "zram0"))
        .unwrap_or_default();

    let disksize_bytes = read_u64_file(&zram0_sysfs_dir.join("disksize")).unwrap_or(0);
    let swaps_active =
        crate::fs_safe::read_string_bounded_strict(proc_swaps_path, 128 * 1024, false)
            .is_ok_and(|raw| raw.lines().any(|l| l.starts_with("/dev/zram")));
    let zram_active = swaps_active || disksize_bytes > 0;

    let zram_size_expr = conf_map
        .get("zram-size")
        .map(|s| strip_bidi_and_control(s))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if disksize_bytes > 0 {
                format!("{}", disksize_bytes / (1024 * 1024))
            } else {
                String::new()
            }
        });

    let zram_algo = conf_map
        .get("compression-algorithm")
        .map(|s| strip_bidi_and_control(s))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            read_trimmed_file(&zram0_sysfs_dir.join("comp_algorithm"))
                .and_then(|raw| parse_bracketed_zram_algo(&raw))
        })
        .unwrap_or_else(|| {
            if !zram_size_expr.is_empty() || zram_active {
                "zstd".to_string()
            } else {
                String::new()
            }
        });

    (zram_size_expr, zram_algo, zram_active)
}

fn probe_system_unit_active(unit: &str) -> bool {
    if !ensure_command_available("systemctl") {
        return false;
    }
    run_command_timeout(
        "systemctl",
        &["is-active", "--quiet", unit],
        SUBPROCESS_PROBE_TIMEOUT,
    )
    .is_ok_and(|out| out.status.success())
}

/// Explicit filesystem paths for isolated unit testing of [`probe_power_hardware_status_in`].
#[derive(Debug, Clone, Copy)]
pub struct PowerProbePaths<'a> {
    pub power_supply_root: &'a Path,
    pub logind_conf_path: &'a Path,
    pub logind_dropin_dir: &'a Path,
    pub zram_conf_path: &'a Path,
    pub proc_swaps_path: &'a Path,
    pub zram0_sysfs_dir: &'a Path,
}

/// Testable probe for battery, `logind`, ZRAM, and maintenance unit status against isolated roots.
pub fn probe_power_hardware_status_in(
    paths: &PowerProbePaths<'_>,
    oomd_active: bool,
    fstrim_timer_active: bool,
) -> PowerHardwareStatus {
    let (
        battery_name,
        battery_percent,
        battery_status,
        charge_threshold_supported,
        charge_threshold_end,
    ) = probe_battery_in(paths.power_supply_root);
    let (handle_power_key, handle_lid_switch) =
        probe_logind_policy_in(paths.logind_conf_path, paths.logind_dropin_dir);
    let (zram_size_expr, zram_algo, zram_active) = probe_zram_in(
        paths.zram_conf_path,
        paths.proc_swaps_path,
        paths.zram0_sysfs_dir,
    );

    PowerHardwareStatus {
        battery_name,
        battery_percent,
        battery_status,
        charge_threshold_supported,
        charge_threshold_end,
        handle_power_key,
        handle_lid_switch,
        zram_size_expr,
        zram_algo,
        zram_active,
        oomd_active,
        fstrim_timer_active,
    }
}

/// Probe live host laptop battery, `logind` power/lid policy, ZRAM, `systemd-oomd`, and `fstrim.timer`.
pub fn probe_power_hardware_status() -> PowerHardwareStatus {
    let oomd_active = probe_system_unit_active("systemd-oomd.service");
    let fstrim_timer_active = probe_system_unit_active("fstrim.timer");
    let zram_dropin = Path::new(ZRAM_GENERATOR_DROPIN_PATH);
    let zram_legacy = Path::new(ZRAM_GENERATOR_CONF_PATH);
    let effective_zram_path = if zram_dropin.is_file() {
        zram_dropin
    } else {
        zram_legacy
    };
    let paths = PowerProbePaths {
        power_supply_root: Path::new(POWER_SUPPLY_ROOT),
        logind_conf_path: Path::new(LOGIND_CONF_PATH),
        logind_dropin_dir: Path::new(LOGIND_CONF_D_DIR),
        zram_conf_path: effective_zram_path,
        proc_swaps_path: Path::new(PROC_SWAPS_PATH),
        zram0_sysfs_dir: Path::new(ZRAM0_SYSFS_DIR),
    };
    probe_power_hardware_status_in(&paths, oomd_active, fstrim_timer_active)
}
