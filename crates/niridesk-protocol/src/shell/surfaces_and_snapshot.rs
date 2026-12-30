//! Media commands, Micro-OSD payloads, shell surface descriptors, Chaos Monkey probe schema,
//! and instantaneous `ShellStateSnapshot`.

use serde::{Deserialize, Serialize};

use super::ui_enums::{DockEdge, PerfMode, RailStyle, StudioTab, UiLocale};

/// MPRIS media playback transport command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    Stop,
}

/// Non-focus-stealing Micro-OSD payload variants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdPayload {
    Volume {
        percent: u16,
        muted: bool,
        device_label: Option<String>,
    },
    MicMute {
        muted: bool,
    },
    Brightness {
        percent: u8,
        output_name: Option<String>,
    },
    PerformanceMode {
        mode: PerfMode,
        auto_enabled: bool,
    },
    IdleInhibit {
        active: bool,
    },
    DoNotDisturb {
        enabled: bool,
    },
    WallpaperChanged {
        path: String,
    },
    MediaPlayback {
        title: String,
        artist: String,
        playing: bool,
    },
    Custom {
        icon: String,
        label: String,
        progress: Option<f32>,
    },
}

/// Desired visibility transition for a shell surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceAction {
    #[default]
    Toggle,
    Open,
    Close,
}

/// Interactive or overlay surfaces hosted by the shell suite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellSurface {
    Launcher,
    Clipboard,
    QuickDeck,
    DynamicIsland,
    AiDrawer,
    Studio(Option<StudioTab>),
    Notifications,
    PowerMenu,
    Osd(OsdPayload),
}

impl ShellSurface {
    pub const fn namespace(&self) -> &'static str {
        match self {
            Self::Launcher | Self::Clipboard => "niridesk-omniray",
            Self::QuickDeck => "niridesk-deck",
            Self::DynamicIsland => "niridesk-island",
            Self::AiDrawer => "niridesk-ai",
            Self::Studio(_) => "niridesk-studio",
            Self::Notifications => "niridesk-notifications",
            Self::PowerMenu => "niridesk-power",
            Self::Osd(_) => "niridesk-osd",
        }
    }
}

/// Introspection & synthetic stress actions for automated Monkey Testing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonkeyAction {
    /// Inspect mapped surfaces, widget counts, dimensions, and focus state.
    InspectTree,
    /// Rapidly toggle a target surface `iterations` times inside the daemon loop.
    RapidSurfaceToggle {
        surface: ShellSurface,
        iterations: u32,
    },
    /// Inject a synthetic key event into a surface without external Wayland compositor privileges.
    SyntheticKey {
        surface: ShellSurface,
        keyval: u32,
        modifiers: u32,
    },
    /// Inject synthetic pointer motion/click/scroll into a surface.
    SyntheticPointer {
        surface: ShellSurface,
        x: f64,
        y: f64,
        button: Option<u32>,
        scroll_dy: Option<f64>,
    },
    /// Inject a burst of `count` synthetic notifications at `urgency` (0..=2).
    NotificationFlood { count: u32, urgency: u8 },
    /// Fuzz clipboard store with arbitrary UTF-8 or binary/image bytes.
    ClipboardInject { mime_type: String, payload: Vec<u8> },
    /// Trigger an atomic live theme hot-swap step.
    ThemeCycleStep { preset_id: String, dark: bool },
    /// Collect live RSS KiB, open FD count, frame timing, and warning counters.
    HealthMetrics,
    /// Read keyboard ownership for the real key gate. Append-only for the v1 wire format.
    KeyboardFocus,
    /// Read-only handshake. An unknown response cannot authorize stress.
    /// Appended so existing v1 operation indices remain stable.
    ProbeSession,
}

/// Structured telemetry returned by `DaemonRequest::MonkeyProbe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonkeyProbeReport {
    pub ok: bool,
    pub rss_kib: u64,
    pub open_fds: u32,
    pub mapped_surfaces: Vec<String>,
    pub widget_count: u32,
    pub last_dispatch_latency_us: u64,
    pub dropped_frames: u64,
    pub warnings: Vec<String>,
}

/// Complete instantaneous state snapshot of `niridesk-shell`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellStateSnapshot {
    pub daemon_pid: u32,
    pub uptime_ms: u64,
    pub rail_visible: bool,
    pub rail_edge: DockEdge,
    pub open_surfaces: Vec<String>,
    pub active_workspace_id: Option<u64>,
    pub focused_app_id: Option<String>,
    pub focused_title: Option<String>,
    pub perf_mode: PerfMode,
    pub perf_auto: bool,
    pub idle_inhibited: bool,
    pub dnd_enabled: bool,
    pub unread_notifications: u32,
    pub audio_volume_percent: u16,
    pub audio_muted: bool,
    pub mic_muted: bool,
    /// Last confirmed control level. Values above 100 mean unknown.
    pub brightness_percent: u8,
    pub active_theme_preset: String,
    pub dark_mode: bool,
    pub wallpaper_path: Option<String>,
    #[serde(default)]
    pub locale: UiLocale,
    #[serde(default)]
    pub recording_active: bool,
    #[serde(default)]
    pub tray_item_count: u32,
    #[serde(default)]
    pub running_window_count: u32,
    #[serde(default = "default_clock_sync_true")]
    pub clock_sync_system_tz: bool,
    #[serde(default)]
    pub clock_timezone: Option<String>,
    #[serde(default)]
    pub rail_style: RailStyle,
    #[serde(default = "default_clock_sync_true")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub active_cast_count: u32,
    #[serde(default)]
    pub active_cast_dynamic: bool,
    #[serde(default)]
    pub active_cast_summary: Option<String>,
    #[serde(default)]
    pub overview_open: bool,
}

const fn default_clock_sync_true() -> bool {
    true
}

impl Default for ShellStateSnapshot {
    fn default() -> Self {
        Self {
            daemon_pid: std::process::id(),
            uptime_ms: 0,
            rail_visible: true,
            rail_edge: DockEdge::Left,
            open_surfaces: Vec::new(),
            active_workspace_id: Some(1),
            focused_app_id: None,
            focused_title: None,
            perf_mode: PerfMode::Balanced,
            perf_auto: false,
            idle_inhibited: false,
            dnd_enabled: false,
            unread_notifications: 0,
            audio_volume_percent: 65,
            audio_muted: false,
            mic_muted: false,
            brightness_percent: u8::MAX,
            active_theme_preset: "niridesk_architectural".to_string(),
            dark_mode: true,
            wallpaper_path: None,
            locale: UiLocale::ZhCn,
            recording_active: false,
            tray_item_count: 0,
            running_window_count: 0,
            clock_sync_system_tz: true,
            clock_timezone: None,
            rail_style: RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            active_cast_count: 0,
            active_cast_dynamic: false,
            active_cast_summary: None,
            overview_open: false,
        }
    }
}
