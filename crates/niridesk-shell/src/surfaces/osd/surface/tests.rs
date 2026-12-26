//! Focused unit tests for `MicroOsdSurface` submodule invariants:
//! timing helpers, Stage delegation fallback parity, non-finite custom progress guards,
//! wallpaper path sanitization, click-through invariants, and `WeakRef` / `Drop` cleanup.

use gtk4::prelude::*;
use niridesk_ipc::stage::StageOsdTone;
use niridesk_ipc::{OsdPayload, PerfMode, UiLocale};
use tokio::sync::mpsc;

use super::MicroOsdSurface;
use super::lifecycle::{reclaim_delay_ms, unmap_fade_ms};
use super::present::{
    OsdVisual, resolve_desktop_mode_view_model, resolve_payload_view_model,
};
use crate::surfaces::osd::reclaim::{OSD_EPHEMERAL_RECLAIM_DELAY_MS, OSD_RECLAIM_DELAY_MS};
use crate::surfaces::osd::stage_projection::{
    VolumeOsdTone, project_desktop_mode_to_stage_osd, project_osd_payload_to_stage,
};

#[test]
fn lifecycle_timing_respects_ephemeral_and_reduced_motion() {
    assert_eq!(unmap_fade_ms(false, false), 120);
    assert_eq!(unmap_fade_ms(true, false), 0);
    assert_eq!(unmap_fade_ms(false, true), 0);
    assert_eq!(unmap_fade_ms(true, true), 0);
    assert_eq!(reclaim_delay_ms(false), OSD_RECLAIM_DELAY_MS);
    assert_eq!(reclaim_delay_ms(true), OSD_EPHEMERAL_RECLAIM_DELAY_MS);
}

#[test]
fn payload_view_model_matches_stage_projection_across_variants_and_locales() {
    crate::run_on_gtk_test_thread(|| {
        let payloads = [
            OsdPayload::Volume {
                percent: 0,
                muted: false,
                device_label: None,
            },
            OsdPayload::Volume {
                percent: 25,
                muted: false,
                device_label: Some("HDMI".to_string()),
            },
            OsdPayload::Volume {
                percent: 60,
                muted: false,
                device_label: None,
            },
            OsdPayload::Volume {
                percent: 125,
                muted: false,
                device_label: Some("PipeWire".to_string()),
            },
            OsdPayload::Volume {
                percent: 80,
                muted: true,
                device_label: None,
            },
            OsdPayload::MicMute { muted: true },
            OsdPayload::MicMute { muted: false },
            OsdPayload::Brightness {
                percent: 140,
                output_name: Some("eDP-1".to_string()),
            },
            OsdPayload::PerformanceMode {
                mode: PerfMode::Performance,
                auto_enabled: true,
            },
            OsdPayload::IdleInhibit { active: true },
            OsdPayload::DoNotDisturb { enabled: false },
            OsdPayload::WallpaperChanged {
                path: "/home/demo/Pictures/sunset.png".to_string(),
            },
            OsdPayload::WallpaperChanged {
                path: "/".to_string(),
            },
            OsdPayload::MediaPlayback {
                title: "  Song  ".to_string(),
                artist: "  Artist  ".to_string(),
                playing: true,
            },
            OsdPayload::MediaPlayback {
                title: "".to_string(),
                artist: "Solo Artist".to_string(),
                playing: false,
            },
            OsdPayload::MediaPlayback {
                title: "Solo Track".to_string(),
                artist: "   ".to_string(),
                playing: true,
            },
            OsdPayload::Custom {
                icon: "color-swatch:#39C5BB".to_string(),
                label: "Accent".to_string(),
                progress: None,
            },
            OsdPayload::Custom {
                icon: "".to_string(),
                label: "Sync".to_string(),
                progress: Some(1.4),
            },
        ];

        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            for payload in &payloads {
                let vm = resolve_payload_view_model(payload, locale);
                let stage = project_osd_payload_to_stage(payload, locale, 1080, 1400);

                assert_eq!(vm.title, stage.title, "title mismatch for {payload:?}");
                if let Some(stage_val) = stage.value_label {
                    assert_eq!(vm.value_label, stage_val, "value mismatch for {payload:?}");
                } else {
                    assert!(vm.value_label.is_empty(), "expected empty value for {payload:?}");
                }
                match (vm.progress, stage.progress) {
                    (Some(g), Some(s)) => assert!((g - f64::from(s)).abs() < 1e-4),
                    (None, None) => {}
                    pair => panic!("progress mismatch for {payload:?}: {pair:?}"),
                }
                if let OsdVisual::Swatch(rgb) = vm.visual {
                    assert_eq!(stage.swatch_rgb, Some(rgb));
                } else {
                    assert_eq!(stage.swatch_rgb, None);
                }
                if matches!(payload, OsdPayload::Volume { .. }) {
                    let expected_stage_tone = match vm.tone {
                        VolumeOsdTone::Normal => StageOsdTone::Normal,
                        VolumeOsdTone::Overamp => StageOsdTone::Warn,
                        VolumeOsdTone::Muted => StageOsdTone::Muted,
                    };
                    assert_eq!(stage.tone, expected_stage_tone);
                }
            }
        }
    });
}

#[test]
fn desktop_mode_view_model_matches_stage_projection() {
    crate::run_on_gtk_test_thread(|| {
        for key in ["focus", "gaming", "presentation", "eco", "undo", "other"] {
            for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
                let vm = resolve_desktop_mode_view_model(key, locale);
                let stage = project_desktop_mode_to_stage_osd(key, locale, 1440, 1400);
                assert_eq!(vm.title, stage.title);
                assert_eq!(Some(vm.value_label.as_str()), stage.value_label.as_deref());
                assert_eq!(vm.progress, None);
                assert_eq!(stage.progress, None);
                assert_eq!(vm.tone, VolumeOsdTone::Normal);
                assert!(!vm.is_user_content);
            }
        }
    });
}

#[test]
fn custom_non_finite_progress_and_invalid_swatch_match_stage_sanitization() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let payload = OsdPayload::Custom {
            icon: "color-swatch:not-a-hex".to_string(),
            label: "Probe".to_string(),
            progress: Some(bad),
        };
        let vm = resolve_payload_view_model(&payload, UiLocale::EnUs);
        let stage = project_osd_payload_to_stage(&payload, UiLocale::EnUs, 1080, 1400);
        assert_eq!(vm.progress, None);
        assert_eq!(stage.progress, None);
        assert!(vm.value_label.is_empty());
        assert_eq!(vm.value_width_chars, -1);
        assert_eq!(
            vm.visual,
            OsdVisual::DynamicIcon("color-swatch:not-a-hex".to_string())
        );
        assert_eq!(stage.swatch_rgb, None);
    }
}

#[test]
fn osd_title_sanitization_matches_stage_and_strips_all_17_bidi_chars() {
    let all_17 = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let payload = OsdPayload::Custom {
        icon: String::new(),
        label: format!("  Vol{all_17}\r\n\t\x07\u{0085}OK  "),
        progress: None,
    };
    let vm = resolve_payload_view_model(&payload, UiLocale::EnUs);
    let stage = project_osd_payload_to_stage(&payload, UiLocale::EnUs, 1080, 1400);
    assert_eq!(vm.title, "Vol OK");
    assert_eq!(vm.title, stage.title);
    assert!(crate::surfaces::osd::stage_projection::swatch_ring_uses_light_border(
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ));
}

#[test]
fn wallpaper_changed_flags_only_non_empty_basename_as_user_content() {
    crate::run_on_gtk_test_thread(|| {
        let named = resolve_payload_view_model(
            &OsdPayload::WallpaperChanged {
                path: "/home/alice/wall/mountain night.jpg".to_string(),
            },
            UiLocale::ZhCn,
        );
        assert_eq!(named.title, "mountain night.jpg");
        assert!(named.is_user_content);

        let root = resolve_payload_view_model(
            &OsdPayload::WallpaperChanged {
                path: "/".to_string(),
            },
            UiLocale::ZhCn,
        );
        assert_eq!(root.title, "桌面壁纸");
        assert!(!root.is_user_content);
    });
}

#[test]
fn gtk_osd_click_through_prewarm_locale_and_drop_cleanup() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.OsdSurfaceSubmoduleUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        if app.register(None::<&gio::Cancellable>).is_err() {
            return;
        }
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let osd = MicroOsdSurface::new(&app, true, UiLocale::ZhCn, ui_tx);

        // Exact non-focusable, click-through widget flags.
        assert!(!osd.window.is_focusable());
        assert!(!osd.window.can_focus());
        assert!(!osd.window.can_target());
        assert!(!osd.pill.can_target());

        // Prewarm populates sample widgets without activating or arming timers.
        osd.set_prewarm_sample(true);
        assert!(!osd.is_active());
        assert!(osd.hide_timer.borrow().is_none());
        assert_eq!(osd.title_label.text().as_str(), "PipeWire");
        osd.set_prewarm_sample(false);

        // Locale updates fallback title only when inactive.
        osd.set_locale(UiLocale::EnUs);
        assert_eq!(osd.title_label.text().as_str(), "Audio Output");
        osd.show_payload(&OsdPayload::WallpaperChanged {
            path: "/home/demo/sky.png".to_string(),
        });
        assert!(osd.title_label.has_css_class("nd-user-content"));
        osd.set_locale(UiLocale::ZhCn);
        assert_eq!(osd.title_label.text().as_str(), "sky.png");

        // Swatch custom payload swaps icon visibility and resets on subsequent payload.
        osd.show_payload(&OsdPayload::Custom {
            icon: "color-swatch:#112233".to_string(),
            label: "Swatch".to_string(),
            progress: None,
        });
        assert!(osd.swatch_dot.property::<bool>("visible"));
        assert!(!osd.icon_image.property::<bool>("visible"));
        assert!(!osd.title_label.has_css_class("nd-user-content"));

        // Dropping with an armed hide timer removes the GLib source cleanly.
        let win_weak = osd.window.downgrade();
        let timer_slot_weak = std::rc::Rc::downgrade(&osd.hide_timer);
        assert!(osd.hide_timer.borrow().is_some());
        osd.window.set_visible(false);
        drop(osd);
        assert!(timer_slot_weak.upgrade().is_none());
        let _ = win_weak.upgrade();
    });
}

#[test]
fn osd_bottom_margin_for_edge_clears_only_visible_bottom_rail() {
    use crate::surfaces::osd::reclaim::{
        compute_osd_bottom_margin, compute_osd_bottom_margin_for_edge,
    };
    use niridesk_ipc::DockEdge;

    let base = compute_osd_bottom_margin(1080);
    for edge in [DockEdge::Top, DockEdge::Left, DockEdge::Right] {
        assert_eq!(compute_osd_bottom_margin_for_edge(1080, edge, true, 60), base);
        assert_eq!(compute_osd_bottom_margin_for_edge(1080, edge, false, 60), base);
    }
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 60),
        base + 60
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, false, 60),
        base
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, -20),
        base
    );
    assert_eq!(
        compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, i32::MAX),
        base + 256
    );
}
