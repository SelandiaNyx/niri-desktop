//! Unit tests for `MicroOsdSurface`, tone classification, Desktop Mode OSD copy purity,
//! timer coalescing, and `StageOsdState` projections.

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::stage::StageOsdTone;
use niridesk_ipc::{DockEdge, OsdPayload, PerfMode, UiLocale};
use tokio::sync::mpsc;

use super::reclaim::{compute_osd_bottom_margin, compute_osd_bottom_margin_for_edge};
use super::stage_projection::{
    VolumeOsdTone, classify_volume_osd_tone, format_desktop_mode_osd,
    project_desktop_mode_to_stage_osd, project_osd_payload_to_stage,
    swatch_ring_uses_light_border,
};
use super::surface::MicroOsdSurface;

#[test]
fn volume_osd_tone_distinguishes_normal_overamp_and_muted() {
    assert_eq!(classify_volume_osd_tone(0, false), VolumeOsdTone::Normal);
    assert_eq!(classify_volume_osd_tone(100, false), VolumeOsdTone::Normal);
    assert_eq!(classify_volume_osd_tone(101, false), VolumeOsdTone::Overamp);
    assert_eq!(classify_volume_osd_tone(150, false), VolumeOsdTone::Overamp);
    assert_eq!(classify_volume_osd_tone(135, true), VolumeOsdTone::Muted);
    assert_eq!(classify_volume_osd_tone(0, true), VolumeOsdTone::Muted);
    assert!(swatch_ring_uses_light_border(0.05, 0.08, 0.14));
    assert!(!swatch_ring_uses_light_border(0.95, 0.96, 0.98));
}

#[test]
fn osd_burst_coalescing_replaces_timer_and_hide_immediately_clears_active() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.OsdUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

        osd.show_payload(&OsdPayload::Volume {
            percent: 120,
            muted: false,
            device_label: Some("PipeWire".to_string()),
        });
        assert!(osd.is_active());
        let seq1 = osd.unmap_seq.get();

        osd.show_payload(&OsdPayload::Brightness {
            percent: 65,
            output_name: Some("DP-6".to_string()),
        });
        assert!(osd.is_active());
        assert_eq!(osd.unmap_seq.get(), seq1.wrapping_add(1));

        osd.hide_immediately();
        assert!(!osd.is_active());
        assert!(osd.hide_timer.borrow().is_none());
        osd.window.set_visible(false);
    });
}

#[test]
fn desktop_mode_osd_copy_is_strictly_single_language_and_non_focus_stealing() {
    crate::run_on_gtk_test_thread(|| {
        let cases = [
            ("focus", "专注模式", "Focus"),
            ("gaming", "游戏模式", "Gaming"),
            ("presentation", "演示模式", "Presentation"),
            ("eco", "节能模式", "Eco"),
            ("undo", "已恢复先前模式", "Restored"),
            ("restore", "已恢复先前模式", "Restored"),
            ("unknown", "已切换", "Updated"),
        ];
        for (key, zh_val, en_val) in cases {
            let (icon_zh, title_zh, val_zh) = format_desktop_mode_osd(key, UiLocale::ZhCn);
            let (icon_en, title_en, val_en) = format_desktop_mode_osd(key, UiLocale::EnUs);
            assert!(!icon_zh.is_empty());
            assert_eq!(icon_zh, icon_en);
            assert_eq!(val_zh, zh_val);
            assert_eq!(val_en, en_val);
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, title_zh),
                Ok(())
            );
            assert_eq!(validate_single_language_copy(UiLocale::ZhCn, val_zh), Ok(()));
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, title_en),
                Ok(())
            );
            assert_eq!(validate_single_language_copy(UiLocale::EnUs, val_en), Ok(()));
        }

        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.OsdDesktopModeUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

        osd.show_desktop_mode("focus", UiLocale::ZhCn);
        assert!(osd.is_active());
        assert!(!osd.level_bar.property::<bool>("visible"));
        assert_eq!(osd.title_label.text().as_str(), "桌面模式");
        assert_eq!(osd.value_label.text().as_str(), "专注模式");
        assert!(!osd.pill.can_target());

        osd.show_desktop_mode("undo", UiLocale::EnUs);
        assert!(osd.is_active());
        assert_eq!(osd.title_label.text().as_str(), "Desktop Mode");
        assert_eq!(osd.value_label.text().as_str(), "Restored");
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, osd.value_label.text().as_str()),
            Ok(())
        );

        osd.hide_immediately();
        osd.window.set_visible(false);
    });
}

#[test]
fn desktop_mode_osd_handles_aliases_case_insensitivity_and_fallback() {
    crate::run_on_gtk_test_thread(|| {
        assert_eq!(format_desktop_mode_osd("  FOCUS ", UiLocale::EnUs).2, "Focus");
        assert_eq!(format_desktop_mode_osd("work", UiLocale::ZhCn).2, "专注模式");
        assert_eq!(format_desktop_mode_osd("GAME", UiLocale::ZhCn).2, "游戏模式");
        assert_eq!(
            format_desktop_mode_osd("meeting", UiLocale::EnUs).2,
            "Presentation"
        );
        assert_eq!(format_desktop_mode_osd("battery", UiLocale::ZhCn).2, "节能模式");
        assert_eq!(
            format_desktop_mode_osd("RESTORE", UiLocale::ZhCn).2,
            "已恢复先前模式"
        );
        assert_eq!(
            format_desktop_mode_osd("custom-xyz", UiLocale::EnUs).2,
            "Updated"
        );
    });
}

#[test]
fn desktop_mode_osd_replaces_timer_and_keeps_click_through_guard() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.OsdDesktopModeTimerUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

        osd.show_desktop_mode("gaming", UiLocale::ZhCn);
        assert!(osd.is_active());
        assert!(osd.hide_timer.borrow().is_some());
        assert!(!osd.pill.can_target());
        let seq1 = osd.unmap_seq.get();

        osd.show_desktop_mode("eco", UiLocale::ZhCn);
        assert!(osd.is_active());
        assert_eq!(osd.unmap_seq.get(), seq1.wrapping_add(1));
        assert_eq!(osd.value_label.text().as_str(), "节能模式");
        assert!(!osd.swatch_dot.property::<bool>("visible"));

        osd.hide_immediately();
        assert!(!osd.is_active());
        assert!(osd.hide_timer.borrow().is_none());
        osd.window.set_visible(false);
    });
}

#[test]
fn stage_osd_projection_preserves_tone_progress_swatch_and_single_language_copy() {
    crate::run_on_gtk_test_thread(|| {
        let overamp = project_osd_payload_to_stage(
            &OsdPayload::Volume {
                percent: 125,
                muted: false,
                device_label: Some("PipeWire".to_string()),
            },
            UiLocale::ZhCn,
            1080,
            1400,
        );
        assert_eq!(overamp.tone, StageOsdTone::Warn);
        assert_eq!(overamp.value_label.as_deref(), Some("125%"));
        assert!((overamp.progress.unwrap() - (125.0 / 150.0)).abs() < 1e-4);

        let swatch = project_osd_payload_to_stage(
            &OsdPayload::Custom {
                icon: "color-swatch:#39C5BB".to_string(),
                label: "已复制 #39C5BB".to_string(),
                progress: None,
            },
            UiLocale::ZhCn,
            1080,
            1400,
        );
        assert_eq!(swatch.swatch_rgb, Some([0x39, 0xC5, 0xBB]));
        assert_eq!(swatch.progress, None);

        let mode = project_desktop_mode_to_stage_osd("focus", UiLocale::EnUs, 1440, 1400);
        assert_eq!(mode.title, "Desktop Mode");
        assert_eq!(mode.value_label.as_deref(), Some("Focus"));
        assert_eq!(mode.bottom_margin_px, compute_osd_bottom_margin(1440));
    });
}

#[test]
fn osd_bottom_margin_and_edge_clearance_clamp_boundaries_and_overflow() {
    assert_eq!(compute_osd_bottom_margin(i32::MIN), 44);
    assert_eq!(compute_osd_bottom_margin(-500), 44);
    assert_eq!(compute_osd_bottom_margin(0), 44);
    assert_eq!(compute_osd_bottom_margin(600), 44);
    assert_eq!(compute_osd_bottom_margin(720), 44);
    assert_eq!(compute_osd_bottom_margin(750), 45);
    assert_eq!(compute_osd_bottom_margin(1080), 65);
    assert_eq!(compute_osd_bottom_margin(1200), 72);
    assert_eq!(compute_osd_bottom_margin(1440), 72);
    assert_eq!(compute_osd_bottom_margin(2160), 72);
    assert_eq!(compute_osd_bottom_margin(i32::MAX), 72);

    let base = compute_osd_bottom_margin(1080);
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 0),
        base
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, -24),
        base
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 48),
        base + 48
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 256),
        base + 256
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 999),
        base + 256
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, i32::MAX),
        base + 256
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, false, 64),
        base
    );
    for edge in [DockEdge::Left, DockEdge::Right, DockEdge::Top] {
        assert_eq!(
            compute_osd_bottom_margin_for_edge(1080, edge, true, 96),
            base
        );
    }
}

#[test]
fn swatch_ring_uses_light_border_handles_non_finite_and_out_of_range_rgb() {
    assert!(swatch_ring_uses_light_border(0.0, 0.0, 0.0));
    assert!(!swatch_ring_uses_light_border(1.0, 1.0, 1.0));
    assert!(swatch_ring_uses_light_border(f64::NAN, f64::NAN, f64::NAN));
    assert!(swatch_ring_uses_light_border(
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN
    ));
    assert!(swatch_ring_uses_light_border(-5.0, -1.0, -0.1));
    assert!(!swatch_ring_uses_light_border(2.0, 3.0, 10.0));
    // Pure green has high relative luminance -> dark border (`false`).
    assert!(!swatch_ring_uses_light_border(0.0, 1.0, 0.0));
    // Pure blue has low relative luminance -> light border (`true`).
    assert!(swatch_ring_uses_light_border(0.0, 0.0, 1.0));
}

#[test]
fn stage_osd_projection_strips_all_17_bidi_chars_and_65_controls_and_18_unicode_ws() {
    let bidi_chars: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let mut bidi_raw = String::from("Hi");
    for ch in bidi_chars {
        bidi_raw.push(ch);
    }
    bidi_raw.push_str("OK");
    let proj_bidi = project_osd_payload_to_stage(
        &OsdPayload::Custom {
            icon: String::new(),
            label: bidi_raw,
            progress: None,
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(proj_bidi.title, "HiOK");

    // Verify all 65 C0/DEL/C1 controls (0x00..=0x1F, 0x7F..=0x9F).
    for code in (0x00u8..=0x1F).chain(0x7F..=0x9F) {
        let ch = code as char;
        let raw = format!("A{ch}B");
        let state = project_osd_payload_to_stage(
            &OsdPayload::Volume {
                percent: 50,
                muted: false,
                device_label: Some(raw),
            },
            UiLocale::EnUs,
            1080,
            1400,
        );
        if ch.is_whitespace() {
            assert_eq!(state.title, "A B", "ws control 0x{code:02X} must collapse");
        } else {
            assert_eq!(state.title, "AB", "control 0x{code:02X} must drop");
        }
    }

    // Verify all 18 non-control Unicode whitespace characters collapse to single ASCII space.
    let unicode_ws: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    for ch in unicode_ws {
        let state = project_osd_payload_to_stage(
            &OsdPayload::Brightness {
                percent: 40,
                output_name: Some(format!("{ch}{ch}DP{ch}1{ch}")),
            },
            UiLocale::EnUs,
            1080,
            1400,
        );
        assert_eq!(state.title, "DP 1", "unicode ws U+{:04X}", ch as u32);
    }

    // MediaPlayback combines sanitized title + artist with middle dot.
    let media = project_osd_payload_to_stage(
        &OsdPayload::MediaPlayback {
            title: "\u{202E}Song\nName".to_string(),
            artist: "\u{200B}Art\tist\u{3000}".to_string(),
            playing: true,
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(media.title, "Song Name · Art ist");
    assert_eq!(media.value_label.as_deref(), Some("Playing"));
}

#[test]
fn stage_osd_projection_clamps_timeout_length_progress_and_volume_extremes() {
    let min_t = project_desktop_mode_to_stage_osd("focus", UiLocale::EnUs, 1080, 0);
    assert_eq!(min_t.timeout_ms, 150);
    let min_edge = project_desktop_mode_to_stage_osd("focus", UiLocale::EnUs, 1080, 149);
    assert_eq!(min_edge.timeout_ms, 150);
    let max_t = project_desktop_mode_to_stage_osd("focus", UiLocale::EnUs, 1080, u32::MAX);
    assert_eq!(max_t.timeout_ms, 5000);

    // Multi-byte CJK title truncated safely to 48 chars without panic or splitting UTF-8.
    let long_cjk = "音".repeat(120);
    let capped = project_osd_payload_to_stage(
        &OsdPayload::Custom {
            icon: String::new(),
            label: long_cjk,
            progress: Some(1.0),
        },
        UiLocale::ZhCn,
        1080,
        1400,
    );
    assert_eq!(capped.title.chars().count(), 48);
    assert_eq!(capped.progress, Some(1.0));
    assert_eq!(capped.value_label.as_deref(), Some("100%"));

    // Volume boundaries: 0, 100, 101, 150, 151, u16::MAX, and muted.
    let v0 = project_osd_payload_to_stage(
        &OsdPayload::Volume {
            percent: 0,
            muted: false,
            device_label: None,
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(v0.tone, StageOsdTone::Normal);
    assert_eq!(v0.progress, Some(0.0));
    assert_eq!(v0.value_label.as_deref(), Some("0%"));

    let v100 = project_osd_payload_to_stage(
        &OsdPayload::Volume {
            percent: 100,
            muted: false,
            device_label: None,
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(v100.tone, StageOsdTone::Normal);
    assert_eq!(v100.progress, Some(1.0));

    let v101 = project_osd_payload_to_stage(
        &OsdPayload::Volume {
            percent: 101,
            muted: false,
            device_label: None,
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(v101.tone, StageOsdTone::Warn);
    assert!((v101.progress.unwrap() - (101.0 / 150.0)).abs() < 1e-4);

    let vmax = project_osd_payload_to_stage(
        &OsdPayload::Volume {
            percent: u16::MAX,
            muted: false,
            device_label: None,
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(vmax.tone, StageOsdTone::Warn);
    assert_eq!(vmax.progress, Some(1.0));
    assert_eq!(vmax.value_label.as_deref(), Some("65535%"));

    let vmuted = project_osd_payload_to_stage(
        &OsdPayload::Volume {
            percent: 150,
            muted: true,
            device_label: None,
        },
        UiLocale::ZhCn,
        1080,
        1400,
    );
    assert_eq!(vmuted.tone, StageOsdTone::Muted);
    assert_eq!(vmuted.progress, Some(0.0));
    assert_eq!(vmuted.value_label.as_deref(), Some("静音"));

    // Custom non-finite & out-of-range progress plus swatch hex edge cases.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let s = project_osd_payload_to_stage(
            &OsdPayload::Custom {
                icon: "color-swatch:nothex".to_string(),
                label: "X".to_string(),
                progress: Some(bad),
            },
            UiLocale::EnUs,
            1080,
            1400,
        );
        assert_eq!(s.progress, None);
        assert_eq!(s.value_label, None);
        assert_eq!(s.swatch_rgb, None);
    }
    let neg_zero = project_osd_payload_to_stage(
        &OsdPayload::Custom {
            icon: String::new(),
            label: "Zero".to_string(),
            progress: Some(-0.0),
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(neg_zero.progress, Some(0.0));
    assert!(!neg_zero.progress.unwrap().is_sign_negative());
    assert_eq!(neg_zero.value_label.as_deref(), Some("0%"));

    let neg_p = project_osd_payload_to_stage(
        &OsdPayload::Custom {
            icon: "color-swatch:#0a1b2c".to_string(),
            label: "Swatch".to_string(),
            progress: Some(-2.5),
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(neg_p.progress, Some(0.0));
    assert_eq!(neg_p.value_label.as_deref(), Some("0%"));
    assert_eq!(neg_p.swatch_rgb, Some([0x0A, 0x1B, 0x2C]));

    let over_p = project_osd_payload_to_stage(
        &OsdPayload::Custom {
            icon: "color-swatch:#12345".to_string(),
            label: "Over".to_string(),
            progress: Some(9.0),
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(over_p.progress, Some(1.0));
    assert_eq!(over_p.value_label.as_deref(), Some("100%"));
    assert_eq!(over_p.swatch_rgb, None);
}

#[test]
fn stage_osd_projection_covers_all_variants_and_single_language_copy_purity() {
    for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
        let payloads = [
            OsdPayload::MicMute { muted: true },
            OsdPayload::MicMute { muted: false },
            OsdPayload::Brightness {
                percent: u8::MAX,
                output_name: None,
            },
            OsdPayload::PerformanceMode {
                mode: PerfMode::Gaming,
                auto_enabled: true,
            },
            OsdPayload::PerformanceMode {
                mode: PerfMode::Eco,
                auto_enabled: false,
            },
            OsdPayload::IdleInhibit { active: true },
            OsdPayload::IdleInhibit { active: false },
            OsdPayload::DoNotDisturb { enabled: true },
            OsdPayload::DoNotDisturb { enabled: false },
            OsdPayload::WallpaperChanged {
                path: "/".to_string(),
            },
            OsdPayload::WallpaperChanged {
                path: String::new(),
            },
            OsdPayload::MediaPlayback {
                title: String::new(),
                artist: String::new(),
                playing: false,
            },
        ];
        for payload in payloads {
            let s = project_osd_payload_to_stage(&payload, locale, 1080, 1400);
            assert_eq!(validate_single_language_copy(locale, &s.title), Ok(()));
            if let Some(val) = s.value_label.as_deref()
                && !val.ends_with('%')
            {
                assert_eq!(validate_single_language_copy(locale, val), Ok(()));
            }
        }
    }

    // WallpaperChanged extracts basename safely from paths with spaces/quotes/trailing slash.
    let w1 = project_osd_payload_to_stage(
        &OsdPayload::WallpaperChanged {
            path: "a/b/".to_string(),
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(w1.title, "b");
    let w2 = project_osd_payload_to_stage(
        &OsdPayload::WallpaperChanged {
            path: "dir/wall '1' & $2.png".to_string(),
        },
        UiLocale::EnUs,
        1080,
        1400,
    );
    assert_eq!(w2.title, "wall '1' & $2.png");

    // Empty/whitespace/Bidi-only labels & wallpaper basename fall back to localized defaults.
    for blank in ["", "   ", "\u{202E}\x07"] {
        let vol = project_osd_payload_to_stage(
            &OsdPayload::Volume { percent: 40, muted: false, device_label: Some(blank.into()) },
            UiLocale::EnUs, 1080, 1400,
        );
        assert_eq!(vol.title, "Audio Output");
        let br = project_osd_payload_to_stage(
            &OsdPayload::Brightness { percent: 40, output_name: Some(blank.into()) },
            UiLocale::ZhCn, 1080, 1400,
        );
        assert_eq!(br.title, "屏幕亮度");
    }
    let wp_bidi = project_osd_payload_to_stage(
        &OsdPayload::WallpaperChanged { path: "/home/demo/\u{202E}".to_string() },
        UiLocale::ZhCn, 1080, 1400,
    );
    assert_eq!(wp_bidi.title, "桌面壁纸");

    // Bidi-prefixed desktop mode key fails closed to fallback rather than matching "focus".
    let bidi_mode = project_desktop_mode_to_stage_osd("\u{202E}focus", UiLocale::EnUs, 1080, 1400);
    assert_eq!(bidi_mode.value_label.as_deref(), Some("Updated"));
    let empty_mode = project_desktop_mode_to_stage_osd("", UiLocale::ZhCn, 1080, 1400);
    assert_eq!(empty_mode.value_label.as_deref(), Some("已切换"));
}
