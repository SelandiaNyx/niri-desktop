//! Cross-source deduplication and deterministic sorting for `wireless_battery`.
//!
//! Merges duplicate telemetry entries emitted by UPower, sysfs `power_supply`, BlueZ `Battery1`,
//! and Razer `hidraw` using MAC equality, cross-source `VID:PID`, embedded path MACs, sysfs tail
//! matching, and normalized non-generic names. Prefers readable percentages and higher-fidelity
//! sources while backfilling missing metadata.
//! Does NOT perform filesystem, D-Bus, or `hidraw` I/O.
//! Safety invariant: pure deterministic helpers; distinct MACs or same-source identical models
//! are never collapsed.

use super::models::{WirelessBatteryDevice, WirelessChargingState, WirelessDeviceKind};
use super::normalize::{
    extract_embedded_mac, is_generic_device_name, normalize_device_name, normalize_mac_key,
};

fn devices_represent_same_hardware(a: &WirelessBatteryDevice, b: &WirelessBatteryDevice) -> bool {
    let mac_a = a.mac_address.as_deref().and_then(normalize_mac_key);
    let mac_b = b.mac_address.as_deref().and_then(normalize_mac_key);
    if let (Some(ma), Some(mb)) = (&mac_a, &mac_b) {
        // Two different MAC addresses are always two distinct physical peripherals.
        return ma == mb;
    }

    if let (Some(va), Some(vb)) = (&a.vid_pid, &b.vid_pid) {
        let va_low = va.trim().to_ascii_lowercase();
        let vb_low = vb.trim().to_ascii_lowercase();
        if va_low != vb_low {
            return false;
        }
        // Same VID:PID across different sources (e.g. RazerHidraw vs UPower/Sysfs) merges unless
        // both come from the same source with distinct `id`s (e.g. two identical wired/wireless mice).
        if a.source != b.source {
            return true;
        }
    }

    // Check if UPower `NativePath` / dev_path contains the other's MAC address.
    if let Some(ma) = &mac_a
        && b.dev_path
            .as_deref()
            .and_then(extract_embedded_mac)
            .and_then(|m| normalize_mac_key(&m))
            .is_some_and(|mb| &mb == ma)
    {
        return true;
    }
    if let Some(mb) = &mac_b
        && a.dev_path
            .as_deref()
            .and_then(extract_embedded_mac)
            .and_then(|m| normalize_mac_key(&m))
            .is_some_and(|ma| &ma == mb)
    {
        return true;
    }

    // Check if UPower `NativePath` references the sysfs power_supply entry directory name.
    if a.source != b.source {
        let tail_a = a
            .dev_path
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or("");
        let tail_b = b
            .dev_path
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or("");
        if !tail_a.is_empty()
            && tail_a == tail_b
            && (a.id.starts_with("upower:") || b.id.starts_with("upower:"))
        {
            return true;
        }
    }

    // Normalized model name match across sources (never collapse two entries of the same source
    // with distinct IDs, e.g. two mice of the same model plugged into different USB ports).
    if a.source != b.source {
        let na = normalize_device_name(&a.name);
        let nb = normalize_device_name(&b.name);
        if !is_generic_device_name(&na) && na == nb {
            return true;
        }
    }

    false
}

fn merge_duplicate_devices(
    existing: &mut WirelessBatteryDevice,
    incoming: WirelessBatteryDevice,
) {
    let incoming_wins = match (existing.percent.is_some(), incoming.percent.is_some()) {
        (false, true) => true,
        (true, false) => false,
        _ => incoming.source.dedup_priority() < existing.source.dedup_priority(),
    };

    if incoming_wins {
        let mut winner = incoming;
        if winner.charging_state == WirelessChargingState::Unknown
            && existing.charging_state != WirelessChargingState::Unknown
        {
            winner.charging_state = existing.charging_state;
        }
        if winner.kind == WirelessDeviceKind::Other && existing.kind != WirelessDeviceKind::Other {
            winner.kind = existing.kind;
        }
        if winner.vid_pid.is_none() {
            winner.vid_pid = existing.vid_pid.take();
        }
        if winner.mac_address.is_none() {
            winner.mac_address = existing.mac_address.take();
        }
        if winner.dev_path.is_none() {
            winner.dev_path = existing.dev_path.take();
        }
        *existing = winner;
    } else {
        if existing.charging_state == WirelessChargingState::Unknown
            && incoming.charging_state != WirelessChargingState::Unknown
        {
            existing.charging_state = incoming.charging_state;
        }
        if existing.kind == WirelessDeviceKind::Other && incoming.kind != WirelessDeviceKind::Other {
            existing.kind = incoming.kind;
        }
        if existing.vid_pid.is_none() {
            existing.vid_pid = incoming.vid_pid;
        }
        if existing.mac_address.is_none() {
            existing.mac_address = incoming.mac_address;
        }
        if existing.dev_path.is_none() {
            existing.dev_path = incoming.dev_path;
        }
    }
}

/// Deduplicate battery records across UPower, sysfs `power_supply`, BlueZ `Battery1`, and Razer
/// `hidraw`, preferring readable telemetry and higher-fidelity sources while preserving metadata.
pub fn deduplicate_battery_devices(
    devices: Vec<WirelessBatteryDevice>,
) -> Vec<WirelessBatteryDevice> {
    let mut out: Vec<WirelessBatteryDevice> = Vec::with_capacity(devices.len());
    for dev in devices {
        if let Some(existing) = out
            .iter_mut()
            .find(|cand| devices_represent_same_hardware(cand, &dev))
        {
            merge_duplicate_devices(existing, dev);
        } else {
            out.push(dev);
        }
    }
    out
}

/// Sort devices cleanly: readable devices lowest `percent` first (with `None` explicitly after
/// `Some(255)` so missing readings never collide with un-clamped values), then
/// `needs_udev_permission` devices, tie-broken alphabetically by `name` (then `id`).
pub fn sort_battery_devices(devices: &mut [WirelessBatteryDevice]) {
    devices.sort_by(|a, b| {
        a.needs_udev_permission
            .cmp(&b.needs_udev_permission)
            .then_with(|| {
                (a.percent.is_none(), a.percent.unwrap_or(0))
                    .cmp(&(b.percent.is_none(), b.percent.unwrap_or(0)))
            })
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}
