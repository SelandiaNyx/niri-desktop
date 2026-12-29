//! Estimate only one verified system battery at a time. Keep micro-watt
//! hours and micro-ampere hours separate, use the corresponding power
//! or current reading and never add overlapping hardware sensor rails.
//! No synthetic zero, plugged-in state or primary-battery assumption.

use crate::{
    hardware_control::supply::{ChargeState, Supply},
    os_convergence::firmware_usb_trust::sanitize_single_line,
};

pub struct Battery {
    pub name: String,
    pub state: ChargeState,
    pub percent: Option<u8>,
    pub watts: Option<f64>,
    pub energy_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub health_percent: Option<f64>,
    pub cycles: Option<u32>,
    pub minutes: Option<u32>,
}

#[derive(Default)]
struct Amount {
    now: Option<f64>,
    full: Option<f64>,
    design: Option<f64>,
}

impl Amount {
    fn health(&self) -> Option<f64> {
        let health = self.full? / self.design? * 100.0;
        (health.is_finite() && health > 0.0 && health <= 200.0).then_some(health)
    }
    fn minutes(&self, state: ChargeState, rate: Option<f64>) -> Option<u32> {
        let now = self.now?;
        let rate = rate.filter(|w| *w > 0.0)?;
        if self.full.is_some_and(|full| full < now) {
            return None;
        }
        let remaining = match state {
            ChargeState::Discharging => now,
            ChargeState::Charging => self.full? - now,
            _ => return None,
        };
        let minutes = (remaining * 60.0 / rate).round();
        (1.0..=f64::from(u32::MAX))
            .contains(&minutes)
            .then_some(minutes as u32)
    }
}

impl Battery {
    pub(super) fn sample(supply: &Supply) -> Self {
        let read = |field| supply.reading(field);
        // Standard power_supply integer attributes are in micro-units.
        // A broken exponent, negative energy or invalid sentinel must
        // not be clamped to something that resembles a real measurement.
        let number = |field| read(field)?.parse::<u32>().ok().map(f64::from);
        let positive = |field| number(field).filter(|n| *n > 0.0);
        let magnitude = |field| {
            read(field)?
                .parse::<i32>()
                .ok()?
                .checked_abs()
                .map(f64::from)
        };
        let energy = Amount {
            now: number("energy_now"),
            full: positive("energy_full"),
            design: positive("energy_full_design"),
        };
        let charge = Amount {
            now: number("charge_now"),
            full: positive("charge_full"),
            design: positive("charge_full_design"),
        };
        let voltage = positive("voltage_now").map(|n| n / 1e6);
        let power = magnitude("power_now");
        let current = magnitude("current_now");
        let watts = power.or_else(|| Some(current? * voltage?)).map(|n| n / 1e6);
        let state = ChargeState::from_sysfs(&read("status").unwrap_or_default());
        // A charge/current ETA needs no voltage. If both operating rates
        // are present, prefer like-for-like measurements over conversion.
        let minutes = energy
            .minutes(state, power)
            .or_else(|| charge.minutes(state, current))
            .or_else(|| energy.minutes(state, Some(current? * voltage?)))
            .or_else(|| charge.minutes(state, Some(power? / voltage?)));
        let convert = |direct: Option<f64>, charge: Option<f64>| {
            direct.or_else(|| Some(charge? * voltage?)).map(|n| n / 1e6)
        };
        Self {
            name: sanitize_single_line(&supply.name, 64),
            state,
            percent: read("capacity")
                .as_deref()
                .and_then(niridesk_config::charge::percentage),
            watts,
            energy_wh: convert(energy.now, charge.now),
            full_wh: convert(energy.full, charge.full),
            design_wh: convert(energy.design, charge.design),
            health_percent: energy.health().or_else(|| charge.health()),
            cycles: read("cycle_count").and_then(|s| s.parse().ok()),
            minutes,
        }
    }
}
