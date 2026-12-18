//! Offscreen GTK4 + pure-logic unit tests for the modularized `Nyx Rail` surface.
//!
//! ## What This Module Verifies
//! - `RailCellDims` vertical budget invariants across `44`/`48`/`52`px widths.
//! - 4-way `DockEdge` reflow (`Left` / `Top` / `Right` / `Bottom`) for clock, recording pill,
//!   workspace column pips, telemetry cells, and wireless battery pill.
//! - Wireless peripheral battery severity thresholds, tooltips, and single-language copy purity.
//! - Tactile workspace scroll direction resolution (`BOTH_AXES | DISCRETE`) and volume scroll
//!   clamping within `[0..=100]` (normal) and `[0..=150]` (overamp), plus controller attachment
//!   verification (confirming telemetry cells intentionally remain scroll-free).

use gio::prelude::*;
use gtk4::prelude::*;
use selandia_design::validate_single_language_copy;
use selandia_ipc::{DockEdge, UiLocale};
use selandia_sys::{
    StateStore, UserDesktopState, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};
use tokio::sync::mpsc;

use super::status_pills::{
    WirelessPillSeverity, resolve_volume_scroll_step, summarize_rail_wireless_battery,
};
use super::workspaces::resolve_workspace_scroll_dir;
use super::{NyxRailSurface, RailCellDims};
use crate::state::{ShellModel, UiEvent};

fn find_scroll_controller(
    widget: &impl IsA<gtk4::Widget>,
    required_flags: gtk4::EventControllerScrollFlags,
) -> Option<gtk4::EventControllerScroll> {
    let ctrls = widget.as_ref().observe_controllers();
    for idx in 0..ctrls.n_items() {
        if let Some(obj) = ctrls.item(idx)
            && let Ok(scroll) = obj.downcast::<gtk4::EventControllerScroll>()
            && scroll.flags().contains(required_flags)
        {
            return Some(scroll);
        }
    }
    None
}

#[test]
fn rail_cell_dims_stay_within_vertical_44_48_52_budgets() {
    for rail_w in [44, 48, 52] {
        let dims = RailCellDims::for_rail(rail_w);
        assert!(dims.cell_dim + 10 <= rail_w);
        assert!(dims.compact_record_dim + 12 <= rail_w);
        assert!(dims.pod_btn_dim + 14 <= rail_w);
    }
}

#[test]
fn workspace_scroll_direction_resolves_vertical_horizontal_and_deadzone() {
    assert_eq!(resolve_workspace_scroll_dir(0.0, 0.0), None);
    assert_eq!(resolve_workspace_scroll_dir(0.02, -0.04), None);
    assert_eq!(resolve_workspace_scroll_dir(0.0, 1.0), Some(1));
    assert_eq!(resolve_workspace_scroll_dir(0.0, -1.0), Some(-1));
    // Vertical axis takes priority on diagonal trackpad gestures
    assert_eq!(resolve_workspace_scroll_dir(0.8, -1.0), Some(-1));
    // Horizontal rail fallback when `|dx| > |dy|`
    assert_eq!(resolve_workspace_scroll_dir(1.0, 0.2), Some(1));
    assert_eq!(resolve_workspace_scroll_dir(-1.0, 0.0), Some(-1));
}

#[test]
fn volume_scroll_clamps_to_100_normal_and_150_overamp_bounds() {
    // Sub-threshold delta ignored
    assert_eq!(resolve_volume_scroll_step(0.01, 50, false), None);

    // Scroll up (`dy < 0`) adds +5% per notch; scroll down (`dy > 0`) subtracts 5%
    assert_eq!(resolve_volume_scroll_step(-1.0, 65, false), Some((70, 5)));
    assert_eq!(resolve_volume_scroll_step(1.0, 65, false), Some((60, -5)));

    // Multi-notch discrete event scales cleanly & clamps near bounds
    assert_eq!(resolve_volume_scroll_step(-2.0, 65, false), Some((75, 10)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 98, false), Some((100, 2)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 100, false), None);
    assert_eq!(resolve_volume_scroll_step(1.0, 3, false), Some((0, -3)));
    assert_eq!(resolve_volume_scroll_step(1.0, 0, false), None);

    // Over-amplification mode expands upper bound cleanly to 150%
    assert_eq!(resolve_volume_scroll_step(-1.0, 100, true), Some((105, 5)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 148, true), Some((150, 2)));
    assert_eq!(resolve_volume_scroll_step(-1.0, 150, true), None);
}

#[test]
fn rail_scroll_controllers_are_attached_with_discrete_step_flags() {
    crate::run_on_gtk_test_thread(|| {
        if gtk4::init().is_err() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("com.selandianyx.Shell.RailScrollUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.audio_volume_percent = 95;
        model.audio.overamp_enabled = true;

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let rail = NyxRailSurface::new(&app, &model, ui_tx);

        // Workspaces strip carries `BOTH_AXES | DISCRETE` and emits `StepWorkspace` on scroll
        let ws_scroll = find_scroll_controller(
            &rail.workspaces.workspaces_box,
            gtk4::EventControllerScrollFlags::BOTH_AXES
                | gtk4::EventControllerScrollFlags::DISCRETE,
        )
        .expect("workspaces_box must attach EventControllerScroll(BOTH_AXES | DISCRETE)");
        let handled = ws_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &1.0_f64]);
        assert!(handled);
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepWorkspace(1))));

        // Volume quick-status button carries `VERTICAL | DISCRETE`, syncs with model, and clamps
        // live GTK4 scroll signal emission to `[0..=150]` / `[0..=100]`.
        let vol_scroll = find_scroll_controller(
            &rail.controls.vol_btn,
            gtk4::EventControllerScrollFlags::VERTICAL
                | gtk4::EventControllerScrollFlags::DISCRETE,
        )
        .expect("vol_btn must attach EventControllerScroll(VERTICAL | DISCRETE)");
        assert_eq!(rail.controls.volume_state.get(), (95, true));

        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepVolume(5))));
        assert_eq!(rail.controls.volume_state.get(), (100, true));

        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepVolume(5))));
        assert_eq!(rail.controls.volume_state.get(), (105, true));

        model.snapshot.audio_volume_percent = 98;
        model.audio.overamp_enabled = false;
        rail.sync_from_model(&model);
        assert_eq!(rail.controls.volume_state.get(), (98, false));

        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepVolume(2))));
        assert_eq!(rail.controls.volume_state.get(), (100, false));

        // Further scroll-up at 100% (non-overamp) consumes the event without overshooting 100%.
        assert!(vol_scroll.emit_by_name::<bool>("scroll", &[&0.0_f64, &-1.0_f64]));
        assert!(ui_rx.try_recv().is_err());

        // Monitor telemetry cells must intentionally carry ZERO scroll controllers
        for cell in &rail.telemetry.cells {
            assert!(
                find_scroll_controller(&cell.btn, gtk4::EventControllerScrollFlags::VERTICAL)
                    .is_none(),
                "telemetry cell must not react to scroll wheel"
            );
        }
    });
}

#[test]
fn four_edge_and_width_presets_reflow_clock_recording_workspaces_and_telemetry_cleanly() {
    crate::run_on_gtk_test_thread(|| {
        if gtk4::init().is_err() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("com.selandianyx.Shell.RailEdgeUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.recording_active = true;
        model.recording_elapsed_ms = 75_000;
        model.snapshot.unread_notifications = 12;

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let mut rail = NyxRailSurface::new(&app, &model, ui_tx);

        for rail_w in [44_u16, 48, 52] {
            model.theme.geometry.rail_width_px = rail_w;
            for (edge, expect_horiz) in [
                (DockEdge::Left, false),
                (DockEdge::Top, true),
                (DockEdge::Right, false),
                (DockEdge::Bottom, true),
            ] {
                model.snapshot.rail_edge = edge;
                rail.apply_geometry_and_edge(&model, false);
                assert_eq!(rail.is_inline_clock_visible(), expect_horiz);
                assert_eq!(
                    rail.root_orientation(),
                    if expect_horiz {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    }
                );

                // Recording pill must immediately swap between `"● 录制 01:15"` label and compact icon.
                let rec_child = rail
                    .center
                    .record_pill_btn
                    .child()
                    .expect("record pill child");
                assert_eq!(rec_child.downcast::<gtk4::Label>().is_ok(), expect_horiz);

                // Horizontal workspace pills must retain inner margins and horizontal pill_box orientation.
                let first_ws = rail
                    .workspaces
                    .workspaces_box
                    .first_child()
                    .expect("at least fallback workspace");
                let ws_pill = first_ws
                    .downcast::<gtk4::Button>()
                    .unwrap()
                    .child()
                    .unwrap()
                    .downcast::<gtk4::Box>()
                    .unwrap();
                assert_eq!(
                    ws_pill.orientation(),
                    if expect_horiz {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    }
                );
                assert_eq!(ws_pill.margin_start(), if expect_horiz { 6 } else { 0 });

                // Telemetry cells stay within compact `44px` horizontal rail budget (`<= 28px` + pod/rail chrome).
                let (_req_w, req_h) = rail.telemetry.cells[0].btn.size_request();
                if expect_horiz {
                    assert!(req_h <= 28 && req_h + 15 <= i32::from(rail_w));
                } else {
                    assert_eq!(req_h, -1);
                }
            }
        }
    });
}

#[test]
fn wireless_battery_pill_visibility_severity_tooltip_and_4edge_reflow() {
    assert!(summarize_rail_wireless_battery(&[], UiLocale::ZhCn).is_none());

    let charging_mouse = WirelessBatteryDevice {
        id: "razer-mouse".to_string(),
        name: "Razer 无线鼠标".to_string(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: Some(82),
        charging_state: WirelessChargingState::Charging,
        needs_udev_permission: false,
        dev_path: Some("/dev/hidraw3".to_string()),
        vid_pid: Some("1532:00b2".to_string()),
        mac_address: None,
    };
    let warn_headset = WirelessBatteryDevice {
        id: "bt-headset".to_string(),
        name: "BlueZ 无线耳机".to_string(),
        kind: WirelessDeviceKind::Headset,
        source: WirelessBatterySource::BluezBattery1,
        percent: Some(18),
        charging_state: WirelessChargingState::Discharging,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: Some("AA:BB:CC:DD:EE:FF".to_string()),
    };
    let crit_kbd = WirelessBatteryDevice {
        id: "upower-kbd".to_string(),
        name: "USB 无线键盘".to_string(),
        kind: WirelessDeviceKind::Keyboard,
        source: WirelessBatterySource::UPower,
        percent: Some(9),
        charging_state: WirelessChargingState::Discharging,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    };
    let perm_mouse = WirelessBatteryDevice {
        id: "razer-perm".to_string(),
        name: "Razer 无线鼠标".to_string(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: None,
        charging_state: WirelessChargingState::Unknown,
        needs_udev_permission: true,
        dev_path: Some("/dev/hidraw4".to_string()),
        vid_pid: Some("1532:00b3".to_string()),
        mac_address: None,
    };

    let warn_summary = summarize_rail_wireless_battery(
        &[charging_mouse.clone(), warn_headset.clone()],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!(warn_summary.label_text, "18%");
    assert_eq!(warn_summary.icon_name, "audio-headset-symbolic");
    assert_eq!(warn_summary.severity, WirelessPillSeverity::Warning);
    assert!(
        warn_summary
            .tooltip
            .contains("Razer 无线鼠标 · 82%（充电中）")
    );
    assert!(warn_summary.tooltip.contains("BlueZ 无线耳机 · 18%"));
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &warn_summary.tooltip),
        Ok(())
    );

    let en_headset = WirelessBatteryDevice {
        name: "BlueZ Wireless Headset".to_string(),
        ..warn_headset
    };
    let en_kbd = WirelessBatteryDevice {
        name: "USB Wireless Keyboard".to_string(),
        ..crit_kbd
    };
    let crit_summary =
        summarize_rail_wireless_battery(&[en_headset, en_kbd], UiLocale::EnUs).unwrap();
    assert_eq!(crit_summary.label_text, "9%");
    assert_eq!(crit_summary.severity, WirelessPillSeverity::Critical);
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &crit_summary.tooltip),
        Ok(())
    );

    let perm_zh =
        summarize_rail_wireless_battery(std::slice::from_ref(&perm_mouse), UiLocale::ZhCn)
            .unwrap();
    assert_eq!(perm_zh.label_text, "!");
    assert_eq!(perm_zh.severity, WirelessPillSeverity::PermissionNeeded);
    assert!(
        perm_zh
            .tooltip
            .contains("需要外设读取权限（右键前往一键授权）")
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &perm_zh.tooltip),
        Ok(())
    );

    crate::run_on_gtk_test_thread(|| {
        if gtk4::init().is_err() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("com.selandianyx.Shell.RailWirelessUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let mut rail = NyxRailSurface::new(&app, &model, ui_tx);

        // Empty snapshot hides the pill completely.
        assert!(!rail.controls.wireless_batt_btn.property::<bool>("visible"));

        // Permission-only snapshot reveals pill with warning styling.
        model.wireless_batteries.devices = vec![perm_mouse];
        rail.sync_from_model(&model);
        assert!(rail.controls.wireless_batt_btn.property::<bool>("visible"));
        assert!(rail.controls.wireless_batt_btn.has_css_class("warn"));
        assert_eq!(rail.controls.wireless_batt_label.text().as_str(), "!");

        // Lowest readable battery <= 10% applies critical styling and adapts across all 4 edges.
        model.wireless_batteries.devices = vec![
            charging_mouse,
            WirelessBatteryDevice {
                id: "low".to_string(),
                name: "USB 无线键盘".to_string(),
                kind: WirelessDeviceKind::Keyboard,
                source: WirelessBatterySource::UPower,
                percent: Some(10),
                charging_state: WirelessChargingState::Discharging,
                needs_udev_permission: false,
                dev_path: None,
                vid_pid: None,
                mac_address: None,
            },
        ];
        rail.sync_from_model(&model);
        assert!(rail.controls.wireless_batt_btn.has_css_class("hot"));
        assert!(
            rail.controls
                .wireless_batt_btn
                .has_css_class("destructive")
        );
        assert_eq!(rail.controls.wireless_batt_label.text().as_str(), "10%");

        for rail_w in [44_u16, 48, 52] {
            model.theme.geometry.rail_width_px = rail_w;
            let dims = RailCellDims::for_rail(i32::from(rail_w));
            for (edge, expect_horiz) in [
                (DockEdge::Left, false),
                (DockEdge::Top, true),
                (DockEdge::Right, false),
                (DockEdge::Bottom, true),
            ] {
                model.snapshot.rail_edge = edge;
                rail.apply_geometry_and_edge(&model, false);
                assert_eq!(
                    rail.controls.wireless_batt_box.orientation(),
                    if expect_horiz {
                        gtk4::Orientation::Horizontal
                    } else {
                        gtk4::Orientation::Vertical
                    }
                );
                let (req_w, req_h) = rail.controls.wireless_batt_btn.size_request();
                if expect_horiz {
                    assert_eq!(req_h, dims.pod_btn_dim);
                } else {
                    assert_eq!(req_w, dims.pod_btn_dim);
                }
            }
        }
    });
}
