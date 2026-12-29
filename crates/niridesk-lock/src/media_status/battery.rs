//! Lock-screen battery readout. The same backend as Studio and greeter
//! selects system supplies, checks status and combines like units. Keep
//! presentation local and omit the badge on unreadable or absent hardware.

use std::path::Path;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::hardware_control::supply;
pub use supply::ChargeState as BatteryChargeState;

/// Aggregated hardware battery snapshot read from `/sys/class/power_supply/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatterySnapshot {
    pub percent: u8,
    pub state: BatteryChargeState,
    pub battery_count: usize,
}

impl BatterySnapshot {
    /// Format the compact tabular-numeral readout (e.g. `"84%"`).
    pub fn percent_label(&self) -> String {
        format!("{}%", self.percent.min(100))
    }

    /// Return a pure single-language charging status descriptor (`zh_CN` / `en_US`).
    pub fn status_label(&self, locale: UiLocale) -> &'static str {
        match self.state {
            BatteryChargeState::Charging => tr(locale, "正在充电", "Charging"),
            BatteryChargeState::Discharging => tr(locale, "电池供电", "On Battery"),
            BatteryChargeState::Full => tr(locale, "已充满", "Fully Charged"),
            BatteryChargeState::NotCharging => tr(locale, "已接电源", "Plugged In"),
            BatteryChargeState::Unknown => tr(locale, "电源状态", "Battery"),
        }
    }
}

pub fn probe_system_battery_in(root: &Path) -> Option<BatterySnapshot> {
    let sample = supply::probe(root)?;
    Some(BatterySnapshot {
        percent: sample.percent,
        state: sample.state,
        battery_count: sample.count,
    })
}

pub fn probe_system_battery() -> Option<BatterySnapshot> {
    probe_system_battery_in(Path::new("/sys/class/power_supply"))
}
