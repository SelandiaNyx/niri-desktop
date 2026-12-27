//! Focused unit tests for `niridesk-greeter::renderer::frame`: clock Bidi/control/whitespace
//! sanitization, non-finite Cairo guards, SHM buffer bounds checking, offscreen PNG output,
//! hit-map priority, all auth/chrome states, and damped shake delegation.

use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::RenderError;
use niridesk_lock::state_loader::ClockSnapshot;

use super::super::types_copy::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams, GreeterHitMap,
    HitRect, HoveredTarget, PamBanner, error_feedback_message,
};
use super::controls_and_footer::paint_greeter_frame;
use super::guards::{
    MAX_CLOCK_TIME_CHARS, MAX_DATE_SUBTITLE_CHARS, check_shm_buffer_len, finite_or,
    safe_font_scale, safe_frame_scale, safe_shake_offset_px, sanitize_clock_display_fields,
};
use super::output::{
    compute_error_shake_px, render_greeter_into_shm_buffer, render_greeter_preview_png,
};
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::session::SessionKind;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalar values (`Zs`/`Zl`/`Zp`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-grt-frame-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create RAII temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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

fn assert_non_neg_finite_rect(rect: HitRect, label: &str) {
    assert!(
        rect.x.is_finite()
            && rect.y.is_finite()
            && rect.w.is_finite()
            && rect.h.is_finite()
            && rect.w >= 0.0
            && rect.h >= 0.0,
        "{label} must be finite and non-negative: {rect:?}"
    );
}

fn base_params<'a>(
    theme: &'a ResolvedTheme,
    clock: &'a ClockSnapshot,
    locale: UiLocale,
) -> GreeterFrameParams<'a> {
    GreeterFrameParams {
        theme,
        locale,
        scale_factor: 1.0,
        clock,
        username: "alice",
        multiple_users: false,
        session_name: "Niri",
        session_kind: SessionKind::Wayland,
        multiple_sessions: false,
        focus: GreeterFocus::Password,
        auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.25 },
        pam_banner: None,
        caps_lock_active: false,
        hovered: None,
        pending_power_confirm: None,
        battery: None,
        layout_short_name: None,
    }
}

#[test]
fn sanitize_clock_display_fields_strips_bidi_17_controls_65_collapses_ws_18_and_bounds() {
    let (hh_mm, date) = sanitize_clock_display_fields("09:42", "Friday, December 25");
    assert_eq!(hh_mm, "09:42");
    assert_eq!(date, "Friday, December 25");

    for ch in ALL_17_BIDI {
        let (t, d) = sanitize_clock_display_fields(&format!("0{ch}9"), &format!("F{ch}r"));
        assert_eq!(t, "09", "clock bidi {ch:?}");
        assert_eq!(d, "Fr", "date bidi {ch:?}");
    }

    let controls = all_65_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let (t, d) = sanitize_clock_display_fields(&format!("0{ch}9"), &format!("A{ch}B"));
        let expected_t = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}')
        {
            "0 9"
        } else {
            "09"
        };
        let expected_d = if expected_t == "0 9" { "A B" } else { "AB" };
        assert_eq!(t, expected_t, "clock ctrl {ch:?}");
        assert_eq!(d, expected_d, "date ctrl {ch:?}");
    }

    for ch in UNICODE_WS_18 {
        let (t, d) = sanitize_clock_display_fields(&format!("{ch}09{ch}:42{ch}"), &format!("A{ch}B"));
        assert_eq!(t, "09 :42", "clock ws {ch:?}");
        assert_eq!(d, "A B", "date ws {ch:?}");
    }

    // Exact scalar length boundaries and ellipsis truncation.
    let exact_time = "1".repeat(MAX_CLOCK_TIME_CHARS);
    let over_time = "1".repeat(MAX_CLOCK_TIME_CHARS + 1);
    let exact_date = "你".repeat(MAX_DATE_SUBTITLE_CHARS);
    let over_date = "你".repeat(MAX_DATE_SUBTITLE_CHARS + 1);
    let (t_exact, d_exact) = sanitize_clock_display_fields(&exact_time, &exact_date);
    assert_eq!(t_exact, exact_time);
    assert_eq!(d_exact, exact_date);
    let (t_over, d_over) = sanitize_clock_display_fields(&over_time, &over_date);
    assert_eq!(t_over.chars().count(), MAX_CLOCK_TIME_CHARS);
    assert!(t_over.ends_with('…'));
    assert_eq!(d_over.chars().count(), MAX_DATE_SUBTITLE_CHARS);
    assert!(d_over.ends_with('…'));

    let bidi_only: String = ALL_17_BIDI.iter().collect();
    assert_eq!(sanitize_clock_display_fields(&bidi_only, "\x00\x07\x1b"), ("".into(), "".into()));
}

#[test]
fn finite_frame_guards_sanitize_nan_inf_overflow_and_exact_endpoints() {
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0, -2.0, f64::MIN] {
        assert_eq!(safe_frame_scale(invalid), 1.0, "frame scale {invalid}");
        assert_eq!(safe_font_scale(invalid), 1.0, "font scale {invalid}");
    }
    assert_eq!(safe_frame_scale(f64::MIN_POSITIVE), 0.75);
    assert_eq!(safe_frame_scale(0.1), 0.75);
    assert_eq!(safe_frame_scale(0.75), 0.75);
    assert_eq!(safe_frame_scale(1.25), 1.25);
    assert_eq!(safe_frame_scale(4.0), 4.0);
    assert_eq!(safe_frame_scale(9.0), 4.0);
    assert_eq!(safe_frame_scale(f64::MAX), 4.0);

    assert_eq!(safe_font_scale(0.5), 0.5);
    assert_eq!(safe_font_scale(1.15), 1.15);
    // NOTE: `safe_font_scale` has no upper clamp (unlike `safe_frame_scale`), so `f64::MAX` passes
    // through and can overflow downstream font pixel sizing `(124.0 * vs * fs_hero).round()`.
    assert_eq!(safe_font_scale(f64::MAX), f64::MAX);

    assert_eq!(safe_shake_offset_px(f64::NAN, 1.25), 0.0);
    assert_eq!(safe_shake_offset_px(f64::INFINITY, 1.25), 0.0);
    assert_eq!(safe_shake_offset_px(f64::NEG_INFINITY, 1.25), 0.0);
    assert_eq!(safe_shake_offset_px(f64::MAX, 4.0), 0.0);
    assert_eq!(safe_shake_offset_px(-f64::MAX, 2.0), 0.0);
    assert_eq!(safe_shake_offset_px(-8.0, f64::NAN), 0.0);
    assert_eq!(safe_shake_offset_px(-8.0, f64::INFINITY), 0.0);
    assert_eq!(safe_shake_offset_px(-8.0, 1.25), -10.0);
    assert_eq!(safe_shake_offset_px(1.4, 1.0), 1.0);
    assert_eq!(safe_shake_offset_px(1.5, 1.0), 2.0);

    assert_eq!(finite_or(f64::NAN, 42.0), 42.0);
    assert_eq!(finite_or(f64::INFINITY, 42.0), 42.0);
    assert_eq!(finite_or(f64::NEG_INFINITY, 42.0), 42.0);
    assert_eq!(finite_or(3.5, 42.0), 3.5);
    assert_eq!(finite_or(f64::MIN, 42.0), f64::MIN);
    assert_eq!(finite_or(f64::MAX, 42.0), f64::MAX);
}

#[test]
fn check_shm_buffer_len_rejects_invalid_dims_overflow_and_short_slices() {
    for (w, h) in [
        (0, 100),
        (100, 0),
        (-4, 100),
        (100, -1),
        (i32::MIN, 1),
        (1, i32::MIN),
        (i32::MAX, 1),
        (i32::MAX / 4, i32::MAX),
    ] {
        assert!(
            matches!(
                check_shm_buffer_len(w, h, usize::MAX),
                Err(RenderError::InvalidDimensions { width, height }) if width == w && height == h
            ) || matches!(check_shm_buffer_len(w, h, usize::MAX), Err(RenderError::Cairo(_))),
            "expected error for ({w}, {h})"
        );
    }

    assert!(check_shm_buffer_len(1, 1, 3).is_err());
    assert_eq!(check_shm_buffer_len(1, 1, 4).ok(), Some(4));

    let stride = Format::ARgb32.stride_for_width(64).expect("valid stride");
    let exact = (stride as usize) * 32;
    assert!(matches!(
        check_shm_buffer_len(64, 32, exact - 1),
        Err(RenderError::InvalidDimensions {
            width: 64,
            height: 32
        })
    ));
    assert_eq!(check_shm_buffer_len(64, 32, exact).ok(), Some(stride));
    assert_eq!(check_shm_buffer_len(64, 32, exact + 1).ok(), Some(stride));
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

    let mut params = base_params(&theme, &clock, UiLocale::EnUs);
    params.scale_factor = f64::NAN;
    params.auth_state = GreeterAuthVisualState::Error {
        failed_attempts: 1,
        shake_offset_px: f64::INFINITY,
        detail: None,
    };

    let hit = paint_greeter_frame(&cr, &backdrop, &params)?;
    assert_eq!(cr.status(), Ok(()));
    assert_finite_rect(hit.user_pill, "user_pill");
    assert_finite_rect(hit.session_pill, "session_pill");
    assert_finite_rect(hit.input_capsule, "input_capsule");
    assert_non_neg_finite_rect(hit.submit_button, "submit_button");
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
fn paint_greeter_frame_renders_all_auth_states_locales_themes_and_chrome()
-> Result<(), RenderError> {
    let dark_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let light_theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
    let backdrop_dark = GreeterBackdropCache::build(640, 360, 1.0, &dark_theme, None)?;
    let backdrop_light = GreeterBackdropCache::build(640, 360, 1.0, &light_theme, None)?;
    let surface = ImageSurface::create(Format::ARgb32, 640, 360)?;
    let cr = Context::new(&surface)?;

    let long_banner = format!("\u{202E}{}", "b".repeat(300));
    let auth_states = [
        GreeterAuthVisualState::Idle { breath_phase: 0.5 },
        GreeterAuthVisualState::TypingSecret { char_count: 6 },
        GreeterAuthVisualState::TypingVisible {
            prompt: "OTP\u{202E}:",
            text: "123\x07456",
        },
        GreeterAuthVisualState::Verifying {
            char_count: 6,
            spinner_phase: 0.4,
        },
        GreeterAuthVisualState::StartingSession { spinner_phase: 0.8 },
        GreeterAuthVisualState::Error {
            failed_attempts: 2,
            shake_offset_px: -6.0,
            detail: Some("PAM\u{202E}\x07fail"),
        },
    ];
    let banner_kinds = [
        AuthMessageType::Error,
        AuthMessageType::Info,
        AuthMessageType::Visible,
        AuthMessageType::Secret,
    ];

    for (idx, auth_state) in auth_states.into_iter().enumerate() {
        let is_light = idx % 2 == 1;
        let theme = if is_light { &light_theme } else { &dark_theme };
        let backdrop = if is_light { &backdrop_light } else { &backdrop_dark };
        let locale = if is_light { UiLocale::ZhCn } else { UiLocale::EnUs };
        let mut params = base_params(theme, &clock, locale);
        params.auth_state = auth_state;
        params.focus = if idx == 0 {
            GreeterFocus::Username
        } else {
            GreeterFocus::Password
        };
        params.username = if idx == 0 { "   " } else { "alice\u{202E}" };
        params.multiple_users = idx % 2 == 0;
        params.session_kind = match idx % 3 {
            0 => SessionKind::X11,
            1 => SessionKind::Wayland,
            _ => SessionKind::Custom,
        };
        params.multiple_sessions = true;
        params.caps_lock_active = idx % 2 == 0;
        params.pam_banner = Some(PamBanner {
            kind: banner_kinds[idx % banner_kinds.len()],
            message: if idx == 0 { &long_banner } else { "Verify\t\u{2066}code" },
        });
        params.pending_power_confirm = match idx {
            4 => Some(PowerAction::Reboot),
            5 => Some(PowerAction::PowerOff),
            _ => None,
        };
        params.hovered = match idx {
            0 => Some(HoveredTarget::UserPill),
            1 => Some(HoveredTarget::SessionPill),
            2 => Some(HoveredTarget::InputCapsule),
            3 => Some(HoveredTarget::SubmitButton),
            4 => Some(HoveredTarget::RebootPill),
            _ => Some(HoveredTarget::PowerOffPill),
        };
        params.battery = Some(BatteryStatus::from_percent(42, is_light));
        params.layout_short_name = match idx % 3 {
            0 => Some(" US "),
            1 => Some("   "),
            _ => None,
        };

        let hit = paint_greeter_frame(&cr, backdrop, &params)?;
        assert_eq!(cr.status(), Ok(()));
        assert_finite_rect(hit.user_pill, "user_pill");
        assert_finite_rect(hit.session_pill, "session_pill");
        assert_finite_rect(hit.input_capsule, "input_capsule");
        assert_non_neg_finite_rect(hit.submit_button, "submit_button");
        assert_finite_rect(hit.reboot_pill, "reboot_pill");
        assert_finite_rect(hit.poweroff_pill, "poweroff_pill");
    }
    Ok(())
}

#[test]
fn paint_greeter_frame_tiny_dimensions_flag_negative_selector_width() -> Result<(), RenderError> {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
    let backdrop = GreeterBackdropCache::build(64, 64, 4.0, &theme, None)?;
    let surface = ImageSurface::create(Format::ARgb32, 64, 64)?;
    let cr = Context::new(&surface)?;
    let mut params = base_params(&theme, &clock, UiLocale::EnUs);
    params.scale_factor = 4.0;

    let hit = paint_greeter_frame(&cr, &backdrop, &params)?;
    assert_eq!(cr.status(), Ok(()));
    assert!(hit.user_pill.x.is_finite() && hit.user_pill.y.is_finite());
    // NOTE: In `controls_and_footer.rs`, when `capsule_w < selector_gap` (e.g. narrow 64px surface
    // at 4x scale where `capsule_w == 0` and `selector_gap == 48`), `half_w` is not clamped to 0,
    // so `GreeterHitMap` exposes negative `user_pill.w` / `session_pill.w` (drawing safely skips).
    assert!(hit.user_pill.w < 0.0);
    assert!(hit.session_pill.w < 0.0);
    Ok(())
}

#[test]
fn render_greeter_into_shm_buffer_writes_pixels_and_checks_bounds() -> Result<(), RenderError> {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
    let backdrop = GreeterBackdropCache::build(320, 200, 1.0, &theme, None)?;
    let params = base_params(&theme, &clock, UiLocale::EnUs);

    let stride = Format::ARgb32.stride_for_width(320)?;
    let exact = (stride as usize) * 200;
    let mut shm = vec![0_u8; exact];
    let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params)?;
    assert!(shm.iter().any(|&b| b != 0), "SHM buffer must contain rendered pixels");
    assert_finite_rect(hit.input_capsule, "input_capsule");

    let mut short = vec![0_u8; exact - 1];
    assert!(matches!(
        render_greeter_into_shm_buffer(&mut short, &backdrop, &params),
        Err(RenderError::InvalidDimensions {
            width: 320,
            height: 200
        })
    ));
    Ok(())
}

#[test]
fn render_greeter_preview_png_writes_0600_png_rejects_symlink_and_invalid_dims()
-> Result<(), RenderError> {
    let dir = TempDir::new("preview-png");
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
    let params = base_params(&theme, &clock, UiLocale::EnUs);

    let out_path = dir.path().join("preview.png");
    let hit = render_greeter_preview_png(&out_path, 320, 180, None, &params)?;
    assert_finite_rect(hit.input_capsule, "input_capsule");
    let bytes = fs::read(&out_path).expect("read preview png");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "valid PNG signature");
    let mode = fs::metadata(&out_path).expect("stat preview png").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Symlink target refusal leaves external sentinel untouched.
    let sentinel = dir.path().join("sentinel.txt");
    fs::write(&sentinel, b"untouched").expect("write sentinel");
    let link = dir.path().join("link.png");
    symlink(&sentinel, &link).expect("create symlink");
    assert!(render_greeter_preview_png(&link, 320, 180, None, &params).is_err());
    assert_eq!(fs::read(&sentinel).expect("read sentinel"), b"untouched");

    // Invalid dimensions fail cleanly.
    assert!(matches!(
        render_greeter_preview_png(&dir.path().join("bad.png"), 0, 100, None, &params),
        Err(RenderError::InvalidDimensions {
            width: 0,
            height: 100
        })
    ));
    Ok(())
}

#[test]
fn compute_error_shake_px_respects_reduced_motion_and_bounds() {
    for t in [-1.0, 0.0, 0.05, 0.45, 1.0, f64::NAN] {
        assert_eq!(compute_error_shake_px(t, 0.45, true), 0.0);
    }
    assert_eq!(compute_error_shake_px(-0.1, 0.45, false), 0.0);
    assert_eq!(compute_error_shake_px(0.0, 0.45, false), 0.0);
    assert_eq!(compute_error_shake_px(0.45, 0.45, false), 0.0);
    assert_eq!(compute_error_shake_px(0.5, 0.45, false), 0.0);
    assert_eq!(compute_error_shake_px(0.1, 0.0, false), 0.0);
    assert_eq!(compute_error_shake_px(0.1, f64::NAN, false), 0.0);
    assert_eq!(compute_error_shake_px(f64::INFINITY, 0.45, false), 0.0);
    let mid = compute_error_shake_px(0.05, 0.45, false);
    assert!(mid.is_finite() && mid != 0.0);
}

#[test]
fn hit_rect_contains_and_hit_map_priority_enforce_boundaries() {
    let rect = HitRect {
        x: 10.0,
        y: 20.0,
        w: 50.0,
        h: 30.0,
    };
    assert!(rect.contains(10.0, 20.0));
    assert!(rect.contains(60.0, 50.0));
    assert!(!rect.contains(9.999, 20.0));
    assert!(!rect.contains(60.001, 50.0));
    assert!(!rect.contains(f64::NAN, 25.0));
    assert!(!rect.contains(25.0, f64::INFINITY));

    for bad in [
        HitRect { x: 0.0, y: 0.0, w: 0.0, h: 10.0 },
        HitRect { x: 0.0, y: 0.0, w: -5.0, h: 10.0 },
        HitRect { x: 0.0, y: 0.0, w: f64::INFINITY, h: 10.0 },
        HitRect { x: f64::NAN, y: 0.0, w: 10.0, h: 10.0 },
    ] {
        assert!(!bad.contains(1.0, 1.0));
    }

    let map = GreeterHitMap {
        user_pill: HitRect { x: 0.0, y: 0.0, w: 20.0, h: 20.0 },
        session_pill: HitRect { x: 30.0, y: 0.0, w: 20.0, h: 20.0 },
        input_capsule: HitRect { x: 0.0, y: 40.0, w: 100.0, h: 30.0 },
        submit_button: HitRect { x: 70.0, y: 45.0, w: 20.0, h: 20.0 },
        reboot_pill: HitRect { x: 0.0, y: 90.0, w: 20.0, h: 20.0 },
        poweroff_pill: HitRect { x: 30.0, y: 90.0, w: 20.0, h: 20.0 },
    };
    assert_eq!(map.hit_test(75.0, 50.0), Some(HoveredTarget::SubmitButton));
    assert_eq!(map.hit_test(10.0, 50.0), Some(HoveredTarget::InputCapsule));
    assert_eq!(map.hit_test(5.0, 5.0), Some(HoveredTarget::UserPill));
    assert_eq!(map.hit_test(35.0, 5.0), Some(HoveredTarget::SessionPill));
    assert_eq!(map.hit_test(5.0, 95.0), Some(HoveredTarget::RebootPill));
    assert_eq!(map.hit_test(35.0, 95.0), Some(HoveredTarget::PowerOffPill));
    assert_eq!(map.hit_test(200.0, 200.0), None);
    assert_eq!(map.hit_test(f64::NAN, 5.0), None);
}

#[test]
fn error_feedback_message_sanitizes_bidi_controls_ws_generics_and_bounds() {
    // `failed_attempts == 0` clamps to 1; `u32::MAX` renders safely.
    assert!(error_feedback_message(UiLocale::EnUs, 0, None).contains("attempt 1"));
    assert!(error_feedback_message(UiLocale::ZhCn, 0, None).contains("第 1 次"));
    assert!(error_feedback_message(UiLocale::EnUs, u32::MAX, None).contains(&u32::MAX.to_string()));

    // Generic failures (case-insensitive + Bidi/ws-obfuscated) fall back to localized message.
    for raw in [
        "Authentication \u{202E}failure",
        "  AUTHENTICATION\tERROR  ",
        "auth_error\u{200B}\x07",
        "\u{202E}\u{200B}\x07",
        &UNICODE_WS_18.iter().collect::<String>(),
        &ALL_17_BIDI.iter().collect::<String>(),
    ] {
        assert!(error_feedback_message(UiLocale::EnUs, 2, Some(raw)).contains("attempt 2"));
        assert!(error_feedback_message(UiLocale::ZhCn, 2, Some(raw)).contains("第 2 次"));
    }

    // All 65 controls are sanitized out of custom detail.
    for ch in all_65_controls() {
        let msg = error_feedback_message(UiLocale::EnUs, 1, Some(&format!("bad{ch}token")));
        assert!(!msg.contains(ch) || ch == ' ', "leaked ctrl {ch:?}");
    }

    // Exact 200-char limit vs 201-char ellipsis truncation.
    let exact = "e".repeat(200);
    assert_eq!(error_feedback_message(UiLocale::EnUs, 1, Some(&exact)), exact);
    let over = format!("\u{202E}{}", "e".repeat(201));
    let truncated = error_feedback_message(UiLocale::EnUs, 1, Some(&over));
    assert_eq!(truncated.chars().count(), 200);
    assert!(truncated.ends_with('…'));
    assert!(!truncated.contains('\u{202E}'));
}
