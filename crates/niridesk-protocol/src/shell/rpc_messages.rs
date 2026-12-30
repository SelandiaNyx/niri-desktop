//! RPC request/response/event enums and correlation envelopes for `$XDG_RUNTIME_DIR/niridesk-shell.sock`.

use serde::{Deserialize, Serialize};

use super::surfaces_and_snapshot::{
    MediaCommand, MonkeyAction, MonkeyProbeReport, OsdPayload, ShellStateSnapshot, ShellSurface,
    SurfaceAction,
};
use super::ui_enums::{DockEdge, PerfMode, RailStyle, StudioTab, UiLocale};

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
    /// Legacy scene navigation. Opens Studio for review without mutating state.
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
    /// Optional protocol-1 extension. Read language.json only. Keep this
    /// appended so older request discriminants never change. Old servers
    /// can reject it without causing any second, mutating request.
    ReloadLanguage,
    /// Optional protocol-1 extension. The opaque key belongs to a live
    /// display, never a path or bus number. Refresh cannot change selection.
    BrightnessTarget {
        key: [u8; 32],
        select: bool,
    },
    /// Protocol-1 extension. Re-read night-light.json without persisting
    /// anything. A peer unaware of this variant never receives a fallback edit.
    ReloadNightLight,
    /// New clients never retry a refused review using a legacy setter.
    Performance(super::PerformanceAction),
    /// Re-read only the exact saved appearance revision. No file writes,
    /// language, clock, audio, wallpaper selection or power-policy reloads.
    ReloadAppearance {
        revision: [u8; 32],
    },
    /// Review the saved day/night appearance plan. A plain reload preserves
    /// manual appearance until the next window. Only resume projects it now.
    ReloadDayNightSchedule {
        revision: [u8; 32],
        resume: bool,
    },
    /// Request a preview or confirm its single-use ticket.
    Scene(super::SceneAction),
    /// Inspect, or reload, only the reviewed placement document. A read
    /// never mutates the active Stage or another rail setting.
    RailPlacement {
        revision: [u8; 32],
        apply: bool,
    },
    /// Studio can only apply the layout it just reviewed, including undo.
    ReloadRailLayoutReviewed {
        revision: [u8; 32],
    },
    /// Inspect the current session without starting or stopping a recording.
    GetScreenRecording,
    /// Only the session Studio actually reviewed may be changed. Keep these
    /// variants at the end so legacy toggles retain their wire ordinals.
    SetScreenRecording {
        active: bool,
        revision: [u8; 16],
        /// A start needs the exact reviewed settings. A stop must never
        /// depend on the continued availability of the preferences file.
        settings: Option<[u8; 32]>,
    },
    /// Append-only wire extension. The Shell reads the document itself,
    /// checks its revision and queries the compositor for active outputs.
    WallpaperReviewed {
        revision: [u8; 32],
        intent: WallpaperIntent,
    },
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
    /// Static interactive layer namespace when GTK has received keyboard focus.
    /// Never includes a window title or text entered into a control.
    KeyboardFocus {
        namespace: Option<String>,
    },
    PerformanceReview(super::PerformanceReview),
    SceneReview(super::SceneReview),
    /// Current process only. No user state or environment is returned.
    ProbeSession {
        pid: u32,
        ephemeral: bool,
    },
    RailPlacement(RailPlacementStatus),
    /// Shell accepted this exact layout. Does not claim physical presentation.
    RailLayoutLoaded {
        revision: [u8; 32],
    },
    /// The revision changes on every transition and daemon restart. Only a
    /// verified stop carries a path and nonzero size. A status read, an
    /// idempotent request or an ephemeral simulation cannot certify a save.
    ScreenRecording {
        active: bool,
        revision: [u8; 16],
        output_path: String,
        duration_ms: u64,
        file_size_bytes: u64,
    },
    /// Selections advance the saved revision. A replay must echo the same
    /// version twice. No media path or display identifier is returned.
    WallpaperApplied {
        requested: [u8; 32],
        current: [u8; 32],
        presentation: WallpaperPresentation,
    },
}

/// An explicit retry may reload the same media. Preferences request a live
/// update when the existing global source still matches. Only a new choice
/// or a playlist step may change the persisted selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperIntent {
    Apply,
    Preferences,
    Choose {
        path: String,
    },
    Next,
    /// Sorted, unique, active connectors seen in Studio at confirmation.
    /// Only this request can submit independent output rules.
    Layout {
        outputs: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperPresentation {
    Global,
    Independent { active: u32, offline: u32 },
    Display,
    Preferences,
}

/// Distinguish saved settings from the currently submitted Stage surfaces.
/// Appending the request and response keeps prior Bincode ordinals stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RailPlacementStatus {
    Applied,
    Fallback,
    Hidden,
    Inactive,
    NotLoaded,
    Changed,
    Unconfirmed,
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
