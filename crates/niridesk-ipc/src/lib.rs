//! Shared binary (`bincode`) & JSON (`serde_json`) Unix domain socket RPC and event protocol
//! for the NiriDesk native Wayland desktop suite.

pub mod framing;
pub mod nested;
pub mod renderer;
use niridesk_fs::real_uid as current_uid;

/// Shell wire types and compatibility exports for default local socket paths.
pub mod protocol {
    pub use niridesk_fs::sockets::{DEFAULT_SOCKET_NAME, default_socket_path};
    pub use niridesk_protocol::shell::*;
}

/// Stage messages do not depend on this asynchronous transport.
pub mod stage {
    pub use niridesk_fs::sockets::{
        DEFAULT_STAGE_SOCKET_FILENAME, default_stage_socket_path, resolve_default_stage_socket_path,
    };
    pub use niridesk_protocol::stage::*;
}
pub mod transport;
pub mod wallpaper;
mod wallpaper_result;
pub use wallpaper_result::WallpaperResult;

pub use framing::{
    FRAME_HEADER_LEN, FRAME_MAGIC, IpcError, MAX_FRAME_BYTES, WireCodec, decode_frame_from_slice,
    decode_payload, encode_frame_to_vec, encode_payload, read_frame, write_frame,
};
pub use protocol::{
    DEFAULT_SOCKET_NAME, DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, ErrorCode,
    MediaCommand, MonkeyAction, MonkeyProbeReport, OsdPayload, PROTOCOL_VERSION, PerfMode,
    PerformanceAction, PerformanceReview, PerformanceSettings, PerformanceUndo, PowerProfile, PowerStatus,
    SceneAction, SceneAwake, SceneGoal, SceneNight, ScenePart, SceneParts, ScenePower, SceneProfile,
    SceneReview, SceneSettings, SceneStage,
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
    IpcClient, IpcEventStream, IpcServerHandle, PrivateListener, bind_unix_listener, spawn_ipc_server,
    spawn_ipc_server_with_shutdown,
};

#[cfg(test)]
mod tests;
