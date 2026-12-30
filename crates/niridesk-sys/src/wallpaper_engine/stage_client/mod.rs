//! Native `niridesk-stage` NDJSON IPC client & daemon session manager.
//!
//! # Responsibilities
//! - Re-exports the pure wire types from `niridesk_ipc::stage` without adding `niridesk-stage` as
//!   a Cargo dependency (preventing `-lEGL -lGLESv2 -lwayland-egl` leakage into `niridesk-lock` or
//!   `niridesk-ctl`).
//! - Submodules:
//!   - `helpers`: `is_stage_supported_image`, `to_stage_display_prefs`, bounded NDJSON
//!     framing helpers.
//!   - `client`: async Tokio [`StageClient`] & [`StageSubscriber`].
//!   - `session`: [`ActiveStageState`], [`StageSession`] state & metadata/control IPC wrappers.
//!   - `session_spawn`: FD-hygienic auto-spawn, event subscriber loop, `send_load`, and shutdown.
//!
//! # Non-Responsibilities
//! - Does NOT own `niridesk-wallpaperd` (`wallpaperd_client.rs`), `wallpaper.json` persistence
//!   (`state.rs`), or top-level cross-renderer switching (`controller.rs`).
//!
//! # Safety & Invariants
//! - Socket identity is bound to a live pidfd. Only launched children may receive shutdown.
//! - Never sends `SIGSTOP` to `niridesk-stage`; only clean IPC `Shutdown` (or `SIGTERM` fallback
//!   for self-spawned daemons).

mod client;
mod helpers;
mod placement;
mod session;
mod session_spawn;
#[cfg(test)]
mod tests;

pub use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, MAX_STAGE_TRAY_ICON_PX, StageDisplayPrefs, StageEvent,
    StageOsdState, StageOsdTone, StageOutputInfo, StageRailAction, StageRailApp,
    StageRailOutputPolicy, StageRailState, StageRailTrayItem, StageRailWorkspace, StageRequest,
    StageResponse, StageRole, StageTooltipState, StageWallpaperFitMode, decode_rgba_base64,
    default_stage_socket_path, encode_rgba_base64,
};

pub use self::client::{StageClient, StageSubscriber};
pub use placement::RailPlacementProbe;
pub(crate) use self::helpers::to_stage_display_prefs;
pub use self::helpers::is_stage_supported_image;
pub(crate) use self::session::StageSession;
