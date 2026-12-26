//! Focused unit tests for `niridesk-greeter::renderer::frame`: clock Bidi/control sanitization,
//! non-finite Cairo guards, SHM buffer bounds checking, and damped shake delegation.

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::RenderError;
use niridesk_lock::state_loader::ClockSnapshot;

use super::controls_and_footer::paint_greeter_frame;
use super::guards::{
    check_shm_buffer_len, finite_or, safe_font_scale, safe_frame_scale, safe_shake_offset_px,
    sanitize_clock_display_fields,
};
use super::output::{compute_error_shake_px, render_greeter_into_shm_buffer};
use super::super::types_copy::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams, HitRect,
    error_feedback_message,
};
use crate::session::SessionKind;

fn assert_finite_rect(rect: HitRect, label: &str) {
    assert!(rect.x.is_finite(), "{label}.x must be finite: {}", rect.x);
    assert!(rect.y.is_finite(), "{label}.y must be finite: {}", rect.y);
    assert!(
        rect.w.is_finite() && rect.w > 0.0,
        "{label}.w must be finite and positive: {}",
        rect.w
    );
    assert!(
        rect.h.is_finite() && rect.h > 0.0,
        "{label}.h must be finite and positive: {}",
        rect.h
    );
}

#[test]
fn sanitize_clock_display_fields_strips_bidi_and_collapses_whitespace_first() {
    let (hh_mm, date) = sanitize_clock_display_fields("09:42", "Friday, December 25");
    assert_eq!(hh_mm, "09:42");
    assert_eq!(date, "Friday, December 25");

    let (hh_mm_dirty, date_dirty) = sanitize_clock_display_fields(
        "\u{202E}09\t:\n42\x07",
        "  Fri\n\t\u{0085}\u{2066}Dec\x1b 25\u{061C}  ",
    );
    assert_eq!(hh_mm_dirty, "09 : 42");
    assert_eq!(date_dirty, "Fri Dec 25");
}

#[test]
fn finite_frame_guards_sanitize_nan_inf_and_non_positive_inputs() {
    assert_eq!(safe_frame_scale(f64::NAN), 1.0);
    assert_eq!(safe_frame_scale(f64::INFINITY), 1.0);
    assert_eq!(safe_frame_scale(f64::NEG_INFINITY), 1.0);
    assert_eq!(safe_frame_scale(0.0), 1.0);
    assert_eq!(safe_frame_scale(-2.0), 1.0);
    assert_eq!(safe_frame_scale(0.1), 0.75);
    assert_eq!(safe_frame_scale(9.0), 4.0);
    assert_eq!(safe_frame_scale(1.25), 1.25);

    assert_eq!(safe_font_scale(f64::NAN), 1.0);
    assert_eq!(safe_font_scale(f64::INFINITY), 1.0);
    assert_eq!(safe_font_scale(0.0), 1.0);
    assert_eq!(safe_font_scale(-1.5), 1.0);
    assert_eq!(safe_font_scale(1.15), 1.15);

    assert_eq!(safe_shake_offset_px(f64::NAN, 1.25), 0.0);
    assert_eq!(safe_shake_offset_px(f64::INFINITY, 1.25), 0.0);
    assert_eq!(safe_shake_offset_px(f64::MAX, 4.0), 0.0);
    assert_eq!(safe_shake_offset_px(-8.0, f64::NAN), 0.0);
    assert_eq!(safe_shake_offset_px(-8.0, 1.25), -10.0);

    assert_eq!(finite_or(f64::NAN, 42.0), 42.0);
    assert_eq!(finite_or(f64::NEG_INFINITY, 42.0), 42.0);
    assert_eq!(finite_or(3.5, 42.0), 3.5);
}

#[test]
fn check_shm_buffer_len_rejects_invalid_dims_and_short_slices() {
    assert!(matches!(
        check_shm_buffer_len(0, 100, 4096),
        Err(RenderError::InvalidDimensions {
            width: 0,
            height: 100
        })
    ));
    assert!(matches!(
        check_shm_buffer_len(-4, 100, 4096),
        Err(RenderError::InvalidDimensions {
            width: -4,
            height: 100
        })
    ));
    assert!(matches!(
        check_shm_buffer_len(100, -1, 4096),
        Err(RenderError::InvalidDimensions {
            width: 100,
            height: -1
        })
    ));
    let expected_stride = Format::ARgb32.stride_for_width(64);
    assert!(expected_stride.is_ok());
    if let Ok(stride) = expected_stride {
        let exact = (stride as usize) * 32;
        assert!(matches!(
            check_shm_buffer_len(64, 32, exact - 1),
            Err(RenderError::InvalidDimensions {
                width: 64,
                height: 32
            })
        ));
        assert_eq!(check_shm_buffer_len(64, 32, exact).ok(), Some(stride));
    }
}

#[test]
fn paint_greeter_frame_stays_clean_with_non_finite_scale_and_shake() -> Result<(), RenderError> {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let mut clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
    clock.hh_mm = "\u{202E}09\t:\n42\x07".to_string();
    clock.date_subtitle = "\u{2066}Fri\nDec\x1b 25".to_string();
    let backdrop = GreeterBackdropCache::build(640, 360, 1.0, &theme, None)?;
    let surface = ImageSurface::create(Format::ARgb32, 640, 360)?;
    let cr = Context::new(&surface)?;

    let params = GreeterFrameParams {
        theme: &theme,
        locale: UiLocale::EnUs,
        scale_factor: f64::NAN,
        clock: &clock,
        username: "alice",
        multiple_users: false,
        session_name: "Niri",
        session_kind: SessionKind::Wayland,
        multiple_sessions: false,
        focus: GreeterFocus::Password,
        auth_state: GreeterAuthVisualState::Error {
            failed_attempts: 1,
            shake_offset_px: f64::INFINITY,
            detail: None,
        },
        pam_banner: None,
        caps_lock_active: false,
        hovered: None,
        pending_power_confirm: None,
        battery: None,
        layout_short_name: None,
    };

    let hit = paint_greeter_frame(&cr, &backdrop, &params)?;
    assert_eq!(cr.status(), Ok(()));
    assert_finite_rect(hit.user_pill, "user_pill");
    assert_finite_rect(hit.session_pill, "session_pill");
    assert_finite_rect(hit.input_capsule, "input_capsule");
    // In `Error` state, the submit keycap is hidden so `submit_button` collapses to a finite zero rect.
    assert!(
        hit.submit_button.x.is_finite()
            && hit.submit_button.y.is_finite()
            && hit.submit_button.w.is_finite()
            && hit.submit_button.h.is_finite()
            && hit.submit_button.w >= 0.0
            && hit.submit_button.h >= 0.0,
        "submit_button must be finite and non-negative: {:?}",
        hit.submit_button
    );
    assert_finite_rect(hit.reboot_pill, "reboot_pill");
    assert_finite_rect(hit.poweroff_pill, "poweroff_pill");

    let mut tiny = [0_u8; 16];
    assert!(matches!(
        render_greeter_into_shm_buffer(&mut tiny, &backdrop, &params),
        Err(RenderError::InvalidDimensions {
            width: 640,
            height: 360
        })
    ));
    Ok(())
}

#[test]
fn compute_error_shake_px_respects_reduced_motion_and_bounds() {
    assert_eq!(compute_error_shake_px(0.1, 0.45, true), 0.0);
    assert_eq!(compute_error_shake_px(0.5, 0.45, false), 0.0);
    let mid = compute_error_shake_px(0.05, 0.45, false);
    assert!(mid.is_finite());
}

#[test]
fn hit_rect_rejects_non_finite_and_error_feedback_sanitizes_and_bounds_detail() {
    let inf_rect = HitRect {
        x: 0.0,
        y: 0.0,
        w: f64::INFINITY,
        h: 40.0,
    };
    assert!(!inf_rect.contains(10.0, 10.0));
    let finite_rect = HitRect {
        x: 10.0,
        y: 10.0,
        w: 50.0,
        h: 20.0,
    };
    assert!(finite_rect.contains(20.0, 20.0));
    assert!(!finite_rect.contains(f64::NAN, 20.0));

    // Bidi-obfuscated generic failure falls back to localized message, as does Bidi-only detail.
    let generic = error_feedback_message(UiLocale::EnUs, 2, Some("Authentication \u{202E}failure"));
    assert!(generic.contains("attempt 2"));
    let blank = error_feedback_message(UiLocale::EnUs, 3, Some("\u{202E}\u{200B}\x07"));
    assert!(blank.contains("attempt 3"));
    let long_detail = format!("\u{202E}{}", "e".repeat(400));
    let sanitized = error_feedback_message(UiLocale::EnUs, 1, Some(&long_detail));
    assert_eq!(sanitized.chars().count(), 200);
    assert!(!sanitized.contains('\u{202E}'));
}
