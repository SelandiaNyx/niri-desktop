//! ACPI & USB sleep wakeup source inspector and isolated persistent udev/tmpfiles rules.
//!
//! - **What this file owns**:
//!   - [`parse_proc_acpi_wakeup`]: parses `/proc/acpi/wakeup` cleanly.
//!   - [`scan_usb_wakeup_sources_in`]: scans `/sys/bus/usb/devices/*/power/wakeup`.
//!   - [`render_usb_wakeup_udev_rules`] (`67-niridesk-usb-wakeup.rules`) and
//!     [`render_acpi_wakeup_tmpfiles`] (`98-niridesk-acpi-wakeup.conf`).
//!   - Polkit persistence + live toggle helpers.
//! - **Explicitly does NOT own**: USB autosuspend (`66-niridesk-usb-no-autosuspend.rules` in
//!   `hardware_control.rs`) or RGB rules (`65-niridesk-rgb.rules`).
//! - **Safety invariants**: Strict 4-hex VID/PID and `^[A-Z0-9]{2,6}$` ACPI device validation;
//!   skips root hubs (`1d6b`) and never touches unrelated udev/tmpfiles rules.

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::firmware_usb_trust::sanitize_single_line;
use super::{backup_existing_file, map_pkexec_err};

/// Isolated udev rule persisting disabled USB wakeup sources.
pub const USB_WAKEUP_UDEV_PATH: &str = "/etc/udev/rules.d/67-niridesk-usb-wakeup.rules";
/// Isolated tmpfiles drop-in persisting disabled ACPI wakeup devices.
pub const ACPI_WAKEUP_TMPFILES_PATH: &str = "/etc/tmpfiles.d/98-niridesk-acpi-wakeup.conf";

const MAX_PROC_ACPI_WAKEUP_BYTES: usize = 128 * 1024;
const MAX_SYSFS_ATTR_BYTES: usize = 4 * 1024;
const MAX_WAKEUP_ENTRIES: usize = 256;

const USB_WAKEUP_PKEXEC_SCRIPT: &str = "\
if [ -n \"$1\" ]; then \
  install -D -m 0644 -- \"$1\" \"$2\"; \
else \
  rm -f -- \"$2\"; \
fi; \
if [ -n \"$4\" ]; then \
  target=\"/sys/bus/usb/devices/$4/power/wakeup\"; \
  if [ -f \"$target\" ] && [ ! -L \"$target\" ] && [ -w \"$target\" ]; then \
    printf '%s\\n' \"$3\" > \"$target\" || true; \
  fi; \
fi; \
udevadm control --reload-rules || true";

const ACPI_WAKEUP_PKEXEC_SCRIPT: &str = "\
if [ -n \"$1\" ]; then \
  install -D -m 0644 -- \"$1\" \"$2\"; \
else \
  rm -f -- \"$2\"; \
fi; \
if [ -n \"$3\" ] && [ -w /proc/acpi/wakeup ]; then \
  printf '%s\\n' \"$3\" > /proc/acpi/wakeup || true; \
fi";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpiWakeupEntry {
    pub device: String,
    pub s_state: String,
    pub enabled: bool,
    pub sysfs_node: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbWakeupEntry {
    pub sys_id: String,
    pub vid: String,
    pub pid: String,
    pub label: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeupSourcesSnapshot {
    pub acpi: Vec<AcpiWakeupEntry>,
    pub usb: Vec<UsbWakeupEntry>,
}

fn is_hex4(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_pci_bdf(s: &str) -> bool {
    let Some((domain_bus_dev, func)) = s.split_once('.') else {
        return false;
    };
    let mut parts = domain_bus_dev.split(':');
    let (Some(domain), Some(bus), Some(dev), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let hex_ok = |p: &str, min: usize, max: usize| {
        (min..=max).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_hexdigit())
    };
    hex_ok(domain, 4, 8) && hex_ok(bus, 2, 2) && hex_ok(dev, 2, 2) && hex_ok(func, 1, 1)
}

fn is_valid_usb_sys_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    let Some((bus, port_chain)) = s.split_once('-') else {
        return false;
    };
    if bus.is_empty() || !bus.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !port_chain.is_empty()
        && port_chain
            .split('.')
            .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
}

fn validate_acpi_device_code(code: &str) -> Result<&str, SystemOpsError> {
    let s = code.trim();
    if !(2..=6).contains(&s.len())
        || !s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid ACPI wakeup device code: {code:?}"
        )));
    }
    Ok(s)
}

fn read_trim(path: &Path) -> String {
    // Follow `/sys/*` symlinks (`reject_symlink = false`) while keeping reads bounded.
    crate::fs_safe::read_string_bounded_strict(path, MAX_SYSFS_ATTR_BYTES, false)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn resolve_acpi_label(device: &str, sysfs_node: &str) -> String {
    if let Some(bdf) = sysfs_node.strip_prefix("pci:") {
        if !is_pci_bdf(bdf) {
            return sanitize_single_line(device, 32);
        }
        let drv_link = Path::new("/sys/bus/pci/devices").join(bdf).join("driver");
        if let Ok(target) = fs::read_link(drv_link)
            && let Some(drv) = target.file_name().and_then(|s| s.to_str())
        {
            let clean_drv = sanitize_single_line(drv, 48);
            if !clean_drv.is_empty() {
                return format!("{clean_drv} ({bdf})");
            }
        }
        return bdf.to_string();
    }
    sanitize_single_line(device, 32)
}

/// Parse `/proc/acpi/wakeup` table lines (`Device S-state Status Sysfs node`).
pub fn parse_proc_acpi_wakeup(raw: &str) -> Vec<AcpiWakeupEntry> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_WAKEUP_ENTRIES {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Device") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let device = sanitize_single_line(cols[0], 32);
        if device.is_empty() {
            continue;
        }
        let s_state = sanitize_single_line(cols[1], 16);
        let enabled = cols[2].trim_start_matches('*') == "enabled";
        let sysfs_node = sanitize_single_line(cols.get(3).copied().unwrap_or(""), 64);
        let label = sanitize_single_line(&resolve_acpi_label(&device, &sysfs_node), 96);
        out.push(AcpiWakeupEntry {
            device,
            s_state,
            enabled,
            sysfs_node,
            label,
        });
    }
    out
}

/// Zero-subprocess scan of `/sys/bus/usb/devices/*/power/wakeup` skipping root hubs.
pub fn scan_usb_wakeup_sources_in(sys_usb_root: &Path) -> Vec<UsbWakeupEntry> {
    let Ok(rd) = fs::read_dir(sys_usb_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        if out.len() >= MAX_WAKEUP_ENTRIES {
            break;
        }
        let sys_id = entry.file_name().to_string_lossy().into_owned();
        if !is_valid_usb_sys_id(&sys_id) {
            continue;
        }
        let p = entry.path();
        let wakeup_raw = read_trim(&p.join("power/wakeup"));
        if wakeup_raw != "enabled" && wakeup_raw != "disabled" {
            continue;
        }
        let vid = read_trim(&p.join("idVendor")).to_ascii_lowercase();
        let pid = read_trim(&p.join("idProduct")).to_ascii_lowercase();
        if !is_hex4(&vid) || !is_hex4(&pid) || vid == "1d6b" {
            continue;
        }
        let prod = sanitize_single_line(&read_trim(&p.join("product")), 128);
        let mfg = sanitize_single_line(&read_trim(&p.join("manufacturer")), 128);
        let label = match (mfg.is_empty(), prod.is_empty()) {
            (false, false) => sanitize_single_line(&format!("{mfg} {prod}"), 128),
            (true, false) => prod,
            (false, true) => mfg,
            (true, true) => format!("USB {vid}:{pid}"),
        };
        out.push(UsbWakeupEntry {
            sys_id,
            vid,
            pid,
            label,
            enabled: wakeup_raw == "enabled",
        });
    }
    out.sort_by(|a, b| a.sys_id.cmp(&b.sys_id));
    out
}

/// Collect live ACPI and USB wakeup sources.
pub fn probe_wakeup_sources() -> WakeupSourcesSnapshot {
    // Do not set `O_NOFOLLOW` on `/proc/*`: procfs paths may traverse symlinks.
    let acpi_raw = crate::fs_safe::read_string_bounded_strict(
        Path::new("/proc/acpi/wakeup"),
        MAX_PROC_ACPI_WAKEUP_BYTES,
        false,
    )
    .unwrap_or_default();
    WakeupSourcesSnapshot {
        acpi: parse_proc_acpi_wakeup(&acpi_raw),
        usb: scan_usb_wakeup_sources_in(Path::new("/sys/bus/usb/devices")),
    }
}

/// Render `/etc/udev/rules.d/67-niridesk-usb-wakeup.rules` with strict 4-hex validation.
pub fn render_usb_wakeup_udev_rules(
    disabled_vid_pids: &[(String, String)],
) -> Result<String, SystemOpsError> {
    let mut lines = vec![
        "# Managed by NiriDesk Studio Domain 6 — USB Wakeup Sources".to_string(),
    ];
    for (vid, pid) in disabled_vid_pids {
        let v = vid.trim().to_ascii_lowercase();
        let p = pid.trim().to_ascii_lowercase();
        if !is_hex4(&v) || !is_hex4(&p) {
            return Err(SystemOpsError::Validation(format!(
                "invalid USB VID:PID pair: {vid}:{pid}"
            )));
        }
        lines.push(format!(
            "ACTION==\"add|change\", SUBSYSTEM==\"usb\", ATTR{{idVendor}}==\"{v}\", ATTR{{idProduct}}==\"{p}\", ATTR{{power/wakeup}}=\"disabled\""
        ));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Render `/etc/tmpfiles.d/98-niridesk-acpi-wakeup.conf` with strict ACPI code validation.
pub fn render_acpi_wakeup_tmpfiles(disabled_devices: &[String]) -> Result<String, SystemOpsError> {
    let mut lines = vec![
        "# Managed by NiriDesk Studio Domain 6 — ACPI Wakeup Sources".to_string(),
    ];
    for dev in disabled_devices {
        let code = validate_acpi_device_code(dev)?;
        lines.push(format!("w- /proc/acpi/wakeup - - - - {code}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

fn parse_existing_disabled_usb(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let v = line
            .split("ATTR{idVendor}==\"")
            .nth(1)
            .and_then(|s| s.split('"').next());
        let p = line
            .split("ATTR{idProduct}==\"")
            .nth(1)
            .and_then(|s| s.split('"').next());
        if let (Some(vs), Some(ps)) = (v, p)
            && is_hex4(vs)
            && is_hex4(ps)
        {
            out.push((vs.to_ascii_lowercase(), ps.to_ascii_lowercase()));
        }
    }
    out
}

fn parse_existing_disabled_acpi(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if let Some(code) = line.trim().strip_prefix("w- /proc/acpi/wakeup - - - - ")
            && validate_acpi_device_code(code).is_ok()
        {
            out.push(code.trim().to_string());
        }
    }
    out
}

/// Toggle and persist a USB device's `power/wakeup` policy via a single Polkit prompt.
pub fn set_usb_wakeup_via_polkit(
    sys_id: &str,
    vid: &str,
    pid: &str,
    enable: bool,
) -> Result<(), SystemOpsError> {
    let v = vid.trim().to_ascii_lowercase();
    let p = pid.trim().to_ascii_lowercase();
    if !is_hex4(&v) || !is_hex4(&p) {
        return Err(SystemOpsError::Validation("invalid USB VID:PID".into()));
    }
    let rules_path = Path::new(USB_WAKEUP_UDEV_PATH);
    let mut disabled = parse_existing_disabled_usb(
        &crate::fs_safe::read_string_bounded_strict(rules_path, 256 * 1024, true)
            .unwrap_or_default(),
    );
    disabled.retain(|(ev, ep)| !(ev == &v && ep == &p));
    if !enable {
        disabled.push((v, p));
    }

    let mut staged_path: Option<std::path::PathBuf> = None;
    let stage_arg = if disabled.is_empty() {
        if rules_path.exists() {
            backup_existing_file("usb-wakeup-udev", rules_path);
        }
        String::new()
    } else {
        backup_existing_file("usb-wakeup-udev", rules_path);
        let content = render_usb_wakeup_udev_rules(&disabled)?;
        let stage_dir = crate::fs_safe::private_runtime_or_temp_dir("os-conv-stage")?;
        let sf = stage_dir.join(format!("stage-{}-usb-wakeup.rules", std::process::id()));
        crate::fs_safe::atomic_write_bytes_strict(&sf, content.as_bytes(), 0o600, true)?;
        let s = sf.to_string_lossy().into_owned();
        staged_path = Some(sf);
        s
    };

    let clean_sys_id = sys_id.trim();
    let sys_id_arg = if is_valid_usb_sys_id(clean_sys_id) {
        clean_sys_id.to_string()
    } else {
        String::new()
    };
    let val = if enable { "enabled" } else { "disabled" };

    let args = vec![
        "sh".to_string(),
        "-euc".to_string(),
        USB_WAKEUP_PKEXEC_SCRIPT.to_string(),
        "niridesk-usb-wakeup".to_string(),
        stage_arg,
        USB_WAKEUP_UDEV_PATH.to_string(),
        val.to_string(),
        sys_id_arg,
    ];
    let res = run_pkexec_sync(&args, Duration::from_secs(20), "update USB wakeup policy");
    if let Some(sf) = staged_path {
        let _ = fs::remove_file(sf);
    }
    let out = res.map_err(map_pkexec_err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(format!(
            "USB wakeup update failed: {stderr}"
        )));
    }
    Ok(())
}

/// Toggle an ACPI wakeup device in `/proc/acpi/wakeup` and persist via `98-niridesk-acpi-wakeup.conf`
/// in a single Polkit prompt.
pub fn toggle_acpi_wakeup_via_polkit(device: &str, disable_persist: bool) -> Result<(), SystemOpsError> {
    let code = validate_acpi_device_code(device)?;
    let tf_path = Path::new(ACPI_WAKEUP_TMPFILES_PATH);
    let mut disabled = parse_existing_disabled_acpi(
        &crate::fs_safe::read_string_bounded_strict(tf_path, 256 * 1024, true)
            .unwrap_or_default(),
    );
    disabled.retain(|d| d != code);
    if disable_persist {
        disabled.push(code.to_string());
    }

    let mut staged_path: Option<std::path::PathBuf> = None;
    let stage_arg = if disabled.is_empty() {
        if tf_path.exists() {
            backup_existing_file("acpi-wakeup-tmpfiles", tf_path);
        }
        String::new()
    } else {
        backup_existing_file("acpi-wakeup-tmpfiles", tf_path);
        let content = render_acpi_wakeup_tmpfiles(&disabled)?;
        let stage_dir = crate::fs_safe::private_runtime_or_temp_dir("os-conv-stage")?;
        let sf = stage_dir.join(format!("stage-{}-acpi-wakeup.conf", std::process::id()));
        crate::fs_safe::atomic_write_bytes_strict(&sf, content.as_bytes(), 0o600, true)?;
        let s = sf.to_string_lossy().into_owned();
        staged_path = Some(sf);
        s
    };

    let args = vec![
        "sh".to_string(),
        "-euc".to_string(),
        ACPI_WAKEUP_PKEXEC_SCRIPT.to_string(),
        "niridesk-acpi-wakeup".to_string(),
        stage_arg,
        ACPI_WAKEUP_TMPFILES_PATH.to_string(),
        code.to_string(),
    ];
    let res = run_pkexec_sync(&args, Duration::from_secs(20), "toggle ACPI wakeup policy");
    if let Some(sf) = staged_path {
        let _ = fs::remove_file(sf);
    }
    let out = res.map_err(map_pkexec_err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(SystemOpsError::CommandFailed(format!(
            "ACPI wakeup update failed: {stderr}"
        )));
    }
    Ok(())
}
