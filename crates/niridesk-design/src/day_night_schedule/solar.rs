//! Pure-Rust NOAA approximate solar position equations, fixed-window evaluation, and local
//! clock conversion for [`super::DayNightSchedule`].
//!
//! ## What This Module Owns
//! - [`compute_solar_window`]: NOAA General Solar Position Equations with standard refraction
//!   zenith `90.833°` and polar-day / polar-night classification.
//! - [`evaluate_schedule`]: Instantaneous polarity evaluation and next-transition preview.
//! - [`utc_minute_and_doy_from_unix`] & [`current_local_minute_and_doy`]: Calendar conversions.
//!
//! ## What This Module Does NOT Own
//! - Schedule validation, persistence, timers, or UI rendering.
//!
//! ## Numerical & Safety Invariants
//! - All `cos_ha` inputs to `acos()` are clamped to `[-1.0, 1.0]` so extreme latitudes or `NaN`
//!   never propagate `NaN`.
//! - `libc::localtime_r` is used with a stack-local `MaybeUninit<libc::tm>` and falls back to
//!   pure-Rust UTC arithmetic on failure or out-of-range fields.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::tokens::ColorMode;

use super::{DayNightSchedule, MINUTES_PER_DAY, PolarState, ScheduleEvaluation, SolarWindow};

/// Compute NOAA approximate sunrise, sunset, and solar noon (minutes after local solar midnight)
/// for `latitude_deg` (`-90..=90`) and `day_of_year` (`1..=366`).
///
/// Uses the NOAA General Solar Position Equations with standard refraction zenith `90.833°`.
/// Never produces `NaN`: polar latitudes cleanly return [`PolarState::PolarDay`] or
/// [`PolarState::PolarNight`].
pub fn compute_solar_window(latitude_deg: f64, day_of_year: u16) -> SolarWindow {
    let lat = if latitude_deg.is_finite() {
        latitude_deg.clamp(-89.9, 89.9)
    } else {
        0.0
    };
    let doy = day_of_year.clamp(1, 366);
    let gamma = (2.0 * std::f64::consts::PI / 365.0) * (f64::from(doy) - 1.0);

    // Equation of time in minutes.
    let eqtime = 229.18
        * (0.000_075
            + 0.001_868 * gamma.cos()
            - 0.032_077 * gamma.sin()
            - 0.014_615 * (2.0 * gamma).cos()
            - 0.040_849 * (2.0 * gamma).sin());

    // Solar declination angle in radians.
    let decl = 0.006_918
        - 0.399_912 * gamma.cos()
        + 0.070_257 * gamma.sin()
        - 0.006_758 * (2.0 * gamma).cos()
        + 0.000_907 * (2.0 * gamma).sin()
        - 0.002_697 * (3.0 * gamma).cos()
        + 0.001_48 * (3.0 * gamma).sin();

    // Solar noon anchored to local solar time (`720` min = 12:00) adjusted by equation of time.
    let noon_raw = (720.0 - eqtime).round().rem_euclid(f64::from(MINUTES_PER_DAY)) as u16;

    let lat_rad = lat.to_radians();
    let zenith_rad = 90.833_f64.to_radians();
    let denom = lat_rad.cos() * decl.cos();
    if denom.abs() < 1e-6 {
        let same_hemisphere = (lat >= 0.0 && decl >= 0.0) || (lat < 0.0 && decl < 0.0);
        return SolarWindow {
            sunrise_min: None,
            sunset_min: None,
            solar_noon_min: noon_raw,
            polar_state: if same_hemisphere {
                PolarState::PolarDay
            } else {
                PolarState::PolarNight
            },
        };
    }

    let cos_ha = (zenith_rad.cos() / denom) - lat_rad.tan() * decl.tan();
    if cos_ha <= -1.0 {
        return SolarWindow {
            sunrise_min: None,
            sunset_min: None,
            solar_noon_min: noon_raw,
            polar_state: PolarState::PolarDay,
        };
    }
    if cos_ha >= 1.0 {
        return SolarWindow {
            sunrise_min: None,
            sunset_min: None,
            solar_noon_min: noon_raw,
            polar_state: PolarState::PolarNight,
        };
    }

    let ha_deg = cos_ha.clamp(-1.0, 1.0).acos().to_degrees();
    let half_day_min = 4.0 * ha_deg;
    let sunrise = (720.0 - half_day_min - eqtime)
        .round()
        .rem_euclid(f64::from(MINUTES_PER_DAY)) as u16;
    let sunset = (720.0 + half_day_min - eqtime)
        .round()
        .rem_euclid(f64::from(MINUTES_PER_DAY)) as u16;

    SolarWindow {
        sunrise_min: Some(sunrise),
        sunset_min: Some(sunset),
        solar_noon_min: noon_raw,
        polar_state: PolarState::Normal,
    }
}

fn eval_fixed_window(now_min: u16, day_start_min: u16, night_start_min: u16) -> ScheduleEvaluation {
    let now = now_min % MINUTES_PER_DAY;
    let ds = day_start_min % MINUTES_PER_DAY;
    let ns = night_start_min % MINUTES_PER_DAY;
    if ds == ns {
        return ScheduleEvaluation {
            target_mode: None,
            next_transition_min: None,
            next_transition_mode: None,
            minutes_until_transition: None,
            polar_state: PolarState::Normal,
        };
    }

    let is_day = if ds < ns {
        now >= ds && now < ns
    } else {
        // Midnight wrap-around (e.g., day 22:00..06:00).
        now >= ds || now < ns
    };

    let (target_mode, next_min, next_mode) = if is_day {
        (ColorMode::Light, ns, ColorMode::Dark)
    } else {
        (ColorMode::Dark, ds, ColorMode::Light)
    };
    let delta = if next_min > now {
        next_min - now
    } else {
        MINUTES_PER_DAY - now + next_min
    };

    ScheduleEvaluation {
        target_mode: Some(target_mode),
        next_transition_min: Some(next_min),
        next_transition_mode: Some(next_mode),
        minutes_until_transition: Some(delta),
        polar_state: PolarState::Normal,
    }
}

/// Evaluate `schedule` at `local_minute_of_day` (`0..1440`) and `day_of_year` (`1..=366`).
pub fn evaluate_schedule(
    schedule: &DayNightSchedule,
    local_minute_of_day: u16,
    day_of_year: u16,
) -> ScheduleEvaluation {
    match *schedule {
        DayNightSchedule::Off => ScheduleEvaluation {
            target_mode: None,
            next_transition_min: None,
            next_transition_mode: None,
            minutes_until_transition: None,
            polar_state: PolarState::Normal,
        },
        DayNightSchedule::FixedClock {
            day_start_min,
            night_start_min,
        } => eval_fixed_window(local_minute_of_day, day_start_min, night_start_min),
        DayNightSchedule::SolarLatitude { latitude_deg } => {
            let win = compute_solar_window(latitude_deg, day_of_year);
            match win.polar_state {
                PolarState::PolarDay => ScheduleEvaluation {
                    target_mode: Some(ColorMode::Light),
                    next_transition_min: None,
                    next_transition_mode: None,
                    minutes_until_transition: None,
                    polar_state: PolarState::PolarDay,
                },
                PolarState::PolarNight => ScheduleEvaluation {
                    target_mode: Some(ColorMode::Dark),
                    next_transition_min: None,
                    next_transition_mode: None,
                    minutes_until_transition: None,
                    polar_state: PolarState::PolarNight,
                },
                PolarState::Normal => {
                    let sr = win.sunrise_min.unwrap_or(360);
                    let ss = win.sunset_min.unwrap_or(1080);
                    eval_fixed_window(local_minute_of_day, sr, ss)
                }
            }
        }
    }
}

/// Pure-Rust UTC `(minute_of_day, day_of_year)` conversion using Howard Hinnant's civil calendar
/// algorithm (Jan 1 = `1`, Dec 31 = `365`/`366`; zero external crates, zero network).
pub fn utc_minute_and_doy_from_unix(unix_secs: u64) -> (u16, u16) {
    let secs_in_day = unix_secs % 86_400;
    let minute_of_day = (secs_in_day / 60) as u16;
    let days = (unix_secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let mut y = (yoe as i64) + era * 400;
    let doy_mar = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365], 0 = Mar 1
    let mp = (5 * doy_mar + 2) / 153; // [0, 11]
    let d = (doy_mar - (153 * mp + 2) / 5 + 1) as u16; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16; // [1, 12]
    if m <= 2 {
        y += 1;
    }
    let is_leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    const DAYS_BEFORE_MONTH: [u16; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let mut doy = DAYS_BEFORE_MONTH[(m - 1) as usize] + d;
    if is_leap && m > 2 {
        doy += 1;
    }
    (minute_of_day, doy.clamp(1, 366))
}

/// Return local `(minute_of_day, day_of_year)` in-process via `libc::localtime_r`,
/// falling back safely to pure-Rust UTC math on error.
pub fn current_local_minute_and_doy() -> (u16, u16) {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let t = unix_secs as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `t` and `tm` are valid stack pointers; `localtime_r` is thread-safe and writes into `tm`.
    let res = unsafe { libc::localtime_r(&t, tm.as_mut_ptr()) };
    if !res.is_null() {
        // SAFETY: `localtime_r` returned non-null, confirming it initialized all fields of `tm`.
        let tm = unsafe { tm.assume_init() };
        if (0..24).contains(&tm.tm_hour)
            && (0..60).contains(&tm.tm_min)
            && (0..366).contains(&tm.tm_yday)
        {
            return (
                (tm.tm_hour * 60 + tm.tm_min) as u16,
                (tm.tm_yday + 1) as u16,
            );
        }
    }
    utc_minute_and_doy_from_unix(unix_secs)
}
