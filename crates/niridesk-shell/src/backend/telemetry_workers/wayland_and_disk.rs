//! Wayland clipboard daemon and
//! `.desktop` directory mtime polling.
//!
//! # Responsibilities
//! - Spawns Wayland clipboard (`ext-data-control-v1` / `zwlr-data-control-v1`).
//! - Computes XDG `.desktop` directory mtimes for live Omni-Ray refresh.
//!
//! # Non-Responsibilities
//! - Does NOT call Niri IPC actions directly (`niri_actions.rs`).

use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use niridesk_wayland::{ClipboardDaemonHandle, ClipboardEvent};
use tokio::sync::mpsc;

use crate::state::{ClipboardBudget, SecretBytes, UiEvent};

pub(super) fn start_clipboard_daemon(
    allow_compositor_connect: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) -> Option<ClipboardDaemonHandle> {
    if !allow_compositor_connect || env::var_os("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    let budget = ClipboardBudget::default();
    let changed = Arc::new(tokio::sync::Semaphore::new(1));
    match ClipboardDaemonHandle::spawn(move |event| {
        if let ClipboardEvent::SelectionCaptured {
            mime_type, bytes, ..
        } = event
            && let Some(packet) = budget.reserve(SecretBytes::new(bytes))
        {
            return ui_tx
                .send(UiEvent::WaylandClipboardCaptured {
                    mime_type,
                    packet: Arc::new(packet),
                })
                .is_ok();
        }

        // A secret, cleared or discarded selection is still a change of intent.
        // Coalesce invalidations without queueing the discarded bytes.
        if let Ok(ticket) = Arc::clone(&changed).try_acquire_owned() {
            return ui_tx
                .send(UiEvent::ClipboardInvalidated(Arc::new(ticket)))
                .is_ok();
        }
        !ui_tx.is_closed()
    }) {
        Ok(handle) => Some(handle),
        Err(err) => {
            tracing::debug!(?err, "Wayland clipboard daemon unavailable");
            None
        }
    }
}

pub(super) fn desktop_dir_mtimes() -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut dirs = Vec::new();
    if let Some(data_home) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(data_home);
        dirs.push(base.join("applications"));
        dirs.push(base.join("flatpak/exports/share/applications"));
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(home).join(".local/share");
        dirs.push(base.join("applications"));
        dirs.push(base.join("flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    if let Some(data_dirs) = env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
        for raw in env::split_paths(&data_dirs) {
            let candidate = raw.join("applications");
            if !dirs.contains(&candidate) {
                dirs.push(candidate);
            }
        }
    } else {
        for fallback in ["/usr/local/share/applications", "/usr/share/applications"] {
            let p = PathBuf::from(fallback);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs.into_iter()
        .map(|dir| {
            let mtime = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
            (dir, mtime)
        })
        .collect()
}
