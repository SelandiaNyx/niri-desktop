//! Gregorian-to-Lunar date conversion and traditional/solar festival resolution (1900–2100).
//!
//! ## What This Module Owns
//! - [`gregorian_to_lunar`]: Walks the `1900-01-31` Lunar epoch offset into lunar year, month
//!   (handling leap months), day, sexagenary cycle (干支) / Zodiac (生肖), solar term, and festival.
//! - `resolve_festival`: Matches major traditional Chinese lunar festivals (skipping leap months),
//!   Qingming (清明), and major Gregorian holidays in China.
//!
//! ## What This Module Does NOT Own
//! - Bitmask/label tables (`tables.rs`), civil-date / solar-term math (`solar_terms.rs`),
//!   or the [`LunarDate`] struct definition and display helpers (`mod.rs`).
//!
//! ## Isolation & Degradation Boundary
//! - Dates before `1900-01-31`, after `2100-12-31`, or invalid Gregorian dates return `None`
//!   without panicking.

use super::LunarDate;
use super::solar_terms::{days_from_civil, is_valid_gregorian_date, solar_term_for_date};
use super::tables::{
    EARTHLY_BRANCHES, HEAVENLY_STEMS, LUNAR_DAY_NAMES, LUNAR_MONTH_NAMES, ZODIAC_ZH, leap_month,
    leap_month_days, lunar_month_days, lunar_year_days,
};

fn resolve_festival(
    g_month: i32,
    g_day: i32,
    lunar_year: i32,
    lunar_month: u8,
    lunar_day: u8,
    is_leap_month: bool,
    solar_term: Option<&'static str>,
) -> Option<&'static str> {
    // Traditional Chinese lunar festivals (skip leap months per standard custom)
    if !is_leap_month {
        if lunar_month == 12 && i64::from(lunar_day) == lunar_month_days(lunar_year, 12) {
            return Some("除夕");
        }
        match (lunar_month, lunar_day) {
            (1, 1) => return Some("春节"),
            (1, 15) => return Some("元宵"),
            (2, 2) => return Some("龙抬头"),
            (5, 5) => return Some("端午"),
            (7, 7) => return Some("七夕"),
            (7, 15) => return Some("中元"),
            (8, 15) => return Some("中秋"),
            (9, 9) => return Some("重阳"),
            (12, 8) => return Some("腊八"),
            (12, 23) => return Some("小年"),
            _ => {}
        }
    }
    if solar_term == Some("清明") {
        return Some("清明");
    }
    // Major Gregorian holidays in China
    match (g_month, g_day) {
        (1, 1) => Some("元旦"),
        (5, 1) => Some("劳动节"),
        (10, 1) => Some("国庆节"),
        _ => None,
    }
}

/// Convert Gregorian `(year, month, day)` in `1900-01-31..=2100-12-31` into a [`LunarDate`].
pub fn gregorian_to_lunar(year: i32, month: i32, day: i32) -> Option<LunarDate> {
    if !(1900..=2100).contains(&year) || !is_valid_gregorian_date(year, month, day) {
        return None;
    }
    // `1900-01-31` is Lunar `1900-01-01` (庚子年正月初一).
    let base_days = days_from_civil(1900, 1, 31);
    let target_days = days_from_civil(year, month, day);
    let mut offset = target_days - base_days;
    if offset < 0 {
        return None;
    }

    let mut lunar_year = 1900_i32;
    while lunar_year <= 2100 {
        let y_days = lunar_year_days(lunar_year);
        if offset < y_days {
            break;
        }
        offset -= y_days;
        lunar_year += 1;
    }
    if lunar_year > 2100 {
        return None;
    }

    let leap = leap_month(lunar_year);
    let mut is_leap_month = false;
    let mut lunar_month = 1_u8;
    while lunar_month <= 12 {
        let m_days = if is_leap_month {
            leap_month_days(lunar_year)
        } else {
            lunar_month_days(lunar_year, lunar_month)
        };
        if offset < m_days {
            break;
        }
        offset -= m_days;
        if leap > 0 && lunar_month == leap && !is_leap_month {
            is_leap_month = true;
        } else {
            if is_leap_month {
                is_leap_month = false;
            }
            lunar_month += 1;
        }
    }
    let lunar_day = (offset + 1) as u8;
    if !(1..=12).contains(&lunar_month) || !(1..=30).contains(&lunar_day) {
        return None;
    }

    let cycle_idx = (lunar_year - 4).rem_euclid(60) as usize;
    let ganzhi_year = format!(
        "{}{}",
        HEAVENLY_STEMS[cycle_idx % 10],
        EARTHLY_BRANCHES[cycle_idx % 12]
    );
    let zodiac = ZODIAC_ZH[cycle_idx % 12];
    let base_month_name = LUNAR_MONTH_NAMES[(lunar_month - 1) as usize];
    let month_name = if is_leap_month {
        format!("闰{base_month_name}")
    } else {
        base_month_name.to_string()
    };
    let day_name = LUNAR_DAY_NAMES[(lunar_day - 1) as usize];
    let solar_term = solar_term_for_date(year, month, day);
    let festival = resolve_festival(
        month,
        day,
        lunar_year,
        lunar_month,
        lunar_day,
        is_leap_month,
        solar_term,
    );

    Some(LunarDate {
        lunar_year,
        lunar_month,
        lunar_day,
        is_leap_month,
        ganzhi_year,
        zodiac,
        month_name,
        day_name,
        solar_term,
        festival,
    })
}
