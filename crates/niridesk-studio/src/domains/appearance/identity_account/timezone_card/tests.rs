//! Headless pure-Rust unit tests for `appearance::identity_account::timezone_card`.
//!
//! - **Owns**: Deterministic verification of `resolve_timezone_defaults`, `ntp_badge_spec`,
//!   `ntp_toggle_feedback`, `hostname_confirm_body`, `hostname_apply_feedback`, and the
//!   RFC-1123 hostname / `timedatectl` compatibility builders across both
//!   `UiLocale::ZhCn` and `UiLocale::EnUs` without a GTK display server, `env::set_var`, or
//!   hardcoded host paths.
//! - **Does NOT own**: Live GTK rendering or Polkit D-Bus integration tests.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    build_set_hostname_invocation, build_set_ntp_invocation, validate_rfc1123_hostname,
};

use super::super::QUICK_TIMEZONES;
use super::format::{
    PolkitOutcome, StatusFeedback, hostname_apply_feedback, hostname_confirm_body, ntp_badge_spec,
    ntp_toggle_feedback, resolve_timezone_defaults,
};
use crate::domains::BadgeKind;

type NtpBadgeCase = (Option<bool>, Option<bool>, BadgeKind, &'static str, &'static str);
type PolkitFeedbackFn = fn(PolkitOutcome, UiLocale) -> StatusFeedback;
type HostnameCase<'a> = (&'a str, bool);

const LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

const OUTCOMES: [PolkitOutcome; 3] = [
    PolkitOutcome::Applied,
    PolkitOutcome::Unauthorized,
    PolkitOutcome::Failed,
];

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_SPACES: [char; 10] = [
    ' ', '\t', '\r', '\n', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{2003}', '\u{3000}',
];

const fn is_ascii_iana_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if !b.is_ascii_graphic() {
            return false;
        }
        i += 1;
    }
    true
}

const fn quick_timezones_are_well_formed() -> bool {
    if QUICK_TIMEZONES.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < QUICK_TIMEZONES.len() {
        let (iana, zh, en) = QUICK_TIMEZONES[i];
        if !is_ascii_iana_token(iana) || zh.is_empty() || en.is_empty() {
            return false;
        }
        i += 1;
    }
    true
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn contains_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn has_forbidden_display_char(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c))
}

fn assert_single_language(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(to_design_locale(loc), text),
        Ok(()),
        "copy audit failed for {loc:?}: {text:?}"
    );
    match loc {
        UiLocale::ZhCn => assert!(contains_han(text), "expected Han copy in {text:?}"),
        UiLocale::EnUs => assert!(!contains_han(text), "unexpected Han copy in {text:?}"),
    }
}

#[test]
fn resolve_timezone_defaults_handles_blanks_unicode_ws_and_empty_zone_list() {
    const { assert!(quick_timezones_are_well_formed()) };
    const { assert!(UNICODE_SPACES.len() == 10) };

    let expected_fallback: Vec<String> = Vec::new();
    let fallback = resolve_timezone_defaults("   ", true, "", &[]);
    assert_eq!(fallback.system_tz, "");
    assert!(fallback.sync_system_tz);
    assert_eq!(fallback.clock_tz, "");
    assert_eq!(fallback.available_zones, expected_fallback);

    // Every individual Unicode whitespace scalar must normalize to empty -> fallback.
    for ws in UNICODE_SPACES {
        let only_ws = ws.to_string();
        let resolved = resolve_timezone_defaults(&only_ws, false, &only_ws, &[]);
        assert_eq!(resolved.system_tz, "", "failed for ws {ws:?}");
        assert_eq!(resolved.clock_tz, "", "failed for ws {ws:?}");
        assert!(!resolved.sync_system_tz);
        assert_eq!(resolved.available_zones, expected_fallback);
    }

    let custom_zones = vec!["Asia/Tokyo".to_string(), "Europe/Paris".to_string()];
    let trimmed = resolve_timezone_defaults(
        "\u{00A0}\u{3000}Asia/Tokyo\u{2003}\t\n",
        false,
        "\r\n\u{0085}\u{000B}\u{000C}",
        &custom_zones,
    );
    assert!(trimmed.system_tz.is_empty());
    assert!(!trimmed.sync_system_tz);
    assert!(trimmed.clock_tz.is_empty());
    assert_eq!(trimmed.available_zones, custom_zones);

    // `sync_system_tz` is preserved verbatim and does not silently overwrite an explicit clock tz.
    let synced_with_explicit =
        resolve_timezone_defaults("Asia/Shanghai", true, " America/New_York ", &custom_zones);
    assert_eq!(synced_with_explicit.system_tz, "Asia/Shanghai");
    assert!(synced_with_explicit.sync_system_tz);
    assert_eq!(synced_with_explicit.clock_tz, "America/New_York");
}

#[test]
fn resolve_timezone_defaults_preserves_caller_zone_order_and_rejects_bidi_or_controls() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };

    let ordered = vec![
        "Pacific/Auckland".to_string(),
        "UTC".to_string(),
        "America/Chicago".to_string(),
        "UTC".to_string(),
    ];
    let resolved = resolve_timezone_defaults("Europe/Berlin", false, "Asia/Seoul", &ordered);
    assert_eq!(resolved.available_zones, ordered);

    // Fallback zones must contain no Bidi, control chars, or path-traversal segments.
    let fallback = resolve_timezone_defaults("", true, "", &["Asia/Tokyo".into(), "../UTC".into(), "unsafe\0".into()]);
    assert_eq!(fallback.available_zones, ["Asia/Tokyo"]);
    for zone in &fallback.available_zones {
        assert!(!has_forbidden_display_char(zone), "bad fallback zone {zone:?}");
        assert!(!zone.contains(".."), "traversal in fallback zone {zone:?}");
        assert!(!zone.starts_with('/') && !zone.ends_with('/'));
    }

    // Bidi and control-only inputs must remain unknown.
    let bidi_only = "\u{200B}\u{202E}\u{FEFF}";
    let rejected = resolve_timezone_defaults(bidi_only, false, "\x07", &[]);
    assert_eq!(rejected.system_tz, "");
    assert_eq!(rejected.clock_tz, "");

    // Invalid clock_tz falls back to valid system_tz; every canonical Bidi char is rejected.
    let clock_fallback = resolve_timezone_defaults("Asia/Tokyo", false, "\x07", &[]);
    assert_eq!(clock_fallback.system_tz, "Asia/Tokyo");
    assert_eq!(clock_fallback.clock_tz, "Asia/Tokyo");

    for ch in ALL_17_BIDI_CHARS {
        let wrapped = format!("{ch}Asia/Tokyo");
        let internal = format!("Asia/{ch}Tokyo");
        let solo = ch.to_string();
        for bad in [wrapped, internal, solo] {
            let res = resolve_timezone_defaults(&bad, false, &bad, &[]);
            assert_eq!(res.system_tz, "", "system_tz leaked Bidi {ch:?} in {bad:?}");
            assert_eq!(res.clock_tz, "", "clock_tz leaked Bidi {ch:?} in {bad:?}");
        }
    }

    // Embedded or non-whitespace C0/DEL/C1 controls are rejected cleanly.
    for code in (0x00_u8..=0x1F_u8)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F_u8)
    {
        let ch = code as char;
        let internal = format!("Asia/{ch}Tokyo");
        let res = resolve_timezone_defaults(&internal, false, &internal, &[]);
        assert_eq!(res.system_tz, "", "system_tz leaked ctrl {ch:?}");
        assert_eq!(res.clock_tz, "", "clock_tz leaked ctrl {ch:?}");
    }
}

#[test]
fn ntp_badge_spec_maps_all_nine_state_pairs_and_passes_copy_audit() {
    const { assert!(LOCALES.len() == 2) };

    let cases: [NtpBadgeCase; 9] = [
        (Some(true), Some(true), BadgeKind::Ok, "已同步", "Synchronized"),
        (Some(true), Some(false), BadgeKind::Accent, "运行中", "Running"),
        (Some(true), None, BadgeKind::Accent, "运行中", "Running"),
        (Some(false), Some(true), BadgeKind::Neutral, "已停止", "Stopped"),
        (Some(false), Some(false), BadgeKind::Neutral, "已停止", "Stopped"),
        (Some(false), None, BadgeKind::Neutral, "已停止", "Stopped"),
        (None, Some(true), BadgeKind::Warn, "未读取", "Not read"),
        (None, Some(false), BadgeKind::Warn, "未读取", "Not read"),
        (None, None, BadgeKind::Warn, "未读取", "Not read"),
    ];

    for (enabled, synced, kind, zh, en) in cases {
        for loc in LOCALES {
            let spec = ntp_badge_spec(enabled, synced, loc);
            let expected = match loc {
                UiLocale::ZhCn => zh,
                UiLocale::EnUs => en,
            };
            assert_eq!(spec.kind, kind);
            assert_eq!(spec.text, expected);
            assert_eq!(spec.text.trim(), spec.text);
            assert!(!has_forbidden_display_char(spec.text));
            assert_single_language(loc, spec.text);
        }
    }
}

#[test]
fn ntp_toggle_feedback_covers_full_outcome_effective_locale_matrix() {
    const { assert!(OUTCOMES.len() == 3) };

    for loc in LOCALES {
        let on = ntp_toggle_feedback(PolkitOutcome::Applied, true, loc);
        let off = ntp_toggle_feedback(PolkitOutcome::Applied, false, loc);
        assert!(!on.is_error);
        assert!(!off.is_error);
        assert_ne!(on.message, off.message);

        // Unauthorized and Failed copy must be invariant with respect to `effective`.
        let cancel_t = ntp_toggle_feedback(PolkitOutcome::Unauthorized, true, loc);
        let cancel_f = ntp_toggle_feedback(PolkitOutcome::Unauthorized, false, loc);
        assert_eq!(cancel_t, cancel_f);
        assert!(!cancel_t.is_error);

        let fail_t = ntp_toggle_feedback(PolkitOutcome::Failed, true, loc);
        let fail_f = ntp_toggle_feedback(PolkitOutcome::Failed, false, loc);
        assert_eq!(fail_t, fail_f);
        assert!(fail_t.is_error);

        assert_ne!(on.message, cancel_t.message);
        assert_ne!(off.message, cancel_t.message);
        assert_ne!(cancel_t.message, fail_t.message);

        for fb in [on, off, cancel_t, fail_t] {
            assert_eq!(fb.message.trim(), fb.message);
            assert!(!has_forbidden_display_char(fb.message));
            assert_single_language(loc, fb.message);
        }
    }
}

#[test]
fn hostname_apply_feedback_matches_polkit_error_contract_and_locale_purity() {
    const { assert!(OUTCOMES.len() == 3) };

    let host_fb: PolkitFeedbackFn = hostname_apply_feedback;
    for loc in LOCALES {
        let mut seen = Vec::with_capacity(OUTCOMES.len());
        for outcome in OUTCOMES {
            let fb = host_fb(outcome, loc);
            let ntp_ref = ntp_toggle_feedback(outcome, true, loc);
            assert_eq!(fb.is_error, ntp_ref.is_error);
            assert_eq!(fb.is_error, matches!(outcome, PolkitOutcome::Failed));
            assert_eq!(fb.message.trim(), fb.message);
            assert!(!has_forbidden_display_char(fb.message));
            assert_single_language(loc, fb.message);
            assert!(!seen.contains(&fb.message), "duplicate feedback for {outcome:?}");
            seen.push(fb.message);
            // Determinism check.
            assert_eq!(host_fb(outcome, loc), fb);
        }
    }
}

#[test]
fn hostname_confirm_body_preserves_templates_bounds_and_single_language_copy() {
    let max_host = "a".repeat(63);
    assert_eq!(
        hostname_confirm_body("arch-box", UiLocale::ZhCn),
        "即将通过系统鉴权将本机主机名更改为 “arch-box”。是否继续？"
    );
    assert_eq!(
        hostname_confirm_body("arch-box", UiLocale::EnUs),
        "Change system hostname to \"arch-box\" via Polkit authentication?"
    );

    for host in ["", "a", "arch-box", "UTC", "node-01", max_host.as_str()] {
        for loc in LOCALES {
            let body = hostname_confirm_body(host, loc);
            assert!(body.contains(host));
            assert_eq!(body.trim(), body);
            assert!(!has_forbidden_display_char(&body));
            // Strip only the caller-supplied hostname token to audit the localized template.
            let template_only = if host.is_empty() {
                body.clone()
            } else {
                body.replace(host, "")
            };
            assert_single_language(loc, &template_only);
        }
    }

    // Defense-in-depth: `hostname_confirm_body` sanitizes raw Bidi/controls and bounds length.
    let raw_hostile = "\u{200B}host\r\n\t\x07\u{202E}name\u{FEFF}";
    for loc in LOCALES {
        let body = hostname_confirm_body(raw_hostile, loc);
        assert!(!has_forbidden_display_char(&body));
        assert!(body.contains("host name"));

        let over = hostname_confirm_body(&"z".repeat(80), loc);
        assert!(!has_forbidden_display_char(&over));
        assert!(over.contains(&format!("{}…", "z".repeat(62))));
    }
    for ch in ALL_17_BIDI_CHARS {
        let injected = format!("host{ch}name");
        let body = hostname_confirm_body(&injected, UiLocale::EnUs);
        assert!(!body.contains(ch), "Bidi char {ch:?} leaked in {body:?}");
        assert!(body.contains("hostname"));
    }
}

#[test]
fn hostname_validator_accepts_rfc1123_bounds_and_rejects_injection_paths_units() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };

    let max_63 = "a".repeat(63);
    let over_64 = "a".repeat(64);
    let huge_256 = "z".repeat(256);
    let mixed_63 = format!("A{}-0", "b9".repeat(30));
    assert_eq!(mixed_63.len(), 63);

    let cases: [HostnameCase<'_>; 30] = [
        ("a", true),
        ("0", true),
        ("arch-box", true),
        ("HOST-01", true),
        ("a-b-c", true),
        ("  my-host  ", true),
        ("\u{00A0}my-host\u{3000}", false),
        (max_63.as_str(), true),
        (mixed_63.as_str(), true),
        ("", false),
        ("   ", false),
        ("-", false),
        ("-lead", false),
        ("trail-", false),
        (over_64.as_str(), false),
        (huge_256.as_str(), false),
        ("box;id", false),
        ("box$(id)", false),
        ("box`id`", false),
        ("box|cat", false),
        ("box&bg", false),
        ("../etc/hostname", false),
        ("foo/bar", false),
        ("foo.service", false),
        ("foo.local", false),
        ("foo bar", false),
        ("foo\u{00A0}bar", false),
        ("--help", false),
        ("-H", false),
        ("中文主机", false),
    ];

    for (raw, expect_ok) in cases {
        let res = validate_rfc1123_hostname(raw);
        assert_eq!(
            res.is_ok(),
            expect_ok,
            "unexpected result for {raw:?}: {res:?}"
        );
        if let Ok(clean) = res {
            assert_eq!(clean, raw.trim());
            assert!((1..=63).contains(&clean.len()));
            assert!(!clean.starts_with('-') && !clean.ends_with('-'));
            let (bin, args) = build_set_hostname_invocation(raw)
                .unwrap_or_else(|err| panic!("expected invocation for {raw:?}: {err}"));
            assert_eq!(bin, "hostnamectl");
            assert_eq!(args, vec!["set-hostname".to_string(), clean]);
        } else {
            assert!(build_set_hostname_invocation(raw).is_err());
        }
    }

    // `timedatectl set-ntp` invocation builder must stay strictly boolean.
    assert_eq!(
        build_set_ntp_invocation(true),
        ("timedatectl", vec!["set-ntp".to_string(), "true".to_string()])
    );
    assert_eq!(
        build_set_ntp_invocation(false),
        ("timedatectl", vec!["set-ntp".to_string(), "false".to_string()])
    );
}

#[test]
fn hostname_validator_rejects_all_17_bidi_and_all_c0_c1_controls() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };

    for ch in ALL_17_BIDI_CHARS {
        for candidate in [
            format!("{ch}arch"),
            format!("arch{ch}box"),
            format!("arch{ch}"),
            ch.to_string(),
        ] {
            assert!(
                validate_rfc1123_hostname(&candidate).is_err(),
                "Bidi char {ch:?} was accepted in {candidate:?}"
            );
            assert!(build_set_hostname_invocation(&candidate).is_err());
        }
    }

    for code in (0x00_u8..=0x1F_u8)
        .chain(std::iter::once(0x7F_u8))
        .chain(0x80_u8..=0x9F_u8)
    {
        let ch = code as char;
        for candidate in [format!("{ch}arch"), format!("arch{ch}box"), format!("arch{ch}")] {
            assert!(
                validate_rfc1123_hostname(&candidate).is_err(),
                "control char {ch:?} was accepted in {candidate:?}"
            );
        }
    }
}

#[test]
fn pure_structs_support_deterministic_equality_clone_and_debug() {
    let resolved_a = resolve_timezone_defaults("Asia/Shanghai", true, "", &[]);
    let resolved_b = resolved_a.clone();
    assert_eq!(resolved_a, resolved_b);
    assert!(!format!("{resolved_a:?}").is_empty());

    let badge_a = ntp_badge_spec(Some(true), Some(true), UiLocale::EnUs);
    let badge_b = badge_a;
    assert_eq!(badge_a, badge_b);
    assert!(!format!("{badge_a:?}").is_empty());

    let fb_a = hostname_apply_feedback(PolkitOutcome::Applied, UiLocale::ZhCn);
    let fb_b = fb_a;
    assert_eq!(fb_a, fb_b);
    assert!(!format!("{fb_a:?}").is_empty());
}

#[test]
fn sleeping_time_service_has_an_explicit_probe_and_fits_both_languages() {
    use gtk4::prelude::*;
    crate::run_on_adw_test_thread(|| {
        for locale in UiLocale::ALL {
            let view = super::layout::build_card_layout(false, true, locale);
            assert!(!view.ntp_switch.is_sensitive());
            assert!(!view.read_ntp.is_visible());
            view.read_ntp.set_visible(true);
            view.ntp_badge.set_text(ntp_badge_spec(None, None, locale).text);
            let width = view.card.measure(gtk4::Orientation::Horizontal, -1).0;
            let height = view.card.measure(gtk4::Orientation::Vertical, width.max(480)).0;
            eprintln!("passive NTP {locale:?} min={width}px h480={height}px");
            assert!((1..=480).contains(&width));
            view.host_summary.set_text(&"x".repeat(64));
            view.undo_host.set_visible(true);
            view.undo_ntp.set_visible(true);
            view.ntp_startup_row.set_visible(true);
            view.ntp_badge.set_text(ntp_badge_spec(Some(true),Some(true),locale).text);
            view.ntp_unit.set_text("systemd-timesyncd.service");
            let reviewed = view.card.measure(gtk4::Orientation::Horizontal,-1).0;
            eprintln!("reviewed controls {locale:?} min={reviewed}px");
            assert!((1..=480).contains(&reviewed));
            let preview = super::layout::build_card_layout(true, true, locale);
            assert!(!preview.ntp_switch.is_sensitive());
            assert!(!preview.apply_host_btn.is_sensitive());
            assert!(!preview.read_ntp.is_sensitive());
        }
    });
}
