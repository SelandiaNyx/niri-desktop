//! Central shell domain types, UI action bus, calendar math, wallpaper catalog,
//! single-language localization helpers, and live desktop state snapshot management
//! (including multi-source wireless peripheral battery snapshots).

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb, all_presets, default_preset,
    find_preset, parse_dynamic_preset_id, resolve_dynamic_theme_pair, resolve_opacity_override,
    solve_dynamic_theme_tuned,
};
use niridesk_ipc::{
    DockEdge, MediaCommand, OsdPayload, PerfMode, ShellStateSnapshot, ShellSurface, StudioTab,
    SurfaceAction, UiLocale,
};
use niridesk_sys::{
    AiCancelHandle, AiChatMessage, AiConnectionSettings, AiStreamEvent, AiWorkspaceConfig,
    AudioSnapshot, BluetoothSnapshot, DesktopAppEntry, GpuLaunchMode, LanguageConfigFile,
    MprisTrackInfo, NetworkStatus, NiriLiveState, NotificationRuleEngine, OcrOutcome,
    PolkitAuthPrompt, ScreenRecordingResult, SniItemSnapshot, SniScrollOrientation, StateStore,
    SystemTelemetrySnapshot, TrayMenuNode, UserDesktopState, WallpaperDisplayPrefs,
    WallpaperStateFile, WifiAccessPoint, WirelessBatterySnapshot, is_valid_iana_timezone,
    load_and_migrate_ai_workspace, read_system_timezone, state_root_dir,
};

use crate::notifications_dbus::{IncomingDbusNotification, NotificationCloseReason};

/// Redacted, volatile-zeroized-on-drop byte buffer for sensitive credentials (e.g. Polkit passwords).
#[derive(Clone, Default)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Extract the inner `Vec<u8>`, leaving `self` empty without double-freeing.
    pub fn into_vec(mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

impl std::fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretBytes([REDACTED; {} bytes])", self.0.len())
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        for slot in self.0.iter_mut() {
            // SAFETY: `slot` is a valid mutable byte reference.
            unsafe {
                std::ptr::write_volatile(slot, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

/// Quick Control Deck expandable section targeted when opening from Spatial Rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickDeckSection {
    None,
    Audio,
    Wifi,
    Bluetooth,
}

/// Omni-Ray active interactive mode (`Mod+Space` / `Mod+V`).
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

    pub const fn label(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Apps, UiLocale::ZhCn) => "应用",
            (Self::Clipboard, UiLocale::ZhCn) => "剪贴板",
            (Self::Windows, UiLocale::ZhCn) => "窗口",
            (Self::Calc, UiLocale::ZhCn) => "速算",
            (Self::Apps, UiLocale::EnUs) => "Apps",
            (Self::Clipboard, UiLocale::EnUs) => "Clipboard",
            (Self::Windows, UiLocale::EnUs) => "Windows",
            (Self::Calc, UiLocale::EnUs) => "Calculator",
        }
    }
}

/// Power overlay action choices (`L` / `S` / `E` / `R` / `P` and `1`..`5`).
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

    /// Strict single-language keycap badge (`01`..`05` in `ZhCn` so no bare Latin letters appear,
    /// `L`/`S`/`E`/`R`/`P` in `EnUs`; both key sets remain active in keyboard shortcuts).
    pub const fn display_badge(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Lock, UiLocale::ZhCn) => "01",
            (Self::Suspend, UiLocale::ZhCn) => "02",
            (Self::Logout, UiLocale::ZhCn) => "03",
            (Self::Reboot, UiLocale::ZhCn) => "04",
            (Self::PowerOff, UiLocale::ZhCn) => "05",
            (_, UiLocale::EnUs) => self.key_badge(),
        }
    }

    pub const fn title(self, locale: UiLocale) -> &'static str {
        match (self, locale) {
            (Self::Lock, UiLocale::ZhCn) => "锁定屏幕",
            (Self::Suspend, UiLocale::ZhCn) => "待机睡眠",
            (Self::Logout, UiLocale::ZhCn) => "注销会话",
            (Self::Reboot, UiLocale::ZhCn) => "重新启动",
            (Self::PowerOff, UiLocale::ZhCn) => "关闭电源",
            (Self::Lock, UiLocale::EnUs) => "Lock Screen",
            (Self::Suspend, UiLocale::EnUs) => "Suspend",
            (Self::Logout, UiLocale::EnUs) => "Log Out",
            (Self::Reboot, UiLocale::EnUs) => "Reboot",
            (Self::PowerOff, UiLocale::EnUs) => "Power Off",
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
#[derive(Clone)]
pub enum UiEvent {
    // Surface visibility & navigation
    Surface {
        surface: ShellSurface,
        action: SurfaceAction,
    },
    OpenOmni(OmniMode),
    SetOmniMode(OmniMode),
    OpenQuickDeck(QuickDeckSection),
    SyncCompositorBlur,
    BarToggle,
    SetDockEdge(DockEdge),
    SetRailStyle {
        style: niridesk_ipc::RailStyle,
        show_telemetry: Option<bool>,
    },
    SetLocale(UiLocale),
    OpenStudioCard {
        tab: StudioTab,
        card_id: String,
    },
    OpenStudioWelcome,

    // Niri workspace & window commands
    FocusWorkspaceId(u64),
    FocusWorkspaceIndex(u8),
    StepWorkspace(i8),
    FocusWindow(u64),
    CloseWindow(u64),
    ToggleOverview,

    // Audio & Brightness
    SetVolumePercent(u16),
    StepVolume(i16),
    ToggleMute,
    ToggleMicMute,
    SetOveramp(bool),
    SelectSink(String),
    SetSinkInputVolume {
        stream_index: u32,
        percent: u16,
    },
    SetSinkInputMute {
        stream_index: u32,
        muted: bool,
    },
    MoveSinkInput {
        stream_index: u32,
        sink_name: String,
    },
    SetBrightnessPercent(u8),
    StepBrightness(i16),
    BrightnessUpdated(u8),
    ToggleNightLight,
    SetNightLight {
        enabled: bool,
        kelvin: Option<u32>,
    },
    ShowOsd(OsdPayload),
    WifiConnectNeedsAuth(String),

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
    RefreshWirelessBatteries,

    // Performance, Focus, Idle, Theme, Wallpaper, Capture
    CyclePerfMode,
    SetPerfMode(PerfMode),
    SetPerfModeAndAuto {
        mode: PerfMode,
        auto_enabled: Option<bool>,
    },
    TogglePerfAuto,
    SetPerfAuto(bool),
    ApplyDesktopMode(String),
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
    RefreshMprisPlayers,
    SelectMprisPlayer(String),
    MprisSeek {
        bus_name: Option<String>,
        position_us: i64,
    },
    MprisSeekRelative {
        bus_name: Option<String>,
        offset_us: i64,
    },
    MprisPlayerControl {
        bus_name: String,
        command: MediaCommand,
    },
    DynamicIslandRailClick,
    DynamicIslandRailHover(bool),
    DynamicIslandSurfaceHover(bool),
    DynamicIslandPromotePin,
    ToggleScreenRecord,
    TriggerOcrCapture,
    TriggerColorPick,
    OpenCastMenu,
    NiriCastsSynced(Vec<niridesk_sys::NiriCast>),
    CastSetWindow(Option<u64>),
    CastSetMonitor(Option<String>),
    CastClearTarget,
    CastStop(u64),
    CastStopAll,
    WorkspaceRename {
        name: String,
        workspace: Option<String>,
    },
    WorkspaceClearName {
        workspace: Option<String>,
    },

    // App launching & Clipboard actions
    LaunchDesktopApp {
        app: Box<DesktopAppEntry>,
        gpu_mode: GpuLaunchMode,
    },
    ActivateClipboardRow {
        row_id: i64,
        mime_type: String,
        auto_paste: bool,
    },
    LoadClipboardPreview(i64),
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
    CopyPlainText {
        text: String,
        toast_label: Option<String>,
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
    MarkNotificationRead(i64),
    MarkAllNotificationsRead,
    ClearAllNotifications,

    // Calendar Reminders (persisted in SQLite `calendar_reminders`)
    AddCalendarReminder {
        date_ymd: String,
        time_hhmm: Option<String>,
        title: String,
    },
    ToggleCalendarReminder(i64),
    DeleteCalendarReminder(i64),
    RefreshCalendarReminders,

    // Stage optical rail hover tooltip updates
    StageRailHoverChanged {
        target: Option<String>,
        anchor_x: i32,
        anchor_y: i32,
    },

    // Native SNI System Tray & DBusMenu
    TrayActivate {
        registered_id: String,
        x: i32,
        y: i32,
    },
    TraySecondaryActivate {
        registered_id: String,
        x: i32,
        y: i32,
    },
    TrayContextMenu {
        registered_id: String,
        x: i32,
        y: i32,
    },
    TrayScroll {
        registered_id: String,
        delta: i32,
        orientation: SniScrollOrientation,
    },
    TrayFetchMenu {
        registered_id: String,
        menu_path: String,
        x: i32,
        y: i32,
    },
    TrayMenuClick {
        registered_id: String,
        menu_path: String,
        item_id: i32,
    },

    // Native AI Assistant Drawer (`Mod+A`)
    AiNewConversation,
    AiSelectConversation(String),
    AiDeleteConversation(String),
    AiSubmitPrompt {
        prompt: String,
        attach_clipboard: bool,
        attach_diagnostics: bool,
    },
    AiCancelStream,
    AiStartStream {
        conversation_id: String,
        settings: Box<AiConnectionSettings>,
        messages: Vec<AiChatMessage>,
    },
    AiSaveWorkspaceConfig(Box<AiWorkspaceConfig>),

    // Session Power & Polkit
    ExecutePowerAction(PowerActionKind),
    SubmitPolkitAuth {
        username: String,
        cookie: String,
        password: SecretBytes,
    },
    CancelPolkitPrompt {
        cookie: String,
    },
    ReloadNotificationRules,
    ReloadRailLayout,
    RailCapsulesEvaluated(Vec<niridesk_sys::EvaluatedRailCapsule>),
    NiriConfigReloadFailed(String),

    // Async Backend Updates arriving onto GTK thread
    NiriUpdated(NiriLiveState),
    AudioUpdated(AudioSnapshot),
    NetworkUpdated {
        status: Option<NetworkStatus>,
        access_points: Vec<WifiAccessPoint>,
    },
    BluetoothUpdated(BluetoothSnapshot),
    WirelessBatteriesUpdated(WirelessBatterySnapshot),
    MprisUpdated(Option<MprisTrackInfo>),
    MprisPlayersUpdated(Vec<MprisTrackInfo>),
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
    PasskeyPromptRequested(crate::surfaces::passkey::PasskeyPromptRequest),
    PasskeyPromptCancelled(String),
    SubmitPasskeyAuth {
        request_id: String,
        secret: SecretBytes,
    },
    CancelPasskeyPrompt {
        request_id: String,
    },
    PasskeyAuthFinished {
        request_id: String,
        authorized: bool,
        error_message: Option<String>,
    },
    PerfOutcomeApplied {
        mode: PerfMode,
        recommended_dnd: Option<bool>,
    },
    TrayItemsUpdated(Vec<SniItemSnapshot>),
    TrayMenuFetched {
        registered_id: String,
        menu_path: String,
        root: TrayMenuNode,
    },
    AiStreamStarted {
        request_id: u64,
        conversation_id: String,
        cancel_handle: AiCancelHandle,
    },
    AiStreamChunk {
        request_id: u64,
        conversation_id: String,
        event: AiStreamEvent,
    },
    StudioProcessExited {
        pid: Option<u32>,
    },
    ScreenRecordingChanged {
        active: bool,
        elapsed_ms: u64,
        finished: Option<ScreenRecordingResult>,
        error: Option<String>,
    },
    OcrCaptureFinished(Result<OcrOutcome, String>),
    ColorPickFinished(Result<Option<(u8, u8, u8)>, String>),
    WallpaperBackdropUpdated {
        image_path: Option<PathBuf>,
        external_active: bool,
        fallback_notice: Option<(String, String)>,
    },
    WallpaperColorFieldReady {
        generation: Option<u64>,
        path: String,
        seeds_hex: Vec<String>,
        /// Optional 4-edge 95th-percentile relative luminance (`[top, bottom, left, right]`) in `0..=1000`.
        edge_luma_p95_permille: Option<[u16; 4]>,
        /// Optional mean relative luminance in `0..=1000` (feeds histogram scene-cut detection).
        mean_luma_permille: Option<u16>,
        /// Explicit upstream scene-cut signal emitted by `niridesk-wallpaperd` or first static load.
        scene_cut: bool,
    },
    WallpaperReloadDisplay,
    WallpaperDisplayUpdated(WallpaperDisplayPrefs),
    DesktopAppsUpdated(Vec<DesktopAppEntry>),
    MonitorsChanged,

    // Phase 2 M3: `niridesk-stage --role full` Optical Rail & UI Residence Policy
    StageRailStateChanged {
        active: bool,
    },
    StageRailAction(niridesk_ipc::stage::StageRailAction),
    StageNeedTrayIcon {
        item_id: String,
        icon_hash: u64,
        target_px: u16,
    },
    StageTooltipPush(Option<niridesk_ipc::stage::StageTooltipState>),
    SetStageUiResidencePolicy(niridesk_design::StageUiResidencePolicy),
}

/// Commands dispatched from the GTK4 main loop to the background Tokio `BackendWorker`.
#[derive(Debug)]
pub enum BackendCommand {
    FocusWorkspaceId(u64),
    FocusWorkspaceIndex(u8),
    StepWorkspace(i8),
    FocusWindow(u64),
    CloseWindow(u64),
    ToggleOverview,
    CastSetWindow(Option<u64>),
    CastSetMonitor(Option<String>),
    CastClearTarget,
    CastStop(u64),
    CastStopAll(Vec<u64>),
    WorkspaceRename {
        name: String,
        workspace: Option<String>,
    },
    WorkspaceClearName {
        workspace: Option<String>,
    },

    SetVolumePercent(u16),
    StepVolume(i16),
    ToggleMute,
    ToggleMicMute,
    SetOveramp(bool),
    SelectSink(String),
    SetSinkInputVolume {
        stream_index: u32,
        percent: u16,
    },
    SetSinkInputMute {
        stream_index: u32,
        muted: bool,
    },
    MoveSinkInput {
        stream_index: u32,
        sink_name: String,
    },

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
    RefreshWirelessBatteries,

    ApplyPerfMode {
        mode: PerfMode,
        auto_enabled: bool,
    },
    SetIdleInhibited(bool),
    MediaControl(MediaCommand),
    RefreshMpris,
    RefreshMprisPlayers,
    SelectMprisPlayer(String),
    MprisSeek {
        bus_name: Option<String>,
        position_us: i64,
    },
    MprisSeekRelative {
        bus_name: Option<String>,
        offset_us: i64,
    },
    MprisPlayerControl {
        bus_name: String,
        command: MediaCommand,
    },
    SampleHardwareOnce,

    PublishClipboard {
        mime_type: String,
        bytes: Vec<u8>,
        auto_paste_for_app: Option<Option<String>>,
    },
    ClearWaylandClipboard,

    WriteCrossAppThemePair {
        dark: Box<ResolvedTheme>,
        light: Box<ResolvedTheme>,
        active_is_dark: bool,
    },
    ReloadNiriConfig,
    ReloadPowerTimers,
    ReloadPerformancePolicy,
    ReloadRailLayout(Box<niridesk_sys::RailLayoutConfig>),
    RefreshDesktopApps,
    OpenStudio(Option<StudioTab>),
    OpenStudioCard {
        tab: StudioTab,
        card_id: String,
    },
    OpenStudioWelcome,
    CloseStudio,
    ExecutePower(PowerActionKind),
    AuthenticatePolkit {
        username: String,
        cookie: String,
        password: SecretBytes,
    },
    CancelPolkit {
        cookie: String,
    },

    WallpaperCycleNext,
    WallpaperApplyPath(String),
    WallpaperReloadDisplay,
    StageSyncWindowAdjacent(bool),
    StageSyncTheme(Box<niridesk_ipc::stage::StageRequest>),
    StageRequest(Box<niridesk_ipc::stage::StageRequest>),
    StageSyncRailState(Box<niridesk_ipc::stage::StageRailState>),
    StageUploadTrayIcon {
        icon_hash: u64,
        width: u16,
        height: u16,
        rgba_b64: String,
    },
    ToggleScreenRecord,
    RunScreenOcr {
        preferred_lang: Option<String>,
        delay_ms: u64,
    },
    RunColorPick {
        delay_ms: u64,
    },

    TrayActivate {
        registered_id: String,
        x: i32,
        y: i32,
    },
    TraySecondaryActivate {
        registered_id: String,
        x: i32,
        y: i32,
    },
    TrayContextMenu {
        registered_id: String,
        x: i32,
        y: i32,
    },
    TrayScroll {
        registered_id: String,
        delta: i32,
        orientation: SniScrollOrientation,
    },
    TrayFetchMenu {
        registered_id: String,
        menu_path: String,
        x: i32,
        y: i32,
    },
    TrayMenuClick {
        registered_id: String,
        menu_path: String,
        item_id: i32,
    },

    StartAiStream {
        request_id: u64,
        conversation_id: String,
        settings: Box<AiConnectionSettings>,
        messages: Vec<AiChatMessage>,
    },
    Shutdown(tokio::sync::oneshot::Sender<()>),
}

/// Current UNIX epoch timestamp in milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Format byte size cleanly with attached unit (`412B`, `14.2KiB`, `2.00MiB`)
/// so both `ZhCn` and `EnUs` copy validators treat it as a valid numeric measurement token.
pub fn format_bytes_human(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KiB", (bytes as f64) / 1024.0)
    } else {
        format!("{:.2}MiB", (bytes as f64) / (1024.0 * 1024.0))
    }
}

static CLOCK_TZ_OVERRIDE: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn clock_tz_slot() -> &'static RwLock<Option<String>> {
    CLOCK_TZ_OVERRIDE.get_or_init(|| RwLock::new(None))
}

/// Update the in-process clock display timezone override (`None` = follow live OS timezone).
/// Does NOT touch the process `TZ` environment variable so spawned child apps always inherit OS time.
pub fn set_clock_timezone_override(tz: Option<String>) {
    let clean = tz
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && is_valid_iana_timezone(s));
    if let Ok(mut guard) = clock_tz_slot().write() {
        *guard = clean;
    }
}

/// Return the active independent clock timezone override, or `None` when synced with OS timezone.
pub fn current_clock_timezone_override() -> Option<String> {
    clock_tz_slot().read().ok().and_then(|g| g.clone())
}

/// Resolve the active `glib::TimeZone` for status-bar clock, calendar drawer, and notification timestamps.
/// When synced with system timezone, reads `/etc/localtime` fresh so runtime OS timezone switches
/// take effect immediately without restarting `niridesk-shell`.
pub fn active_display_timezone() -> glib::TimeZone {
    if let Some(tz_id) = current_clock_timezone_override() {
        return glib::TimeZone::new(Some(&tz_id));
    }
    let sys_tz = read_system_timezone();
    if is_valid_iana_timezone(&sys_tz) {
        return glib::TimeZone::new(Some(&sys_tz));
    }
    glib::TimeZone::local()
}

/// Format a Unix timestamp in seconds as `HH:MM` in the active desktop clock display timezone.
pub fn format_unix_hhmm(unix_secs: i64) -> Option<String> {
    let utc = glib::DateTime::from_unix_utc(unix_secs).ok()?;
    let tz = active_display_timezone();
    let local = utc.to_timezone(&tz).ok()?;
    Some(format!("{:02}:{:02}", local.hour(), local.minute()))
}

/// Return current display-timezone `(year, month 1..=12, day 1..=31, weekday 1=Mon..=7=Sun, hour 0..=23, minute 0..=59)`.
pub fn local_clock_parts() -> (i32, i32, i32, i32, i32, i32) {
    let tz = active_display_timezone();
    if let Ok(dt) = glib::DateTime::now(&tz) {
        let (y, m, d) = dt.ymd();
        return (y, m, d, dt.day_of_week(), dt.hour(), dt.minute());
    }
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

/// Localized English weekday short label (`Mon`..`Sun`).
pub const fn weekday_en_short(iso_dow_1_to_7: i32) -> &'static str {
    match iso_dow_1_to_7 {
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        6 => "Sat",
        _ => "Sun",
    }
}

/// Strict single-language weekday short label for `locale`.
pub const fn weekday_short(iso_dow_1_to_7: i32, locale: UiLocale) -> &'static str {
    match locale {
        UiLocale::ZhCn => weekday_zh_short(iso_dow_1_to_7),
        UiLocale::EnUs => weekday_en_short(iso_dow_1_to_7),
    }
}

/// Localized English month short label (`Jan`..`Dec`).
pub const fn month_en_short(month_1_to_12: i32) -> &'static str {
    match month_1_to_12 {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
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

/// Step `(year, month, day)` by `delta_days` (`-1` or `+1`) across month boundaries cleanly.
pub fn step_calendar_day(year: i32, month: i32, day: u8, delta_days: i32) -> (i32, i32, u8) {
    let cur_max = days_in_month(year, month);
    let clamped_d = i32::from(day.clamp(1, cur_max));
    let next = clamped_d + delta_days;
    if next >= 1 && next <= i32::from(cur_max) {
        (year, month, next as u8)
    } else if next < 1 {
        let (py, pm) = step_year_month(year, month, -1);
        let pmax = days_in_month(py, pm);
        let pd = (i32::from(pmax) + next).clamp(1, i32::from(pmax)) as u8;
        (py, pm, pd)
    } else {
        let (ny, nm) = step_year_month(year, month, 1);
        let nmax = days_in_month(ny, nm);
        let nd = (next - i32::from(cur_max)).clamp(1, i32::from(nmax)) as u8;
        (ny, nm, nd)
    }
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
    let first_dow = iso_weekday(year, month, 1);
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

    collect_images_shallow(
        &niridesk_sys::default_local_wallpapers_dir(),
        &mut push_if_image,
    );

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
        candidates.push(cwd.join("niri/assets/niridesk-glass.svg"));
    }
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        candidates.push(cfg.join("niri/assets/miku/miku-01-mark.svg"));
        candidates.push(cfg.join("niri/assets/niridesk-glass.svg"));
    } else if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".config/niri/assets/miku/miku-01-mark.svg"));
        candidates.push(home.join(".config/niri/assets/niridesk-glass.svg"));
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

/// Clamp optional OKLCH hue nudge degrees to `MIN_HUE_NUDGE_DEG..=MAX_HUE_NUDGE_DEG` (`0.0` on non-finite/`None`).
pub fn clamp_hue_nudge_deg(raw: Option<f32>) -> f64 {
    raw.map_or(0.0, |v| {
        let f = f64::from(v);
        if f.is_finite() {
            f.clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
        } else {
            0.0
        }
    })
}

/// Clamp optional OKLCH chroma multiplier to `MIN_CHROMA_SCALE..=MAX_CHROMA_SCALE` (`1.0` on non-finite/`None`).
pub fn clamp_chroma_scale(raw: Option<f32>) -> f64 {
    raw.map_or(1.0, |v| {
        let f = f64::from(v);
        if f.is_finite() {
            f.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
        } else {
            1.0
        }
    })
}

/// Resolve a `(dark, light)` dynamic theme pair applying optional hue nudge and chroma scale via
/// [`solve_dynamic_theme_tuned`] while preserving `eye_care`, `reduced_motion`, `opacity_override`,
/// and `font_scale`.
pub fn resolve_dynamic_theme_pair_with_tuning(
    req: &DynamicThemeRequest,
    hue_nudge_deg: Option<f32>,
    chroma_scale: Option<f32>,
) -> (ResolvedTheme, ResolvedTheme) {
    let nudge = clamp_hue_nudge_deg(hue_nudge_deg);
    let scale = clamp_chroma_scale(chroma_scale);
    if nudge.abs() < 1e-6 && (scale - 1.0).abs() < 1e-6 {
        return resolve_dynamic_theme_pair(req);
    }
    let apply_meta = |mut t: ResolvedTheme| -> ResolvedTheme {
        t.eye_care = req.eye_care;
        t.reduced_motion = req.reduced_motion;
        t.opacity_override = req
            .opacity_override
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        let sanitized_scale = req
            .font_scale
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
            .unwrap_or(1.0);
        t.font_scale = sanitized_scale;
        let base_preset = default_preset();
        t.base_size_px =
            ((base_preset.typography.base_size_px * sanitized_scale) * 10.0).round() / 10.0;
        t.mono_size_pt =
            ((base_preset.typography.mono_size_pt * sanitized_scale) * 10.0).round() / 10.0;
        t
    };
    let dt = apply_meta(solve_dynamic_theme_tuned(
        req.seed,
        req.variant,
        ColorMode::Dark,
        req.eye_care,
        req.corner_profile,
        nudge,
        scale,
        req.optical_frost_ring,
    ));
    let lt = apply_meta(solve_dynamic_theme_tuned(
        req.seed,
        req.variant,
        ColorMode::Light,
        req.eye_care,
        req.corner_profile,
        nudge,
        scale,
        req.optical_frost_ring,
    ));
    (dt, lt)
}

/// Resolve both `(dark, light)` [`ResolvedTheme`] instances from `MigratedAppearanceState`
/// supporting both static presets and Phase 1B Dynamic Wallpaper palettes.
pub fn resolve_theme_pair_from_appearance(
    appearance: &niridesk_sys::apps_and_store::state_store::MigratedAppearanceState,
) -> (ResolvedTheme, ResolvedTheme) {
    let eye_care = EyeCareMode::from_slug(&appearance.eye_care).unwrap_or(EyeCareMode::Comfort);
    let opacity_override =
        resolve_opacity_override(appearance.opacity as f32, appearance.custom_opacity);
    let font_scale = appearance.font_scale;
    let valid_scale =
        (font_scale.is_finite() && (0.85..=1.35).contains(&font_scale)).then_some(font_scale);
    let corner_override = appearance
        .corner_profile
        .as_deref()
        .and_then(CornerProfile::from_slug);

    let (mut dark_theme, mut light_theme) = if appearance.dynamic_palette_active
        || parse_dynamic_preset_id(&appearance.preset).is_some()
    {
        let parsed = parse_dynamic_preset_id(&appearance.preset);
        let variant = appearance
            .dynamic_variant
            .as_deref()
            .and_then(DynamicVariant::from_slug)
            .or_else(|| parsed.map(|(v, _)| v))
            .unwrap_or(DynamicVariant::TonalSpot);
        let seed = appearance
            .wallpaper_seed
            .as_deref()
            .and_then(|s| Rgb::from_hex(s).ok())
            .or_else(|| parsed.map(|(_, s)| s))
            .or_else(|| {
                appearance
                    .dynamic_seeds
                    .first()
                    .and_then(|s| Rgb::from_hex(s).ok())
            })
            .unwrap_or_else(|| Rgb::hex("#39c5bb"));
        let base_preset = find_preset(&appearance.preset).unwrap_or_else(default_preset);
        let optical_frost_ring = appearance.optical_frost_ring.unwrap_or(true);
        let req = DynamicThemeRequest {
            seed,
            variant,
            mode: ColorMode::Dark,
            eye_care,
            corner_profile: corner_override.unwrap_or(base_preset.corner_profile),
            reduced_motion: appearance.reduced_motion,
            opacity_override,
            font_scale: valid_scale,
            optical_frost_ring,
        };
        resolve_dynamic_theme_pair_with_tuning(
            &req,
            appearance.hue_nudge_deg,
            appearance.chroma_scale,
        )
    } else {
        let preset = find_preset(&appearance.preset).unwrap_or_else(default_preset);
        let optical_frost_ring = appearance.optical_frost_ring.unwrap_or(false);
        let mut dt = preset
            .resolve_with_overrides(
                ColorMode::Dark,
                eye_care,
                appearance.reduced_motion,
                opacity_override,
                valid_scale,
            )
            .with_optical_frost_ring(optical_frost_ring);
        let mut lt = preset
            .resolve_with_overrides(
                ColorMode::Light,
                eye_care,
                appearance.reduced_motion,
                opacity_override,
                valid_scale,
            )
            .with_optical_frost_ring(optical_frost_ring);
        if let Some(cp) = corner_override {
            dt = dt.with_corner_profile(cp);
            lt = lt.with_corner_profile(cp);
        }
        (dt, lt)
    };

    let ui_font_override = (!appearance.font.trim().is_empty()
        && appearance.font != "Noto Sans CJK SC")
        .then_some(appearance.font.as_str());
    let mono_font_override = (!appearance.mono_font.trim().is_empty()
        && appearance.mono_font != "JetBrainsMono Nerd Font")
        .then_some(appearance.mono_font.as_str());
    let mono_size_override =
        ((appearance.mono_size - 11.5).abs() > 0.05).then_some(appearance.mono_size as f32);

    dark_theme = dark_theme
        .with_icon_theme(appearance.icon_theme.clone())
        .with_font_overrides(ui_font_override, mono_font_override, mono_size_override);
    light_theme = light_theme
        .with_icon_theme(appearance.icon_theme.clone())
        .with_font_overrides(ui_font_override, mono_font_override, mono_size_override);
    (dark_theme, light_theme)
}

/// Resolve initial `ResolvedTheme` from migrated `UserDesktopState`.
pub fn resolve_initial_theme(user_state: &UserDesktopState) -> ResolvedTheme {
    let (dark_theme, light_theme) = resolve_theme_pair_from_appearance(&user_state.appearance);
    if user_state.appearance.is_dark() {
        dark_theme
    } else {
        light_theme
    }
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
    pub wallpaper_display: WallpaperDisplayPrefs,
    pub desktop_apps: Vec<DesktopAppEntry>,
    pub desktop_apps_gen: u64,
    pub niri: NiriLiveState,
    /// Most recently focused non-NiriDesk business window ID (prevents focus-loss race on Cast menu click).
    pub last_focused_window_id: Option<u64>,
    pub audio: AudioSnapshot,
    pub network_status: Option<NetworkStatus>,
    pub wifi_aps: Vec<WifiAccessPoint>,
    pub wifi_scanning: bool,
    pub brightness_available: bool,
    pub bluetooth: BluetoothSnapshot,
    pub wireless_batteries: WirelessBatterySnapshot,
    pub mpris: Option<MprisTrackInfo>,
    pub mpris_synced_at: Option<Instant>,
    pub telemetry: Option<SystemTelemetrySnapshot>,
    pub tray_items: Vec<SniItemSnapshot>,
    pub ai_workspace: AiWorkspaceConfig,
    pub notif_rules: NotificationRuleEngine,
    pub rail_layout: niridesk_sys::RailLayoutConfig,
    pub evaluated_rail_capsules: Vec<niridesk_sys::EvaluatedRailCapsule>,
    pub recording_elapsed_ms: u64,
    pub next_notif_external_id: u32,
    pub sync_tag_to_ext_id: HashMap<String, u32>,
    pub ext_id_to_db_id: HashMap<u32, i64>,
    pub active_dbus_ext_ids: HashSet<u32>,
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
        let locale = UiLocale::from_code(&user_state.language.ui_language);

        let (ai_workspace, notif_rules, rail_layout) = if ephemeral {
            (
                AiWorkspaceConfig::default(),
                NotificationRuleEngine::default(),
                niridesk_sys::RailLayoutConfig::default(),
            )
        } else {
            let state_dir = state_root_dir();
            let ai_cfg = load_and_migrate_ai_workspace(&state_dir, &store)
                .map(|(cfg, _)| cfg)
                .unwrap_or_default();
            let rules = NotificationRuleEngine::load(Some(&store), None);
            let rail_cfg =
                niridesk_sys::RailLayoutConfig::load_from(&niridesk_sys::default_rail_layout_path());
            (ai_cfg, rules, rail_cfg)
        };

        let wallpaper_display = if ephemeral {
            WallpaperDisplayPrefs::default()
        } else {
            let wp_state = WallpaperStateFile::load_default();
            let sel_key = wp_state.selection.as_ref().map(|s| s.path.as_str());
            wp_state.effective_display_for(sel_key)
        };

        let (clock_sync_system_tz, clock_timezone) = if ephemeral {
            set_clock_timezone_override(None);
            (true, None)
        } else {
            let lang_cfg = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
            let eff_tz = lang_cfg.effective_clock_timezone().map(str::to_string);
            let sync = eff_tz.is_none();
            set_clock_timezone_override(eff_tz.clone());
            (sync, eff_tz)
        };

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
            locale,
            recording_active: false,
            tray_item_count: 0,
            running_window_count: 0,
            clock_sync_system_tz,
            clock_timezone,
            rail_style: user_state.appearance.rail_style,
            rail_show_telemetry: user_state.appearance.rail_show_telemetry,
            active_cast_count: 0,
            active_cast_dynamic: false,
            active_cast_summary: None,
            overview_open: false,
        };

        let initial_audio = AudioSnapshot {
            overamp_enabled: user_state.appearance.audio_overamp,
            ..AudioSnapshot::default()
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
            wallpaper_display,
            desktop_apps: Vec::new(),
            desktop_apps_gen: 0,
            niri: NiriLiveState::default(),
            last_focused_window_id: None,
            audio: initial_audio,
            network_status: None,
            wifi_aps: Vec::new(),
            wifi_scanning: false,
            brightness_available: true,
            bluetooth: BluetoothSnapshot::default(),
            wireless_batteries: WirelessBatterySnapshot::default(),
            mpris: None,
            mpris_synced_at: None,
            telemetry: None,
            tray_items: Vec::new(),
            ai_workspace,
            notif_rules,
            rail_layout,
            evaluated_rail_capsules: Vec::new(),
            recording_elapsed_ms: 0,
            next_notif_external_id: 1,
            sync_tag_to_ext_id: HashMap::new(),
            ext_id_to_db_id: HashMap::new(),
            active_dbus_ext_ids: HashSet::new(),
            omni_data_gen: 1,
            gtk_warnings: Vec::new(),
            last_dispatch_latency_us: 0,
        }
    }

    pub fn refresh_uptime(&mut self) {
        self.snapshot.uptime_ms =
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
    }

    #[inline]
    pub fn locale(&self) -> UiLocale {
        self.snapshot.locale
    }

    /// Return `true` when localized UI is Chinese (`zh_CN` default).
    #[inline]
    pub fn is_zh(&self) -> bool {
        self.snapshot.locale.is_zh()
    }

    pub fn reload_notification_rules(&mut self) {
        if self.ephemeral {
            if let Ok(rows) = self.store.load_notification_rule_rows() {
                let parsed = rows
                    .into_iter()
                    .filter_map(|j| serde_json::from_str(&j).ok())
                    .collect();
                self.notif_rules = NotificationRuleEngine::new(parsed);
            }
        } else {
            self.notif_rules = NotificationRuleEngine::load(Some(&self.store), None);
        }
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
    fn calendar_grid_day_stepping_and_archetype_cycle_are_exact() {
        assert_eq!(iso_weekday(2026, 12, 7), 1);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(step_calendar_day(2026, 12, 1, -1), (2026, 11, 30));
        assert_eq!(step_calendar_day(2026, 12, 31, 1), (2027, 1, 1));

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

    #[test]
    fn secret_bytes_redacts_debug_output_and_extracts_cleanly() {
        let secret = SecretBytes::new(b"hunter2-super-secret".to_vec());
        let dbg_str = format!("{secret:?}");
        assert!(!dbg_str.contains("hunter2"));
        assert!(dbg_str.contains("REDACTED"));
        assert!(dbg_str.contains("20 bytes"));

        let cmd = BackendCommand::AuthenticatePolkit {
            username: "niridesk".to_string(),
            cookie: "cookie-1".to_string(),
            password: secret.clone(),
        };
        let cmd_dbg = format!("{cmd:?}");
        assert!(!cmd_dbg.contains("hunter2"));
        assert!(cmd_dbg.contains("REDACTED"));

        let extracted = secret.into_vec();
        assert_eq!(extracted, b"hunter2-super-secret");
    }

    #[test]
    fn resolve_initial_theme_preserves_corner_profile_font_scale_and_icon_theme() {
        let mut user_state = UserDesktopState::default();
        user_state.appearance.preset = "niridesk_architectural".to_string();
        user_state.appearance.color_mode = "dark".to_string();
        user_state.appearance.eye_care = "standard".to_string();
        user_state.appearance.corner_profile = Some("soft_tactile".to_string());
        user_state.appearance.font_scale = 1.15;
        user_state.appearance.reduced_motion = true;
        user_state.appearance.icon_theme = Some("Tela-dark".to_string());
        user_state.appearance.opacity = 0.95;
        user_state.appearance.custom_opacity = Some(false);

        let resolved = resolve_initial_theme(&user_state);
        assert_eq!(resolved.preset_id, "niridesk_architectural");
        assert_eq!(resolved.corner_profile, CornerProfile::SoftTactile);
        assert!((resolved.font_scale - 1.15).abs() < 1e-4);
        assert!(resolved.reduced_motion);
        assert_eq!(resolved.opacity_override, None);
        assert_eq!(resolved.effective_icon_theme(), "Tela-dark");
    }

    #[test]
    fn resolve_initial_theme_ignores_legacy_opaque_default_without_flag() {
        let mut user_state = UserDesktopState::default();
        user_state.appearance.preset = "niridesk_architectural".to_string();
        user_state.appearance.opacity = 1.0;
        user_state.appearance.custom_opacity = None;
        assert_eq!(resolve_initial_theme(&user_state).opacity_override, None);

        // Legacy non-default opacity without `custom_opacity` is preserved.
        user_state.appearance.opacity = 0.84;
        assert_eq!(
            resolve_initial_theme(&user_state).opacity_override,
            Some(0.84)
        );

        // Explicit `custom_opacity: Some(false)` overrides even a non-default opacity.
        user_state.appearance.custom_opacity = Some(false);
        assert_eq!(resolve_initial_theme(&user_state).opacity_override, None);

        // Explicit `custom_opacity: Some(true)` honors `1.0`.
        user_state.appearance.opacity = 1.0;
        user_state.appearance.custom_opacity = Some(true);
        assert_eq!(
            resolve_initial_theme(&user_state).opacity_override,
            Some(1.0)
        );
    }

    #[test]
    fn dynamic_tuning_clamps_bounds_changes_palette_and_preserves_metadata() {
        assert_eq!(clamp_hue_nudge_deg(None), 0.0);
        assert_eq!(clamp_hue_nudge_deg(Some(f32::NAN)), 0.0);
        assert_eq!(clamp_hue_nudge_deg(Some(90.0)), MAX_HUE_NUDGE_DEG);
        assert_eq!(clamp_hue_nudge_deg(Some(-90.0)), MIN_HUE_NUDGE_DEG);
        assert_eq!(clamp_chroma_scale(None), 1.0);
        assert_eq!(clamp_chroma_scale(Some(f32::INFINITY)), 1.0);
        assert_eq!(clamp_chroma_scale(Some(3.0)), MAX_CHROMA_SCALE);
        assert_eq!(clamp_chroma_scale(Some(0.1)), MIN_CHROMA_SCALE);

        let mut base = UserDesktopState::default();
        base.appearance.dynamic_palette_active = true;
        base.appearance.wallpaper_seed = Some("#39c5bb".to_string());
        base.appearance.dynamic_variant = Some("tonal_spot".to_string());
        base.appearance.eye_care = "night_warm".to_string();
        base.appearance.reduced_motion = true;
        base.appearance.opacity = 0.88;
        base.appearance.custom_opacity = Some(true);
        base.appearance.font_scale = 1.15;

        let untuned = resolve_initial_theme(&base);

        let mut tuned = base.clone();
        tuned.appearance.hue_nudge_deg = Some(24.0);
        tuned.appearance.chroma_scale = Some(1.25);
        let resolved_tuned = resolve_initial_theme(&tuned);

        assert_ne!(
            resolved_tuned.roles.accent, untuned.roles.accent,
            "hue_nudge_deg + chroma_scale must change solved accent color"
        );
        assert_eq!(resolved_tuned.eye_care, EyeCareMode::NightWarm);
        assert!(resolved_tuned.reduced_motion);
        assert_eq!(resolved_tuned.opacity_override, Some(0.88));
        assert!((resolved_tuned.font_scale - 1.15).abs() < 1e-4);

        // Extreme out-of-range values clamp identically to MAX bounds.
        let mut max_tuned = base.clone();
        max_tuned.appearance.hue_nudge_deg = Some(MAX_HUE_NUDGE_DEG as f32);
        max_tuned.appearance.chroma_scale = Some(MAX_CHROMA_SCALE as f32);
        let mut over_tuned = base;
        over_tuned.appearance.hue_nudge_deg = Some(999.0);
        over_tuned.appearance.chroma_scale = Some(9.0);
        assert_eq!(
            resolve_initial_theme(&over_tuned).roles.accent,
            resolve_initial_theme(&max_tuned).roles.accent
        );
    }
}
