//! Unit tests for the Chinese Lunar Calendar, 24 Solar Terms, and festival resolver.
//!
//! ## What This Module Owns
//! - Regression checks against authoritative Chinese lunar dates (2024–2027), leap-month
//!   boundaries, solar terms, localized label formatting, and out-of-range/invalid inputs.
//!
//! ## What This Module Does NOT Own
//! - Production calendar math (`tables.rs`, `solar_terms.rs`, `convert.rs`).
//!
//! ## Isolation & Degradation Boundary
//! - Pure in-memory tests with zero filesystem, IPC, or host-timezone dependencies.

use super::*;

#[test]
fn verifies_authoritative_chinese_lunar_dates_2024_to_2027() {
    // 2024-02-10: 甲辰龙年 正月初一 春节
    let sf24 = gregorian_to_lunar(2024, 2, 10).unwrap();
    assert_eq!(sf24.lunar_year, 2024);
    assert_eq!(sf24.lunar_month, 1);
    assert_eq!(sf24.lunar_day, 1);
    assert!(!sf24.is_leap_month);
    assert_eq!(sf24.ganzhi_year, "甲辰");
    assert_eq!(sf24.zodiac, "龙");
    assert_eq!(sf24.festival, Some("春节"));
    assert_eq!(sf24.cell_short_label(), ("春节", true));

    // 2025-01-28: 甲辰年 腊月廿九 除夕 (2024 lunar Dec has 29 days)
    let eve25 = gregorian_to_lunar(2025, 1, 28).unwrap();
    assert_eq!(eve25.lunar_year, 2024);
    assert_eq!(eve25.lunar_month, 12);
    assert_eq!(eve25.festival, Some("除夕"));

    // 2025-01-29: 乙巳蛇年 正月初一 春节
    let sf25 = gregorian_to_lunar(2025, 1, 29).unwrap();
    assert_eq!(sf25.lunar_year, 2025);
    assert_eq!(sf25.lunar_month, 1);
    assert_eq!(sf25.lunar_day, 1);
    assert_eq!(sf25.ganzhi_year, "乙巳");
    assert_eq!(sf25.zodiac, "蛇");

    // 2025-07-25: 乙巳年 闰六月初一 (2025 leap 6th month, 29 days -> ends 2025-08-22)
    let leap_start = gregorian_to_lunar(2025, 7, 25).unwrap();
    assert_eq!(leap_start.lunar_year, 2025);
    assert_eq!(leap_start.lunar_month, 6);
    assert_eq!(leap_start.lunar_day, 1);
    assert!(leap_start.is_leap_month);
    assert_eq!(leap_start.month_name, "闰六月");
    assert_eq!(leap_start.cell_short_label(), ("闰六月", false));

    let leap_end = gregorian_to_lunar(2025, 8, 22).unwrap();
    assert!(leap_end.is_leap_month);
    assert_eq!(leap_end.lunar_month, 6);
    assert_eq!(leap_end.lunar_day, 29);

    // 2026-02-17: 丙午马年 正月初一 春节
    let sf26 = gregorian_to_lunar(2026, 2, 17).unwrap();
    assert_eq!(sf26.lunar_year, 2026);
    assert_eq!(sf26.lunar_month, 1);
    assert_eq!(sf26.lunar_day, 1);
    assert_eq!(sf26.ganzhi_year, "丙午");
    assert_eq!(sf26.zodiac, "马");
    assert_eq!(sf26.festival, Some("春节"));

    // 2026-09-25: 丙午年 八月十五 中秋
    let ma26 = gregorian_to_lunar(2026, 9, 25).unwrap();
    assert_eq!(ma26.lunar_year, 2026);
    assert_eq!(ma26.lunar_month, 8);
    assert_eq!(ma26.lunar_day, 15);
    assert_eq!(ma26.festival, Some("中秋"));

    // 2026-12-20: 丙午年 冬月十二
    let dec20 = gregorian_to_lunar(2026, 12, 20).unwrap();
    assert_eq!(dec20.lunar_year, 2026);
    assert_eq!(dec20.lunar_month, 11);
    assert_eq!(dec20.lunar_day, 12);
    assert_eq!(dec20.month_name, "冬月");
    assert_eq!(dec20.day_name, "十二");
    assert_eq!(dec20.full_zh_label(), "农历丙午马年 冬月十二");

    // 2026-12-22: 冬至
    let dz26 = gregorian_to_lunar(2026, 12, 22).unwrap();
    assert_eq!(dz26.solar_term, Some("冬至"));
    assert_eq!(dz26.cell_short_label(), ("冬至", true));

    // 2027-02-06: 丁未羊年 正月初一 春节
    let sf27 = gregorian_to_lunar(2027, 2, 6).unwrap();
    assert_eq!(sf27.lunar_year, 2027);
    assert_eq!(sf27.lunar_month, 1);
    assert_eq!(sf27.lunar_day, 1);
    assert_eq!(sf27.ganzhi_year, "丁未");
    assert_eq!(sf27.zodiac, "羊");
}

#[test]
fn gracefully_handles_invalid_and_out_of_range_dates() {
    assert_eq!(gregorian_to_lunar(1899, 12, 31), None);
    assert_eq!(gregorian_to_lunar(1900, 1, 30), None);
    assert_eq!(gregorian_to_lunar(2101, 1, 1), None);
    assert_eq!(gregorian_to_lunar(2026, 2, 29), None);
    assert_eq!(gregorian_to_lunar(2026, 13, 1), None);
    assert!(gregorian_to_lunar(1900, 1, 31).is_some());
    assert!(gregorian_to_lunar(2100, 12, 31).is_some());
    assert_eq!(solar_term_for_date(1899, 12, 31), None);
    assert_eq!(solar_term_for_date(2101, 1, 1), None);
    assert_eq!(solar_term_for_date(2026, 2, 29), None);
}

#[test]
fn formats_english_labels_without_cjk_and_appends_solar_term_in_zh() {
    let dec20 = gregorian_to_lunar(2026, 12, 20).unwrap();
    assert_eq!(dec20.full_en_label(), "Lunar Nov 12");
    assert!(dec20.full_en_label().is_ascii());

    let leap_start = gregorian_to_lunar(2025, 7, 25).unwrap();
    assert_eq!(leap_start.full_en_label(), "Lunar Leap Jun 1");
    assert!(leap_start.full_en_label().is_ascii());

    let dz26 = gregorian_to_lunar(2026, 12, 22).unwrap();
    assert_eq!(dz26.full_zh_label(), "农历丙午马年 冬月十四 · 冬至");
    assert_eq!(solar_term_for_date(2026, 12, 22), Some("冬至"));
}
