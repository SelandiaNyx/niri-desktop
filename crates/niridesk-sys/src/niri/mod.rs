//! Async Niri `>= 26.04` `$NIRI_SOCKET` client (`NiriClient`), event stream, and KDL config manager.
//!
//! Dynamically resolves `niri.*.sock` in `$XDG_RUNTIME_DIR` and `$XDG_CONFIG_HOME/niri/config.kdl`,
//! maintains `NiriLiveState` via auto-reconnecting `NiriEvent` streams, parses/searches `NiriKeybind`
//! trees, renders `DisplayOutputConfig`, and manages transactional `NiriSnapshotManager` rollbacks.
//! Does NOT own `/etc` OS tunables (`system_ops`/`kernel_tunables`) or custom keybind files (`system_identity.rs`).
//! Safety invariant: `atomic_write_kdl_validated` validates configs via `niri validate` before swapping.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

mod actions;
pub mod cast_review;
pub mod display;
mod edid_selector;
mod event_stream;
pub(crate) mod includes;
mod kdl_keybinds;
mod kdl_snapshot;
pub(crate) mod managed_leaf;
mod models;
pub(crate) mod reviewed_leaf;
mod socket_io;
mod socket_rpc;
pub mod workspace_session;

#[cfg(test)]
mod tests;

pub use actions::{NiriAction, NiriOutputAction};
pub use edid_selector::{
    EdidFallbackReason, OutputIdentityMode, OutputSelectorResolution, is_placeholder_edid_serial,
};
pub use event_stream::{NiriEvent, NiriLiveState, WorkspaceColumnPips, parse_niri_event};
pub use kdl_keybinds::{parse_niri_keybinds, search_keybinds};
pub(crate) use kdl_snapshot::validate_kdl_document;
pub use kdl_snapshot::{
    KdlBackup, KdlBackupDraft, KdlBackupIndex, KdlFileReview, KdlFileStatus, KdlRestoreReview,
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
}

/// Re-export of the canonical 17 Unicode Bidi override/isolate and zero-width format predicate.
pub(super) use crate::text_sanitize::is_bidi_or_invisible_format as is_bidi_or_format_char;

/// Require non-empty bytes free of ASCII control bytes (`< 0x20`, `0x7f`) and, when valid UTF-8,
/// free of Unicode control chars and the canonical 17 Bidi/zero-width format characters.
fn is_clean_path_osstr(val: &OsStr) -> bool {
    let bytes = val.as_bytes();
    !bytes.is_empty()
        && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        && val
            .to_str()
            .is_none_or(|s| !s.chars().any(|c| c.is_control() || is_bidi_or_format_char(c)))
}

fn is_valid_abs_env_dir(val: &OsStr) -> bool {
    if !is_clean_path_osstr(val) {
        return false;
    }
    let path = Path::new(val);
    path.is_absolute() && !path.components().any(|c| matches!(c, Component::ParentDir))
}

/// Validate a Niri Unix socket path (absolute, no `..`, no control or Bidi/format chars).
pub(super) fn is_valid_niri_socket_path(path: &Path) -> bool {
    is_valid_abs_env_dir(path.as_os_str()) && path.file_name().is_some()
}

/// Verify `path` is a non-symlink Unix domain socket owned by `effective_uid()` via `lstat`.
fn owned_unix_socket_mtime(path: &Path) -> Option<std::time::SystemTime> {
    let expected_uid = crate::fs_safe::effective_uid();
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_socket() || meta.uid() != expected_uid {
        return None;
    }
    Some(meta.modified().unwrap_or(std::time::UNIX_EPOCH))
}

/// Resolve `$NIRI_SOCKET` or locate the active `niri.*.sock` inside `$XDG_RUNTIME_DIR`.
pub fn resolve_niri_socket() -> Result<PathBuf, NiriError> {
    if let Some(sock) = env::var_os("NIRI_SOCKET").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(sock);
        if is_valid_niri_socket_path(&path) && owned_unix_socket_mtime(&path).is_some() {
            return Ok(path);
        }
    }

    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| is_valid_abs_env_dir(v))
        .map(PathBuf::from)
        .ok_or(NiriError::SocketNotFound)?;

    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let entries = fs::read_dir(&runtime_dir)?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("niri.") && name_str.ends_with(".sock") {
            let path = entry.path();
            if is_valid_niri_socket_path(&path)
                && let Some(modified) = owned_unix_socket_mtime(&path)
            {
                candidates.push((modified, path));
            }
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
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| is_valid_abs_env_dir(v)) {
        return PathBuf::from(xdg).join("niri/config.kdl");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| is_valid_abs_env_dir(v)) {
        return PathBuf::from(home).join(".config/niri/config.kdl");
    }
    PathBuf::from("/etc/niri/config.kdl")
}
