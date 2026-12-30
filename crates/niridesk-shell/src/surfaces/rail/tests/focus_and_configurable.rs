//! Spatial Rail tests covering brightness scroll clamping, activity capsule signatures, micro
//! status pills, Focus Timer Rail pill lifecycle, and configurable Rail layout ordering/capsules.

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{DockEdge, PerfMode, UiLocale};
use niridesk_sys::{NiriWindow, NiriWindowLayout, NiriWorkspace, StateStore, UserDesktopState};
use tokio::sync::mpsc;

use super::find_scroll_controller;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::quick_deck::focus_timer::{FocusTimerRailBadge, FocusTimerSection};
use crate::surfaces::rail::SpatialRailSurface;
use crate::surfaces::rail::status_pills::{
    compute_activity_capsule_sig, format_focus_timer_rail_tooltip, resolve_brightness_scroll_step,
};
use crate::surfaces::rail::workspaces::count_workspace_windows;

#[test]
fn brightness_scroll_clamps_to_5_and_100_and_respects_availability() {
    assert_eq!(resolve_brightness_scroll_step(-1.0, 50, false), None);
    assert_eq!(resolve_brightness_scroll_step(0.01, 50, true), None);
    assert_eq!(
        resolve_brightness_scroll_step(-1.0, 50, true),
        Some((55, 5))
    );
    assert_eq!(
        resolve_brightness_scroll_step(1.0, 50, true),
        Some((45, -5))
    );
    assert_eq!(
        resolve_brightness_scroll_step(-2.0, 96, true),
        Some((100, 4))
    );
    assert_eq!(resolve_brightness_scroll_step(-1.0, 100, true), None);
    // Floor at 5% prevents accidental blackout via scroll wheel.
    assert_eq!(resolve_brightness_scroll_step(2.0, 8, true), Some((5, -3)));
    assert_eq!(resolve_brightness_scroll_step(1.0, 5, true), None);
}

#[test]
fn activity_capsule_sig_changes_only_on_visible_state_deltas() {
    let base = compute_activity_capsule_sig(
        UiLocale::ZhCn,
        false,
        false,
        false,
        PerfMode::Balanced,
        false,
        false,
        "",
        "",
    );
    assert_eq!(
        base,
        compute_activity_capsule_sig(
            UiLocale::ZhCn,
            false,
            false,
            false,
            PerfMode::Balanced,
            false,
            false,
            "",
            "",
        )
    );
    assert_ne!(
        base,
        compute_activity_capsule_sig(
            UiLocale::ZhCn,
            true,
            false,
            false,
            PerfMode::Balanced,
            false,
            false,
            "",
            "",
        )
    );
    assert_ne!(
        base,
        compute_activity_capsule_sig(
            UiLocale::ZhCn,
            false,
            true,
            false,
            PerfMode::Balanced,
            false,
            false,
            "",
            "",
        )
    );
    assert_ne!(
        base,
        compute_activity_capsule_sig(
            UiLocale::EnUs,
            false,
            false,
            false,
            PerfMode::Balanced,
            false,
            false,
            "",
            "",
        )
    );
}

#[test]
fn rail_micro_status_pills_workspace_counts_and_brightness_scroll_work_cleanly() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailMicroStatusUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.niri.connected = true;
        model.brightness_available = true;
        model.snapshot.brightness_percent = 10;
        model.niri.workspaces = vec![
            NiriWorkspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("DP-1".into()),
                is_urgent: false,
                is_active: true,
                is_focused: true,
                active_window_id: Some(10),
            },
            NiriWorkspace {
                id: 2,
                idx: 2,
                name: None,
                output: Some("DP-1".into()),
                is_urgent: false,
                is_active: false,
                is_focused: false,
                active_window_id: None,
            },
        ];
        for wid in [10_u64, 11, 12] {
            model.niri.windows.insert(
                wid,
                NiriWindow {
                    id: wid,
                    title: Some(format!("App {wid}")),
                    app_id: Some("Alacritty".into()),
                    pid: Some(wid as i32),
                    workspace_id: Some(if wid == 12 { 2 } else { 1 }),
                    is_focused: wid == 10,
                    is_floating: false,
                    is_urgent: false,
                    layout: NiriWindowLayout::default(),
                    focus_timestamp: None,
                },
            );
        }
        assert_eq!(count_workspace_windows(&model, 1), 2);
        assert_eq!(count_workspace_windows(&model, 2), 1);

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let rail = SpatialRailSurface::new(&app, &model, ui_tx);

        // Capsule starts hidden when DND, Mic Mute, Idle Inhibit, MPRIS, and Perf badge are off.
        assert!(!rail.center.activity_capsule.property::<bool>("visible"));

        // Fast `sync_notification_badge` flips DND dot + capsule visibility immediately.
        rail.sync_notification_badge(0, true);
        assert!(rail.center.dnd_dot.property::<bool>("visible"));
        assert!(rail.center.activity_capsule.property::<bool>("visible"));
        assert_eq!(
            validate_single_language_copy(
                model.locale(),
                rail.center.dnd_dot.tooltip_text().unwrap().as_str()
            ),
            Ok(())
        );

        // Mic muted + Idle Inhibit show cleanly in English too with strict single-language copy.
        model.snapshot.locale = UiLocale::EnUs;
        model.snapshot.dnd_enabled = true;
        model.snapshot.mic_muted = true;
        model.snapshot.idle_inhibited = true;
        rail.sync_from_model(&model);
        assert!(rail.center.dnd_dot.property::<bool>("visible"));
        assert!(rail.center.mic_muted_dot.property::<bool>("visible"));
        assert!(rail.center.awake_dot.property::<bool>("visible"));
        for w in [
            &rail.center.dnd_dot,
            &rail.center.mic_muted_dot,
            &rail.center.awake_dot,
        ] {
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, w.tooltip_text().unwrap().as_str()),
                Ok(())
            );
        }

        // Workspace 1 (2 windows) renders tabular count label `"2"`; Workspace 2 (1 window, even
        // with `active_window_id: None`) is still marked occupied rather than empty.
        let ws1 = rail
            .workspaces
            .workspaces_box
            .first_child()
            .unwrap()
            .downcast::<gtk4::Button>()
            .unwrap();
        let ws2 = ws1
            .next_sibling()
            .unwrap()
            .downcast::<gtk4::Button>()
            .unwrap();
        assert!(ws1.tooltip_text().unwrap().contains("2 windows"));
        assert!(ws2.has_css_class("occupied"));
        assert!(!ws2.has_css_class("empty"));
        assert!(ws2.tooltip_text().unwrap().contains("1 window"));
        let ws1_box = ws1.child().unwrap().downcast::<gtk4::Box>().unwrap();
        let mut found_count_label = false;
        let mut child_opt = ws1_box.first_child();
        while let Some(c) = child_opt {
            if let Ok(lbl) = c.clone().downcast::<gtk4::Label>()
                && lbl.has_css_class("nd-ws-count")
                && lbl.text().as_str() == "2"
            {
                found_count_label = true;
            }
            child_opt = c.next_sibling();
        }
        assert!(found_count_label, "expected .nd-ws-count '2' on ws1");

        // Deck button carries discrete vertical brightness scroll controller clamped to `[5..=100]`.
        let bright_scroll = find_scroll_controller(
            &rail.controls.deck_btn,
            gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE,
        )
        .expect("deck_btn must attach EventControllerScroll(VERTICAL | DISCRETE)");
        assert!(bright_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepBrightness(None, -5))));
        assert_eq!(rail.controls.brightness_state.get(), (5, true));
        // Further scroll down at 5% consumes without blacking out.
        assert!(bright_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &1.0_f64]));
        assert!(ui_rx.try_recv().is_err());
    });
}

#[test]
fn focus_timer_rail_pill_tooltip_copy_purity_work_and_break() {
    let work = FocusTimerRailBadge {
        remaining_mmss: "24:15".to_string(),
        is_break: false,
        running: true,
    };
    let rest = FocusTimerRailBadge {
        remaining_mmss: "04:50".to_string(),
        is_break: true,
        running: true,
    };
    for badge in [&work, &rest] {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let tip = format_focus_timer_rail_tooltip(badge, loc);
            assert!(tip.contains(&badge.remaining_mmss));
            assert_eq!(
                validate_single_language_copy(loc, &tip),
                Ok(()),
                "invalid {loc:?} focus timer rail tooltip: {tip:?}"
            );
        }
    }
    assert!(format_focus_timer_rail_tooltip(&work, UiLocale::ZhCn).contains("专注计时"));
    assert!(format_focus_timer_rail_tooltip(&rest, UiLocale::ZhCn).contains("休息计时"));
    assert!(format_focus_timer_rail_tooltip(&work, UiLocale::EnUs).contains("Focus timer"));
    assert!(format_focus_timer_rail_tooltip(&rest, UiLocale::EnUs).contains("Break timer"));
}

#[test]
fn focus_timer_rail_pill_visibility_click_reflow_and_zero_timer_when_stopped() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailFocusTimerUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx.clone());
        let timer = FocusTimerSection::build(&model, &ui_tx);

        // Stopped/idle: pill and empty capsule stay cleanly hidden with ZERO active timers.
        assert!(!rail.center.focus_timer_btn.property::<bool>("visible"));
        assert!(!rail.center.activity_capsule.property::<bool>("visible"));
        assert!(!timer.has_ui_tick());
        assert!(!timer.has_bg_oneshot());

        // Start timer: ambient pill appears immediately with tabular countdown & work `.active` tone.
        timer.play_pause_btn.emit_clicked();
        assert!(rail.center.focus_timer_btn.property::<bool>("visible"));
        assert!(rail.center.activity_capsule.property::<bool>("visible"));
        assert!(rail.center.focus_timer_btn.has_css_class("active"));
        assert!(!rail.center.focus_timer_btn.has_css_class("warn"));
        assert!(rail.center.focus_timer_label.has_css_class("nd-tabular"));
        assert_eq!(rail.center.focus_timer_label.text().as_str(), "25:00");
        assert!(timer.has_ui_tick());
        assert!(!timer.has_bg_oneshot());

        // Clicking the Rail pill toggles Quick Deck in 1 click.
        rail.center.focus_timer_btn.emit_clicked();
        assert!(matches!(
            ui_rx.try_recv(),
            Ok(UiEvent::Surface {
                surface: niridesk_ipc::ShellSurface::QuickDeck,
                action: niridesk_ipc::SurfaceAction::Toggle,
            })
        ));

        // Skip into break phase flips pill to `.warn` amber tone and `05:00`.
        timer.skip_btn.emit_clicked();
        assert!(rail.center.focus_timer_btn.has_css_class("warn"));
        assert!(!rail.center.focus_timer_btn.has_css_class("active"));
        assert_eq!(rail.center.focus_timer_label.text().as_str(), "05:00");

        // Reflowing to horizontal edge flips pill box orientation and keeps copy pure in EnUs.
        model.snapshot.rail_edge = DockEdge::Top;
        model.snapshot.locale = UiLocale::EnUs;
        rail.apply_geometry_and_edge(&model, false);
        rail.sync_from_model(&model);
        assert_eq!(
            rail.center.focus_timer_box.orientation(),
            gtk4::Orientation::Horizontal
        );
        assert_eq!(
            validate_single_language_copy(
                UiLocale::EnUs,
                rail.center.focus_timer_btn.tooltip_text().unwrap().as_str()
            ),
            Ok(())
        );

        // Pausing hides the pill, collapses the capsule, and leaves ZERO active timers.
        timer.play_pause_btn.emit_clicked();
        assert!(!rail.center.focus_timer_btn.property::<bool>("visible"));
        assert!(!rail.center.activity_capsule.property::<bool>("visible"));
        assert!(!timer.has_ui_tick());
        assert!(!timer.has_bg_oneshot());
    });
}

#[test]
fn focus_timer_rail_pill_hides_when_running_flag_is_false() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailFocusHiddenUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let rail = SpatialRailSurface::new(&app, &model, ui_tx);

        let stopped = FocusTimerRailBadge {
            remaining_mmss: "12:34".to_string(),
            is_break: false,
            running: false,
        };
        rail.center
            .sync_focus_timer_badge(Some(&stopped), false, 48, UiLocale::ZhCn);
        assert!(!rail.center.focus_timer_btn.property::<bool>("visible"));
        assert!(!rail.center.activity_capsule.property::<bool>("visible"));
    });
}

#[test]
fn configurable_rail_layout_updates_clock_visibility_order_and_capsules() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailConfigurableUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.rail_edge = DockEdge::Top;
        model.rail_layout.clock_format = niridesk_sys::RailClockFormat::Clock12h;
        model.rail_layout.show_lunar_in_clock = true;
        model.rail_layout.show_workspaces = false;
        model.rail_layout.show_running_apps = false;
        model.rail_layout.show_perf_button = false;
        model.rail_layout.show_ai_button = false;
        model.rail_layout.end_controls_order = vec![
            niridesk_sys::RailControlSlot::Notifications,
            niridesk_sys::RailControlSlot::Volume,
            niridesk_sys::RailControlSlot::Network,
            niridesk_sys::RailControlSlot::Bluetooth,
            niridesk_sys::RailControlSlot::WirelessBattery,
            niridesk_sys::RailControlSlot::PerfMode,
        ];
        model.evaluated_rail_capsules = vec![niridesk_sys::EvaluatedRailCapsule {
            id: "ollama".into(),
            label: "AI".into(),
            text: "AI ●".into(),
            active: true,
            warn: false,
            detail: niridesk_sys::RailProbeDetail::Port(11434),
        }];

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let rail = SpatialRailSurface::new(&app, &model, ui_tx);

        assert!(!rail.workspaces.workspaces_box.property::<bool>("visible"));
        assert!(!rail.workspaces.start_divider.property::<bool>("visible"));
        assert!(!rail.running_apps.running_apps_box.property::<bool>("visible"));
        assert!(!rail.island_should_be_visible("niridesk-rail-apps"));
        assert!(!rail.controls.perf_btn.property::<bool>("visible"));
        assert!(!rail.controls.ai_btn.property::<bool>("visible"));

        let first_ctrl = rail.controls.controls_pod.first_child().expect("first control");
        assert_eq!(first_ctrl, rail.controls.notif_btn.clone().upcast::<gtk4::Widget>());

        let cap_lbl = rail
            .center
            .custom_capsules_box
            .first_child()
            .expect("capsule label")
            .downcast::<gtk4::Label>()
            .unwrap();
        assert!(cap_lbl.has_css_class("nd-user-content"));
        assert_eq!(cap_lbl.text(), "AI ●");

        let inline_clk = rail.center.clock_inline_label.text();
        assert!(
            inline_clk.contains("上午") || inline_clk.contains("下午"),
            "expected 12h ZhCn meridiem in '{inline_clk}'"
        );
    });
}
