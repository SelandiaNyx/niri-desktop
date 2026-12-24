//! Sensitive credential wrapper, shell surface mode enums, `UiEvent`, and `BackendCommand`.
//!
//! - **What this file owns**: `SecretBytes` (volatile-zeroized on drop, redacted `Debug`),
//!   `QuickDeckSection`, `OmniMode`, `PowerActionKind`, the GTK4 main-loop `UiEvent` enum, and
//!   the background Tokio `BackendCommand` enum.
//! - **Explicitly does NOT own**: Calendar math (`time_calendar.rs`), wallpaper/theme resolution
//!   (`theme_catalog.rs`), or mutable runtime state (`model.rs`).
//! - **Safety invariants**: `SecretBytes::drop` scrubs every byte via `ptr::write_volatile` +
//!   `SeqCst` compiler fence so sensitive passphrases never linger in freed heap memory or logs.

use std::path::PathBuf;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::{
    DockEdge, MediaCommand, OsdPayload, PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
use niridesk_sys::{
    AiCancelHandle, AiChatMessage, AiConnectionSettings, AiStreamEvent, AiWorkspaceConfig,
    AudioSnapshot, BluetoothSnapshot, DesktopAppEntry, GpuLaunchMode, MprisTrackInfo,
    NetworkStatus, NiriLiveState, OcrOutcome, PolkitAuthPrompt, ScreenRecordingResult,
    SniItemSnapshot, SniScrollOrientation, SystemTelemetrySnapshot, TrayMenuNode,
    WallpaperDisplayPrefs, WifiAccessPoint, WirelessBatterySnapshot,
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
