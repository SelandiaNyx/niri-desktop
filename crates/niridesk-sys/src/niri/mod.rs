//! Async Niri `>= 26.04` `$NIRI_SOCKET` client (`NiriClient`), event stream, and KDL config manager.
//!
//! Dynamically resolves `niri.*.sock` in `$XDG_RUNTIME_DIR` and `$XDG_CONFIG_HOME/niri/config.kdl`,
//! maintains `NiriLiveState` via auto-reconnecting `NiriEvent` streams, parses/searches `NiriKeybind`
//! trees, renders `DisplayOutputConfig`, and manages transactional `NiriSnapshotManager` rollbacks.
//! Does NOT own `/etc` OS tunables (`system_ops`/`kernel_tunables`) or custom keybind files (`system_identity.rs`).
//! Safety invariant: `atomic_write_kdl_validated` validates configs via `niri validate` before swapping.

use std::env;
use std::fs;
use std::path::PathBuf;

use thiserror::Error;

mod actions;
mod edid_selector;
mod event_stream;
mod kdl_keybinds;
mod kdl_snapshot;
mod models;
mod socket_rpc;

#[cfg(test)]
mod tests;

pub use actions::{NiriAction, NiriOutputAction};
pub use edid_selector::{
    EdidFallbackReason, OutputIdentityMode, OutputSelectorResolution, is_placeholder_edid_serial,
};
pub use event_stream::{NiriEvent, NiriLiveState, WorkspaceColumnPips, parse_niri_event};
pub use kdl_keybinds::{parse_niri_keybinds, search_keybinds};
pub use kdl_snapshot::{
    NiriSnapshotManager, atomic_write_kdl_validated, render_display_settings_kdl,
    validate_niri_config,
};
pub use models::{
    ConfigSnapshotMeta, DisplayOutputConfig, LayoutSwitchTarget, NiriCast, NiriCastKind,
    NiriCastTarget, NiriKeybind, NiriKeyboardLayouts, NiriLayerSurface, NiriLogicalOutput,
    NiriOutput, NiriOutputMode, NiriOverviewState, NiriTimestamp, NiriWindow, NiriWindowLayout,
    NiriWorkspace, WorkspaceReference,
};
pub use socket_rpc::{NiriClient, unwrap_niri_envelope};

#[derive(Debug, Error)]
pub enum NiriError {
    #[error("NIRI_SOCKET not found in environment or XDG_RUNTIME_DIR")]
    SocketNotFound,

    #[error("Niri socket I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Niri JSON wire error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Niri compositor error: {0}")]
    Compositor(String),

    #[error("unexpected Niri wire response: {0}")]
    UnexpectedResponse(String),

    #[error("Niri KDL validation failed: {0}")]
    ValidationFailed(String),

    #[error("snapshot not found: {0}")]
    SnapshotNotFound(String),
}

/// Resolve `$NIRI_SOCKET` or locate the active `niri.*.sock` inside `$XDG_RUNTIME_DIR`.
pub fn resolve_niri_socket() -> Result<PathBuf, NiriError> {
    if let Some(sock) = env::var_os("NIRI_SOCKET").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(sock);
        if path.exists() {
            return Ok(path);
        }
    }

    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or(NiriError::SocketNotFound)?;

    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let entries = fs::read_dir(&runtime_dir)?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("niri.") && name_str.ends_with(".sock") {
            let path = entry.path();
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            candidates.push((modified, path));
        }
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates
        .into_iter()
        .map(|(_, p)| p)
        .next()
        .ok_or(NiriError::SocketNotFound)
}

/// Resolve the default Niri root config file respecting `$XDG_CONFIG_HOME`.
pub fn default_niri_config_path() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("niri/config.kdl");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".config/niri/config.kdl");
    }
    PathBuf::from("/etc/niri/config.kdl")
}
