//! Translate the shared system power sample into the greeter's low-power
//! badge. No raw hardware polling, MPRIS or user session state here.

use super::{BatteryStatus, LOW_BATTERY_THRESHOLD};
use niridesk_sys::hardware_control::supply::{self, Aggregate, ChargeState};
use std::path::Path;

fn badge(value: Aggregate) -> BatteryStatus {
    BatteryStatus {
        percent: value.percent,
        charging: value.state.is_charging(),
        full: value.state == ChargeState::Full,
        low: value.percent <= LOW_BATTERY_THRESHOLD
            && !matches!(value.state, ChargeState::Charging | ChargeState::Full),
    }
}

pub fn probe_battery_status() -> Option<BatteryStatus> {
    probe_battery_status_in(Path::new("/sys/class/power_supply"))
}

pub fn probe_battery_status_in(root: &Path) -> Option<BatteryStatus> {
    supply::probe(root).map(badge)
}

#[cfg(test)]
pub(super) fn aggregate_samples(values: &[supply::RawBatterySample]) -> Option<BatteryStatus> {
    supply::aggregate_samples(values).map(badge)
}
