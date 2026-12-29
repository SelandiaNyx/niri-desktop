//! Passive battery source paths, bounded D-Bus timings and USB receiver
//! recognition hints. A matching vendor is never a command capability.

use std::time::Duration;

pub(in crate::wireless_battery) const SYSFS_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
pub(in crate::wireless_battery) const SYSFS_USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";

pub(in crate::wireless_battery) const UPOWER_BUS_NAME: &str = "org.freedesktop.UPower";
pub(in crate::wireless_battery) const UPOWER_MANAGER_PATH: &str = "/org/freedesktop/UPower";
pub(in crate::wireless_battery) const UPOWER_MANAGER_IFACE: &str = "org.freedesktop.UPower";
pub(in crate::wireless_battery) const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
pub(in crate::wireless_battery) const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

pub(in crate::wireless_battery) const DBUS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

/// Sysfs `power_supply` directory prefixes that identify peripheral batteries even when a kernel
/// driver omits `scope = Device`.
pub(in crate::wireless_battery) const PERIPHERAL_POWER_SUPPLY_PREFIXES: &[&str] = &[
    "hidpp_battery_",
    "ps-controller-battery-",
    "hid-",
    "nintendo_switch_",
    "wacom_battery_",
    "xbox",
    "dualshock",
    "dualsense",
    "corsair",
    "steelseries",
    "logitech",
];

/// USB Vendor IDs known to ship wireless 2.4GHz peripherals/dongles whose firmware frequently omits
/// standard HID Battery / UPower reporting.
pub(in crate::wireless_battery) const KNOWN_WIRELESS_PERIPHERAL_VENDORS: &[&str] = &[
    "2dc8", // 8BitDo keyboards & controllers
    "36f9", // Xiberia & C-Media wireless headsets
    "260d", // Wireless 2.4GHz game controllers
    "046d", // Logitech Unifying / Lightspeed / Bolt
    "1038", // SteelSeries wireless receivers
    "1b1c", // Corsair Slipstream / wireless receivers
    "1532", // Razer HyperSpeed / HyperPolling (if not already represented)
];

/// Product substrings indicating a 2.4GHz wireless receiver/dongle/peripheral.
pub(in crate::wireless_battery) const WIRELESS_PRODUCT_KEYWORDS: &[&str] = &[
    "wireless",
    "2.4g",
    "hyperspeed",
    "lightspeed",
    "receiver",
    "dongle",
    "retro 108",
    "s21",
    "headset",
    "controller",
];

/// Motherboard RGB / companion HID VID:PID pairs explicitly excluded from wireless detection.
pub(in crate::wireless_battery) const EXCLUDED_MOTHERBOARD_VID_PIDS: &[(&str, &str)] = &[
    ("0cf2", "7750"), // ENE MS-ARGB
    ("0416", "5021"), // Winbond / Maxsun USB_HID
];
