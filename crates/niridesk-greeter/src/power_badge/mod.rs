//! Dynamic multi-battery sysfs probe (`power_badge`) for `niridesk-greeter`.
//!
//! Owns:
//! - Public battery status model ([`BatteryStatus`], [`LOW_BATTERY_THRESHOLD`]) and pure
//!   single-language (`zh_CN` / `en_US`) status descriptors.
//! - Submodule orchestration for bounded sysfs probing (`probe`) and unit-safe multi-battery
//!   aggregation (`aggregate`).
//!
//! Does NOT own:
//! - System power actions like reboot or poweroff (`power.rs`).
//! - Cairo/Pango badge rendering (`renderer.rs`) or Wayland loop scheduling (`wayland_greeter.rs`).
//! - Any background thread, daemon process, D-Bus connection, PAM secret, or `greetd` IPC state.
//!
//! Safety & degradation invariants:
//! - Zero GTK/GDK/Adw imports (Zero-GTK Isolation Ring).
//! - On desktops (no system battery), unreadable sysfs trees, oversized/non-regular attributes, or
//!   corrupt/zero-full kernel files, returns `None` cleanly so the badge stays hidden.
//! - Zero extra crates, zero `unsafe`, and 0.00 MiB persistent daemon cost.

mod aggregate;
mod probe;

#[cfg(test)]
mod tests;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub use self::probe::{probe_battery_status, probe_battery_status_in};

/// Discharging percentage at or below which the greeter displays a low-battery warning tint.
pub const LOW_BATTERY_THRESHOLD: u8 = 20;

/// Coarse charging state read from a sysfs battery `status` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChargeState {
    Charging,
    Discharging,
    Full,
    NotCharging,
    Unknown,
}

impl ChargeState {
    pub(crate) fn from_sysfs(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "full" => Self::Full,
            "not charging" => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    /// Precedence when aggregating multiple laptop batteries (matches `niridesk-lock`):
    /// actively `Charging` dominates `Discharging`, which dominates `Full` / `NotCharging`.
    pub(crate) const fn priority(self) -> u8 {
        match self {
            Self::Charging => 4,
            Self::Discharging => 3,
            Self::Full => 2,
            Self::NotCharging => 1,
            Self::Unknown => 0,
        }
    }
}

/// Unit-tagged battery reading preventing µWh (`energy_*`) and µAh (`charge_*`) from mixing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatteryMetric {
    EnergyUwh { now: u64, full: u64 },
    ChargeUah { now: u64, full: u64 },
    CapacityOnly(u8),
}

/// Single validated battery sample collected from one `/sys/class/power_supply/*` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawBatterySample {
    pub(crate) metric: BatteryMetric,
    pub(crate) state: ChargeState,
}

/// Aggregated hardware battery status rendered as the top-right frosted pill in `niridesk-greeter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    /// Aggregated charge percentage clamped to `0..=100`.
    pub percent: u8,
    /// `true` when at least one system battery reports `Charging`.
    pub charging: bool,
    /// `true` when the aggregated battery state is `Full` (and not actively charging).
    pub full: bool,
    /// `true` when `percent <= LOW_BATTERY_THRESHOLD` and neither charging nor full.
    pub low: bool,
}

impl BatteryStatus {
    /// Construct a normalized [`BatteryStatus`] for tests or `--render-preview` overrides.
    pub const fn from_percent(percent: u8, charging: bool) -> Self {
        let clamped = if percent > 100 { 100 } else { percent };
        let full = !charging && clamped == 100;
        let low = !charging && !full && clamped <= LOW_BATTERY_THRESHOLD;
        Self {
            percent: clamped,
            charging,
            full,
            low,
        }
    }

    /// Format the compact tabular-numeral percentage label (e.g. `"84%"`).
    pub fn percent_label(&self) -> String {
        format!("{}%", self.percent.min(100))
    }

    /// Return a pure single-language descriptor (`zh_CN` / `en_US`) for copy checks and tooling.
    pub fn status_label(&self, locale: UiLocale) -> &'static str {
        if self.charging {
            tr(locale, "正在充电", "Charging")
        } else if self.full {
            tr(locale, "已充满", "Fully Charged")
        } else if self.low {
            tr(locale, "电量较低", "Low Battery")
        } else {
            tr(locale, "电池供电", "On Battery")
        }
    }
}
