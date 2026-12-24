//! Optical rail state snapshot types, declarative capsule descriptors, and interactive
//! [`StageRailAction`] events exchanged with `niridesk-stage --role full`.

use serde::{Deserialize, Serialize};

use super::types::{default_true, sanitize_label};

/// Maximum number of workspaces synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_WORKSPACES: usize = 12;

/// Maximum number of running application pills synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_APPS: usize = 8;

/// Maximum number of visible SNI tray icons synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_TRAY_ITEMS: usize = 8;

/// Maximum number of symbolic/brand UI icon slots synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_UI_ICONS: usize = 20;

/// Maximum number of declarative custom status capsules synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_CAPSULES: usize = 4;

/// Maximum number of reorderable end-zone control slots synced onto the Stage optical rail.
pub const MAX_STAGE_END_CONTROL_SLOTS: usize = 6;

/// Canonical ordering of the six reorderable end-zone control slots.
pub const CANONICAL_STAGE_END_CONTROLS: [&str; MAX_STAGE_END_CONTROL_SLOTS] =
    ["vol", "net", "bt", "batt", "perf", "notif"];

fn default_end_controls_order() -> Vec<String> {
    CANONICAL_STAGE_END_CONTROLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_one_u8() -> u8 {
    1
}

pub(super) fn default_rail_style() -> String {
    "floating_islands".to_string()
}

pub(super) fn default_dock_edge() -> String {
    "left".to_string()
}

fn default_locale() -> String {
    "zh_CN".to_string()
}

fn default_perf_mode() -> String {
    "balanced".to_string()
}

/// Compact workspace descriptor synced into `niridesk-stage`'s optical rail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailWorkspace {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub idx: u8,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub occupied: bool,
    #[serde(default)]
    pub column_count: u8,
}

/// Compact running application pill descriptor synced into `niridesk-stage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailApp {
    #[serde(default)]
    pub window_id: u64,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub title: String,
    /// Short 1–2 character monogram or compact fallback label rendered inside the app pill.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub focused: bool,
    /// Number of live windows grouped under this `app_id` (rendered as `1..=4` indicator pips).
    #[serde(default = "default_one_u8")]
    pub window_count: u8,
    /// Optional content hash for hash-incremental HiDPI app icon lookup.
    #[serde(default)]
    pub icon_hash: Option<u64>,
}

/// Compact symbolic/brand UI icon slot synced into `niridesk-stage` via hash-incremental upload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailUiIcon {
    #[serde(default)]
    pub slot: String,
    #[serde(default)]
    pub icon_hash: u64,
}

/// Compact SNI system tray item descriptor synced into `niridesk-stage`.
///
/// Strictly carries metadata + `icon_hash` (never raw pixel arrays) so routine `SyncRailState`
/// frames stay sub-2 KiB; Stage emits `StageEvent::NeedTrayIcon` only on texture cache miss
/// or output scale change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailTrayItem {
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub has_menu: bool,
    #[serde(default)]
    pub icon_hash: u64,
}

/// Compact declarative custom status capsule synced into `niridesk-stage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRailCapsule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub warn: bool,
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
            .filter(|t| !t.item_id.is_empty())
            .map(|t| StageRailTrayItem {
                item_id: sanitize_label(&t.item_id, 128),
                label: sanitize_label(&t.label, 48),
                has_menu: t.has_menu,
                icon_hash: t.icon_hash,
            })
            .collect();

        let ui_icons = self
            .ui_icons
            .iter()
            .take(MAX_STAGE_RAIL_UI_ICONS)
            .filter(|ic| !ic.slot.is_empty() && ic.icon_hash != 0)
            .map(|ic| StageRailUiIcon {
                slot: sanitize_label(&ic.slot, 24),
                icon_hash: ic.icon_hash,
            })
            .collect();

        let mut end_controls_order: Vec<String> = Vec::with_capacity(MAX_STAGE_END_CONTROL_SLOTS);
        for raw in &self.end_controls_order {
            let norm = raw.trim().to_ascii_lowercase();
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
            gpu_pct: self.gpu_pct.min(100),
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

/// Interactive rail event forwarded from `niridesk-stage` back to `niridesk-shell` for execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StageRailAction {
    OpenLauncher,
    OpenStudioAppearance,
    BarToggle,
    FocusWorkspace {
        idx: u8,
    },
    StepWorkspace {
        delta: i8,
    },
    FocusWindow {
        window_id: u64,
    },
    CloseWindow {
        window_id: u64,
    },
    ToggleClockDrawer,
    ToggleRecording,
    OpenCastMenu,
    ToggleOverview,
    MediaPlayPause,
    ToggleMediaIsland,
    HoverMediaIsland {
        entered: bool,
    },
    OpenQuickDeck,
    OpenQuickDeckSection {
        section: String,
    },
    OpenNotifications,
    ToggleDnd,
    OpenAiDrawer,
    OpenPowerMenu,
    OpenStudioCard {
        tab: String,
        card_id: String,
    },
    StepVolume {
        delta_pct: i8,
    },
    StepBrightness {
        delta_pct: i8,
    },
    ToggleMute,
    CyclePerfMode,
    HoverTargetChanged {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        anchor_x: i32,
        #[serde(default)]
        anchor_y: i32,
    },
    ActivateTrayItem {
        item_id: String,
        x: i32,
        y: i32,
    },
    ContextMenuTrayItem {
        item_id: String,
        x: i32,
        y: i32,
    },
}
