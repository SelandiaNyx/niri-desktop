//! Cancel-safe Tokio coordinator loop and ordered shutdown for the `niridesk-shell` backend.
//!
//! Owns [`BackendRuntime`] (the single bundle of mutable subsystem handles shared with
//! `cmd_dispatch`), [`run_backend_worker`], and [`shutdown_backend_resources`].
//!
//! ## Boundaries & Invariants
//! - `tokio::select!` arms ONLY poll cancel-safe primitives (`recv()`, `tick()`, `notified()`,
//!   `&mut oneshot::Receiver`); multi-step async handlers execute exclusively inside arm bodies.
//! - Does NOT implement command-by-command routing (`cmd_dispatch.rs`) or Spatial Rail capsule
//!   polling (`rail_capsule.rs`).
//! - In non-ephemeral sessions, `niridesk-studio` runs inside an isolated `app.slice` systemd
//!   scope and is detached on shutdown so restarting `niridesk-shell` never kills an open window.

use std::env;
use std::time::Duration;

use niridesk_sys::{BrightnessController, UserDesktopState};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::notifications_dbus::OutboundNotificationSignal;
use crate::state::{BackendCommand, UiEvent};

use super::audio_brightness::AudioBrightnessState;
use super::cmd_dispatch::dispatch_backend_command;
use super::dbus_bridge::DbusBridge;
use super::launchers::{
    self, ScreenRecorderState, SessionLockerHandle, StudioSupervisor,
    spawn_persistent_theme_writer_worker,
};
use super::rail_capsule::spawn_or_stop_rail_capsule_worker;
use super::telemetry_workers::{TelemetryState, WirelessBatteryProber};
use super::wallpaper::WallpaperWorker;

/// Mutable backend subsystem handles shared between the `select!` loop, `cmd_dispatch`,
/// and ordered shutdown.
pub(super) struct BackendRuntime {
    pub(super) ephemeral: bool,
    pub(super) ui_tx: mpsc::UnboundedSender<UiEvent>,
    pub(super) bg_tasks: Vec<JoinHandle<()>>,
    pub(super) locker: SessionLockerHandle,
    pub(super) wireless_prober: WirelessBatteryProber,
    pub(super) dbus: DbusBridge,
    pub(super) audio_disp: AudioBrightnessState,
    pub(super) telemetry: TelemetryState,
    pub(super) wallpaper: WallpaperWorker,
    pub(super) studio: StudioSupervisor,
    pub(super) screen_recorder: ScreenRecorderState,
    pub(super) theme_writer_tx: Option<std::sync::mpsc::Sender<launchers::ThemePairJob>>,
    pub(super) rail_capsule_task: Option<JoinHandle<()>>,
}

/// Determine whether connecting to the session D-Bus is safe for this backend instance.
///
/// Ephemeral instances stay isolated unless explicitly launched as a private probe or
/// attached to a private/temporary session bus path.
pub(super) fn host_safe_dbus_allowed(
    ephemeral: bool,
    is_private_probe: bool,
    dbus_addr: Option<&str>,
) -> bool {
    !ephemeral
        || is_private_probe
        || dbus_addr.is_some_and(|a| {
            a.contains("/tmp/") || a.contains("niridesk-") || a.contains("private")
        })
}

/// Initialize all backend subsystems, run the cancel-safe `tokio::select!` event loop,
/// and unwind resources in dependency order on channel close or `BackendCommand::Shutdown`.
pub(super) async fn run_backend_worker(
    ephemeral: bool,
    user_state: UserDesktopState,
    brightness: BrightnessController,
    mut cmd_rx: mpsc::UnboundedReceiver<BackendCommand>,
    notif_sig_rx: mpsc::UnboundedReceiver<OutboundNotificationSignal>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) {
    let is_private_probe = env::var("NIRIDESK_PRIVATE_PROBE").ok().as_deref() == Some("1");
    let dbus_addr = env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let host_safe_dbus = host_safe_dbus_allowed(ephemeral, is_private_probe, dbus_addr.as_deref());
    let allow_compositor_connect = !ephemeral || is_private_probe;

    let mut bg_tasks: Vec<JoinHandle<()>> = Vec::with_capacity(8);
    let (locker, mut locker_state_rx) = SessionLockerHandle::new();
    let wireless_prober = WirelessBatteryProber::new(ui_tx.clone());

    let dbus_init = DbusBridge::start(
        ephemeral,
        host_safe_dbus,
        &user_state,
        notif_sig_rx,
        &locker,
        &wireless_prober,
        &ui_tx,
        &mut bg_tasks,
    )
    .await;
    let dbus = dbus_init.bridge;

    let audio_disp = AudioBrightnessState::start(
        ephemeral,
        allow_compositor_connect,
        &user_state,
        brightness,
        &ui_tx,
        &mut bg_tasks,
    );

    let telemetry = TelemetryState::start(
        ephemeral,
        allow_compositor_connect,
        &user_state,
        dbus_init.ppd_client,
        dbus.logind_cloned(),
        audio_disp.audio(),
        &locker,
        &ui_tx,
        &mut bg_tasks,
    )
    .await;

    let mut wallpaper = WallpaperWorker::start(ephemeral, &ui_tx);
    if !ephemeral {
        wallpaper
            .start_stage_rail_if_enabled(user_state.appearance.rail_edge.as_slug())
            .await;
    }
    let studio = StudioSupervisor::new(ephemeral, ui_tx.clone());
    let screen_recorder = ScreenRecorderState::new(ephemeral, ui_tx.clone());
    let (theme_written_tx, mut theme_written_rx) = mpsc::unbounded_channel::<()>();
    let theme_writer_tx =
        (!ephemeral).then(|| spawn_persistent_theme_writer_worker(theme_written_tx));
    let mut rail_capsule_task: Option<JoinHandle<()>> = None;
    if !ephemeral {
        let initial_rail_cfg =
            niridesk_sys::RailLayoutConfig::load_from(&niridesk_sys::default_rail_layout_path());
        spawn_or_stop_rail_capsule_worker(
            &initial_rail_cfg,
            ephemeral,
            &ui_tx,
            &mut rail_capsule_task,
        );
    }

    let wp_eof_notify = wallpaper.eof_notify.clone();
    let wp_color_notify = wallpaper.color_field_notify.clone();
    let wp_stage_color_notify = wallpaper.stage_color_field_notify.clone();
    let wp_stage_rail_notify = wallpaper.stage_rail_event_notify.clone();

    let mut rt = BackendRuntime {
        ephemeral,
        ui_tx,
        bg_tasks,
        locker,
        wireless_prober,
        dbus,
        audio_disp,
        telemetry,
        wallpaper,
        studio,
        screen_recorder,
        theme_writer_tx,
        rail_capsule_task,
    };

    let mut record_ticker = tokio::time::interval(Duration::from_secs(1));
    record_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut playlist_ticker = tokio::time::interval(Duration::from_secs(30));
    playlist_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut desktop_apps_ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(20),
        Duration::from_secs(20),
    );
    desktop_apps_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut wireless_battery_ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(30),
        Duration::from_secs(30),
    );
    wireless_battery_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut wp_health_ticker = tokio::time::interval(Duration::from_millis(1000));
    wp_health_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut clean_shutdown_done = false;

    loop {
        tokio::select! {
            _ = wp_eof_notify.notified(), if !ephemeral => {
                let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                rt.wallpaper.on_eof_notified(&env).await;
            }
            _ = wp_color_notify.notified(), if !ephemeral => {
                rt.wallpaper.on_color_field_notified();
            }
            _ = wp_stage_color_notify.notified(), if !ephemeral => {
                rt.wallpaper.on_stage_color_field_notified();
            }
            _ = wp_stage_rail_notify.notified(), if !ephemeral => {
                rt.wallpaper.on_stage_rail_events_notified();
            }
            Some(locked) = locker_state_rx.recv(), if !ephemeral => {
                rt.wallpaper.on_screen_locked_changed(locked).await;
            }
            boot_res = &mut rt.wallpaper.boot_rx, if !rt.wallpaper.boot_done => {
                rt.wallpaper.boot_done = true;
                if boot_res.is_ok() {
                    let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                    rt.wallpaper.on_boot_scan_ready(&env).await;
                }
            }
            _ = wp_health_ticker.tick(), if !ephemeral => {
                let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                rt.wallpaper.on_health_tick(&env).await;
            }
            _ = record_ticker.tick() => {
                rt.screen_recorder.emit_status_tick();
            }
            _ = playlist_ticker.tick(), if !ephemeral => {
                let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                rt.wallpaper.on_playlist_tick(&env).await;
            }
            _ = desktop_apps_ticker.tick(), if !ephemeral => {
                rt.telemetry.poll_desktop_apps_if_changed().await;
            }
            _ = wireless_battery_ticker.tick(), if !ephemeral => {
                rt.wireless_prober.trigger(rt.dbus.latest_bt_rx());
            }
            Some(()) = rt.telemetry.niri_outputs_rx.recv() => {
                let (updated, dims_changed) = rt.telemetry.process_outputs_changed().await;
                if updated {
                    let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                    rt.wallpaper.sync_on_outputs_changed(dims_changed, &env).await;
                }
            }
            Some((live, focus_changed)) = rt.telemetry.niri_live_rx.recv() => {
                let (perf_transitioned, stage_adjacent) = rt.telemetry.process_niri_live(live, focus_changed).await;
                let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                if let Some(adjacent) = stage_adjacent {
                    rt.wallpaper.sync_stage_window_adjacent(adjacent).await;
                }
                rt.wallpaper.sync_on_niri_live(perf_transitioned, &env).await;
            }
            Some(_audio_snap) = rt.audio_disp.recv_snapshot() => {
                let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                rt.wallpaper.sync_on_audio_snap(&env).await;
            }
            Some(()) = theme_written_rx.recv(), if !ephemeral => {
                while theme_written_rx.try_recv().is_ok() {}
                rt.telemetry.reload_niri_config().await;
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                if let Some(ack_tx) = dispatch_backend_command(&mut rt, cmd).await {
                    shutdown_backend_resources(&mut rt).await;
                    clean_shutdown_done = true;
                    let _ = ack_tx.send(());
                    break;
                }
            }
        }
    }

    if !clean_shutdown_done {
        shutdown_backend_resources(&mut rt).await;
    }
}

/// Tear down backend subsystems in strict dependency order so subprocesses and relays
/// observe closed receivers and exit cleanly without dangling tasks.
pub(super) async fn shutdown_backend_resources(rt: &mut BackendRuntime) {
    if let Some(t) = rt.rail_capsule_task.take() {
        t.abort();
    }
    // Only reap supervised Studio children in `--ephemeral` test sessions; live host Studio runs
    // in its own isolated `app.slice` systemd scope specifically so restarting `niridesk-shell`
    // never kills an open `niridesk-studio` window.
    if rt.ephemeral {
        rt.studio.close();
    } else {
        rt.studio.detach();
    }
    rt.screen_recorder.shutdown().await;
    rt.wallpaper.shutdown().await;
    // Abort background relay tasks first so `audio_disp.shutdown_reap()` observes closed
    // receivers and reaps `pactl subscribe` cleanly.
    for task in rt.bg_tasks.drain(..) {
        task.abort();
    }
    rt.audio_disp.shutdown_reap().await;
    rt.telemetry.shutdown_drop();
    rt.dbus.shutdown_drop();
    drop(rt.theme_writer_tx.take());
}

#[cfg(test)]
mod tests {
    use super::host_safe_dbus_allowed;

    #[test]
    fn host_safe_dbus_allowed_respects_ephemeral_probe_and_private_bus() {
        assert!(host_safe_dbus_allowed(false, false, None));
        assert!(host_safe_dbus_allowed(true, true, None));
        assert!(!host_safe_dbus_allowed(
            true,
            false,
            Some("unix:path=/run/user/1000/bus")
        ));
        assert!(!host_safe_dbus_allowed(true, false, None));
        assert!(host_safe_dbus_allowed(
            true,
            false,
            Some("unix:path=/tmp/dbus-test")
        ));
        assert!(host_safe_dbus_allowed(
            true,
            false,
            Some("unix:path=/run/user/1000/niridesk-probe")
        ));
        assert!(host_safe_dbus_allowed(
            true,
            false,
            Some("unix:path=/run/user/1000/private-bus")
        ));
    }
}
