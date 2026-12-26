//! Shared binary (`bincode`) & JSON (`serde_json`) Unix domain socket RPC and event protocol
//! for the NiriDesk native Wayland desktop suite.

pub mod framing;
pub mod protocol;
pub mod stage;
pub mod transport;

pub use framing::{
    FRAME_HEADER_LEN, FRAME_MAGIC, IpcError, MAX_FRAME_BYTES, WireCodec, decode_frame_from_slice,
    decode_payload, encode_frame_to_vec, encode_payload, read_frame, write_frame,
};
pub use protocol::{
    DEFAULT_SOCKET_NAME, DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode,
    MediaCommand, MonkeyAction, MonkeyProbeReport, OsdPayload, PROTOCOL_VERSION, PerfMode,
    RailStyle, RpcRequestEnvelope, RpcResponseEnvelope, ShellStateSnapshot, ShellSurface,
    StudioTab, SurfaceAction, UiLocale, default_socket_path, is_valid_studio_card_id,
};
pub use stage::{
    DEFAULT_STAGE_BG_COLOR, DEFAULT_STAGE_OSD_TIMEOUT_MS, DEFAULT_STAGE_SOCKET_FILENAME,
    MAX_STAGE_IPC_LINE_BYTES, MAX_STAGE_OSD_TIMEOUT_MS, MIN_STAGE_OSD_TIMEOUT_MS,
    StageDisplayPrefs, StageEvent, StageOsdState, StageOsdTone, StageOutputInfo,
    StageRailOutputPolicy, StageRequest, StageResponse, StageRole, StageTooltipState,
    StageWallpaperFitMode, default_stage_socket_path, resolve_default_stage_socket_path,
};
pub use transport::{
    IpcClient, IpcEventStream, IpcServerHandle, bind_unix_listener, spawn_ipc_server,
    spawn_ipc_server_with_shutdown,
};

#[cfg(test)]
mod tests;

pub(crate) fn current_uid() -> u32 {
    // SAFETY: `getuid()` is thread-safe, infallible, and takes no pointers.
    unsafe { libc::getuid() }
}

/// Reject empty, relative, `..`-containing, or ASCII-control directory paths from env vars.
pub(crate) fn is_safe_socket_dir(path: &std::path::Path) -> bool {
    !path.as_os_str().is_empty()
        && path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && !path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .any(|&b| b < 0x20 || b == 0x7f)
}
