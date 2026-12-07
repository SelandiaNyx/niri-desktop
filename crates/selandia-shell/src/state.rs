//! Central shell domain types, UI action bus, calendar math, wallpaper catalog,
//! and live desktop state snapshot management.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use selandia_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, all_presets, default_preset, find_preset,
};
use selandia_ipc::{
    MediaCommand, OsdPayload, PerfMode, ShellStateSnapshot, ShellSurface, StudioTab, SurfaceAction,
};
use selandia_sys::{
    AudioSnapshot, BluetoothSnapshot, DesktopAppEntry, GpuLaunchMode, MprisTrackInfo,
    NetworkStatus, NiriLiveState, PolkitAuthPrompt, StateStore, SystemTelemetrySnapshot,
    UserDesktopState, WifiAccessPoint,
};

use crate::notifications_dbus::{IncomingDbusNotification, NotificationCloseReason};

///Omni-Ray active interactive mode (`Mod+Space` / `Mod+V`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OmniMode {
    #[default]
    Apps,
    Clipboard,
    Windows,
    Calc,
}

impl OmniMode {
    pub const ALL: [Self; 4] = [Self::Apps, Self::Clipboard, Self::Windows, Self::Calc];

    pub const fn next(self) -> Self {
        match self {
            Self::Apps => Self::Clipboard,
            Self::Clipboard => Self::Windows,
            Self::Windows => Self::Calc,
            Self::Calc => Self::Apps,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Apps => Self::Calc,
            Self::Clipboard => Self::Apps,
            Self::Windows => Self::Clipboard,
            Self::Calc => Self::Windows,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Apps => "应用 Apps",
            Self::Clipboard => "剪贴板 Clip",
            Self::Windows => "窗口 Wins",
            Self::Calc => "速算 Calc",
        }
    }
}

/// Power overlay action choices (`L` / `S` / `E` / `R` / `P`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerActionKind {
    Lock,
    Suspend,
    Logout,
    Reboot,
    PowerOff,
}

impl PowerActionKind {
    pub const ALL: [Self; 5] = [
        Self::Lock,
        Self::Suspend,
        Self::Logout,
        Self::Reboot,
        Self::PowerOff,
    ];

    pub const fn requires_confirmation(self) -> bool {
        matches!(self, Self::Logout | Self::Reboot | Self::PowerOff)
    }

    pub const fn key_badge(self) -> &'static str {
        match self {
            Self::Lock => "L",
            Self::Suspend => "S",
            Self::Logout => "E",
            Self::Reboot => "R",
            Self::PowerOff => "P",
        }
    }

    pub const fn title_zh(self) -> &'static str {
        match self {
            Self::Lock => "锁定屏幕",
            Self::Suspend => "待机睡眠",
            Self::Logout => "注销会话",
            Self::Reboot => "重新启动",
            Self::PowerOff => "关闭电源",
        }
    }

    pub const fn subtitle_en(self) -> &'static str {
        match self {
            Self::Lock => "Lock Session",
            Self::Suspend => "Suspend RAM",
            Self::Logout => "Exit Niri",
            Self::Reboot => "System Reboot",
            Self::PowerOff => "Power Off",
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Lock => "system-lock-screen-symbolic",
            Self::Suspend => "weather-clear-night-symbolic",
            Self::Logout => "system-log-out-symbolic",
            Self::Reboot => "system-reboot-symbolic",
            Self::PowerOff => "system-shutdown-symbolic",
        }
    }
}

/// High-level UI & internal events routed to the GTK4 main-loop coordinator.
#[derive(Debug, Clone)]
pub enum UiEvent {
    // Surface visibility & navigation
    Surface {
        surface: ShellSurface,
        action: SurfaceAction,
    },
    OpenOmni(OmniMode),
    BarToggle,

    // Niri workspace & window commands
    FocusWorkspaceId(u64),
    FocusWorkspaceIndex(u8),
    StepWorkspace(i8),
    FocusWindow(u64),
    ToggleOverview,

    // Audio & Brightness
    SetVolumePercent(u16),
    StepVolume(i16),
    ToggleMute,
    ToggleMicMute,
    SetOveramp(bool),
    SelectSink(String),
    SetBrightnessPercent(u8),
    StepBrightness(i16),
    ToggleNightLight,

    // Connectivity
    ToggleWifiRadio,
    RefreshWifiScan,
    ConnectWifiSsid(String),
    DisconnectWifi,
    ToggleBluetoothPower,
    RefreshBluetooth,
    ToggleBluetoothDevice {
        object_path: String,
        connect: bool,
    },

    // Performance, Focus, Idle, Theme, Wallpaper
    CyclePerfMode,
    SetPerfMode(PerfMode),
    TogglePerfAuto,
    ToggleDnd,
    ToggleIdleInhibit,
    CycleArchetypeTheme,
    ToggleDarkLight,
    ReloadTheme {
        preset: Option<String>,
        dark: Option<bool>,
    },
    CycleWallpaper,
    SetWallpaper(String),
    MediaControl(MediaCommand),

    // App launching & Clipboard actions
    LaunchDesktopApp {
        app: Box<DesktopAppEntry>,
        gpu_mode: GpuLaunchMode,
    },
    ActivateClipboardRow {
        row_id: i64,
        mime_type: String,
        payload: Vec<u8>,
        auto_paste: bool,
    },
    TogglePinClipboard {
        row_id: i64,
        pinned: bool,
    },
    DeleteClipboardRow(i64),
    ClearClipboardHistory,
    CopyTextAndClose {
        text: String,
        label: String,
    },

    // Notifications & Toast
    DismissNotification {
        db_id: i64,
        external_id: Option<u32>,
        reason: NotificationCloseReason,
    },
    InvokeNotificationAction {
        db_id: i64,
        external_id: Option<u32>,
        action_key: String,
    },
    MarkAllNotificationsRead,
    ClearAllNotifications,

    // Session Power & Polkit
    ExecutePowerAction(PowerActionKind),
    SubmitPolkitAuth {
        username: String,
        cookie: String,
        password: Vec<u8>,
    },
    CancelPolkitPrompt {
        cookie: String,
    },

    // Async Backend Updates arriving onto GTK thread
    NiriUpdated(NiriLiveState),
    AudioUpdated(AudioSnapshot),
    NetworkUpdated {
        status: Option<NetworkStatus>,
        access_points: Vec<WifiAccessPoint>,
    },
    BluetoothUpdated(BluetoothSnapshot),
    MprisUpdated(Option<MprisTrackInfo>),
    HardwareSampled(SystemTelemetrySnapshot),
    WaylandClipboardCaptured {
        mime_type: String,
        bytes: Vec<u8>,
    },
    DbusNotificationArrived {
        notif: Box<IncomingDbusNotification>,
        assigned_id: u32,
    },
    DbusNotificationCloseRequested(u32),
    PolkitPromptRequested(PolkitAuthPrompt),
    PolkitPromptCancelled(String),
    PolkitAuthFinished {
        cookie: String,
        authorized: bool,
        error_message: Option<String>,
    },
    PerfOutcomeApplied {
        mode: PerfMode,
        recommended_dnd: Option<bool>,
    },
}

/// Commands dispatched from the GTK4 main loop to the background Tokio `BackendWorker`.
#[derive(Debug)]
pub enum BackendCommand {
    FocusWorkspaceId(u64),
    FocusWorkspaceIndex(u8),
    StepWorkspace(i8),
    FocusWindow(u64),
    ToggleOverview,

    SetVolumePercent(u16),
    StepVolume(i16),
    ToggleMute,
    ToggleMicMute,
    SetOveramp(bool),
    SelectSink(String),

    SetBrightnessPercent(u8),
    SetNightLight {
        enabled: bool,
        kelvin: u32,
    },

    SetWifiEnabled(bool),
    RequestWifiScan,
    ConnectWifi {
        ssid: String,
    },
    DisconnectWifi,
    RefreshNetwork,

    SetBluetoothPowered(bool),
    RefreshBluetooth,
    SetBluetoothDeviceConnected {
        object_path: String,
        connect: bool,
    },

    ApplyPerfMode {
        mode: PerfMode,
        auto_enabled: bool,
    },
    SetIdleInhibited(bool),
    MediaControl(MediaCommand),
    RefreshMpris,
    SampleHardwareOnce,

    PublishClipboard {
        mime_type: String,
        bytes: Vec<u8>,
        auto_paste_for_app: Option<Option<String>>,
    },
    ClearWaylandClipboard,

    WriteCrossAppTheme(Box<ResolvedTheme>),
    OpenStudio(Option<StudioTab>),
    CloseStudio,
    ExecutePower(PowerActionKind),
    AuthenticatePolkit {
        username: String,
        cookie: String,
        password: Vec<u8>,
    },
}

/// Current UNIX epoch timestamp in milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Format byte size cleanly (`412 B`, `14.2 KiB`, `2.00 MiB`).
pub fn format_bytes_human(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", (bytes as f64) / 1024.0)
    } else {
        format!("{:.2} MiB", (bytes as f64) / (1024.0 * 1024.0))
    }
}

/// Return current local `(year, month 1..=12, day 1..=31, weekday 1=Mon..=7=Sun, hour 0..=23, minute 0..=59)`.
pub fn local_clock_parts() -> (i32, i32, i32, i32, i32, i32) {
    if let Ok(dt) = glib::DateTime::now_local() {
        let (y, m, d) = dt.ymd();
        return (y, m, d, dt.day_of_week(), dt.hour(), dt.minute());
    }
    (2026, 12, 7, 1, 10, 0)
}

/// Localized Chinese weekday short label (`周一`..`周日`).
pub const fn weekday_zh_short(iso_dow_1_to_7: i32) -> &'static str {
    match iso_dow_1_to_7 {
        1 => "周一",
        2 => "周二",
        3 => "周三",
        4 => "周四",
        5 => "周五",
        6 => "周六",
        _ => "周日",
    }
}

/// Number of days in Gregorian `(year, month)` where `month` is `1..=12`.
pub const fn days_in_month(year: i32, month: i32) -> u8 {
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 30,
    }
}

/// Sakamoto's algorithm returning ISO weekday `1` (`Mon`) .. `7` (`Sun`) for any Gregorian date.
pub const fn iso_weekday(year: i32, month: i32, day: i32) -> u8 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let m = if month < 1 {
        1
    } else if month > 12 {
        12
    } else {
        month
    };
    let y = if m < 3 { year - 1 } else { year };
    let sun0 = (y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + day).rem_euclid(7);
    if sun0 == 0 { 7 } else { sun0 as u8 }
}

/// Step `(year, month)` by `delta_months` (`-1` or `+1`).
pub const fn step_year_month(year: i32, month: i32, delta_months: i32) -> (i32, i32) {
    let total = year * 12 + (month - 1) + delta_months;
    let new_year = total.div_euclid(12);
    let new_month = total.rem_euclid(12) + 1;
    (new_year, new_month)
}

/// Cell descriptor for a 6×7 (42-cell) Monday-first monthly calendar grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarCell {
    pub year: i32,
    pub month: i32,
    pub day: u8,
    pub in_current_month: bool,
}

/// Build a 42-day Monday-first calendar grid for `(year, month)`.
pub fn build_month_calendar_grid(year: i32, month: i32) -> [CalendarCell; 42] {
    let first_dow = iso_weekday(year, month, 1); // 1=Mon..7=Sun
    let leading_prev = (first_dow - 1) as usize;
    let (prev_y, prev_m) = step_year_month(year, month, -1);
    let (next_y, next_m) = step_year_month(year, month, 1);
    let prev_days = days_in_month(prev_y, prev_m);
    let cur_days = days_in_month(year, month);

    let mut cells = [CalendarCell {
        year,
        month,
        day: 1,
        in_current_month: true,
    }; 42];

    for (idx, cell) in cells.iter_mut().enumerate() {
        if idx < leading_prev {
            let d = prev_days - (leading_prev - 1 - idx) as u8;
            *cell = CalendarCell {
                year: prev_y,
                month: prev_m,
                day: d,
                in_current_month: false,
            };
        } else if idx < leading_prev + (cur_days as usize) {
            let d = (idx - leading_prev + 1) as u8;
            *cell = CalendarCell {
                year,
                month,
                day: d,
                in_current_month: true,
            };
        } else {
            let d = (idx - leading_prev - (cur_days as usize) + 1) as u8;
            *cell = CalendarCell {
                year: next_y,
                month: next_m,
                day: d,
                in_current_month: false,
            };
        }
    }

    cells
}

/// Discover available static wallpaper images from `UserDesktopState` + repository/config `niri/assets/`
/// so `WallpaperCycle` always has a rich deterministic rotation list.
pub fn discover_wallpaper_catalog(user_state: &UserDesktopState) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut push_if_image = |candidate: PathBuf| {
        if is_supported_raster_image(&candidate) && !paths.contains(&candidate) {
            paths.push(candidate);
        }
    };

    if let Some(primary) = user_state.wallpaper.resolved_static_backdrop() {
        push_if_image(primary);
    }

    for item in &user_state.wallpaper.playlist.items {
        if !item.path.is_empty() {
            push_if_image(PathBuf::from(&item.path));
        }
    }

    // Check `~/.cache/selandia-niri/wallpapers/` cached Workshop frames
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        collect_images_shallow(&home.join(".cache/selandia-niri/wallpapers"), &mut push_if_image);
        collect_images_shallow(&home.join("Pictures/Wallpapers"), &mut push_if_image);
        collect_images_shallow(&home.join(".config/niri/assets/miku"), &mut push_if_image);
        collect_images_shallow(&home.join(".config/niri/assets/anime"), &mut push_if_image);
    }

    // Also inspect workspace-relative `niri/assets/`
    if let Ok(cwd) = env::current_dir() {
        for rel in [
            "niri/assets/miku/miku-lock-dark.png",
            "niri/assets/miku/miku-orbit-dark.png",
            "niri/assets/miku/miku-lock-light.png",
            "niri/assets/anime/lock-bg.png",
            "niri/assets/anime/lock-bg-light.png",
        ] {
            push_if_image(cwd.join(rel));
        }
    }

    paths
}

fn collect_images_shallow(dir: &Path, push: &mut impl FnMut(PathBuf)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_supported_raster_image(p))
        .collect();
    files.sort();
    for f in files.into_iter().take(24) {
        push(f);
    }
}

pub fn is_supported_raster_image(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp"
    )
}

/// Resolve an emblem/logo SVG path from `niri/assets/` if present on disk.
pub fn resolve_brand_svg_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join("niri/assets/miku/miku-01-mark.svg"));
        candidates.push(cwd.join("niri/assets/selandia-glass.svg"));
    }
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        candidates.push(cfg.join("niri/assets/miku/miku-01-mark.svg"));
        candidates.push(cfg.join("niri/assets/selandia-glass.svg"));
    } else if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".config/niri/assets/miku/miku-01-mark.svg"));
        candidates.push(home.join(".config/niri/assets/selandia-glass.svg"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Cycle to the next representative preset whose `CornerProfile` differs (`ArchitecturalCrisp` -> `SoftTactile` -> `TechnicalChamfer`).
pub fn next_archetype_preset_id(current_profile: CornerProfile) -> &'static str {
    let target_profile = match current_profile {
        CornerProfile::ArchitecturalCrisp => CornerProfile::SoftTactile,
        CornerProfile::SoftTactile => CornerProfile::TechnicalChamfer,
        CornerProfile::TechnicalChamfer => CornerProfile::ArchitecturalCrisp,
    };
    all_presets()
        .iter()
        .find(|p| p.corner_profile == target_profile)
        .map_or(default_preset().id, |p| p.id)
}

/// Resolve initial `ResolvedTheme` from migrated `UserDesktopState`.
pub fn resolve_initial_theme(user_state: &UserDesktopState) -> ResolvedTheme {
    let preset =
        find_preset(&user_state.appearance.preset).unwrap_or_else(|| default_preset());
    let mode = if user_state.appearance.is_dark() {
        ColorMode::Dark
    } else {
        ColorMode::Light
    };
    let eye_care = match user_state
        .appearance
        .eye_care
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "standard" | "off" | "none" => EyeCareMode::Standard,
        "night_warm" | "warm" | "night" => EyeCareMode::NightWarm,
        _ => EyeCareMode::Comfort,
    };
    preset.resolve(mode, eye_care, user_state.appearance.reduced_motion)
}

/// Core mutable state owned exclusively on the GTK4 main thread.
pub struct ShellModel {
    pub started_at: Instant,
    pub ephemeral: bool,
    pub user_state: UserDesktopState,
    pub store: StateStore,
    pub theme: ResolvedTheme,
    pub snapshot: ShellStateSnapshot,
    pub night_light_enabled: bool,
    pub night_light_kelvin: u32,
    pub wallpaper_catalog: Vec<PathBuf>,
    pub wallpaper_idx: usize,
    pub desktop_apps: Vec<DesktopAppEntry>,
    pub niri: NiriLiveState,
    pub audio: AudioSnapshot,
    pub network_status: Option<NetworkStatus>,
    pub wifi_aps: Vec<WifiAccessPoint>,
    pub bluetooth: BluetoothSnapshot,
    pub mpris: Option<MprisTrackInfo>,
    pub telemetry: Option<SystemTelemetrySnapshot>,
    pub next_notif_external_id: u32,
    pub sync_tag_to_ext_id: HashMap<String, u32>,
    pub ext_id_to_db_id: HashMap<u32, i64>,
    pub omni_data_gen: u64,
    pub gtk_warnings: Vec<String>,
    pub last_dispatch_latency_us: u64,
}

impl ShellModel {
    pub fn new(ephemeral: bool, store: StateStore, user_state: UserDesktopState) -> Self {
        let theme = resolve_initial_theme(&user_state);
        let wallpaper_catalog = discover_wallpaper_catalog(&user_state);
        let initial_wp = user_state
            .wallpaper
            .resolved_static_backdrop()
            .or_else(|| wallpaper_catalog.first().cloned());
        let wallpaper_idx = initial_wp
            .as_ref()
            .and_then(|p| wallpaper_catalog.iter().position(|c| c == p))
            .unwrap_or(0);

        let unread = store.unread_notification_count().unwrap_or(0);
        let dark_mode = theme.mode.is_dark();
        let preset_id = theme.preset_id.clone();

        let snapshot = ShellStateSnapshot {
            daemon_pid: std::process::id(),
            uptime_ms: 0,
            rail_visible: true,
            rail_edge: user_state.appearance.rail_edge,
            open_surfaces: Vec::new(),
            active_workspace_id: Some(1),
            focused_app_id: None,
            focused_title: None,
            perf_mode: user_state.performance.resolved_perf_mode(),
            perf_auto: user_state.performance.auto_dynamic,
            idle_inhibited: false,
            dnd_enabled: false,
            unread_notifications: unread,
            audio_volume_percent: 65,
            audio_muted: false,
            mic_muted: false,
            brightness_percent: 100,
            active_theme_preset: preset_id,
            dark_mode,
            wallpaper_path: initial_wp.map(|p| p.display().to_string()),
        };

        Self {
            started_at: Instant::now(),
            ephemeral,
            night_light_enabled: user_state.night_light.enabled,
            night_light_kelvin: u32::from(user_state.night_light.kelvin.clamp(2500, 6500)),
            user_state,
            store,
            theme,
            snapshot,
            wallpaper_catalog,
            wallpaper_idx,
            desktop_apps: Vec::new(),
            niri: NiriLiveState::default(),
            audio: AudioSnapshot::default(),
            network_status: None,
            wifi_aps: Vec::new(),
            bluetooth: BluetoothSnapshot::default(),
            mpris: None,
            telemetry: None,
            next_notif_external_id: 1,
            sync_tag_to_ext_id: HashMap::new(),
            ext_id_to_db_id: HashMap::new(),
            omni_data_gen: 1,
            gtk_warnings: Vec::new(),
            last_dispatch_latency_us: 0,
        }
    }

    pub fn refresh_uptime(&mut self) {
        self.snapshot.uptime_ms =
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
    }

    /// Return `true` when localized UI is Chinese (`zh_CN` default).
    pub fn is_zh(&self) -> bool {
        self.user_state.language.ui_language.is_empty()
            || self.user_state.language.ui_language.starts_with("zh")
    }

    pub fn format_osds_for_perf(&self) -> OsdPayload {
        OsdPayload::PerformanceMode {
            mode: self.snapshot.perf_mode,
            auto_enabled: self.snapshot.perf_auto,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_grid_and_archetype_cycle_are_exact() {
        // 2026-12-07 is a Monday (`1`)
        assert_eq!(iso_weekday(2026, 12, 7), 1);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);

        let grid = build_month_calendar_grid(2026, 12);
        assert_eq!(grid.len(), 42);
        let in_month_count = grid.iter().filter(|c| c.in_current_month).count();
        assert_eq!(in_month_count, 31);

        let p1 = next_archetype_preset_id(CornerProfile::ArchitecturalCrisp);
        let prof1 = find_preset(p1).unwrap().corner_profile;
        assert_eq!(prof1, CornerProfile::SoftTactile);

        let p2 = next_archetype_preset_id(prof1);
        let prof2 = find_preset(p2).unwrap().corner_profile;
        assert_eq!(prof2, CornerProfile::TechnicalChamfer);

        let p3 = next_archetype_preset_id(prof2);
        let prof3 = find_preset(p3).unwrap().corner_profile;
        assert_eq!(prof3, CornerProfile::ArchitecturalCrisp);
    }
}
