//! `NiriEvent` variants matching the `niri-ipc 26.4.0` `"EventStream"` wire contract.
//!
//! Preserves the 3-event screencast contract (`CastsChanged`, `CastStartedOrChanged`,
//! `CastStopped { stream_id }`) and forward-compatible `Unknown(Value)` fallback.
//! Does NOT perform JSON decoding (`parser.rs`) or mutate live state (`state.rs`).

use serde_json::Value;

use super::super::models::{
    NiriCast, NiriKeyboardLayouts, NiriTimestamp, NiriWindow, NiriWindowLayout, NiriWorkspace,
};

/// Event variants emitted by Niri 26.04 `"EventStream"`, with forward-compatible `Unknown` fallback.
#[derive(Debug, Clone, PartialEq)]
pub enum NiriEvent {
    WorkspacesChanged {
        workspaces: Vec<NiriWorkspace>,
    },
    WorkspaceActivated {
        id: u64,
        focused: bool,
    },
    WorkspaceActiveWindowChanged {
        workspace_id: u64,
        active_window_id: Option<u64>,
    },
    WorkspaceUrgencyChanged {
        id: u64,
        urgent: bool,
    },
    WindowsChanged {
        windows: Vec<NiriWindow>,
    },
    WindowOpenedOrChanged {
        window: NiriWindow,
    },
    WindowClosed {
        id: u64,
    },
    WindowFocusChanged {
        id: Option<u64>,
    },
    WindowFocusTimestampChanged {
        id: u64,
        focus_timestamp: Option<NiriTimestamp>,
    },
    WindowUrgencyChanged {
        id: u64,
        urgent: bool,
    },
    WindowLayoutsChanged {
        changes: Vec<(u64, NiriWindowLayout)>,
    },
    KeyboardLayoutsChanged {
        keyboard_layouts: NiriKeyboardLayouts,
    },
    KeyboardLayoutSwitched {
        idx: u8,
    },
    OverviewOpenedOrClosed {
        is_open: bool,
    },
    OutputsChanged,
    ConfigLoaded {
        failed: bool,
    },
    ScreenshotCaptured {
        path: Option<String>,
    },
    /// Full replacement of active screencast streams from Niri 26.04 `EventStream`.
    CastsChanged {
        casts: Vec<NiriCast>,
    },
    /// Single screencast stream inserted or updated (keyed by `stream_id`).
    CastStartedOrChanged {
        cast: NiriCast,
    },
    /// Single screencast stream stopped (carries `stream_id`, NOT `session_id`).
    CastStopped {
        stream_id: u64,
    },
    /// Unknown or future Niri 26.x EventStream variant ignored safely without breaking the stream.
    Unknown(Value),
}
