//! Full-System `hwmon` Thermal & Fan Matrix, USB Anti-Autosuspend Control, Laptop Battery
//! Charge Thresholds, `logind` Power/Lid Policies, ZRAM & Memory Guards (`hardware_control`).
//!
//! - **What this file owns**:
//!   1. Dynamic full-system `hwmon` sensor probing (`probe_all_hwmon_sensors[_in]`) across CPU,
//!      GPU, NVMe/SATA storage, motherboard Super-I/O/DIMM, and peripheral chips, skipping
//!      runtime-suspended GPUs, out-of-range readings (`<= -40 °C` or `>= 150 °C`), and `0 RPM`
//!      unplugged fan headers.
//!   2. USB peripheral discovery (`probe_usb_peripherals[_in]`) filtering out root hubs and
//!      interfaces, plus atomic persistence of `/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules`
//!      with live `udevadm` reload/trigger via Polkit.
//!   3. Laptop battery charge threshold (`/sys/class/power_supply/BAT*` + persistent
//!      `/etc/tmpfiles.d/98-niridesk-battery-threshold.conf`), `systemd-logind` power/lid drop-in
//!      (`/etc/systemd/logind.conf.d/50-niridesk-power.conf`), `zram-generator` configuration
//!      (`/etc/systemd/zram-generator.conf`), and strictly allowlisted system maintenance units
//!      (`systemd-oomd.service`, `fstrim.timer`, `earlyoom.service`).
//! - **Explicitly does NOT touch**: Never renders GTK UI, never executes `pkexec` or writes to
//!   live `/etc` or `/sys` inside unit tests, never alters HID RGB peripherals (`niridesk-rgb` /
//!   `65-niridesk-rgb.rules`), and never touches unrelated `logind` drop-ins or core units.
//! - **Fault-isolation & safety boundaries**: Dedicated isolated drop-in files (`66-*`, `50-*`,
//!   `98-*`) ensure disabling or removing any edge policy leaves desktop/boot untouched; strict
//!   4-hex USB VID:PID, `BAT*` battery name, ZRAM expression/algorithm, and unit allowlist checks
//!   prevent shell/config injection; backup-first `0600` staged Polkit writes protect `/etc`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::deep_kernel::{
    backup_etc_file_if_readable, read_trimmed_file, read_u64_file, run_command_timeout,
    run_pkexec_sync,
};
use crate::hardware::is_device_runtime_suspended;
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};

pub const USB_NO_AUTOSUSPEND_RULES_PATH: &str =
    "/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules";
pub const LOGIND_POWER_DROPIN_PATH: &str = "/etc/systemd/logind.conf.d/50-niridesk-power.conf";
pub const BATTERY_THRESHOLD_TMPFILES_PATH: &str =
    "/etc/tmpfiles.d/98-niridesk-battery-threshold.conf";
/// Isolated `zram-generator` drop-in path (preferred over mutating monolithic `/etc/systemd/zram-generator.conf`).
pub const ZRAM_GENERATOR_DROPIN_PATH: &str = "/etc/systemd/zram-generator.conf.d/50-niridesk.conf";
/// Legacy monolithic `zram-generator` path retained for read-only fallback detection.
pub const ZRAM_GENERATOR_CONF_PATH: &str = "/etc/systemd/zram-generator.conf";

/// Strictly allowlisted system maintenance units controllable via Polkit.
pub const ALLOWED_MAINTENANCE_UNITS: &[&str] =
    &["systemd-oomd.service", "fstrim.timer", "earlyoom.service"];

const HWMON_SYSFS_ROOT: &str = "/sys/class/hwmon";
const USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";
const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
const LOGIND_CONF_PATH: &str = "/etc/systemd/logind.conf";
const LOGIND_CONF_D_DIR: &str = "/etc/systemd/logind.conf.d";
const PROC_SWAPS_PATH: &str = "/proc/swaps";
const ZRAM0_SYSFS_DIR: &str = "/sys/block/zram0";

const SUBPROCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const ALLOWED_ZRAM_ALGOS: &[&str] = &["zstd", "lz4", "lzo-rle"];

// Reload failures must propagate rather than being silenced via `|| true` so Studio surfaces errors truthfully.
const LOGIND_APPLY_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" \"$2\"; \
if systemctl is-active --quiet systemd-logind.service; then \
  if ! systemctl reload systemd-logind.service; then \
    if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
    exit 1; \
  fi; \
fi";
const BATTERY_THRESHOLD_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" \"$2\"; \
if ! systemd-tmpfiles --create \"$2\"; then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  exit 1; \
fi";
const ZRAM_APPLY_PKEXEC_SCRIPT: &str = "\
orig=\"\"; if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm0644 \"$1\" \"$2\"; \
if ! (systemctl daemon-reload && systemctl restart systemd-zram-setup@zram0.service); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  systemctl daemon-reload || true; \
  exit 1; \
fi";
const USB_LOCK_ON_PKEXEC_SCRIPT: &str =
    "install -Dm0644 \"$1\" \"$2\" && udevadm control --reload-rules && udevadm trigger --subsystem-match=usb --attr-match=idVendor=\"$3\" --attr-match=idProduct=\"$4\"";
const USB_LOCK_OFF_PKEXEC_SCRIPT: &str =
    "install -Dm0644 \"$1\" \"$2\" && udevadm control --reload-rules && for d in /sys/bus/usb/devices/*; do if [ -f \"$d/idVendor\" ] && [ -f \"$d/idProduct\" ] && [ -w \"$d/power/control\" ] && [ ! -L \"$d/power/control\" ]; then IFS= read -r v < \"$d/idVendor\" || true; IFS= read -r p < \"$d/idProduct\" || true; if [ \"$v\" = \"$3\" ] && [ \"$p\" = \"$4\" ]; then printf \"auto\" > \"$d/power/control\"; fi; fi; done && udevadm trigger --subsystem-match=usb --attr-match=idVendor=\"$3\" --attr-match=idProduct=\"$4\"";

// ---------------------------------------------------------------------------
// Shared sysfs helper
// ---------------------------------------------------------------------------

fn read_i64_file(path: &Path) -> Option<i64> {
    read_trimmed_file(path)?.parse::<i64>().ok()
}

// ---------------------------------------------------------------------------
// 1. Full System `hwmon` Thermal & Fan Matrix
// ---------------------------------------------------------------------------

/// High-level hardware subsystem category for `hwmon` sensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorCategory {
    Cpu,
    Gpu,
    Storage,
    Motherboard,
    Other,
}

impl SensorCategory {
    const fn sort_rank(self) -> u8 {
        match self {
            Self::Cpu => 0,
            Self::Gpu => 1,
            Self::Storage => 2,
            Self::Motherboard => 3,
            Self::Other => 4,
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Storage => "storage",
            Self::Motherboard => "motherboard",
            Self::Other => "other",
        }
    }

    pub const fn label(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::Cpu => "处理器",
                Self::Gpu => "显卡",
                Self::Storage => "固态存储",
                Self::Motherboard => "主板与内存",
                Self::Other => "其他设备",
            }
        } else {
            match self {
                Self::Cpu => "CPU",
                Self::Gpu => "GPU",
                Self::Storage => "Storage",
                Self::Motherboard => "Motherboard & RAM",
                Self::Other => "Other",
            }
        }
    }
}

/// Individual temperature or fan speed sensor reading from `/sys/class/hwmon`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HwmonSensorReading {
    pub chip_name: String,
    pub label: String,
    pub temp_c: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub category: SensorCategory,
}

/// Map a Linux `hwmon` `name` attribute to [`SensorCategory`].
pub fn classify_hwmon_chip(chip_name: &str) -> SensorCategory {
    let lower = chip_name.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" | "x86_pkg_temp" | "fam15h_power"
    ) {
        SensorCategory::Cpu
    } else if matches!(
        lower.as_str(),
        "amdgpu" | "xe" | "i915" | "nouveau" | "nvidia" | "radeon"
    ) {
        SensorCategory::Gpu
    } else if matches!(lower.as_str(), "nvme" | "drivetemp") {
        SensorCategory::Storage
    } else if matches!(
        lower.as_str(),
        "acpitz" | "spd5118" | "jc42" | "dell_smm" | "thinkpad" | "asus-ec-sensors" | "asusec"
    ) || lower.starts_with("nct")
        || lower.starts_with("it8")
        || lower.starts_with("f718")
        || lower.starts_with("w83627")
        || lower.starts_with("lm7")
        || lower.starts_with("gigabyte")
        || lower.starts_with("msi")
    {
        SensorCategory::Motherboard
    } else {
        SensorCategory::Other
    }
}

fn parse_numbered_hwmon_input(file_name: &str, prefix: &str) -> Option<u32> {
    file_name
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix("_input"))
        .and_then(|num| num.parse::<u32>().ok())
}

/// Probe all valid temperature and active fan sensors under `hwmon_root`.
///
/// Filters out runtime-suspended PCI devices, out-of-range temperature readings (`<= -40 °C`
/// or `>= 150 °C`), and `0 RPM` unplugged fan headers.
pub fn probe_all_hwmon_sensors_in(hwmon_root: &Path) -> Vec<HwmonSensorReading> {
    let Ok(entries) = fs::read_dir(hwmon_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    let mut out = Vec::new();

    for dir in dirs {
        // Never wake a runtime-suspended discrete GPU or PCIe endpoint while sampling sensors.
        let dev_dir = dir.join("device");
        if dev_dir.exists() && is_device_runtime_suspended(&dev_dir) {
            continue;
        }
        let Some(chip_name) = read_trimmed_file(&dir.join("name")) else {
            continue;
        };
        let category = classify_hwmon_chip(&chip_name);
        let device_model = if category == SensorCategory::Storage {
            read_trimmed_file(&dev_dir.join("model"))
        } else {
            None
        };

        let Ok(children) = fs::read_dir(&dir) else {
            continue;
        };
        let mut temp_indices = BTreeSet::new();
        let mut fan_indices = BTreeSet::new();

        for child in children.flatten() {
            let fname = child.file_name().to_string_lossy().into_owned();
            if let Some(idx) = parse_numbered_hwmon_input(&fname, "temp") {
                temp_indices.insert(idx);
            } else if let Some(idx) = parse_numbered_hwmon_input(&fname, "fan") {
                fan_indices.insert(idx);
            }
        }

        for idx in temp_indices {
            let Some(mc) = read_i64_file(&dir.join(format!("temp{idx}_input"))) else {
                continue;
            };
            let temp_c = mc as f32 / 1000.0;
            if !temp_c.is_finite() || temp_c <= -40.0 || temp_c >= 150.0 {
                continue;
            }
            let raw_label = read_trimmed_file(&dir.join(format!("temp{idx}_label")))
                .unwrap_or_else(|| format!("temp{idx}"));
            let label = match device_model.as_deref() {
                Some(model) => format!("{model} ({raw_label})"),
                None => raw_label,
            };
            out.push(HwmonSensorReading {
                chip_name: chip_name.clone(),
                label,
                temp_c: Some(temp_c),
                fan_rpm: None,
                category,
            });
        }

        for idx in fan_indices {
            let Some(rpm_u64) = read_u64_file(&dir.join(format!("fan{idx}_input"))) else {
                continue;
            };
            let rpm = u32::try_from(rpm_u64).unwrap_or(u32::MAX);
            // Skip `0 RPM` unplugged or stationary fan headers to avoid false noise in telemetry.
            if rpm == 0 {
                continue;
            }
            let label = read_trimmed_file(&dir.join(format!("fan{idx}_label")))
                .unwrap_or_else(|| format!("Fan {idx}"));
            out.push(HwmonSensorReading {
                chip_name: chip_name.clone(),
                label,
                temp_c: None,
                fan_rpm: Some(rpm),
                category,
            });
        }
    }

    out.sort_by(|a, b| {
        a.category
            .sort_rank()
            .cmp(&b.category.sort_rank())
            .then_with(|| a.chip_name.cmp(&b.chip_name))
            .then_with(|| a.label.cmp(&b.label))
    });
    out
}

/// Probe all live `hwmon` thermal and active fan sensors under `/sys/class/hwmon`.
pub fn probe_all_hwmon_sensors() -> Vec<HwmonSensorReading> {
    probe_all_hwmon_sensors_in(Path::new(HWMON_SYSFS_ROOT))
}

// ---------------------------------------------------------------------------
// 2. USB Peripheral Manager & Anti-Disconnect (`autosuspend`) Control
// ---------------------------------------------------------------------------

/// Physical USB peripheral status and autosuspend lock state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbPeripheralInfo {
    pub sysfs_id: String,
    pub vendor_id: String,
    pub product_id: String,
    pub product_name: String,
    pub manufacturer: String,
    pub speed_mbps: String,
    pub power_control: String,
    pub autosuspend_locked_on: bool,
    pub persisted_udev_rule: bool,
}

/// Strictly validate and lowercase-normalize a 4-hex-digit USB VID or PID (`[0-9a-f]{4}`).
pub fn validate_usb_hex_id(id: &str, field_name: &str) -> Result<String, SystemOpsError> {
    let clean = id.trim().trim_start_matches("0x").trim_start_matches("0X");
    if clean.len() != 4 || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(SystemOpsError::Validation(format!(
            "invalid USB {field_name} '{id}' (expected 4 hexadecimal characters)"
        )));
    }
    Ok(clean.to_ascii_lowercase())
}

fn extract_udev_quoted_attr(line: &str, attr_key: &str) -> Option<String> {
    for op in ["==", "="] {
        let needle = format!("ATTR{{{attr_key}}}{op}\"");
        if let Some(pos) = line.find(&needle) {
            let rest = &line[pos + needle.len()..];
            if let Some(end) = rest.find('"') {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

/// Parse persisted `(vendor_id, product_id)` pairs from `66-niridesk-usb-no-autosuspend.rules`.
pub fn parse_usb_no_autosuspend_rules(raw: &str) -> BTreeSet<(String, String)> {
    let mut pairs = BTreeSet::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(raw_vid) = extract_udev_quoted_attr(trimmed, "idVendor") else {
            continue;
        };
        let Some(raw_pid) = extract_udev_quoted_attr(trimmed, "idProduct") else {
            continue;
        };
        if extract_udev_quoted_attr(trimmed, "power/control").as_deref() != Some("on") {
            continue;
        }
        if let (Ok(vid), Ok(pid)) = (
            validate_usb_hex_id(&raw_vid, "idVendor"),
            validate_usb_hex_id(&raw_pid, "idProduct"),
        ) {
            pairs.insert((vid, pid));
        }
    }
    pairs
}

/// Render `/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules`, strictly filtering to valid
/// 4-hex `(vendor_id, product_id)` pairs and sorting deterministically.
pub fn render_usb_no_autosuspend_rules(pairs: &[(String, String)]) -> String {
    let mut normalized = BTreeSet::new();
    for (vid, pid) in pairs {
        if let (Ok(clean_vid), Ok(clean_pid)) = (
            validate_usb_hex_id(vid, "vendor_id"),
            validate_usb_hex_id(pid, "product_id"),
        ) {
            normalized.insert((clean_vid, clean_pid));
        }
    }

    let mut out = String::from(
        "# Managed by NiriDesk Studio · USB Anti-Autosuspend Rules\n\
         # Keeps selected USB peripherals powered (`power/control=\"on\"`, `autosuspend=\"-1\"`).\n",
    );
    for (vid, pid) in normalized {
        out.push_str(&format!(
            "ACTION==\"add|change\", SUBSYSTEM==\"usb\", ATTR{{idVendor}}==\"{vid}\", ATTR{{idProduct}}==\"{pid}\", ATTR{{power/control}}=\"on\", ATTR{{power/autosuspend}}=\"-1\"\n"
        ));
    }
    out
}

fn is_usb_root_hub(vendor_id: &str, manufacturer: &str, product_name: &str) -> bool {
    if vendor_id == "1d6b" {
        return true;
    }
    let mfg_lower = manufacturer.to_ascii_lowercase();
    let prod_lower = product_name.to_ascii_lowercase();
    mfg_lower.contains("linux")
        && (prod_lower.contains("host controller") || prod_lower.contains("root hub"))
}

/// Probe real physical USB peripherals under `usb_root`, skipping bus root hubs (`usb*`,
/// `Linux Foundation`, `1d6b`) and per-interface child nodes (`*:*`).
pub fn probe_usb_peripherals_in(
    usb_root: &Path,
    udev_rules_path: &Path,
) -> Vec<UsbPeripheralInfo> {
    let persisted_pairs = fs::read_to_string(udev_rules_path)
        .map(|raw| parse_usb_no_autosuspend_rules(&raw))
        .unwrap_or_default();

    let Ok(entries) = fs::read_dir(usb_root) else {
        return Vec::new();
    };

    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            // Skip bus root directories (`usb1`) and USB interface nodes (`3-4:1.0`).
            if name.starts_with("usb") || name.contains(':') {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (sysfs_id, dev_dir) in dirs {
        let Some(raw_vid) = read_trimmed_file(&dev_dir.join("idVendor")) else {
            continue;
        };
        let Some(raw_pid) = read_trimmed_file(&dev_dir.join("idProduct")) else {
            continue;
        };
        let Ok(vendor_id) = validate_usb_hex_id(&raw_vid, "idVendor") else {
            continue;
        };
        let Ok(product_id) = validate_usb_hex_id(&raw_pid, "idProduct") else {
            continue;
        };

        let manufacturer = read_trimmed_file(&dev_dir.join("manufacturer")).unwrap_or_default();
        let product_name = read_trimmed_file(&dev_dir.join("product"))
            .unwrap_or_else(|| format!("USB {vendor_id}:{product_id}"));

        if is_usb_root_hub(&vendor_id, &manufacturer, &product_name) {
            continue;
        }

        let speed_mbps = read_trimmed_file(&dev_dir.join("speed")).unwrap_or_default();
        let power_control =
            read_trimmed_file(&dev_dir.join("power/control")).unwrap_or_else(|| "unknown".into());
        let autosuspend_locked_on = power_control == "on";
        let persisted_udev_rule = persisted_pairs.contains(&(vendor_id.clone(), product_id.clone()));

        out.push(UsbPeripheralInfo {
            sysfs_id,
            vendor_id,
            product_id,
            product_name,
            manufacturer,
            speed_mbps,
            power_control,
            autosuspend_locked_on,
            persisted_udev_rule,
        });
    }

    out
}

/// Probe live physical USB peripherals under `/sys/bus/usb/devices`.
pub fn probe_usb_peripherals() -> Vec<UsbPeripheralInfo> {
    probe_usb_peripherals_in(
        Path::new(USB_DEVICES_ROOT),
        Path::new(USB_NO_AUTOSUSPEND_RULES_PATH),
    )
}

/// Build validated `pkexec` argv for atomically updating `/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules`
/// and reloading/triggering the matching USB device via `udevadm`.
pub fn build_usb_autosuspend_polkit_args(
    staged_rules_path: &Path,
    vendor_id: &str,
    product_id: &str,
    lock_on: bool,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_rules_path)?;
    let vid = validate_usb_hex_id(vendor_id, "vendor_id")?;
    let pid = validate_usb_hex_id(product_id, "product_id")?;
    let script = if lock_on {
        USB_LOCK_ON_PKEXEC_SCRIPT
    } else {
        USB_LOCK_OFF_PKEXEC_SCRIPT
    };
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        script.to_string(),
        "niridesk-usb-autosuspend".to_string(),
        staged_rules_path.to_string_lossy().into_owned(),
        USB_NO_AUTOSUSPEND_RULES_PATH.to_string(),
        vid,
        pid,
    ])
}

/// Persist and live-apply USB anti-autosuspend lock (`power/control="on"`, `autosuspend="-1"`)
/// for `(vendor_id, product_id)` via Polkit `install` + `udevadm`.
pub fn set_usb_no_autosuspend_via_polkit(
    vendor_id: &str,
    product_id: &str,
    lock_on: bool,
) -> Result<(), SystemOpsError> {
    let vid = validate_usb_hex_id(vendor_id, "vendor_id")?;
    let pid = validate_usb_hex_id(product_id, "product_id")?;

    if !ensure_command_available("install") || !ensure_command_available("udevadm") {
        return Err(SystemOpsError::CommandFailed(
            "install or udevadm is unavailable".into(),
        ));
    }

    let rules_path = Path::new(USB_NO_AUTOSUSPEND_RULES_PATH);
    let mut pairs = fs::read_to_string(rules_path)
        .map(|raw| parse_usb_no_autosuspend_rules(&raw))
        .unwrap_or_default();

    if lock_on {
        pairs.insert((vid.clone(), pid.clone()));
    } else {
        pairs.remove(&(vid.clone(), pid.clone()));
    }

    let pair_vec: Vec<(String, String)> = pairs.into_iter().collect();
    let rendered = render_usb_no_autosuspend_rules(&pair_vec);
    validate_ini_or_conf_text(&rendered)?;
    backup_etc_file_if_readable(rules_path, "etc.udev_usb_no_autosuspend")?;

    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_usb_autosuspend_polkit_args(&staged.file_path, &vid, &pid, lock_on)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. Laptop Battery Charge Limit, `logind` Power/Lid Policy, ZRAM & Guards
// ---------------------------------------------------------------------------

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

    let percent = read_u64_file(&bat_dir.join("capacity"))
        .map(|v| v.min(100) as u8);
    let status = read_trimmed_file(&bat_dir.join("status"));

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
        let Ok(raw) = fs::read_to_string(&path) else {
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
        {
            return Some(active.to_string());
        }
    }
    None
}

fn probe_zram_in(
    zram_conf_path: &Path,
    proc_swaps_path: &Path,
    zram0_sysfs_dir: &Path,
) -> (String, String, bool) {
    let conf_map = fs::read_to_string(zram_conf_path)
        .map(|raw| parse_ini_section_map(&raw, "zram0"))
        .unwrap_or_default();

    let disksize_bytes = read_u64_file(&zram0_sysfs_dir.join("disksize")).unwrap_or(0);
    let swaps_active = fs::read_to_string(proc_swaps_path)
        .is_ok_and(|raw| raw.lines().any(|l| l.starts_with("/dev/zram")));
    let zram_active = swaps_active || disksize_bytes > 0;

    let zram_size_expr = conf_map
        .get("zram-size")
        .cloned()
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
        .cloned()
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

/// Render `/etc/systemd/logind.conf.d/50-niridesk-power.conf`.
pub fn render_logind_power_dropin(
    power_key: PowerKeyAction,
    lid_switch: PowerKeyAction,
) -> String {
    format!(
        "# Managed by NiriDesk Studio · Power Key & Laptop Lid Policy\n\
         [Login]\n\
         HandlePowerKey={}\n\
         HandleLidSwitch={}\n",
        power_key.as_logind_value(),
        lid_switch.as_logind_value()
    )
}

/// Build validated `pkexec` argv for installing `/etc/systemd/logind.conf.d/50-niridesk-power.conf`
/// and reloading `systemd-logind` cleanly without terminating active Wayland sessions.
pub fn build_logind_power_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        LOGIND_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-logind-power".to_string(),
        staged_path.to_string_lossy().into_owned(),
        LOGIND_POWER_DROPIN_PATH.to_string(),
    ])
}

/// Apply `systemd-logind` power-key and lid-switch policies via Polkit drop-in.
pub fn apply_logind_power_policy_via_polkit(
    power_key: PowerKeyAction,
    lid_switch: PowerKeyAction,
) -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install is unavailable".into(),
        ));
    }
    let rendered = render_logind_power_dropin(power_key, lid_switch);
    validate_ini_or_conf_text(&rendered)?;
    backup_etc_file_if_readable(
        Path::new(LOGIND_POWER_DROPIN_PATH),
        "etc.logind_power_dropin",
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_logind_power_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

/// Strictly validate a Linux battery power_supply identifier (`CMB0`, `BATT`, `BAT0`, `sbs-*`, etc.).
pub fn validate_battery_name(battery_name: &str) -> Result<String, SystemOpsError> {
    let clean = battery_name.trim();
    if clean.is_empty()
        || clean.len() > 32
        || clean.starts_with('-')
        || clean.contains("..")
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid battery name '{battery_name}' (expected [A-Za-z0-9_-]{{1,32}})"
        )));
    }
    Ok(clean.to_string())
}

/// Render `/etc/tmpfiles.d/98-niridesk-battery-threshold.conf` clamping `end_percent` into `50..=100`.
///
/// Uses `w-` so machines without that battery or sysfs attribute ignore safely at boot.
pub fn render_battery_threshold_tmpfiles_conf(
    battery_name: &str,
    sysfs_attr: &str,
    end_percent: u8,
) -> Result<String, SystemOpsError> {
    let clean_bat = validate_battery_name(battery_name)?;
    if !matches!(
        sysfs_attr,
        "charge_control_end_threshold" | "charge_stop_threshold"
    ) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported battery threshold sysfs attribute '{sysfs_attr}'"
        )));
    }
    let clamped = end_percent.clamp(50, 100);
    Ok(format!(
        "# Managed by NiriDesk Studio · Laptop Battery Charge Limit\n\
         w- /sys/class/power_supply/{clean_bat}/{sysfs_attr} - - - - {clamped}\n"
    ))
}

/// Build validated `pkexec` argv for persisting and immediately applying the battery threshold.
pub fn build_battery_threshold_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        BATTERY_THRESHOLD_PKEXEC_SCRIPT.to_string(),
        "niridesk-battery-threshold".to_string(),
        staged_path.to_string_lossy().into_owned(),
        BATTERY_THRESHOLD_TMPFILES_PATH.to_string(),
    ])
}

/// Set and persist a laptop battery charge stop threshold (`50..=100%`) via sysfs + `tmpfiles.d`.
pub fn set_battery_charge_threshold_via_polkit(
    battery_name: &str,
    end_percent: u8,
) -> Result<(), SystemOpsError> {
    let clean_bat = validate_battery_name(battery_name)?;
    if !ensure_command_available("install") || !ensure_command_available("systemd-tmpfiles") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemd-tmpfiles is unavailable".into(),
        ));
    }

    let bat_dir = Path::new(POWER_SUPPLY_ROOT).join(&clean_bat);
    let sysfs_attr = if bat_dir.join("charge_control_end_threshold").exists() {
        "charge_control_end_threshold"
    } else if bat_dir.join("charge_stop_threshold").exists() {
        "charge_stop_threshold"
    } else {
        return Err(SystemOpsError::CommandFailed(format!(
            "battery '{clean_bat}' does not expose a charge threshold sysfs attribute"
        )));
    };

    let rendered = render_battery_threshold_tmpfiles_conf(&clean_bat, sysfs_attr, end_percent)?;
    backup_etc_file_if_readable(
        Path::new(BATTERY_THRESHOLD_TMPFILES_PATH),
        "etc.battery_threshold",
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_battery_threshold_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

fn validate_zram_size_expr(size_expr: &str) -> Result<String, SystemOpsError> {
    let clean = size_expr.trim();
    if clean.is_empty() || clean.len() > 64 {
        return Err(SystemOpsError::Validation(
            "zram-size must be 1..=64 characters".into(),
        ));
    }
    if let Ok(mib) = clean.parse::<u32>() {
        if !(256..=262_144).contains(&mib) {
            return Err(SystemOpsError::Validation(format!(
                "numeric zram-size '{mib}' MiB out of safe range (expected 256..=262144)"
            )));
        }
        return Ok(clean.to_string());
    }

    // Validate symbolic `ram`-based `zram-generator` arithmetic expressions strictly.
    let mut depth: i32 = 0;
    let bytes = clean.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let ch = bytes[idx] as char;
        if ch.is_ascii_alphabetic() {
            let start = idx;
            while idx < bytes.len() && (bytes[idx] as char).is_ascii_alphabetic() {
                idx += 1;
            }
            let word = &clean[start..idx];
            if !matches!(word, "ram" | "min" | "max") {
                return Err(SystemOpsError::Validation(format!(
                    "disallowed identifier '{word}' in zram-size expression"
                )));
            }
        } else if ch.is_ascii_digit()
            || matches!(ch, ' ' | '+' | '-' | '*' | '/' | ',' | '(' | ')')
        {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth -= 1;
                if depth < 0 {
                    return Err(SystemOpsError::Validation(
                        "unbalanced parentheses in zram-size expression".into(),
                    ));
                }
            }
            idx += 1;
        } else {
            return Err(SystemOpsError::Validation(format!(
                "disallowed character '{ch}' in zram-size expression"
            )));
        }
    }
    if depth != 0 || !clean.contains("ram") {
        return Err(SystemOpsError::Validation(
            "zram-size expression must have balanced parentheses and reference 'ram'".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Validate `size_expr` and `algo` (`zstd` | `lz4` | `lzo-rle`) and render
/// `/etc/systemd/zram-generator.conf`.
pub fn render_zram_generator_conf(size_expr: &str, algo: &str) -> Result<String, SystemOpsError> {
    let clean_expr = validate_zram_size_expr(size_expr)?;
    let clean_algo = algo.trim();
    if !ALLOWED_ZRAM_ALGOS.contains(&clean_algo) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported ZRAM compression algorithm '{clean_algo}' (expected zstd, lz4, or lzo-rle)"
        )));
    }
    Ok(format!(
        "# Managed by NiriDesk Studio · ZRAM Compressed Swap Generator\n\
         [zram0]\n\
         zram-size = {clean_expr}\n\
         compression-algorithm = {clean_algo}\n\
         swap-priority = 100\n\
         fs-type = swap\n"
    ))
}

/// Build validated `pkexec` argv for installing `/etc/systemd/zram-generator.conf.d/50-niridesk.conf`
/// and reloading `systemd` generators + `systemd-zram-setup@zram0.service`.
pub fn build_zram_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        ZRAM_APPLY_PKEXEC_SCRIPT.to_string(),
        "niridesk-zram-apply".to_string(),
        staged_path.to_string_lossy().into_owned(),
        ZRAM_GENERATOR_DROPIN_PATH.to_string(),
    ])
}

/// Install the isolated drop-in `/etc/systemd/zram-generator.conf.d/50-niridesk.conf`, reload
/// systemd generators, and restart `systemd-zram-setup@zram0.service` via Polkit (propagating
/// reload errors and rolling back on failure).
pub fn apply_zram_config_via_polkit(size_expr: &str, algo: &str) -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") || !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemctl is unavailable".into(),
        ));
    }
    let rendered = render_zram_generator_conf(size_expr, algo)?;
    validate_ini_or_conf_text(&rendered)?;
    backup_etc_file_if_readable(
        Path::new(ZRAM_GENERATOR_DROPIN_PATH),
        crate::system_ops::SPEC_ID_ZRAM,
    )?;
    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_zram_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

/// Convenience Polkit helper for Studio to install `/etc/udev/rules.d/65-niridesk-rgb.rules`
/// directly (scoped to ENE MS-ARGB, Maxsun USB_HID, and Razer mouse-only HID interfaces) without
/// pushing users back to a manual terminal command.
pub fn install_rgb_udev_rule() -> Result<(), SystemOpsError> {
    crate::wireless_battery::install_peripheral_udev_rules_via_polkit()
}

/// Build validated `pkexec` argv for enabling/disabling an allowlisted maintenance systemd unit.
pub fn build_maintenance_unit_polkit_args(
    unit: &str,
    enable: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean = unit.trim();
    if !ALLOWED_MAINTENANCE_UNITS.contains(&clean) {
        return Err(SystemOpsError::Validation(format!(
            "maintenance unit '{clean}' is not in the allowlist ({})",
            ALLOWED_MAINTENANCE_UNITS.join(", ")
        )));
    }
    let verb = if enable { "enable" } else { "disable" };
    Ok(vec![
        "systemctl".to_string(),
        verb.to_string(),
        "--now".to_string(),
        clean.to_string(),
    ])
}

/// Enable or disable an allowlisted system maintenance unit (`systemd-oomd.service`, `fstrim.timer`,
/// or `earlyoom.service`) via Polkit.
pub fn toggle_system_maintenance_unit_via_polkit(
    unit: &str,
    enable: bool,
) -> Result<(), SystemOpsError> {
    if !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable".into(),
        ));
    }
    let args = build_maintenance_unit_polkit_args(unit, enable)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-hw-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn probes_hwmon_matrix_filtering_invalid_temps_zero_fans_and_suspended_devices() {
        let tmp = unique_tmp_dir("hwmon");
        let hwmon_root = tmp.join("hwmon");
        fs::create_dir_all(&hwmon_root).unwrap();

        let h0 = hwmon_root.join("hwmon0");
        fs::create_dir_all(&h0).unwrap();
        fs::write(h0.join("name"), "coretemp\n").unwrap();
        fs::write(h0.join("temp1_input"), "54250\n").unwrap();
        fs::write(h0.join("temp1_label"), "Package id 0\n").unwrap();
        fs::write(h0.join("temp2_input"), "-99000\n").unwrap();
        fs::write(h0.join("temp3_input"), "155000\n").unwrap();

        let h1 = hwmon_root.join("hwmon1");
        fs::create_dir_all(h1.join("device")).unwrap();
        fs::write(h1.join("name"), "nvme\n").unwrap();
        fs::write(h1.join("device/model"), "Samsung SSD 990 PRO\n").unwrap();
        fs::write(h1.join("temp1_input"), "41000\n").unwrap();
        fs::write(h1.join("temp1_label"), "Composite\n").unwrap();

        let h2 = hwmon_root.join("hwmon2");
        fs::create_dir_all(&h2).unwrap();
        fs::write(h2.join("name"), "nct6798\n").unwrap();
        fs::write(h2.join("fan1_input"), "0\n").unwrap();
        fs::write(h2.join("fan2_input"), "1450\n").unwrap();
        fs::write(h2.join("fan2_label"), "CPU Fan\n").unwrap();

        let h3_susp = hwmon_root.join("hwmon3");
        fs::create_dir_all(h3_susp.join("device/power")).unwrap();
        fs::write(h3_susp.join("name"), "amdgpu\n").unwrap();
        fs::write(h3_susp.join("device/power/runtime_status"), "suspended\n").unwrap();
        fs::write(h3_susp.join("temp1_input"), "45000\n").unwrap();

        let readings = probe_all_hwmon_sensors_in(&hwmon_root);
        assert_eq!(readings.len(), 3);
        assert_eq!(readings[0].category, SensorCategory::Cpu);
        assert_eq!(readings[0].label, "Package id 0");
        assert!((readings[0].temp_c.unwrap() - 54.25).abs() < 0.01);

        assert_eq!(readings[1].category, SensorCategory::Storage);
        assert_eq!(readings[1].label, "Samsung SSD 990 PRO (Composite)");

        assert_eq!(readings[2].category, SensorCategory::Motherboard);
        assert_eq!(readings[2].fan_rpm, Some(1450));
        assert_eq!(readings[2].label, "CPU Fan");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn usb_peripheral_probe_skips_root_hubs_and_renders_validated_udev_rules() {
        let tmp = unique_tmp_dir("usb");
        let usb_root = tmp.join("usb");
        let rules_path = tmp.join("66-niridesk-usb-no-autosuspend.rules");
        fs::create_dir_all(&usb_root).unwrap();

        // Root hub & interface node must be skipped
        let hub = usb_root.join("usb1");
        fs::create_dir_all(hub.join("power")).unwrap();
        fs::write(hub.join("idVendor"), "1d6b\n").unwrap();
        fs::write(hub.join("idProduct"), "0002\n").unwrap();
        fs::write(hub.join("product"), "xHCI Host Controller\n").unwrap();

        let iface = usb_root.join("3-4:1.0");
        fs::create_dir_all(&iface).unwrap();

        // Real USB mouse (no manufacturer file, locked on, persisted rule)
        let mouse = usb_root.join("3-4");
        fs::create_dir_all(mouse.join("power")).unwrap();
        fs::write(mouse.join("idVendor"), "1532\n").unwrap();
        fs::write(mouse.join("idProduct"), "00C4\n").unwrap();
        fs::write(mouse.join("product"), "Razer DeathAdder V3 HyperSpeed\n").unwrap();
        fs::write(mouse.join("speed"), "12\n").unwrap();
        fs::write(mouse.join("power/control"), "on\n").unwrap();

        // Real USB DAC (auto, not persisted)
        let dac = usb_root.join("3-9");
        fs::create_dir_all(dac.join("power")).unwrap();
        fs::write(dac.join("idVendor"), "20b1\n").unwrap();
        fs::write(dac.join("idProduct"), "3008\n").unwrap();
        fs::write(dac.join("manufacturer"), "XMOS\n").unwrap();
        fs::write(dac.join("product"), "USB Audio 2.0\n").unwrap();
        fs::write(dac.join("speed"), "480\n").unwrap();
        fs::write(dac.join("power/control"), "auto\n").unwrap();

        let rules_text = render_usb_no_autosuspend_rules(&[
            ("1532".into(), "00C4".into()),
            ("bad!".into(), "1234".into()),
            ("1532".into(), "00c4".into()),
        ]);
        assert!(rules_text.contains(
            "ACTION==\"add|change\", SUBSYSTEM==\"usb\", ATTR{idVendor}==\"1532\", ATTR{idProduct}==\"00c4\", ATTR{power/control}=\"on\", ATTR{power/autosuspend}=\"-1\"\n"
        ));
        assert!(!rules_text.contains("bad!"));
        validate_ini_or_conf_text(&rules_text).unwrap();
        fs::write(&rules_path, &rules_text).unwrap();

        let list = probe_usb_peripherals_in(&usb_root, &rules_path);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].sysfs_id, "3-4");
        assert_eq!(list[0].vendor_id, "1532");
        assert_eq!(list[0].product_id, "00c4");
        assert!(list[0].autosuspend_locked_on);
        assert!(list[0].persisted_udev_rule);

        assert_eq!(list[1].sysfs_id, "3-9");
        assert_eq!(list[1].manufacturer, "XMOS");
        assert!(!list[1].autosuspend_locked_on);
        assert!(!list[1].persisted_udev_rule);

        assert!(validate_usb_hex_id("1532", "vid").is_ok());
        assert!(validate_usb_hex_id("153Z", "vid").is_err());
        assert!(validate_usb_hex_id("153", "vid").is_err());

        let staged = write_staged_polkit_file(rules_text.as_bytes()).unwrap();
        let polkit_on =
            build_usb_autosuspend_polkit_args(&staged.file_path, "20B1", "3008", true).unwrap();
        assert_eq!(polkit_on[4], staged.file_path.to_string_lossy());
        assert_eq!(polkit_on[5], USB_NO_AUTOSUSPEND_RULES_PATH);
        assert_eq!(polkit_on[6], "20b1");
        assert_eq!(polkit_on[7], "3008");
        let polkit_off =
            build_usb_autosuspend_polkit_args(&staged.file_path, "20B1", "3008", false).unwrap();
        assert!(polkit_off[2].contains("printf \"auto\""));
        assert_eq!(polkit_off[6], "20b1");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn battery_logind_zram_and_maintenance_units_probe_render_and_validate() {
        let tmp = unique_tmp_dir("power");
        let ps = tmp.join("power_supply");
        let bat = ps.join("BAT0");
        fs::create_dir_all(&bat).unwrap();
        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("capacity"), "78\n").unwrap();
        fs::write(bat.join("status"), "Not charging\n").unwrap();
        fs::write(bat.join("charge_control_end_threshold"), "80\n").unwrap();

        // Wireless mouse HID battery must not shadow primary BAT0
        let hid_bat = ps.join("hidpp_battery_0");
        fs::create_dir_all(&hid_bat).unwrap();
        fs::write(hid_bat.join("type"), "Battery\n").unwrap();
        fs::write(hid_bat.join("scope"), "Device\n").unwrap();
        fs::write(hid_bat.join("capacity"), "45\n").unwrap();

        let logind_conf = tmp.join("logind.conf");
        let logind_d = tmp.join("logind.conf.d");
        fs::create_dir_all(&logind_d).unwrap();
        fs::write(&logind_conf, "[Login]\n#HandlePowerKey=poweroff\n").unwrap();
        fs::write(
            logind_d.join("50-niridesk-power.conf"),
            render_logind_power_dropin(PowerKeyAction::Lock, PowerKeyAction::Ignore),
        )
        .unwrap();

        let zram_conf = tmp.join("zram-generator.conf");
        let zram_rendered = render_zram_generator_conf("min(ram / 2, 16384)", "zstd").unwrap();
        validate_ini_or_conf_text(&zram_rendered).unwrap();
        fs::write(&zram_conf, &zram_rendered).unwrap();

        let swaps = tmp.join("swaps");
        fs::write(&swaps, "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 16777212 0 100\n").unwrap();
        let zram0_sys = tmp.join("zram0");
        fs::create_dir_all(&zram0_sys).unwrap();
        fs::write(zram0_sys.join("disksize"), "17179869184\n").unwrap();

        let status = probe_power_hardware_status_in(
            &PowerProbePaths {
                power_supply_root: &ps,
                logind_conf_path: &logind_conf,
                logind_dropin_dir: &logind_d,
                zram_conf_path: &zram_conf,
                proc_swaps_path: &swaps,
                zram0_sysfs_dir: &zram0_sys,
            },
            true,
            true,
        );
        assert_eq!(status.battery_name.as_deref(), Some("BAT0"));
        assert_eq!(status.battery_percent, Some(78));
        assert_eq!(status.battery_status.as_deref(), Some("Not charging"));
        assert!(status.charge_threshold_supported);
        assert_eq!(status.charge_threshold_end, Some(80));
        assert_eq!(status.handle_power_key, PowerKeyAction::Lock);
        assert_eq!(status.handle_lid_switch, PowerKeyAction::Ignore);
        assert_eq!(status.zram_size_expr, "min(ram / 2, 16384)");
        assert_eq!(status.zram_algo, "zstd");
        assert!(status.zram_active);
        assert!(status.oomd_active);
        assert!(status.fstrim_timer_active);

        // Battery threshold clamping & validation
        let bat_conf =
            render_battery_threshold_tmpfiles_conf("BAT0", "charge_control_end_threshold", 30)
                .unwrap();
        assert!(bat_conf.contains("w- /sys/class/power_supply/BAT0/charge_control_end_threshold - - - - 50"));
        assert!(
            render_battery_threshold_tmpfiles_conf("../BAT0", "charge_control_end_threshold", 80)
                .is_err()
        );

        // ZRAM validation rejects arbitrary shell/code and unsupported algos
        assert!(render_zram_generator_conf("16384", "lz4").is_ok());
        assert!(render_zram_generator_conf("ram / 2", "lzo-rle").is_ok());
        assert!(render_zram_generator_conf("16384; rm -rf /", "zstd").is_err());
        assert!(render_zram_generator_conf("128", "zstd").is_err());
        assert!(render_zram_generator_conf("ram / 2", "gzip").is_err());

        // Maintenance unit allowlist check
        assert_eq!(
            build_maintenance_unit_polkit_args("systemd-oomd.service", true).unwrap(),
            vec!["systemctl", "enable", "--now", "systemd-oomd.service"]
        );
        assert_eq!(
            build_maintenance_unit_polkit_args("fstrim.timer", false).unwrap(),
            vec!["systemctl", "disable", "--now", "fstrim.timer"]
        );
        assert!(build_maintenance_unit_polkit_args("dbus.service", false).is_err());

        // Staged Polkit arg builders for logind, battery threshold, and ZRAM
        let staged_logind = write_staged_polkit_file(
            render_logind_power_dropin(PowerKeyAction::Poweroff, PowerKeyAction::Suspend)
                .as_bytes(),
        )
        .unwrap();
        let logind_args = build_logind_power_polkit_args(&staged_logind.file_path).unwrap();
        assert_eq!(logind_args.last().map(String::as_str), Some(LOGIND_POWER_DROPIN_PATH));

        let staged_bat = write_staged_polkit_file(bat_conf.as_bytes()).unwrap();
        let bat_args = build_battery_threshold_polkit_args(&staged_bat.file_path).unwrap();
        assert_eq!(
            bat_args.last().map(String::as_str),
            Some(BATTERY_THRESHOLD_TMPFILES_PATH)
        );

        let staged_zram = write_staged_polkit_file(zram_rendered.as_bytes()).unwrap();
        let zram_args = build_zram_polkit_args(&staged_zram.file_path).unwrap();
        assert_eq!(zram_args.last().map(String::as_str), Some(ZRAM_GENERATOR_DROPIN_PATH));
        assert!(
            zram_args[2].contains("systemctl restart systemd-zram-setup@zram0.service")
                && !zram_args[2].contains("restart systemd-zram-setup@zram0.service || true"),
            "zram reload errors must propagate with rollback"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn probes_live_host_hwmon_usb_and_power_readonly() {
        let sensors = probe_all_hwmon_sensors();
        for s in &sensors {
            assert!(!s.chip_name.is_empty());
            if let Some(t) = s.temp_c {
                assert!(t > -40.0 && t < 150.0);
            }
            if let Some(rpm) = s.fan_rpm {
                assert!(rpm > 0);
            }
        }

        let usbs = probe_usb_peripherals();
        for u in &usbs {
            assert_eq!(u.vendor_id.len(), 4);
            assert_eq!(u.product_id.len(), 4);
        }

        let power = probe_power_hardware_status();
        assert!(!power.handle_power_key.as_logind_value().is_empty());
        assert!(!power.handle_lid_switch.as_logind_value().is_empty());
    }
}
