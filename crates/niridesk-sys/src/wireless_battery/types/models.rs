//! Public serializable data model for `wireless_battery`.
//!
//! Defines device categories, telemetry source enums, charging states, unified battery records,
//! unreported wireless peripheral descriptors, full snapshots, and Razer `hidraw` candidates.
//! Does NOT perform probing, deduplication, or name parsing.
//! Safety invariant: plain value types with deterministic serde representations.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
    pub(super) const fn dedup_priority(self) -> u8 {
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
