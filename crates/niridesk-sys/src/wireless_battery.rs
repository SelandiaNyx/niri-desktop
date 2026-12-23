//! Universal Multi-Source Wireless Peripheral Battery Engine (`wireless_battery`).
//!
//! - **What this file owns**:
//!   1. **UPower D-Bus (`org.freedesktop.UPower`)**: Bounded 1.5s zero-spawn `zbus` probe over
//!      `/org/freedesktop/UPower` devices (skipping `DisplayDevice`, `LinePower`, absent devices,
//!      and primary laptop batteries `PowerSupply && Type == 2`).
//!   2. **Linux Kernel `power_supply` sysfs**: Testable scanner (`probe_sysfs_peripheral_batteries_in`)
//!      for peripheral battery drivers (`hidpp_battery_*`, `ps-controller-battery-*`, `hid-*`,
//!      `nintendo_switch_*`, `wacom_battery_*`, `xbox*`, `dualshock*`, `dualsense*`, `corsair*`,
//!      `steelseries*`, `logitech*`, or `scope == "Device"`), supporting both numeric `capacity`
//!      and coarse `capacity_level`.
//!   3. **BlueZ (`org.bluez.Battery1`)**: Optional `BluetoothSnapshot` ingestion or 1.5s bounded
//!      `BluezClient::connect_system()` fallback, with cross-source deduplication by normalized MAC
//!      address or normalized model name.
//!   4. **Universal Razer `hidraw` Read-Only Battery Reader (`VID == 0x1532`)**: Discovers any
//!      Razer endpoint exposing a 90-byte HID Feature Report (`95 5a b1` / 720-bit Feature item),
//!      deduplicates composite USB interfaces by parent `HID_PHYS`, verifies `R_OK | W_OK` via
//!      `libc::access` before opening, and queries **strictly read-only** `0x07/0x80`
//!      (`GET_BATTERY_LEVEL`) + `0x07/0x84` (`GET_CHARGING_STATUS`) across universal OpenRazer
//!      transaction IDs `[0x1F, 0x3F, 0xFF]`.
//!   5. **Unreported 2.4GHz Wireless Peripheral Detection**: Scans `/sys/bus/usb/devices/*` for
//!      wireless receivers/devices lacking HID/UPower battery reporting (e.g. `2dc8` 8BitDo,
//!      `36f9` Xiberia, `260d` controllers, Logitech/SteelSeries/Corsair/Razer if missed),
//!      strictly excluding hubs, `0xe0` Bluetooth adapters, webcams, storage, and motherboard ARGB.
//!   6. **Two Safe Polkit Remediation Helpers**: Lossless `/etc/bluetooth/main.conf` `[General]`
//!      `Experimental = true|false` patching + `bluetooth.service` restart, and universal
//!      `/etc/udev/rules.d/65-niridesk-rgb.rules` `uaccess` installation + `udevadm` reload.
//! - **Explicitly does NOT touch**: Never renders GTK UI, never transmits any write/set HID
//!   command (such as DPI, polling rate, or LED changes), never mutates live `/etc` or invokes
//!   `pkexec` during unit tests, and never hardcodes host USB bus topology or MAC addresses.
//! - **Fault-isolation & safety boundaries**: Every D-Bus call has a strict 1.5s timeout; missing
//!   `/dev/hidraw*` ACLs degrade to `needs_udev_permission: true` (`percent: None`) without failing
//!   other sources; Razer `hidraw` transport enforces a compile/runtime read-only opcode guard;
//!   all `/etc` writes validate syntax, back up existing files first, stage `0600` non-symlink
//!   files, and pass positional `$1` arguments to `pkexec`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

use crate::dbus_services::{BluetoothDeviceInfo, BluetoothSnapshot, BluezClient};
use crate::deep_kernel::{backup_etc_file_if_readable, read_trimmed_file, run_pkexec_sync};
use crate::hardware_control::validate_usb_hex_id;
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};

// ---------------------------------------------------------------------------
// Constants & Paths
// ---------------------------------------------------------------------------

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

const SYSFS_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
const SYSFS_HIDRAW_ROOT: &str = "/sys/class/hidraw";
const DEV_ROOT: &str = "/dev";
const SYSFS_USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";

const UPOWER_BUS_NAME: &str = "org.freedesktop.UPower";
const UPOWER_MANAGER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_MANAGER_IFACE: &str = "org.freedesktop.UPower";
const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const DBUS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

const RAZER_CLASS_POWER: u8 = 0x07;
const RAZER_CMD_GET_BATTERY_LEVEL: u8 = 0x80;
const RAZER_CMD_GET_CHARGING_STATUS: u8 = 0x84;
const RAZER_STATUS_BUSY: u8 = 0x01;
const RAZER_STATUS_OK: u8 = 0x02;
const RAZER_CMD_WAIT: Duration = Duration::from_millis(35);
const RAZER_BUSY_RETRY_WAIT: Duration = Duration::from_millis(35);
const RAZER_MAX_BUSY_RETRIES: u8 = 4;

// Linux `<linux/hidraw.h>` / `<asm-generic/ioctl.h>` encoding constants.
const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;
const HIDRAW_IOCTL_MAGIC: u8 = b'H';

// Preserve original mode and roll back `/etc/bluetooth/main.conf` if `bluetooth.service` restart fails.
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
const PERIPHERAL_UDEV_PKEXEC_SCRIPT: &str = "\
set -eu; \
install -Dm0644 \"$1\" /etc/udev/rules.d/65-niridesk-rgb.rules; \
udevadm control --reload-rules; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=0cf2 || true; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=0416 || true; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=1532 || true; \
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0cf2 || true; \
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0416 || true; \
udevadm settle --timeout=3 || true";

const UNIVERSAL_PERIPHERAL_UDEV_RULES: &str = "\
# NiriDesk · Unprivileged active-seat access (`uaccess`) for motherboard ARGB,\n\
# Maxsun USB HID, and Razer wired/wireless mice & dongles (`niridesk-rgb` & `niridesk-sys`).\n\
# Install target: /etc/udev/rules.d/65-niridesk-rgb.rules (must sort before 73-seat-late.rules for uaccess ACL)\n\
\n\
# ENE Technology, Inc. MS-ARGB (motherboard ARGB USB HID controller)\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0cf2\", ATTRS{idProduct}==\"7750\", MODE=\"0660\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{idVendor}==\"0cf2\", ATTR{idProduct}==\"7750\", MODE=\"0660\", TAG+=\"uaccess\"\n\
\n\
# Winbond Electronics Corp. / Maxsun USB_HID\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0416\", ATTRS{idProduct}==\"5021\", MODE=\"0660\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{idVendor}==\"0416\", ATTR{idProduct}==\"5021\", MODE=\"0660\", TAG+=\"uaccess\"\n\
\n\
# Razer USA, Ltd. (1532:*) mouse HID interface only (bInterfaceClass 03 / SubClass 01 / Protocol 02)\n\
# Matches modalias on the single USB interface device (ATTRS across parent+grandparent never matches).\n\
# Avoids exposing Razer keyboard/macro HID interfaces (Protocol 01) or raw usbfs to unprivileged apps.\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", SUBSYSTEMS==\"usb\", ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\", MODE=\"0660\", TAG+=\"uaccess\"\n";

/// Sysfs `power_supply` directory prefixes that identify peripheral batteries even when a kernel
/// driver omits `scope = Device`.
const PERIPHERAL_POWER_SUPPLY_PREFIXES: &[&str] = &[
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
const KNOWN_WIRELESS_PERIPHERAL_VENDORS: &[&str] = &[
    "2dc8", // 8BitDo keyboards & controllers
    "36f9", // Xiberia & C-Media wireless headsets
    "260d", // Wireless 2.4GHz game controllers
    "046d", // Logitech Unifying / Lightspeed / Bolt
    "1038", // SteelSeries wireless receivers
    "1b1c", // Corsair Slipstream / wireless receivers
    "1532", // Razer HyperSpeed / HyperPolling (if not already represented)
];

/// Product substrings indicating a 2.4GHz wireless receiver/dongle/peripheral.
const WIRELESS_PRODUCT_KEYWORDS: &[&str] = &[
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
const EXCLUDED_MOTHERBOARD_VID_PIDS: &[(&str, &str)] = &[
    ("0cf2", "7750"), // ENE MS-ARGB
    ("0416", "5021"), // Winbond / Maxsun USB_HID
];

// ---------------------------------------------------------------------------
// Public Data Model
// ---------------------------------------------------------------------------

/// Hardware category of a wireless/peripheral battery device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirelessDeviceKind {
    Mouse,
    Keyboard,
    Headset,
    Gamepad,
    Phone,
    Tablet,
    Speaker,
    Wearable,
    LaptopBattery,
    Other,
}

impl WirelessDeviceKind {
    /// Return the standard Freedesktop symbolic icon name for this device category.
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Mouse => "input-mouse-symbolic",
            Self::Keyboard => "input-keyboard-symbolic",
            Self::Headset => "audio-headset-symbolic",
            Self::Gamepad => "input-gaming-symbolic",
            Self::Phone => "phone-symbolic",
            Self::Tablet => "input-tablet-symbolic",
            Self::Speaker => "audio-speakers-symbolic",
            Self::Wearable | Self::LaptopBattery => "battery-good-symbolic",
            Self::Other => "bluetooth-active-symbolic",
        }
    }
}

/// Telemetry backend that reported a peripheral's battery state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirelessBatterySource {
    UPower,
    SysfsPowerSupply,
    BluezBattery1,
    RazerHidraw,
}

impl WirelessBatterySource {
    /// Priority rank used during cross-source deduplication (lower value = higher priority).
    const fn dedup_priority(self) -> u8 {
        match self {
            Self::RazerHidraw => 0,
            Self::UPower => 1,
            Self::SysfsPowerSupply => 2,
            Self::BluezBattery1 => 3,
        }
    }
}

/// Normalized charging / discharging state across UPower, kernel `power_supply`, and Razer HID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirelessChargingState {
    Unknown,
    Charging,
    Discharging,
    Full,
    NotCharging,
}

/// Unified battery telemetry record for a single wireless or peripheral device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessBatteryDevice {
    pub id: String,
    pub name: String,
    pub kind: WirelessDeviceKind,
    pub source: WirelessBatterySource,
    pub percent: Option<u8>,
    pub charging_state: WirelessChargingState,
    pub needs_udev_permission: bool,
    pub dev_path: Option<String>,
    pub vid_pid: Option<String>,
    pub mac_address: Option<String>,
}

/// Wireless 2.4GHz USB peripheral/dongle detected on the bus whose firmware does not report
/// battery percentage via UPower, sysfs `power_supply`, BlueZ, or Razer `hidraw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnreportedWirelessPeripheral {
    pub name: String,
    pub vid_pid: String,
    pub kind: WirelessDeviceKind,
    pub transport_hint: String,
}

/// Full multi-source snapshot returned to `niridesk-studio` / `niridesk-shell` / `niridesk-ctl`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessBatterySnapshot {
    pub devices: Vec<WirelessBatteryDevice>,
    pub unreported_peripherals: Vec<UnreportedWirelessPeripheral>,
    pub bluez_experimental_enabled: Option<bool>,
    pub peripheral_udev_rule_installed: bool,
    pub upower_available: bool,
}

/// Discovered Razer (`1532:*`) 90-byte Feature Report `hidraw` control endpoint candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RazerHidrawCandidate {
    pub hidraw_name: String,
    pub dev_path: PathBuf,
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub vid_pid: String,
    pub phys_group: String,
    pub needs_udev_permission: bool,
}

// ---------------------------------------------------------------------------
// Shared Normalization & Device Classification Helpers
// ---------------------------------------------------------------------------

/// Normalize a Bluetooth or HID MAC address into uppercase 12-hex digits (e.g. `"AABBCCDDEEFF"`)
/// for cross-source deduplication. Returns `None` if the input is not a 12-hex MAC address so
/// arbitrary non-MAC serial numbers cannot collide.
pub fn normalize_mac_key(raw: &str) -> Option<String> {
    let stripped: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '_'))
        .collect();
    if stripped.len() == 12 && stripped.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(stripped.to_ascii_uppercase())
    } else {
        None
    }
}

/// Format a 12-hex MAC key cleanly as colon-separated uppercase (`AA:BB:CC:DD:EE:FF`).
fn format_mac_colon_upper(hex12: &str) -> String {
    let mut out = String::with_capacity(17);
    for (idx, chunk) in hex12.as_bytes().chunks(2).enumerate() {
        if idx > 0 {
            out.push(':');
        }
        if let Ok(s) = std::str::from_utf8(chunk) {
            out.push_str(s);
        }
    }
    out
}

/// Extract the first valid 12-hex MAC address embedded inside strings such as
/// `/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF`, `hid-aa:bb:cc:dd:ee:ff-battery`, or `ps-controller-battery-11:22:33:44:55:66`.
pub fn extract_embedded_mac(text: &str) -> Option<String> {
    if let Some(direct) = normalize_mac_key(text) {
        return Some(format_mac_colon_upper(&direct));
    }
    let bytes = text.as_bytes();
    // Scan raw ASCII byte windows (never slice `&str` at arbitrary offsets — prevents UTF-8 panics).
    if bytes.len() >= 17 {
        for start in 0..=bytes.len() - 17 {
            let win = &bytes[start..start + 17];
            let sep = win[2];
            if !matches!(sep, b':' | b'-' | b'_') {
                continue;
            }
            let valid = (0..6).all(|idx| {
                let off = idx * 3;
                win[off].is_ascii_hexdigit()
                    && win[off + 1].is_ascii_hexdigit()
                    && (idx == 5 || win[off + 2] == sep)
            });
            if valid
                && let Ok(ascii_slice) = std::str::from_utf8(win)
                && let Some(hex12) = normalize_mac_key(ascii_slice)
            {
                return Some(format_mac_colon_upper(&hex12));
            }
        }
    }
    None
}

/// Normalize a device model/product name for cross-source deduplication (lowercase ASCII/Unicode
/// alphanumerics joined by single spaces, stripping punctuation/separators).
pub fn normalize_device_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_space = true;
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn is_generic_device_name(norm: &str) -> bool {
    norm.len() < 4
        || matches!(
            norm,
            "mouse"
                | "keyboard"
                | "headset"
                | "headphones"
                | "gamepad"
                | "controller"
                | "wireless device"
                | "bluetooth device"
                | "battery"
                | "device"
        )
}

/// Combine optional vendor and model names without repeating the vendor prefix (for example,
/// `vendor = "8BitDo"` + `model = "8BitDo Retro 108 Keyboard"` -> `"8BitDo Retro 108 Keyboard"`).
fn compose_vendor_model_name(
    vendor: &str,
    model: &str,
    fallback_primary: &str,
    fallback_secondary: &str,
) -> String {
    let v = vendor.trim();
    let m = model.trim();
    match (v.is_empty(), m.is_empty()) {
        (false, false) => {
            let v_low = v.to_ascii_lowercase();
            let m_low = m.to_ascii_lowercase();
            if m_low.starts_with(&v_low) || m_low.contains(&v_low) {
                m.to_string()
            } else {
                format!("{v} {m}")
            }
        }
        (true, false) => m.to_string(),
        (false, true) => v.to_string(),
        (true, true) => {
            let p = fallback_primary.trim();
            if !p.is_empty() {
                p.to_string()
            } else {
                let s = fallback_secondary.trim();
                if s.is_empty() {
                    "Wireless Device".to_string()
                } else {
                    s.to_string()
                }
            }
        }
    }
}

/// Infer a [`WirelessDeviceKind`] from product/driver/sysfs text across mice, keyboards, headsets,
/// gamepads, styluses/tablets, speakers, phones, and wearables.
pub fn infer_device_kind_from_text(text: &str) -> WirelessDeviceKind {
    let lower = text.to_ascii_lowercase();
    if lower.contains("keyboard")
        || lower.contains("keychron")
        || lower.contains("retro 108")
        || lower.contains("blackwidow")
        || lower.contains("huntsman")
        || lower.contains("deathstalker")
        || lower.contains("hhkb")
        || lower.contains("mx keys")
        || lower.contains("numpad")
    {
        WirelessDeviceKind::Keyboard
    } else if lower.contains("mouse")
        || lower.contains("deathadder")
        || lower.contains("viper")
        || lower.contains("basilisk")
        || lower.contains("orochi")
        || lower.contains("naga")
        || lower.contains("hyperpolling")
        || lower.contains("mx master")
        || lower.contains("mx anywhere")
        || lower.contains("superlight")
        || lower.contains("aerox")
        || lower.contains("touchpad")
    {
        WirelessDeviceKind::Mouse
    } else if lower.contains("headset")
        || lower.contains("headphone")
        || lower.contains("earbud")
        || lower.contains("airpods")
        || lower.contains("s21")
        || lower.contains("arctis")
        || lower.contains("blackshark")
        || lower.contains("barracuda")
        || lower.contains("kraken")
        || lower.contains("wh-1000")
        || lower.contains("wf-1000")
        || lower.contains("cloud")
        || lower.contains("xiberia")
    {
        WirelessDeviceKind::Headset
    } else if lower.contains("gamepad")
        || lower.contains("controller")
        || lower.contains("joystick")
        || lower.contains("ps-controller")
        || lower.contains("dualsense")
        || lower.contains("dualshock")
        || lower.contains("xbox")
        || lower.contains("nintendo_switch")
        || lower.contains("joy-con")
        || lower.contains("8bitdo")
    {
        WirelessDeviceKind::Gamepad
    } else if lower.contains("wacom")
        || lower.contains("stylus")
        || lower.contains("tablet")
        || lower.contains("pencil")
    {
        WirelessDeviceKind::Tablet
    } else if lower.contains("speaker") || lower.contains("soundbar") || lower.contains("soundlink")
    {
        WirelessDeviceKind::Speaker
    } else if lower.contains("watch") || lower.contains("wearable") || lower.contains("fitness") {
        WirelessDeviceKind::Wearable
    } else if lower.contains("phone") || lower.contains("iphone") || lower.contains("pixel") {
        WirelessDeviceKind::Phone
    } else {
        WirelessDeviceKind::Other
    }
}

/// Infer [`WirelessDeviceKind`] for a BlueZ device using both its Freedesktop `Icon` name and model name.
pub fn infer_bluez_device_kind(icon: &str, name: &str) -> WirelessDeviceKind {
    let icon_low = icon.trim().to_ascii_lowercase();
    if icon_low.contains("mouse") {
        WirelessDeviceKind::Mouse
    } else if icon_low.contains("keyboard") {
        WirelessDeviceKind::Keyboard
    } else if icon_low.contains("headset") || icon_low.contains("headphone") {
        WirelessDeviceKind::Headset
    } else if icon_low.contains("gaming") || icon_low.contains("joystick") {
        WirelessDeviceKind::Gamepad
    } else if icon_low.contains("tablet") {
        WirelessDeviceKind::Tablet
    } else if icon_low.contains("speaker") || icon_low.contains("audio-card") {
        WirelessDeviceKind::Speaker
    } else if icon_low.contains("phone") {
        WirelessDeviceKind::Phone
    } else {
        infer_device_kind_from_text(name)
    }
}

/// Extract normalized `vvvv:pppp` from `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` or `PRODUCT=bus/vid/pid/ver`.
fn extract_vid_pid_from_uevent(uevent_text: &str) -> Option<String> {
    for line in uevent_text.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("HID_ID=") {
            let mut parts = val.split(':');
            let _bus = parts.next()?;
            let vid = u32::from_str_radix(parts.next()?, 16).ok()?;
            let pid = u32::from_str_radix(parts.next()?, 16).ok()?;
            return Some(format!("{:04x}:{:04x}", vid as u16, pid as u16));
        }
        if let Some(val) = line.strip_prefix("PRODUCT=") {
            let mut parts = val.split('/');
            let _bus = parts.next()?;
            let vid = u32::from_str_radix(parts.next()?, 16).ok()?;
            let pid = u32::from_str_radix(parts.next()?, 16).ok()?;
            return Some(format!("{:04x}:{:04x}", vid as u16, pid as u16));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Source 1: UPower D-Bus (`org.freedesktop.UPower`)
// ---------------------------------------------------------------------------

/// Map `org.freedesktop.UPower.Device.Type` (`UpDeviceKind`) to [`WirelessDeviceKind`].
///
/// Verified UPower enum values:
/// `2=Battery, 3=Ups, 4=Monitor, 5=Mouse, 6=Keyboard, 7=Pda, 8=Phone, 9=MediaPlayer, 10=Tablet,`
/// `11=Computer, 12=GamingInput, 13=Pen, 14=Touchpad, 15=Modem, 16=Network, 17=Headset,`
/// `18=Speakers, 19=Headphones, 20=Video, 21=OtherAudio, 22=RemoteControl, 23=Printer,`
/// `24=Scanner, 25=Camera, 26=Wearing, 27=Toy, 28=BluetoothGeneric`.
pub const fn map_upower_device_kind(up_type: u32) -> WirelessDeviceKind {
    match up_type {
        2 => WirelessDeviceKind::LaptopBattery,
        5 | 14 => WirelessDeviceKind::Mouse,
        6 => WirelessDeviceKind::Keyboard,
        7 | 8 => WirelessDeviceKind::Phone,
        10 | 13 => WirelessDeviceKind::Tablet,
        12 => WirelessDeviceKind::Gamepad,
        17 | 19 | 21 => WirelessDeviceKind::Headset,
        18 => WirelessDeviceKind::Speaker,
        26 => WirelessDeviceKind::Wearable,
        _ => WirelessDeviceKind::Other,
    }
}

/// Map `org.freedesktop.UPower.Device.State` (`UpDeviceState`) to [`WirelessChargingState`].
///
/// `1=Charging, 2=Discharging, 3=Empty(Discharging), 4=FullyCharged(Full),`
/// `5=PendingCharge(NotCharging), 6=PendingDischarge(Discharging)`.
pub const fn map_upower_charging_state(state: u32) -> WirelessChargingState {
    match state {
        1 => WirelessChargingState::Charging,
        2 | 3 | 6 => WirelessChargingState::Discharging,
        4 => WirelessChargingState::Full,
        5 => WirelessChargingState::NotCharging,
        _ => WirelessChargingState::Unknown,
    }
}

fn map_upower_battery_level_fallback(level: u32) -> Option<u8> {
    match level {
        3 => Some(20),  // Low
        4 => Some(5),   // Critical
        5 => Some(50),  // Normal
        6 => Some(75),  // High
        7 => Some(100), // Full
        _ => None,
    }
}

fn variant_str(props: &HashMap<String, OwnedVariant>, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| {
            <&str>::try_from(v)
                .map(ToOwned::to_owned)
                .ok()
                .or_else(|| String::try_from(v.clone()).ok())
        })
        .unwrap_or_default()
}

fn variant_bool(props: &HashMap<String, OwnedVariant>, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn variant_u32(props: &HashMap<String, OwnedVariant>, key: &str) -> u32 {
    props
        .get(key)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

fn variant_f64(props: &HashMap<String, OwnedVariant>, key: &str) -> Option<f64> {
    props.get(key).and_then(|v| f64::try_from(v).ok())
}

/// Convert raw UPower `org.freedesktop.UPower.Device` property values into a [`WirelessBatteryDevice`],
/// returning `None` for non-present devices, `LinePower` (`Type == 1`), or primary laptop batteries
/// (`PowerSupply == true && Type == 2`).
#[allow(clippy::too_many_arguments)]
pub fn upower_properties_to_device(
    object_path: &str,
    up_type: u32,
    is_present: bool,
    power_supply: bool,
    model: &str,
    vendor: &str,
    percentage: Option<f64>,
    state: u32,
    native_path: &str,
    serial: &str,
    battery_level: u32,
) -> Option<WirelessBatteryDevice> {
    if object_path.ends_with("/DisplayDevice") {
        return None;
    }
    // Skip Line Power (`Type == 1`), absent devices, and primary laptop batteries (`PowerSupply && Type == 2`).
    if !is_present || up_type == 1 || (power_supply && up_type == 2) {
        return None;
    }

    let path_tail = object_path.rsplit('/').next().unwrap_or(object_path);
    let name = compose_vendor_model_name(vendor, model, native_path, path_tail);
    let mut kind = map_upower_device_kind(up_type);
    if matches!(
        kind,
        WirelessDeviceKind::Other | WirelessDeviceKind::LaptopBattery
    ) {
        let inferred = infer_device_kind_from_text(&format!("{vendor} {model} {native_path}"));
        if inferred != WirelessDeviceKind::Other {
            kind = inferred;
        }
    }

    let percent = match percentage {
        Some(pct) if pct.is_finite() => {
            if pct <= 0.0 && state != 3 {
                map_upower_battery_level_fallback(battery_level)
                    .or_else(|| Some(pct.round().clamp(0.0, 100.0) as u8))
            } else {
                Some(pct.round().clamp(0.0, 100.0) as u8)
            }
        }
        _ => map_upower_battery_level_fallback(battery_level),
    };

    let mac_address = extract_embedded_mac(serial).or_else(|| extract_embedded_mac(native_path));
    let dev_path = if native_path.trim().is_empty() {
        None
    } else {
        Some(native_path.trim().to_string())
    };

    Some(WirelessBatteryDevice {
        id: format!("upower:{object_path}"),
        name,
        kind,
        source: WirelessBatterySource::UPower,
        percent,
        charging_state: map_upower_charging_state(state),
        needs_udev_permission: false,
        dev_path,
        vid_pid: None,
        mac_address,
    })
}

/// Probe peripheral batteries from `org.freedesktop.UPower` over the system D-Bus with a strict
/// 1.5s timeout and zero subprocess spawns. Returns `(upower_available, devices)`.
pub async fn probe_upower_peripheral_batteries() -> (bool, Vec<WirelessBatteryDevice>) {
    let fut = async {
        let conn = Connection::system().await.ok()?;
        let mgr = Proxy::new(
            &conn,
            UPOWER_BUS_NAME,
            UPOWER_MANAGER_PATH,
            UPOWER_MANAGER_IFACE,
        )
        .await
        .ok()?;
        let paths: Vec<OwnedObjectPath> = mgr.call("EnumerateDevices", &()).await.ok()?;

        let mut devices = Vec::new();
        for obj_path in paths {
            let path_str = obj_path.as_str();
            if path_str.ends_with("/DisplayDevice") {
                continue;
            }
            let Ok(props_proxy) =
                Proxy::new(&conn, UPOWER_BUS_NAME, path_str, DBUS_PROPS_IFACE).await
            else {
                continue;
            };
            let Ok(props) = props_proxy
                .call::<_, _, HashMap<String, OwnedVariant>>("GetAll", &(UPOWER_DEVICE_IFACE,))
                .await
            else {
                continue;
            };

            let up_type = variant_u32(&props, "Type");
            let is_present = variant_bool(&props, "IsPresent");
            let power_supply = variant_bool(&props, "PowerSupply");
            let model = variant_str(&props, "Model");
            let vendor = variant_str(&props, "Vendor");
            let percentage = variant_f64(&props, "Percentage");
            let state = variant_u32(&props, "State");
            let native_path = variant_str(&props, "NativePath");
            let serial = variant_str(&props, "Serial");
            let battery_level = variant_u32(&props, "BatteryLevel");

            if let Some(dev) = upower_properties_to_device(
                path_str,
                up_type,
                is_present,
                power_supply,
                &model,
                &vendor,
                percentage,
                state,
                &native_path,
                &serial,
                battery_level,
            ) {
                devices.push(dev);
            }
        }

        Some(devices)
    };

    match timeout(DBUS_PROBE_TIMEOUT, fut).await {
        Ok(Some(devices)) => (true, devices),
        _ => (false, Vec::new()),
    }
}

// ---------------------------------------------------------------------------
// Source 2: Linux Kernel `/sys/class/power_supply/*`
// ---------------------------------------------------------------------------

/// Map Linux kernel `power_supply/*/capacity_level` strings to coarse battery percentages.
pub fn parse_sysfs_capacity_level(level: &str) -> Option<u8> {
    match level.trim().to_ascii_lowercase().as_str() {
        "full" => Some(100),
        "high" => Some(75),
        "normal" => Some(50),
        "low" => Some(20),
        "critical" => Some(5),
        _ => None,
    }
}

/// Map Linux kernel `power_supply/*/status` strings to [`WirelessChargingState`].
pub fn parse_sysfs_charging_status(status: &str) -> WirelessChargingState {
    match status.trim().to_ascii_lowercase().as_str() {
        "charging" => WirelessChargingState::Charging,
        "discharging" => WirelessChargingState::Discharging,
        "full" => WirelessChargingState::Full,
        "not charging" | "not_charging" | "notcharging" => WirelessChargingState::NotCharging,
        _ => WirelessChargingState::Unknown,
    }
}

fn is_known_peripheral_power_supply_name(entry_name: &str) -> bool {
    let lower = entry_name.to_ascii_lowercase();
    PERIPHERAL_POWER_SUPPLY_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// Probe peripheral batteries under a `/sys/class/power_supply` root directory.
///
/// Filters to `type == "Battery"` entries that either report `scope == "Device"` or match a
/// well-known HID/peripheral kernel power-supply prefix (`hidpp_battery_*`, `ps-controller-battery-*`,
/// `hid-*`, `nintendo_switch_*`, `wacom_battery_*`, `xbox*`, `dualshock*`, `dualsense*`,
/// `corsair*`, `steelseries*`, `logitech*`), keeping primary laptop `BAT*` supplies excluded.
pub fn probe_sysfs_peripheral_batteries_in(root: &Path) -> Vec<WirelessBatteryDevice> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (entry_name, dir) in dirs {
        let Some(supply_type) = read_trimmed_file(&dir.join("type")) else {
            continue;
        };
        if !supply_type.eq_ignore_ascii_case("Battery") {
            continue;
        }
        if read_trimmed_file(&dir.join("present")).as_deref() == Some("0") {
            continue;
        }

        let scope = read_trimmed_file(&dir.join("scope"));
        let is_device_scope = scope
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("Device"));
        if !is_device_scope && !is_known_peripheral_power_supply_name(&entry_name) {
            continue;
        }

        let percent = read_trimmed_file(&dir.join("capacity"))
            .and_then(|s| s.parse::<u16>().ok())
            .map(|v| v.min(100) as u8)
            .or_else(|| {
                read_trimmed_file(&dir.join("capacity_level"))
                    .and_then(|lvl| parse_sysfs_capacity_level(&lvl))
            });

        let charging_state = read_trimmed_file(&dir.join("status"))
            .map(|s| parse_sysfs_charging_status(&s))
            .unwrap_or(WirelessChargingState::Unknown);

        let manufacturer = read_trimmed_file(&dir.join("manufacturer")).unwrap_or_default();
        let model_name = read_trimmed_file(&dir.join("model_name")).unwrap_or_default();
        let serial_number = read_trimmed_file(&dir.join("serial_number")).unwrap_or_default();

        let uevent_text = fs::read_to_string(dir.join("device/uevent")).unwrap_or_default();
        let vid_pid = extract_vid_pid_from_uevent(&uevent_text);
        let mac_address = extract_embedded_mac(&serial_number)
            .or_else(|| extract_embedded_mac(&entry_name))
            .or_else(|| {
                uevent_text
                    .lines()
                    .find_map(|l| l.strip_prefix("HID_UNIQ="))
                    .and_then(extract_embedded_mac)
            });

        let name = compose_vendor_model_name(&manufacturer, &model_name, &entry_name, &entry_name);
        let kind = infer_device_kind_from_text(&format!("{entry_name} {name}"));

        out.push(WirelessBatteryDevice {
            id: format!("sysfs:{entry_name}"),
            name,
            kind,
            source: WirelessBatterySource::SysfsPowerSupply,
            percent,
            charging_state,
            needs_udev_permission: false,
            dev_path: Some(dir.to_string_lossy().into_owned()),
            vid_pid,
            mac_address,
        });
    }

    out
}

/// Probe live kernel peripheral batteries under `/sys/class/power_supply`.
pub fn probe_sysfs_peripheral_batteries() -> Vec<WirelessBatteryDevice> {
    probe_sysfs_peripheral_batteries_in(Path::new(SYSFS_POWER_SUPPLY_ROOT))
}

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
            let trimmed = dev.address.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_ascii_uppercase())
            }
        });
    let id_suffix = if dev.address.trim().is_empty() {
        dev.object_path.as_str()
    } else {
        dev.address.trim()
    };

    Some(WirelessBatteryDevice {
        id: format!("bluez:{id_suffix}"),
        name: dev.name.clone(),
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

// ---------------------------------------------------------------------------
// Source 4: Universal Razer `hidraw` Read-Only Battery Reader (`VID == 0x1532`)
// ---------------------------------------------------------------------------

const fn linux_ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::Ioctl {
    let raw = (dir << IOC_DIRSHIFT)
        | ((ty as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | (((size as u32) & ((1 << IOC_SIZEBITS) - 1)) << IOC_SIZESHIFT);
    raw as libc::Ioctl
}

const fn hidiocsfeature(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x06, len)
}

const fn hidiocgfeature(len: usize) -> libc::Ioctl {
    linux_ioc(IOC_WRITE | IOC_READ, HIDRAW_IOCTL_MAGIC, 0x07, len)
}

/// Convert Razer's 0..=255 sensor byte from `0x07/0x80` to rounded `0..=100` percent.
pub const fn razer_raw_battery_to_percent(raw: u8) -> u8 {
    let pct = (raw as u16 * 100 + 127) / 255;
    if pct > 100 { 100 } else { pct as u8 }
}

/// Compute the Razer XOR CRC-8 checksum over bytes `2..88` of a 90-byte Razer Feature Report.
pub fn razer_report_crc8(report: &[u8; RAZER_REPORT_LEN]) -> u8 {
    report[2..88].iter().fold(0u8, |acc, &b| acc ^ b)
}

/// Build a **strictly read-only** 90-byte Razer Power command (`0x07/0x80` or `0x07/0x84`).
///
/// Safety invariant: bit 7 of `command_id` MUST be set (`>= 0x80`) and only read opcodes
/// `RAZER_CMD_GET_BATTERY_LEVEL` (`0x80`) or `RAZER_CMD_GET_CHARGING_STATUS` (`0x84`) are valid.
pub fn build_razer_readonly_report(tx_id: u8, command_id: u8) -> [u8; RAZER_REPORT_LEN] {
    assert!(
        command_id == RAZER_CMD_GET_BATTERY_LEVEL || command_id == RAZER_CMD_GET_CHARGING_STATUS,
        "refusing non-read-only Razer HID opcode 0x{command_id:02x}"
    );
    let mut report = [0u8; RAZER_REPORT_LEN];
    report[0] = 0x00; // status = New Command
    report[1] = tx_id;
    report[2] = 0x00; // remaining_packets hi
    report[3] = 0x00; // remaining_packets lo
    report[4] = 0x00; // protocol_type
    report[5] = 0x02; // data_size
    report[6] = RAZER_CLASS_POWER;
    report[7] = command_id;
    report[88] = razer_report_crc8(&report);
    report[89] = 0x00;
    report
}

/// Return `true` if a raw USB HID 1.11 Report Descriptor contains a 90-byte Feature Report
/// (`720` Feature bits under a single Report ID, or explicit `95 5a b1` sequence).
pub fn has_razer_90b_feature_report(desc: &[u8]) -> bool {
    if desc.windows(3).any(|w| w == [0x95, 0x5a, 0xb1]) {
        return true;
    }

    let mut report_size: u32 = 0;
    let mut report_count: u32 = 0;
    let mut report_id: u8 = 0;
    let mut stack: Vec<(u32, u32, u8)> = Vec::new();
    let mut feature_bits_by_id: BTreeMap<u8, u32> = BTreeMap::new();

    let mut i = 0usize;
    while i < desc.len() {
        let prefix = desc[i];
        i += 1;
        if prefix == 0xFE {
            if i + 2 > desc.len() {
                break;
            }
            let data_size = desc[i] as usize;
            i += 2;
            if i + data_size > desc.len() {
                break;
            }
            i += data_size;
            continue;
        }

        let data_len = match prefix & 0x03 {
            0 => 0usize,
            1 => 1usize,
            2 => 2usize,
            _ => 4usize,
        };
        if i + data_len > desc.len() {
            break;
        }
        let mut uval = 0u32;
        for (idx, &b) in desc[i..i + data_len].iter().enumerate() {
            uval |= u32::from(b) << (idx * 8);
        }
        i += data_len;

        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;
        match item_type {
            // Main Feature item (0xB0..=0xB3, typically 0xB1 or 0xB2)
            0 if item_tag == 0xB => {
                let bits = report_size.saturating_mul(report_count);
                let total = feature_bits_by_id.entry(report_id).or_default();
                *total = total.saturating_add(bits);
                if *total == (RAZER_REPORT_LEN as u32) * 8 {
                    return true;
                }
            }
            // Global items
            1 => match item_tag {
                0x7 => report_size = uval,
                0x8 => report_id = (uval & 0xFF) as u8,
                0x9 => report_count = uval,
                0xA => stack.push((report_size, report_count, report_id)),
                0xB => {
                    if let Some((rs, rc, rid)) = stack.pop() {
                        report_size = rs;
                        report_count = rc;
                        report_id = rid;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    feature_bits_by_id
        .values()
        .any(|&bits| bits == (RAZER_REPORT_LEN as u32) * 8)
}

fn parse_hid_id_vid_pid(uevent_text: &str) -> Option<(u16, u16)> {
    for line in uevent_text.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("HID_ID=") {
            let mut parts = val.split(':');
            let _bus = parts.next()?;
            let vid = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
            let pid = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
            return Some((vid, pid));
        }
    }
    None
}

fn parse_uevent_field(uevent_text: &str, key: &str) -> Option<String> {
    uevent_text.lines().find_map(|line| {
        let trimmed = line.trim();
        let val = trimmed.strip_prefix(key)?.strip_prefix('=')?;
        let cleaned = val.trim();
        if cleaned.is_empty() {
            None
        } else {
            Some(cleaned.to_string())
        }
    })
}

fn is_path_readable_writable(path: &Path) -> bool {
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `cpath` is a NUL-terminated path passed to POSIX `access(2)` checking `R_OK | W_OK`
    // against the active user's effective/real credentials and systemd-logind `uaccess` ACLs.
    unsafe { libc::access(cpath.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

/// Scan `/sys/class/hidraw/hidraw*` (or a test root) for Razer (`VID == 0x1532`) endpoints
/// exposing a 90-byte Feature Report, deduplicated once per physical USB device.
pub fn scan_razer_hidraw_candidates_in(
    sysfs_root: &Path,
    dev_root: &Path,
) -> Vec<RazerHidrawCandidate> {
    let Ok(entries) = fs::read_dir(sysfs_root) else {
        return Vec::new();
    };

    let mut nodes: Vec<(u32, String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !name.starts_with("hidraw") {
                return None;
            }
            let num = name
                .strip_prefix("hidraw")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(u32::MAX);
            Some((num, name, e.path()))
        })
        .collect();
    nodes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut seen_phys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut candidates = Vec::new();

    for (_, hidraw_name, sysfs_dir) in nodes {
        let device_dir = sysfs_dir.join("device");
        let Ok(uevent_text) = fs::read_to_string(device_dir.join("uevent")) else {
            continue;
        };
        let Some((vendor_id, product_id)) = parse_hid_id_vid_pid(&uevent_text) else {
            continue;
        };
        if vendor_id != RAZER_VID {
            continue;
        }

        let Ok(desc_bytes) = fs::read(device_dir.join("report_descriptor")) else {
            continue;
        };
        if !has_razer_90b_feature_report(&desc_bytes) {
            continue;
        }

        let vid_pid = format!("{vendor_id:04x}:{product_id:04x}");
        let hid_phys = parse_uevent_field(&uevent_text, "HID_PHYS");
        let phys_group = hid_phys
            .as_deref()
            .map(|p| p.split("/input").next().unwrap_or(p).trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fs::canonicalize(&device_dir)
                    .ok()
                    .and_then(|c| {
                        c.parent()
                            .and_then(Path::parent)
                            .map(|p| p.to_string_lossy().into_owned())
                    })
            })
            .unwrap_or_else(|| vid_pid.clone());

        if !seen_phys.insert((vid_pid.clone(), phys_group.clone())) {
            continue;
        }

        let hid_name = parse_uevent_field(&uevent_text, "HID_NAME");
        let usb_product = fs::canonicalize(&device_dir)
            .ok()
            .and_then(|c| {
                c.parent()
                    .and_then(Path::parent)
                    .and_then(|usb_dev| read_trimmed_file(&usb_dev.join("product")))
            });
        let name = hid_name
            .or(usb_product)
            .unwrap_or_else(|| format!("Razer Device ({vid_pid})"));

        let dev_path = dev_root.join(&hidraw_name);
        let needs_udev_permission = !is_path_readable_writable(&dev_path);

        candidates.push(RazerHidrawCandidate {
            hidraw_name,
            dev_path,
            name,
            vendor_id,
            product_id,
            vid_pid,
            phys_group,
            needs_udev_permission,
        });
    }

    candidates
}

trait RazerFeatureTransport {
    fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()>;
    fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()>;
}

struct LiveHidrawFeatureTransport {
    file: File,
}

impl LiveHidrawFeatureTransport {
    fn open_rw_nonblock(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        Ok(Self { file })
    }
}

impl RazerFeatureTransport for LiveHidrawFeatureTransport {
    fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
        // Hard runtime guard: only ever transmit read-only Power GET commands (0x07/0x80 or 0x07/0x84).
        let cmd_class = buf[1 + 6];
        let cmd_id = buf[1 + 7];
        if cmd_class != RAZER_CLASS_POWER
            || (cmd_id != RAZER_CMD_GET_BATTERY_LEVEL && cmd_id != RAZER_CMD_GET_CHARGING_STATUS)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "blocked non-read-only Razer HID opcode",
            ));
        }
        let fd = self.file.as_raw_fd();
        let req = hidiocsfeature(buf.len());
        // SAFETY: `fd` is an open `hidraw` descriptor and `buf` is a 91-byte `[report_id=0, ...90B]` buffer.
        let rc = unsafe { libc::ioctl(fd, req, buf.as_ptr()) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
        buf[0] = 0x00;
        let fd = self.file.as_raw_fd();
        let req = hidiocgfeature(buf.len());
        // SAFETY: `fd` is an open `hidraw` descriptor and `buf` is a writable 91-byte buffer.
        let rc = unsafe { libc::ioctl(fd, req, buf.as_mut_ptr()) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn query_razer_single_cmd<T: RazerFeatureTransport>(
    transport: &mut T,
    tx_id: u8,
    command_id: u8,
    cmd_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
) -> Result<Option<[u8; RAZER_REPORT_LEN]>, io::Error> {
    let req_report = build_razer_readonly_report(tx_id, command_id);
    let mut tx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
    tx_buf[0] = 0x00;
    tx_buf[1..].copy_from_slice(&req_report);

    transport.send_feature(&tx_buf)?;
    if !cmd_wait.is_zero() {
        thread::sleep(cmd_wait);
    }

    // Initial get + up to `max_busy_retries` (4) retries while hardware reports `0x01` (Busy).
    for attempt in 0..=max_busy_retries {
        let mut rx_buf = [0u8; RAZER_HIDRAW_BUF_LEN];
        rx_buf[0] = 0x00;
        transport.get_feature(&mut rx_buf)?;
        let mut resp = [0u8; RAZER_REPORT_LEN];
        resp.copy_from_slice(&rx_buf[1..]);

        match resp[0] {
            RAZER_STATUS_OK => {
                // Verify CRC-8, argument payload length, and that the dongle actually answered
                // THIS `(tx_id, RAZER_CLASS_POWER, command_id)` request rather than returning a
                // stale buffer from the preceding command (e.g. `0x80` battery byte mistaken for
                // `0x84` charging status on 2.4GHz HyperSpeed dongles).
                if resp[88] != razer_report_crc8(&resp) || resp[5] < 2 {
                    return Ok(None);
                }
                if resp[1] != tx_id || resp[6] != RAZER_CLASS_POWER || resp[7] != command_id {
                    if attempt < max_busy_retries {
                        if !busy_retry_wait.is_zero() {
                            thread::sleep(busy_retry_wait);
                        }
                        continue;
                    }
                    return Ok(None);
                }
                return Ok(Some(resp));
            }
            RAZER_STATUS_BUSY if attempt < max_busy_retries => {
                if !busy_retry_wait.is_zero() {
                    thread::sleep(busy_retry_wait);
                }
            }
            _ => return Ok(None),
        }
    }

    Ok(None)
}

fn query_razer_battery_over_transport<T: RazerFeatureTransport>(
    transport: &mut T,
    cmd_wait: Duration,
    busy_retry_wait: Duration,
    max_busy_retries: u8,
) -> Result<Option<(u8, WirelessChargingState)>, io::Error> {
    let mut matched: Option<(u8, u8)> = None;
    for tx_id in RAZER_TX_ID_CANDIDATES {
        if let Some(resp) = query_razer_single_cmd(
            transport,
            tx_id,
            RAZER_CMD_GET_BATTERY_LEVEL,
            cmd_wait,
            busy_retry_wait,
            max_busy_retries,
        )? {
            let pct = razer_raw_battery_to_percent(resp[9]); // arguments[1]
            matched = Some((tx_id, pct));
            break;
        }
    }

    let Some((winning_tx_id, percent)) = matched else {
        return Ok(None);
    };

    let charging_state = match query_razer_single_cmd(
        transport,
        winning_tx_id,
        RAZER_CMD_GET_CHARGING_STATUS,
        cmd_wait,
        busy_retry_wait,
        max_busy_retries,
    ) {
        Ok(Some(chg_resp)) => match chg_resp[9] {
            // OpenRazer `0x07/0x84` returns strictly `0x00` (discharging) or `0x01` (charging).
            // Reject any other byte defensively so corrupted/stale frames never show fake Charging.
            0 => WirelessChargingState::Discharging,
            1 => {
                if percent >= 100 {
                    WirelessChargingState::Full
                } else {
                    WirelessChargingState::Charging
                }
            }
            _ => WirelessChargingState::Unknown,
        },
        _ => WirelessChargingState::Unknown,
    };

    Ok(Some((percent, charging_state)))
}

fn infer_razer_kind(name: &str) -> WirelessDeviceKind {
    let inferred = infer_device_kind_from_text(name);
    if inferred == WirelessDeviceKind::Other {
        WirelessDeviceKind::Mouse
    } else {
        inferred
    }
}

/// Probe Razer (`VID == 0x1532`) `hidraw` devices under `sysfs_root` / `dev_root`.
///
/// Never fails the entire snapshot on permission errors: inaccessible `/dev/hidrawN` endpoints emit
/// `needs_udev_permission: true` with `percent: None` so the UI can surface the one-click udev rule
/// remediation helper.
pub fn probe_razer_hidraw_devices_in(
    sysfs_root: &Path,
    dev_root: &Path,
) -> Vec<WirelessBatteryDevice> {
    let candidates = scan_razer_hidraw_candidates_in(sysfs_root, dev_root);
    let mut out = Vec::new();

    for cand in candidates {
        let kind = infer_razer_kind(&cand.name);
        let dev_path_str = cand.dev_path.to_string_lossy().into_owned();
        let id = format!("razer-hidraw:{}:{}", cand.vid_pid, cand.phys_group);

        if cand.needs_udev_permission {
            out.push(WirelessBatteryDevice {
                id,
                name: cand.name,
                kind,
                source: WirelessBatterySource::RazerHidraw,
                percent: None,
                charging_state: WirelessChargingState::Unknown,
                needs_udev_permission: true,
                dev_path: Some(dev_path_str),
                vid_pid: Some(cand.vid_pid),
                mac_address: None,
            });
            continue;
        }

        let Ok(mut transport) = LiveHidrawFeatureTransport::open_rw_nonblock(&cand.dev_path) else {
            out.push(WirelessBatteryDevice {
                id,
                name: cand.name,
                kind,
                source: WirelessBatterySource::RazerHidraw,
                percent: None,
                charging_state: WirelessChargingState::Unknown,
                needs_udev_permission: true,
                dev_path: Some(dev_path_str),
                vid_pid: Some(cand.vid_pid),
                mac_address: None,
            });
            continue;
        };

        if let Ok(Some((percent, charging_state))) = query_razer_battery_over_transport(
            &mut transport,
            RAZER_CMD_WAIT,
            RAZER_BUSY_RETRY_WAIT,
            RAZER_MAX_BUSY_RETRIES,
        ) {
            out.push(WirelessBatteryDevice {
                id,
                name: cand.name,
                kind,
                source: WirelessBatterySource::RazerHidraw,
                percent: Some(percent),
                charging_state,
                needs_udev_permission: false,
                dev_path: Some(dev_path_str),
                vid_pid: Some(cand.vid_pid),
                mac_address: None,
            });
        }
    }

    out
}

/// Probe live host Razer `hidraw` devices under `/sys/class/hidraw` and `/dev`.
pub fn probe_razer_hidraw_devices() -> Vec<WirelessBatteryDevice> {
    probe_razer_hidraw_devices_in(Path::new(SYSFS_HIDRAW_ROOT), Path::new(DEV_ROOT))
}

// ---------------------------------------------------------------------------
// Source 5: Unreported 2.4GHz Wireless Peripheral Detection
// ---------------------------------------------------------------------------

fn usb_device_has_excluded_class(usb_root: &Path, sysfs_id: &str, dev_dir: &Path) -> bool {
    let dev_class = read_trimmed_file(&dev_dir.join("bDeviceClass"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Skip Hubs (09), Mass Storage (08), Video/Webcams (0e), Wireless/Bluetooth adapters (e0),
    // Printers (07), and Smart Cards (0b).
    if matches!(
        dev_class.as_str(),
        "09" | "08" | "0e" | "e0" | "07" | "0b"
    ) {
        return true;
    }

    let iface_prefix = format!("{sysfs_id}:");
    let mut iface_classes = Vec::new();
    // Check direct child interface directories (real sysfs puts `3-5:1.0` inside `3-5/` AND in `usb_root`).
    for parent in [dev_dir, usb_root] {
        if let Ok(children) = fs::read_dir(parent) {
            for child in children.flatten() {
                let Some(fname) = child.file_name().to_str().map(ToOwned::to_owned) else {
                    continue;
                };
                if !fname.starts_with(&iface_prefix) {
                    continue;
                }
                if let Some(cls) = read_trimmed_file(&child.path().join("bInterfaceClass")) {
                    iface_classes.push(cls.to_ascii_lowercase());
                }
            }
        }
        if !iface_classes.is_empty() {
            break;
        }
    }

    if iface_classes
        .iter()
        .any(|c| matches!(c.as_str(), "09" | "0e" | "e0"))
    {
        return true;
    }
    !iface_classes.is_empty() && iface_classes.iter().all(|c| c == "08")
}

/// Detect 2.4GHz wireless USB receivers and peripherals under `usb_root` whose firmware does not
/// surface battery telemetry in `reported_devices`.
///
/// Strictly skips root/external hubs, Bluetooth adapters (`class 0xe0`), webcams (`0x0e`),
/// mass storage (`0x08`), motherboard ARGB/HID (`0cf2:7750`, `0416:5021`), and devices already
/// represented in `reported_devices` by `vid_pid` or normalized name.
pub fn scan_unreported_wireless_usb_in(
    usb_root: &Path,
    reported_devices: &[WirelessBatteryDevice],
) -> Vec<UnreportedWirelessPeripheral> {
    let Ok(entries) = fs::read_dir(usb_root) else {
        return Vec::new();
    };

    let reported_vid_pids: BTreeSet<String> = reported_devices
        .iter()
        .filter_map(|d| d.vid_pid.as_deref())
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    let reported_names: BTreeSet<String> = reported_devices
        .iter()
        .map(|d| normalize_device_name(&d.name))
        .filter(|n| !is_generic_device_name(n))
        .collect();

    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if name.starts_with("usb") || name.contains(':') {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut seen_out: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();

    for (sysfs_id, dev_dir) in dirs {
        let Some(raw_vid) = read_trimmed_file(&dev_dir.join("idVendor")) else {
            continue;
        };
        let Some(raw_pid) = read_trimmed_file(&dev_dir.join("idProduct")) else {
            continue;
        };
        let Ok(vid) = validate_usb_hex_id(&raw_vid, "idVendor") else {
            continue;
        };
        let Ok(pid) = validate_usb_hex_id(&raw_pid, "idProduct") else {
            continue;
        };
        if vid == "1d6b" {
            continue;
        }
        if EXCLUDED_MOTHERBOARD_VID_PIDS
            .iter()
            .any(|&(ev, ep)| ev == vid && ep == pid)
        {
            continue;
        }
        if usb_device_has_excluded_class(usb_root, &sysfs_id, &dev_dir) {
            continue;
        }

        let manufacturer = read_trimmed_file(&dev_dir.join("manufacturer")).unwrap_or_default();
        let product = read_trimmed_file(&dev_dir.join("product")).unwrap_or_default();
        let combined_lower = format!("{manufacturer} {product}").to_ascii_lowercase();
        if combined_lower.contains("hub")
            || combined_lower.contains("webcam")
            || combined_lower.contains("argb")
        {
            continue;
        }

        let vid_pid = format!("{vid}:{pid}");
        if reported_vid_pids.contains(&vid_pid) {
            continue;
        }

        let is_known_vendor = KNOWN_WIRELESS_PERIPHERAL_VENDORS.contains(&vid.as_str());
        let has_wireless_keyword = WIRELESS_PRODUCT_KEYWORDS
            .iter()
            .any(|kw| combined_lower.contains(kw));
        if !is_known_vendor && !has_wireless_keyword {
            continue;
        }

        let name = compose_vendor_model_name(
            &manufacturer,
            &product,
            &format!("USB Wireless ({vid_pid})"),
            &vid_pid,
        );
        let norm_name = normalize_device_name(&name);
        if !is_generic_device_name(&norm_name) && reported_names.contains(&norm_name) {
            continue;
        }
        if !seen_out.insert((vid_pid.clone(), norm_name)) {
            continue;
        }

        let mut kind = infer_device_kind_from_text(&format!("{manufacturer} {product}"));
        if kind == WirelessDeviceKind::Other {
            kind = match vid.as_str() {
                "260d" | "2dc8" => WirelessDeviceKind::Gamepad,
                "36f9" => WirelessDeviceKind::Headset,
                "1532" | "046d" => WirelessDeviceKind::Mouse,
                _ => WirelessDeviceKind::Other,
            };
        }

        let transport_hint = if combined_lower.contains("bluetooth") {
            "Bluetooth USB".to_string()
        } else {
            "2.4GHz USB".to_string()
        };

        out.push(UnreportedWirelessPeripheral {
            name,
            vid_pid,
            kind,
            transport_hint,
        });
    }

    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.vid_pid.cmp(&b.vid_pid))
    });
    out
}

/// Scan host `/sys/bus/usb/devices` for unreported 2.4GHz wireless peripherals.
pub fn scan_unreported_wireless_usb(
    reported_devices: &[WirelessBatteryDevice],
) -> Vec<UnreportedWirelessPeripheral> {
    scan_unreported_wireless_usb_in(Path::new(SYSFS_USB_DEVICES_ROOT), reported_devices)
}

// ---------------------------------------------------------------------------
// Cross-Source Deduplication & Deterministic Sorting
// ---------------------------------------------------------------------------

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
        if !tail_a.is_empty() && tail_a == tail_b && (a.id.starts_with("upower:") || b.id.starts_with("upower:")) {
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
pub fn deduplicate_battery_devices(devices: Vec<WirelessBatteryDevice>) -> Vec<WirelessBatteryDevice> {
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

/// Sort devices cleanly: readable devices lowest `percent` first, then `needs_udev_permission`
/// devices, tie-broken alphabetically by `name` (then `id`).
pub fn sort_battery_devices(devices: &mut [WirelessBatteryDevice]) {
    devices.sort_by(|a, b| {
        a.needs_udev_permission
            .cmp(&b.needs_udev_permission)
            .then_with(|| {
                a.percent
                    .unwrap_or(u8::MAX)
                    .cmp(&b.percent.unwrap_or(u8::MAX))
            })
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}

// ---------------------------------------------------------------------------
// Unified Multi-Source Snapshot Probe
// ---------------------------------------------------------------------------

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
    let content = fs::read_to_string(path).ok()?;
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
    let existing = match fs::read_to_string(conf_path) {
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
// ---------------------------------------------------------------------------

/// Return the exact universal peripheral `uaccess` udev rules matching `systemd/udev/65-niridesk-rgb.rules`
/// (ENE MS-ARGB `0cf2:7750`, Maxsun `0416:5021`, and universal Razer `1532:*`).
pub fn render_universal_peripheral_udev_rules() -> &'static str {
    UNIVERSAL_PERIPHERAL_UDEV_RULES
}

/// Return `true` when `path` exists and contains an active Razer mouse rule (`1532` + mouse interface).
pub fn probe_peripheral_udev_rule_installed_in(path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    raw.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && (trimmed.contains("ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\"")
                || trimmed.contains("ATTRS{idVendor}==\"1532\""))
    })
}

/// Return `true` when `/etc/udev/rules.d/65-niridesk-rgb.rules` exists and contains `ATTRS{idVendor}=="1532"`.
pub fn probe_peripheral_udev_rule_installed() -> bool {
    probe_peripheral_udev_rule_installed_in(Path::new(PERIPHERAL_UDEV_RULES_PATH))
}

/// Build validated `pkexec` argv for installing `/etc/udev/rules.d/65-niridesk-rgb.rules` and
/// reloading/triggering `hidraw` + `usb` udev rules.
pub fn build_peripheral_udev_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        PERIPHERAL_UDEV_PKEXEC_SCRIPT.to_string(),
        "niridesk-udev-periph".to_string(),
        staged_path.to_string_lossy().into_owned(),
    ])
}

/// Install the universal peripheral `uaccess` udev rules (`65-niridesk-rgb.rules`), backing up any
/// existing file first and reloading `hidraw` + `usb` ACLs via Polkit.
pub fn install_peripheral_udev_rules_via_polkit() -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") || !ensure_command_available("udevadm") {
        return Err(SystemOpsError::CommandFailed(
            "install or udevadm is unavailable".into(),
        ));
    }

    let rules_path = Path::new(PERIPHERAL_UDEV_RULES_PATH);
    let rendered = render_universal_peripheral_udev_rules();
    validate_ini_or_conf_text(rendered)?;
    backup_etc_file_if_readable(rules_path, "etc.udev_peripheral_rgb")?;

    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_peripheral_udev_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Comprehensive Unit & Read-Only Host Integration Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::env;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("niridesk-wb-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[derive(Default)]
    struct MockRazerTransport {
        sent: Vec<[u8; RAZER_HIDRAW_BUF_LEN]>,
        replies: VecDeque<[u8; RAZER_HIDRAW_BUF_LEN]>,
    }

    impl MockRazerTransport {
        fn push_reply(&mut self, status: u8, tx_id: u8, cmd_class: u8, cmd_id: u8, arg1: u8) {
            let mut report = [0u8; RAZER_REPORT_LEN];
            report[0] = status;
            report[1] = tx_id;
            report[5] = 0x02;
            report[6] = cmd_class;
            report[7] = cmd_id;
            report[9] = arg1; // arguments[1]
            report[88] = razer_report_crc8(&report);
            let mut buf = [0u8; RAZER_HIDRAW_BUF_LEN];
            buf[1..].copy_from_slice(&report);
            self.replies.push_back(buf);
        }
    }

    impl RazerFeatureTransport for MockRazerTransport {
        fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
            assert_eq!(buf[1 + 6], RAZER_CLASS_POWER);
            assert!(buf[1 + 7] == RAZER_CMD_GET_BATTERY_LEVEL || buf[1 + 7] == RAZER_CMD_GET_CHARGING_STATUS);
            self.sent.push(*buf);
            Ok(())
        }

        fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
            let next = self
                .replies
                .pop_front()
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no scripted reply"))?;
            *buf = next;
            Ok(())
        }
    }

    #[test]
    fn maps_upower_device_kinds_states_and_filters_laptop_batteries() {
        assert_eq!(map_upower_device_kind(2), WirelessDeviceKind::LaptopBattery);
        assert_eq!(map_upower_device_kind(5), WirelessDeviceKind::Mouse);
        assert_eq!(map_upower_device_kind(6), WirelessDeviceKind::Keyboard);
        assert_eq!(map_upower_device_kind(8), WirelessDeviceKind::Phone);
        assert_eq!(map_upower_device_kind(10), WirelessDeviceKind::Tablet);
        assert_eq!(map_upower_device_kind(12), WirelessDeviceKind::Gamepad);
        assert_eq!(map_upower_device_kind(13), WirelessDeviceKind::Tablet);
        assert_eq!(map_upower_device_kind(14), WirelessDeviceKind::Mouse);
        assert_eq!(map_upower_device_kind(17), WirelessDeviceKind::Headset);
        assert_eq!(map_upower_device_kind(18), WirelessDeviceKind::Speaker);
        assert_eq!(map_upower_device_kind(19), WirelessDeviceKind::Headset);
        assert_eq!(map_upower_device_kind(26), WirelessDeviceKind::Wearable);
        assert_eq!(map_upower_device_kind(28), WirelessDeviceKind::Other);

        assert_eq!(WirelessDeviceKind::Mouse.icon_name(), "input-mouse-symbolic");
        assert_eq!(WirelessDeviceKind::Keyboard.icon_name(), "input-keyboard-symbolic");
        assert_eq!(WirelessDeviceKind::Headset.icon_name(), "audio-headset-symbolic");
        assert_eq!(WirelessDeviceKind::Gamepad.icon_name(), "input-gaming-symbolic");
        assert_eq!(WirelessDeviceKind::Phone.icon_name(), "phone-symbolic");
        assert_eq!(WirelessDeviceKind::Tablet.icon_name(), "input-tablet-symbolic");
        assert_eq!(WirelessDeviceKind::Speaker.icon_name(), "audio-speakers-symbolic");
        assert_eq!(WirelessDeviceKind::LaptopBattery.icon_name(), "battery-good-symbolic");
        assert_eq!(WirelessDeviceKind::Other.icon_name(), "bluetooth-active-symbolic");

        assert_eq!(map_upower_charging_state(1), WirelessChargingState::Charging);
        assert_eq!(map_upower_charging_state(2), WirelessChargingState::Discharging);
        assert_eq!(map_upower_charging_state(3), WirelessChargingState::Discharging);
        assert_eq!(map_upower_charging_state(4), WirelessChargingState::Full);
        assert_eq!(map_upower_charging_state(5), WirelessChargingState::NotCharging);
        assert_eq!(map_upower_charging_state(6), WirelessChargingState::Discharging);
        assert_eq!(map_upower_charging_state(99), WirelessChargingState::Unknown);

        // DisplayDevice, LinePower (Type=1), !IsPresent, and primary laptop battery (PowerSupply && Type=2) skipped.
        assert!(
            upower_properties_to_device(
                "/org/freedesktop/UPower/devices/DisplayDevice",
                2,
                true,
                true,
                "BAT0",
                "",
                Some(80.0),
                2,
                "",
                "",
                0,
            )
            .is_none()
        );
        assert!(
            upower_properties_to_device(
                "/org/freedesktop/UPower/devices/line_power_AC",
                1,
                true,
                true,
                "AC",
                "",
                Some(100.0),
                0,
                "",
                "",
                0,
            )
            .is_none()
        );
        assert!(
            upower_properties_to_device(
                "/org/freedesktop/UPower/devices/battery_BAT0",
                2,
                true,
                true,
                "BAT0",
                "OEM",
                Some(92.0),
                2,
                "BAT0",
                "1234",
                0,
            )
            .is_none()
        );
        assert!(
            upower_properties_to_device(
                "/org/freedesktop/UPower/devices/mouse_0",
                5,
                false,
                false,
                "MX Master 3S",
                "Logitech",
                Some(50.0),
                2,
                "",
                "",
                0,
            )
            .is_none()
        );

        let dev = upower_properties_to_device(
            "/org/freedesktop/UPower/devices/headset_dev_AA_BB_CC_DD_EE_FF",
            28,
            true,
            false,
            "WH-1000XM5",
            "Sony",
            Some(74.6),
            2,
            "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF",
            "AA:BB:CC:DD:EE:FF",
            0,
        )
        .expect("connected wireless headset should be included");
        assert_eq!(dev.name, "Sony WH-1000XM5");
        assert_eq!(dev.kind, WirelessDeviceKind::Headset);
        assert_eq!(dev.percent, Some(75));
        assert_eq!(dev.charging_state, WirelessChargingState::Discharging);
        assert_eq!(dev.mac_address.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
    }

    #[test]
    fn probes_sysfs_power_supply_with_capacity_and_capacity_level() {
        let tmp = unique_tmp_dir("sysfs-ps");

        // Primary laptop battery should be excluded (`scope = System`).
        let bat0 = tmp.join("BAT0");
        fs::create_dir_all(&bat0).unwrap();
        fs::write(bat0.join("type"), "Battery\n").unwrap();
        fs::write(bat0.join("scope"), "System\n").unwrap();
        fs::write(bat0.join("capacity"), "91\n").unwrap();
        fs::write(bat0.join("status"), "Discharging\n").unwrap();

        // Logitech HID++ mouse with numeric capacity.
        let hidpp = tmp.join("hidpp_battery_0");
        fs::create_dir_all(&hidpp).unwrap();
        fs::write(hidpp.join("type"), "Battery\n").unwrap();
        fs::write(hidpp.join("scope"), "Device\n").unwrap();
        fs::write(hidpp.join("capacity"), "42\n").unwrap();
        fs::write(hidpp.join("status"), "Discharging\n").unwrap();
        fs::write(hidpp.join("manufacturer"), "Logitech\n").unwrap();
        fs::write(hidpp.join("model_name"), "Logitech G Pro X Superlight\n").unwrap();

        // DualSense controller falling back to `capacity_level = High` (75%).
        let ps5 = tmp.join("ps-controller-battery-11:22:33:44:55:66");
        fs::create_dir_all(&ps5).unwrap();
        fs::write(ps5.join("type"), "Battery\n").unwrap();
        fs::write(ps5.join("capacity_level"), "High\n").unwrap();
        fs::write(ps5.join("status"), "Charging\n").unwrap();
        fs::write(ps5.join("model_name"), "DualSense Wireless Controller\n").unwrap();

        let devs = probe_sysfs_peripheral_batteries_in(&tmp);
        assert_eq!(devs.len(), 2);

        let logi = devs.iter().find(|d| d.id == "sysfs:hidpp_battery_0").unwrap();
        assert_eq!(logi.name, "Logitech G Pro X Superlight");
        assert_eq!(logi.kind, WirelessDeviceKind::Mouse);
        assert_eq!(logi.percent, Some(42));
        assert_eq!(logi.charging_state, WirelessChargingState::Discharging);

        let ctrl = devs
            .iter()
            .find(|d| d.id == "sysfs:ps-controller-battery-11:22:33:44:55:66")
            .unwrap();
        assert_eq!(ctrl.kind, WirelessDeviceKind::Gamepad);
        assert_eq!(ctrl.percent, Some(75));
        assert_eq!(ctrl.charging_state, WirelessChargingState::Charging);
        assert_eq!(ctrl.mac_address.as_deref(), Some("11:22:33:44:55:66"));

        assert_eq!(parse_sysfs_capacity_level("Full"), Some(100));
        assert_eq!(parse_sysfs_capacity_level("High"), Some(75));
        assert_eq!(parse_sysfs_capacity_level("Normal"), Some(50));
        assert_eq!(parse_sysfs_capacity_level("Low"), Some(20));
        assert_eq!(parse_sysfs_capacity_level("Critical"), Some(5));
        assert_eq!(parse_sysfs_capacity_level("Unknown"), None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deduplicates_across_bluez_upower_and_sysfs_while_keeping_distinct_macs() {
        let bt_snap = BluetoothSnapshot {
            adapter: None,
            devices: vec![
                BluetoothDeviceInfo {
                    object_path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF".into(),
                    address: "AA:BB:CC:DD:EE:FF".into(),
                    name: "WH-1000XM5".into(),
                    icon: "audio-headphones".into(),
                    paired: true,
                    trusted: true,
                    connected: true,
                    battery_percent: Some(68),
                },
                // Same model name, DIFFERENT MAC -> must NOT deduplicate!
                BluetoothDeviceInfo {
                    object_path: "/org/bluez/hci0/dev_11_22_33_44_55_66".into(),
                    address: "11:22:33:44:55:66".into(),
                    name: "WH-1000XM5".into(),
                    icon: "audio-headphones".into(),
                    paired: true,
                    trusted: true,
                    connected: true,
                    battery_percent: Some(25),
                },
            ],
        };

        let bluez_devs = collect_bluez_battery_devices(&bt_snap);
        assert_eq!(bluez_devs.len(), 2);

        let upower_dup = WirelessBatteryDevice {
            id: "upower:/org/freedesktop/UPower/devices/headset_dev_AA_BB_CC_DD_EE_FF".into(),
            name: "WH-1000XM5".into(),
            kind: WirelessDeviceKind::Headset,
            source: WirelessBatterySource::UPower,
            percent: Some(68),
            charging_state: WirelessChargingState::Discharging,
            needs_udev_permission: false,
            dev_path: Some("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF".into()),
            vid_pid: None,
            mac_address: Some("aa:bb:cc:dd:ee:ff".into()),
        };
        let sysfs_name_dup = WirelessBatteryDevice {
            id: "sysfs:hid-99:88:77:66:55:44-battery".into(),
            name: "Keychron K2 Pro".into(),
            kind: WirelessDeviceKind::Keyboard,
            source: WirelessBatterySource::SysfsPowerSupply,
            percent: Some(85),
            charging_state: WirelessChargingState::NotCharging,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        };
        let bluez_name_dup = WirelessBatteryDevice {
            id: "bluez:77:66:55:44:33:22".into(),
            name: "keychron  k2-pro".into(),
            kind: WirelessDeviceKind::Keyboard,
            source: WirelessBatterySource::BluezBattery1,
            percent: Some(85),
            charging_state: WirelessChargingState::Unknown,
            needs_udev_permission: false,
            dev_path: None,
            vid_pid: None,
            mac_address: None,
        };

        let mut combined = vec![upower_dup, sysfs_name_dup, bluez_name_dup];
        combined.extend(bluez_devs);
        let mut deduped = deduplicate_battery_devices(combined);
        sort_battery_devices(&mut deduped);

        assert_eq!(deduped.len(), 3);
        assert_eq!(deduped[0].percent, Some(25));
        assert_eq!(deduped[0].mac_address.as_deref(), Some("11:22:33:44:55:66"));
        assert_eq!(deduped[1].percent, Some(68));
        assert_eq!(deduped[1].source, WirelessBatterySource::UPower);
        assert_eq!(deduped[2].percent, Some(85));
        assert_eq!(deduped[2].source, WirelessBatterySource::SysfsPowerSupply);
    }

    #[test]
    fn razer_packet_crc8_level_conversion_tx_fallback_and_busy_retries() {
        let report = build_razer_readonly_report(0x1F, RAZER_CMD_GET_BATTERY_LEVEL);
        assert_eq!(report[5], 0x02);
        assert_eq!(report[6], 0x07);
        assert_eq!(report[7], 0x80);
        // XOR over bytes 2..88: data_size(0x02) ^ class(0x07) ^ cmd(0x80) = 0x85
        assert_eq!(report[88], 0x85);
        assert_eq!(razer_report_crc8(&report), 0x85);

        assert_eq!(razer_raw_battery_to_percent(0), 0);
        assert_eq!(razer_raw_battery_to_percent(128), 50);
        assert_eq!(razer_raw_battery_to_percent(204), 80);
        assert_eq!(razer_raw_battery_to_percent(255), 100);

        // Simulate tx_id 0x1F unsupported (0x05), tx_id 0x3F returning Busy (0x01) twice then OK (0x02),
        // followed by GET_CHARGING_STATUS OK (charging = 1).
        let mut mock = MockRazerTransport::default();
        mock.push_reply(0x05, 0x1F, 0x07, 0x80, 0x00);
        mock.push_reply(RAZER_STATUS_BUSY, 0x3F, 0x07, 0x80, 0x00);
        mock.push_reply(RAZER_STATUS_BUSY, 0x3F, 0x07, 0x80, 0x00);
        mock.push_reply(RAZER_STATUS_OK, 0x3F, 0x07, 0x80, 255);
        mock.push_reply(RAZER_STATUS_OK, 0x3F, 0x07, 0x84, 1);

        let res = query_razer_battery_over_transport(&mut mock, Duration::ZERO, Duration::ZERO, 4)
            .unwrap()
            .unwrap();
        assert_eq!(res, (100, WirelessChargingState::Full));
        assert_eq!(mock.sent.len(), 3); // 0x1F battery, 0x3F battery, 0x3F charging
        assert_eq!(mock.sent[0][1 + 1], 0x1F);
        assert_eq!(mock.sent[1][1 + 1], 0x3F);
        assert_eq!(mock.sent[2][1 + 1], 0x3F);

        // Verify fallback all the way to 0xFF and charging_state = Discharging / Unknown + CRC reject.
        let mut mock_ff = MockRazerTransport::default();
        mock_ff.push_reply(0x04, 0x1F, 0x07, 0x80, 0x00); // Timeout on 0x1F
        mock_ff.push_reply(0x03, 0x3F, 0x07, 0x80, 0x00); // Failure on 0x3F
        mock_ff.push_reply(RAZER_STATUS_OK, 0xFF, 0x07, 0x80, 128); // 50% on 0xFF
        mock_ff.push_reply(RAZER_STATUS_OK, 0xFF, 0x07, 0x84, 0); // Not charging -> Discharging
        let res_ff = query_razer_battery_over_transport(&mut mock_ff, Duration::ZERO, Duration::ZERO, 4)
            .unwrap()
            .unwrap();
        assert_eq!(res_ff, (50, WirelessChargingState::Discharging));

        // Exhausted Busy retries (5 Busy replies = initial + 4 retries) across all 3 tx_ids returns None.
        let mut mock_busy = MockRazerTransport::default();
        for &tx in &RAZER_TX_ID_CANDIDATES {
            for _ in 0..=4 {
                mock_busy.push_reply(RAZER_STATUS_BUSY, tx, 0x07, 0x80, 0);
            }
        }
        assert_eq!(
            query_razer_battery_over_transport(&mut mock_busy, Duration::ZERO, Duration::ZERO, 4)
                .unwrap(),
            None
        );

        // Corrupted CRC-8 must be rejected.
        let mut mock_crc = MockRazerTransport::default();
        for &tx in &RAZER_TX_ID_CANDIDATES {
            mock_crc.push_reply(RAZER_STATUS_OK, tx, 0x07, 0x80, 200);
            if let Some(last) = mock_crc.replies.back_mut() {
                last[1 + 88] ^= 0xFF;
            }
        }
        assert_eq!(
            query_razer_battery_over_transport(&mut mock_crc, Duration::ZERO, Duration::ZERO, 4)
                .unwrap(),
            None
        );

        // Stale `0x80` battery reply echoed while polling `0x84` charging status must be retried
        // (never misinterpreting battery byte `237` as `is_charging = true`), and bogus `0x84`
        // payload values > 1 must degrade to `Unknown`.
        let mut mock_stale = MockRazerTransport::default();
        mock_stale.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x80, 237); // 93%
        mock_stale.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x80, 237); // Stale 0x80 echoed!
        mock_stale.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x84, 0); // Real 0x84 Discharging
        let res_stale =
            query_razer_battery_over_transport(&mut mock_stale, Duration::ZERO, Duration::ZERO, 4)
                .unwrap()
                .unwrap();
        assert_eq!(res_stale, (93, WirelessChargingState::Discharging));

        let mut mock_bad_chg = MockRazerTransport::default();
        mock_bad_chg.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x80, 200);
        mock_bad_chg.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x84, 0xFE);
        let res_bad = query_razer_battery_over_transport(
            &mut mock_bad_chg,
            Duration::ZERO,
            Duration::ZERO,
            4,
        )
        .unwrap()
        .unwrap();
        assert_eq!(res_bad, (78, WirelessChargingState::Unknown));
    }

    #[test]
    fn scans_razer_hidraw_dedupes_interfaces_and_flags_udev_permission() {
        let tmp = unique_tmp_dir("razer-scan");
        let sysfs = tmp.join("sysfs");
        let dev = tmp.join("dev");
        fs::create_dir_all(&sysfs).unwrap();
        fs::create_dir_all(&dev).unwrap();

        let razer_desc: [u8; 94] = [
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
            0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01,
            0x95, 0x0b, 0x81, 0x03, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75,
            0x08, 0x95, 0x01, 0x81, 0x06, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75,
            0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff,
            0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15,
            0x00, 0x25, 0x01, 0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01, 0xc0,
        ];
        let mouse_only_desc: [u8; 8] = [0x05, 0x01, 0x09, 0x02, 0x75, 0x08, 0x95, 0x05];

        assert!(has_razer_90b_feature_report(&razer_desc));
        assert!(has_razer_90b_feature_report(&[0x95, 0x5a, 0xb1, 0x01]));
        assert!(!has_razer_90b_feature_report(&mouse_only_desc));

        for (name, input_idx, desc) in [
            ("hidraw7", 0, &razer_desc[..]),
            ("hidraw8", 1, &razer_desc[..]),
            ("hidraw9", 2, &mouse_only_desc[..]),
        ] {
            let d = sysfs.join(name).join("device");
            fs::create_dir_all(&d).unwrap();
            fs::write(
                d.join("uevent"),
                format!(
                    "HID_ID=0003:00001532:000000C5\nHID_NAME=Razer DeathAdder V3 HyperSpeed\nHID_PHYS=usb-0000:80:14.0-4/input{input_idx}\n"
                ),
            )
            .unwrap();
            fs::write(d.join("report_descriptor"), desc).unwrap();
            let node = dev.join(name);
            fs::write(&node, b"").unwrap();
            fs::set_permissions(&node, fs::Permissions::from_mode(0o000)).unwrap();
        }

        // Candidate discovery & interface deduplication work regardless of UID.
        let candidates = scan_razer_hidraw_candidates_in(&sysfs, &dev);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].vid_pid, "1532:00c5");
        assert_eq!(infer_razer_kind(&candidates[0].name), WirelessDeviceKind::Mouse);

        // UID 0 (with CAP_DAC_OVERRIDE) bypasses `0o000` DAC permission denial on mock files,
        // so assert `needs_udev_permission` only when running as an unprivileged user.
        if unsafe { libc::geteuid() } != 0 {
            let probed = probe_razer_hidraw_devices_in(&sysfs, &dev);
            assert_eq!(probed.len(), 1);
            assert_eq!(probed[0].source, WirelessBatterySource::RazerHidraw);
            assert_eq!(probed[0].percent, None);
            assert!(probed[0].needs_udev_permission);
            assert_eq!(probed[0].vid_pid.as_deref(), Some("1532:00c5"));
            assert_eq!(probed[0].kind, WirelessDeviceKind::Mouse);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scans_unreported_wireless_usb_excluding_hubs_bt_webcams_argb_and_reported() {
        let tmp = unique_tmp_dir("usb-unreported");

        let mk_usb = |name: &str, vid: &str, pid: &str, cls: &str, iface_cls: &str, mfg: &str, prod: &str| {
            let d = tmp.join(name);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("idVendor"), format!("{vid}\n")).unwrap();
            fs::write(d.join("idProduct"), format!("{pid}\n")).unwrap();
            fs::write(d.join("bDeviceClass"), format!("{cls}\n")).unwrap();
            if !mfg.is_empty() {
                fs::write(d.join("manufacturer"), format!("{mfg}\n")).unwrap();
            }
            if !prod.is_empty() {
                fs::write(d.join("product"), format!("{prod}\n")).unwrap();
            }
            let iface = d.join(format!("{name}:1.0"));
            fs::create_dir_all(&iface).unwrap();
            fs::write(iface.join("bInterfaceClass"), format!("{iface_cls}\n")).unwrap();
        };

        mk_usb("usb1", "1d6b", "0002", "09", "09", "Linux", "xHCI Host Controller");
        mk_usb("3-14", "8087", "0036", "e0", "e0", "", "");
        mk_usb("3-13", "0cf2", "7750", "00", "03", "ENE", "MS-ARGB");
        mk_usb("3-8", "0416", "5021", "00", "03", "Maxsun", "USB_HID");
        mk_usb("3-2", "046d", "082d", "ef", "0e", "Logitech", "HD Pro Webcam C920");
        mk_usb("3-4", "1532", "00c4", "00", "03", "", "Razer DeathAdder V3 HyperSpeed");
        mk_usb("3-5", "2dc8", "5209", "00", "03", "8BitDo", "8BitDo Retro 108 Keyboard");
        mk_usb("3-9.3", "36f9", "d000", "ef", "01", "C-Media Electronics Inc.", "XIBERIA S21 MAX");
        mk_usb("3-10.2", "260d", "3002", "ff", "ff", "", "Controller");

        let reported = vec![WirelessBatteryDevice {
            id: "razer:1532:00c4".into(),
            name: "Razer DeathAdder V3 HyperSpeed".into(),
            kind: WirelessDeviceKind::Mouse,
            source: WirelessBatterySource::RazerHidraw,
            percent: Some(82),
            charging_state: WirelessChargingState::Charging,
            needs_udev_permission: false,
            dev_path: Some("/dev/hidraw7".into()),
            vid_pid: Some("1532:00c4".into()),
            mac_address: None,
        }];

        let unreported = scan_unreported_wireless_usb_in(&tmp, &reported);
        assert_eq!(unreported.len(), 3);
        assert!(unreported.iter().any(|u| {
            u.vid_pid == "2dc8:5209"
                && u.name == "8BitDo Retro 108 Keyboard"
                && u.kind == WirelessDeviceKind::Keyboard
                && u.transport_hint == "2.4GHz USB"
        }));
        assert!(unreported.iter().any(|u| {
            u.vid_pid == "36f9:d000" && u.kind == WirelessDeviceKind::Headset
        }));
        assert!(unreported.iter().any(|u| {
            u.vid_pid == "260d:3002" && u.kind == WirelessDeviceKind::Gamepad
        }));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn losslessly_patches_bluez_main_conf_experimental_and_builds_polkit_args() {
        let sample = "\
[General]
# Default adapter name
#Name = BlueZ

# Enables D-Bus experimental interfaces
# Possible values: true or false
#Experimental = false

# Enables kernel experimental features
#KernelExperimental = false

[Policy]
AutoEnable=true
";
        let enabled_conf = render_bluez_main_conf_experimental(sample, true);
        assert!(enabled_conf.contains("Experimental = true\n"));
        assert!(enabled_conf.contains("# Enables D-Bus experimental interfaces"));
        assert!(enabled_conf.contains("[Policy]\nAutoEnable=true"));
        assert!(!enabled_conf.contains("#Experimental = false"));
        validate_ini_or_conf_text(&enabled_conf).unwrap();

        let tmp = unique_tmp_dir("bluez-conf");
        let conf_path = tmp.join("main.conf");
        assert_eq!(probe_bluez_experimental_in(&conf_path), None);
        fs::write(&conf_path, sample).unwrap();
        assert_eq!(probe_bluez_experimental_in(&conf_path), Some(false));
        fs::write(&conf_path, &enabled_conf).unwrap();
        assert_eq!(probe_bluez_experimental_in(&conf_path), Some(true));

        let disabled_conf = render_bluez_main_conf_experimental(&enabled_conf, false);
        assert!(disabled_conf.contains("Experimental = false\n"));
        fs::write(&conf_path, &disabled_conf).unwrap();
        assert_eq!(probe_bluez_experimental_in(&conf_path), Some(false));

        // Missing Experimental line under [General] and decoy under [Policy] must still work.
        let no_exp_conf = "[General]\nName = Arch\n\n[Policy]\nExperimental = true\n";
        fs::write(&conf_path, no_exp_conf).unwrap();
        assert_eq!(probe_bluez_experimental_in(&conf_path), Some(false));
        let patched_no_exp = render_bluez_main_conf_experimental(no_exp_conf, true);
        assert!(patched_no_exp.contains("[General]\nName = Arch\nExperimental = true\n"));

        // Missing [General] section entirely prepends [General].
        let no_gen = "[LE]\nMinConnectionInterval=6\n";
        let patched_no_gen = render_bluez_main_conf_experimental(no_gen, true);
        assert!(patched_no_gen.starts_with("[General]\nExperimental = true\n"));

        let staged = write_staged_polkit_file(enabled_conf.as_bytes()).unwrap();
        let args = build_bluez_experimental_polkit_args(&staged.file_path).unwrap();
        assert_eq!(args[0], "/usr/bin/sh");
        assert_eq!(args[1], "-euc");
        assert!(args[2].contains("/etc/bluetooth/main.conf"));
        assert!(args[2].contains("bluetooth.service"));
        assert_eq!(args[3], "niridesk-bluez-exp");
        assert_eq!(args[4], staged.file_path.to_string_lossy());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn renders_and_validates_universal_udev_rules_and_polkit_args() {
        let rendered = render_universal_peripheral_udev_rules();
        // Verify exact Razer mouse-only interface scoping via single-device modalias
        // (ATTRS across parent+grandparent never matches; avoids keyboard/macro ip01 and raw usbfs).
        assert!(rendered.contains(
            "KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", SUBSYSTEMS==\"usb\", ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\", MODE=\"0660\", TAG+=\"uaccess\""
        ));
        assert!(
            !rendered.contains("ATTR{idVendor}==\"1532\""),
            "must not expose blanket Razer usbfs access"
        );
        assert!(
            !rendered.contains("ATTRS{idVendor}==\"1532\", MODE="),
            "must not expose blanket Razer hidraw access across keyboard interfaces"
        );
        assert!(rendered.contains("ATTRS{idVendor}==\"0cf2\", ATTRS{idProduct}==\"7750\""));
        assert!(rendered.contains("ATTRS{idVendor}==\"0416\", ATTRS{idProduct}==\"5021\""));
        assert_eq!(
            rendered,
            include_str!("../../../systemd/udev/65-niridesk-rgb.rules"),
            "wireless_battery.rs udev template drifted from systemd/udev/65-niridesk-rgb.rules"
        );
        validate_ini_or_conf_text(rendered).unwrap();

        let tmp = unique_tmp_dir("udev-rules");
        let rules_path = tmp.join("65-niridesk-rgb.rules");
        assert!(!probe_peripheral_udev_rule_installed_in(&rules_path));

        fs::write(
            &rules_path,
            "# KERNEL==\"hidraw*\", ATTRS{idVendor}==\"1532\"\n",
        )
        .unwrap();
        assert!(!probe_peripheral_udev_rule_installed_in(&rules_path));

        fs::write(&rules_path, rendered).unwrap();
        assert!(probe_peripheral_udev_rule_installed_in(&rules_path));

        let staged = write_staged_polkit_file(rendered.as_bytes()).unwrap();
        let args = build_peripheral_udev_polkit_args(&staged.file_path).unwrap();
        assert_eq!(args[0], "/usr/bin/sh");
        assert_eq!(args[1], "-euc");
        assert!(args[2].contains("/etc/udev/rules.d/65-niridesk-rgb.rules"));
        assert!(args[2].contains("udevadm control --reload-rules"));
        assert_eq!(args[3], "niridesk-udev-periph");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn live_host_readonly_wireless_battery_probe_smoke_check() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let snap = rt.block_on(probe_wireless_battery_snapshot(None));

        // Verify sorting invariant regardless of attached host hardware.
        for pair in snap.devices.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            assert!(a.needs_udev_permission <= b.needs_udev_permission);
            if a.needs_udev_permission == b.needs_udev_permission && !a.needs_udev_permission {
                assert!(a.percent.unwrap_or(u8::MAX) <= b.percent.unwrap_or(u8::MAX));
            }
        }
        // Any device needing udev permission MUST have percent == None.
        for dev in &snap.devices {
            if dev.needs_udev_permission {
                assert_eq!(dev.percent, None);
            }
            if let Some(pct) = dev.percent {
                assert!(pct <= 100);
            }
        }
    }
}
