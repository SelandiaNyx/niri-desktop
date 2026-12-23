//! Universal Multi-Source Wireless Peripheral Battery Engine (`wireless_battery`).
//!
//! Unifies four read-only battery sources (`UPower` D-Bus, Linux kernel `power_supply` sysfs,
//! BlueZ `org.bluez.Battery1`, and read-only Razer `hidraw` `0x1532` 90-byte feature reports),
//! unreported 2.4GHz USB receiver detection, and two safe Polkit remediation helpers
//! (`/etc/bluetooth/main.conf` `Experimental` and `/etc/udev/rules.d/65-niridesk-rgb.rules`).
//! Explicitly does NOT render GTK UI, send write/LED/DPI HID opcodes, or hardcode bus topology.

mod bluetooth_batt;
mod hidpp_razer;
mod sysfs_power;
mod types;
mod upower_dbus;

#[cfg(test)]
mod tests;

pub use bluetooth_batt::{
    build_bluez_experimental_polkit_args, collect_bluez_battery_devices, probe_bluez_battery_devices,
    probe_bluez_experimental, probe_bluez_experimental_in, probe_wireless_battery_snapshot,
    render_bluez_main_conf_experimental, set_bluez_experimental_via_polkit,
};
pub use hidpp_razer::{
    build_peripheral_udev_polkit_args, build_razer_readonly_report, has_razer_90b_feature_report,
    install_peripheral_udev_rules_via_polkit, probe_peripheral_udev_rule_installed,
    probe_peripheral_udev_rule_installed_in, probe_razer_hidraw_devices,
    probe_razer_hidraw_devices_in, razer_raw_battery_to_percent, razer_report_crc8,
    render_universal_peripheral_udev_rules, scan_razer_hidraw_candidates_in,
};
pub use sysfs_power::{
    parse_sysfs_capacity_level, parse_sysfs_charging_status, probe_sysfs_peripheral_batteries,
    probe_sysfs_peripheral_batteries_in, scan_unreported_wireless_usb,
    scan_unreported_wireless_usb_in,
};
pub use types::{
    BLUEZ_MAIN_CONF_PATH, PERIPHERAL_UDEV_RULES_PATH, RAZER_HIDRAW_BUF_LEN, RAZER_REPORT_LEN,
    RAZER_TX_ID_CANDIDATES, RAZER_VID, RazerHidrawCandidate, UnreportedWirelessPeripheral,
    WirelessBatteryDevice, WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState,
    WirelessDeviceKind, deduplicate_battery_devices, extract_embedded_mac, infer_bluez_device_kind,
    infer_device_kind_from_text, normalize_device_name, normalize_mac_key, sort_battery_devices,
};
pub use upower_dbus::{
    map_upower_charging_state, map_upower_device_kind, probe_upower_peripheral_batteries,
    upower_properties_to_device,
};
