//! Native sub-millisecond RPC execution, bulletproof session lock fallback,
//! zero-Python `execvp` app launcher, native `niri msg pick-color` swatch pipeline,
//! pure single-language (`zh_CN` / `en_US`) human output formatting, and live IPC event watcher.
//!
//! Decomposed into cohesive leaf submodules:
//! - `dispatch`: CLI invocation routing, lock-screen daemon/fallback orchestration, and event streaming.
//! - `launcher`: Zero-Python `execvp` app discovery, `mimeapps.list` resolution, and terminal wrapping.
//! - `color_picker`: `niri msg --json pick-color` parsing, OSD swatch dispatch, and `wl-copy` sync.
//! - `format_human`: Strict single-language (`zh_CN` / `en_US`) terminal formatting for responses/events.
//!
//! This `mod.rs` owns ONLY shared error/data types, `resolve_active_cli_locale`, and backward-compatible
//! `pub use` re-exports.

mod color_picker;
mod dispatch;
mod format_human;
mod launcher;

use std::env;
use std::fs;
use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use serde::Serialize;
use thiserror::Error;

pub use color_picker::{
    dispatch_picked_color_to_shell, format_picked_color_osd_label, parse_niri_picked_color,
};
pub use dispatch::{execute_invocation, prepare_lock_with_fallback, resolve_lock_fallback_binary};
pub use format_human::{
    format_cast_status_human, format_event_human, format_perf_status_human,
    format_record_status_human, format_response_human,
};
pub use launcher::{find_executable_in_path, resolve_launch_plan};

/// Execution errors returned by `niridesk-ctl`.
#[derive(Debug, Error)]
pub enum CtlError {
    #[error("IPC transport error ({socket}): {source}")]
    Ipc {
        socket: PathBuf,
        source: niridesk_ipc::IpcError,
    },

    #[error("daemon returned error [{code:?}]: {message}")]
    Daemon {
        code: niridesk_ipc::ErrorCode,
        message: String,
    },

    #[error("no installed executable found for '{category}' (searched: {candidates})")]
    AppNotFound {
        category: &'static str,
        candidates: String,
    },

    #[error("failed to exec '{program}': {source}")]
    ExecFailed {
        program: String,
        source: std::io::Error,
    },

    #[error("lock failed: daemon unreachable ({daemon_reason}) and no fallback locker binary found")]
    LockFallbackUnavailable { daemon_reason: String },

    #[error("color picker failed: {0}")]
    ColorPick(String),

    #[error("monkey suite failed: {0}")]
    Monkey(String),

    #[error("doctor diagnostics failed: {0}")]
    Doctor(String),
}

/// Resolved zero-Python `execvp` launch plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Parsed RGB color (`0..=255`) from `niri msg --json pick-color`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PickedColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Outcome of `prepare_lock_with_fallback` before/when invoking fallback binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockOutcome {
    LockedViaDaemon,
    ExecFallback(PathBuf),
}

/// Resolve the active single-language [`UiLocale`] from `$NIRIDESK_LOCALE`, persisted
/// `language.json` / `appearance.json`, or POSIX environment variables.
pub fn resolve_active_cli_locale() -> UiLocale {
    if let Ok(explicit) = env::var("NIRIDESK_LOCALE")
        && let Some(parsed) = UiLocale::try_from_code(&explicit)
    {
        return parsed;
    }

    if let Some(state_base) = env::var_os("XDG_STATE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
    {
        for (rel, keys) in [
            (
                "niridesk/language.json",
                &["ui_language", "locale"][..],
            ),
            (
                "niridesk/appearance.json",
                &["locale", "ui_language"][..],
            ),
        ] {
            let path = state_base.join(rel);
            if let Ok(meta) = fs::symlink_metadata(&path)
                && !meta.file_type().is_symlink()
                && meta.is_file()
                && let Ok(raw) = fs::read_to_string(&path)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                for &key in keys {
                    if let Some(code) = val.get(key).and_then(serde_json::Value::as_str)
                        && let Some(loc) = UiLocale::try_from_code(code)
                    {
                        return loc;
                    }
                }
            }
        }
    }

    UiLocale::from_env()
}
