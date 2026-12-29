//! Shared passive system power measurements for Studio, lock and greeter.
//! Discover real power supplies via sysfs. Keep units attached to every
//! sample and never probe a suspected peripheral for status or capacity.
//! Charge thresholds, hardware writes and device-specific HID reports are
//! outside this module.

mod aggregate;
mod pin;
#[cfg(test)]
mod tests;

pub use aggregate::{Aggregate, aggregate_samples};
pub use pin::{MAX_BATTERIES, MAX_POWER_SUPPLY_ENTRIES, MAX_SYSFS_ATTR_BYTES, probe};
pub(crate) use pin::{Supply, batteries, external_online};

/// Coarse charging state read from a sysfs battery `status` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl ChargeState {
    pub fn from_sysfs(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    /// Precedence when aggregating multiple laptop batteries:
    /// actively `Charging` dominates `Discharging`, which dominates `Full` / `NotCharging`.
    const fn priority(self) -> u8 {
        match self {
            Self::Charging => 4,
            Self::Discharging => 3,
            Self::Full => 2,
            Self::NotCharging => 1,
            Self::Unknown => 0,
        }
    }

    /// Return `true` when AC power is actively charging the battery.
    pub const fn is_charging(self) -> bool {
        matches!(self, Self::Charging)
    }

    /// Return `true` when the battery is critically low (`<= 20%`) and not charging.
    pub const fn is_low_warning(self, percent: u8) -> bool {
        percent <= 20 && !matches!(self, Self::Charging | Self::Full)
    }
}

/// Unit-tagged battery reading preventing µWh (`energy_*`) and µAh (`charge_*`) from mixing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryMetric {
    EnergyUwh { now: u64, full: u64 },
    ChargeUah { now: u64, full: u64 },
    CapacityOnly(u8),
}

/// Single validated battery sample collected from one `/sys/class/power_supply/*` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawBatterySample {
    pub metric: BatteryMetric,
    pub state: ChargeState,
}
