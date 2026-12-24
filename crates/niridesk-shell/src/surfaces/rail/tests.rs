//! Offscreen GTK4 + pure-logic unit tests for the modularized `Spatial Rail` surface.
//!
//! ## What This Module Verifies
//! - `RailCellDims` vertical budget invariants across `44`/`48`/`52`px widths.
//! - 4-way `DockEdge` reflow (`Left` / `Top` / `Right` / `Bottom`) for clock, recording pill,
//!   workspace column pips, telemetry cells, and wireless battery pill.
//! - Wireless peripheral battery severity thresholds, tooltips, and single-language copy purity.
//! - Tactile workspace scroll direction resolution (`BOTH_AXES | DISCRETE`) and volume scroll
//!   clamping within `[0..=100]` (normal) and `[0..=150]` (overamp), plus controller attachment
//!   verification (confirming telemetry cells intentionally remain scroll-free).

use std::path::PathBuf;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{DockEdge, PerfMode, RailStyle, UiLocale};
use niridesk_sys::{
    CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    NetworkTelemetry, NiriWindow, NiriWindowLayout, NiriWorkspace, StateStore,
    SystemTelemetrySnapshot, UserDesktopState, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};
use tokio::sync::mpsc;

use super::islands::compute_max_visible_app_groups;
use super::status_pills::{
    WirelessPillSeverity, compute_activity_capsule_sig, format_focus_timer_rail_tooltip,
    resolve_brightness_scroll_step, resolve_volume_scroll_step, summarize_rail_wireless_battery,
};
use super::workspaces::{count_workspace_windows, resolve_workspace_scroll_dir};
use super::{RailCellDims, SpatialRailSurface};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::quick_deck::focus_timer::{FocusTimerRailBadge, FocusTimerSection};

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
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailScrollUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.audio_volume_percent = 95;
        model.audio.overamp_enabled = true;

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let rail = SpatialRailSurface::new(&app, &model, ui_tx);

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
            gtk4::EventControllerScrollFlags::VERTICAL | gtk4::EventControllerScrollFlags::DISCRETE,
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
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailEdgeUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.recording_active = true;
        model.recording_elapsed_ms = 75_000;
        model.snapshot.unread_notifications = 12;

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx);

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

                // Telemetry cells stay within compact `44px` horizontal rail budget (`<= 34px` for 2-line Instrument Strip + pod/rail chrome).
                let (_req_w, req_h) = rail.telemetry.cells[0].btn.size_request();
                if expect_horiz {
                    assert!(req_h <= 34 && req_h + 14 <= i32::from(rail_w));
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
        summarize_rail_wireless_battery(std::slice::from_ref(&perm_mouse), UiLocale::ZhCn).unwrap();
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
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailWirelessUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx);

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
        assert!(rail.controls.wireless_batt_btn.has_css_class("destructive"));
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

#[test]
fn floating_island_app_budget_scales_safely_from_720p_to_4k() {
    // 720p vertical rail (720px height): still guarantees >= 1 visible app without overlapping center.
    let cap_720 = compute_max_visible_app_groups(720, 8, 180, 10, 84, 40);
    assert!((1..=4).contains(&cap_720));

    // 1080p vertical rail: comfortable multi-app capacity.
    let cap_1080 = compute_max_visible_app_groups(1080, 8, 180, 10, 84, 40);
    assert!(cap_1080 >= cap_720);
    assert!((4..=8).contains(&cap_1080));

    // 1440p / 4K logical spans scale up cleanly and cap at 12.
    let cap_1440 = compute_max_visible_app_groups(1440, 8, 180, 10, 84, 40);
    let cap_4k_horiz = compute_max_visible_app_groups(3840, 8, 180, 10, 84, 40);
    assert!(cap_1440 >= cap_1080);
    assert_eq!(cap_4k_horiz, 12);
}

#[test]
fn multi_island_live_reparenting_empty_ws_dots_and_telemetry_micro_meters() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.RailIslandsUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.niri.connected = true;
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
        model.niri.windows.insert(
            10,
            NiriWindow {
                id: 10,
                title: Some("Terminal".into()),
                app_id: Some("Alacritty".into()),
                pid: Some(1234),
                workspace_id: Some(1),
                is_focused: true,
                is_floating: false,
                is_urgent: false,
                layout: NiriWindowLayout::default(),
                focus_timestamp: None,
            },
        );

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx);

        // Default is `FloatingIslands` with active apps & telemetry visible.
        assert_eq!(rail.rail_style(), RailStyle::FloatingIslands);
        assert!(rail.island_should_be_visible("niridesk-rail"));
        assert!(rail.island_should_be_visible("niridesk-rail-apps"));
        assert!(rail.island_should_be_visible("niridesk-rail-center"));
        assert!(rail.island_should_be_visible("niridesk-rail-telemetry"));
        assert!(rail.island_should_be_visible("niridesk-rail-end"));
        assert!(rail.widget_count() > 20);

        // Workspace 2 is empty & inactive -> collapses into compact `.nd-rail-workspace.empty` dot!
        let ws1 = rail
            .workspaces
            .workspaces_box
            .first_child()
            .expect("ws1")
            .downcast::<gtk4::Button>()
            .unwrap();
        let ws2 = ws1
            .next_sibling()
            .expect("ws2")
            .downcast::<gtk4::Button>()
            .unwrap();
        assert!(ws1.has_css_class("active"));
        assert!(!ws1.has_css_class("empty"));
        assert!(ws2.has_css_class("empty"));

        // Removing all windows collapses `apps_window` cleanly to 0px / hidden.
        model.niri.windows.clear();
        rail.sync_from_model(&model);
        assert!(!rail.island_should_be_visible("niridesk-rail-apps"));

        // Disabling `rail_show_telemetry` with no SNI tray collapses `telemetry_window` cleanly.
        model.snapshot.rail_show_telemetry = false;
        rail.sync_from_model(&model);
        assert!(!rail.island_should_be_visible("niridesk-rail-telemetry"));

        // Live reparenting to `UnifiedSpine` and back to `FloatingIslands` across edges preserves
        // every section without duplicate parenting or panics.
        model.snapshot.rail_show_telemetry = true;
        model.snapshot.rail_style = RailStyle::UnifiedSpine;
        rail.apply_geometry_and_edge(&model, false);
        rail.sync_from_model(&model);
        assert_eq!(rail.rail_style(), RailStyle::UnifiedSpine);
        assert!(rail.island_should_be_visible("niridesk-rail"));
        assert!(!rail.island_should_be_visible("niridesk-rail-center"));
        assert!(rail.widget_count() > 20);

        model.snapshot.rail_style = RailStyle::FloatingIslands;
        model.snapshot.rail_edge = DockEdge::Bottom;
        rail.apply_geometry_and_edge(&model, false);
        rail.sync_from_model(&model);
        assert_eq!(rail.rail_style(), RailStyle::FloatingIslands);
        assert!(rail.has_edge_class(DockEdge::Bottom));
        assert!(rail.is_inline_clock_visible());
        assert!(rail.island_should_be_visible("niridesk-rail-telemetry"));

        // Verify Instrument Strip telemetry cells update cleanly without false-alarming on
        // healthy high CPU/GPU utilization, while signaling memory pressure & thermal danger.
        model.telemetry = Some(SystemTelemetrySnapshot {
            cpu: CpuTelemetry {
                usage_percent: 91.5,
                per_core_percent: vec![91.5; 4],
                cur_freq_mhz: 4800,
                min_freq_mhz: 800,
                max_freq_mhz: 5400,
                scaling_driver: "intel_pstate".into(),
                scaling_governor: "performance".into(),
                epp: None,
                available_epp: Vec::new(),
                package_temp_c: Some(74.0),
            },
            memory: MemoryTelemetry {
                total_bytes: 32 * 1024 * 1024 * 1024,
                available_bytes: 6 * 1024 * 1024 * 1024,
                used_bytes: 26 * 1024 * 1024 * 1024,
                usage_percent: 81.2,
                swap_total_bytes: 0,
                swap_free_bytes: 0,
                swap_used_bytes: 0,
                swap_usage_percent: 0.0,
            },
            disks: Vec::new(),
            nvme_temps: Vec::new(),
            gpus: vec![GpuTelemetry {
                info: GpuDeviceInfo {
                    card_name: "card1".into(),
                    sysfs_card_path: PathBuf::from("/sys/class/drm/card1"),
                    sysfs_device_path: PathBuf::from("/sys/class/drm/card1/device"),
                    render_node: None,
                    pci_bdf: "0000:00:02.0".into(),
                    vendor_id: "0x8086".into(),
                    device_id: "0xe20b".into(),
                    driver: "xe".into(),
                    model_name: "Test GPU".into(),
                    has_connected_display: true,
                },
                runtime_suspended: false,
                busy_percent: 84.0,
                engines: GpuEngineUtilization::default(),
                vram_total_bytes: 12 * 1024 * 1024 * 1024,
                vram_used_bytes: 6 * 1024 * 1024 * 1024,
                sysmem_used_bytes: 0,
                act_freq_mhz: 2600,
                cur_freq_mhz: 2600,
                max_freq_mhz: 2850,
                power_profile: None,
                power_watts: Some(120.0),
                power_cap_watts: Some(190.0),
                pkg_temp_c: Some(68.0),
                vram_temp_c: Some(70.0),
                fan_rpm: Some(1800),
            }],
            network: NetworkTelemetry {
                interface: Some("eth0".into()),
                ipv4: Some("10.0.0.2".into()),
                rx_bytes_per_sec: 12_500_000,
                tx_bytes_per_sec: 512_000,
            },
        });
        rail.sync_telemetry(&model);
        // 91.5% CPU @ 74C and 84% GPU @ 68C are healthy loads -> NO sev-warn/sev-hot!
        assert!(!rail.telemetry.cells[0].btn.has_css_class("sev-warn"));
        assert!(!rail.telemetry.cells[0].btn.has_css_class("sev-hot"));
        assert!(!rail.telemetry.cells[1].btn.has_css_class("sev-warn"));
        // 81.2% MEM -> sev-warn!
        assert!(rail.telemetry.cells[2].btn.has_css_class("sev-warn"));
        assert_eq!(
            rail.telemetry.cells[2].sub_label.as_ref().unwrap().text(),
            "26G"
        );

        // Thermal danger (CPU 93C, MEM 94%) triggers sev-hot!
        if let Some(ref mut t) = model.telemetry {
            t.cpu.package_temp_c = Some(93.0);
            t.memory.usage_percent = 94.0;
        }
        rail.sync_telemetry(&model);
        assert!(rail.telemetry.cells[0].btn.has_css_class("sev-hot"));
        assert!(rail.telemetry.cells[2].btn.has_css_class("sev-hot"));
    });
}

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
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::StepBrightness(-5))));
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
            tooltip: "127.0.0.1:11434 · UP".into(),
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
