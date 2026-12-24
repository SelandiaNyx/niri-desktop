//! Pure-Rust NDJSON Unix-domain socket IPC protocol contract for `niridesk-stage`.
//!
//! # Responsibilities
//! - Re-exports all wire types, constants, base64 RGBA8 helpers, and private per-user socket
//!   resolution helpers shared between `niridesk-stage`, `niridesk-sys`, `niridesk-shell`, and
//!   `niridesk-ctl`:
//!   - [`types`]: socket resolution, base64 RGBA8 codec, [`StageRole`], [`StageWallpaperFitMode`],
//!     [`StageDisplayPrefs`].
//!   - [`rail`]: [`StageRailWorkspace`], [`StageRailApp`], [`StageRailUiIcon`],
//!     [`StageRailTrayItem`], [`StageRailCapsule`], [`StageRailState`], [`StageRailAction`].
//!   - [`overlays`]: [`StageOsdTone`], [`StageOsdState`], [`StageTooltipState`],
//!     [`StageRailOutputPolicy`], [`StageOutputInfo`].
//!   - [`protocol`]: [`StageRequest`], [`StageResponse`], [`StageEvent`].
//!
//! # Non-Responsibilities
//! - Does NOT depend on `tokio`, spawn threads, bind sockets, or decode images (so
//!   `niridesk-stage` can consume this module with zero async runtime threads).
//! - Does NOT define `niridesk-shell`'s binary RPC framing (`framing.rs` / `protocol.rs`).
//!
//! # Safety & Invariants
//! - All socket path resolution strictly checks `$XDG_RUNTIME_DIR`, then verified owner-only
//!   `0700` `/run/user/<uid>`, then `$XDG_STATE_HOME/niridesk-stage/`, then
//!   `$HOME/.local/state/niridesk-stage/` (or `getpwuid_r`). Never `/tmp`.
//! - Single NDJSON request line cap is [`MAX_STAGE_IPC_LINE_BYTES`] (`64 KiB`).

mod overlays;
mod protocol;
mod rail;
mod types;

#[cfg(test)]
mod tests;

pub use overlays::{
    DEFAULT_STAGE_OSD_TIMEOUT_MS, MAX_STAGE_OSD_TIMEOUT_MS, MIN_STAGE_OSD_TIMEOUT_MS,
    StageOsdState, StageOsdTone, StageOutputInfo, StageRailOutputPolicy, StageTooltipState,
};
pub use protocol::{StageEvent, StageRequest, StageResponse};
pub use rail::{
    CANONICAL_STAGE_END_CONTROLS, MAX_STAGE_END_CONTROL_SLOTS, MAX_STAGE_RAIL_APPS,
    MAX_STAGE_RAIL_CAPSULES, MAX_STAGE_RAIL_TRAY_ITEMS, MAX_STAGE_RAIL_UI_ICONS,
    MAX_STAGE_RAIL_WORKSPACES, StageRailAction, StageRailApp, StageRailCapsule, StageRailState,
    StageRailTrayItem, StageRailUiIcon, StageRailWorkspace,
};
pub use types::{
    DEFAULT_STAGE_BG_COLOR, DEFAULT_STAGE_SOCKET_FILENAME, MAX_STAGE_ICON_PIXELS,
    MAX_STAGE_IPC_LINE_BYTES, MAX_STAGE_TRAY_ICON_PX, StageDisplayPrefs, StageRole,
    StageWallpaperFitMode, decode_rgba_base64, default_stage_socket_path, encode_rgba_base64,
    resolve_default_stage_socket_path,
};
