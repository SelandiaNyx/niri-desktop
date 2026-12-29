//! Passive battery snapshots combine USB metadata and current
//! BlueZ/UPower service reports. No hidraw device opens, daemon configuration,
//! udev rule installation, or service activation on page loads and refreshes.

use tokio::time::timeout;

use super::sysfs_power::scan_unreported_wireless_usb;
use super::types::{
    DBUS_PROBE_TIMEOUT, MAX_BATTERY_NAME_CHARS, WirelessBatteryDevice, WirelessBatterySnapshot,
    WirelessBatterySource, WirelessChargingState, deduplicate_battery_devices,
    extract_embedded_mac, infer_bluez_device_kind, sanitize_battery_text, sort_battery_devices,
};
use super::upower_dbus::probe_upower_peripheral_batteries;
use crate::dbus_services::{BluetoothDeviceInfo, BluetoothSnapshot, BluezClient};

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
    let pct = dev.battery_percent.filter(|pct| *pct <= 100)?;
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
        level: None,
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

/// This is also called by the shell, including unattended refreshes. Commands
/// for a particular mouse belong to the confirmed device controls in Studio.
pub async fn probe_wireless_battery_snapshot(
    bt_snapshot: Option<&BluetoothSnapshot>,
) -> WirelessBatterySnapshot {
    // Linux hid-input may turn a sysfs capacity/status read into an
    // active HID query. Only the separate, confirmed per-device action
    // may access those attributes. Neither service is auto-started here.
    let ((upower_available, mut devices), bluez) = tokio::join!(
        probe_upower_peripheral_batteries(),
        probe_bluez_battery_devices(bt_snapshot)
    );
    devices.extend(bluez);
    let mut devices = deduplicate_battery_devices(devices);
    sort_battery_devices(&mut devices);
    let reported = devices.clone();
    let unreported_peripherals =
        tokio::task::spawn_blocking(move || scan_unreported_wireless_usb(&reported))
            .await
            .unwrap_or_default();

    WirelessBatterySnapshot {
        devices,
        unreported_peripherals,
        upower_available,
    }
}
