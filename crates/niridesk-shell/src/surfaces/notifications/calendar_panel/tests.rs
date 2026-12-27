//! Pure-Rust unit tests for `notifications::calendar_panel` reminder parsing, Bidi/control
//! sanitization, leap-year/century calendar grids, selected-date clamping, lunar bounds, and
//! single-language copy purity.

use niridesk_design::{contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::gregorian_to_lunar;

use super::parsing::sanitize_reminder_title;
use super::{format_ymd, parse_reminder_input};
use crate::state::{
    build_month_calendar_grid, days_in_month, iso_weekday, month_en_short, step_calendar_day,
    step_year_month, weekday_short,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn reminder_input_parser_extracts_ascii_and_fullwidth_hhmm_or_all_day() {
    assert_eq!(
        parse_reminder_input("14:30 产品评审"),
        Some((Some("14:30".to_string()), "产品评审".to_string()))
    );
    assert_eq!(
        parse_reminder_input("9：05 取快递"),
        Some((Some("09:05".to_string()), "取快递".to_string()))
    );
    assert_eq!(
        parse_reminder_input("妈妈生日"),
        Some((None, "妈妈生日".to_string()))
    );
    assert_eq!(
        parse_reminder_input("25:99 invalid time stays in title"),
        Some((None, "25:99 invalid time stays in title".to_string()))
    );
    assert_eq!(parse_reminder_input("   "), None);
}

#[test]
fn reminder_input_parser_sanitizes_control_and_bidi_chars_and_rejects_empty_after_strip() {
    assert_eq!(parse_reminder_input("14:30 \x07\u{202E}"), None);
    assert_eq!(parse_reminder_input("\u{2066}\x07\u{2069}"), None);
    assert_eq!(
        parse_reminder_input("14:30 \u{202E}周会\n讨论"),
        Some((Some("14:30".to_string()), "周会 讨论".to_string()))
    );
}

#[test]
fn format_ymd_pads_years_months_and_days_canonically() {
    assert_eq!(format_ymd(2024, 2, 29), "2024-02-29");
    assert_eq!(format_ymd(2000, 1, 1), "2000-01-01");
    assert_eq!(format_ymd(1900, 12, 31), "1900-12-31");
    assert_eq!(format_ymd(2100, 2, 28), "2100-02-28");
    assert_eq!(format_ymd(999, 3, 5), "0999-03-05");
}

#[test]
fn reminder_input_parser_handles_hhmm_boundaries_whitespace_and_malformed_tokens() {
    assert_eq!(
        parse_reminder_input("00:00 跨年提醒"),
        Some((Some("00:00".to_string()), "跨年提醒".to_string()))
    );
    assert_eq!(
        parse_reminder_input("0:05 凌晨"),
        Some((Some("00:05".to_string()), "凌晨".to_string()))
    );
    assert_eq!(
        parse_reminder_input("23:59 最后一分钟"),
        Some((Some("23:59".to_string()), "最后一分钟".to_string()))
    );
    assert_eq!(
        parse_reminder_input("00：00 午夜"),
        Some((Some("00:00".to_string()), "午夜".to_string()))
    );
    assert_eq!(
        parse_reminder_input("14：30\t\n  喝水"),
        Some((Some("14:30".to_string()), "喝水".to_string()))
    );

    // Out-of-range or malformed time prefixes remain inside the all-day title.
    for (raw, expected_title) in [
        ("24:00 午夜", "24:00 午夜"),
        ("12:60 越界", "12:60 越界"),
        ("9:5 单数字分钟", "9:5 单数字分钟"),
        ("009:05 三位小时", "009:05 三位小时"),
        ("12:30:45 带秒", "12:30:45 带秒"),
        ("14：30：00 会议", "14：30：00 会议"),
        ("12:30", "12:30"),
        // Trailing spaces are trimmed before splitting, so bare time stays all-day.
        ("12:30   ", "12:30"),
        ("-1:00 负数", "-1:00 负数"),
        ("ab:cd 非数字", "ab:cd 非数字"),
        ("１４:３０ 全角数字", "１４:３０ 全角数字"),
        // Leading Bidi override prevents time-token match, then gets stripped from the title.
        ("  \u{202E}14:30 会议", "14:30 会议"),
    ] {
        assert_eq!(
            parse_reminder_input(raw),
            Some((None, expected_title.to_string())),
            "input {raw:?}"
        );
    }
}

#[test]
fn reminder_title_sanitizer_strips_all_17_bidi_and_handles_all_65_controls() {
    for ch in ALL_17_BIDI {
        let wrapped = format!("x{ch}y");
        assert_eq!(sanitize_reminder_title(&wrapped), "xy", "bidi {ch:?}");
        let solo = ch.to_string();
        assert_eq!(sanitize_reminder_title(&solo), "", "solo {ch:?}");
        assert_eq!(parse_reminder_input(&solo), None, "parse solo {ch:?}");
        assert_eq!(
            parse_reminder_input(&format!("14:30 {ch}")),
            None,
            "parse after time {ch:?}"
        );
    }

    let mut count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        count += 1;
        let wrapped = format!("a{ch}b");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_reminder_title(&wrapped), expected, "ctrl {ch:?}");
    }
    assert_eq!(count, 65);

    assert_eq!(
        sanitize_reminder_title("  \u{00A0}早会\u{2003}\u{3000}同步  "),
        "早会 同步"
    );
    assert_eq!(parse_reminder_input(" \t\r\n\u{00A0}\u{3000} "), None);

    // `sanitize_reminder_title` uses `usize::MAX` so long titles are preserved intact.
    let long_title = "提醒".repeat(200);
    assert_eq!(sanitize_reminder_title(&long_title), long_title);
}

#[test]
fn calendar_leap_year_and_century_rules_cover_1900_2000_2024_2026_and_2100() {
    // Century non-leap years (1900, 2100) vs 400-year leap years (2000, 2400).
    for (year, feb_days) in [
        (1900, 28_u8),
        (2000, 29),
        (2023, 28),
        (2024, 29),
        (2025, 28),
        (2026, 28),
        (2028, 29),
        (2100, 28),
        (2400, 29),
    ] {
        let expected = [31, feb_days, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        for m in 1..=12_i32 {
            assert_eq!(
                days_in_month(year, m),
                expected[(m - 1) as usize],
                "{year}-{m:02}"
            );
        }
    }

    for (y, m, d, expected_iso) in [
        (1900, 1, 1, 1_u8),
        (1900, 2, 28, 3),
        (1900, 3, 1, 4),
        (2000, 1, 1, 6),
        (2000, 2, 29, 2),
        (2000, 3, 1, 3),
        (2021, 2, 1, 1),
        (2024, 2, 29, 4),
        (2024, 3, 1, 5),
        (2026, 2, 1, 7),
        (2100, 2, 28, 7),
        (2100, 3, 1, 1),
    ] {
        assert_eq!(iso_weekday(y, m, d), expected_iso, "{y}-{m:02}-{d:02}");
    }
}

#[test]
fn calendar_grids_at_leap_and_century_boundaries_are_contiguous_42_cell_monday_first() {
    for (year, month) in [
        (1900, 1),
        (1900, 2),
        (1900, 3),
        (2000, 2),
        (2000, 3),
        (2021, 2),
        (2024, 2),
        (2024, 12),
        (2025, 1),
        (2026, 2),
        (2100, 2),
        (2100, 3),
        (2100, 12),
    ] {
        let cells = build_month_calendar_grid(year, month);
        let cur_days = days_in_month(year, month);
        let (prev_y, prev_m) = step_year_month(year, month, -1);
        let (next_y, next_m) = step_year_month(year, month, 1);

        // Monday-first alignment across all 6 week rows.
        for (idx, cell) in cells.iter().enumerate() {
            let expected_dow = ((idx % 7) + 1) as u8;
            assert_eq!(
                iso_weekday(cell.year, cell.month, i32::from(cell.day)),
                expected_dow,
                "grid {year}-{month:02} idx {idx}"
            );
            if idx > 0 {
                let prev = cells[idx - 1];
                assert_eq!(
                    step_calendar_day(prev.year, prev.month, prev.day, 1),
                    (cell.year, cell.month, cell.day),
                    "grid {year}-{month:02} discontinuity at idx {idx}"
                );
            }
        }

        let leading = (iso_weekday(year, month, 1) - 1) as usize;
        for c in &cells[..leading] {
            assert!(!c.in_current_month);
            assert_eq!((c.year, c.month), (prev_y, prev_m));
        }

        let cur_slice = &cells[leading..leading + usize::from(cur_days)];
        assert_eq!(cur_slice.len(), usize::from(cur_days));
        for (offset, c) in cur_slice.iter().enumerate() {
            assert!(c.in_current_month);
            assert_eq!((c.year, c.month, c.day), (year, month, (offset + 1) as u8));
        }

        for c in &cells[leading + usize::from(cur_days)..] {
            assert!(!c.in_current_month);
            assert_eq!((c.year, c.month), (next_y, next_m));
        }

        // Mirror `grid_render.rs` week-strip selection: every current-month day maps to a valid row.
        for sel_d in 1..=cur_days {
            let week_row = cells
                .iter()
                .position(|c| c.in_current_month && c.day == sel_d)
                .map_or(0, |idx| idx / 7);
            assert!(week_row < 6);
            assert!(
                cells[week_row * 7..(week_row + 1) * 7]
                    .iter()
                    .any(|c| c.in_current_month && c.day == sel_d)
            );
        }
    }

    // Specific leading/trailing geometry checks: 2021-02 starts Monday (0 leading), 2026-02 Sunday (6).
    let feb21 = build_month_calendar_grid(2021, 2);
    assert!(feb21[0].in_current_month && feb21[0].day == 1);
    assert_eq!(feb21.iter().filter(|c| !c.in_current_month).count(), 14);

    let feb26 = build_month_calendar_grid(2026, 2);
    assert_eq!((feb26[0].year, feb26[0].month, feb26[0].day), (2026, 1, 26));
    assert!(feb26[6].in_current_month && feb26[6].day == 1);
    assert_eq!(
        (feb26[34].year, feb26[34].month, feb26[34].day),
        (2026, 3, 1)
    );
}

#[test]
fn calendar_selected_date_clamping_and_stepping_across_leap_and_century_bounds() {
    // Mirror `controls_wire.rs::select_date` and `step_month` clamping invariants.
    for (year, month, raw_day, expected) in [
        (1900, 2, 0_u8, 1_u8),
        (1900, 2, 29, 28),
        (1900, 2, 31, 28),
        (2000, 2, 31, 29),
        (2024, 2, 31, 29),
        (2026, 2, 255, 28),
        (2100, 2, 30, 28),
        (2024, 4, 31, 30),
        (2024, 1, 31, 31),
    ] {
        assert_eq!(
            raw_day.clamp(1, days_in_month(year, month)),
            expected,
            "clamp {year}-{month:02}-{raw_day}"
        );
        assert_eq!(
            raw_day.min(days_in_month(year, month)).max(1),
            expected,
            "min/max {year}-{month:02}-{raw_day}"
        );
    }

    // `step_month` clamping from Jan 31 into February across leap/century boundaries.
    for (y, m, sel_d, delta, expected) in [
        (1900, 1, 31_u8, 1, (1900, 2, 28_u8)),
        (2000, 1, 31, 1, (2000, 2, 29)),
        (2024, 1, 31, 1, (2024, 2, 29)),
        (2100, 1, 31, 1, (2100, 2, 28)),
        (2024, 12, 31, 1, (2025, 1, 31)),
        (2025, 1, 31, -1, (2024, 12, 31)),
        (2024, 1, 31, 12, (2025, 1, 31)),
        (2024, 1, 31, -13, (2022, 12, 31)),
    ] {
        let (ny, nm) = step_year_month(y, m, delta);
        let nd = sel_d.min(days_in_month(ny, nm)).max(1);
        assert_eq!((ny, nm, nd), expected);
    }

    // `step_calendar_day` across month, leap-year, century, year, and out-of-range inputs.
    assert_eq!(step_calendar_day(1900, 3, 1, -1), (1900, 2, 28));
    assert_eq!(step_calendar_day(2000, 3, 1, -1), (2000, 2, 29));
    assert_eq!(step_calendar_day(2024, 3, 1, -1), (2024, 2, 29));
    assert_eq!(step_calendar_day(2100, 3, 1, -1), (2100, 2, 28));
    assert_eq!(step_calendar_day(1999, 12, 31, 1), (2000, 1, 1));
    assert_eq!(step_calendar_day(2000, 1, 1, -1), (1999, 12, 31));
    assert_eq!(step_calendar_day(2024, 3, 0, -1), (2024, 2, 29));
    assert_eq!(step_calendar_day(2024, 2, 31, 0), (2024, 2, 29));
    assert_eq!(step_calendar_day(2024, 2, 31, 1), (2024, 3, 1));
    // Single-month hop clamps oversized deltas inside the adjacent month.
    assert_eq!(step_calendar_day(2024, 1, 31, 40), (2024, 2, 29));
    assert_eq!(step_calendar_day(2024, 3, 1, -40), (2024, 2, 1));
}

#[test]
fn lunar_boundary_gracefully_returns_none_outside_1900_to_2100() {
    assert_eq!(gregorian_to_lunar(1899, 12, 31), None);
    assert_eq!(gregorian_to_lunar(1900, 1, 30), None);
    assert_eq!(gregorian_to_lunar(2101, 1, 1), None);

    for (y, m, d) in [
        (1900, 2, 29),
        (2026, 2, 29),
        (2100, 2, 29),
        (2024, 4, 31),
        (2024, 13, 1),
        (2024, 0, 1),
    ] {
        assert_eq!(gregorian_to_lunar(y, m, d), None, "{y}-{m:02}-{d:02}");
    }

    let epoch = gregorian_to_lunar(1900, 1, 31).expect("1900-01-31 epoch");
    assert_eq!((epoch.lunar_year, epoch.lunar_month, epoch.lunar_day), (1900, 1, 1));
    assert!(gregorian_to_lunar(2000, 2, 29).is_some());
    assert!(gregorian_to_lunar(2024, 2, 29).is_some());
    assert!(gregorian_to_lunar(2100, 12, 31).is_some());
}

#[test]
fn calendar_panel_copy_and_dynamic_labels_are_strict_single_language() {
    let pairs: &[(&str, &str)] = &[
        ("上个月 ([ / PgUp)", "Previous Month ([ / PgUp)"),
        ("下个月 (] / PgDn)", "Next Month (] / PgDn)"),
        ("今天", "Today"),
        ("回到今天日期", "Jump to today (T)"),
        ("月历", "Month"),
        ("周条", "Week"),
        ("切换周条与月历视图", "Toggle week / month view (V)"),
        ("为当前选中日期添加提醒", "Add reminder for selected day (A)"),
        (
            "如 14:30 开会（不写时间为全天）",
            "e.g. 14:30 Meeting (time optional)",
        ),
        ("添加", "Add"),
        ("当日提醒", "Reminders"),
        (
            "点击 + 为当天添加提醒事项",
            "Click + or press A to add a reminder",
        ),
        ("标记为未完成", "Mark incomplete"),
        ("标记为已完成", "Mark done"),
        ("全天", "All day"),
        ("删除提醒", "Delete reminder"),
    ];

    for &(zh, en) in pairs {
        let zh_out = tr(UiLocale::ZhCn, zh, en);
        let en_out = tr(UiLocale::EnUs, zh, en);
        assert_eq!(zh_out, zh);
        assert_eq!(en_out, en);
        assert!(contains_cjk(zh_out), "zh missing CJK: {zh_out:?}");
        assert!(!contains_cjk(en_out), "en contains CJK: {en_out:?}");
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, zh_out).is_ok(),
            "zh copy failed validator: {zh_out:?}"
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, en_out).is_ok(),
            "en copy failed validator: {en_out:?}"
        );
    }

    for (zh_hdr, en_hdr) in ["一", "二", "三", "四", "五", "六", "日"]
        .into_iter()
        .zip(["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"])
    {
        assert!(contains_cjk(zh_hdr));
        assert!(!contains_cjk(en_hdr));
        assert!(validate_single_language_copy(UiLocale::ZhCn, zh_hdr).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, en_hdr).is_ok());
    }

    for dow in 1..=7 {
        let zh_wd = weekday_short(dow, UiLocale::ZhCn);
        let en_wd = weekday_short(dow, UiLocale::EnUs);
        assert!(validate_single_language_copy(UiLocale::ZhCn, zh_wd).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, en_wd).is_ok());
    }
    for m in 1..=12 {
        assert!(validate_single_language_copy(UiLocale::EnUs, month_en_short(m)).is_ok());
    }

    for (y, m, d) in [(1900, 1, 31), (2000, 2, 29), (2024, 2, 29), (2100, 12, 31)] {
        let lunar = gregorian_to_lunar(y, m, d).expect("valid lunar date");
        let zh = lunar.full_zh_label();
        let en = lunar.full_en_label();
        assert!(contains_cjk(&zh), "lunar zh missing CJK: {zh:?}");
        assert!(!contains_cjk(&en), "lunar en contains CJK: {en:?}");
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok());
    }

    for zh_dyn in ["2026年 02月", "2月28日 · 周六", "当日提醒 · 2/5", "当日提醒 · 5（已完成）", "展开其余 2 条提醒"] {
        assert!(validate_single_language_copy(UiLocale::ZhCn, zh_dyn).is_ok());
    }
    for en_dyn in ["Feb 2026", "Sat, Feb 28", "Reminders · 2/5", "Reminders · 5 (Done)", "Show 2 more"] {
        assert!(validate_single_language_copy(UiLocale::EnUs, en_dyn).is_ok());
    }
}

#[test]
fn format_ymd_handles_extreme_years_and_single_digit_components() {
    assert_eq!(format_ymd(0, 1, 1), "0000-01-01");
    assert_eq!(format_ymd(1, 2, 3), "0001-02-03");
    assert_eq!(format_ymd(9999, 12, 31), "9999-12-31");
    assert_eq!(format_ymd(10000, 1, 1), "10000-01-01");
}

#[test]
fn reminder_input_parser_handles_mixed_bidi_controls_combining_and_unicode_whitespace() {
    // Valid time prefix followed by only whitespace, controls, and Bidi markers is rejected.
    assert_eq!(parse_reminder_input("08:15 \u{200B}\u{202E}\x1b\u{00A0}\u{3000}"), None);
    assert_eq!(parse_reminder_input("23：59\t\u{202A}\x00\u{FEFF}\r\n"), None);

    // Combining marks and non-Latin scripts survive sanitization intact.
    assert_eq!(
        parse_reminder_input("09:30 Cafe\u{0301} — Привет"),
        Some((Some("09:30".to_string()), "Cafe\u{0301} — Привет".to_string()))
    );
    assert_eq!(
        sanitize_reminder_title("a\u{0301}\u{200B}b\u{0308}"),
        "a\u{0301}b\u{0308}"
    );

    // Re-sanitizing an already sanitized title is strictly idempotent.
    for raw in [
        "  \u{202E}周会\r\n\t讨论\x07\u{2069}  ",
        "14:30 \u{00A0}同步\u{2003}进度\u{FEFF}",
        "Cafe\u{0301} 日本語 🚀",
    ] {
        let once = sanitize_reminder_title(raw);
        let twice = sanitize_reminder_title(&once);
        assert_eq!(once, twice, "non-idempotent sanitization for {raw:?}");
    }
}

#[test]
fn step_year_month_multi_year_rollover_and_round_trip_invariants() {
    for (y, m, delta, expected) in [
        (2024, 1, 0, (2024, 1)),
        (2024, 12, 1, (2025, 1)),
        (2025, 1, -1, (2024, 12)),
        (2024, 6, 24, (2026, 6)),
        (2024, 6, -24, (2022, 6)),
        (2000, 1, -1, (1999, 12)),
        (1999, 12, 1, (2000, 1)),
    ] {
        assert_eq!(step_year_month(y, m, delta), expected, "{y}-{m:02} + {delta}");
        let (ny, nm) = step_year_month(y, m, delta);
        assert_eq!(step_year_month(ny, nm, -delta), (y, m), "round-trip {y}-{m:02} + {delta}");
    }
}
