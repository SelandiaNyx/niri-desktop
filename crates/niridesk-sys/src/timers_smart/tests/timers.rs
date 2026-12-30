//! Unit tests for systemd timer validators, safety guards, formatters, and JSON/text parsers.
//!
//! - **Owns**: Offline tests for `timers_parse`, `timers_ctrl`, and system command lookup boundaries.
//! - **Does NOT own**: Live `systemctl` calls or host mutations.

use super::ALL_17_BIDI_CHARS;
use crate::system_ops::SystemOpsError;
use crate::timers_smart::*;

#[test]
fn validates_timer_and_service_unit_names_strictly() {
    for good in [
        "paccache.timer",
        "snapper-cleanup.timer",
        "archlinux-keyring-wkd-sync.timer",
        "my_task@1.service",
        "backup:daily.timer",
        "user@1000.service",
    ] {
        assert!(
            is_valid_timer_or_service_unit(good),
            "expected valid unit: {good}"
        );
    }

    for bad in [
        "",
        "-bad.timer",
        "foo/bar.timer",
        "foo..bar.timer",
        "foo bar.timer",
        "foo.socket",
        "foo.target",
        "paccache",
        &format!("{}.timer", "a".repeat(125)),
    ] {
        assert!(
            !is_valid_timer_or_service_unit(bad),
            "expected invalid unit: {bad}"
        );
    }

    assert!(is_valid_timer_unit("fstrim.timer"));
    assert!(!is_valid_timer_unit("fstrim.service"));
}

#[test]
fn protects_critical_timers_and_builds_safe_invocations() {
    for crit in PROTECTED_CRITICAL_SYSTEM_TIMERS {
        assert!(is_protected_critical_system_timer(crit));
        assert!(matches!(
            build_toggle_timer_invocation(TimerScope::System, crit, false),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(build_toggle_timer_invocation(TimerScope::System, crit, true).is_ok());
        assert!(build_toggle_timer_invocation(TimerScope::User, crit, false).is_ok());
    }

    let (prog, args) =
        build_toggle_timer_invocation(TimerScope::System, "paccache.timer", false).unwrap();
    assert_eq!(prog, "/usr/bin/systemctl");
    assert_eq!(
        args,
        vec![
            "--system",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "disable",
            "--",
            "paccache.timer"
        ]
    );

    let (prog, args) =
        build_toggle_timer_invocation(TimerScope::User, "protonplus.timer", true).unwrap();
    assert_eq!(prog, "systemctl");
    assert_eq!(
        args,
        vec![
            "--user",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "enable",
            "--",
            "protonplus.timer"
        ]
    );

    let (prog, args) =
        build_trigger_timer_now_invocation(TimerScope::System, "paccache.service").unwrap();
    assert_eq!(prog, "/usr/bin/systemctl");
    assert_eq!(
        args,
        vec![
            "--system",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "--job-mode=fail",
            "start",
            "--",
            "paccache.service"
        ]
    );

    let (prog, args) =
        build_trigger_timer_now_invocation(TimerScope::User, "protonplus.service").unwrap();
    assert_eq!(prog, "systemctl");
    assert_eq!(
        args,
        vec![
            "--user",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "--job-mode=fail",
            "start",
            "--",
            "protonplus.service"
        ]
    );

    assert!(build_toggle_timer_invocation(TimerScope::User, "paccache.service", true).is_err());
    assert!(build_trigger_timer_now_invocation(TimerScope::System, "bad;rm -rf.service").is_err());
}

#[test]
fn parses_systemd_list_timers_json_and_text_fallback() {
    let now_usec = 1_797_590_056_747_877_u64;
    let json = r#"[
        {
            "next": 1797591063948641,
            "left": 1797591063948641,
            "last": 1797587463431819,
            "passed": 65976567274,
            "unit": "snapper-cleanup.timer",
            "activates": "snapper-cleanup.service"
        },
        {
            "next": null,
            "left": null,
            "last": 1796432755215530,
            "passed": 0,
            "unit": "shadow.timer",
            "activates": "shadow.service"
        }
    ]"#;

    let parsed = parse_timers_json(json, TimerScope::System, now_usec).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].unit, "snapper-cleanup.timer");
    assert_eq!(parsed[0].activates, "snapper-cleanup.service");
    assert!(!parsed[0].is_protected);
    assert_eq!(parsed[0].left_usec, Some(1797591063948641 - now_usec));
    assert_eq!(parsed[0].passed_usec, Some(now_usec - 1797587463431819));
    assert_eq!(parsed[0].left_text.as_deref(), Some("16m 47s"));
    assert_eq!(parsed[0].passed_text.as_deref(), Some("43m 13s"));
    assert!(
        parsed[0]
            .next_text
            .as_deref()
            .unwrap()
            .starts_with("2026-12-18 ")
    );

    assert_eq!(parsed[1].unit, "shadow.timer");
    assert!(parsed[1].is_protected);
    assert_eq!(parsed[1].next_unix_usec, None);
    assert_eq!(parsed[1].left_usec, None);
    assert!(parsed[1].passed_usec.is_some());

    let text = "\
NEXT                                  LEFT LAST                              PASSED UNIT                             ACTIVATES
Fri 2026-12-18 05:51:03 EST          16min Fri 2026-12-18 04:51:03 EST    43min ago snapper-cleanup.timer            snapper-cleanup.service
Mon 2026-12-21 00:00:00 EST         2 days Mon 2026-12-14 00:00:12 EST            - paccache.timer                   paccache.service
-                                        - Fri 2026-12-04 19:45:55 EST            - protonplus.timer                 protonplus.service

3 timers listed.
";
    let text_parsed = parse_timers_text(text, TimerScope::User);
    assert_eq!(text_parsed.len(), 3);
    assert_eq!(text_parsed[0].unit, "snapper-cleanup.timer");
    assert_eq!(text_parsed[0].activates, "snapper-cleanup.service");
    assert_eq!(
        text_parsed[0].next_text.as_deref(),
        Some("Fri 2026-12-18 05:51:03 EST")
    );
    assert_eq!(text_parsed[0].left_text.as_deref(), Some("16min"));
    assert_eq!(
        text_parsed[0].last_text.as_deref(),
        Some("Fri 2026-12-18 04:51:03 EST")
    );
    assert_eq!(text_parsed[0].passed_text.as_deref(), Some("43min ago"));

    assert_eq!(text_parsed[1].unit, "paccache.timer");
    assert_eq!(text_parsed[1].left_text.as_deref(), Some("2 days"));
    assert_eq!(text_parsed[1].passed_text, None);

    assert_eq!(text_parsed[2].unit, "protonplus.timer");
    assert_eq!(text_parsed[2].next_text, None);
    assert_eq!(text_parsed[2].left_text, None);
    assert_eq!(
        text_parsed[2].last_text.as_deref(),
        Some("Fri 2026-12-04 19:45:55 EST")
    );
}

#[test]
fn validates_unit_boundaries_protected_trim_and_system_command_lookup() {
    assert!(TimerScope::User.is_user());
    assert!(!TimerScope::System.is_user());

    let max_valid = format!("{}.timer", "a".repeat(122));
    assert_eq!(max_valid.len(), 128);
    assert!(is_valid_timer_unit(&max_valid));
    let over_max = format!("{}.timer", "a".repeat(123));
    assert_eq!(over_max.len(), 129);
    assert!(!is_valid_timer_or_service_unit(&over_max));

    // Exact prod rule: leading `.` is accepted when not `..`, while case/whitespace/non-ASCII fail.
    assert!(is_valid_timer_unit(".timer"));
    assert!(is_valid_timer_unit("backup@daily.timer"));
    for bad in [
        "foo.TIMER",
        "foo.timer ",
        " foo.timer",
        "a.timer.service",
        "a\u{202E}.timer",
        "a\nb.timer",
        "a\0b.timer",
        "café.timer",
        "a\\b.timer",
        "a;b.timer",
    ] {
        assert!(
            !is_valid_timer_unit(bad),
            "expected rejected timer: {bad:?}"
        );
    }

    assert!(is_protected_critical_system_timer("  shadow.timer  "));
    assert!(!is_protected_critical_system_timer("fstrim.timer"));
    assert!(!is_protected_critical_system_timer("SHADOW.timer"));
    assert!(!is_protected_critical_system_timer("shadow.service"));

    // Whitespace-padded protected name fails validation before the permission guard runs.
    assert!(matches!(
        build_toggle_timer_invocation(TimerScope::System, " shadow.timer ", false),
        Err(SystemOpsError::Validation(_))
    ));
    let (prog, args) =
        build_toggle_timer_invocation(TimerScope::System, "fstrim.timer", false).unwrap();
    assert_eq!(prog, "/usr/bin/systemctl");
    assert_eq!(
        args,
        vec![
            "--system",
            "--no-ask-password",
            "--no-pager",
            "--full",
            "disable",
            "--",
            "fstrim.timer"
        ]
    );
    assert!(build_toggle_timer_invocation(TimerScope::User, "backup@daily.timer", false).is_ok());

    assert!(build_trigger_timer_now_invocation(TimerScope::User, "backup.timer").is_err());
    for bad in [
        "",
        "-start.service",
        "a..b.service",
        "a.socket",
        "a.service ",
    ] {
        assert!(matches!(
            build_trigger_timer_now_invocation(TimerScope::System, bad),
            Err(SystemOpsError::Validation(_))
        ));
    }

    for bad_bin in ["", ".", "..", "dir/bin", "bad\0bin"] {
        assert!(crate::cmd_env::resolve_polkit_target(bad_bin).is_none());
    }
}

#[test]
fn formats_durations_and_utc_timestamps_at_exact_boundaries() {
    for (usec, expected) in [
        (0, "<1s"),
        (999_999, "<1s"),
        (1_000_000, "1s"),
        (59_999_999, "59s"),
        (60_000_000, "1m"),
        (61_000_000, "1m 1s"),
        (3_599_000_000, "59m 59s"),
        (3_600_000_000, "1h"),
        (3_659_000_000, "1h"),
        (3_660_000_000, "1h 1m"),
        (86_340_000_000, "23h 59m"),
        (86_400_000_000, "1d"),
        (89_999_000_000, "1d"),
        (90_000_000_000, "1d 1h"),
        (172_800_000_000, "2d"),
    ] {
        assert_eq!(format_duration_usec(usec), expected, "usec={usec}");
    }

    assert_eq!(format_unix_usec_utc(0), "1970-01-01 00:00:00Z");
    assert_eq!(
        format_unix_usec_utc(EPOCH_2000_USEC),
        "2000-01-01 00:00:00Z"
    );
    assert_eq!(
        format_unix_usec_utc(1_709_210_096_000_000),
        "2024-02-29 12:34:56Z"
    );
    assert_eq!(
        format_unix_usec_utc(253_402_300_799_000_000),
        "9999-12-31 23:59:59Z"
    );
    assert_eq!(format_unix_usec_utc(253_402_300_799_000_001), "-");
}

#[test]
fn parse_timers_json_handles_skew_strings_caps_and_errors() {
    assert!(matches!(
        parse_timers_json(&" ".repeat(2 * 1024 * 1024 + 1), TimerScope::System, 0),
        Err(SystemOpsError::Validation(_))
    ));
    assert!(parse_timers_json("not json", TimerScope::System, 0).is_err());
    assert!(parse_timers_json("{}", TimerScope::System, 0).is_err());
    assert!(
        parse_timers_json("[]", TimerScope::System, 0)
            .unwrap()
            .is_empty()
    );

    let now = EPOCH_2000_USEC + 100_000_000;
    let json = serde_json::json!([
        {"unit": "bad.service", "activates": "x.service"},
        {"unit": "-opt.timer", "activates": "x.service"},
        {
            "unit": "  rel.timer  ",
            "activates": "invalid..unit",
            "next": now + 50_000_000,
            "left": 42_000_000,
            "last": now + 10_000_000,
            "passed": 5_000_000
        },
        {
            "unit": "past.timer",
            "activates": "",
            "next": now - 5_000_000,
            "left": now - 5_000_000,
            "last": null,
            "passed": ONE_YEAR_USEC
        },
        {
            "unit": "str.timer",
            "next": "1709210096000000",
            "left": " 5000000 ",
            "last": -1,
            "passed": "7000000"
        },
        {
            "unit": "nolast.timer",
            "next": 0,
            "left": ONE_YEAR_USEC,
            "last": null,
            "passed": 0
        },
        {
            "unit": "shadow.timer",
            "next": null,
            "left": 12_000_000
        }
    ])
    .to_string();

    let parsed = parse_timers_json(&json, TimerScope::User, now).unwrap();
    assert_eq!(parsed.len(), 5);

    assert_eq!(parsed[0].unit, "rel.timer");
    assert!(parsed[0].activates.is_empty());
    assert_eq!(parsed[0].left_usec, Some(42_000_000));
    assert_eq!(parsed[0].left_text.as_deref(), Some("42s"));
    // Future `last` (clock skew) yields `None` instead of wrapping.
    assert_eq!(parsed[0].passed_usec, None);

    assert_eq!(parsed[1].unit, "past.timer");
    assert!(parsed[1].activates.is_empty());
    assert_eq!(parsed[1].left_usec, Some(0));
    assert_eq!(parsed[1].left_text.as_deref(), Some("<1s"));
    assert_eq!(parsed[1].passed_usec, None);

    assert_eq!(parsed[2].unit, "str.timer");
    assert_eq!(parsed[2].next_unix_usec, Some(1_709_210_096_000_000));
    assert_eq!(parsed[2].left_usec, Some(5_000_000));
    assert_eq!(parsed[2].last_unix_usec, None);
    assert_eq!(parsed[2].passed_usec, Some(7_000_000));

    assert_eq!(parsed[3].unit, "nolast.timer");
    assert_eq!(parsed[3].next_unix_usec, None);
    assert_eq!(parsed[3].left_usec, None);
    assert_eq!(parsed[3].passed_usec, None);

    assert_eq!(parsed[4].unit, "shadow.timer");
    assert!(!parsed[4].is_protected);
    assert_eq!(parsed[4].left_usec, Some(12_000_000));

    let many: Vec<serde_json::Value> = (0..1030)
        .map(|i| serde_json::json!({"unit": format!("t{i}.timer")}))
        .collect();
    let capped = parse_timers_json(
        &serde_json::Value::Array(many).to_string(),
        TimerScope::User,
        0,
    )
    .unwrap();
    assert_eq!(capped.len(), 1024);
}

#[test]
fn parse_timers_text_handles_3tok_na_missing_header_bidi_and_cap() {
    assert!(parse_timers_text(&"x".repeat(2 * 1024 * 1024 + 1), TimerScope::System).is_empty());

    let text = "\
NEXT                            LEFT LAST                         PASSED UNIT                   ACTIVATES
2026-12-18 05:51:03 UTC          10s n/a                               - alpha.timer            alpha.service
n/a                                - 2026-12-18 04:00:00 UTC     1h ago  beta.timer             bad;unit
onlyone
not-a-timer not-a-service
- - - - solo.timer
shadow.timer shadow.service
1 timer listed.
";
    let parsed = parse_timers_text(text, TimerScope::System);
    assert_eq!(parsed.len(), 4);

    assert_eq!(parsed[0].unit, "alpha.timer");
    assert_eq!(
        parsed[0].next_text.as_deref(),
        Some("2026-12-18 05:51:03 UTC")
    );
    assert_eq!(parsed[0].left_text.as_deref(), Some("10s"));
    assert_eq!(parsed[0].last_text, None);
    assert_eq!(parsed[0].passed_text, None);

    assert_eq!(parsed[1].unit, "beta.timer");
    assert!(parsed[1].activates.is_empty());
    assert_eq!(parsed[1].next_text, None);
    assert_eq!(parsed[1].passed_text.as_deref(), Some("1h ago"));

    assert_eq!(parsed[2].unit, "solo.timer");
    assert!(parsed[2].activates.is_empty());

    assert_eq!(parsed[3].unit, "shadow.timer");
    assert!(parsed[3].is_protected);

    // Header `LAST` byte offset (10) lands inside a 2-byte UTF-8 `'é'`; parser must not panic.
    let mid_utf8 = "NEXT      LAST  UNIT           ACTIVATES\n\
                    aééééééééé      utf.timer      utf.service\n";
    let mid_parsed = parse_timers_text(mid_utf8, TimerScope::User);
    assert_eq!(mid_parsed.len(), 1);
    assert_eq!(mid_parsed[0].unit, "utf.timer");

    let no_header =
        "2026-12-18 01:00:00 UTC 5m 2026-12-18 00:00:00 UTC 55m plain.timer plain.service\n";
    let no_hdr_parsed = parse_timers_text(no_header, TimerScope::User);
    assert_eq!(no_hdr_parsed.len(), 1);
    assert_eq!(no_hdr_parsed[0].activates, "plain.service");

    let mut big = String::new();
    for i in 0..1030 {
        big.push_str(&format!("- - - - u{i}.timer u{i}.service\n"));
    }
    assert_eq!(parse_timers_text(&big, TimerScope::User).len(), 1024);
}

#[test]
fn parse_timer_units_state_json_handles_bidi_truncation_and_fallbacks() {
    assert!(
        timers_parse::parse_timer_units_state_json(&"x".repeat(2 * 1024 * 1024 + 1)).is_empty()
    );
    assert!(timers_parse::parse_timer_units_state_json("{bad").is_empty());

    let mut bidi_desc = String::from("Clean");
    bidi_desc.extend(ALL_17_BIDI_CHARS);
    bidi_desc.push_str("\x00\x07\x1B\x7F\u{009F}\t\u{000B}\u{000C}\u{0085}ok");
    let padded_desc = format!("{} b", "a".repeat(255));
    let long_active = "x".repeat(70);

    let raw = serde_json::json!([
        {"unit": "skip.service", "active": "active"},
        {"unit": "clean.timer", "active": "\u{202E}\x07  ", "description": bidi_desc},
        {"unit": "trunc.timer", "active": long_active, "sub": "waiting", "description": padded_desc}
    ])
    .to_string();

    let map = timers_parse::parse_timer_units_state_json(&raw);
    assert_eq!(map.len(), 2);
    assert_eq!(
        map["clean.timer"],
        ("unknown".into(), String::new(), "Clean ok".into())
    );
    assert_eq!(map["trunc.timer"].0.len(), 64);
    assert_eq!(map["trunc.timer"].1, "waiting");
    assert_eq!(map["trunc.timer"].2, "a".repeat(255));
}

#[test]
fn activation_targets_require_one_manager_report_and_never_use_a_guessed_suffix() {
    let input = serde_json::json!([
        {"unit":"daily.timer", "activates":"rotate.service"},
        {"unit":"sync.timer", "activates":["deferred.target"]},
        {"unit":"many.timer", "activates":["a.service","b.service"]},
        {"unit":"empty.timer", "activates":[]},
        {"unit":"removed.timer", "activates":null},
        {"unit":"unsafe.timer", "activates":"trick\n.service"},
        {"unit":"missing.timer"}
    ]);
    let rows = parse_timers_json(&input.to_string(), TimerScope::User, 0).unwrap();
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0].activates, "rotate.service");
    assert_eq!(rows[1].activates, "deferred.target");
    assert!(rows[2..].iter().all(|r| r.activates.is_empty()));
    let text = parse_timers_text(
        "- - - - daily.timer deferred.target\n- - - - unknown.timer -\n",
        TimerScope::System,
    );
    assert_eq!(text.len(), 2);
    assert_eq!(text[0].activates, "deferred.target");
    assert!(text[1].activates.is_empty());
}
