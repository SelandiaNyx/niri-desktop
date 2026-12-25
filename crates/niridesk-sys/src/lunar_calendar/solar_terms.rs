//! Proleptic Gregorian civil-date math and 24 Solar Terms (二十四节气) resolver (UTC+8).
//!
//! ## What This Module Owns
//! - Howard Hinnant civil-date <-> epoch-day conversions (`days_from_civil`, `civil_from_days`)
//!   and Gregorian calendar validity checks (`is_valid_gregorian_date`).
//! - [`solar_term_for_date`]: Resolves the Chinese 24 Solar Term (`小寒`..`冬至`) falling on a
//!   given Gregorian date in Beijing time (UTC+8) within `1900..=2100`.
//!
//! ## What This Module Does NOT Own
//! - Lunar year bitmasks (`tables.rs`) or lunar month/day/festival resolution (`convert.rs`).
//!
//! ## Isolation & Degradation Boundary
//! - Years outside `1900..=2100` or invalid Gregorian dates (e.g. Feb 29 on a non-leap year)
//!   return `None` cleanly without panicking.

use super::tables::{SOLAR_TERM_NAMES, SOLAR_TERM_OFFSETS_MIN};

/// Howard Hinnant's civil-date-to-days-since-1970-01-01 conversion (proleptic Gregorian).
pub(super) fn days_from_civil(y: i32, m: i32, d: i32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`]: convert days since `1970-01-01` to Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u8, d as u8)
}

/// Returns `true` when `(year, month, day)` is a real date on the proleptic Gregorian calendar.
pub(super) fn is_valid_gregorian_date(year: i32, month: i32, day: i32) -> bool {
    if !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_d = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    day <= max_d
}

/// Compute the Chinese 24 Solar Term (`小寒`..`冬至`) for Gregorian `(year, month, day)` in Beijing time (UTC+8).
pub fn solar_term_for_date(year: i32, month: i32, day: i32) -> Option<&'static str> {
    if !(1900..=2100).contains(&year) || !is_valid_gregorian_date(year, month, day) {
        return None;
    }
    // Two solar terms fall in each Gregorian month: indices `(month - 1) * 2` and `(month - 1) * 2 + 1`.
    // Base epoch: `1900-01-06 02:05:00 UTC` = `-2208549300_000 ms` -> shifted to UTC+8 (`+28_800_000 ms`).
    const EPOCH_1900_XIAOHAN_CST_MS: f64 = -2_208_549_300_000.0 + 28_800_000.0;
    const TROPICAL_YEAR_MS: f64 = 31_556_925_974.7;
    const MS_PER_DAY: f64 = 86_400_000.0;

    let base_idx = ((month - 1) * 2) as usize;
    for offset in 0..2 {
        let term_idx = base_idx + offset;
        let term_ms = EPOCH_1900_XIAOHAN_CST_MS
            + TROPICAL_YEAR_MS * f64::from(year - 1900)
            + (SOLAR_TERM_OFFSETS_MIN[term_idx] as f64) * 60_000.0;
        let day_num = (term_ms / MS_PER_DAY).floor() as i64;
        let (ty, tm, td) = civil_from_days(day_num);
        if ty == year && i32::from(tm) == month && i32::from(td) == day {
            return Some(SOLAR_TERM_NAMES[term_idx]);
        }
    }
    None
}
