//! Unit tests for `niridesk-lock::renderer`.

use gdk_pixbuf::{Colorspace, Pixbuf};
use niridesk_backdrop::{
    BackdropCache, capsule_corner_radius, control_corner_radius, extract_rgb_tight,
    glass_surface_alpha, hero_clock_colon_rise_ratio,
    optical_scale as lockscreen_optical_scale, pill_corner_radius, text_shadow_style,
    theme_font_scale, triangular_dither_delta,
};
use niridesk_design::Rgb;
use niridesk_ipc::UiLocale;

use super::frame::{
    paint_lockscreen_frame_full, render_into_shm_buffer, render_into_shm_buffer_full,
    render_offscreen_preview_png,
};
use super::types_copy::{
    AuthVisualState, LockFrameExtras, LockFrameParams, collect_lockscreen_copy,
    error_shake_offset_px, sanitize_pam_error_message, verifying_pulse_factor,
};
use crate::media_status::{
    BatteryChargeState, BatterySnapshot, MediaControlAction, NowPlayingSnapshot,
};
use crate::state_loader::ClockSnapshot;

    use niridesk_design::{
        ColorMode, EyeCareMode, all_presets, default_preset, find_preset,
        validate_single_language_copy,
    };


    #[test]
    fn every_lockscreen_string_passes_strict_single_language_copy_validator() {
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for preset in all_presets() {
                for mode in [ColorMode::Dark, ColorMode::Light] {
                    let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                    let strings = collect_lockscreen_copy(locale, &theme, &clock, "alice", 2);
                    for s in &strings {
                        assert!(!s.contains("EXT-SESSION-LOCK"));
                        assert_eq!(
                            validate_single_language_copy(locale, s),
                            Ok(()),
                            "lockscreen string {s:?} violated {locale:?} single-language rule (preset={})",
                            preset.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn renders_crisp_offscreen_frames_across_locales_and_auth_states() {
        let preset = default_preset();
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let backdrop = BackdropCache::build(640, 360, 1.25, &theme, None).unwrap();
                let mut shm = vec![0_u8; 640 * 360 * 4];

                for state in [
                    AuthVisualState::Idle { breath_phase: 0.25 },
                    AuthVisualState::Typing { char_count: 8 },
                    AuthVisualState::Typing { char_count: 18 },
                    AuthVisualState::Verifying {
                        char_count: 8,
                        spinner_phase: 0.4,
                    },
                    AuthVisualState::Error {
                        failed_attempts: 2,
                        shake_offset_px: -10.0,
                    },
                ] {
                    let params = LockFrameParams {
                        theme: &theme,
                        username: "alice",
                        clock: &clock,
                        auth_state: state,
                        caps_lock_active: true,
                        layout_short_name: Some("EN"),
                        scale_factor: 1.25,
                        locale,
                    };
                    render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
                    assert_eq!(shm[3], 0xFF);
                    assert!(
                        shm.as_chunks::<4>()
                            .0
                            .iter()
                            .any(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
                    );
                }
            }
        }
    }

    #[test]
    fn extract_rgb_tight_handles_1_and_3_and_4_channel_pixbufs_without_panicking() {
        let pb_rgb = Pixbuf::new(Colorspace::Rgb, false, 8, 4, 3).unwrap();
        pb_rgb.fill(0xAA55_22FF);
        let rgb3 = extract_rgb_tight(&pb_rgb);
        assert_eq!(rgb3.len(), 4 * 3 * 3);
        assert_eq!(&rgb3[0..3], &[0xAA, 0x55, 0x22]);

        let pb_rgba = Pixbuf::new(Colorspace::Rgb, true, 8, 4, 3).unwrap();
        pb_rgba.fill(0x1122_33FF);
        let rgb4 = extract_rgb_tight(&pb_rgba);
        assert_eq!(rgb4.len(), 4 * 3 * 3);
        assert_eq!(&rgb4[0..3], &[0x11, 0x22, 0x33]);

        // Construct a true 1-channel PGM in memory and load via PixbufLoader.
        use gdk_pixbuf::PixbufLoader;
        use gdk_pixbuf::prelude::PixbufLoaderExt;
        let loader = PixbufLoader::new();
        loader.write(b"P5\n2 2\n255\n\x10\x80\xc0\xff").unwrap();
        loader.close().unwrap();
        let pgm_pb = loader.pixbuf().unwrap();
        let rgb = extract_rgb_tight(&pgm_pb);
        assert_eq!(rgb.len(), 2 * 2 * 3);
        assert_eq!(&rgb[0..6], &[0x10, 0x10, 0x10, 0x80, 0x80, 0x80]);
    }

    #[test]
    fn bright_wallpaper_scrim_and_layout_badge_preserve_contrast() {
        let preset = default_preset();
        let theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);

        // Synthetic solid pure-white 64x64 wallpaper pixbuf
        let white_pb = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
        white_pb.fill(0xFFFF_FFFF);
        let backdrop =
            BackdropCache::build_with_pixbuf(640, 360, 1.0, &theme, Some(&white_pb)).unwrap();

        let mut shm = vec![0_u8; 640 * 360 * 4];
        let params = LockFrameParams {
            theme: &theme,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Idle { breath_phase: 0.0 },
            caps_lock_active: true,
            layout_short_name: Some("DE"),
            scale_factor: 1.0,
            locale: UiLocale::EnUs,
        };
        render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
        assert_eq!(shm[3], 0xFF);
        // Verify central clock scrim dimmed pure white luminance cleanly below 255
        let center_idx = (99 * 640 + 320) * 4;
        assert!(shm[center_idx] < 200);
    }

    #[test]
    fn verifying_pulse_and_error_shake_math_clamp_and_respect_reduced_motion() {
        assert!((verifying_pulse_factor(0.0, false) - 0.0).abs() < 1e-6);
        assert!((verifying_pulse_factor(0.5, false) - 1.0).abs() < 1e-6);
        assert!((verifying_pulse_factor(0.25, true) - 0.5).abs() < 1e-6);
        assert!((verifying_pulse_factor(f64::NAN, false) - 0.5).abs() < 1e-6);

        assert_eq!(error_shake_offset_px(0.1, 0.42, true), 0.0);
        assert_eq!(error_shake_offset_px(0.5, 0.42, false), 0.0);
        let peak = error_shake_offset_px(0.42 / 8.0, 0.42, false);
        assert!(peak > 5.0 && peak <= 16.0);
    }

    #[test]
    fn optical_scale_dither_and_colon_rise_helpers_stay_bounded() {
        // Viewport optical scaling matches 1.0x at 1080p and clamps cleanly to 1.18x at 4K @ 1.25x
        assert!((lockscreen_optical_scale(1080.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((lockscreen_optical_scale(360.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((lockscreen_optical_scale(2160.0, 1.25) - 1.25 * 1.18).abs() < 1e-6);

        // Triangular-PDF dither stays strictly within [-1.5, +1.5] LSB and breaks uniform gradient bands
        let mut sum = 0.0;
        let mut n = 0;
        for y in 0..32 {
            for x in 0..32 {
                for ch in 0..3 {
                    let d = triangular_dither_delta(x, y, ch);
                    assert!((-1.5..=1.5).contains(&d));
                    sum += d;
                    n += 1;
                }
            }
        }
        assert!((sum / f64::from(n)).abs() < 0.08);

        let miku = find_preset("miku_blueprint").unwrap().resolve(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
        );
        let niridesk = find_preset("niridesk_architectural").unwrap().resolve(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
        );
        let miku_is_mono = miku.display_family.eq_ignore_ascii_case(&miku.mono_family)
            || miku.display_family.to_ascii_lowercase().contains("mono");
        let expected_miku = if miku_is_mono { 0.035 } else { 0.06 };
        assert!((hero_clock_colon_rise_ratio(&miku) - expected_miku).abs() < 1e-6);
        let _ = hero_clock_colon_rise_ratio(&niridesk);
    }

    #[test]
    fn light_mode_corner_caption_and_frosted_footer_pill_render_cleanly() {
        let preset = find_preset("miku_snow").unwrap();
        let light_theme = preset.resolve(ColorMode::Light, EyeCareMode::Standard, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
        let white_pb = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
        white_pb.fill(0xF5F5_F5FF);
        let backdrop =
            BackdropCache::build_with_pixbuf(640, 360, 1.0, &light_theme, Some(&white_pb)).unwrap();

        let mut shm = vec![0_u8; 640 * 360 * 4];
        let params = LockFrameParams {
            theme: &light_theme,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Idle { breath_phase: 0.0 },
            caps_lock_active: false,
            layout_short_name: Some("US"),
            scale_factor: 1.0,
            locale: UiLocale::ZhCn,
        };
        render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
        assert_eq!(shm[3], 0xFF);
        assert!(pill_corner_radius(&light_theme, 32.0, 1.0) > 0.0);
    }

    #[test]
    fn geometry_radii_elevation_font_scale_and_light_shadow_polarity_align_to_design_tokens() {
        use niridesk_design::CornerProfile;

        for profile in CornerProfile::ALL {
            let theme = default_preset()
                .resolve_with_overrides(
                    ColorMode::Dark,
                    EyeCareMode::Comfort,
                    false,
                    Some(0.75),
                    Some(1.25),
                )
                .with_corner_profile(profile);
            let pill_r = pill_corner_radius(&theme, 36.0, 1.0);
            let cap_r = capsule_corner_radius(&theme, 58.0, 1.0);
            let ctrl_r = control_corner_radius(&theme, 24.0, 1.0);
            assert!(
                (ctrl_r - f64::from(theme.geometry.control_radius_px)).abs() < 1e-6,
                "control radius must equal theme.geometry.control_radius_px for {profile:?}"
            );
            if profile == CornerProfile::SoftTactile {
                assert!((pill_r - 18.0).abs() < 1e-6);
                assert!((cap_r - 29.0).abs() < 1e-6);
            } else {
                assert!((pill_r - f64::from(theme.geometry.pill_radius_px)).abs() < 1e-6);
                assert!((cap_r - f64::from(theme.geometry.card_radius_px)).abs() < 1e-6);
            }
            assert!((theme_font_scale(&theme) - 1.25).abs() < 1e-5);
        }

        // Light mode drop shadow MUST cast a soft luminous white halo, never harsh black.
        let (dark_rgb, _, _) = text_shadow_style(true, 0.40, 120.0).unwrap();
        let (light_rgb, light_alpha, _) = text_shadow_style(false, 0.24, 120.0).unwrap();
        assert_eq!(dark_rgb, Rgb::BLACK);
        assert_eq!(light_rgb, Rgb::WHITE);
        assert!(light_alpha <= 0.42);
        assert!(text_shadow_style(false, 0.0, 120.0).is_none());

        // Disabling `niri_blur_enabled` still builds crisp backdrops and raises glass fill floor.
        let mut unblurred = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
        let blurred_alpha = glass_surface_alpha(&unblurred, 0.85, false);
        unblurred.elevation.niri_blur_enabled = false;
        let unblurred_alpha = glass_surface_alpha(&unblurred, 0.85, false);
        assert!(unblurred_alpha >= blurred_alpha);

        let wp = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
        wp.fill(0x3366_99FF);
        let backdrop =
            BackdropCache::build_with_pixbuf(640, 360, 1.0, &unblurred, Some(&wp)).unwrap();
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        let mut shm = vec![0_u8; 640 * 360 * 4];
        let params = LockFrameParams {
            theme: &unblurred,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Typing { char_count: 16 },
            caps_lock_active: true,
            layout_short_name: Some("ZH"),
            scale_factor: 1.0,
            locale: UiLocale::ZhCn,
        };
        render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
        assert_eq!(shm[3], 0xFF);
    }

    #[test]
    fn sanitize_pam_error_message_maps_actionable_statuses_without_leaking_raw_text() {
        let locked_zh =
            sanitize_pam_error_message(UiLocale::ZhCn, "Account locked by pam_faillock").unwrap();
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &locked_zh),
            Ok(())
        );
        let locked_en =
            sanitize_pam_error_message(UiLocale::EnUs, "Account locked by pam_faillock").unwrap();
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &locked_en),
            Ok(())
        );

        let expired_en =
            sanitize_pam_error_message(UiLocale::EnUs, "Authentication token expired").unwrap();
        assert!(expired_en.to_ascii_lowercase().contains("expired"));

        let spawn_zh = sanitize_pam_error_message(
            UiLocale::ZhCn,
            "failed to spawn niridesk-lock-pam thread: EAGAIN",
        )
        .unwrap();
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &spawn_zh),
            Ok(())
        );

        // Arbitrary unexpected text must NOT be echoed back verbatim (secret-leak guard).
        assert_eq!(
            sanitize_pam_error_message(UiLocale::EnUs, "unexpected-secret-token-xyz"),
            None
        );
        assert_eq!(sanitize_pam_error_message(UiLocale::ZhCn, "   \n\t  "), None);
    }

    #[test]
    fn renders_battery_badge_media_card_and_caps_layout_micro_pill_with_hit_targets() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        let battery = BatterySnapshot {
            percent: 18,
            state: BatteryChargeState::Discharging,
            battery_count: 1,
        };
        let media = NowPlayingSnapshot {
            bus_name: "org.mpris.MediaPlayer2.spotify".to_string(),
            player_identity: "Spotify".to_string(),
            title: "初音未来的消失".to_string(),
            artist: "cosMo@暴走P".to_string(),
            playing: true,
        };

        // 1920x1080 has plenty of vertical breathing room -> media card MUST render and expose hit boxes.
        let backdrop_1080 = BackdropCache::build(1920, 1080, 1.0, &theme, None).unwrap();
        let mut shm_1080 = vec![0_u8; 1920 * 1080 * 4];
        let params = LockFrameParams {
            theme: &theme,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Typing { char_count: 5 },
            caps_lock_active: true,
            layout_short_name: Some("ZH"),
            scale_factor: 1.0,
            locale: UiLocale::ZhCn,
        };
        let extras = LockFrameExtras {
            battery: Some(&battery),
            media: Some(&media),
            hovered_media_btn: Some(MediaControlAction::PlayPause),
        };
        let targets = render_into_shm_buffer_full(
            &mut shm_1080,
            &backdrop_1080,
            &params,
            None,
            extras,
        )
        .unwrap()
        .expect("1080p lockscreen frame must emit media hit targets");
        assert!(targets.card.w >= 300.0 && targets.card.h >= 50.0);
        assert!(targets.previous.x < targets.play_pause.x);
        assert!(targets.play_pause.x < targets.next.x);
        assert_eq!(
            targets.hit_test(
                targets.play_pause.x + targets.play_pause.w * 0.5,
                targets.play_pause.y + targets.play_pause.h * 0.5
            ),
            Some(MediaControlAction::PlayPause)
        );
        // Ensure every button lies cleanly inside the media pill card bounds.
        for btn in [targets.previous, targets.play_pause, targets.next] {
            assert!(targets.card.contains(btn.x, btn.y));
            assert!(targets.card.contains(btn.x + btn.w, btn.y + btn.h));
        }

        // Tiny 640x360 viewport guards cleanly against overlap by omitting media card if tight.
        let backdrop_tiny = BackdropCache::build(640, 360, 1.0, &theme, None).unwrap();
        let mut shm_tiny = vec![0_u8; 640 * 360 * 4];
        let tiny_targets = render_into_shm_buffer_full(
            &mut shm_tiny,
            &backdrop_tiny,
            &params,
            None,
            extras,
        )
        .unwrap();
        assert!(tiny_targets.is_none());
    }

    #[test]
    fn desktop_no_battery_and_hidden_media_emit_no_media_hit_targets() {
        let theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
        let backdrop = BackdropCache::build(1280, 720, 1.0, &theme, None).unwrap();
        let mut shm = vec![0_u8; 1280 * 720 * 4];
        let params = LockFrameParams {
            theme: &theme,
            username: "desktop",
            clock: &clock,
            auth_state: AuthVisualState::Idle { breath_phase: 0.1 },
            caps_lock_active: false,
            layout_short_name: Some("EN"),
            scale_factor: 1.0,
            locale: UiLocale::EnUs,
        };
        let targets = render_into_shm_buffer_full(
            &mut shm,
            &backdrop,
            &params,
            None,
            LockFrameExtras::default(),
        )
        .unwrap();
        assert!(targets.is_none());
    }

    #[test]
    fn render_offscreen_preview_png_sets_0600_and_rejects_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!(
            "niridesk-lock-png-safe-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("preview.png");
        let link = dir.join("preview-link.png");
        std::fs::write(&target, b"keep-me").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
        let params = LockFrameParams {
            theme: &theme,
            username: "desktop",
            clock: &clock,
            auth_state: AuthVisualState::Idle { breath_phase: 0.1 },
            caps_lock_active: false,
            layout_short_name: Some("EN"),
            scale_factor: 1.0,
            locale: UiLocale::EnUs,
        };
        assert!(render_offscreen_preview_png(&link, 320, 180, None, &params).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep-me");

        let fresh = dir.join("fresh.png");
        render_offscreen_preview_png(&fresh, 320, 180, None, &params).unwrap();
        let mode = std::fs::symlink_metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let bytes = std::fs::read(&fresh).unwrap();
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_finite_frame_scale_font_scale_shadow_and_shake_stay_clean() {
        assert_eq!(error_shake_offset_px(0.1, f64::NAN, false), 0.0);
        assert_eq!(error_shake_offset_px(f64::NAN, 0.45, false), 0.0);
        assert_eq!(error_shake_offset_px(0.1, 0.0, false), 0.0);
        assert_eq!(error_shake_offset_px(0.1, -0.45, false), 0.0);
        assert_eq!(error_shake_offset_px(0.1, f64::INFINITY, false), 0.0);

        let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        theme.font_scale = f32::NAN;
        theme.elevation.shadow_alpha = f32::NAN;
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
        let backdrop = BackdropCache::build(320, 180, 1.0, &theme, None).unwrap();
        let surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 180).unwrap();
        let cr = cairo::Context::new(&surf).unwrap();
        let params = LockFrameParams {
            theme: &theme,
            username: "desktop",
            clock: &clock,
            auth_state: AuthVisualState::Error {
                failed_attempts: 2,
                shake_offset_px: f64::MAX,
            },
            caps_lock_active: true,
            layout_short_name: Some("EN"),
            scale_factor: f64::NAN,
            locale: UiLocale::EnUs,
        };
        let _ = paint_lockscreen_frame_full(
            &cr,
            &backdrop,
            &params,
            None,
            LockFrameExtras::default(),
        )
        .unwrap();
        assert_eq!(cr.status(), Ok(()));
    }

