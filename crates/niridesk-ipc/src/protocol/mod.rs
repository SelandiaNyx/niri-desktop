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

mod rpc_messages;
mod surfaces_and_snapshot;
mod ui_enums;

use std::env;
use std::path::PathBuf;

pub use self::rpc_messages::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, RpcRequestEnvelope,
    RpcResponseEnvelope,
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

/// Default Unix domain socket filename inside `$XDG_RUNTIME_DIR`.
pub const DEFAULT_SOCKET_NAME: &str = "niridesk-shell.sock";

/// Resolve `$XDG_RUNTIME_DIR/niridesk-shell.sock`, falling back to `/run/user/<uid>/niridesk-shell.sock`.
pub fn default_socket_path() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join(DEFAULT_SOCKET_NAME);
    }
    // SAFETY: `getuid()` is thread-safe, infallible, and takes no pointers.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/run/user/{uid}")).join(DEFAULT_SOCKET_NAME)
}
