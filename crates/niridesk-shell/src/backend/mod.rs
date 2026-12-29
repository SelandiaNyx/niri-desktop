//! Asynchronous Tokio backend hub facade connecting `niridesk_sys` and `niridesk_wayland`
//! subsystems to the GTK4 main loop without ever blocking UI responsiveness.
//!
//! Decomposed into cohesive production submodules + unit tests under
//! `crates/niridesk-shell/src/backend/`:
//! - `worker`: `BackendRuntime`, [`run_backend_worker`], cancel-safe `tokio::select!` loop, and
//!   ordered [`shutdown_backend_resources`].
//! - `cmd_dispatch`: exhaustive `BackendCommand` router executed by `worker`.
//! - `rail_capsule`: declarative Spatial Rail status capsule polling worker.
//! - `dbus_bridge`: session notifications, SNI tray, `NetworkManager`, `BlueZ`, `MPRIS`,
//!   `systemd-logind`, and `PolkitAgent`.
//! - `audio_brightness`: PipeWire/PulseAudio, backlight/DDC-CI, and persistent Night Light worker.
//! - `telemetry_workers`: Niri live streams, `PerfOrchestrator`, `HardwareMonitor`, wireless
//!   battery prober, `.desktop` mtime watcher, Wayland clipboard, and idle-notify workers.
//! - `wallpaper`: native mixed-media Wallpaper Engine, playlist scheduling, and smart pause/mute.
//! - `launchers`: `niridesk-studio`, `niridesk-lock`, capture/OCR/color-pick, AI streaming, and
//!   persistent `niridesk-theme-sync` worker.
//! - `tests`: isolated unit tests covering geometry, ephemeral shutdown, wallpaper dispatch, and
//!   Studio cgroup launch isolation.
//!
//! ## Public API & Invariants
//! - Preserves 100% API parity with `daemon/*`, `lib.rs`, `main.rs`, and integration tests by
//!   exposing [`BackendHandle`] and [`spawn_backend_hub`].
//! - Explicitly owns NO runtime state itself; all mutable subsystem handles live inside `worker`.

mod audio_brightness;
mod cmd_dispatch;
mod dbus_bridge;
mod launchers;
mod rail_capsule;
mod telemetry_workers;
mod wallpaper;
mod worker;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::SystemTime;

use niridesk_sys::{BrightnessController, UserDesktopState};
use tokio::sync::mpsc;

use crate::notifications_dbus::OutboundNotificationSignal;
use crate::state::{BackendCommand, UiEvent};

use audio_brightness::init_brightness_controller;
use worker::run_backend_worker;

/// Handle owned by the GTK4 main loop for <1µs cached reads (`BrightnessController`)
/// and non-blocking async command submission to the Tokio worker.
#[derive(Clone)]
pub struct BackendHandle {
    /// Reviewed launches share the Shell runtime. Test doubles and previews
    /// receive no capability to start or wake an Android session.
    pub launch_runtime: Option<tokio::runtime::Handle>,
    pub cmd_tx: mpsc::UnboundedSender<BackendCommand>,
    pub notif_sig_tx: mpsc::UnboundedSender<OutboundNotificationSignal>,
    pub brightness: BrightnessController,
}

impl BackendHandle {
    pub fn send(&self, cmd: BackendCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

/// Spawn all asynchronous backend services onto the active Tokio runtime.
pub fn spawn_backend_hub(
    rt_handle: &tokio::runtime::Handle,
    ephemeral: bool,
    user_state: UserDesktopState,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) -> BackendHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
    let (notif_sig_tx, notif_sig_rx) = mpsc::unbounded_channel::<OutboundNotificationSignal>();

    let brightness = init_brightness_controller(rt_handle, ephemeral);
    let brightness_for_worker = brightness.clone();

    rt_handle.spawn(async move {
        run_backend_worker(
            ephemeral,
            user_state,
            brightness_for_worker,
            cmd_rx,
            notif_sig_rx,
            ui_tx,
        )
        .await;
    });

    BackendHandle {
        launch_runtime: (!ephemeral).then(|| rt_handle.clone()),
        cmd_tx,
        notif_sig_tx,
        brightness,
    }
}

/// Return `true` when `path` exists and its modification time differs from `last_mtime`
/// (or when metadata succeeds but the filesystem omits `mtime`).
pub(super) async fn file_mtime_if_changed(
    path: &Path,
    last_mtime: &mut Option<SystemTime>,
) -> bool {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    let Ok(mtime) = meta.modified() else {
        return true;
    };
    if *last_mtime == Some(mtime) {
        return false;
    }
    *last_mtime = Some(mtime);
    true
}

#[cfg(test)]
mod facade_tests {
    use std::env;
    use std::time::{Duration, SystemTime};

    use niridesk_sys::BrightnessController;
    use tokio::sync::mpsc;

    use super::{BackendHandle, file_mtime_if_changed};
    use crate::state::BackendCommand;

    #[test]
    fn backend_handle_send_forwards_and_ignores_closed_receiver() {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
        let handle = BackendHandle {
            launch_runtime: None,
            cmd_tx,
            notif_sig_tx,
            brightness: BrightnessController::unavailable(),
        };
        handle.send(BackendCommand::ToggleOverview);
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(BackendCommand::ToggleOverview)
        ));
        drop(cmd_rx);
        handle.send(BackendCommand::ToggleOverview);
    }

    #[test]
    fn file_mtime_if_changed_tracks_missing_initial_unchanged_and_update() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("tokio runtime");
        let tmp = env::temp_dir().join(format!(
            "niridesk-backend-mtime-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_file(&tmp);

        rt.block_on(async {
            let mut last: Option<SystemTime> = None;
            assert!(!file_mtime_if_changed(&tmp, &mut last).await);
            assert!(last.is_none());

            std::fs::write(&tmp, b"v1").expect("write v1");
            assert!(file_mtime_if_changed(&tmp, &mut last).await);
            assert!(last.is_some());
            assert!(!file_mtime_if_changed(&tmp, &mut last).await);

            // Force a distinct mtime without relying on coarse filesystem clock ticks.
            let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            last = Some(old);
            assert!(file_mtime_if_changed(&tmp, &mut last).await);
            assert_ne!(last, Some(old));
        });

        let _ = std::fs::remove_file(&tmp);
    }
}
