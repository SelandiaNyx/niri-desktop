//! Canonical IPC wire schema (`PROTOCOL_VERSION = 1`) shared by `niridesk-shell`,
//! `niridesk-ctl`, and `niridesk-studio`.
//!
//! ## Submodules
//! - `ui_enums`: `UiLocale`, `DockEdge`, `RailStyle`, `StudioTab`, `is_valid_studio_card_id`, `PerfMode`.
//! - `surfaces_and_snapshot`: `MediaCommand`, `OsdPayload`, `SurfaceAction`, `ShellSurface`,
//!   `MonkeyAction`, `MonkeyProbeReport`, `ShellStateSnapshot`.
//! - `rpc_messages`: `DaemonRequest`, `ErrorCode`, `DaemonResponse`, `DaemonEvent`, RPC envelopes.
//!
//! Does NOT own wire byte framing (`framing.rs`), Unix socket transport (`transport.rs`), or daemon handlers.
//! Invariant: pure serializable types and slug/locale parsers with backward-compatible serde aliases.

mod performance;
mod rpc_messages;
mod scenes;
mod surfaces_and_snapshot;
mod ui_enums;

pub use self::performance::{PerformanceAction, PerformanceReview, PerformanceSettings, PerformanceUndo, PowerProfile, PowerStatus};
pub use self::rpc_messages::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, RailPlacementStatus, RpcRequestEnvelope,
    RpcResponseEnvelope, WallpaperIntent, WallpaperPresentation,
};
pub use self::scenes::{
    SceneAction, SceneAwake, SceneGoal, SceneNight, ScenePart, SceneParts, ScenePower,
    SceneProfile, SceneReview, SceneSettings, SceneStage,
};
pub use self::surfaces_and_snapshot::{
    MediaCommand, MonkeyAction, MonkeyProbeReport, OsdPayload, ShellStateSnapshot, ShellSurface,
    SurfaceAction,
};
pub use self::ui_enums::{
    DockEdge, PerfMode, RailStyle, StudioTab, UiLocale, is_valid_studio_card_id,
};

/// Current binary/JSON wire protocol version.
pub const PROTOCOL_VERSION: u8 = 1;
