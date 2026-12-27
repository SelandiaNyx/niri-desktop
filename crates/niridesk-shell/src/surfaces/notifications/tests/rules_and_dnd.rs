//! Unit tests for bilingual 2FA/OTP extraction rules (`otp_extract`) and Do-Not-Disturb snooze
//! presets & quiet-hours scheduling (`dnd_schedule`).
//!
//! - **Owns**: OTP true-positive/false-positive regression tests and DND snooze/quiet-hours tests.
//! - **Does NOT own**: Notification app grouping, query filtering, GTK drawer widgets, or
//!   adversarial latency checks (`drawer_and_filter`).
//! - **Safety**: Pure in-memory unit tests; no GTK display init or filesystem writes.

use niridesk_ipc::UiLocale;
use niridesk_sys::system_ops::notification_rules::DndScheduleConfig;
use tokio::sync::mpsc;

use crate::state::UiEvent;

use super::super::dnd_schedule::{
    DndScheduleController, DndSnoozePreset, ensure_dnd_state, format_quiet_window,
    next_quiet_preset,
};
use super::super::otp_extract::extract_otp_code;

// -----------------------------------------------------------------------------
// Bilingual 2FA / OTP extraction true-positive tests
// -----------------------------------------------------------------------------

#[test]
fn otp_zh_standard_6_digit() {
    assert_eq!(
        extract_otp_code("短信通知", "您的验证码是 482913，5分钟内有效。"),
        Some("482913".to_string())
    );
}

#[test]
fn otp_zh_dynamic_4_digit() {
    assert_eq!(
        extract_otp_code("安全中心", "【银行】动态码：9042，请勿泄露给他人。"),
        Some("9042".to_string())
    );
}

#[test]
fn otp_zh_in_summary_and_8_digit_security_code() {
    assert_eq!(
        extract_otp_code("校验码 731528", "您正在登录新设备，请确认。"),
        Some("731528".to_string())
    );
    assert_eq!(
        extract_otp_code("", "本次登录安全码为 55102914，10 分钟内有效。"),
        Some("55102914".to_string())
    );
}

#[test]
fn otp_zh_alphanumeric_and_order_prefix_override() {
    assert_eq!(
        extract_otp_code("登录提醒", "您的动态口令: A7K9M2，请及时输入"),
        Some("A7K9M2".to_string())
    );
    assert_eq!(
        extract_otp_code("订单已发出", "您的登录验证码是 618429，感谢使用。"),
        Some("618429".to_string())
    );
}

#[test]
fn otp_en_2fa_and_google_g_prefix() {
    assert_eq!(
        extract_otp_code("GitHub", "Your 2FA verification code is 482913."),
        Some("482913".to_string())
    );
    assert_eq!(
        extract_otp_code("Google", "G-918273 is your Google verification code."),
        Some("918273".to_string())
    );
}

#[test]
fn otp_en_dashed_groups_and_pin_and_mfa() {
    assert_eq!(
        extract_otp_code("Discord", "Use OTP 482-913 to finish signing in."),
        Some("482913".to_string())
    );
    assert_eq!(
        extract_otp_code("Bank Alert", "One-time passcode: 1234-5678"),
        Some("12345678".to_string())
    );
    assert_eq!(
        extract_otp_code("Login", "Your PIN is 8420"),
        Some("8420".to_string())
    );
    assert_eq!(
        extract_otp_code("Auth", "Your MFA code: B4X9T2"),
        Some("B4X9T2".to_string())
    );
}

// -----------------------------------------------------------------------------
// Bilingual 2FA / OTP false-positive rejection tests
// -----------------------------------------------------------------------------

#[test]
fn otp_rejects_calendar_years() {
    assert_eq!(
        extract_otp_code("Release", "Verification update for 2025"),
        None
    );
    assert_eq!(
        extract_otp_code("Summary", "Your 2026 security review code"),
        None
    );
    assert_eq!(
        extract_otp_code("Archive", "OTP log 1999 archived"),
        None
    );
}

#[test]
fn otp_rejects_prices_and_currency_amounts() {
    assert_eq!(
        extract_otp_code("Billing", "Verification charge $1999 complete"),
        None
    );
    assert_eq!(
        extract_otp_code("账单", "验证码核验扣款 ¥2990 元成功"),
        None
    );
    assert_eq!(
        extract_otp_code("Receipt", "OTP billing total 1999.00 USD"),
        None
    );
}

#[test]
fn otp_rejects_phone_numbers() {
    assert_eq!(
        extract_otp_code("Support", "Verify by calling +86 138 0013 8000"),
        None
    );
    assert_eq!(
        extract_otp_code("Call", "Verification line 400-820-8820"),
        None
    );
    assert_eq!(
        extract_otp_code("Too Long", "Your OTP is 123456789012"),
        None
    );
}

#[test]
fn otp_rejects_urls_paths_and_hex_values() {
    assert_eq!(
        extract_otp_code("Link", "Verify at https://example.com/auth/482913 now"),
        None
    );
    assert_eq!(
        extract_otp_code("Debug", "Verification address 0x482913"),
        None
    );
}

#[test]
fn otp_rejects_non_otp_code_qualifiers() {
    assert_eq!(
        extract_otp_code("Build", "Process exited with exit code 4829"),
        None
    );
    assert_eq!(
        extract_otp_code("CI", "HTTP status code 5023 returned"),
        None
    );
    assert_eq!(
        extract_otp_code("Shipping", "Your zip code is 94107"),
        None
    );
    assert_eq!(
        extract_otp_code("Sale", "Use promo code 558899 at checkout"),
        None
    );
}

#[test]
fn otp_rejects_order_ids_and_cue_less_numbers() {
    assert_eq!(
        extract_otp_code("Shop", "Verify order #8839201"),
        None
    );
    assert_eq!(
        extract_otp_code("快递", "验证码通知前订单号 8839201 已发货"),
        None
    );
    assert_eq!(
        extract_otp_code("No Cue", "Random number 482913 in normal message"),
        None
    );
}

#[test]
fn otp_prefers_code_nearest_to_cue_and_skips_durations() {
    assert_eq!(
        extract_otp_code("", "有效时间 1800 秒，您的验证码为 394812。"),
        Some("394812".to_string())
    );
    assert_eq!(
        extract_otp_code("", "Your verification code 774102 expires in 300 seconds"),
        Some("774102".to_string())
    );
}

#[test]
fn otp_handles_multibyte_fullwidth_whitespace_without_panicking() {
    // `\u{3000}` is 3 UTF-8 bytes; slicing at `rfind_pos + 1` previously panicked on char boundary.
    assert_eq!(
        extract_otp_code("短信通知", "您的验证码是\u{3000}482913\u{3000}请勿泄露。"),
        Some("482913".to_string())
    );
    assert_eq!(
        extract_otp_code("安全验证", "\u{3000}动态码\u{3000}918273\u{3000}5分钟内有效"),
        Some("918273".to_string())
    );
    // Neighbor rejections separated by full-width whitespace must stay rejected and panic-free.
    assert_eq!(
        extract_otp_code("链接", "验证码详情\u{3000}https://example.com/auth/482913\u{3000}请查看"),
        None
    );
    assert_eq!(
        extract_otp_code("账单", "验证码核验\u{3000}¥2990\u{3000}元成功"),
        None
    );
    assert_eq!(
        extract_otp_code("快递", "验证码通知前订单号\u{3000}8839201\u{3000}已发货"),
        None
    );
    assert_eq!(
        extract_otp_code("支持", "Verify\u{3000}call\u{3000}+86\u{3000}138\u{3000}0013\u{3000}8000"),
        None
    );
}

// -----------------------------------------------------------------------------
// DND snooze & quiet-hours helper tests
// -----------------------------------------------------------------------------

#[test]
fn dnd_snooze_presets_and_ensure_state_avoid_spurious_toggles() {
    assert_eq!(DndSnoozePreset::Off.duration_secs(), None);
    assert_eq!(DndSnoozePreset::Minutes30.duration_secs(), Some(1800));
    assert_eq!(DndSnoozePreset::Hours1.duration_secs(), Some(3600));
    assert_eq!(DndSnoozePreset::Hours2.duration_secs(), Some(7200));

    let (tx, mut rx) = mpsc::unbounded_channel();
    ensure_dnd_state(true, true, &tx);
    assert!(rx.try_recv().is_err());
    ensure_dnd_state(false, true, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
    ensure_dnd_state(true, false, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
}

#[test]
fn dnd_quiet_window_formatting_and_preset_cycling() {
    let sched = DndScheduleController::new(true);
    assert!(!sched.has_active_snooze_timer());
    assert_eq!(
        format_quiet_window(&DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 23 * 60,
            end_minute: 8 * 60,
        }),
        "23:00–08:00"
    );
    assert_eq!(
        format_quiet_window(&DndScheduleConfig {
            quiet_hours_enabled: true,
            start_minute: 9999,
            end_minute: 420,
        }),
        "23:59–07:00"
    );
    assert_eq!(next_quiet_preset(23 * 60, 8 * 60), (0, 8 * 60));
    assert_eq!(next_quiet_preset(0, 8 * 60), (60, 9 * 60));
    assert_eq!(next_quiet_preset(60, 9 * 60), (22 * 60, 7 * 60));
}

#[test]
fn dnd_quiet_hours_respects_manual_override_until_window_exit() {
    let sched = DndScheduleController::new(true);
    let cfg = DndScheduleConfig {
        quiet_hours_enabled: true,
        start_minute: 23 * 60,
        end_minute: 8 * 60,
    };
    *sched.config.borrow_mut() = cfg.clone();
    let (tx, mut rx) = mpsc::unbounded_channel();

    // Entering quiet hours with DND initially off (no true->false transition) auto-enables DND.
    sched.observe_dnd_state_at(false, 23 * 60);
    assert!(!sched.quiet_manual_override.get());
    sched.evaluate_quiet_hours_at(&cfg, 23 * 60, false, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
    assert!(sched.quiet_auto_engaged.get());

    // Simulate DND turning on, then user manually disabling DND inside quiet hours (23:15).
    sched.observe_dnd_state_at(true, 23 * 60 + 1);
    assert!(!sched.quiet_manual_override.get());
    sched.observe_dnd_state_at(false, 23 * 60 + 15);
    assert!(sched.quiet_manual_override.get());
    assert!(!sched.quiet_auto_engaged.get());

    // Repeated ticks across the rest of the quiet window must NOT re-enable DND.
    for min in [23 * 60 + 16, 0, 2 * 60, 7 * 60 + 59] {
        sched.evaluate_quiet_hours_at(&cfg, min, false, &tx);
        assert!(rx.try_recv().is_err(), "must not re-enable DND at minute {min}");
    }

    // Exiting quiet hours (08:00) clears the latch cleanly without a spurious toggle.
    sched.evaluate_quiet_hours_at(&cfg, 8 * 60, false, &tx);
    assert!(!sched.quiet_manual_override.get());
    assert!(rx.try_recv().is_err());

    // Re-entering quiet hours next evening auto-enables DND again.
    sched.evaluate_quiet_hours_at(&cfg, 23 * 60, false, &tx);
    assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleDnd)));
    assert!(sched.quiet_auto_engaged.get());

    // Re-enabling DND manually inside quiet hours clears any override latch too.
    sched.observe_dnd_state_at(false, 23 * 60 + 30);
    assert!(sched.quiet_manual_override.get());
    sched.observe_dnd_state_at(true, 23 * 60 + 35);
    assert!(!sched.quiet_manual_override.get());
}

#[test]
fn dnd_snooze_labels_are_strictly_localized() {
    for p in DndSnoozePreset::ALL {
        let zh = p.label(UiLocale::ZhCn);
        let en = p.label(UiLocale::EnUs);
        assert!(zh.chars().any(|c| !c.is_ascii() || c.is_ascii_digit()));
        assert!(en.is_ascii());
    }
}
