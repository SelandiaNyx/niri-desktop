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

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
    )
}

fn test_is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn test_days_in_month(year: i32, month: i32) -> i32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if test_is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[test]
fn verifies_1900_and_2100_epoch_bounds_and_gregorian_century_leap_rules() {
    // Before 1900-01-31 lunar epoch and after 2100-12-31 upper bound.
    for (y, m, d) in [
        (1899, 1, 1),
        (1899, 12, 31),
        (1900, 1, 1),
        (1900, 1, 30),
        (2101, 1, 1),
        (2101, 6, 15),
        (2101, 12, 31),
    ] {
        assert_eq!(gregorian_to_lunar(y, m, d), None, "{y}-{m:02}-{d:02}");
    }
    for (y, m, d) in [
        (1899, 12, 31),
        (1900, 2, 29),
        (2100, 2, 29),
        (2101, 1, 1),
        (2101, 12, 31),
        (2026, 0, 1),
        (2026, 13, 1),
        (2026, 1, 0),
        (2026, 1, 32),
        (2026, 4, 31),
    ] {
        assert_eq!(gregorian_to_lunar(y, m, d), None, "lunar {y}-{m:02}-{d:02}");
        assert_eq!(solar_term_for_date(y, m, d), None, "term {y}-{m:02}-{d:02}");
    }

    // Early January 1900 solar terms remain valid even prior to the lunar epoch (1900-01-31).
    assert_eq!(solar_term_for_date(1900, 1, 6), Some("小寒"));
    assert_eq!(solar_term_for_date(1900, 1, 21), Some("大寒"));
    assert_eq!(gregorian_to_lunar(1900, 1, 6), None);
    assert_eq!(gregorian_to_lunar(1900, 1, 21), None);

    // Lower bound: 1900-01-31 == Lunar 1900-01-01 (庚子鼠年 正月初一 春节).
    let start = gregorian_to_lunar(1900, 1, 31).unwrap();
    assert_eq!(start.lunar_year, 1900);
    assert_eq!(start.lunar_month, 1);
    assert_eq!(start.lunar_day, 1);
    assert!(!start.is_leap_month);
    assert_eq!(start.ganzhi_year, "庚子");
    assert_eq!(start.zodiac, "鼠");
    assert_eq!(start.festival, Some("春节"));
    assert_eq!(start.full_zh_label(), "农历庚子鼠年 正月初一 · 春节");
    assert_eq!(start.full_en_label(), "Lunar Jan 1");

    // Gregorian century leap rules: 2000-02-29 valid, 1900/2100 transition Feb 28 -> Mar 1.
    let leap2000 = gregorian_to_lunar(2000, 2, 29).unwrap();
    assert_eq!(leap2000.lunar_year, 2000);
    assert_eq!(leap2000.lunar_month, 1);
    assert_eq!(leap2000.lunar_day, 25);
    assert_eq!(leap2000.ganzhi_year, "庚辰");
    assert_eq!(leap2000.zodiac, "龙");
    assert_eq!(leap2000.full_zh_label(), "农历庚辰龙年 正月廿五");

    let y1900_feb28 = gregorian_to_lunar(1900, 2, 28).unwrap();
    let y1900_mar01 = gregorian_to_lunar(1900, 3, 1).unwrap();
    assert_eq!((y1900_feb28.lunar_month, y1900_feb28.lunar_day), (1, 29));
    assert_eq!((y1900_mar01.lunar_month, y1900_mar01.lunar_day), (2, 1));

    let y2100_feb28 = gregorian_to_lunar(2100, 2, 28).unwrap();
    let y2100_mar01 = gregorian_to_lunar(2100, 3, 1).unwrap();
    assert_eq!((y2100_feb28.lunar_month, y2100_feb28.lunar_day), (1, 20));
    assert_eq!((y2100_mar01.lunar_month, y2100_mar01.lunar_day), (1, 21));

    // Upper bound: 2100-12-31 == Lunar 2100-12-01 (庚申猴年 腊月初一).
    let end = gregorian_to_lunar(2100, 12, 31).unwrap();
    assert_eq!(end.lunar_year, 2100);
    assert_eq!(end.lunar_month, 12);
    assert_eq!(end.lunar_day, 1);
    assert!(!end.is_leap_month);
    assert_eq!(end.ganzhi_year, "庚申");
    assert_eq!(end.zodiac, "猴");
    assert_eq!(end.solar_term, None);
    assert_eq!(end.festival, None);
    assert_eq!(end.cell_short_label(), ("腊月", false));
    assert_eq!(end.full_zh_label(), "农历庚申猴年 腊月初一");
    assert_eq!(end.full_en_label(), "Lunar Dec 1");
}

#[test]
fn verifies_leap_months_29_and_30_days_and_skips_leap_month_festivals() {
    // 1900 leap 8th month (29 days): traditional Mid-Autumn (8/15) must be skipped.
    let l1900_start = gregorian_to_lunar(1900, 9, 24).unwrap();
    assert_eq!((l1900_start.lunar_month, l1900_start.lunar_day), (8, 1));
    assert!(l1900_start.is_leap_month);
    assert_eq!(l1900_start.month_name, "闰八月");

    let l1900_mid = gregorian_to_lunar(1900, 10, 8).unwrap();
    assert!(l1900_mid.is_leap_month);
    assert_eq!((l1900_mid.lunar_month, l1900_mid.lunar_day), (8, 15));
    assert_eq!(l1900_mid.festival, None);

    let l1900_end = gregorian_to_lunar(1900, 10, 22).unwrap();
    assert!(l1900_end.is_leap_month);
    assert_eq!((l1900_end.lunar_month, l1900_end.lunar_day), (8, 29));

    // 1903 leap 5th month: Dragon Boat (5/5) must be skipped in leap month.
    let l1903_skip = gregorian_to_lunar(1903, 6, 29).unwrap();
    assert!(l1903_skip.is_leap_month);
    assert_eq!((l1903_skip.lunar_month, l1903_skip.lunar_day), (5, 5));
    assert_eq!(l1903_skip.festival, None);

    // 2017 leap 6th month (30 days): verifies regular -> leap 1..=30 -> next month transitions.
    let l2017_prev = gregorian_to_lunar(2017, 7, 22).unwrap();
    assert!(!l2017_prev.is_leap_month);
    assert_eq!((l2017_prev.lunar_month, l2017_prev.lunar_day), (6, 29));

    let l2017_start = gregorian_to_lunar(2017, 7, 23).unwrap();
    assert!(l2017_start.is_leap_month);
    assert_eq!((l2017_start.lunar_month, l2017_start.lunar_day), (6, 1));
    assert_eq!(l2017_start.solar_term, Some("大暑"));
    assert_eq!(l2017_start.full_zh_label(), "农历丁酉鸡年 闰六月初一 · 大暑");
    assert_eq!(l2017_start.cell_short_label(), ("大暑", true));

    let l2017_end = gregorian_to_lunar(2017, 8, 21).unwrap();
    assert!(l2017_end.is_leap_month);
    assert_eq!((l2017_end.lunar_month, l2017_end.lunar_day), (6, 30));
    assert_eq!(l2017_end.day_name, "三十");
    assert_eq!(l2017_end.full_zh_label(), "农历丁酉鸡年 闰六月三十");
    assert_eq!(l2017_end.full_en_label(), "Lunar Leap Jun 30");

    let l2017_next = gregorian_to_lunar(2017, 8, 22).unwrap();
    assert!(!l2017_next.is_leap_month);
    assert_eq!((l2017_next.lunar_month, l2017_next.lunar_day), (7, 1));

    // 2025 leap 6th month (29 days) adjacent boundaries.
    let l2025_prev = gregorian_to_lunar(2025, 7, 24).unwrap();
    assert!(!l2025_prev.is_leap_month);
    assert_eq!((l2025_prev.lunar_month, l2025_prev.lunar_day), (6, 30));

    let l2025_next = gregorian_to_lunar(2025, 8, 23).unwrap();
    assert!(!l2025_next.is_leap_month);
    assert_eq!((l2025_next.lunar_month, l2025_next.lunar_day), (7, 1));
}

#[test]
fn verifies_all_24_solar_terms_in_2026_and_boundary_years() {
    let expected_2026: [(i32, i32, &str); 24] = [
        (1, 5, "小寒"),
        (1, 20, "大寒"),
        (2, 4, "立春"),
        (2, 19, "雨水"),
        (3, 6, "惊蛰"),
        (3, 21, "春分"),
        (4, 5, "清明"),
        (4, 20, "谷雨"),
        (5, 6, "立夏"),
        (5, 21, "小满"),
        (6, 6, "芒种"),
        (6, 22, "夏至"),
        (7, 7, "小暑"),
        (7, 23, "大暑"),
        (8, 8, "立秋"),
        (8, 23, "处暑"),
        (9, 8, "白露"),
        (9, 23, "秋分"),
        (10, 8, "寒露"),
        (10, 24, "霜降"),
        (11, 8, "立冬"),
        (11, 22, "小雪"),
        (12, 7, "大雪"),
        (12, 22, "冬至"),
    ];
    for (m, d, name) in expected_2026 {
        assert_eq!(
            solar_term_for_date(2026, m, d),
            Some(name),
            "2026-{m:02}-{d:02}"
        );
    }
    for (m, d) in [(1, 4), (1, 6), (6, 21), (12, 21), (12, 23)] {
        assert_eq!(solar_term_for_date(2026, m, d), None, "2026-{m:02}-{d:02}");
    }

    // Ensure every boundary/reference year emits all 24 distinct solar terms in order.
    let expected_order: [&str; 24] = [
        "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种",
        "夏至", "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪",
        "大雪", "冬至",
    ];
    for year in [1900, 2000, 2026, 2100] {
        let mut found = Vec::new();
        for month in 1..=12 {
            for day in 1..=test_days_in_month(year, month) {
                if let Some(term) = solar_term_for_date(year, month, day) {
                    found.push(term);
                }
            }
        }
        assert_eq!(found.as_slice(), expected_order.as_slice(), "year {year}");
    }
    assert_eq!(solar_term_for_date(1900, 12, 22), Some("冬至"));
    assert_eq!(solar_term_for_date(2100, 1, 5), Some("小寒"));
    assert_eq!(solar_term_for_date(2100, 12, 22), Some("冬至"));
}

#[test]
fn verifies_all_festivals_eve_variants_and_label_precedence() {
    let cases: [(i32, i32, i32, &str); 15] = [
        (2026, 1, 1, "元旦"),
        (2026, 1, 26, "腊八"),
        (2026, 2, 10, "小年"),
        (2026, 2, 16, "除夕"), // 29-day lunar Dec (2025-12-29)
        (2026, 2, 17, "春节"),
        (2026, 3, 3, "元宵"),
        (2026, 3, 20, "龙抬头"),
        (2026, 4, 5, "清明"),
        (2026, 5, 1, "劳动节"),
        (2026, 6, 19, "端午"),
        (2026, 8, 19, "七夕"),
        (2026, 8, 27, "中元"),
        (2026, 9, 25, "中秋"),
        (2026, 10, 1, "国庆节"),
        (2026, 10, 18, "重阳"),
    ];
    for (y, m, d, expected) in cases {
        let ld = gregorian_to_lunar(y, m, d).unwrap();
        assert_eq!(ld.festival, Some(expected), "{y}-{m:02}-{d:02}");
        assert_eq!(ld.cell_short_label(), (expected, true));
    }

    // 30-day lunar Dec New Year's Eve (2029-12-30).
    let eve30 = gregorian_to_lunar(2030, 2, 2).unwrap();
    assert_eq!(eve30.lunar_year, 2029);
    assert_eq!(eve30.lunar_month, 12);
    assert_eq!(eve30.lunar_day, 30);
    assert_eq!(eve30.festival, Some("除夕"));
    assert_eq!(eve30.full_zh_label(), "农历己酉鸡年 腊月三十 · 除夕");

    // Qingming matches both festival and solar_term and must not duplicate in full_zh_label.
    let qm = gregorian_to_lunar(2026, 4, 5).unwrap();
    assert_eq!(qm.festival, Some("清明"));
    assert_eq!(qm.solar_term, Some("清明"));
    assert_eq!(qm.full_zh_label(), "农历丙午马年 二月十八 · 清明");
    assert_eq!(qm.full_zh_label().matches("清明").count(), 1);

    // Festival + distinct solar term: festival wins cell_short_label and both appear in full_zh_label.
    let overlap1 = gregorian_to_lunar(2023, 6, 22).unwrap();
    assert_eq!(overlap1.festival, Some("端午"));
    assert_eq!(overlap1.solar_term, Some("夏至"));
    assert_eq!(overlap1.cell_short_label(), ("端午", true));
    assert_eq!(
        overlap1.full_zh_label(),
        "农历癸卯兔年 五月初五 · 端午 · 夏至"
    );

    let overlap2 = gregorian_to_lunar(2034, 2, 19).unwrap();
    assert_eq!(overlap2.festival, Some("春节"));
    assert_eq!(overlap2.solar_term, Some("雨水"));
    assert_eq!(overlap2.cell_short_label(), ("春节", true));
    assert_eq!(
        overlap2.full_zh_label(),
        "农历甲寅虎年 正月初一 · 春节 · 雨水"
    );
}

#[test]
fn verifies_zh_and_en_formatting_purity_across_full_1900_to_2100_range() {
    for year in 1900..=2100 {
        for month in 1..=12 {
            for day in 1..=test_days_in_month(year, month) {
                if year == 1900 && month == 1 && day < 31 {
                    assert_eq!(gregorian_to_lunar(year, month, day), None);
                    continue;
                }
                let ld = gregorian_to_lunar(year, month, day).unwrap();
                assert!((1..=12).contains(&ld.lunar_month));
                assert!((1..=30).contains(&ld.lunar_day));

                let en = ld.full_en_label();
                assert!(en.starts_with("Lunar "), "bad en prefix: {en}");
                assert!(en.is_ascii(), "non-ASCII in en_US label: {en}");
                assert!(
                    !en.chars().any(is_cjk_char),
                    "CJK leaked into en_US label: {en}"
                );

                let zh = ld.full_zh_label();
                assert!(zh.starts_with("农历"), "bad zh prefix: {zh}");
                assert!(
                    !zh.chars().any(|c| c.is_ascii_alphabetic()),
                    "ASCII letters leaked into zh_CN label: {zh}"
                );
            }
        }
    }

    // Defensive fallback when LunarDate is constructed with an out-of-range month index.
    let invalid = LunarDate {
        lunar_year: 2026,
        lunar_month: 13,
        lunar_day: 1,
        is_leap_month: false,
        ganzhi_year: "丙午".into(),
        zodiac: "马",
        month_name: "正月".into(),
        day_name: "初一",
        solar_term: None,
        festival: None,
    };
    assert_eq!(invalid.full_en_label(), "Lunar ? 1");
    assert!(invalid.full_en_label().is_ascii());
}

#[test]
fn verifies_invalid_negative_and_extreme_date_inputs_never_panic() {
    for (y, m, d) in [
        (i32::MIN, 1, 1),
        (i32::MAX, 12, 31),
        (0, 1, 1),
        (-1, 6, 15),
        (2026, i32::MIN, 1),
        (2026, i32::MAX, 1),
        (2026, -1, 1),
        (2026, 6, i32::MIN),
        (2026, 6, i32::MAX),
        (2026, 6, -5),
        (2026, 2, 30),
        (2026, 11, 31),
    ] {
        assert_eq!(
            gregorian_to_lunar(y, m, d),
            None,
            "lunar should reject ({y}, {m}, {d})"
        );
        assert_eq!(
            solar_term_for_date(y, m, d),
            None,
            "solar_term should reject ({y}, {m}, {d})"
        );
    }
}

#[test]
fn verifies_sexagenary_60_year_cycle_and_monotonic_lunar_day_stepping() {
    // 1900-01-31 is 庚子鼠年; 60 lunar years later (1960-01-28) is 庚子鼠年 again.
    let y1900 = gregorian_to_lunar(1900, 1, 31).unwrap();
    let y1960 = gregorian_to_lunar(1960, 1, 28).unwrap();
    assert_eq!(y1900.lunar_year, 1900);
    assert_eq!(y1960.lunar_year, 1960);
    assert_eq!((y1960.lunar_month, y1960.lunar_day), (1, 1));
    assert_eq!(y1900.ganzhi_year, y1960.ganzhi_year);
    assert_eq!(y1900.zodiac, y1960.zodiac);

    // Every day across 2025 (a leap-6th-month year) advances cleanly by +1 or rolls over to day 1.
    let mut prev = gregorian_to_lunar(2025, 1, 1).unwrap();
    for month in 1..=12 {
        for day in 1..=test_days_in_month(2025, month) {
            if month == 1 && day == 1 {
                continue;
            }
            let cur = gregorian_to_lunar(2025, month, day).unwrap();
            if cur.lunar_day == 1 {
                assert!(
                    prev.lunar_day == 29 || prev.lunar_day == 30,
                    "month ended on {} at 2025-{month:02}-{day:02}",
                    prev.lunar_day
                );
            } else {
                assert_eq!(cur.lunar_day, prev.lunar_day + 1);
                assert_eq!(cur.lunar_month, prev.lunar_month);
                assert_eq!(cur.is_leap_month, prev.is_leap_month);
            }
            prev = cur;
        }
    }
}

#[test]
fn verifies_cell_short_label_priority_and_day_boundary_names() {
    // Regular non-festival, non-term day returns its day_name without highlight.
    let regular = gregorian_to_lunar(2026, 12, 20).unwrap();
    assert_eq!(regular.cell_short_label(), ("十二", false));

    // Month day 1 without festival/solar term returns month_name without highlight.
    let first = gregorian_to_lunar(2026, 12, 9).unwrap();
    assert_eq!(first.lunar_day, 1);
    assert_eq!(first.festival, None);
    assert_eq!(first.solar_term, None);
    assert_eq!(first.cell_short_label(), (first.month_name.as_str(), false));

    // Milestone day names: 初十, 十一, 二十, 廿一, 三十.
    let mut seen_days = Vec::new();
    for day in 1..=31 {
        if let Some(ld) = gregorian_to_lunar(2025, 7, day) {
            seen_days.push((ld.lunar_day, ld.day_name));
        }
    }
    for (num, name) in [(10, "初十"), (11, "十一"), (20, "二十"), (21, "廿一"), (30, "三十")] {
        assert!(
            seen_days.contains(&(num, name)),
            "expected ({num}, {name}) in {seen_days:?}"
        );
    }
}
