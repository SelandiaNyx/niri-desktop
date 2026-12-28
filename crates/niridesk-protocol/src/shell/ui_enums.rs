//! Locale, rail geometry, Studio navigation, card-ID validation, and performance-mode wire enums.

use std::env;
use std::fmt;

use serde::{Deserialize, Serialize};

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

// Legacy PascalCase `StudioTab` aliases kept for backwards compatibility with existing IPC callers/tests.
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
