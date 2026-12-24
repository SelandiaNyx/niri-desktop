//! Canonical IPC wire schema (`PROTOCOL_VERSION = 1`) shared by `niridesk-shell`, `niridesk-ctl`, and `niridesk-studio`.
//!
//! Defines `default_socket_path` (`$XDG_RUNTIME_DIR/niridesk-shell.sock`), `UiLocale`, `DockEdge`,
//! `StudioTab` (`Home` overview + all 10 Studio domains), `PerfMode`, `MediaCommand`, `OsdPayload`, `ShellSurface`,
//! `MonkeyAction`, `ShellStateSnapshot`, `DaemonRequest`, `DaemonResponse`, `DaemonEvent`, and RPC envelopes.
//! Does NOT own wire byte framing (`framing.rs`), Unix socket transport (`transport.rs`), or daemon handlers.
//! Invariant: pure serializable types and slug/locale parsers with backward-compatible serde aliases.

use std::env;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Current binary/JSON wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;

/// Default Unix domain socket filename inside `$XDG_RUNTIME_DIR`.
pub const DEFAULT_SOCKET_NAME: &str = "niridesk-shell.sock";

/// Resolve `$XDG_RUNTIME_DIR/niridesk-shell.sock`, falling back to `/run/user/<uid>/niridesk-shell.sock`.
pub fn default_socket_path() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join(DEFAULT_SOCKET_NAME);
    }
    // SAFETY: `getuid()` is thread-safe, infallible, and takes no pointers.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/run/user/{uid}")).join(DEFAULT_SOCKET_NAME)
}

/// Strict single-language UI locale (`zh_CN` pure Chinese vs `en_US` pure English).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiLocale {
    #[default]
    #[serde(rename = "zh_CN", alias = "zh_cn", alias = "zh", alias = "ZhCn")]
    ZhCn,
    #[serde(rename = "en_US", alias = "en_us", alias = "en", alias = "EnUs")]
    EnUs,
}

impl UiLocale {
    pub const ALL: [Self; 2] = [Self::ZhCn, Self::EnUs];

    pub const fn as_code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh_CN",
            Self::EnUs => "en_US",
        }
    }

    /// Strict locale parser returning `None` on unrecognized tags.
    pub fn try_from_code(code: &str) -> Option<Self> {
        let trimmed = code.trim();
        let base = trimmed
            .split(['.', '@'])
            .next()
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        match base.as_str() {
            "zh" | "zh_cn" | "zh-cn" | "zh_hans" | "zh-hans" | "chinese" => Some(Self::ZhCn),
            "en" | "en_us" | "en-us" | "en_gb" | "en-gb" | "c" | "posix" | "english" => {
                Some(Self::EnUs)
            }
            _ if base.starts_with("zh_") || base.starts_with("zh-") => Some(Self::ZhCn),
            _ if base.starts_with("en_") || base.starts_with("en-") => Some(Self::EnUs),
            _ => None,
        }
    }

    /// Resolve active locale from POSIX environment (`LC_ALL` -> `LC_MESSAGES` -> `LANG`),
    /// defaulting to `Self::ZhCn`.
    pub fn from_env() -> Self {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Some(val) = env::var_os(key) {
                let text = val.to_string_lossy();
                if !text.trim().is_empty()
                    && let Some(parsed) = Self::try_from_code(&text)
                {
                    return parsed;
                }
            }
        }
        Self::ZhCn
    }

    /// Parse `"zh_CN"` / `"en_US"` (or `"system"` / POSIX locale tags), falling back to
    /// environment or `Self::ZhCn`.
    pub fn from_code(code: &str) -> Self {
        let trimmed = code.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
            return Self::from_env();
        }
        Self::try_from_code(trimmed).unwrap_or(Self::ZhCn)
    }

    pub const fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }

    pub const fn is_en(self) -> bool {
        matches!(self, Self::EnUs)
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::ZhCn => Self::EnUs,
            Self::EnUs => Self::ZhCn,
        }
    }

    pub const fn native_label(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::EnUs => "English",
        }
    }
}

impl AsRef<str> for UiLocale {
    fn as_ref(&self) -> &str {
        self.as_code()
    }
}

impl fmt::Display for UiLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_code())
    }
}

/// Edge orientation of the docked Spatial Rail.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

impl DockEdge {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub const fn css_class(self) -> &'static str {
        match self {
            Self::Left => "edge-left",
            Self::Right => "edge-right",
            Self::Top => "edge-top",
            Self::Bottom => "edge-bottom",
        }
    }

    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Top,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Left,
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "left" | "edge-left" | "edge_left" | "l" => Some(Self::Left),
            "right" | "edge-right" | "edge_right" | "r" => Some(Self::Right),
            "top" | "edge-top" | "edge_top" | "t" => Some(Self::Top),
            "bottom" | "edge-bottom" | "edge_bottom" | "b" => Some(Self::Bottom),
            _ => None,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Left, UiLocale::ZhCn) => "左侧",
            (Self::Right, UiLocale::ZhCn) => "右侧",
            (Self::Top, UiLocale::ZhCn) => "顶部",
            (Self::Bottom, UiLocale::ZhCn) => "底部",
            (Self::Left, UiLocale::EnUs) => "Left",
            (Self::Right, UiLocale::EnUs) => "Right",
            (Self::Top, UiLocale::EnUs) => "Top",
            (Self::Bottom, UiLocale::EnUs) => "Bottom",
        }
    }
}

/// Visual layout architecture of `Spatial Rail`.
/// - `FloatingIslands` (default): independent, elastic, compositor-blurred Liquid Glass islands
///   with pure click-through wallpaper gaps between functional segments.
/// - `UnifiedSpine`: classic continuous edge-to-edge architectural bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailStyle {
    #[default]
    #[serde(alias = "islands", alias = "floating", alias = "segmented")]
    FloatingIslands,
    #[serde(alias = "unified", alias = "classic", alias = "spine", alias = "solid")]
    UnifiedSpine,
}

impl RailStyle {
    pub const ALL: [Self; 2] = [Self::FloatingIslands, Self::UnifiedSpine];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::FloatingIslands => "floating_islands",
            Self::UnifiedSpine => "unified_spine",
        }
    }

    pub const fn is_floating(self) -> bool {
        matches!(self, Self::FloatingIslands)
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "floating_islands" | "floating-islands" | "islands" | "floating" | "segmented"
            | "split" => Some(Self::FloatingIslands),
            "unified_spine" | "unified-spine" | "unified" | "classic" | "spine" | "solid"
            | "continuous" => Some(Self::UnifiedSpine),
            _ => None,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::FloatingIslands, UiLocale::ZhCn) => "多段悬浮岛",
            (Self::UnifiedSpine, UiLocale::ZhCn) => "经典连续侧栏",
            (Self::FloatingIslands, UiLocale::EnUs) => "Floating Islands",
            (Self::UnifiedSpine, UiLocale::EnUs) => "Unified Spine",
        }
    }
}

/// The 11 pages of `niridesk-studio` (`Mod+I`): the `Home` overview dashboard (default landing
/// page) followed by the 10 comprehensive control domains.
///
/// Wire compatibility: variants serialize BY NAME as `snake_case` (`"home"`, `"appearance"`, ...),
/// never by ordinal, so inserting `Home` at index 0 keeps every pre-existing serialized tab name and
/// legacy alias deserializing to exactly the same domain as before. `index()` is a UI ordering helper
/// only and must never be persisted or sent over the wire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StudioTab {
    /// Overview dashboard: machine identity, health + one-click auto-fix, quick toggles.
    #[default]
    #[serde(alias = "overview", alias = "dashboard")]
    Home,
    #[serde(alias = "visual_themes", alias = "visual-themes")]
    Appearance,
    Wallpapers,
    #[serde(
        alias = "display_layout",
        alias = "display-layout",
        alias = "display-input"
    )]
    DisplayInput,
    #[serde(
        alias = "audio_streams",
        alias = "audio-streams",
        alias = "audio-capture"
    )]
    AudioCapture,
    #[serde(
        alias = "network_bluetooth",
        alias = "network-bluetooth",
        alias = "network-remote"
    )]
    NetworkRemote,
    #[serde(
        alias = "performance_hardware",
        alias = "performance-hardware",
        alias = "performance-gaming"
    )]
    PerformanceGaming,
    #[serde(alias = "storage-services")]
    StorageServices,
    #[serde(alias = "packages-security")]
    PackagesSecurity,
    #[serde(alias = "notifications-keybinds")]
    NotificationsKeybinds,
    #[serde(
        alias = "keybinds_config",
        alias = "keybinds-config",
        alias = "configs-audit"
    )]
    ConfigsAudit,
}

#[allow(non_upper_case_globals)]
impl StudioTab {
    /// Legacy alias mapping `VisualThemes` -> `StudioTab::Appearance`.
    pub const VisualThemes: Self = Self::Appearance;
    /// Legacy alias mapping `DisplayLayout` -> `StudioTab::DisplayInput`.
    pub const DisplayLayout: Self = Self::DisplayInput;
    /// Legacy alias mapping `AudioStreams` -> `StudioTab::AudioCapture`.
    pub const AudioStreams: Self = Self::AudioCapture;
    /// Legacy alias mapping `NetworkBluetooth` -> `StudioTab::NetworkRemote`.
    pub const NetworkBluetooth: Self = Self::NetworkRemote;
    /// Legacy alias mapping `PerformanceHardware` -> `StudioTab::PerformanceGaming`.
    pub const PerformanceHardware: Self = Self::PerformanceGaming;
    /// Legacy alias mapping `KeybindsConfig` -> `StudioTab::ConfigsAudit`.
    pub const KeybindsConfig: Self = Self::ConfigsAudit;

    pub const ALL: [Self; 11] = [
        Self::Home,
        Self::Appearance,
        Self::Wallpapers,
        Self::DisplayInput,
        Self::AudioCapture,
        Self::NetworkRemote,
        Self::PerformanceGaming,
        Self::StorageServices,
        Self::PackagesSecurity,
        Self::NotificationsKeybinds,
        Self::ConfigsAudit,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Home => 0,
            Self::Appearance => 1,
            Self::Wallpapers => 2,
            Self::DisplayInput => 3,
            Self::AudioCapture => 4,
            Self::NetworkRemote => 5,
            Self::PerformanceGaming => 6,
            Self::StorageServices => 7,
            Self::PackagesSecurity => 8,
            Self::NotificationsKeybinds => 9,
            Self::ConfigsAudit => 10,
        }
    }

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Appearance => "appearance",
            Self::Wallpapers => "wallpapers",
            Self::DisplayInput => "display-input",
            Self::AudioCapture => "audio-capture",
            Self::NetworkRemote => "network-remote",
            Self::PerformanceGaming => "performance-gaming",
            Self::StorageServices => "storage-services",
            Self::PackagesSecurity => "packages-security",
            Self::NotificationsKeybinds => "notifications-keybinds",
            Self::ConfigsAudit => "configs-audit",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "home" | "overview" | "dashboard" | "start" => Some(Self::Home),
            "appearance" | "visual-themes" | "visual_themes" | "visual" | "themes" | "theme"
            | "language" | "locale" | "i18n" | "fonts" => Some(Self::Appearance),
            "wallpapers" | "wallpaper" | "workshop" | "mpvpaper" | "backdrop" => {
                Some(Self::Wallpapers)
            }
            "display-input" | "display_input" | "display-layout" | "display_layout" | "display"
            | "displays" | "layout" | "monitors" | "input" | "mouse" | "touchpad" | "keyboard"
            | "desktop" | "applications" | "default-apps" | "apps" => Some(Self::DisplayInput),
            "audio-capture" | "audio_capture" | "audio-streams" | "audio_streams" | "audio"
            | "streams" | "sound" | "volume" | "volume-settings" | "pipewire" | "capture"
            | "screenshot" | "recorder" | "recording" | "ocr" => Some(Self::AudioCapture),
            "network-remote" | "network_remote" | "network-bluetooth" | "network_bluetooth"
            | "network" | "wifi" | "wlan" | "vpn" | "bluetooth" | "bt" | "remote" | "ssh"
            | "tailscale" => Some(Self::NetworkRemote),
            "performance-gaming" | "performance_gaming" | "performance-hardware"
            | "performance_hardware" | "performance" | "hardware" | "perf" | "gaming" | "game"
            | "gpu" | "monitor" | "processes" | "power" | "battery" | "energy" => {
                Some(Self::PerformanceGaming)
            }
            "storage-services" | "storage_services" | "storage" | "disks" | "drives" | "mounts"
            | "trash" | "services" | "systemd" | "logs" | "journal" | "journalctl" => {
                Some(Self::StorageServices)
            }
            "packages-security" | "packages_security" | "packages" | "pacman" | "software"
            | "updates" | "virtualization" | "containers" | "docker" | "podman" | "waydroid"
            | "libvirt" | "security" | "firewall" | "polkit" | "keyring" => {
                Some(Self::PackagesSecurity)
            }
            "notifications-keybinds" | "notifications_keybinds" | "notifications"
            | "notification-rules" | "dnd" | "shortcuts" | "keybinds" | "hotkeys" | "binds"
            | "startup" | "autostart" => Some(Self::NotificationsKeybinds),
            "configs-audit" | "configs_audit" | "keybinds-config" | "keybinds_config"
            | "configs" | "config" | "kdl" | "backup" | "snapshots" | "restore"
            | "factory-reset" | "audit" | "health" | "system" | "about" | "ai" => {
                Some(Self::ConfigsAudit)
            }
            _ => None,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Home, UiLocale::ZhCn) => "系统总览",
            (Self::Home, UiLocale::EnUs) => "Overview",
            (Self::Appearance, UiLocale::ZhCn) => "外观与主题",
            (Self::Wallpapers, UiLocale::ZhCn) => "壁纸与创意工坊",
            (Self::DisplayInput, UiLocale::ZhCn) => "显示与输入",
            (Self::AudioCapture, UiLocale::ZhCn) => "音频与录屏",
            (Self::NetworkRemote, UiLocale::ZhCn) => "网络与远程",
            (Self::PerformanceGaming, UiLocale::ZhCn) => "性能与游戏",
            (Self::StorageServices, UiLocale::ZhCn) => "存储与服务",
            (Self::PackagesSecurity, UiLocale::ZhCn) => "软件与安全",
            (Self::NotificationsKeybinds, UiLocale::ZhCn) => "通知与快捷键",
            (Self::ConfigsAudit, UiLocale::ZhCn) => "配置与系统诊断",
            (Self::Appearance, UiLocale::EnUs) => "Appearance & Themes",
            (Self::Wallpapers, UiLocale::EnUs) => "Wallpapers & Workshop",
            (Self::DisplayInput, UiLocale::EnUs) => "Displays & Input",
            (Self::AudioCapture, UiLocale::EnUs) => "Audio & Capture",
            (Self::NetworkRemote, UiLocale::EnUs) => "Network & Remote",
            (Self::PerformanceGaming, UiLocale::EnUs) => "Performance & Gaming",
            (Self::StorageServices, UiLocale::EnUs) => "Storage & Services",
            (Self::PackagesSecurity, UiLocale::EnUs) => "Packages & Security",
            (Self::NotificationsKeybinds, UiLocale::EnUs) => "Notifications & Keys",
            (Self::ConfigsAudit, UiLocale::EnUs) => "Configs & System Audit",
        }
    }
}

/// Validate a Studio deep-jump card identifier against `^[a-z0-9_-]{1,64}$`.
pub fn is_valid_studio_card_id(card_id: &str) -> bool {
    let len = card_id.len();
    (1..=64).contains(&len)
        && card_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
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
            // 512 @ 48 kHz = 10.67 ms: perceptually indistinguishable from 256 (5.33 ms)
            // while preventing XRUN pops on high-rate USB DACs, Bluetooth headsets, and Wine/Proton.
            Self::Gaming => 512,
        }
    }

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Eco, UiLocale::ZhCn) => "节能",
            (Self::Balanced, UiLocale::ZhCn) => "均衡",
            (Self::Performance, UiLocale::ZhCn) => "性能",
            (Self::Gaming, UiLocale::ZhCn) => "游戏",
            (Self::Eco, UiLocale::EnUs) => "Eco",
            (Self::Balanced, UiLocale::EnUs) => "Balanced",
            (Self::Performance, UiLocale::EnUs) => "Performance",
            (Self::Gaming, UiLocale::EnUs) => "Gaming",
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
            perf_auto: true,
            idle_inhibited: false,
            dnd_enabled: false,
            unread_notifications: 0,
            audio_volume_percent: 65,
            audio_muted: false,
            mic_muted: false,
            brightness_percent: 100,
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

/// RPC requests accepted by `niridesk-shell` over `$XDG_RUNTIME_DIR/niridesk-shell.sock`.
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
    AiDrawer,
    Studio(Option<StudioTab>),
    Notifications,
    NotificationsClear,
    DoNotDisturbToggle,
    PowerMenu,
    Osd(OsdPayload),
    BarToggle,
    SetDockEdge {
        edge: DockEdge,
    },
    SetRailStyle {
        style: RailStyle,
        #[serde(default)]
        show_telemetry: Option<bool>,
    },
    SetLocale {
        locale: UiLocale,
    },
    ScreenRecordToggle,
    OcrCapture,
    WallpaperCycle,
    WallpaperSet {
        path: String,
    },
    WallpaperReloadDisplay,
    PerfCycle,
    PerfSet {
        mode: PerfMode,
        #[serde(default)]
        auto_enabled: Option<bool>,
    },
    PerfToggleAuto,
    PerfSetAuto {
        enabled: bool,
    },
    IdleToggle,
    ReloadTheme {
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        dark: Option<bool>,
        #[serde(default)]
        eye_care: Option<String>,
        #[serde(default)]
        corner_profile: Option<String>,
        #[serde(default)]
        rail_edge: Option<DockEdge>,
        #[serde(default)]
        locale: Option<UiLocale>,
        #[serde(default)]
        opacity_override: Option<f32>,
        #[serde(default)]
        font_scale: Option<f32>,
        #[serde(default)]
        reduced_motion: Option<bool>,
        #[serde(default)]
        clear_opacity_override: bool,
        #[serde(default)]
        dynamic_palette: Option<bool>,
        #[serde(default)]
        wallpaper_seed: Option<String>,
        #[serde(default)]
        dynamic_variant: Option<String>,
        #[serde(default)]
        optical_frost_ring: Option<bool>,
        #[serde(default)]
        hue_nudge_deg: Option<f32>,
        #[serde(default)]
        chroma_scale: Option<f32>,
    },
    VolumeStep {
        delta: i16,
    },
    VolumeSet {
        percent: u16,
    },
    VolumeMuteToggle,
    MicMuteToggle,
    SetAudioOveramp {
        enabled: bool,
    },
    BrightnessStep {
        delta: i16,
    },
    BrightnessSet {
        percent: u8,
    },
    SetNightLight {
        enabled: bool,
        #[serde(default)]
        kelvin: Option<u32>,
    },
    ReloadNotificationRules,
    ReloadPowerTimers,
    ReloadPerformancePolicy,
    ReloadRailLayout,
    RecordColorSwatch {
        r: u8,
        g: u8,
        b: u8,
    },
    MediaControl {
        command: MediaCommand,
    },
    LockSession,
    Ping,
    SubscribeEvents,
    GetStateSnapshot,
    MonkeyProbe(MonkeyAction),
    /// Configure status-bar, calendar drawer, notification timestamp, and lockscreen clock timezone.
    SetClockTimezone {
        sync_with_system: bool,
        #[serde(default)]
        timezone: Option<String>,
    },
    /// Open or focus `niridesk-studio`, switch to `tab`, reveal any owning subtab, and highlight `card_id`.
    OpenStudioCard {
        tab: StudioTab,
        card_id: String,
    },
    /// Open Omni-Ray directly into the live Windows switcher mode.
    LauncherWindows,
    /// Open Omni-Ray directly with the `>` Command Palette prefix pre-filled.
    LauncherCommands,
    /// Flip Dark <-> Light polarity live without requiring a prior snapshot query.
    ThemeToggle,
    /// Toggle Night Light warm filter live without requiring a prior snapshot query.
    NightLightToggle,
    /// Apply a 1-click desktop mode (`focus|gaming|presentation|eco`) or restore baseline (`undo`).
    DesktopMode {
        action: String,
    },
    /// Retarget active dynamic screencast to a specific window (or last focused window when `None`).
    CastSetWindow {
        #[serde(default)]
        id: Option<u64>,
    },
    /// Retarget active dynamic screencast to a specific monitor output (or focused output when `None`).
    CastSetMonitor {
        #[serde(default)]
        output: Option<String>,
    },
    /// Clear the active dynamic screencast target to `CastTarget::Nothing`.
    CastClearTarget,
    /// Stop a single PipeWire screencast session by `session_id` (NOT `stream_id`).
    CastStop {
        session_id: u64,
    },
    /// Stop all active stoppable PipeWire screencast sessions.
    CastStopAll,
    /// Temporarily rename a runtime workspace via Niri IPC `SetWorkspaceName` (does not persist to KDL).
    WorkspaceRename {
        name: String,
        #[serde(default)]
        workspace: Option<String>,
    },
    /// Clear a runtime workspace name via Niri IPC `UnsetWorkspaceName` (does not modify KDL).
    WorkspaceClearName {
        #[serde(default)]
        workspace: Option<String>,
    },
    /// Toggle Niri's native Overview mode.
    ToggleOverview,
}

impl DaemonRequest {
    /// Convenience constructor for simple preset/polarity theme reload requests.
    pub const fn reload_theme_simple(preset: Option<String>, dark: Option<bool>) -> Self {
        Self::ReloadTheme {
            preset,
            dark,
            eye_care: None,
            corner_profile: None,
            rail_edge: None,
            locale: None,
            opacity_override: None,
            font_scale: None,
            reduced_motion: None,
            clear_opacity_override: false,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        }
    }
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

/// RPC responses returned by `niridesk-shell`.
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
