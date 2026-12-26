//! USB peripheral discovery and anti-autosuspend udev rule management
//! (`/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules`).
//!
//! - **What this file owns**: `UsbPeripheralInfo`, strict 4-hex VID:PID validator, udev rule
//!   parser/renderer, `probe_usb_peripherals[_in]`, and Polkit `install` + `udevadm` updater.
//! - **Explicitly does NOT touch**: `hwmon` sensors, HID RGB rules (`65-niridesk-rgb.rules`),
//!   battery thresholds, `logind`, or ZRAM.
//! - **Safety boundary**: Skips root hubs (`1d6b`) and interface nodes (`*:*`); rejects
//!   non-hex VID:PID inputs and validates staged Polkit payloads before executing `pkexec`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::deep_kernel::{
    backup_etc_file_if_readable, read_trimmed_file, run_pkexec_sync, sanitize_error_token,
    strip_bidi_and_control,
};
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};

pub const USB_NO_AUTOSUSPEND_RULES_PATH: &str =
    "/etc/udev/rules.d/66-niridesk-usb-no-autosuspend.rules";
const USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";

pub(super) const USB_LOCK_ON_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if ! (udevadm control --reload-rules && udevadm trigger --subsystem-match=usb --attr-match=idVendor=\"$3\" --attr-match=idProduct=\"$4\"); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  udevadm control --reload-rules >/dev/null 2>&1 || true; \
  exit 1; \
fi";
pub(super) const USB_LOCK_OFF_PKEXEC_SCRIPT: &str = "\
umask 077; \
orig=\"\"; \
cleanup() { if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi; }; \
trap cleanup EXIT; \
if [ -L \"$2\" ]; then echo \"refusing symlink target: $2\" >&2; exit 1; fi; \
if [ -f \"$2\" ]; then orig=$(mktemp); cp -p \"$2\" \"$orig\"; fi; \
install -Dm0644 \"$1\" \"$2\"; \
if ! (udevadm control --reload-rules && for d in /sys/bus/usb/devices/*; do if [ -f \"$d/idVendor\" ] && [ ! -L \"$d/idVendor\" ] && [ -f \"$d/idProduct\" ] && [ ! -L \"$d/idProduct\" ] && [ -w \"$d/power/control\" ] && [ ! -L \"$d/power/control\" ]; then IFS= read -r v < \"$d/idVendor\" || true; IFS= read -r p < \"$d/idProduct\" || true; if [ \"$v\" = \"$3\" ] && [ \"$p\" = \"$4\" ]; then printf \"auto\" > \"$d/power/control\"; fi; fi; done && udevadm trigger --subsystem-match=usb --attr-match=idVendor=\"$3\" --attr-match=idProduct=\"$4\"); then \
  if [ -n \"$orig\" ]; then install -Dm0644 \"$orig\" \"$2\"; else rm -f \"$2\"; fi; \
  udevadm control --reload-rules >/dev/null 2>&1 || true; \
  exit 1; \
fi";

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
    let trimmed = id.trim();
    let clean = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if clean.len() != 4 || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(SystemOpsError::Validation(format!(
            "invalid USB {field_name} '{}' (expected 4 hexadecimal characters)",
            sanitize_error_token(id, 32)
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
        if trimmed.is_empty() || trimmed.starts_with('#') || !trimmed.contains("SUBSYSTEM==\"usb\"") {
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
    let persisted_pairs =
        crate::fs_safe::read_string_bounded_strict(udev_rules_path, 256 * 1024, true)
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

        let manufacturer = read_trimmed_file(&dev_dir.join("manufacturer"))
            .map(|s| strip_bidi_and_control(&s))
            .unwrap_or_default();
        let product_name = read_trimmed_file(&dev_dir.join("product"))
            .map(|s| strip_bidi_and_control(&s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("USB {vendor_id}:{product_id}"));

        if is_usb_root_hub(&vendor_id, &manufacturer, &product_name) {
            continue;
        }

        let speed_mbps = read_trimmed_file(&dev_dir.join("speed"))
            .map(|s| strip_bidi_and_control(&s))
            .unwrap_or_default();
        let raw_power_control =
            read_trimmed_file(&dev_dir.join("power/control")).unwrap_or_else(|| "unknown".into());
        let autosuspend_locked_on = raw_power_control == "on";
        let power_control = strip_bidi_and_control(&raw_power_control);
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
    let mut pairs = match crate::fs_safe::read_string_bounded_strict(rules_path, 256 * 1024, true) {
        Ok(raw) => parse_usb_no_autosuspend_rules(&raw),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
        Err(err) => return Err(SystemOpsError::Io(err)),
    };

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
