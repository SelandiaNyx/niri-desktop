//! Public serializable data model for `wireless_battery`.
//!
//! Defines device categories, telemetry source enums, charging states, unified battery records,
//! unreported wireless peripheral descriptors and full snapshots.
//! Does NOT perform probing, deduplication, or name parsing.
//! Safety invariant: plain value types with deterministic serde representations.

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
    /// Retained for snapshots serialized before the passive-only refresh policy.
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

/// Discrete UPower or kernel levels. These values are not percentages.
/// The order is only meaningful when comparing two coarse readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirelessBatteryLevel {
    Critical,
    Low,
    Normal,
    High,
    Full,
}

impl WirelessBatteryLevel {
    /// Shared wording for Studio and Shell. Each surface applies its
    /// current locale through niridesk_design::tr.
    pub const fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Critical => ("电量极低", "Critical"),
            Self::Low => ("电量较低", "Low"),
            Self::Normal => ("电量正常", "Normal"),
            Self::High => ("电量较高", "High"),
            Self::Full => ("已充满", "Full"),
        }
    }
}

/// Unified battery telemetry record for a single wireless or peripheral device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessBatteryDevice {
    pub id: String,
    pub name: String,
    pub kind: WirelessDeviceKind,
    pub source: WirelessBatterySource,
    pub percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<WirelessBatteryLevel>,
    pub charging_state: WirelessChargingState,
    pub needs_udev_permission: bool,
    pub dev_path: Option<String>,
    pub vid_pid: Option<String>,
    pub mac_address: Option<String>,
}

impl WirelessBatteryDevice {
    pub fn has_reading(&self) -> bool {
        self.percent.is_some() || self.level.is_some()
    }
}

/// Wireless 2.4GHz USB peripheral/dongle detected on the bus whose firmware does not report
/// battery percentage via UPower, sysfs `power_supply`, or BlueZ.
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
    pub upower_available: bool,
}
