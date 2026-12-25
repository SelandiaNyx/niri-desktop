//! Headless unit tests for pure helpers in `appearance::identity_account::timezone_card`.
//!
//! - **Owns**: Verification of `resolve_timezone_defaults`, `ntp_badge_spec`,
//!   `ntp_toggle_feedback`, `hostname_confirm_body`, and `hostname_apply_feedback` across both
//!   `UiLocale::ZhCn` and `UiLocale::EnUs` without requiring a display server.
//! - **Does NOT own**: Live GTK rendering or Polkit integration tests.

use niridesk_ipc::UiLocale;

use super::super::QUICK_TIMEZONES;
use super::format::{
    PolkitOutcome, hostname_apply_feedback, hostname_confirm_body, ntp_badge_spec,
    ntp_toggle_feedback, resolve_timezone_defaults,
};
use crate::domains::BadgeKind;

fn contains_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn resolve_timezone_defaults_handles_blanks_and_empty_zone_list() {
    let fallback = resolve_timezone_defaults("   ", true, "", &[]);
    assert_eq!(fallback.system_tz, "UTC");
    assert!(fallback.sync_system_tz);
    assert_eq!(fallback.clock_tz, "UTC");
    assert_eq!(
        fallback.available_zones,
        QUICK_TIMEZONES
            .iter()
            .map(|(z, _, _)| (*z).to_string())
            .collect::<Vec<_>>()
    );

    let custom_zones = vec!["Asia/Tokyo".to_string(), "Europe/Paris".to_string()];
    let trimmed = resolve_timezone_defaults("  Asia/Tokyo  ", false, "  ", &custom_zones);
    assert_eq!(trimmed.system_tz, "Asia/Tokyo");
    assert!(!trimmed.sync_system_tz);
    assert_eq!(trimmed.clock_tz, "Asia/Tokyo");
    assert_eq!(trimmed.available_zones, custom_zones);

    let independent =
        resolve_timezone_defaults("Asia/Shanghai", false, " America/New_York ", &custom_zones);
    assert_eq!(independent.system_tz, "Asia/Shanghai");
    assert_eq!(independent.clock_tz, "America/New_York");
}

#[test]
fn ntp_badge_spec_maps_all_states_and_keeps_single_language() {
    let cases = [
        (Some(true), Some(true), BadgeKind::Ok, "已同步", "Synchronized"),
        (Some(true), Some(false), BadgeKind::Accent, "已开启", "Enabled"),
        (Some(true), None, BadgeKind::Accent, "已开启", "Enabled"),
        (Some(false), Some(false), BadgeKind::Neutral, "已关闭", "Disabled"),
        (Some(false), None, BadgeKind::Neutral, "已关闭", "Disabled"),
        (None, Some(true), BadgeKind::Warn, "不可用", "Unavailable"),
        (None, None, BadgeKind::Warn, "不可用", "Unavailable"),
    ];

    for (enabled, synced, kind, zh, en) in cases {
        let spec_zh = ntp_badge_spec(enabled, synced, UiLocale::ZhCn);
        assert_eq!(spec_zh.kind, kind);
        assert_eq!(spec_zh.text, zh);
        assert!(contains_han(spec_zh.text));

        let spec_en = ntp_badge_spec(enabled, synced, UiLocale::EnUs);
        assert_eq!(spec_en.kind, kind);
        assert_eq!(spec_en.text, en);
        assert!(!contains_han(spec_en.text));
    }
}

#[test]
fn ntp_toggle_feedback_covers_outcomes_and_locales() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let on = ntp_toggle_feedback(PolkitOutcome::Applied, true, loc);
        let off = ntp_toggle_feedback(PolkitOutcome::Applied, false, loc);
        let cancel = ntp_toggle_feedback(PolkitOutcome::Cancelled, true, loc);
        let fail = ntp_toggle_feedback(PolkitOutcome::Failed, false, loc);

        assert!(!on.is_error);
        assert!(!off.is_error);
        assert!(!cancel.is_error);
        assert!(fail.is_error);
        assert_ne!(on.message, off.message);

        for fb in [on, off, cancel, fail] {
            match loc {
                UiLocale::ZhCn => assert!(contains_han(fb.message)),
                UiLocale::EnUs => assert!(!contains_han(fb.message)),
            }
        }
    }
}

#[test]
fn hostname_confirm_and_apply_feedback_preserve_exact_semantics() {
    let zh_body = hostname_confirm_body("arch-box", UiLocale::ZhCn);
    assert_eq!(
        zh_body,
        "即将通过系统鉴权将本机主机名更改为 “arch-box”。是否继续？"
    );
    let en_body = hostname_confirm_body("arch-box", UiLocale::EnUs);
    assert_eq!(
        en_body,
        "Change system hostname to \"arch-box\" via Polkit authentication?"
    );
    assert!(!contains_han(&en_body));

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let ok = hostname_apply_feedback(PolkitOutcome::Applied, loc);
        let cancel = hostname_apply_feedback(PolkitOutcome::Cancelled, loc);
        let fail = hostname_apply_feedback(PolkitOutcome::Failed, loc);

        assert!(!ok.is_error);
        assert!(!cancel.is_error);
        assert!(fail.is_error);

        for fb in [ok, cancel, fail] {
            match loc {
                UiLocale::ZhCn => assert!(contains_han(fb.message)),
                UiLocale::EnUs => assert!(!contains_han(fb.message)),
            }
        }
    }
}
