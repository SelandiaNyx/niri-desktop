//! Zero-network local clock & NOAA approximate solar day/night polarity scheduler.
//!
//! ## What This Module Owns
//! - [`DayNightSchedule`]: `Off`, `FixedClock { day_start_min, night_start_min }` (supporting
//!   midnight wrap-around), and `SolarLatitude { latitude_deg }` (NOAA declination + equation of
//!   time sunrise/sunset approximation with safe polar-day / polar-night handling).
//! - Pure local evaluation ([`evaluate_schedule`], [`compute_solar_window`]) returning target
//!   [`ColorMode`] and exact next-transition preview without any network, GPS, or daemon cost.
//! - Fault-isolated atomic persistence (`$XDG_STATE_HOME/selandia-niri/day-night-schedule.json`,
//!   mode `0600`, symlink-rejected; missing/corrupt files safely degrade to `Off`).
//!
//! ## What This Module Does NOT Own
//! - Background timers, systemd units, network geolocation, or GTK UI widgets
//!   (`selandia-studio::domains::appearance::theme_packs_schedule`).
//!
//! ## Numerical & Security Invariants
//! - All solar trigonometry clamps `cos_ha` strictly to `[-1.0, 1.0]` before `acos()`, preventing
//!   `NaN` at extreme latitudes (`±66.6°..±90°`).
//! - Uses zero external crates beyond `serde + thiserror` already in `selandia-design`.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::tokens::ColorMode;

/// Maximum minutes in a standard 24-hour day (`0..1440`).
const MINUTES_PER_DAY: u16 = 1440;

/// Maximum permitted state file size (4 KiB).
const MAX_SCHEDULE_BYTES: usize = 4 * 1024;

/// Linux `O_NOFOLLOW` open flag refusing trailing symlinks.
const O_NOFOLLOW: i32 = 0o400_000;

static SCHED_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

/// Resolve `$XDG_STATE_HOME/selandia-niri/day-night-schedule.json` (fallback `~/.local/state/...`).
pub fn default_schedule_path() -> Option<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("selandia-niri").join("day-night-schedule.json"))
}

/// Validate and normalize a [`DayNightSchedule`].
pub fn validate_schedule(schedule: &DayNightSchedule) -> Result<DayNightSchedule, DayNightScheduleError> {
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

/// Return best-effort local `(minute_of_day, day_of_year)` via system `date`, falling back safely
/// to pure-Rust UTC math when `date` is unavailable.
pub fn current_local_minute_and_doy() -> (u16, u16) {
    if let Ok(out) = Command::new("date").arg("+%H:%M:%j").output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        let parts: Vec<&str> = text.trim().split(':').collect();
        if parts.len() == 3
            && let (Ok(hh), Ok(mm), Ok(doy)) = (
                parts[0].parse::<u16>(),
                parts[1].parse::<u16>(),
                parts[2].parse::<u16>(),
            )
            && hh < 24
            && mm < 60
            && (1..=366).contains(&doy)
        {
            return (hh * 60 + mm, doy);
        }
    }
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc_minute_and_doy_from_unix(unix_secs)
}

/// Format minutes after midnight as zero-padded `HH:MM`.
pub fn format_hhmm(minute_of_day: u16) -> String {
    let m = minute_of_day % MINUTES_PER_DAY;
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn encode_schedule_json(schedule: &DayNightSchedule) -> Result<String, DayNightScheduleError> {
    let clean = validate_schedule(schedule)?;
    let body = match clean {
        DayNightSchedule::Off => "{\"kind\":\"off\"}\n".to_string(),
        DayNightSchedule::FixedClock {
            day_start_min,
            night_start_min,
        } => format!(
            "{{\"kind\":\"fixed_clock\",\"day_start_min\":{day_start_min},\"night_start_min\":{night_start_min}}}\n"
        ),
        DayNightSchedule::SolarLatitude { latitude_deg } => {
            format!("{{\"kind\":\"solar_latitude\",\"latitude_deg\":{latitude_deg:.4}}}\n")
        }
    };
    Ok(body)
}

fn decode_schedule_json(text: &str) -> Option<DayNightSchedule> {
    if text.len() > MAX_SCHEDULE_BYTES {
        return None;
    }
    let extract_str = |key: &str| -> Option<&str> {
        let needle = format!("\"{key}\":");
        let start = text.find(&needle)? + needle.len();
        let rest = text[start..].trim_start();
        let inner = rest.strip_prefix('"')?;
        let end = inner.find('"')?;
        Some(&inner[..end])
    };
    let extract_num = |key: &str| -> Option<f64> {
        let needle = format!("\"{key}\":");
        let start = text.find(&needle)? + needle.len();
        let rest = text[start..].trim_start();
        let end = rest.find([',', '}', '\n', ' ']).unwrap_or(rest.len());
        let val: f64 = rest[..end].trim().parse().ok()?;
        val.is_finite().then_some(val)
    };

    let candidate = match extract_str("kind")? {
        "off" => DayNightSchedule::Off,
        "fixed_clock" => {
            let ds = extract_num("day_start_min")?;
            let ns = extract_num("night_start_min")?;
            if !(0.0..1440.0).contains(&ds) || !(0.0..1440.0).contains(&ns) {
                return None;
            }
            DayNightSchedule::FixedClock {
                day_start_min: ds.round() as u16,
                night_start_min: ns.round() as u16,
            }
        }
        "solar_latitude" => DayNightSchedule::SolarLatitude {
            latitude_deg: extract_num("latitude_deg")?,
        },
        _ => return None,
    };
    validate_schedule(&candidate).ok()
}

/// Fault-isolated load: missing, symlinked, oversized, or corrupt files safely return [`DayNightSchedule::Off`].
pub fn load_day_night_schedule(path: &Path) -> DayNightSchedule {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return DayNightSchedule::Off;
    };
    if !meta.file_type().is_file() || meta.len() > MAX_SCHEDULE_BYTES as u64 {
        return DayNightSchedule::Off;
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
    else {
        return DayNightSchedule::Off;
    };
    let mut buf = Vec::new();
    if file
        .take((MAX_SCHEDULE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() > MAX_SCHEDULE_BYTES
    {
        return DayNightSchedule::Off;
    }
    let Ok(text) = String::from_utf8(buf) else {
        return DayNightSchedule::Off;
    };
    decode_schedule_json(&text).unwrap_or(DayNightSchedule::Off)
}

/// Atomically persist `schedule` (`0600`, symlink-rejected).
pub fn save_day_night_schedule(
    path: &Path,
    schedule: &DayNightSchedule,
) -> Result<(), DayNightScheduleError> {
    let payload = encode_schedule_json(schedule)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(DayNightScheduleError::SymlinkRejected(path.to_path_buf()));
    }
    let parent = path.parent().ok_or_else(|| {
        DayNightScheduleError::Io(format!("schedule path has no parent: {}", path.display()))
    })?;
    if !parent.as_os_str().is_empty() {
        if let Ok(meta) = fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return Err(DayNightScheduleError::SymlinkRejected(parent.to_path_buf()));
        }
        fs::create_dir_all(parent).map_err(|e| DayNightScheduleError::Io(e.to_string()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let seq = SCHED_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".day-night-{}-{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(&tmp_path)
        .map_err(|e| DayNightScheduleError::Io(e.to_string()))?;
    if let Err(err) = file.write_all(payload.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DayNightScheduleError::Io(err.to_string()));
    }
    let _ = file.sync_all();
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DayNightScheduleError::Io(err.to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_clock_handles_normal_and_midnight_wrap_around() {
        let normal = DayNightSchedule::FixedClock {
            day_start_min: 7 * 60,
            night_start_min: 19 * 60,
        };
        let e1 = evaluate_schedule(&normal, 12 * 60, 100);
        assert_eq!(e1.target_mode, Some(ColorMode::Light));
        assert_eq!(e1.next_transition_min, Some(19 * 60));
        assert_eq!(e1.next_transition_mode, Some(ColorMode::Dark));
        assert_eq!(e1.minutes_until_transition, Some(7 * 60));

        let e2 = evaluate_schedule(&normal, 23 * 60, 100);
        assert_eq!(e2.target_mode, Some(ColorMode::Dark));
        assert_eq!(e2.minutes_until_transition, Some(8 * 60));

        // Midnight wrap: Light from 22:00 through 06:00.
        let wrap = DayNightSchedule::FixedClock {
            day_start_min: 22 * 60,
            night_start_min: 6 * 60,
        };
        assert_eq!(evaluate_schedule(&wrap, 23 * 60, 1).target_mode, Some(ColorMode::Light));
        assert_eq!(evaluate_schedule(&wrap, 2 * 60, 1).target_mode, Some(ColorMode::Light));
        assert_eq!(evaluate_schedule(&wrap, 12 * 60, 1).target_mode, Some(ColorMode::Dark));
    }

    #[test]
    fn noaa_solar_handles_equinox_and_polar_extremes_without_nan() {
        // Equinox near equator: ~12h daylight.
        let eq = compute_solar_window(0.0, 80);
        assert_eq!(eq.polar_state, PolarState::Normal);
        let sr = eq.sunrise_min.unwrap();
        let ss = eq.sunset_min.unwrap();
        assert!((340..=380).contains(&sr), "equinox sunrise={sr}");
        assert!((1060..=1100).contains(&ss), "equinox sunset={ss}");

        // High Arctic summer solstice: Polar Day.
        let north_summer = compute_solar_window(78.0, 172);
        assert_eq!(north_summer.polar_state, PolarState::PolarDay);
        let ev_day = evaluate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: 78.0 }, 0, 172);
        assert_eq!(ev_day.target_mode, Some(ColorMode::Light));
        assert_eq!(ev_day.next_transition_min, None);

        // High Arctic winter solstice: Polar Night.
        let north_winter = compute_solar_window(78.0, 355);
        assert_eq!(north_winter.polar_state, PolarState::PolarNight);
        let ev_night = evaluate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: 78.0 }, 720, 355);
        assert_eq!(ev_night.target_mode, Some(ColorMode::Dark));
        assert_eq!(ev_night.next_transition_min, None);

        // NaN latitude safely handled.
        let nan_win = compute_solar_window(f64::NAN, 80);
        assert_eq!(nan_win.polar_state, PolarState::Normal);
    }

    #[test]
    fn schedule_persistence_roundtrips_and_degrades_safely_on_corrupt_or_symlink() {
        let dir = env::temp_dir().join(format!(
            "selandia-schedule-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("sched.json");
        assert_eq!(load_day_night_schedule(&path), DayNightSchedule::Off);

        let fixed = DayNightSchedule::FixedClock {
            day_start_min: 420,
            night_start_min: 1140,
        };
        save_day_night_schedule(&path, &fixed).unwrap();
        assert_eq!(load_day_night_schedule(&path), fixed);

        let solar = DayNightSchedule::SolarLatitude { latitude_deg: 39.9 };
        save_day_night_schedule(&path, &solar).unwrap();
        match load_day_night_schedule(&path) {
            DayNightSchedule::SolarLatitude { latitude_deg } => {
                assert!((latitude_deg - 39.9).abs() < 1e-3);
            }
            other => panic!("unexpected schedule: {other:?}"),
        }

        // Corrupt JSON degrades to Off.
        fs::write(&path, "{broken json").unwrap();
        assert_eq!(load_day_night_schedule(&path), DayNightSchedule::Off);

        // Symlink rejected.
        let link = dir.join("sched-link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(load_day_night_schedule(&link), DayNightSchedule::Off);
        assert!(matches!(
            save_day_night_schedule(&link, &fixed),
            Err(DayNightScheduleError::SymlinkRejected(_))
        ));

        // Deterministic UTC helper sanity across leap & non-leap boundaries.
        assert_eq!(utc_minute_and_doy_from_unix(1_704_067_200), (0, 1)); // 2024-01-01 00:00 UTC
        assert_eq!(utc_minute_and_doy_from_unix(1_709_164_800), (0, 60)); // 2024-02-29 00:00 UTC
        assert_eq!(utc_minute_and_doy_from_unix(1_709_251_200), (0, 61)); // 2024-03-01 00:00 UTC
        assert_eq!(utc_minute_and_doy_from_unix(1_735_603_200), (0, 366)); // 2024-12-31 00:00 UTC
        assert_eq!(utc_minute_and_doy_from_unix(1_767_139_200), (0, 365)); // 2025-12-31 00:00 UTC
        assert_eq!(format_hhmm(425), "07:05");

        let _ = fs::remove_dir_all(&dir);
    }
}
