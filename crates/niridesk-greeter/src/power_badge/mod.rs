//! Greeter battery badge and its local display rules. Discovery and
//! aggregation are shared with the lock screen in niridesk-sys. Empty
//! hot-swap bays and wireless accessories never produce a charge badge.

mod probe;

#[cfg(test)]
mod tests;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub use self::probe::{probe_battery_status, probe_battery_status_in};

/// Discharging percentage at or below which the greeter displays a low-battery warning tint.
pub const LOW_BATTERY_THRESHOLD: u8 = 20;

#[cfg(test)]
use niridesk_sys::hardware_control::supply::{BatteryMetric, ChargeState, RawBatterySample};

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
