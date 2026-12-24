//! Unit tests for `MicroOsdSurface`, tone classification, Desktop Mode OSD copy purity,
//! timer coalescing, and `StageOsdState` projections.

use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::stage::StageOsdTone;
use niridesk_ipc::{OsdPayload, UiLocale};
use tokio::sync::mpsc;

use super::reclaim::compute_osd_bottom_margin;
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
