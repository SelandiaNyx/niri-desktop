//! Shared constants, data models, name/MAC normalization, and cross-source deduplication
//! for the universal multi-source wireless peripheral battery engine.
//!
//! Splits the pure, side-effect-free `wireless_battery` foundation into focused submodules:
//! - [`constants`]: sysfs/D-Bus identifiers, and matching tables.
//! - [`models`]: public serializable device/snapshot structs and enums.
//! - [`normalize`]: MAC/name normalization, uevent `VID:PID` parsing, and kind inference.
//! - [`dedup`]: cross-source deduplication, metadata backfill merging, and deterministic sorting.
//!
//! Does NOT perform D-Bus calls, sysfs scans, hidraw ioctls, or Polkit mutations.
//! Safety invariant: pure deterministic helpers with zero side effects.

mod constants;
mod dedup;
mod models;
mod normalize;

#[cfg(test)]
mod tests;

pub(super) use constants::{
    DBUS_PROBE_TIMEOUT, DBUS_PROPS_IFACE, EXCLUDED_MOTHERBOARD_VID_PIDS,
    KNOWN_WIRELESS_PERIPHERAL_VENDORS, PERIPHERAL_POWER_SUPPLY_PREFIXES, SYSFS_POWER_SUPPLY_ROOT,
    SYSFS_USB_DEVICES_ROOT, UPOWER_BUS_NAME, UPOWER_DEVICE_IFACE, UPOWER_MANAGER_IFACE,
    UPOWER_MANAGER_PATH, WIRELESS_PRODUCT_KEYWORDS,
};
pub use dedup::{deduplicate_battery_devices, sort_battery_devices};
pub use models::{
    UnreportedWirelessPeripheral, WirelessBatteryDevice, WirelessBatteryLevel,
    WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};
pub(super) use normalize::{
    MAX_BATTERY_NAME_CHARS, MAX_BATTERY_PATH_CHARS, compose_vendor_model_name,
    extract_vid_pid_from_uevent, is_bidi_format_char, is_generic_device_name,
    sanitize_battery_text,
};
pub use normalize::{
    extract_embedded_mac, infer_bluez_device_kind, infer_device_kind_from_text,
    normalize_device_name, normalize_mac_key,
};
