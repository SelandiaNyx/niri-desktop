//! Full optical rail snapshot type [`StageRailState`], its `Default` baseline, and icon lookup.
//!
//! # Responsibilities
//! - Defines [`StageRailState`] pushed from `niridesk-shell` to `niridesk-stage`.
//! - Provides serde default helpers, `Default`, and `ui_icon_hash`.
//!
//! # Non-Responsibilities
//! - Does NOT sanitize or bound untrusted wire values; see `sanitize.rs`.
//! - Does NOT describe individual list entry structs (`items.rs`) or actions (`action.rs`).
//!
//! # Safety & Invariants
//! - Every field carries `#[serde(default)]` so older or partial NDJSON payloads decode cleanly.

use serde::{Deserialize, Serialize};

use super::super::types::default_true;
use super::{
    CANONICAL_STAGE_END_CONTROLS, StageRailApp, StageRailCapsule, StageRailTrayItem,
    StageRailUiIcon, StageRailWorkspace, default_dock_edge, default_rail_style,
};

fn default_end_controls_order() -> Vec<String> {
    CANONICAL_STAGE_END_CONTROLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_locale() -> String {
    "zh_CN".to_string()
}

fn default_perf_mode() -> String {
    "balanced".to_string()
}

/// Complete sanitized rail state snapshot pushed from `niridesk-shell` to `niridesk-stage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailState {
    #[serde(default = "default_true")]
    pub rail_visible: bool,
    #[serde(default = "default_rail_style")]
    pub rail_style: String,
    #[serde(default = "default_dock_edge")]
    pub dock_edge: String,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default)]
    pub workspaces: Vec<StageRailWorkspace>,
    #[serde(default)]
    pub apps: Vec<StageRailApp>,
    #[serde(default)]
    pub clock_primary: String,
    #[serde(default)]
    pub clock_secondary: Option<String>,
    #[serde(default)]
    pub recording_active: bool,
    #[serde(default)]
    pub recording_label: Option<String>,
    #[serde(default)]
    pub focus_timer_label: Option<String>,
    /// `true` whenever any eligible MPRIS media player exists (Playing, Paused, or Stopped).
    #[serde(default)]
    pub media_present: bool,
    #[serde(default)]
    pub media_playing: bool,
    #[serde(default)]
    pub media_label: Option<String>,
    /// Normalized playback progress in permille (`0..=1000`, quantized to 1% steps for Idle 0 FPS).
    #[serde(default)]
    pub media_progress_permille: Option<u16>,
    /// `true` while the expanded Dynamic Island overlay (`niridesk-island`) is open.
    #[serde(default)]
    pub media_island_open: bool,
    #[serde(default = "default_true")]
    pub show_telemetry: bool,
    #[serde(default)]
    pub cpu_pct: u8,
    #[serde(default)]
    pub cpu_temp_c: Option<i16>,
    #[serde(default)]
    pub gpu_pct: u8,
    /// Keep the legacy numeric field for old readers. Old producers did
    /// not carry this flag, so an explicit 0 from one remains a real 0%.
    #[serde(default = "default_true")]
    pub gpu_busy_available: bool,
    #[serde(default)]
    pub gpu_temp_c: Option<i16>,
    #[serde(default)]
    pub mem_pct: u8,
    #[serde(default)]
    pub mem_temp_c: Option<i16>,
    #[serde(default)]
    pub net_pct: u8,
    #[serde(default)]
    pub mem_used_label: Option<String>,
    #[serde(default)]
    pub net_label: Option<String>,
    #[serde(default)]
    pub net_rx_label: Option<String>,
    #[serde(default)]
    pub net_tx_label: Option<String>,
    #[serde(default)]
    pub net_rx_active: bool,
    #[serde(default)]
    pub net_tx_active: bool,
    #[serde(default)]
    pub tray_items: Vec<StageRailTrayItem>,
    #[serde(default)]
    pub tray_total_count: u16,
    #[serde(default)]
    pub volume_pct: u8,
    #[serde(default)]
    pub volume_muted: bool,
    #[serde(default)]
    pub mic_muted: bool,
    #[serde(default)]
    pub net_connected: bool,
    #[serde(default)]
    pub net_wifi: bool,
    #[serde(default)]
    pub bt_enabled: bool,
    #[serde(default)]
    pub bt_connected: bool,
    #[serde(default)]
    pub idle_inhibited: bool,
    #[serde(default)]
    pub brightness_pct: Option<u8>,
    #[serde(default)]
    pub wireless_battery_pct: Option<u8>,
    #[serde(default)]
    pub unread_notifications: u16,
    #[serde(default)]
    pub dnd_enabled: bool,
    #[serde(default = "default_perf_mode")]
    pub perf_mode: String,
    #[serde(default)]
    pub active_cast_count: u8,
    #[serde(default)]
    pub active_cast_dynamic: bool,
    #[serde(default)]
    pub active_cast_label: Option<String>,
    #[serde(default)]
    pub ui_icons: Vec<StageRailUiIcon>,
    #[serde(default = "default_true")]
    pub show_workspaces: bool,
    #[serde(default = "default_true")]
    pub show_running_apps: bool,
    #[serde(default = "default_true")]
    pub show_media_capsule: bool,
    #[serde(default = "default_true")]
    pub show_activity_dots: bool,
    #[serde(default = "default_true")]
    pub show_tray: bool,
    #[serde(default = "default_true")]
    pub show_wireless_battery: bool,
    #[serde(default = "default_true")]
    pub show_perf_button: bool,
    #[serde(default = "default_true")]
    pub show_ai_button: bool,
    #[serde(default = "default_end_controls_order")]
    pub end_controls_order: Vec<String>,
    #[serde(default)]
    pub custom_capsules: Vec<StageRailCapsule>,
}

impl Default for StageRailState {
    fn default() -> Self {
        Self {
            rail_visible: true,
            rail_style: default_rail_style(),
            dock_edge: default_dock_edge(),
            locale: default_locale(),
            workspaces: vec![StageRailWorkspace {
                id: 1,
                idx: 1,
                name: None,
                active: true,
                occupied: false,
                column_count: 0,
            }],
            apps: Vec::new(),
            clock_primary: "00:00".to_string(),
            clock_secondary: None,
            recording_active: false,
            recording_label: None,
            focus_timer_label: None,
            media_present: false,
            media_playing: false,
            media_label: None,
            media_progress_permille: None,
            media_island_open: false,
            show_telemetry: true,
            cpu_pct: 0,
            cpu_temp_c: None,
            gpu_pct: 0,
            // Before the first Shell snapshot there is no usage sample.
            gpu_busy_available: false,
            gpu_temp_c: None,
            mem_pct: 0,
            mem_temp_c: None,
            net_pct: 0,
            mem_used_label: None,
            net_label: None,
            net_rx_label: None,
            net_tx_label: None,
            net_rx_active: false,
            net_tx_active: false,
            tray_items: Vec::new(),
            tray_total_count: 0,
            volume_pct: 50,
            volume_muted: false,
            mic_muted: false,
            net_connected: true,
            net_wifi: false,
            bt_enabled: false,
            bt_connected: false,
            idle_inhibited: false,
            brightness_pct: None,
            wireless_battery_pct: None,
            unread_notifications: 0,
            dnd_enabled: false,
            perf_mode: default_perf_mode(),
            active_cast_count: 0,
            active_cast_dynamic: false,
            active_cast_label: None,
            ui_icons: Vec::new(),
            show_workspaces: true,
            show_running_apps: true,
            show_media_capsule: true,
            show_activity_dots: true,
            show_tray: true,
            show_wireless_battery: true,
            show_perf_button: true,
            show_ai_button: true,
            end_controls_order: default_end_controls_order(),
            custom_capsules: Vec::new(),
        }
    }
}

impl StageRailState {
    /// Look up the themed HiDPI icon hash for a named symbolic/brand slot (e.g. `"brand"`, `"vol"`).
    pub fn ui_icon_hash(&self, slot: &str) -> Option<u64> {
        self.ui_icons
            .iter()
            .find(|ic| ic.slot == slot && ic.icon_hash != 0)
            .map(|ic| ic.icon_hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_availability_is_additive_for_both_json_directions() {
        #[derive(Deserialize)]
        struct LegacyReading {
            gpu_pct: u8,
            gpu_temp_c: Option<i16>,
        }
        assert!(!StageRailState::default().gpu_busy_available);
        for usage in [0, 47] {
            let mut old = serde_json::to_value(StageRailState {
                gpu_pct: usage,
                ..StageRailState::default()
            })
            .unwrap();
            old.as_object_mut().unwrap().remove("gpu_busy_available");
            let decoded = serde_json::from_value::<StageRailState>(old)
                .unwrap()
                .sanitized();
            assert!(decoded.gpu_busy_available);
            assert_eq!(decoded.gpu_pct, usage);
        }
        let new = StageRailState {
            gpu_pct: 95,
            gpu_busy_available: false,
            gpu_temp_c: Some(50),
            ..StageRailState::default()
        }
        .sanitized();
        let json = serde_json::to_string(&new).unwrap();
        let old = serde_json::from_str::<LegacyReading>(&json).unwrap();
        assert_eq!((old.gpu_pct, old.gpu_temp_c), (0, Some(50)));
        let restored = serde_json::from_str::<StageRailState>(&json).unwrap();
        assert!(!restored.gpu_busy_available);
        assert_eq!(restored.gpu_temp_c, Some(50));
    }
}
