//! Unit tests for `storage_services::systemd_units` formatting, enablement specs, confirmation
//! copy, boot blame selection, sanitization pipeline, and strict single-language copy invariants.
//!
//! - **What this file owns**: Pure headless assertions covering `enablement_badge_spec`,
//!   `format_unit_count_badge`, `format_duration_compact`, `format_boot_total_badge`,
//!   `status_text`, `confirm_copy`, `select_top_boot_blame_entries`,
//!   the display sanitization pipeline (`sanitize_single_line` / `sanitize_error_text`), and
//!   unit protection predicates consumed by `unit_rows.rs`.
//! - **Safety boundaries**: Strictly headless pure Rust; zero GTK initialization, zero
//!   `systemctl` calls, zero `env::set_var`, zero hardcoded host paths.

use std::collections::HashMap;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BootBlameEntry, SystemdUnitAction, is_protected_critical_system_unit,
    is_restart_fatal_system_unit, lookup_unit_enablement,
};

use crate::domains::BadgeKind;
use crate::domains::sanitize::{
    is_bidi_or_invisible_format, sanitize_error_text, sanitize_single_line,
    sanitize_single_line_optional,
};
use crate::i18n_helpers::{localize_systemd_description, localize_systemd_unit_label};

use super::boot_profile::select_top_boot_blame_entries;
use super::copy::{action_label, active_badge, confirm_copy, error_text, status_text};
use super::inspector_and_badges::{
    enablement_badge_spec, format_boot_total_badge, format_duration_compact,
    format_unit_count_badge,
};
use niridesk_sys::{ServiceError, ServiceStatus};

type EnablementBadgeSpec = (BadgeKind, &'static str, bool, Option<&'static str>);
type ConfirmCopy = (String, String, &'static str);
type DurationCase = (u64, &'static str, &'static str);
type EnablementCase = (Option<&'static str>, bool, BadgeKind, bool, bool);

/// Display truncation caps mirroring `inspector_and_badges.rs`, `unit_rows.rs`, and `units_card.rs`.
const TEST_UNIT_DISPLAY_CAP: usize = 128;
const TEST_ERROR_DISPLAY_CAP: usize = 160;
const TEST_BOOT_BLAME_CAP: usize = 10;

/// Canonical 17 Unicode Bidi/BOM/ZWSP format scalars stripped by `niridesk_sys::text_sanitize`.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// ASCII C0/DEL and C1 control scalars plus Unicode whitespace separators.
const CONTROL_AND_WHITESPACE_CHARS: [char; 17] = [
    '\x00', '\x07', '\x08', '\x0B', '\x0C', '\x1B', '\x7F', '\u{0085}', '\u{009B}', '\n', '\r',
    '\t', '\u{00A0}', '\u{2003}', '\u{2028}', '\u{2029}', '\u{3000}',
];

const ALL_ACTIONS: [SystemdUnitAction; 5] = [
    SystemdUnitAction::Start,
    SystemdUnitAction::Restart,
    SystemdUnitAction::Stop,
    SystemdUnitAction::Enable,
    SystemdUnitAction::Disable,
];

const ENABLEMENT_MATRIX: [EnablementCase; 15] = [
    (Some("enabled"), true, BadgeKind::Accent, true, false),
    (Some("enabled-runtime"), true, BadgeKind::Accent, true, true),
    (Some("disabled"), true, BadgeKind::Neutral, false, false),
    (Some("masked"), true, BadgeKind::Err, false, true),
    (Some("masked-runtime"), true, BadgeKind::Err, false, true),
    (Some("static"), true, BadgeKind::Neutral, false, true),
    (Some("indirect"), true, BadgeKind::Neutral, false, true),
    (Some("generated"), true, BadgeKind::Neutral, false, true),
    (Some("transient"), true, BadgeKind::Neutral, false, true),
    (Some("alias"), true, BadgeKind::Neutral, false, true),
    (Some("unknown"), true, BadgeKind::Neutral, false, true),
    (Some("bad"), true, BadgeKind::Neutral, false, true),
    (Some("ENABLED"), true, BadgeKind::Neutral, false, true),
    (None, true, BadgeKind::Neutral, false, true),
    (None, false, BadgeKind::Neutral, false, true),
];

const _: () = {
    assert!(TEST_UNIT_DISPLAY_CAP > 0 && TEST_UNIT_DISPLAY_CAP < TEST_ERROR_DISPLAY_CAP);
    assert!(TEST_ERROR_DISPLAY_CAP <= 256);
    assert!(TEST_BOOT_BLAME_CAP == 10);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(CONTROL_AND_WHITESPACE_CHARS.len() == 17);
    assert!(ALL_ACTIONS.len() == 5);
    assert!(ENABLEMENT_MATRIX.len() == 15);
};

fn make_blame(unit: &str, duration_ms: u64, duration_label: &str) -> BootBlameEntry {
    BootBlameEntry {
        duration_ms,
        duration_label: duration_label.to_string(),
        unit: unit.to_string(),
    }
}

/// Mirror the exact `unit_rows.rs:73-75` unit label display sanitization pipeline.
fn render_unit_display_label(raw_unit: &str, locale: UiLocale) -> String {
    let raw_clean = sanitize_single_line(raw_unit, TEST_UNIT_DISPLAY_CAP);
    let localized = sanitize_single_line(
        &localize_systemd_unit_label(&raw_clean, locale),
        TEST_UNIT_DISPLAY_CAP,
    );
    if localized.is_empty() {
        match locale {
            UiLocale::ZhCn => "服务单元".to_string(),
            UiLocale::EnUs => "Service unit".to_string(),
        }
    } else {
        localized
    }
}

#[test]
fn systemd_units_and_boot_profiler_copy_pass_single_language_audit() {
    let states = [
        Some("enabled"),
        Some("enabled-runtime"),
        Some("disabled"),
        Some("masked"),
        Some("masked-runtime"),
        Some("static"),
        Some("indirect"),
        Some("generated"),
        Some("transient"),
        Some("alias"),
        Some("unknown"),
        Some("bad"),
        Some("not-found"),
        Some(""),
        None,
    ];
    for loc in UiLocale::ALL {
        for state in states {
            for loaded in [true, false] {
                let (_, label, _, tip_opt): EnablementBadgeSpec =
                    enablement_badge_spec(state, loaded, loc);
                assert_eq!(
                    validate_single_language_copy(loc, label),
                    Ok(()),
                    "badge label failed for state={state:?} loaded={loaded} loc={loc:?}: {label:?}"
                );
                if let Some(tip) = tip_opt {
                    assert_eq!(
                        validate_single_language_copy(loc, tip),
                        Ok(()),
                        "badge tip failed for state={state:?} loaded={loaded} loc={loc:?}: {tip:?}"
                    );
                }
            }
        }

        for unit in [
            "NetworkManager.service",
            "pipewire-pulse.service",
            "dev\\x2dsda1.device",
            "app:foo:bar.service",
            "中文服务.service",
        ] {
            let unit_lbl = render_unit_display_label(unit, loc);
            assert_eq!(
                validate_single_language_copy(loc, &unit_lbl),
                Ok(()),
                "unit label failed for {unit:?} loc={loc:?}: {unit_lbl:?}"
            );
            let desc = sanitize_single_line(
                &localize_systemd_description(unit, "Sample unit description", loc),
                TEST_ERROR_DISPLAY_CAP,
            );
            assert_eq!(
                validate_single_language_copy(loc, &desc),
                Ok(()),
                "unit desc failed for {unit:?} loc={loc:?}: {desc:?}"
            );

            for action in ALL_ACTIONS {
                let label = action_label(action, loc);
                assert_eq!(validate_single_language_copy(loc, label), Ok(()));
                for user_scope in [true, false] {
                    let (h, b, a): ConfirmCopy = confirm_copy(&unit_lbl, user_scope, action, loc);
                    assert_eq!(validate_single_language_copy(loc, &h), Ok(()));
                    assert_eq!(validate_single_language_copy(loc, &b), Ok(()));
                    assert_eq!(validate_single_language_copy(loc, a), Ok(()));
                }
            }
        }

        for ms in [
            Some(0),
            Some(518),
            Some(999),
            Some(1_000),
            Some(25_464),
            Some(643_108),
            None,
        ] {
            let badge = format_boot_total_badge(ms, loc);
            assert_eq!(validate_single_language_copy(loc, &badge), Ok(()));
        }
        for raw_ms in [
            0, 518, 999, 1_000, 2_733, 59_994, 59_995, 59_999, 60_000, 119_949, 119_950, 119_999,
            643_108,
        ] {
            let dur = format_duration_compact(raw_ms, loc);
            assert_eq!(validate_single_language_copy(loc, &dur), Ok(()));
        }
        for count in [0, 1, 28, 42, 1_024] {
            let cnt = format_unit_count_badge(count, loc);
            assert_eq!(validate_single_language_copy(loc, &cnt), Ok(()));
        }
    }
}

#[test]
fn enablement_badge_spec_classifies_all_states_and_toggle_guards() {
    for (state, loaded, expected_kind, expected_enabled, expected_has_tip) in ENABLEMENT_MATRIX {
        for loc in UiLocale::ALL {
            let (kind, label, is_enabled, tip): EnablementBadgeSpec =
                enablement_badge_spec(state, loaded, loc);
            assert_eq!(kind, expected_kind, "kind mismatch for {state:?}/{loaded}");
            assert!(!label.is_empty(), "empty label for {state:?}/{loaded}");
            assert_eq!(
                is_enabled, expected_enabled,
                "enabled flag mismatch for {state:?}/{loaded}"
            );
            assert_eq!(
                tip.is_some(),
                expected_has_tip,
                "tip presence mismatch for {state:?}/{loaded}"
            );
        }
    }

    // Loaded vs unloaded only changes `None`; explicit states stay identical.
    assert_ne!(
        enablement_badge_spec(None, false, UiLocale::EnUs).1,
        enablement_badge_spec(None, true, UiLocale::EnUs).1
    );
    assert_eq!(
        enablement_badge_spec(None, false, UiLocale::EnUs).1,
        "Checking"
    );
    assert_eq!(
        enablement_badge_spec(None, true, UiLocale::EnUs).1,
        "Unconfirmed"
    );
    assert_eq!(
        enablement_badge_spec(None, false, UiLocale::ZhCn).1,
        "检测中"
    );
    assert_eq!(
        enablement_badge_spec(None, true, UiLocale::ZhCn).1,
        "未确认"
    );
    // Leading/trailing whitespace or malformed state strings fall through safely to `Other`.
    for malformed in [
        "",
        " ",
        " enabled",
        "disabled\n",
        "masked\u{202E}",
        "ENABLED",
    ] {
        let (kind, label, is_enabled, tip) =
            enablement_badge_spec(Some(malformed), true, UiLocale::EnUs);
        assert_eq!(kind, BadgeKind::Neutral, "malformed={malformed:?}");
        assert_eq!(label, "Other", "malformed={malformed:?}");
        assert!(!is_enabled, "malformed={malformed:?}");
        assert!(tip.is_some(), "malformed={malformed:?}");
    }
}

#[test]
fn duration_boot_total_and_count_formatters_cover_exact_boundaries() {
    let cases: [DurationCase; 15] = [
        (0, "0毫秒", "0ms"),
        (1, "1毫秒", "1ms"),
        (999, "999毫秒", "999ms"),
        (1_000, "1.00秒", "1.00s"),
        (2_733, "2.73秒", "2.73s"),
        (59_994, "59.99秒", "59.99s"),
        (59_995, "1分 0.0秒", "1m 0.0s"),
        (59_999, "1分 0.0秒", "1m 0.0s"),
        (60_000, "1分 0.0秒", "1m 0.0s"),
        (61_500, "1分 1.5秒", "1m 1.5s"),
        (119_940, "1分 59.9秒", "1m 59.9s"),
        (119_949, "1分 59.9秒", "1m 59.9s"),
        (119_950, "2分 0.0秒", "2m 0.0s"),
        (119_999, "2分 0.0秒", "2m 0.0s"),
        (643_108, "10分 43.1秒", "10m 43.1s"),
    ];
    for (ms, zh, en) in cases {
        assert_eq!(format_duration_compact(ms, UiLocale::ZhCn), zh, "ms={ms}");
        assert_eq!(format_duration_compact(ms, UiLocale::EnUs), en, "ms={ms}");
    }

    // Extreme values stay overflow-safe and exact in integer arithmetic (never `60.0s`).
    assert_eq!(
        format_duration_compact(u64::MAX, UiLocale::EnUs),
        "307445734561825m 51.6s"
    );
    assert_eq!(
        format_duration_compact(u64::MAX, UiLocale::ZhCn),
        "307445734561825分 51.6秒"
    );

    assert_eq!(
        format_boot_total_badge(Some(518), UiLocale::ZhCn),
        "总计 518毫秒"
    );
    assert_eq!(
        format_boot_total_badge(Some(518), UiLocale::EnUs),
        "Total 518ms"
    );
    assert_eq!(format_boot_total_badge(None, UiLocale::ZhCn), "分析完成");
    assert_eq!(format_boot_total_badge(None, UiLocale::EnUs), "Ready");

    assert_eq!(format_unit_count_badge(0, UiLocale::ZhCn), "0 项服务");
    assert_eq!(format_unit_count_badge(0, UiLocale::EnUs), "0 Units");
    assert_eq!(format_unit_count_badge(42, UiLocale::ZhCn), "42 项服务");
    assert_eq!(format_unit_count_badge(42, UiLocale::EnUs), "42 Units");
}

#[test]
fn confirm_copy_names_exact_unit_scope_and_action() {
    for loc in UiLocale::ALL {
        for user_scope in [true, false] {
            for action in ALL_ACTIONS {
                let (heading, body, accept): ConfirmCopy =
                    confirm_copy("demo.service", user_scope, action, loc);
                assert!(heading.contains("demo.service"));
                assert!(!body.is_empty());
                assert!(!accept.is_empty());
                if user_scope {
                    let has_session_hint = body.contains("会话") || body.contains("session");
                    assert!(has_session_hint, "user scope body missing hint: {body:?}");
                } else {
                    assert!(
                        body.contains("Polkit"),
                        "system scope body missing Polkit: {body:?}"
                    );
                }
            }
        }
    }

    assert_eq!(
        confirm_copy(
            "demo.service",
            true,
            SystemdUnitAction::Restart,
            UiLocale::EnUs
        )
        .0,
        "Restart demo.service?"
    );
    assert_eq!(
        confirm_copy(
            "demo.service",
            false,
            SystemdUnitAction::Disable,
            UiLocale::ZhCn
        )
        .0,
        "关闭自启 demo.service？"
    );
}

#[test]
fn recovery_copy_and_real_states_are_localized_and_distinct() {
    use ServiceError::*;
    let errors = [
        Invalid,
        Template,
        TimerTarget,
        Alias("real.service".into()),
        Protected,
        Manual,
        Fixed,
        Masked,
        Identity,
        Package,
        Linked,
        Changed,
        Busy,
        Reload,
        Missing,
        Cancelled,
        Denied,
        Timeout,
        Incomplete,
        Unavailable,
        Failed,
        Unverified,
        Snapshot,
    ];
    for loc in UiLocale::ALL {
        for error in &errors {
            let text = error_text(error, loc);
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()), "{text}");
        }
        let state = ServiceStatus {
            active: "active".into(),
            sub_state: "running".into(),
            enablement: "disabled".into(),
        };
        let text = status_text(&state, loc);
        assert_eq!(validate_single_language_copy(loc, &text), Ok(()), "{text}");
        assert_ne!(
            active_badge("active", "running", loc).1,
            active_badge("active", "exited", loc).1
        );
        assert_ne!(
            active_badge("inactive", "dead", loc).1,
            active_badge("unknown", "", loc).1
        );
        assert_ne!(
            active_badge("unloaded", "", loc).1,
            active_badge("inactive", "dead", loc).1
        );
        assert_ne!(error_text(&Cancelled, loc), error_text(&Denied, loc));
    }
}

#[test]
fn boot_blame_selector_handles_noise_fallback_caps_and_order() {
    let mixed = vec![
        make_blame("dev-sda1.device", 1825, "1.825s"),
        make_blame("docker.service", 518, "518ms"),
        make_blame("NetworkManager.service", 503, "503ms"),
    ];
    let picked = select_top_boot_blame_entries(&mixed, TEST_BOOT_BLAME_CAP);
    assert_eq!(picked.len(), 2);
    assert_eq!(picked[0].unit, "docker.service");
    assert_eq!(picked[1].unit, "NetworkManager.service");

    // Empty input and zero cap return empty without panicking.
    assert!(select_top_boot_blame_entries(&[], TEST_BOOT_BLAME_CAP).is_empty());
    assert!(select_top_boot_blame_entries(&mixed, 0).is_empty());

    // All-`.device` fallback retains entries up to `cap`.
    let only_devices = vec![
        make_blame("dev-nvme0n1p1.device", 1200, "1.2s"),
        make_blame("dev-disk-by\\x2duuid-abc.device", 900, "900ms"),
        make_blame("sys-subsystem-net.device", 400, "400ms"),
    ];
    let fallback = select_top_boot_blame_entries(&only_devices, 2);
    assert_eq!(fallback.len(), 2);
    assert_eq!(fallback[0].unit, "dev-nvme0n1p1.device");
    assert_eq!(fallback[1].unit, "dev-disk-by\\x2duuid-abc.device");

    // Cap enforcement when more than `cap` non-device services exist.
    let many: Vec<BootBlameEntry> = (0..15)
        .map(|i| make_blame(&format!("svc-{i:02}.service"), 1000 - i * 10, "1s"))
        .collect();
    let capped = select_top_boot_blame_entries(&many, TEST_BOOT_BLAME_CAP);
    assert_eq!(capped.len(), TEST_BOOT_BLAME_CAP);
    assert_eq!(capped[0].unit, "svc-00.service");
    assert_eq!(capped[9].unit, "svc-09.service");

    // Suffix check is case-sensitive and exact (`.device` only).
    let tricky = vec![
        make_blame("helper.device.service", 300, "300ms"),
        make_blame("UPPER.DEVICE", 200, "200ms"),
        make_blame("real.device", 100, "100ms"),
    ];
    let picked_tricky = select_top_boot_blame_entries(&tricky, TEST_BOOT_BLAME_CAP);
    let names: Vec<&str> = picked_tricky.iter().map(|e| e.unit.as_str()).collect();
    assert_eq!(names, vec!["helper.device.service", "UPPER.DEVICE"]);
}

#[test]
fn unit_display_and_error_sanitization_strip_all_17_bidi_controls_and_bound_length() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(
            is_bidi_or_invisible_format(ch),
            "missing Bidi scalar {ch:?}"
        );
        let poisoned_unit = format!("safe{ch}unit.service");
        let rendered_en = render_unit_display_label(&poisoned_unit, UiLocale::EnUs);
        let rendered_zh = render_unit_display_label(&poisoned_unit, UiLocale::ZhCn);
        assert_eq!(rendered_en, "safeunit.service");
        assert_eq!(rendered_zh, "safeunit.service");
        assert!(!rendered_en.contains(ch));
        assert!(!rendered_zh.contains(ch));

        let poisoned_err = format!("err{ch}detail");
        let err_clean = sanitize_error_text(&poisoned_err, TEST_ERROR_DISPLAY_CAP);
        assert_eq!(err_clean, "errdetail");
        assert!(!err_clean.contains(ch));
    }

    // Controls and Unicode whitespace never survive raw or fuse adjacent tokens via line breaks.
    let mut mixed_ws = String::from("  alpha");
    for ch in CONTROL_AND_WHITESPACE_CHARS {
        mixed_ws.push(ch);
    }
    mixed_ws.push_str("beta  ");
    let collapsed = sanitize_single_line(&mixed_ws, TEST_UNIT_DISPLAY_CAP);
    assert_eq!(collapsed, "alpha beta");
    for ch in CONTROL_AND_WHITESPACE_CHARS {
        if ch != ' ' {
            assert!(
                !collapsed.contains(ch),
                "leaked control/ws {ch:?} in {collapsed:?}"
            );
        }
    }

    // Empty and invisible-only unit names return `""` from `localize_systemd_unit_label` in both
    // locales so callers' localized placeholders (`"服务单元"` / `"Service unit"`) trigger cleanly.
    let mut invisible_only = String::new();
    invisible_only.extend(ALL_17_BIDI_CHARS);
    invisible_only.extend(CONTROL_AND_WHITESPACE_CHARS);
    assert_eq!(localize_systemd_unit_label("", UiLocale::ZhCn), "");
    assert_eq!(localize_systemd_unit_label("", UiLocale::EnUs), "");
    assert_eq!(
        localize_systemd_unit_label(&invisible_only, UiLocale::ZhCn),
        ""
    );
    assert_eq!(
        localize_systemd_unit_label(&invisible_only, UiLocale::EnUs),
        ""
    );
    assert_eq!(render_unit_display_label("", UiLocale::ZhCn), "服务单元");
    assert_eq!(
        render_unit_display_label("", UiLocale::EnUs),
        "Service unit"
    );
    assert_eq!(
        render_unit_display_label(&invisible_only, UiLocale::ZhCn),
        "服务单元"
    );
    assert_eq!(
        render_unit_display_label(&invisible_only, UiLocale::EnUs),
        "Service unit"
    );
    assert_eq!(
        sanitize_single_line_optional(&invisible_only, TEST_UNIT_DISPLAY_CAP),
        None
    );
    // Non-empty CJK unit name in `EnUs` still normalizes to `"systemd.service"` for single-language copy.
    assert_eq!(
        localize_systemd_unit_label("中文服务.service", UiLocale::EnUs),
        "systemd.service"
    );

    // Exact cap & scalar-safe truncation for multi-byte CJK unit/error strings.
    let long_unit = format!("{}.service", "a".repeat(200));
    let trunc_unit = sanitize_single_line(&long_unit, TEST_UNIT_DISPLAY_CAP);
    assert_eq!(trunc_unit.chars().count(), TEST_UNIT_DISPLAY_CAP);
    assert!(trunc_unit.ends_with('…'));

    let long_err = "错误 ".repeat(90);
    let trunc_err = sanitize_error_text(&long_err, TEST_ERROR_DISPLAY_CAP);
    assert!(trunc_err.chars().count() <= TEST_ERROR_DISPLAY_CAP);
    assert!(trunc_err.ends_with('…'));
    assert!(!trunc_err.ends_with(" …"));
    assert_eq!(sanitize_single_line("abc", 0), "");
    assert_eq!(sanitize_single_line("a", 1), "a");
    assert_eq!(sanitize_single_line("ab", 1), "…");
}

#[test]
fn unit_protection_and_enablement_lookup_enforce_safety_boundaries() {
    assert!(is_protected_critical_system_unit("dbus.service"));
    assert!(is_protected_critical_system_unit("dbus-broker.service"));
    assert!(is_protected_critical_system_unit("systemd-logind.service"));
    assert!(is_restart_fatal_system_unit("dbus.service"));
    assert!(is_restart_fatal_system_unit("dbus-broker.service"));
    assert!(!is_protected_critical_system_unit("cups.service"));
    assert!(!is_restart_fatal_system_unit("cups.service"));

    let mut map = HashMap::new();
    map.insert("NetworkManager.service".to_string(), "enabled".to_string());
    map.insert("cups.service".to_string(), "disabled".to_string());
    map.insert("getty@.service".to_string(), "indirect".to_string());

    assert_eq!(
        lookup_unit_enablement(&map, "NetworkManager.service"),
        Some("enabled")
    );
    assert_eq!(
        lookup_unit_enablement(&map, "cups.service"),
        Some("disabled")
    );
    assert_eq!(lookup_unit_enablement(&map, "getty@tty2.service"), None);
    assert_eq!(lookup_unit_enablement(&map, "nonexistent.service"), None);
}
