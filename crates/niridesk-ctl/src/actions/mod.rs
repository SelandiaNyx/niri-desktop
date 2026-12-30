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
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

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

    // The dispatcher has already localized and sanitized the diagnostic.
    // Preserve the typed code for callers without printing the Rust enum.
    #[error("{message}")]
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

    #[error(
        "lock failed: daemon unreachable ({daemon_reason}) and no fallback locker binary found"
    )]
    LockFallbackUnavailable { daemon_reason: String },

    #[error("color picker failed: {0}")]
    ColorPick(String),

    #[error("monkey suite failed: {0}")]
    Monkey(String),

    // Export failures are already localized and must not echo external text.
    #[error("{0}")]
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
            ("niridesk/language.json", &["ui_language", "locale"][..]),
            ("niridesk/appearance.json", &["locale", "ui_language"][..]),
        ] {
            let path = state_base.join(rel);
            if let Some(raw) = read_string_bounded(&path, 256 * 1024, true)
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

/// Zero-TOCTOU non-blocking bounded UTF-8 file reader shared across `niridesk-ctl::actions`
/// (keeps `niridesk-ctl` free of `niridesk-sys`).
pub(super) fn read_string_bounded(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> Option<String> {
    let flags = libc::O_NONBLOCK | if reject_symlink { libc::O_NOFOLLOW } else { 0 };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let cap = usize::try_from(meta.len())
        .unwrap_or(max_bytes)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

#[cfg(test)]
mod tests {
    use super::read_string_bounded;
    use std::fs;

    #[test]
    fn read_string_bounded_enforces_symlink_dir_and_size_limits() {
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-ctl-bounded-read-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let regular = tmp.join("ok.json");
        fs::write(&regular, r#"{"ok":true}"#).unwrap();
        let link = tmp.join("link.json");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        let huge = tmp.join("huge.json");
        fs::write(&huge, vec![b'a'; 128]).unwrap();

        assert_eq!(
            read_string_bounded(&regular, 64, true).as_deref(),
            Some(r#"{"ok":true}"#)
        );
        assert_eq!(read_string_bounded(&link, 64, true), None);
        assert_eq!(
            read_string_bounded(&link, 64, false).as_deref(),
            Some(r#"{"ok":true}"#)
        );
        assert_eq!(read_string_bounded(&tmp, 64, false), None);
        assert_eq!(read_string_bounded(&huge, 64, true), None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn strict_exec_and_path_lookup_reject_relative_traversal_and_controls() {
        use super::launcher::{find_executable_in_path, is_strict_executable_file};
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!(
            "niridesk-ctl-path-sec-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bin_dir = tmp.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let ok_bin = bin_dir.join("goodtool");
        fs::write(&ok_bin, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&ok_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let search = format!(
            ".:relative/dir:{}/bin/../bin:{}",
            tmp.display(),
            bin_dir.display()
        );
        assert_eq!(
            find_executable_in_path("goodtool", Some(&search)).as_deref(),
            Some(ok_bin.as_path())
        );
        // Only relative or traversal PATH entries must resolve to None.
        let bad_search = format!(".:relative/dir:{}/bin/../bin", tmp.display());
        assert_eq!(find_executable_in_path("goodtool", Some(&bad_search)), None);
        assert_eq!(
            find_executable_in_path("../goodtool", Some(bin_dir.to_str().unwrap())),
            None
        );
        assert_eq!(
            find_executable_in_path("-flag", Some(bin_dir.to_str().unwrap())),
            None
        );
        assert_eq!(
            find_executable_in_path(".", Some(bin_dir.to_str().unwrap())),
            None
        );
        assert_eq!(
            find_executable_in_path("..", Some(bin_dir.to_str().unwrap())),
            None
        );
        assert_eq!(
            find_executable_in_path("good\ntool", Some(bin_dir.to_str().unwrap())),
            None
        );
        assert_eq!(
            find_executable_in_path("good\u{202E}tool", Some(bin_dir.to_str().unwrap())),
            None
        );

        assert!(is_strict_executable_file(&ok_bin));
        assert!(!is_strict_executable_file(std::path::Path::new(
            "relative/goodtool"
        )));
        assert!(!is_strict_executable_file(&tmp.join("bin/../bin/goodtool")));
        assert!(!is_strict_executable_file(std::path::Path::new(
            "/bin/ls\n"
        )));

        let _ = fs::remove_dir_all(&tmp);
    }
}
