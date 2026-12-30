//! Defensive bounds clamping and label sanitization for [`StageRailState`].
//!
//! # Responsibilities
//! - Implements [`StageRailState::sanitized`], bounding list cardinalities, string lengths,
//!   numeric percentages, temperatures, and canonical end-control slot ordering.
//!
//! # Non-Responsibilities
//! - Does NOT alter wire struct definitions (`state.rs`, `items.rs`) or perform IPC I/O.
//!
//! # Safety & Invariants
//! - Delegates every label to `stage::types::sanitize_label` so Bidi/control stripping and
//!   whitespace-first collapsing stay unified across the IPC boundary.

use super::super::types::sanitize_label;
use super::{
    CANONICAL_STAGE_END_CONTROLS, MAX_STAGE_END_CONTROL_SLOTS, MAX_STAGE_RAIL_APPS,
    MAX_STAGE_RAIL_CAPSULES, MAX_STAGE_RAIL_TRAY_ITEMS, MAX_STAGE_RAIL_UI_ICONS,
    MAX_STAGE_RAIL_WORKSPACES, StageRailApp, StageRailCapsule, StageRailState, StageRailTrayItem,
    StageRailUiIcon, StageRailWorkspace,
};

impl StageRailState {
    /// Return a defensive copy bounding list sizes, string lengths, and numeric percentages.
    pub fn sanitized(&self) -> Self {
        let rail_style = match self.rail_style.trim().to_ascii_lowercase().as_str() {
            "unified_spine" | "unified-spine" | "spine" => "unified_spine".to_string(),
            _ => "floating_islands".to_string(),
        };
        let dock_edge = match self.dock_edge.trim().to_ascii_lowercase().as_str() {
            "right" => "right".to_string(),
            "top" => "top".to_string(),
            "bottom" => "bottom".to_string(),
            _ => "left".to_string(),
        };
        let locale = match self.locale.trim() {
            "en_US" | "en" | "en-US" => "en_US".to_string(),
            _ => "zh_CN".to_string(),
        };
        let perf_mode = match self.perf_mode.trim().to_ascii_lowercase().as_str() {
            "power_saver" | "powersaver" | "power-saver" => "power_saver".to_string(),
            "eco" => "eco".to_string(),
            "performance" => "performance".to_string(),
            "gaming" => "gaming".to_string(),
            _ => "balanced".to_string(),
        };

        let workspaces = self
            .workspaces
            .iter()
            .take(MAX_STAGE_RAIL_WORKSPACES)
            .map(|ws| StageRailWorkspace {
                id: ws.id,
                idx: ws.idx.clamp(1, 99),
                name: ws
                    .name
                    .as_deref()
                    .map(|n| sanitize_label(n, 24))
                    .filter(|s| !s.is_empty()),
                active: ws.active,
                occupied: ws.occupied,
                column_count: ws.column_count.min(12),
            })
            .collect();

        let apps = self
            .apps
            .iter()
            .take(MAX_STAGE_RAIL_APPS)
            .map(|app| StageRailApp {
                window_id: app.window_id,
                app_id: sanitize_label(&app.app_id, 64),
                title: sanitize_label(&app.title, 64),
                label: sanitize_label(&app.label, 4),
                focused: app.focused,
                window_count: app.window_count.clamp(1, 12),
                icon_hash: app.icon_hash.filter(|&h| h != 0),
            })
            .collect();

        let tray_items = self
            .tray_items
            .iter()
            .take(MAX_STAGE_RAIL_TRAY_ITEMS)
            .filter_map(|t| {
                let item_id = sanitize_label(&t.item_id, 128);
                if item_id.is_empty() {
                    return None;
                }
                Some(StageRailTrayItem {
                    item_id,
                    label: sanitize_label(&t.label, 48),
                    has_menu: t.has_menu,
                    icon_hash: t.icon_hash,
                })
            })
            .collect();

        let ui_icons = self
            .ui_icons
            .iter()
            .take(MAX_STAGE_RAIL_UI_ICONS)
            .filter_map(|ic| {
                if ic.icon_hash == 0 {
                    return None;
                }
                let slot = sanitize_label(&ic.slot, 24);
                if slot.is_empty() {
                    return None;
                }
                Some(StageRailUiIcon {
                    slot,
                    icon_hash: ic.icon_hash,
                })
            })
            .collect();

        let mut end_controls_order: Vec<String> = Vec::with_capacity(MAX_STAGE_END_CONTROL_SLOTS);
        for raw in &self.end_controls_order {
            if end_controls_order.len() == MAX_STAGE_END_CONTROL_SLOTS {
                break;
            }
            let trimmed = raw.trim();
            if trimmed.len() > 16 {
                continue;
            }
            let norm = trimmed.to_ascii_lowercase();
            if CANONICAL_STAGE_END_CONTROLS.contains(&norm.as_str())
                && !end_controls_order.iter().any(|s| s == &norm)
            {
                end_controls_order.push(norm);
            }
        }
        for canonical in CANONICAL_STAGE_END_CONTROLS {
            if !end_controls_order.iter().any(|s| s == canonical) {
                end_controls_order.push(canonical.to_string());
            }
        }

        let custom_capsules = self
            .custom_capsules
            .iter()
            .take(MAX_STAGE_RAIL_CAPSULES)
            .filter_map(|cap| {
                let id = sanitize_label(&cap.id, 24);
                let text = sanitize_label(&cap.text, 16);
                if id.is_empty() || text.is_empty() {
                    None
                } else {
                    Some(StageRailCapsule {
                        id,
                        text,
                        active: cap.active,
                        warn: cap.warn,
                    })
                }
            })
            .collect();

        Self {
            rail_visible: self.rail_visible,
            rail_style,
            dock_edge,
            locale,
            workspaces,
            apps,
            clock_primary: sanitize_label(&self.clock_primary, 16),
            clock_secondary: self
                .clock_secondary
                .as_deref()
                .map(|s| sanitize_label(s, 24))
                .filter(|s| !s.is_empty()),
            recording_active: self.recording_active,
            recording_label: self
                .recording_label
                .as_deref()
                .map(|s| sanitize_label(s, 16))
                .filter(|s| !s.is_empty()),
            focus_timer_label: self
                .focus_timer_label
                .as_deref()
                .map(|s| sanitize_label(s, 20))
                .filter(|s| !s.is_empty()),
            media_present: self.media_present || self.media_playing,
            media_playing: self.media_playing,
            media_label: self
                .media_label
                .as_deref()
                .map(|s| sanitize_label(s, 32))
                .filter(|s| !s.is_empty()),
            media_progress_permille: self.media_progress_permille.map(|v| v.min(1000)),
            media_island_open: self.media_island_open,
            show_telemetry: self.show_telemetry,
            cpu_pct: self.cpu_pct.min(100),
            cpu_temp_c: self.cpu_temp_c.map(|t| t.clamp(-40, 150)),
            gpu_pct: if self.gpu_busy_available {
                self.gpu_pct.min(100)
            } else {
                0
            },
            gpu_busy_available: self.gpu_busy_available,
            gpu_temp_c: self.gpu_temp_c.map(|t| t.clamp(-40, 150)),
            mem_pct: self.mem_pct.min(100),
            mem_temp_c: self.mem_temp_c.map(|t| t.clamp(-40, 150)),
            net_pct: self.net_pct.min(100),
            mem_used_label: self
                .mem_used_label
                .as_deref()
                .map(|s| sanitize_label(s, 8))
                .filter(|s| !s.is_empty()),
            net_label: self
                .net_label
                .as_deref()
                .map(|s| sanitize_label(s, 12))
                .filter(|s| !s.is_empty()),
            net_rx_label: self
                .net_rx_label
                .as_deref()
                .map(|s| sanitize_label(s, 12))
                .filter(|s| !s.is_empty()),
            net_tx_label: self
                .net_tx_label
                .as_deref()
                .map(|s| sanitize_label(s, 12))
                .filter(|s| !s.is_empty()),
            net_rx_active: self.net_rx_active,
            net_tx_active: self.net_tx_active,
            tray_items,
            tray_total_count: self.tray_total_count.min(999),
            volume_pct: self.volume_pct.min(150),
            volume_muted: self.volume_muted,
            mic_muted: self.mic_muted,
            net_connected: self.net_connected,
            net_wifi: self.net_wifi,
            bt_enabled: self.bt_enabled,
            bt_connected: self.bt_connected,
            idle_inhibited: self.idle_inhibited,
            brightness_pct: self.brightness_pct.map(|v| v.min(100)),
            wireless_battery_pct: self.wireless_battery_pct.map(|v| v.min(100)),
            unread_notifications: self.unread_notifications.min(999),
            dnd_enabled: self.dnd_enabled,
            perf_mode,
            active_cast_count: self.active_cast_count.min(99),
            active_cast_dynamic: self.active_cast_dynamic && self.active_cast_count > 0,
            active_cast_label: self
                .active_cast_label
                .as_deref()
                .map(|s| sanitize_label(s, 16))
                .filter(|s| !s.is_empty()),
            ui_icons,
            show_workspaces: self.show_workspaces,
            show_running_apps: self.show_running_apps,
            show_media_capsule: self.show_media_capsule,
            show_activity_dots: self.show_activity_dots,
            show_tray: self.show_tray,
            show_wireless_battery: self.show_wireless_battery,
            show_perf_button: self.show_perf_button,
            show_ai_button: self.show_ai_button,
            end_controls_order,
            custom_capsules,
        }
    }
}
