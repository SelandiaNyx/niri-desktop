//! BlueZ (`org.bluez.Battery1`) battery collector, `/etc/bluetooth/main.conf`
//! `Experimental` remediation helper, and unified `probe_wireless_battery_snapshot` orchestrator.
//!
//! Safety invariant: preserves custom `main.conf` sections/comments, backs up existing files,
//! and stages `0600` non-symlink files for `pkexec`.

use std::io;
use std::path::Path;

use tokio::time::timeout;

use crate::dbus_services::{BluetoothDeviceInfo, BluetoothSnapshot, BluezClient};
use crate::deep_kernel::{backup_etc_file_if_readable, run_pkexec_sync};
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};
use super::hidpp_razer::{probe_peripheral_udev_rule_installed, probe_razer_hidraw_devices};
use super::sysfs_power::{probe_sysfs_peripheral_batteries, scan_unreported_wireless_usb};
use super::types::{
    BLUEZ_MAIN_CONF_PATH, DBUS_PROBE_TIMEOUT, MAX_BATTERY_NAME_CHARS, WirelessBatteryDevice,
    WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState,
    deduplicate_battery_devices, extract_embedded_mac, infer_bluez_device_kind,
    sanitize_battery_text, sort_battery_devices,
};
use super::upower_dbus::probe_upower_peripheral_batteries;

const BLUEZ_EXPERIMENTAL_PKEXEC_SCRIPT: &str = "\
mode=0644; orig=\"\"; \
if [ -f /etc/bluetooth/main.conf ]; then mode=$(stat -c %a /etc/bluetooth/main.conf); orig=$(mktemp); cp -p /etc/bluetooth/main.conf \"$orig\"; fi; \
cleanup() { rm -f \"$orig\"; }; trap cleanup EXIT; \
install -Dm\"$mode\" \"$1\" /etc/bluetooth/main.conf; \
if systemctl is-active --quiet bluetooth.service; then \
  if ! systemctl restart bluetooth.service; then \
    if [ -n \"$orig\" ]; then install -Dm\"$mode\" \"$orig\" /etc/bluetooth/main.conf; else rm -f /etc/bluetooth/main.conf; fi; \
    exit 1; \
  fi; \
fi";
// Scope udevadm triggers strictly to the managed VIDs instead of triggering every hidraw/usb device.

// ---------------------------------------------------------------------------
// Source 3: BlueZ (`org.bluez.Battery1`)
// ---------------------------------------------------------------------------

/// Convert a [`BluetoothSnapshot`] into [`WirelessBatteryDevice`] entries for connected
/// Bluetooth peripherals that expose `org.bluez.Battery1` percentages.
pub fn collect_bluez_battery_devices(snapshot: &BluetoothSnapshot) -> Vec<WirelessBatteryDevice> {
    snapshot
        .devices
        .iter()
        .filter_map(bluez_device_to_battery_device)
        .collect()
}

fn bluez_device_to_battery_device(dev: &BluetoothDeviceInfo) -> Option<WirelessBatteryDevice> {
    if !dev.connected {
        return None;
    }
    let pct = dev.battery_percent?.min(100);
    let mac_address = extract_embedded_mac(&dev.address)
        .or_else(|| extract_embedded_mac(&dev.object_path))
        .or_else(|| {
            let cleaned = sanitize_battery_text(&dev.address, MAX_BATTERY_NAME_CHARS);
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned.to_ascii_uppercase())
            }
        });
    let id_suffix = if dev.address.trim().is_empty() {
        dev.object_path.as_str()
    } else {
        dev.address.trim()
    };
    let clean_name = sanitize_battery_text(&dev.name, MAX_BATTERY_NAME_CHARS);
    let name = if clean_name.is_empty() {
        "Bluetooth Device".to_string()
    } else {
        clean_name
    };

    Some(WirelessBatteryDevice {
        id: format!("bluez:{id_suffix}"),
        name,
        kind: infer_bluez_device_kind(&dev.icon, &dev.name),
        source: WirelessBatterySource::BluezBattery1,
        percent: Some(pct),
        charging_state: WirelessChargingState::Unknown,
        needs_udev_permission: false,
        dev_path: Some(dev.object_path.clone()),
        vid_pid: None,
        mac_address,
    })
}

/// Collect BlueZ `Battery1` entries from an optional caller-supplied snapshot, or connect to
/// system BlueZ within a 1.5s timeout if `None`.
pub async fn probe_bluez_battery_devices(
    bt_snapshot: Option<&BluetoothSnapshot>,
) -> Vec<WirelessBatteryDevice> {
    if let Some(snap) = bt_snapshot {
        return collect_bluez_battery_devices(snap);
    }

    let fut = async {
        let client = BluezClient::connect_system().await.ok()?;
        let snap = client.snapshot().await.ok()?;
        Some(collect_bluez_battery_devices(&snap))
    };

    timeout(DBUS_PROBE_TIMEOUT, fut)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Probe all 4 battery sources (`UPower`, `/sys/class/power_supply`, BlueZ `Battery1`, and
/// Razer `hidraw`), unreported 2.4GHz USB peripherals, and remediation config states concurrently.
pub async fn probe_wireless_battery_snapshot(
    bt_snapshot: Option<&BluetoothSnapshot>,
) -> WirelessBatterySnapshot {
    let (
        (upower_available, upower_devs),
        bluez_devs,
        (sysfs_devs, razer_devs, bluez_experimental_enabled, peripheral_udev_rule_installed),
    ) = tokio::join!(
        probe_upower_peripheral_batteries(),
        probe_bluez_battery_devices(bt_snapshot),
        async {
            tokio::task::spawn_blocking(|| {
                (
                    probe_sysfs_peripheral_batteries(),
                    probe_razer_hidraw_devices(),
                    probe_bluez_experimental(),
                    probe_peripheral_udev_rule_installed(),
                )
            })
            .await
            .unwrap_or_default()
        }
    );

    let mut combined = Vec::with_capacity(
        upower_devs.len() + sysfs_devs.len() + bluez_devs.len() + razer_devs.len(),
    );
    combined.extend(razer_devs);
    combined.extend(upower_devs);
    combined.extend(sysfs_devs);
    combined.extend(bluez_devs);

    let mut devices = deduplicate_battery_devices(combined);
    sort_battery_devices(&mut devices);

    let devices_for_usb = devices.clone();
    let unreported_peripherals =
        tokio::task::spawn_blocking(move || scan_unreported_wireless_usb(&devices_for_usb))
            .await
            .unwrap_or_default();

    WirelessBatterySnapshot {
        devices,
        unreported_peripherals,
        bluez_experimental_enabled,
        peripheral_udev_rule_installed,
        upower_available,
    }
}

// ---------------------------------------------------------------------------
// Remediation Helper 1: `/etc/bluetooth/main.conf` (`Experimental`)
// ---------------------------------------------------------------------------

fn strip_hash_comment(line: &str) -> &str {
    line.split('#').next().unwrap_or("").trim()
}

fn parse_ini_section_header(uncommented: &str) -> Option<&str> {
    if uncommented.starts_with('[') && uncommented.ends_with(']') && uncommented.len() > 2 {
        Some(uncommented[1..uncommented.len() - 1].trim())
    } else {
        None
    }
}

fn is_commented_experimental_line(raw_line: &str) -> bool {
    let trimmed = raw_line.trim_start();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return false;
    };
    let rest = after_hash.trim_start();
    let Some((lhs, _rhs)) = rest.split_once('=') else {
        return false;
    };
    lhs.trim().eq_ignore_ascii_case("Experimental")
}

fn parse_active_experimental_line(raw_line: &str) -> Option<bool> {
    let uncommented = strip_hash_comment(raw_line);
    let (lhs, rhs) = uncommented.split_once('=')?;
    if !lhs.trim().eq_ignore_ascii_case("Experimental") {
        return None;
    }
    match rhs.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Probe `Experimental = true/false` under `[General]` in a `main.conf`-formatted file.
///
/// Returns `None` if `path` does not exist (or cannot be read), `Some(true)` if an active
/// `Experimental = true` line is effective under `[General]`, and `Some(false)` otherwise.
pub fn probe_bluez_experimental_in(path: &Path) -> Option<bool> {
    let content = crate::fs_safe::read_string_bounded_strict(path, 256 * 1024, false).ok()?;
    let mut in_general = false;
    let mut enabled = false;

    for raw_line in content.lines() {
        let uncommented = strip_hash_comment(raw_line);
        if uncommented.is_empty() {
            continue;
        }
        if let Some(section) = parse_ini_section_header(uncommented) {
            in_general = section.eq_ignore_ascii_case("General");
            continue;
        }
        if in_general && let Some(val) = parse_active_experimental_line(raw_line) {
            enabled = val;
        }
    }

    Some(enabled)
}

/// Probe `/etc/bluetooth/main.conf` for active `[General] Experimental = true`.
pub fn probe_bluez_experimental() -> Option<bool> {
    probe_bluez_experimental_in(Path::new(BLUEZ_MAIN_CONF_PATH))
}

/// Losslessly update or uncomment `Experimental = true|false` under `[General]` in
/// `/etc/bluetooth/main.conf`, preserving all comments, formatting, and unrelated sections.
pub fn render_bluez_main_conf_experimental(existing: &str, enabled: bool) -> String {
    let val_str = if enabled { "true" } else { "false" };
    let target_line = format!("Experimental = {val_str}");
    let had_trailing_newline = existing.ends_with('\n');
    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();

    let mut general_header_idx: Option<usize> = None;
    let mut general_end_idx: usize = lines.len();

    for (idx, line) in lines.iter().enumerate() {
        let uncommented = strip_hash_comment(line);
        if let Some(section) = parse_ini_section_header(uncommented) {
            if general_header_idx.is_none() && section.eq_ignore_ascii_case("General") {
                general_header_idx = Some(idx);
            } else if general_header_idx.is_some() {
                general_end_idx = idx;
                break;
            }
        }
    }

    let Some(header_idx) = general_header_idx else {
        let mut out_lines = vec!["[General]".to_string(), target_line];
        if !lines.is_empty() {
            out_lines.push(String::new());
            out_lines.extend(lines);
        }
        let mut out = out_lines.join("\n");
        if had_trailing_newline || !out.is_empty() {
            out.push('\n');
        }
        return out;
    };

    let body_start = header_idx + 1;
    let mut active_indices = Vec::new();
    let mut commented_idx: Option<usize> = None;

    for (idx, line) in lines.iter().enumerate().take(general_end_idx).skip(body_start) {
        if parse_active_experimental_line(line).is_some() {
            active_indices.push(idx);
        } else if commented_idx.is_none() && is_commented_experimental_line(line) {
            commented_idx = Some(idx);
        }
    }

    if let Some(&first_active) = active_indices.first() {
        lines[first_active] = target_line;
        for &dup_idx in active_indices.iter().skip(1) {
            lines[dup_idx] = format!("#{}", lines[dup_idx].trim_start());
        }
    } else if let Some(c_idx) = commented_idx {
        lines[c_idx] = target_line;
    } else {
        let mut insert_pos = general_end_idx;
        while insert_pos > body_start && lines[insert_pos - 1].trim().is_empty() {
            insert_pos -= 1;
        }
        lines.insert(insert_pos, target_line);
    }

    let mut out = lines.join("\n");
    if (had_trailing_newline || !existing.is_empty()) && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Build validated `pkexec` argv for atomically updating `/etc/bluetooth/main.conf` and
/// restarting `bluetooth.service` when active.
pub fn build_bluez_experimental_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        BLUEZ_EXPERIMENTAL_PKEXEC_SCRIPT.to_string(),
        "niridesk-bluez-exp".to_string(),
        staged_path.to_string_lossy().into_owned(),
    ])
}

/// Losslessly toggle `[General] Experimental = true|false` in `/etc/bluetooth/main.conf`,
/// backing up the existing file under `config-backups/etc.bluetooth_main` and applying via Polkit.
pub fn set_bluez_experimental_via_polkit(enabled: bool) -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") || !ensure_command_available("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "install or systemctl is unavailable".into(),
        ));
    }

    let conf_path = Path::new(BLUEZ_MAIN_CONF_PATH);
    let existing = match crate::fs_safe::read_string_bounded_strict(conf_path, 256 * 1024, false) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(SystemOpsError::Io(err)),
    };

    let rendered = render_bluez_main_conf_experimental(&existing, enabled);
    validate_ini_or_conf_text(&rendered)?;
    backup_etc_file_if_readable(conf_path, "etc.bluetooth_main")?;

    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_bluez_experimental_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Remediation Helper 2: Universal `/etc/udev/rules.d/65-niridesk-rgb.rules`
