//! Unit-safe multi-battery aggregation (`aggregate`) for `niridesk-greeter`.
//!
//! Owns:
//! - Combining validated [`RawBatterySample`] values into a single display-ready [`BatteryStatus`].
//! - Enforcing homogeneous-unit capacity weighting (`all EnergyUwh` OR `all ChargeUah`) with
//!   automatic fallback to equal-percentage averaging whenever units are mixed.
//!
//! Does NOT own:
//! - Filesystem scanning or sysfs attribute parsing (`probe.rs`).
//! - Copy formatting (`mod.rs`) or rendering (`renderer.rs`).
//!
//! Safety & degradation invariants:
//! - Never sums µWh (`EnergyUwh`) and µAh (`ChargeUah`) in the same denominator.
//! - Uses saturating `u128`/`u64` arithmetic so corrupt `u64::MAX` firmware readings never panic
//!   or wrap around.

use super::{BatteryMetric, BatteryStatus, ChargeState, LOW_BATTERY_THRESHOLD, RawBatterySample};

fn percent_from_pair(now: u64, full: u64) -> Option<u64> {
    if full == 0 {
        return None;
    }
    // Clamp `now` to `full` so slightly over-calibrated firmware never exceeds 100%.
    let clamped = u128::from(now.min(full));
    let full_u128 = u128::from(full);
    let num = clamped.saturating_mul(100).saturating_add(full_u128 / 2);
    Some((num / full_u128).min(100) as u64)
}

fn sample_percent(metric: BatteryMetric) -> Option<u64> {
    match metric {
        BatteryMetric::EnergyUwh { now, full } | BatteryMetric::ChargeUah { now, full } => {
            percent_from_pair(now, full)
        }
        BatteryMetric::CapacityOnly(cap) => Some(u64::from(cap.min(100))),
    }
}

pub(crate) fn aggregate_samples(samples: &[RawBatterySample]) -> Option<BatteryStatus> {
    if samples.is_empty() {
        return None;
    }

    let mut weighted_now: u128 = 0;
    let mut weighted_full: u128 = 0;
    let mut energy_count: usize = 0;
    let mut charge_count: usize = 0;
    let mut capacity_count: usize = 0;
    let mut best_state = ChargeState::Unknown;

    for sample in samples {
        let valid = match sample.metric {
            BatteryMetric::EnergyUwh { now, full } if full > 0 => {
                energy_count += 1;
                weighted_now = weighted_now.saturating_add(u128::from(now.min(full)));
                weighted_full = weighted_full.saturating_add(u128::from(full));
                true
            }
            BatteryMetric::ChargeUah { now, full } if full > 0 => {
                charge_count += 1;
                weighted_now = weighted_now.saturating_add(u128::from(now.min(full)));
                weighted_full = weighted_full.saturating_add(u128::from(full));
                true
            }
            BatteryMetric::CapacityOnly(_) => {
                capacity_count += 1;
                true
            }
            BatteryMetric::EnergyUwh { .. } | BatteryMetric::ChargeUah { .. } => false,
        };
        if valid && sample.state.priority() > best_state.priority() {
            best_state = sample.state;
        }
    }

    let total_valid = energy_count + charge_count + capacity_count;
    if total_valid == 0 {
        return None;
    }

    let all_same_energy = energy_count == total_valid;
    let all_same_charge = charge_count == total_valid;

    let percent = if (all_same_energy || all_same_charge) && weighted_full > 0 {
        let num = weighted_now
            .saturating_mul(100)
            .saturating_add(weighted_full / 2);
        (num / weighted_full).min(100) as u8
    } else {
        // Mixed units (e.g., EnergyUwh + ChargeUah, or combined with CapacityOnly) or
        // CapacityOnly entries: average per-battery percentages equally so µWh and µAh are
        // NEVER summed in the same denominator.
        let mut sum: u64 = 0;
        let mut count: u64 = 0;
        for sample in samples {
            let Some(pct) = sample_percent(sample.metric) else {
                continue;
            };
            sum = sum.saturating_add(pct);
            count = count.saturating_add(1);
        }
        let avg = sum.saturating_add(count / 2).checked_div(count)?;
        avg.min(100) as u8
    };

    let charging = matches!(best_state, ChargeState::Charging);
    let full = matches!(best_state, ChargeState::Full);
    let low = !charging && !full && percent <= LOW_BATTERY_THRESHOLD;

    Some(BatteryStatus {
        percent,
        charging,
        full,
        low,
    })
}
