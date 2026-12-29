//! Commands dispatched from the GTK4 main loop to the background Tokio `BackendWorker`.
//!
//! - **What this file owns**: The `BackendCommand` enum covering compositor IPC, audio,
//!   night-light, connectivity, MPRIS, hardware telemetry, clipboard, cross-app theme sync,
//!   Studio lifecycle, Polkit auth, wallpaper/stage control, screen capture, SNI tray actions,
//!   AI streaming, and graceful shutdown.
//! - **Explicitly does NOT own**: GTK4 main-loop UI events (`ui_event.rs`) or command execution
//!   logic (`backend/`).
//! - **Safety invariants**: Heavy payloads are boxed to bound enum stack size. `Debug` is safe
//!   to format because Polkit passwords travel exclusively inside redacted [`SecretBytes`].

use niridesk_design::ResolvedTheme;
use niridesk_ipc::{MediaCommand, PerfMode, StudioTab};
use niridesk_sys::{AiChatMessage, AiConnectionSettings, SniScrollOrientation};

use super::types::{PowerActionKind, SecretBytes};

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
        packet: crate::state::ClipboardPacket,
        intent: crate::state::ClipboardIntent,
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
        cancel: niridesk_sys::AiCancelHandle,
        request_id: u64,
        conversation_id: String,
        settings: Box<AiConnectionSettings>,
        messages: Vec<AiChatMessage>,
    },
    Shutdown(tokio::sync::oneshot::Sender<()>),
}
