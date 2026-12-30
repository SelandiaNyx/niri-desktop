//! Spatial Rail tests covering wireless peripheral battery pill thresholds/copy/reflow,
//! floating-island app budget scaling, and live `FloatingIslands <-> UnifiedSpine` reparenting.

use std::path::PathBuf;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::{
    CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    NetworkTelemetry, NiriWindow, NiriWindowLayout, NiriWorkspace, StateStore,
    SystemTelemetrySnapshot, UserDesktopState, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};
use tokio::sync::mpsc;

use crate::state::ShellModel;
use crate::surfaces::rail::islands::compute_max_visible_app_groups;
use crate::surfaces::rail::status_pills::{WirelessPillSeverity, summarize_rail_wireless_battery};
use crate::surfaces::rail::{RailCellDims, SpatialRailSurface};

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
        level: None,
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
        level: None,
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
        level: None,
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
        level: None,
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

    let coarse = WirelessBatteryDevice {
        name: "HID".into(), level: Some(niridesk_sys::WirelessBatteryLevel::Critical),
        percent: None, ..charging_mouse.clone()
    };
    let coarse_summary = summarize_rail_wireless_battery(std::slice::from_ref(&coarse), UiLocale::EnUs).unwrap();
    assert_eq!(coarse_summary.label_text, "Critical");
    assert_eq!(coarse_summary.severity, WirelessPillSeverity::Critical);
    assert!(!coarse_summary.tooltip.contains('%'));

    let perm_zh =
        summarize_rail_wireless_battery(std::slice::from_ref(&perm_mouse), UiLocale::ZhCn).unwrap();
    assert_eq!(perm_zh.label_text, "!");
    assert_eq!(perm_zh.severity, WirelessPillSeverity::PermissionNeeded);
    assert!(
        perm_zh
            .tooltip
            .contains("当前会话无法读取（右键查看详情）")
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
                level: None,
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
                runtime_suspended: Some(false),
                busy_percent: Some(84.0),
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
