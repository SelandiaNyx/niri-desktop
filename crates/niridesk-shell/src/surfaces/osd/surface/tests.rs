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
                if matches!(payload, OsdPayload::Volume { .. } | OsdPayload::MicMute { .. }) {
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

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 18 non-control Unicode `White_Space` code points.
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 C0 (`U+0000..=U+001F`), DEL (`U+007F`), and C1 (`U+0080..=U+009F`) control characters.
fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

#[test]
fn sanitize_osd_title_strips_all_17_bidi_all_65_controls_and_18_unicode_ws() {
    use super::present::sanitize_osd_title;
    use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

    let mut all_bidi = String::new();
    for ch in ALL_17_BIDI {
        all_bidi.push(ch);
        assert_eq!(sanitize_osd_title(&format!("A{ch}B")), "AB", "bidi {ch:?}");
        assert_eq!(sanitize_osd_title(&format!("{ch}A{ch}")), "A", "edges {ch:?}");
        assert_eq!(sanitize_osd_title(&ch.to_string()), "", "only {ch:?}");
    }
    assert_eq!(sanitize_osd_title(&all_bidi), "");
    let mut seen_controls = 0_usize;
    for ch in all_65_controls() {
        seen_controls += 1;
        let out = sanitize_osd_title(&format!("A{ch}B"));
        assert!(!out.contains(ch) && !out.chars().any(char::is_control), "{ch:?}: {out:?}");
        assert!(!out.chars().any(is_bidi_or_invisible_format), "bidi for {ch:?}");
        let exp = if ch.is_whitespace() { "A B" } else { "AB" };
        assert_eq!(out, exp, "control {ch:?}");
    }
    assert_eq!(seen_controls, 65);
    assert_eq!(ALL_18_NON_CONTROL_UNICODE_WS.len(), 18);
    for ws in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(!ws.is_control() && ws.is_whitespace(), "non-control ws {ws:?}");
        assert_eq!(sanitize_osd_title(&ws.to_string().repeat(3)), "", "ws-only {ws:?}");
        assert_eq!(sanitize_osd_title(&format!("{ws}Vol{ws}")), "Vol", "ws-edges {ws:?}");
        assert_eq!(sanitize_osd_title(&format!("A{ws}{ws}B")), "A B", "ws-collapse {ws:?}");
    }
    let once = sanitize_osd_title("  A\u{00A0}\u{202E}\x07\t\u{2006}\u{FEFF}B  ");
    assert_eq!(once, "A B");
    assert_eq!(sanitize_osd_title(&once), once);
}

#[test]
fn sanitize_osd_title_enforces_48_scalar_cap_and_trims_trailing_space() {
    use super::present::sanitize_osd_title;

    assert_eq!(sanitize_osd_title(""), "");
    assert_eq!(sanitize_osd_title("   \t\r\n\u{3000}  "), "");

    let exact_48 = "a".repeat(48);
    assert_eq!(sanitize_osd_title(&exact_48), exact_48);
    assert_eq!(sanitize_osd_title(&"b".repeat(80)).chars().count(), 48);

    // Trailing space pushed as scalar #48 is popped after truncation.
    let space_at_48 = format!("{} tail", "x".repeat(47));
    let out_space = sanitize_osd_title(&space_at_48);
    assert_eq!(out_space.chars().count(), 47);
    assert!(!out_space.ends_with(' '));

    // Multi-byte CJK and emoji are capped by Unicode scalar count, never byte index.
    assert_eq!(sanitize_osd_title(&"音".repeat(60)).chars().count(), 48);
    assert_eq!(sanitize_osd_title(&"🦀".repeat(60)).chars().count(), 48);

    // Stripped Bidi/control chars do not consume the 48-scalar cap.
    let interleaved: String = (0..48)
        .map(|i| format!("{}{}", ALL_17_BIDI[i % ALL_17_BIDI.len()], 'Z'))
        .collect();
    assert_eq!(sanitize_osd_title(&interleaved).chars().count(), 48);
}

#[test]
fn volume_and_brightness_boundaries_saturation_and_tone_classification() {
    use crate::surfaces::osd::stage_projection::classify_volume_osd_tone;

    let cases: [(u16, bool, &str, f64, VolumeOsdTone); 12] = [
        (0, false, "audio-volume-muted-symbolic", 0.0, VolumeOsdTone::Normal),
        (1, false, "audio-volume-low-symbolic", 0.01, VolumeOsdTone::Normal),
        (34, false, "audio-volume-low-symbolic", 0.34, VolumeOsdTone::Normal),
        (35, false, "audio-volume-medium-symbolic", 0.35, VolumeOsdTone::Normal),
        (74, false, "audio-volume-medium-symbolic", 0.74, VolumeOsdTone::Normal),
        (75, false, "audio-volume-high-symbolic", 0.75, VolumeOsdTone::Normal),
        (100, false, "audio-volume-high-symbolic", 1.0, VolumeOsdTone::Normal),
        (101, false, "audio-volume-high-symbolic", 101.0 / 150.0, VolumeOsdTone::Overamp),
        (150, false, "audio-volume-high-symbolic", 1.0, VolumeOsdTone::Overamp),
        (151, false, "audio-volume-high-symbolic", 1.0, VolumeOsdTone::Overamp),
        (u16::MAX, false, "audio-volume-high-symbolic", 1.0, VolumeOsdTone::Overamp),
        (u16::MAX, true, "audio-volume-muted-symbolic", 0.0, VolumeOsdTone::Muted),
    ];

    for (percent, muted, exp_icon, exp_prog, exp_tone) in cases {
        assert_eq!(classify_volume_osd_tone(percent, muted), exp_tone);
        let payload = OsdPayload::Volume {
            percent,
            muted,
            device_label: None,
        };
        let vm = resolve_payload_view_model(&payload, UiLocale::EnUs);
        assert_eq!(vm.visual, OsdVisual::StaticIcon(exp_icon));
        assert_eq!(vm.tone, exp_tone);
        assert!((vm.progress.unwrap_or(-1.0) - exp_prog).abs() < 1e-6);
        assert_eq!(vm.value_width_chars, if muted { -1 } else { 5 });
        assert_eq!(
            vm.value_label,
            if muted { "Muted".to_string() } else { format!("{percent}%") }
        );
    }

    for (percent, exp_prog) in [(0_u8, 0.0), (50, 0.5), (100, 1.0), (101, 1.0), (u8::MAX, 1.0)] {
        let vm = resolve_payload_view_model(
            &OsdPayload::Brightness {
                percent,
                output_name: None,
            },
            UiLocale::EnUs,
        );
        assert_eq!(vm.progress, Some(exp_prog));
        assert_eq!(vm.value_label, format!("{percent}%"));
    }

    // Empty / whitespace-only / Bidi-only `device_label` and `output_name` fall back to default.
    for blank in ["", "   ", "\u{202E}\x07"] {
        let p = OsdPayload::Volume { percent: 40, muted: false, device_label: Some(blank.into()) };
        assert_eq!(resolve_payload_view_model(&p, UiLocale::EnUs).title, "Audio Output");
        assert_eq!(project_osd_payload_to_stage(&p, UiLocale::EnUs, 1080, 1400).title, "Audio Output");
        let b = OsdPayload::Brightness { percent: 40, output_name: Some(blank.into()) };
        assert_eq!(resolve_payload_view_model(&b, UiLocale::ZhCn).title, "屏幕亮度");
        assert_eq!(project_osd_payload_to_stage(&b, UiLocale::ZhCn, 1080, 1400).title, "屏幕亮度");
    }
    let mic = OsdPayload::MicMute { muted: true };
    assert_eq!(resolve_payload_view_model(&mic, UiLocale::EnUs).tone, VolumeOsdTone::Muted);
    assert_eq!(project_osd_payload_to_stage(&mic, UiLocale::EnUs, 1080, 1400).tone, StageOsdTone::Muted);
}

#[test]
fn custom_progress_bounds_negative_zero_and_swatch_variants() {
    let cases: [(f32, f64, &str); 6] = [
        (-10.0, 0.0, "0%"),
        (f32::MIN, 0.0, "0%"),
        (0.0, 0.0, "0%"),
        (0.5, 0.5, "50%"),
        (1.0, 1.0, "100%"),
        (f32::MAX, 1.0, "100%"),
    ];
    for (raw, exp_prog, exp_label) in cases {
        let payload = OsdPayload::Custom {
            icon: String::new(),
            label: "Task".to_string(),
            progress: Some(raw),
        };
        let vm = resolve_payload_view_model(&payload, UiLocale::EnUs);
        let stage = project_osd_payload_to_stage(&payload, UiLocale::EnUs, 1080, 1400);
        assert_eq!(vm.visual, OsdVisual::StaticIcon("dialog-information-symbolic"));
        assert_eq!(vm.progress, Some(exp_prog));
        assert_eq!(vm.value_label, exp_label);
        assert_eq!(stage.value_label.as_deref(), Some(exp_label));
    }

    let neg_zero_payload = OsdPayload::Custom {
        icon: String::new(),
        label: "Zero".to_string(),
        progress: Some(-0.0),
    };
    let neg_zero = resolve_payload_view_model(&neg_zero_payload, UiLocale::EnUs);
    let neg_zero_stage = project_osd_payload_to_stage(&neg_zero_payload, UiLocale::EnUs, 1080, 1400);
    assert_eq!(neg_zero.progress, Some(0.0));
    assert!(!neg_zero.progress.unwrap_or(-1.0).is_sign_negative());
    assert_eq!(neg_zero.value_label, "0%");
    assert!(!neg_zero_stage.progress.unwrap_or(-1.0).is_sign_negative());
    assert_eq!(neg_zero_stage.value_label.as_deref(), Some("0%"));

    let valid_swatch = resolve_payload_view_model(
        &OsdPayload::Custom {
            icon: "color-swatch:#ff8800".to_string(),
            label: "Accent".to_string(),
            progress: None,
        },
        UiLocale::EnUs,
    );
    assert_eq!(valid_swatch.visual, OsdVisual::Swatch([0xff, 0x88, 0x00]));
}

#[test]
fn media_playback_and_wallpaper_edge_cases_and_bidi_only_basename() {
    let both_blank = resolve_payload_view_model(
        &OsdPayload::MediaPlayback {
            title: "  \t ".to_string(),
            artist: "  ".to_string(),
            playing: false,
        },
        UiLocale::EnUs,
    );
    assert_eq!(both_blank.title, "");
    assert_eq!(both_blank.value_label, "Paused");

    let both_dirty = resolve_payload_view_model(
        &OsdPayload::MediaPlayback {
            title: "  \u{202E}Song\x07  ".to_string(),
            artist: "  Artist\nName  ".to_string(),
            playing: true,
        },
        UiLocale::EnUs,
    );
    assert_eq!(both_dirty.title, "Song · Artist Name");

    for fallback_path in ["", "/", "///"] {
        let vm = resolve_payload_view_model(
            &OsdPayload::WallpaperChanged {
                path: fallback_path.to_string(),
            },
            UiLocale::ZhCn,
        );
        assert_eq!(vm.title, "桌面壁纸");
        assert!(!vm.is_user_content);
    }

    let trailing_slash = resolve_payload_view_model(
        &OsdPayload::WallpaperChanged {
            path: "/home/demo/wall/".to_string(),
        },
        UiLocale::EnUs,
    );
    assert_eq!(trailing_slash.title, "wall");
    assert!(trailing_slash.is_user_content);

    // A Bidi-only / whitespace-only filename falls back to the localized default label.
    for blank in ["\u{202E}", "   "] {
        let p = OsdPayload::WallpaperChanged { path: format!("/home/demo/{blank}") };
        let vm = resolve_payload_view_model(&p, UiLocale::ZhCn);
        assert_eq!(vm.title, "桌面壁纸");
        assert!(!vm.is_user_content);
        assert_eq!(project_osd_payload_to_stage(&p, UiLocale::ZhCn, 1080, 1400).title, "桌面壁纸");
    }
}

#[test]
fn desktop_mode_aliases_and_system_copy_are_pure_single_language() {
    let aliases = [
        "focus", "work", "study", "gaming", "game", "  GaMiNg  ", "presentation", "present",
        "meeting", "eco", "saver", "battery", "undo", "restore", "", "unknown-mode",
    ];
    for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(locale);
        for key in aliases {
            let vm = resolve_desktop_mode_view_model(key, locale);
            assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &vm.title), Ok(()));
            assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &vm.value_label), Ok(()));
        }
        let system_payloads = [
            OsdPayload::Volume { percent: 50, muted: false, device_label: None },
            OsdPayload::Volume { percent: 50, muted: true, device_label: None },
            OsdPayload::MicMute { muted: true },
            OsdPayload::MicMute { muted: false },
            OsdPayload::Brightness { percent: 80, output_name: None },
            OsdPayload::PerformanceMode { mode: PerfMode::Balanced, auto_enabled: true },
            OsdPayload::PerformanceMode { mode: PerfMode::Eco, auto_enabled: false },
            OsdPayload::IdleInhibit { active: true },
            OsdPayload::IdleInhibit { active: false },
            OsdPayload::DoNotDisturb { enabled: true },
            OsdPayload::DoNotDisturb { enabled: false },
            OsdPayload::WallpaperChanged { path: "/".to_string() },
        ];
        for payload in &system_payloads {
            let vm = resolve_payload_view_model(payload, locale);
            assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &vm.title), Ok(()));
            if !vm.value_label.ends_with('%') {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, &vm.value_label),
                    Ok(())
                );
            }
        }
    }
    assert_eq!(
        resolve_desktop_mode_view_model("  GaMiNg  ", UiLocale::EnUs).value_label,
        resolve_desktop_mode_view_model("game", UiLocale::EnUs).value_label
    );
}

#[test]
fn swatch_ring_contrast_and_osd_bottom_margin_boundaries() {
    use crate::surfaces::osd::reclaim::{
        compute_osd_bottom_margin, compute_osd_bottom_margin_for_edge,
    };
    use crate::surfaces::osd::stage_projection::swatch_ring_uses_light_border;
    use niridesk_ipc::DockEdge;

    assert!(swatch_ring_uses_light_border(0.0, 0.0, 0.0));
    assert!(!swatch_ring_uses_light_border(1.0, 1.0, 1.0));
    assert!(swatch_ring_uses_light_border(-5.0, -1.0, -0.1));
    assert!(!swatch_ring_uses_light_border(5.0, 2.0, 99.0));

    for h in [i32::MIN, -100, 0, 600, 720, 1080, 1440, 2160, 4320, i32::MAX] {
        let m = compute_osd_bottom_margin(h);
        assert!((44..=72).contains(&m), "out-of-range margin {m} for h={h}");
    }
    assert_eq!(compute_osd_bottom_margin(600), 44);
    assert_eq!(compute_osd_bottom_margin(2160), 72);

    let base = compute_osd_bottom_margin(1080);
    assert_eq!(compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, i32::MIN), base);
    assert_eq!(compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 0), base);
    assert_eq!(compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 255), base + 255);
    assert_eq!(compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 256), base + 256);
    assert_eq!(compute_osd_bottom_margin_for_edge(1080, DockEdge::Bottom, true, 257), base + 256);
}
