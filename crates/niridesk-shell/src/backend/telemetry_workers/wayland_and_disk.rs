//! Wayland clipboard/idle daemons and
//! `.desktop` directory mtime polling.
//!
//! # Responsibilities
//! - Spawns Wayland clipboard (`ext-data-control-v1` / `zwlr-data-control-v1`) and idle watchers
//!   (`ext-idle-notify-v1`).
//! - Computes XDG `.desktop` directory mtimes for live Omni-Ray refresh.
//!
//! # Non-Responsibilities
//! - Does NOT call Niri IPC actions directly (`niri_actions.rs`).

use std::env;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use std::sync::Arc;

use niridesk_sys::{LogindManager, NiriClient, UserDesktopState};
use niridesk_wayland::{
    ClipboardDaemonHandle, ClipboardEvent, IdleEvent, IdlePowerSchedule, IdleStage,
    IdleWatcherHandle,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::state::{ClipboardBudget, SecretBytes, UiEvent};

use super::super::launchers::SessionLockerHandle;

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
        if let ClipboardEvent::SelectionCaptured { mime_type, bytes, .. } = event
            && let Some(packet) = budget.reserve(SecretBytes::new(bytes))
        {
            return ui_tx.send(UiEvent::WaylandClipboardCaptured {
                mime_type,
                packet: Arc::new(packet),
            }).is_ok();
        }

        // A secret, cleared or discarded selection is still a change of intent.
        // Coalesce invalidations without queueing the discarded bytes.
        if let Ok(ticket) = Arc::clone(&changed).try_acquire_owned() {
            return ui_tx.send(UiEvent::ClipboardInvalidated(Arc::new(ticket))).is_ok();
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

pub(super) fn start_idle_watcher(
    ephemeral: bool,
    user_state: &UserDesktopState,
    niri_idle: Option<NiriClient>,
    logind_idle: Option<LogindManager>,
    locker: SessionLockerHandle,
    mut inh_rx: watch::Receiver<bool>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<IdleWatcherHandle> {
    if ephemeral || env::var_os("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    let schedule = IdlePowerSchedule {
        lock_timeout: (user_state.power.lock_minutes > 0)
            .then(|| Duration::from_secs(u64::from(user_state.power.lock_minutes) * 60)),
        dpms_off_timeout: (user_state.power.screen_minutes > 0)
            .then(|| Duration::from_secs(u64::from(user_state.power.screen_minutes) * 60)),
        suspend_timeout: (user_state.power.suspend_minutes > 0)
            .then(|| Duration::from_secs(u64::from(user_state.power.suspend_minutes) * 60)),
        lock_ignores_inhibitors: false,
    };
    // Only the consumer needs async D-Bus and Niri I/O. Keep the Wayland
    // polling thread independent from the shell's choice of runtime.
    let (idle_tx, mut idle_rx) = mpsc::unbounded_channel();
    match IdleWatcherHandle::spawn(schedule, move |ev| idle_tx.send(ev).is_ok()) {
        Ok(handle) => {
            bg_tasks.push(tokio::spawn(async move {
                while let Some(ev) = idle_rx.recv().await {
                    if matches!(ev, IdleEvent::Resumed(IdleStage::DpmsOff)) {
                        if let Some(ref niri) = niri_idle {
                            let _ = niri.set_monitors_powered(true).await;
                        }
                        continue;
                    }
                    if *inh_rx.borrow_and_update() {
                        continue;
                    }
                    match ev {
                        IdleEvent::Idled(IdleStage::Lock) => {
                            locker.spawn_detached();
                        }
                        IdleEvent::Idled(IdleStage::DpmsOff) => {
                            if let Some(ref niri) = niri_idle {
                                let _ = niri.set_monitors_powered(false).await;
                            }
                        }
                        IdleEvent::Idled(IdleStage::Suspend) => {
                            if let Some(ref lg) = logind_idle {
                                let _ = lg.suspend().await;
                            }
                        }
                        _ => {}
                    }
                }
            }));
            Some(handle)
        }
        Err(err) => {
            tracing::debug!(?err, "Wayland ext-idle-notify-v1 watcher unavailable");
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
        for fallback in [
            "/usr/local/share/applications",
            "/usr/share/applications",
        ] {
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
