//! High-level UI and internal event bus routed to the GTK4 main-loop coordinator (`events::ui_event`).
//!
//! - **What this file owns**: The `UiEvent` enum carrying surface transitions, compositor
//!   actions, audio/brightness/connectivity commands, notification/calendar events, SNI tray
//!   interactions, AI drawer streaming events, Polkit/Passkey prompts, and Stage rail updates.
//! - **Explicitly does NOT own**: Event dispatch handlers (`daemon/ui_events/`) or background
//!   Tokio worker commands (`backend_command.rs`).
//! - **Safety invariants**: `UiEvent` intentionally omits `Debug` and carries credentials only
//!   inside `SecretBytes` (zeroized across full allocation capacity on drop).

use std::path::PathBuf;
use std::sync::Arc;

use niridesk_ipc::{
    DockEdge, MediaCommand, OsdPayload, PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale,
};
use niridesk_sys::{
    AiStreamEvent, AiWorkspaceConfig,
    AudioSnapshot, BluetoothSnapshot, DesktopAppEntry, GpuLaunchMode, MprisTrackInfo,
    NetworkStatus, NiriLiveState, OcrOutcome, PolkitAuthPrompt, ScreenRecordingResult,
    SniItemSnapshot, SniScrollOrientation, SystemTelemetrySnapshot, TrayMenuNode,
    WallpaperDisplayPrefs, WifiAccessPoint, WirelessBatterySnapshot,
};

use super::types::{OmniMode, PowerActionKind, QuickDeckSection, SecretBytes};
use crate::notifications_dbus::{IncomingDbusNotification, NotificationCloseReason};

/// Saving, loading and undoing are distinct intents. No success is displayed
/// before a matching worker reply replaces the active workspace.
#[derive(Clone)]
pub enum WorkspaceEdit {
    Save(Box<AiWorkspaceConfig>),
    Undo,
    Reload,
}

/// High-level UI & internal events routed to the GTK4 main-loop coordinator.
#[derive(Clone)]
pub enum UiEvent {
    /// Wake-up only. The non-cloneable callback remains in the bounded storage port.
    StorageReady,
    ClipboardUnavailable,
    AutoPasteSkipped,
    // Surface visibility & navigation
    Surface { surface: ShellSurface, action: SurfaceAction },
    OpenOmni(OmniMode),
    SetOmniMode(OmniMode),
    OpenQuickDeck(QuickDeckSection),
    SyncCompositorBlur,
    BarToggle,
    SetDockEdge(DockEdge),
    SetRailStyle { style: niridesk_ipc::RailStyle, show_telemetry: Option<bool> },
    SetLocale(UiLocale),
    OpenStudioCard { tab: StudioTab, card_id: String },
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
    ApplyAudio(Result<niridesk_sys::audio::AudioChange, niridesk_sys::audio::AudioIssue>),
    PreviewAudio(niridesk_sys::audio::AudioAction),
    SetBrightnessPercent(Option<niridesk_sys::BrightnessKey>, u8),
    StepBrightness(Option<niridesk_sys::BrightnessKey>, i16),
    RefreshBrightness,
    BrightnessUpdated(niridesk_sys::BrightnessFeedback),
    ToggleNightLight,
    SetNightLight { enabled: bool, kelvin: Option<u32> },
    ShowOsd(OsdPayload),

    // Shell can refresh the cache or ask for a scan. Radio changes and
    // connections require a freshly bound Studio review, never an SSID.
    RefreshWifiCache,
    RefreshWifiScan(u64),
    RefreshBluetooth,
    RefreshWirelessBatteries,

    // Performance, Focus, Idle, Theme, Wallpaper, Capture
    CyclePerfMode,
    SetPerfMode(PerfMode),
    SetPerfModeAndAuto { mode: PerfMode, auto_enabled: Option<bool> },
    TogglePerfAuto,
    SetPerfAuto(bool),
    ApplyDesktopMode(String),
    ToggleDnd,
    ToggleIdleInhibit,
    CycleArchetypeTheme,
    ToggleDarkLight,
    ReloadTheme { preset: Option<String>, dark: Option<bool> },
    CycleWallpaper,
    SetWallpaper(String),
    MediaControl(MediaCommand),
    RefreshMprisPlayers,
    SelectMprisPlayer(String),
    MprisSeek { bus_name: Option<String>, position_us: i64 },
    MprisSeekRelative { bus_name: Option<String>, offset_us: i64 },
    MprisPlayerControl { bus_name: String, command: MediaCommand },
    DynamicIslandRailClick,
    DynamicIslandRailHover(bool),
    DynamicIslandSurfaceHover(bool),
    DynamicIslandPromotePin,
    ToggleScreenRecord,
    TriggerOcrCapture,
    TriggerColorPick,
    OpenCastMenu,
    CastClearTarget,
    CastStop {
        source: niridesk_sys::niri::cast_review::CastReview,
        session_id: u64,
    },
    CastStopAll,
    CastFinished(&'static str),
    WorkspaceRename { name: String, workspace: Option<String> },
    WorkspaceClearName { workspace: Option<String> },

    // App launching & Clipboard actions
    LaunchDesktopApp { app: Box<DesktopAppEntry>, gpu_mode: GpuLaunchMode },
    ActivateClipboardRow {
        row_id: i64,
        mime_type: String,
        auto_paste: bool,
    },
    LoadClipboardPreview(i64),
    ExpandSnippet { key: String, template: String },
    EditSnippet(niridesk_sys::apps_and_store::SnippetCommand),
    TogglePinClipboard { row_id: i64, pinned: bool },
    DeleteClipboardRow(i64),
    ClearClipboardHistory,
    CopyTextAndClose { text: String, label: String },
    CopyPlainText { text: String, toast_label: Option<String> },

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
    TrayActivate { registered_id: String, x: i32, y: i32 },
    TraySecondaryActivate { registered_id: String, x: i32, y: i32 },
    TrayContextMenu { registered_id: String, x: i32, y: i32 },
    TrayScroll { registered_id: String, delta: i32, orientation: SniScrollOrientation },
    TrayFetchMenu { registered_id: String, menu_path: String, x: i32, y: i32 },
    TrayMenuClick { registered_id: String, menu_path: String, item_id: i32 },

    // Native AI Assistant Drawer (`Mod+A`)
    AiNewConversation,
    AiSelectConversation(String),
    AiDeleteConversation(String),
    AiSubmitPrompt {
        prompt: String,
        attach_diagnostics: bool,
    },
    AiCancelStream,
    AiPage { id: String, before: Option<i64> },
    AiSaveWorkspaceConfig(WorkspaceEdit),

    // Session Power & Polkit
    ExecutePowerAction(PowerActionKind),
    SubmitPolkitAuth {
        username: String,
        cookie: String,
        password: SecretBytes,
    },
    CancelPolkitPrompt { cookie: String },
    ReloadNotificationRules,
    ReloadRailLayout,
    RailCapsulesEvaluated(Vec<niridesk_sys::EvaluatedRailCapsule>),
    NiriConfigReloadFailed(String),

    // Async Backend Updates arriving onto GTK thread
    NiriUpdated(NiriLiveState),
    AudioUpdated(AudioSnapshot),
    AudioCompleted {
        action: niridesk_sys::audio::AudioAction,
        outcome: Box<niridesk_sys::audio::AudioOutcome>,
    },
    NetworkUpdated {
        status: Option<NetworkStatus>,
        access_points: Vec<WifiAccessPoint>,
        cache: crate::state::WifiCache,
        scan: Option<bool>,
    },
    BluetoothUpdated(BluetoothSnapshot),
    WirelessBatteriesUpdated(WirelessBatterySnapshot),
    MprisUpdated(Option<MprisTrackInfo>),
    MprisPlayersUpdated(Vec<MprisTrackInfo>),
    HardwareSampled(SystemTelemetrySnapshot),
    WaylandClipboardCaptured { mime_type: String, packet: Arc<crate::state::ClipboardPacket> },
    ClipboardInvalidated(Arc<tokio::sync::OwnedSemaphorePermit>),
    TextPublished {
        revision: u64,
        packet: Arc<crate::state::ClipboardPacket>,
        notice: Option<OsdPayload>,
    },
    DbusNotificationArrived {
        notif: Box<IncomingDbusNotification>,
        assigned_id: u32,
        lease: crate::notifications_dbus::NotificationLease,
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
    SubmitPasskeyAuth { request_id: String, secret: SecretBytes },
    CancelPasskeyPrompt { request_id: String },
    PasskeyAuthFinished {
        request_id: String,
        authorized: bool,
        error_message: Option<String>,
    },
    PerfOutcomeApplied {
        outcome: niridesk_sys::PerfTransitionOutcome,
        preserve_quiet: bool,
        announce: bool,
        applied: Option<Arc<tokio::sync::Notify>>,
    },
    PerfUnavailable,
    TrayItemsUpdated(Vec<SniItemSnapshot>),
    TrayMenuFetched {
        registered_id: String,
        menu_path: String,
        root: TrayMenuNode,
    },
    AiStreamBatch {
        request_id: u64,
        conversation_id: String,
        events: Vec<AiStreamEvent>,
        credit: Arc<tokio::sync::OwnedSemaphorePermit>,
    },
    StudioProcessExited { pid: Option<u32> },
    ScreenRecordingChanged {
        active: bool,
        elapsed_ms: u64,
        finished: Option<ScreenRecordingResult>,
        error: Option<String>,
    },
    OcrCaptureFinished(Result<OcrOutcome, String>),
    ColorPickFinished(Result<Option<(u8, u8, u8)>, String>),
    /// A pre-decoded immutable frame. The permit bounds queued images until
    /// the main thread has consumed the event or discarded its entire queue.
    WallpaperPrepared {
        image_path: PathBuf,
        texture: gdk4::Texture,
        credit: Arc<tokio::sync::OwnedSemaphorePermit>,
        fallback_notice: Option<(String, String)>,
    },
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
    /// Only a confirmed video load can publish the playing media path.
    WallpaperVideoPlaying(String),
    /// A failed request must never displace a newer selection.
    WallpaperRequestFinished {
        request: u64,
        result: niridesk_ipc::WallpaperResult,
    },
    WallpaperReloadDisplay,
    WallpaperDisplayUpdated(WallpaperDisplayPrefs),
    DesktopAppsUpdated(Vec<DesktopAppEntry>),
    MonitorsChanged,

    // Phase 2 M3: `niridesk-stage --role full` Optical Rail & UI Residence Policy
    StageRailStateChanged { active: bool },
    /// A positive, same-peer reply for an unselected initial background.
    StageDefaultBackdropReady,
    StageRailAction(niridesk_ipc::stage::StageRailAction),
    StageNeedTrayIcon { item_id: String, icon_hash: u64, target_px: u16 },
    StageTooltipPush(Option<niridesk_ipc::stage::StageTooltipState>),
    SetStageUiResidencePolicy(niridesk_design::StageUiResidencePolicy),
}
