//! Path, protocol, D-Bus, and heuristic matching constants for `wireless_battery`.
//!
//! Covers `/etc` configuration targets, sysfs roots, UPower D-Bus identifiers, Razer 90-byte
//! feature report protocol constants, and vendor/keyword tables for peripheral detection.
//! Does NOT perform filesystem, D-Bus, or `hidraw` I/O.
//! Safety invariant: immutable compile-time constants only.

use std::time::Duration;

/// Standard BlueZ daemon configuration path checked/patched for `Experimental` GATT battery support.
pub const BLUEZ_MAIN_CONF_PATH: &str = "/etc/bluetooth/main.conf";

/// Universal udev rule path granting active-seat `uaccess` ACLs to ENE ARGB, Maxsun HID, and
/// Razer (`1532:*`) wired/wireless peripherals. Must sort before `73-seat-late.rules`.
pub const PERIPHERAL_UDEV_RULES_PATH: &str = "/etc/udev/rules.d/65-niridesk-rgb.rules";

/// USB Vendor ID for Razer Inc.
pub const RAZER_VID: u16 = 0x1532;
/// Exact Razer HID Feature Report payload byte length (`90` bytes).
pub const RAZER_REPORT_LEN: usize = 90;
/// Linux `hidraw` `HIDIOCSFEATURE`/`HIDIOCGFEATURE` buffer length (`1` byte Report ID `0x00` + `90` bytes).
pub const RAZER_HIDRAW_BUF_LEN: usize = 91;
/// Universal OpenRazer transaction ID candidates tried in order across wired/wireless/dongle models.
pub const RAZER_TX_ID_CANDIDATES: [u8; 3] = [0x1F, 0x3F, 0xFF];

pub(in crate::wireless_battery) const SYSFS_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
pub(in crate::wireless_battery) const SYSFS_HIDRAW_ROOT: &str = "/sys/class/hidraw";
pub(in crate::wireless_battery) const DEV_ROOT: &str = "/dev";
pub(in crate::wireless_battery) const SYSFS_USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";

pub(in crate::wireless_battery) const UPOWER_BUS_NAME: &str = "org.freedesktop.UPower";
pub(in crate::wireless_battery) const UPOWER_MANAGER_PATH: &str = "/org/freedesktop/UPower";
pub(in crate::wireless_battery) const UPOWER_MANAGER_IFACE: &str = "org.freedesktop.UPower";
pub(in crate::wireless_battery) const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
pub(in crate::wireless_battery) const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

pub(in crate::wireless_battery) const DBUS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

pub(in crate::wireless_battery) const RAZER_CLASS_POWER: u8 = 0x07;
pub(in crate::wireless_battery) const RAZER_CMD_GET_BATTERY_LEVEL: u8 = 0x80;
pub(in crate::wireless_battery) const RAZER_CMD_GET_CHARGING_STATUS: u8 = 0x84;
pub(in crate::wireless_battery) const RAZER_STATUS_BUSY: u8 = 0x01;
pub(in crate::wireless_battery) const RAZER_STATUS_OK: u8 = 0x02;
pub(in crate::wireless_battery) const RAZER_CMD_WAIT: Duration = Duration::from_millis(35);
pub(in crate::wireless_battery) const RAZER_BUSY_RETRY_WAIT: Duration = Duration::from_millis(35);
pub(in crate::wireless_battery) const RAZER_MAX_BUSY_RETRIES: u8 = 4;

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
