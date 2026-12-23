//! Shared constants, data models, name/MAC normalization, and cross-source deduplication
//! for the universal multi-source wireless peripheral battery engine.
//!
//! Does NOT perform D-Bus calls, sysfs scans, hidraw ioctls, or Polkit mutations.
//! Safety invariant: pure deterministic helpers with zero side effects.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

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

pub(super) const SYSFS_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
pub(super) const SYSFS_HIDRAW_ROOT: &str = "/sys/class/hidraw";
pub(super) const DEV_ROOT: &str = "/dev";
pub(super) const SYSFS_USB_DEVICES_ROOT: &str = "/sys/bus/usb/devices";

pub(super) const UPOWER_BUS_NAME: &str = "org.freedesktop.UPower";
pub(super) const UPOWER_MANAGER_PATH: &str = "/org/freedesktop/UPower";
pub(super) const UPOWER_MANAGER_IFACE: &str = "org.freedesktop.UPower";
pub(super) const UPOWER_DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
pub(super) const DBUS_PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

pub(super) const DBUS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

pub(super) const RAZER_CLASS_POWER: u8 = 0x07;
pub(super) const RAZER_CMD_GET_BATTERY_LEVEL: u8 = 0x80;
pub(super) const RAZER_CMD_GET_CHARGING_STATUS: u8 = 0x84;
pub(super) const RAZER_STATUS_BUSY: u8 = 0x01;
pub(super) const RAZER_STATUS_OK: u8 = 0x02;
pub(super) const RAZER_CMD_WAIT: Duration = Duration::from_millis(35);
pub(super) const RAZER_BUSY_RETRY_WAIT: Duration = Duration::from_millis(35);
pub(super) const RAZER_MAX_BUSY_RETRIES: u8 = 4;


/// Sysfs `power_supply` directory prefixes that identify peripheral batteries even when a kernel
/// driver omits `scope = Device`.
pub(super) const PERIPHERAL_POWER_SUPPLY_PREFIXES: &[&str] = &[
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
pub(super) const KNOWN_WIRELESS_PERIPHERAL_VENDORS: &[&str] = &[
    "2dc8", // 8BitDo keyboards & controllers
    "36f9", // Xiberia & C-Media wireless headsets
    "260d", // Wireless 2.4GHz game controllers
    "046d", // Logitech Unifying / Lightspeed / Bolt
    "1038", // SteelSeries wireless receivers
    "1b1c", // Corsair Slipstream / wireless receivers
    "1532", // Razer HyperSpeed / HyperPolling (if not already represented)
];

/// Product substrings indicating a 2.4GHz wireless receiver/dongle/peripheral.
pub(super) const WIRELESS_PRODUCT_KEYWORDS: &[&str] = &[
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
pub(super) const EXCLUDED_MOTHERBOARD_VID_PIDS: &[(&str, &str)] = &[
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

pub(super) fn is_generic_device_name(norm: &str) -> bool {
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
pub(super) fn compose_vendor_model_name(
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
pub(super) fn extract_vid_pid_from_uevent(uevent_text: &str) -> Option<String> {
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
