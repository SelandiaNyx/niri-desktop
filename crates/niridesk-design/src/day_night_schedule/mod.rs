//! Zero-network local clock & NOAA approximate solar day/night polarity scheduler.
//!
//! ## What This Module Owns
//! - Submodule split:
//!   - `mod.rs`: Public schedule types, [`validate_schedule`], [`format_hhmm`], and thin re-exports.
//!   - `solar.rs`: Pure NOAA sunrise/sunset math, window evaluation, and local clock conversion.
//!   - `persistence.rs`: Strict-absolute XDG path resolution, zero-TOCTOU `O_NOFOLLOW | O_NONBLOCK`
//!     bounded loading, hardened JSON decoding, and symlink-safe atomic persistence.
//!   - `tests.rs`: Unit tests for clock math, polar extremes, XDG validation, and I/O hardening.
//!
//! ## What This Module Does NOT Own
//! - Background timers, systemd units, network geolocation, or GTK UI widgets
//!   (`niridesk-studio::domains::appearance::theme_packs_schedule`).
//!
//! ## Numerical & Security Invariants
//! - All solar trigonometry clamps `cos_ha` strictly to `[-1.0, 1.0]` before `acos()`, preventing
//!   `NaN` at extreme latitudes (`±66.6°..±90°`).
//! - Uses zero external crates beyond `libc + serde + thiserror` already in `niridesk-design`.

mod persistence;
mod solar;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::tokens::ColorMode;

pub use self::persistence::{
    default_schedule_path, load_day_night_schedule, save_day_night_schedule,
};
pub use self::solar::{
    compute_solar_window, current_local_minute_and_doy, evaluate_schedule,
    utc_minute_and_doy_from_unix,
};

/// Maximum minutes in a standard 24-hour day (`0..1440`).
pub(super) const MINUTES_PER_DAY: u16 = 1440;

/// Errors emitted when validating or saving a [`DayNightSchedule`].
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DayNightScheduleError {
    #[error("invalid schedule: {0}")]
    Invalid(String),

    #[error("symlink path rejected for safety: {0}")]
    SymlinkRejected(PathBuf),

    #[error("schedule I/O error: {0}")]
    Io(String),
}

/// Day/night automatic polarity scheduling mode (100% local, zero network).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DayNightSchedule {
    #[default]
    Off,
    FixedClock {
        day_start_min: u16,
        night_start_min: u16,
    },
    SolarLatitude {
        latitude_deg: f64,
    },
}

/// High-latitude solar daylight classification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolarState {
    #[default]
    Normal,
    PolarDay,
    PolarNight,
}

/// Computed NOAA approximate solar sunrise/sunset window for a given latitude and day-of-year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SolarWindow {
    pub sunrise_min: Option<u16>,
    pub sunset_min: Option<u16>,
    pub solar_noon_min: u16,
    pub polar_state: PolarState,
}

/// Instantaneous evaluation of a [`DayNightSchedule`] for a given local time and day-of-year.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleEvaluation {
    pub target_mode: Option<ColorMode>,
    pub next_transition_min: Option<u16>,
    pub next_transition_mode: Option<ColorMode>,
    pub minutes_until_transition: Option<u16>,
    pub polar_state: PolarState,
}

/// Validate and normalize a [`DayNightSchedule`].
pub fn validate_schedule(
    schedule: &DayNightSchedule,
) -> Result<DayNightSchedule, DayNightScheduleError> {
    match *schedule {
        DayNightSchedule::Off => Ok(DayNightSchedule::Off),
        DayNightSchedule::FixedClock {
            day_start_min,
            night_start_min,
        } => {
            if day_start_min >= MINUTES_PER_DAY || night_start_min >= MINUTES_PER_DAY {
                return Err(DayNightScheduleError::Invalid(
                    "minutes must be in 0..1440".to_string(),
                ));
            }
            if day_start_min == night_start_min {
                return Err(DayNightScheduleError::Invalid(
                    "day_start_min and night_start_min must differ".to_string(),
                ));
            }
            Ok(DayNightSchedule::FixedClock {
                day_start_min,
                night_start_min,
            })
        }
        DayNightSchedule::SolarLatitude { latitude_deg } => {
            if !latitude_deg.is_finite() || !(-90.0..=90.0).contains(&latitude_deg) {
                return Err(DayNightScheduleError::Invalid(
                    "latitude_deg must be finite within -90.0..=90.0".to_string(),
                ));
            }
            Ok(DayNightSchedule::SolarLatitude {
                latitude_deg: latitude_deg.clamp(-89.9, 89.9),
            })
        }
    }
}

/// Format minutes after midnight as zero-padded `HH:MM`.
pub fn format_hhmm(minute_of_day: u16) -> String {
    let m = minute_of_day % MINUTES_PER_DAY;
    format!("{:02}:{:02}", m / 60, m % 60)
}
