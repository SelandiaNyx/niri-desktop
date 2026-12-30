//! Unit tests for the Stage optical rail 5-island layout.
//!
//! Splits coverage into two focused submodules:
//! - `geometry_and_edges`: 4-edge layout, exclusive zone, telemetry gauges, and severity colors.
//! - `capsules_and_hit_test`: cast pill, configurable modules/capsules, sanitization, and clamping.

use niridesk_protocol::stage::{
    StageRailApp, StageRailState, StageRailTrayItem, StageRailUiIcon, StageRailWorkspace,
};

mod capsules_and_hit_test;
mod geometry_and_edges;

fn sample_state(style: &str, edge: &str) -> StageRailState {
    StageRailState {
        rail_visible: true,
        rail_style: style.to_string(),
        dock_edge: edge.to_string(),
        locale: "zh_CN".to_string(),
        workspaces: vec![
            StageRailWorkspace {
                id: 1,
                idx: 1,
                name: None,
                active: true,
                occupied: true,
                column_count: 3,
            },
            StageRailWorkspace {
                id: 2,
                idx: 2,
                name: None,
                active: false,
                occupied: true,
                column_count: 1,
            },
            StageRailWorkspace {
                id: 3,
                idx: 3,
                name: None,
                active: false,
                occupied: false,
                column_count: 0,
            },
        ],
        apps: vec![StageRailApp {
            window_id: 77,
            app_id: "Alacritty".to_string(),
            title: "fish".to_string(),
            label: "AL".to_string(),
            focused: true,
            window_count: 2,
            icon_hash: Some(0x1111_2222),
        }],
        clock_primary: "12:34".to_string(),
        clock_secondary: Some("周日".to_string()),
        show_telemetry: true,
        cpu_pct: 32,
        cpu_temp_c: Some(54),
        gpu_pct: 18,
        gpu_busy_available: true,
        gpu_temp_c: Some(46),
        mem_pct: 45,
        mem_temp_c: Some(38),
        net_pct: 12,
        net_label: Some("1.2M".to_string()),
        net_rx_label: Some("1.2M".to_string()),
        net_tx_label: Some("240K".to_string()),
        tray_items: vec![
            StageRailTrayItem {
                item_id: ":1.10/StatusNotifierItem".to_string(),
                label: "Fcitx5".to_string(),
                has_menu: true,
                icon_hash: 0xAA01,
            },
            StageRailTrayItem {
                item_id: ":1.11/StatusNotifierItem".to_string(),
                label: "Steam".to_string(),
                has_menu: true,
                icon_hash: 0xAA02,
            },
        ],
        tray_total_count: 2,
        volume_pct: 75,
        wireless_battery_pct: Some(88),
        unread_notifications: 3,
        ui_icons: vec![
            StageRailUiIcon {
                slot: "brand".to_string(),
                icon_hash: 0xB001,
            },
            StageRailUiIcon {
                slot: "vol".to_string(),
                icon_hash: 0xB002,
            },
            StageRailUiIcon {
                slot: "net".to_string(),
                icon_hash: 0xB003,
            },
            StageRailUiIcon {
                slot: "bt".to_string(),
                icon_hash: 0xB004,
            },
            StageRailUiIcon {
                slot: "batt".to_string(),
                icon_hash: 0xB005,
            },
            StageRailUiIcon {
                slot: "perf".to_string(),
                icon_hash: 0xB006,
            },
            StageRailUiIcon {
                slot: "notif".to_string(),
                icon_hash: 0xB007,
            },
            StageRailUiIcon {
                slot: "ai".to_string(),
                icon_hash: 0xB008,
            },
            StageRailUiIcon {
                slot: "deck".to_string(),
                icon_hash: 0xB009,
            },
            StageRailUiIcon {
                slot: "telem_cpu".to_string(),
                icon_hash: 0xB00A,
            },
            StageRailUiIcon {
                slot: "telem_gpu".to_string(),
                icon_hash: 0xB00B,
            },
            StageRailUiIcon {
                slot: "telem_mem".to_string(),
                icon_hash: 0xB00C,
            },
        ],
        ..StageRailState::default()
    }
}
