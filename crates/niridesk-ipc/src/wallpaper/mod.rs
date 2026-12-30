//! NDJSON Unix-domain socket IPC protocol (`$XDG_RUNTIME_DIR/niridesk-wallpaperd.sock`),
//! async server bridge, and ergonomic `WallpaperdClient` / `WallpaperdSubscriber`.
//!
//! ## Submodules
//! - `paths_and_types`: private socket resolution, `IpcError`, and serde request/response/event types.
//! - `server`: `bind_private_socket`, bounded NDJSON framing helpers, and `run_ipc_server`.
//! - `client`: `WallpaperdClient` and persistent `WallpaperdSubscriber`.
//! - `tests`: protocol round-trip and private socket bind unit tests.

pub use niridesk_protocol::wallpaper::{
    DEFAULT_CROSSFADE_MS, MANAGED_VERSION, MAX_CROSSFADE_MS, ManagedAssignment, ManagedChange,
    ManagedOutput, ManagedPhase, ManagedRequest, ManagedState, MediaKind, WallpaperFitMode,
    WallpaperLayer,
};

mod client;
mod paths_and_types;
mod server;
#[cfg(test)]
mod tests;

pub use self::client::{WallpaperdClient, WallpaperdSubscriber};
pub use self::paths_and_types::{
    DEFAULT_SOCKET_FILENAME, DaemonStatus, IncomingIpcCommand, IpcError, IpcRequest, IpcResponse,
    LoadRequest, OutputStatus, SetFitModeRequest, WallpaperEvent, default_socket_path,
    normalize_output_target, resolve_default_socket_path,
};
pub use self::server::{bind_new_private_socket, bind_private_socket, run_ipc_server};
