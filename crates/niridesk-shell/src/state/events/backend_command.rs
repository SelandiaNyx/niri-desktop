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

use niridesk_ipc::{MediaCommand, StudioTab};
use niridesk_sys::{AiChatMessage, AiConnectionSettings, SniScrollOrientation};

use super::types::{PowerActionKind, SecretBytes};
use crate::state::{TrayDestination, TrayMenuRequest};
use std::sync::Arc;

/// A direct path or the next item in the live playlist. The catalog is a
/// fallback for local backgrounds when no scanned playlist is available.
#[derive(Debug)]
pub enum WallpaperChoice {
    Path(String),
    Next { catalog: Option<String> },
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
    WorkspaceRename {
        name: String,
        workspace: Option<String>,
    },
    WorkspaceClearName {
        workspace: Option<String>,
    },

    // Only a snapshot-bound device or stream can reach native commands.
    ApplyAudio(niridesk_sys::audio::AudioChange),
    SetOveramp(bool),
    SetNightLight {
        enabled: bool,
        kelvin: u32,
    },

    // Only the explicit scan button may issue an active request.
    RequestWifiScan(u64),
    RefreshNetwork,

    // Bluetooth state is read-only. Device and power reviews belong to Studio.
    RefreshBluetooth,
    RefreshWirelessBatteries,

    Performance(super::PerformanceRequest),
    // Observation is side-effect free. A transition compares the current
    // owner before acquiring, transferring or releasing a single lock.
    ReviewIdle {
        change: Option<(niridesk_ipc::SceneAwake, niridesk_ipc::SceneAwake)>,
        reply: tokio::sync::oneshot::Sender<Option<niridesk_ipc::SceneAwake>>,
    },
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

    ReloadNiriConfig,
    ReloadPowerTimers,
    ReloadPerformancePolicy,
    StageOutputs {
        focused: Option<String>,
        activated: bool,
    },
    RailPlacement {
        revision: [u8; 32],
        apply: bool,
        reply: tokio::sync::oneshot::Sender<niridesk_ipc::DaemonResponse>,
    },
    ReloadRailLayout(u64, Box<niridesk_sys::RailLayoutConfig>),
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

    WallpaperReviewed {
        revision: [u8; 32],
        intent: niridesk_ipc::protocol::WallpaperIntent,
        reply: tokio::sync::oneshot::Sender<niridesk_ipc::DaemonResponse>,
    },
    WallpaperSelect {
        choice: WallpaperChoice,
        request: u64,
        reply: Option<tokio::sync::oneshot::Sender<niridesk_ipc::WallpaperResult>>,
    },
    WallpaperReloadDisplay {
        reply: Option<tokio::sync::oneshot::Sender<niridesk_ipc::WallpaperResult>>,
    },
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
    RecordingCall {
        request: Box<niridesk_ipc::DaemonRequest>,
        reply: tokio::sync::oneshot::Sender<niridesk_ipc::DaemonResponse>,
    },
    PrepareRecordingShutdown(tokio::sync::oneshot::Sender<bool>),
    RunScreenOcr {
        preferred_lang: Option<String>,
        delay_ms: u64,
    },
    RunColorPick {
        delay_ms: u64,
    },

    TrayActivate {
        target: TrayDestination,
        x: i32,
        y: i32,
    },
    TraySecondaryActivate {
        target: TrayDestination,
        x: i32,
        y: i32,
    },
    TrayContextMenu {
        request: Arc<TrayMenuRequest>,
    },
    TrayScroll {
        target: TrayDestination,
        delta: i32,
        orientation: SniScrollOrientation,
    },
    TrayFetchMenu {
        request: Arc<TrayMenuRequest>,
    },
    TrayMenuClick {
        request: Arc<TrayMenuRequest>,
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
