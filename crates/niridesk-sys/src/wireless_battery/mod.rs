//! Passive reports from running BlueZ/UPower services. Kernel power
//! supplies require an explicit, individually confirmed action. USB metadata can identify possible receivers without
//! opening hidraw nodes, transmitting commands, or modifying permissions.

mod bluetooth_batt;
mod kernel_supply;
mod sysfs_power;
mod types;
mod upower_dbus;

#[cfg(test)]
mod tests;

pub use bluetooth_batt::{
    collect_bluez_battery_devices, probe_bluez_battery_devices, probe_wireless_battery_snapshot,
};
pub use kernel_supply::{
    KernelBatteryTarget, list_kernel_battery_targets, parse_sysfs_capacity_level,
    parse_sysfs_charging_status,
};
pub use sysfs_power::{scan_unreported_wireless_usb, scan_unreported_wireless_usb_in};
pub use types::{
    UnreportedWirelessPeripheral, WirelessBatteryDevice, WirelessBatteryLevel,
    WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
    deduplicate_battery_devices, extract_embedded_mac, infer_bluez_device_kind,
    infer_device_kind_from_text, normalize_device_name, normalize_mac_key, sort_battery_devices,
};
pub use upower_dbus::{
    map_upower_charging_state, map_upower_device_kind, probe_upower_peripheral_batteries,
    upower_properties_to_device,
};
