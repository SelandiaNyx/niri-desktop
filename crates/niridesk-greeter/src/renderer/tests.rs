//! Unit tests for `niridesk-greeter::renderer`.

use cairo::{Context, Format, ImageSurface};
use gdk_pixbuf::{Colorspace, Pixbuf};
use niridesk_backdrop::{
    capsule_corner_radius, control_corner_radius, pill_corner_radius, text_shadow_style,
};
use niridesk_design::Rgb;
use niridesk_ipc::UiLocale;
use niridesk_lock::state_loader::ClockSnapshot;

use super::chrome_widgets::{draw_battery_badge, draw_layout_short_pill};
use super::frame::{render_greeter_into_shm_buffer, render_greeter_preview_png};
use super::types_copy::{
    GreeterAuthVisualState, GreeterBackdropCache, GreeterFocus, GreeterFrameParams,
    HoveredTarget, PamBanner, collect_greeter_copy,
};
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::session::SessionKind;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{
    ColorMode, EyeCareMode, all_presets, default_preset, validate_single_language_copy,
};

use super::frame::compute_error_shake_px;
use super::types_copy::{GreeterHitMap, HitRect, error_feedback_message};

const BIDI_17: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_controls_65() -> Vec<char> {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .map(|cp| char::from_u32(cp).expect("valid control scalar"))
        .collect()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}


    #[test]
    fn every_greeter_copy_string_passes_strict_single_language_validator_across_18_presets() {
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for preset in all_presets() {
                for mode in [ColorMode::Dark, ColorMode::Light] {
                    let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                    let strings =
                        collect_greeter_copy(locale, &theme, &clock, "alice", "Niri", 2);
                    for s in &strings {
                        assert_eq!(
                            validate_single_language_copy(locale, s),
                            Ok(()),
                            "greeter copy {s:?} violated {locale:?} single-language rule (preset={})",
                            preset.id
                        );
                    }
                    let empty_user_strings =
                        collect_greeter_copy(locale, &theme, &clock, "", "Niri", 0);
                    for s in &empty_user_strings {
                        assert_eq!(
                            validate_single_language_copy(locale, s),
                            Ok(()),
                            "empty-user greeter copy {s:?} violated {locale:?} single-language rule"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn renders_all_greeter_states_and_writes_valid_png_preview_with_hit_regions() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        let backdrop = GreeterBackdropCache::build(960, 540, 1.25, &theme, None).unwrap();
        let mut shm = vec![0_u8; 960 * 540 * 4];

        for (focus, state, banner, power) in [
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::Idle { breath_phase: 0.25 },
                None,
                None,
            ),
            (
                GreeterFocus::Username,
                GreeterAuthVisualState::Idle { breath_phase: 0.1 },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::TypingSecret { char_count: 8 },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::TypingVisible {
                    prompt: "Verification code:",
                    text: "424242",
                },
                Some(PamBanner {
                    kind: AuthMessageType::Info,
                    message: "Welcome to NiriDesk",
                }),
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::Verifying {
                    char_count: 8,
                    spinner_phase: 0.4,
                },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::StartingSession { spinner_phase: 0.7 },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::Error {
                    failed_attempts: 2,
                    shake_offset_px: -8.0,
                    detail: Some("Authentication failure"),
                },
                None,
                Some(PowerAction::Reboot),
            ),
        ] {
            let params = GreeterFrameParams {
                theme: &theme,
                username: "alice",
                multiple_users: true,
                session_name: "Niri",
                session_kind: SessionKind::Wayland,
                multiple_sessions: true,
                clock: &clock,
                focus,
                auth_state: state,
                pam_banner: banner,
                pending_power_confirm: power,
                hovered: Some(HoveredTarget::SessionPill),
                caps_lock_active: true,
                layout_short_name: Some("EN"),
                battery: Some(BatteryStatus::from_percent(82, false)),
                scale_factor: 1.25,
                locale: UiLocale::ZhCn,
            };
            let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
            assert_eq!(shm[3], 0xFF);
            assert!(hit.user_pill.w > 40.0 && hit.session_pill.w > 40.0);
            assert!(hit.reboot_pill.w > 30.0 && hit.poweroff_pill.w > 30.0);
            assert_eq!(
                hit.hit_test(
                    hit.session_pill.x + hit.session_pill.w * 0.5,
                    hit.session_pill.y + hit.session_pill.h * 0.5
                ),
                Some(HoveredTarget::SessionPill)
            );
            assert_eq!(
                hit.hit_test(
                    hit.reboot_pill.x + hit.reboot_pill.w * 0.5,
                    hit.reboot_pill.y + hit.reboot_pill.h * 0.5
                ),
                Some(HoveredTarget::RebootPill)
            );
        }

        // Verify PNG preview roundtrip on disk (PNG magic header `\x89PNG\r\n\x1a\n`).
        let temp = TempDir::new("niridesk-greeter-preview");
        let png_path = temp.path().join("preview.png");
        let params = GreeterFrameParams {
            theme: &theme,
            username: "alice",
            multiple_users: false,
            session_name: "Niri",
            session_kind: SessionKind::Wayland,
            multiple_sessions: false,
            clock: &clock,
            focus: GreeterFocus::Password,
            auth_state: GreeterAuthVisualState::TypingSecret { char_count: 6 },
            pam_banner: None,
            pending_power_confirm: None,
            hovered: None,
            caps_lock_active: false,
            layout_short_name: None,
            battery: None,
            scale_factor: 1.25,
            locale: UiLocale::EnUs,
        };
        render_greeter_preview_png(&png_path, 960, 540, None, &params).unwrap();
        let bytes = std::fs::read(&png_path).unwrap();
        assert!(bytes.len() > 1024);
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");

        // Prompt-only fallback (`username = ""`) renders cleanly without panics.
        let empty_user_params = GreeterFrameParams {
            username: "",
            focus: GreeterFocus::Username,
            auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.0 },
            ..params
        };
        let empty_hit =
            render_greeter_into_shm_buffer(&mut shm, &backdrop, &empty_user_params).unwrap();
        assert!(empty_hit.user_pill.w > 40.0);
    }

    #[test]
    fn spatial_glass_geometry_font_scale_elevation_and_light_shadow_polarity_match_lockscreen() {
        use niridesk_design::CornerProfile;

        for profile in CornerProfile::ALL {
            let theme = default_preset()
                .resolve_with_overrides(
                    ColorMode::Light,
                    EyeCareMode::Comfort,
                    false,
                    Some(0.76),
                    Some(1.25),
                )
                .with_corner_profile(profile);

            let pill_r = pill_corner_radius(&theme, 42.0, 1.0);
            let cap_r = capsule_corner_radius(&theme, 58.0, 1.0);
            let ctrl_r = control_corner_radius(&theme, 26.0, 1.0);
            assert!(
                (ctrl_r - f64::from(theme.geometry.control_radius_px)).abs() < 1e-6,
                "greeter keycap radius must follow theme.geometry.control_radius_px for {profile:?}"
            );
            if profile == CornerProfile::SoftTactile {
                assert!((pill_r - 21.0).abs() < 1e-6);
                assert!((cap_r - 29.0).abs() < 1e-6);
            } else {
                assert!((pill_r - f64::from(theme.geometry.pill_radius_px)).abs() < 1e-6);
                assert!((cap_r - f64::from(theme.geometry.card_radius_px)).abs() < 1e-6);
            }

            // Verify Light-mode rendering with unblurred wallpaper + armed power action + hover.
            let mut unblurred = theme;
            unblurred.elevation.niri_blur_enabled = false;
            let wp = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
            wp.fill(0xEEF2_F7FF);
            let backdrop =
                GreeterBackdropCache::build_with_pixbuf(960, 540, 1.0, &unblurred, Some(&wp))
                    .unwrap();
            let clock =
                ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
            let mut shm = vec![0_u8; 960 * 540 * 4];
            let params = GreeterFrameParams {
                theme: &unblurred,
                username: "alice",
                multiple_users: true,
                session_name: "Niri",
                session_kind: SessionKind::Wayland,
                multiple_sessions: true,
                clock: &clock,
                focus: GreeterFocus::Password,
                auth_state: GreeterAuthVisualState::TypingSecret { char_count: 16 },
                pam_banner: Some(PamBanner {
                    kind: AuthMessageType::Info,
                    message: "NiriDesk",
                }),
                pending_power_confirm: Some(PowerAction::PowerOff),
                hovered: Some(HoveredTarget::SubmitButton),
                caps_lock_active: true,
                layout_short_name: Some("US"),
                battery: Some(BatteryStatus::from_percent(18, false)),
                scale_factor: 1.0,
                locale: UiLocale::ZhCn,
            };
            let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
            assert_eq!(shm[3], 0xFF);
            assert!(hit.user_pill.w > 40.0 && hit.submit_button.w > 20.0);
        }

        // Light mode shadow must cast a luminous white halo, never heavy black shadow.
        let (dark_rgb, _, _) = text_shadow_style(true, 0.42, 124.0).unwrap();
        let (light_rgb, light_alpha, _) = text_shadow_style(false, 0.24, 124.0).unwrap();
        assert_eq!(dark_rgb, Rgb::BLACK);
        assert_eq!(light_rgb, Rgb::WHITE);
        assert!(light_alpha <= 0.42);
    }

    #[test]
    fn renders_with_and_without_battery_badge_and_avoids_layout_pill_overlap() {
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        for (mode, battery) in [
            (ColorMode::Dark, BatteryStatus::from_percent(64, true)),
            (ColorMode::Dark, BatteryStatus::from_percent(15, false)),
            (ColorMode::Dark, BatteryStatus::from_percent(100, false)),
            (ColorMode::Light, BatteryStatus::from_percent(48, false)),
        ] {
            let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
            let backdrop = GreeterBackdropCache::build(1280, 720, 1.0, &theme, None).unwrap();
            let mut shm_none = vec![0_u8; 1280 * 720 * 4];
            let mut shm_bat = vec![0_u8; 1280 * 720 * 4];

            let base_params = GreeterFrameParams {
                theme: &theme,
                username: "alice",
                multiple_users: false,
                session_name: "Niri",
                session_kind: SessionKind::Wayland,
                multiple_sessions: false,
                clock: &clock,
                focus: GreeterFocus::Password,
                auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.25 },
                pam_banner: None,
                pending_power_confirm: None,
                hovered: None,
                caps_lock_active: false,
                layout_short_name: Some("EN"),
                battery: None,
                scale_factor: 1.0,
                locale: UiLocale::ZhCn,
            };
            render_greeter_into_shm_buffer(&mut shm_none, &backdrop, &base_params).unwrap();

            let bat_params = GreeterFrameParams {
                battery: Some(battery),
                ..base_params
            };
            render_greeter_into_shm_buffer(&mut shm_bat, &backdrop, &bat_params).unwrap();

            assert_ne!(
                shm_none, shm_bat,
                "battery badge ({battery:?}, {mode:?}) must visibly render in top-right corner"
            );
        }

        // Verify the Cairo geometry helper directly: layout pill shifts strictly left of battery badge.
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let surf = ImageSurface::create(Format::ARgb32, 1280, 720).unwrap();
        let cr = Context::new(&surf).unwrap();
        let (bat_left_x, bat_cy) = draw_battery_badge(
            &cr,
            1280.0,
            1.0,
            &theme,
            "sans-serif",
            BatteryStatus::from_percent(88, true),
        )
        .unwrap();
        assert!(bat_left_x > 900.0 && bat_left_x < 1260.0);
        assert!(bat_cy > 32.0 && bat_cy < 120.0);
        draw_layout_short_pill(
            &cr,
            bat_left_x - 8.0,
            Some(bat_cy),
            1.0,
            &theme,
            "sans-serif",
            "ZH",
        )
        .unwrap();
    }

    #[test]
    fn render_greeter_preview_png_sets_0600_and_rejects_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new("niridesk-greeter-png-safe");
        let dir = temp.path();
        let target = dir.join("preview.png");
        let link = dir.join("preview-link.png");
        std::fs::write(&target, b"keep-me").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
        let params = GreeterFrameParams {
            theme: &theme,
            username: "alice",
            multiple_users: false,
            session_name: "Niri",
            session_kind: SessionKind::Wayland,
            multiple_sessions: false,
            clock: &clock,
            focus: GreeterFocus::Password,
            auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.0 },
            pam_banner: None,
            pending_power_confirm: None,
            hovered: None,
            caps_lock_active: false,
            layout_short_name: None,
            battery: None,
            scale_factor: 1.0,
            locale: UiLocale::EnUs,
        };
        assert!(render_greeter_preview_png(&link, 320, 180, None, &params).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep-me");

        let fresh = dir.join("fresh.png");
        render_greeter_preview_png(&fresh, 320, 180, None, &params).unwrap();
        let mode = std::fs::symlink_metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

#[test]
fn error_feedback_message_sanitizes_17_bidi_65_controls_and_18_unicode_ws() {
    let controls = all_controls_65();
    assert_eq!(BIDI_17.len(), 17);
    assert_eq!(controls.len(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);

    // Every Bidi/format codepoint is stripped; generic messages still fall back after stripping.
    for &ch in BIDI_17 {
        let msg = format!("bad{ch}token");
        assert_eq!(
            error_feedback_message(UiLocale::EnUs, 2, Some(&msg)),
            "badtoken",
            "must strip U+{:04X}",
            ch as u32
        );
        let generic = format!("authentication{ch} failure");
        assert!(
            error_feedback_message(UiLocale::EnUs, 3, Some(&generic)).contains("attempt 3"),
            "bidi-poisoned generic detail with U+{:04X} must fall back",
            ch as u32
        );
    }

    // All 65 controls: whitespace controls normalize to single space; others are dropped.
    for &ch in &controls {
        let msg = format!("pam{ch}err");
        let expected = if ch.is_whitespace() { "pam err" } else { "pamerr" };
        assert_eq!(
            error_feedback_message(UiLocale::ZhCn, 1, Some(&msg)),
            expected,
            "control U+{:04X} mismatch",
            ch as u32
        );
    }

    // All 18 non-control non-ASCII Unicode whitespace chars collapse to single ASCII space,
    // and whitespace-only details fall back to localized attempt counter.
    for &ws in UNICODE_WS_18 {
        assert_eq!(
            error_feedback_message(UiLocale::EnUs, 1, Some(&format!("x{ws}{ws}y"))),
            "x y",
            "unicode ws U+{:04X} must collapse",
            ws as u32
        );
        assert!(
            error_feedback_message(UiLocale::ZhCn, 0, Some(&format!("{ws}{ws}"))).contains("第 1 次"),
            "ws-only U+{:04X} must fall back with attempt clamped to 1",
            ws as u32
        );
    }

    // Generic variants (case-insensitive) and length cap (200 chars with ellipsis).
    for g in ["AUTHENTICATION FAILURE", "  auth_error\t", "Authentication Error"] {
        assert!(error_feedback_message(UiLocale::EnUs, 0, Some(g)).contains("attempt 1"));
    }
    let long = "E".repeat(260);
    let sanitized = error_feedback_message(UiLocale::EnUs, 1, Some(&long));
    assert_eq!(sanitized.chars().count(), 200);
    assert!(sanitized.ends_with('…'));
}

#[test]
fn hit_rect_and_hit_map_enforce_finite_bounds_and_overlap_priority() {
    let r = HitRect { x: 10.0, y: 20.0, w: 30.0, h: 40.0 };
    assert!(r.contains(10.0, 20.0) && r.contains(40.0, 60.0));
    assert!(!r.contains(9.99, 20.0) && !r.contains(40.01, 60.0));
    assert!(!r.contains(10.0, 19.99) && !r.contains(10.0, 60.01));

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(!r.contains(bad, 25.0));
        assert!(!r.contains(15.0, bad));
        assert!(!HitRect { x: bad, ..r }.contains(15.0, 25.0));
        assert!(!HitRect { y: bad, ..r }.contains(15.0, 25.0));
        assert!(!HitRect { w: bad, ..r }.contains(15.0, 25.0));
        assert!(!HitRect { h: bad, ..r }.contains(15.0, 25.0));
    }
    assert!(!HitRect { w: 0.0, ..r }.contains(10.0, 25.0));
    assert!(!HitRect { h: -1.0, ..r }.contains(15.0, 20.0));

    // Empty default hit map matches nothing.
    assert_eq!(GreeterHitMap::default().hit_test(15.0, 25.0), None);

    // Overlapping regions follow strict precedence:
    // SubmitButton > UserPill > SessionPill > InputCapsule > RebootPill > PowerOffPill.
    let mut map = GreeterHitMap {
        user_pill: r,
        session_pill: r,
        input_capsule: r,
        submit_button: r,
        reboot_pill: r,
        poweroff_pill: r,
    };
    let expected_order = [
        HoveredTarget::SubmitButton,
        HoveredTarget::UserPill,
        HoveredTarget::SessionPill,
        HoveredTarget::InputCapsule,
        HoveredTarget::RebootPill,
        HoveredTarget::PowerOffPill,
    ];
    for (idx, target) in expected_order.iter().enumerate() {
        assert_eq!(map.hit_test(15.0, 25.0), Some(*target));
        match idx {
            0 => map.submit_button = HitRect::default(),
            1 => map.user_pill = HitRect::default(),
            2 => map.session_pill = HitRect::default(),
            3 => map.input_capsule = HitRect::default(),
            4 => map.reboot_pill = HitRect::default(),
            _ => map.poweroff_pill = HitRect::default(),
        }
    }
    assert_eq!(map.hit_test(15.0, 25.0), None);
}

#[test]
fn shm_buffer_validation_backdrop_errors_and_shake_boundaries() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
    let params = GreeterFrameParams {
        theme: &theme,
        username: "alice",
        multiple_users: false,
        session_name: "Niri",
        session_kind: SessionKind::Wayland,
        multiple_sessions: false,
        clock: &clock,
        focus: GreeterFocus::Password,
        auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.0 },
        pam_banner: None,
        pending_power_confirm: None,
        hovered: None,
        caps_lock_active: false,
        layout_short_name: None,
        battery: None,
        scale_factor: 1.0,
        locale: UiLocale::EnUs,
    };

    // Invalid backdrop dimensions fail cleanly.
    assert!(GreeterBackdropCache::build(0, 100, 1.0, &theme, None).is_err());
    assert!(GreeterBackdropCache::build(100, -10, 1.0, &theme, None).is_err());

    // Missing wallpaper path gracefully falls back to gradient backdrop.
    let missing_wp = Path::new("/nonexistent/niridesk-greeter-wp.png");
    let backdrop = GreeterBackdropCache::build(160, 90, 1.0, &theme, Some(missing_wp)).unwrap();
    assert_eq!(backdrop.dimensions(), (160, 90));

    // Short / empty SHM buffers return Err without panicking or partial writes.
    let mut empty = [];
    assert!(render_greeter_into_shm_buffer(&mut empty, &backdrop, &params).is_err());
    let mut short = vec![0_u8; 160 * 90 * 4 - 1];
    assert!(render_greeter_into_shm_buffer(&mut short, &backdrop, &params).is_err());

    // Damped shake boundary behavior.
    assert_eq!(compute_error_shake_px(0.1, 0.4, true), 0.0);
    assert_eq!(compute_error_shake_px(0.0, 0.4, false), 0.0);
    assert_eq!(compute_error_shake_px(-0.1, 0.4, false), 0.0);
    assert_eq!(compute_error_shake_px(0.4, 0.4, false), 0.0);
    assert_eq!(compute_error_shake_px(0.1, 0.0, false), 0.0);
    assert!(compute_error_shake_px(0.05, 0.4, false).is_finite());
    assert_eq!(compute_error_shake_px(f64::NAN, 0.4, false), 0.0);
    assert_eq!(compute_error_shake_px(f64::INFINITY, 0.4, false), 0.0);
}

