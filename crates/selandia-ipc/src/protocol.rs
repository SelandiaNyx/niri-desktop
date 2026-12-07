use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Current binary/JSON wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;

/// Default Unix domain socket filename inside `$XDG_RUNTIME_DIR`.
pub const DEFAULT_SOCKET_NAME: &str = "selandia-shell.sock";

/// Resolve `$XDG_RUNTIME_DIR/selandia-shell.sock`, falling back to `/run/user/<uid>/selandia-shell.sock`.
pub fn default_socket_path() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join(DEFAULT_SOCKET_NAME);
    }
    // SAFETY: `getuid()` is thread-safe, infallible, and takes no pointers.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/run/user/{uid}")).join(DEFAULT_SOCKET_NAME)
}

/// Edge orientation of the docked Nyx Rail.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

/// The 6 consolidated domains of `selandia-studio` (`Mod+I`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StudioTab {
    VisualThemes,
    DisplayLayout,
    AudioStreams,
    NetworkBluetooth,
    PerformanceHardware,
    KeybindsConfig,
}

impl StudioTab {
    pub const ALL: [Self; 6] = [
        Self::VisualThemes,
        Self::DisplayLayout,
        Self::AudioStreams,
        Self::NetworkBluetooth,
        Self::PerformanceHardware,
        Self::KeybindsConfig,
    ];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::VisualThemes => "visual-themes",
            Self::DisplayLayout => "display-layout",
            Self::AudioStreams => "audio-streams",
            Self::NetworkBluetooth => "network-bluetooth",
            Self::PerformanceHardware => "performance-hardware",
            Self::KeybindsConfig => "keybinds-config",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "visual" | "themes" | "visual-themes" | "appearance" => Some(Self::VisualThemes),
            "display" | "layout" | "display-layout" => Some(Self::DisplayLayout),
            "audio" | "streams" | "audio-streams" => Some(Self::AudioStreams),
            "network" | "bluetooth" | "network-bluetooth" => Some(Self::NetworkBluetooth),
            "performance" | "hardware" | "performance-hardware" | "perf" => {
                Some(Self::PerformanceHardware)
            }
            "keybinds" | "config" | "snapshots" | "keybinds-config" => Some(Self::KeybindsConfig),
            _ => None,
        }
    }
}

/// 4-stage hardware performance profile orchestrated across PPD, Niri VRR, PipeWire quantum, and DND.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerfMode {
    Eco,
    #[default]
    Balanced,
    Performance,
    Gaming,
}

impl PerfMode {
    pub const ALL: [Self; 4] = [Self::Eco, Self::Balanced, Self::Performance, Self::Gaming];

    pub const fn next(self) -> Self {
        match self {
            Self::Eco => Self::Balanced,
            Self::Balanced => Self::Performance,
            Self::Performance => Self::Gaming,
            Self::Gaming => Self::Eco,
        }
    }

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Eco => "eco",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::Gaming => "gaming",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "eco" | "power-saver" | "powersaver" => Some(Self::Eco),
            "balanced" | "bal" => Some(Self::Balanced),
            "performance" | "perf" => Some(Self::Performance),
            "gaming" | "game" => Some(Self::Gaming),
            _ => None,
        }
    }

    pub const fn ppd_profile(self) -> &'static str {
        match self {
            Self::Eco => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance | Self::Gaming => "performance",
        }
    }

    pub const fn pipewire_quantum(self) -> u32 {
        match self {
            Self::Eco => 1024,
            Self::Balanced => 1024,
            Self::Performance => 512,
            Self::Gaming => 256,
        }
    }
}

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
    Studio(Option<StudioTab>),
    Notifications,
    PowerMenu,
    Osd(OsdPayload),
}

impl ShellSurface {
    pub const fn namespace(&self) -> &'static str {
        match self {
            Self::Launcher | Self::Clipboard => "selandia-omniray",
            Self::QuickDeck => "selandia-deck",
            Self::Studio(_) => "selandia-studio",
            Self::Notifications => "selandia-notifications",
            Self::PowerMenu => "selandia-power",
            Self::Osd(_) => "selandia-osd",
        }
    }
}

/// Introspection & synthetic stress actions for Wave 3 automated Monkey Testing.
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

/// Complete instantaneous state snapshot of `selandia-shell`.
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
    pub brightness_percent: u8,
    pub active_theme_preset: String,
    pub dark_mode: bool,
    pub wallpaper_path: Option<String>,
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
            perf_auto: true,
            idle_inhibited: false,
            dnd_enabled: false,
            unread_notifications: 0,
            audio_volume_percent: 65,
            audio_muted: false,
            mic_muted: false,
            brightness_percent: 100,
            active_theme_preset: "nyx_architectural".to_string(),
            dark_mode: true,
            wallpaper_path: None,
        }
    }
}

/// RPC requests accepted by `selandia-shell` over `$XDG_RUNTIME_DIR/selandia-shell.sock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonRequest {
    Surface {
        surface: ShellSurface,
        action: SurfaceAction,
    },
    Launcher,
    Clipboard,
    ClipboardClear,
    QuickDeck,
    Studio(Option<StudioTab>),
    Notifications,
    NotificationsClear,
    DoNotDisturbToggle,
    PowerMenu,
    Osd(OsdPayload),
    BarToggle,
    WallpaperCycle,
    WallpaperSet {
        path: String,
    },
    PerfCycle,
    PerfSet {
        mode: PerfMode,
    },
    PerfToggleAuto,
    IdleToggle,
    ReloadTheme {
        preset: Option<String>,
        dark: Option<bool>,
    },
    VolumeStep {
        delta: i16,
    },
    VolumeMuteToggle,
    MicMuteToggle,
    BrightnessStep {
        delta: i16,
    },
    MediaControl {
        command: MediaCommand,
    },
    LockSession,
    Ping,
    SubscribeEvents,
    GetStateSnapshot,
    MonkeyProbe(MonkeyAction),
}

/// Machine-readable RPC error classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidArgument,
    UnsupportedOperation,
    SubsystemUnavailable,
    InternalError,
}

/// RPC responses returned by `selandia-shell`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonResponse {
    Pong {
        pid: u32,
        protocol_version: u8,
        timestamp_ns: u64,
    },
    Ack {
        message: String,
    },
    SurfaceState {
        surface: String,
        visible: bool,
    },
    PerfState {
        mode: PerfMode,
        auto_enabled: bool,
    },
    IdleState {
        inhibited: bool,
    },
    BarState {
        visible: bool,
    },
    StateSnapshot(Box<ShellStateSnapshot>),
    MonkeyReport(MonkeyProbeReport),
    Subscribed,
    Error {
        code: ErrorCode,
        message: String,
    },
}

/// Asynchronous server-pushed events streamed after `DaemonRequest::SubscribeEvents`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonEvent {
    SurfaceVisibilityChanged {
        surface: String,
        visible: bool,
    },
    StateUpdated(Box<ShellStateSnapshot>),
    ThemeReloaded {
        preset: String,
        dark: bool,
    },
    PerfModeChanged {
        mode: PerfMode,
        auto_enabled: bool,
    },
    IdleInhibitChanged {
        inhibited: bool,
    },
    NotificationAdded {
        id: u32,
        app_name: String,
        summary: String,
        urgency: u8,
    },
    ClipboardUpdated {
        entry_id: i64,
        mime_type: String,
        preview: String,
    },
    OsdTriggered(OsdPayload),
}

/// Request correlation envelope allowing multiplexed or pipelined calls on one Unix stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcRequestEnvelope {
    pub request_id: u64,
    pub request: DaemonRequest,
}

/// Response correlation envelope matching `RpcRequestEnvelope::request_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponseEnvelope {
    pub request_id: u64,
    pub response: DaemonResponse,
}
