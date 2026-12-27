//! Unit tests for `crate::state` calendar math, `ShellModel`, and `SecretBytes`/`QuickDeckSection`:
//!
//! - **What this file owns**: Display-free verification of `time_calendar`, `model`, and `events`
//!   redaction, copy purity, and boundary invariants.
//! - **Explicitly does NOT touch**: Pure logic only; never initializes GTK or touches host files.

use niridesk_design::{CornerProfile, find_preset, validate_single_language_copy};
use niridesk_ipc::{OsdPayload, PerfMode, UiLocale};
use niridesk_sys::{NotificationRule, NotificationRuleAction, StateStore, UserDesktopState};

use super::super::*;

#[test]
fn calendar_grid_day_stepping_and_archetype_cycle_are_exact() {
    assert_eq!(iso_weekday(2026, 12, 7), 1);
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2026, 2), 28);
    assert_eq!(step_calendar_day(2026, 12, 1, -1), (2026, 11, 30));
    assert_eq!(step_calendar_day(2026, 12, 31, 1), (2027, 1, 1));

    let grid = build_month_calendar_grid(2026, 12);
    assert_eq!(grid.len(), 42);
    let in_month_count = grid.iter().filter(|c| c.in_current_month).count();
    assert_eq!(in_month_count, 31);

    let p1 = next_archetype_preset_id(CornerProfile::ArchitecturalCrisp);
    let prof1 = find_preset(p1).unwrap().corner_profile;
    assert_eq!(prof1, CornerProfile::SoftTactile);

    let p2 = next_archetype_preset_id(prof1);
    let prof2 = find_preset(p2).unwrap().corner_profile;
    assert_eq!(prof2, CornerProfile::TechnicalChamfer);

    let p3 = next_archetype_preset_id(prof2);
    let prof3 = find_preset(p3).unwrap().corner_profile;
    assert_eq!(prof3, CornerProfile::ArchitecturalCrisp);
}

#[test]
fn secret_bytes_redacts_debug_output_and_extracts_cleanly() {
    let secret = SecretBytes::new(b"hunter2-super-secret".to_vec());
    let dbg_str = format!("{secret:?}");
    assert!(!dbg_str.contains("hunter2"));
    assert!(dbg_str.contains("REDACTED"));
    assert!(dbg_str.contains("20 bytes"));

    let cmd = BackendCommand::AuthenticatePolkit {
        username: "niridesk".to_string(),
        cookie: "cookie-1".to_string(),
        password: secret.clone(),
    };
    let cmd_dbg = format!("{cmd:?}");
    assert!(!cmd_dbg.contains("hunter2"));
    assert!(cmd_dbg.contains("REDACTED"));

    let extracted = secret.into_vec();
    assert_eq!(extracted, b"hunter2-super-secret");
}

#[test]
fn time_calendar_leap_years_and_invalid_month_boundaries() {
    assert_eq!(days_in_month(1900, 2), 28);
    assert_eq!(days_in_month(2000, 2), 29);
    assert_eq!(days_in_month(2100, 2), 28);
    assert_eq!(days_in_month(2400, 2), 29);
    assert_eq!(days_in_month(0, 2), 29);
    assert_eq!(days_in_month(-400, 2), 29);
    assert_eq!(days_in_month(-100, 2), 28);

    let sum_2026: u16 = (1..=12).map(|m| u16::from(days_in_month(2026, m))).sum();
    let sum_2024: u16 = (1..=12).map(|m| u16::from(days_in_month(2024, m))).sum();
    assert_eq!(sum_2026, 365);
    assert_eq!(sum_2024, 366);

    for invalid_m in [0, -1, 13, i32::MIN, i32::MAX] {
        assert_eq!(days_in_month(2026, invalid_m), 30);
    }

    assert_eq!(iso_weekday(1970, 1, 1), 4);
    assert_eq!(iso_weekday(2000, 2, 29), 2);
    assert_eq!(iso_weekday(2024, 2, 29), 4);
    assert_eq!(iso_weekday(2026, 12, 1), 2);
    assert_eq!(iso_weekday(2026, 12, 13), 7);
    assert_eq!(iso_weekday(2026, 0, 1), iso_weekday(2026, 1, 1));
    assert_eq!(iso_weekday(2026, -5, 1), iso_weekday(2026, 1, 1));
    assert_eq!(iso_weekday(2026, 13, 1), iso_weekday(2026, 12, 1));
    assert_eq!(iso_weekday(2026, 99, 1), iso_weekday(2026, 12, 1));
}

#[test]
fn time_calendar_step_year_month_and_day_cross_boundaries_and_clamp() {
    assert_eq!(step_year_month(2026, 1, -1), (2025, 12));
    assert_eq!(step_year_month(2026, 12, 1), (2027, 1));
    assert_eq!(step_year_month(2026, 6, 0), (2026, 6));
    assert_eq!(step_year_month(2026, 6, 18), (2027, 12));
    assert_eq!(step_year_month(2026, 6, -18), (2024, 12));
    assert_eq!(step_year_month(1, 1, -1), (0, 12));
    assert_eq!(step_year_month(0, 1, -1), (-1, 12));
    assert_eq!(step_year_month(-1, 12, 1), (0, 1));

    assert_eq!(step_calendar_day(2024, 2, 28, 1), (2024, 2, 29));
    assert_eq!(step_calendar_day(2024, 2, 29, 1), (2024, 3, 1));
    assert_eq!(step_calendar_day(2024, 3, 1, -1), (2024, 2, 29));
    assert_eq!(step_calendar_day(2026, 2, 28, 1), (2026, 3, 1));
    assert_eq!(step_calendar_day(2026, 3, 1, -1), (2026, 2, 28));
    assert_eq!(step_calendar_day(2026, 1, 1, -1), (2025, 12, 31));
    assert_eq!(step_calendar_day(2026, 12, 31, 1), (2027, 1, 1));
    assert_eq!(step_calendar_day(2026, 2, 0, 0), (2026, 2, 1));
    assert_eq!(step_calendar_day(2026, 2, 255, 0), (2026, 2, 28));
    assert_eq!(step_calendar_day(2024, 2, 255, 0), (2024, 2, 29));
    assert_eq!(step_calendar_day(2026, 12, 1, -1000), (2026, 11, 1));
    assert_eq!(step_calendar_day(2026, 12, 31, 1000), (2027, 1, 31));
}

#[test]
fn time_calendar_grid_invariants_across_feb_and_year_transitions() {
    let dec_2026 = build_month_calendar_grid(2026, 12);
    assert_eq!(
        dec_2026[0],
        CalendarCell {
            year: 2026,
            month: 11,
            day: 30,
            in_current_month: false,
        }
    );
    assert_eq!(
        dec_2026[1],
        CalendarCell {
            year: 2026,
            month: 12,
            day: 1,
            in_current_month: true,
        }
    );
    assert_eq!(
        dec_2026[31],
        CalendarCell {
            year: 2026,
            month: 12,
            day: 31,
            in_current_month: true,
        }
    );
    assert_eq!(
        dec_2026[41],
        CalendarCell {
            year: 2027,
            month: 1,
            day: 10,
            in_current_month: false,
        }
    );

    let feb_2026 = build_month_calendar_grid(2026, 2);
    assert_eq!(feb_2026.iter().filter(|c| c.in_current_month).count(), 28);
    assert_eq!(
        feb_2026[0],
        CalendarCell {
            year: 2026,
            month: 1,
            day: 26,
            in_current_month: false,
        }
    );
    assert_eq!(
        feb_2026[6],
        CalendarCell {
            year: 2026,
            month: 2,
            day: 1,
            in_current_month: true,
        }
    );
    assert_eq!(
        feb_2026[41],
        CalendarCell {
            year: 2026,
            month: 3,
            day: 8,
            in_current_month: false,
        }
    );

    let feb_2024 = build_month_calendar_grid(2024, 2);
    assert_eq!(feb_2024.iter().filter(|c| c.in_current_month).count(), 29);
    assert_eq!(feb_2024[3].day, 1);
    assert!(feb_2024[3].in_current_month);
    assert_eq!(feb_2024[31].day, 29);
    assert!(feb_2024[31].in_current_month);

    let feb_2027 = build_month_calendar_grid(2027, 2);
    assert_eq!(
        feb_2027[0],
        CalendarCell {
            year: 2027,
            month: 2,
            day: 1,
            in_current_month: true,
        }
    );
    assert_eq!(
        feb_2027[28],
        CalendarCell {
            year: 2027,
            month: 3,
            day: 1,
            in_current_month: false,
        }
    );
    assert_eq!(
        feb_2027[41],
        CalendarCell {
            year: 2027,
            month: 3,
            day: 14,
            in_current_month: false,
        }
    );

    for (y, m) in [(2026, 12), (2026, 2), (2024, 2), (2027, 2)] {
        let grid = build_month_calendar_grid(y, m);
        for pair in grid.windows(2) {
            let expected = step_calendar_day(pair[0].year, pair[0].month, pair[0].day, 1);
            assert_eq!((pair[1].year, pair[1].month, pair[1].day), expected);
        }
    }
}

#[test]
fn time_calendar_format_bytes_and_labels_copy_purity_and_epoch_bounds() {
    assert_eq!(format_bytes_human(0), "0B");
    assert_eq!(format_bytes_human(1), "1B");
    assert_eq!(format_bytes_human(1023), "1023B");
    assert_eq!(format_bytes_human(1024), "1.0KiB");
    assert_eq!(format_bytes_human(1536), "1.5KiB");
    assert_eq!(format_bytes_human(1024 * 1024 - 1), "1024.0KiB");
    assert_eq!(format_bytes_human(1024 * 1024), "1.00MiB");
    assert_eq!(format_bytes_human(1024 * 1024 + 512 * 1024), "1.50MiB");
    assert_eq!(format_bytes_human(2 * 1024 * 1024), "2.00MiB");

    let expected_zh = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    let expected_en = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    for idx in 1..=7 {
        let zh = weekday_zh_short(idx);
        let en = weekday_en_short(idx);
        assert_eq!(zh, expected_zh[(idx - 1) as usize]);
        assert_eq!(en, expected_en[(idx - 1) as usize]);
        assert_eq!(weekday_short(idx, UiLocale::ZhCn), zh);
        assert_eq!(weekday_short(idx, UiLocale::EnUs), en);
        assert!(validate_single_language_copy(UiLocale::ZhCn, zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, en).is_ok());
    }
    for out_of_range in [0, -1, 8, i32::MIN, i32::MAX] {
        assert_eq!(weekday_zh_short(out_of_range), "周日");
        assert_eq!(weekday_en_short(out_of_range), "Sun");
    }

    let expected_months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    for m in 1..=12 {
        let label = month_en_short(m);
        assert_eq!(label, expected_months[(m - 1) as usize]);
        assert!(validate_single_language_copy(UiLocale::EnUs, label).is_ok());
    }
    for out_of_range in [0, -1, 13, i32::MIN, i32::MAX] {
        assert_eq!(month_en_short(out_of_range), "Dec");
    }

    assert!(now_epoch_ms() > 0);
    let (_y, m, d, dow, hour, minute) = local_clock_parts();
    assert!((1..=12).contains(&m));
    assert!((1..=31).contains(&d));
    assert!((1..=7).contains(&dow));
    assert!((0..=23).contains(&hour));
    assert!((0..=59).contains(&minute));

    let Some(hhmm) = format_unix_hhmm(0) else {
        panic!("epoch 0 must format as HH:MM");
    };
    let Some((hh, mm)) = hhmm.split_once(':') else {
        panic!("expected HH:MM delimiter in {hhmm:?}");
    };
    assert_eq!(hh.len(), 2);
    assert_eq!(mm.len(), 2);
    let Ok(h_val) = hh.parse::<u8>() else {
        panic!("hour must parse as u8: {hh:?}");
    };
    let Ok(m_val) = mm.parse::<u8>() else {
        panic!("minute must parse as u8: {mm:?}");
    };
    assert!(h_val <= 23);
    assert!(m_val <= 59);
}

#[test]
fn shell_model_ephemeral_init_clamps_night_light_and_formats_osd() {
    let Ok(store_low) = StateStore::open_in_memory() else {
        panic!("open_in_memory failed");
    };
    let mut low_state = UserDesktopState::default();
    low_state.night_light.enabled = true;
    low_state.night_light.kelvin = 100;
    low_state.language.ui_language = "en_US".to_string();
    low_state.appearance.audio_overamp = true;
    low_state.performance.mode = "gaming".to_string();
    low_state.performance.auto_dynamic = true;

    let mut model = ShellModel::new(true, store_low, low_state);
    assert!(model.ephemeral);
    assert!(model.night_light_enabled);
    assert_eq!(model.night_light_kelvin, 2500);
    assert_eq!(model.locale(), UiLocale::EnUs);
    assert!(!model.is_zh());
    assert!(model.audio.overamp_enabled);
    assert!(model.snapshot.clock_sync_system_tz);
    assert_eq!(model.snapshot.clock_timezone, None);
    assert_eq!(model.snapshot.perf_mode, PerfMode::Gaming);
    assert_eq!(model.omni_data_gen, 1);
    assert_eq!(model.next_notif_external_id, 1);

    model.refresh_uptime();
    let first_uptime = model.snapshot.uptime_ms;
    model.refresh_uptime();
    assert!(model.snapshot.uptime_ms >= first_uptime);

    assert!(matches!(
        model.format_osds_for_perf(),
        OsdPayload::PerformanceMode {
            mode: PerfMode::Gaming,
            auto_enabled: true,
        }
    ));

    let Ok(store_high) = StateStore::open_in_memory() else {
        panic!("open_in_memory failed");
    };
    let mut high_state = UserDesktopState::default();
    high_state.night_light.kelvin = 9999;
    let high_model = ShellModel::new(true, store_high, high_state);
    assert_eq!(high_model.night_light_kelvin, 6500);
    assert!(high_model.is_zh());
}

#[test]
fn shell_model_reload_notification_rules_skips_corrupt_json_rows() {
    let Ok(store) = StateStore::open_in_memory() else {
        panic!("open_in_memory failed");
    };
    let mut model = ShellModel::new(true, store, UserDesktopState::default());

    let valid_rule = NotificationRule {
        id: "rule-valid".to_string(),
        name: "Silence chat".to_string(),
        enabled: true,
        app_name_regex: Some("chat".to_string()),
        summary_regex: None,
        body_regex: None,
        category_regex: None,
        desktop_entry_regex: None,
        urgency_regex: None,
        action: NotificationRuleAction::MuteToDrawer,
    };
    let Ok(valid_json) = serde_json::to_string(&valid_rule) else {
        panic!("serialize valid NotificationRule failed");
    };
    let rows = vec![
        ("rule-valid".to_string(), valid_json),
        ("rule-corrupt".to_string(), "{not-json".to_string()),
    ];
    assert!(model.store.save_notification_rule_rows(&rows).is_ok());

    model.reload_notification_rules();
    let loaded = model.notif_rules.rules();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "rule-valid");
}

#[test]
fn secret_bytes_handles_binary_payload_and_quick_deck_section_variants() {
    let payload = vec![0x00, 0xFF, 0xFE, 0x01, 0x80];
    let secret = SecretBytes::new(payload.clone());
    assert_eq!(secret.len(), 5);
    assert!(!secret.is_empty());
    let dbg_str = format!("{secret:?}");
    assert_eq!(dbg_str, "SecretBytes([REDACTED; 5 bytes])");
    assert_eq!(secret.into_vec(), payload);

    let sections = [
        QuickDeckSection::None,
        QuickDeckSection::Audio,
        QuickDeckSection::Wifi,
        QuickDeckSection::Bluetooth,
    ];
    for (i, a) in sections.iter().enumerate() {
        assert_eq!(a, a);
        for (j, b) in sections.iter().enumerate() {
            if i != j {
                assert_ne!(a, b);
            }
        }
    }
}
