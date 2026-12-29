//! Merge reports only with stable identity evidence, then order readings.
//! A product ID or model name is shared by every copy of a given device.
//! Ambiguous, placeholder and contradictory addresses stay separate.

use super::models::{
    WirelessBatteryDevice, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};
use super::normalize::{extract_embedded_mac, normalize_mac_key};
use std::collections::HashMap;

#[derive(PartialEq, Eq, Hash)]
enum Identity {
    Address(String),
    Supply(String),
}

fn identity(dev: &WirelessBatteryDevice) -> Option<Identity> {
    let mac = dev.mac_address.as_deref().and_then(normalize_mac_key);
    let embedded = dev
        .dev_path
        .as_deref()
        .and_then(extract_embedded_mac)
        .and_then(|raw| normalize_mac_key(&raw));
    if mac.is_some() && embedded.is_some() && mac != embedded {
        return None;
    }
    if let Some(key) = mac.or(embedded) {
        if key == "000000000000" || key.eq_ignore_ascii_case("ffffffffffff") {
            return None;
        }
        return Some(Identity::Address(key));
    }
    // UPower's NativePath may be the power_supply name itself. Only
    // match it against the exact kernel class path, never unrelated tails.
    let path = dev.dev_path.as_deref()?;
    let supply = match dev.source {
        WirelessBatterySource::SysfsPowerSupply => path.strip_prefix("/sys/class/power_supply/")?,
        WirelessBatterySource::UPower => path
            .strip_prefix("/sys/class/power_supply/")
            .unwrap_or(path),
        _ => return None,
    };
    (!supply.is_empty()
        && !supply.contains('/')
        && !supply.contains("..")
        && super::PERIPHERAL_POWER_SUPPLY_PREFIXES
            .iter()
            .any(|prefix| supply.starts_with(prefix)))
    .then(|| Identity::Supply(supply.to_owned()))
}

fn merge_duplicate_devices(existing: &mut WirelessBatteryDevice, incoming: WirelessBatteryDevice) {
    let quality = |d: &WirelessBatteryDevice| (d.percent.is_some(), d.level.is_some());
    let incoming_wins = match quality(&incoming).cmp(&quality(existing)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            incoming.source.dedup_priority() < existing.source.dedup_priority()
        }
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
        if existing.kind == WirelessDeviceKind::Other && incoming.kind != WirelessDeviceKind::Other
        {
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
    // Compute each key once to keep large device inventories linear.
    let mut seen = HashMap::<Identity, usize>::new();
    for dev in devices {
        if let Some(key) = identity(&dev) {
            if let Some(&index) = seen.get(&key) {
                merge_duplicate_devices(&mut out[index], dev);
                continue;
            }
            seen.insert(key, out.len());
        }
        out.push(dev);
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
            .then_with(|| (a.level.is_none(), a.level).cmp(&(b.level.is_none(), b.level)))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}
