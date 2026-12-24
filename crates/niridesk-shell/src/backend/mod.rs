//! Asynchronous Tokio backend hub facade connecting `niridesk_sys` and `niridesk_wayland`
//! subsystems to the GTK4 main loop without ever blocking UI responsiveness.
//!
//! Decomposed into five cohesive production submodules + unit tests under
//! `crates/niridesk-shell/src/backend/`:
//! - `dbus_bridge`: Session `org.freedesktop.Notifications`, SNI tray watcher/actions,
//!   `NetworkManager`, `BlueZ`, `MPRIS`, `systemd-logind` sleep/inhibit/power, and `PolkitAgent`.
//! - `audio_brightness`: PipeWire/PulseAudio subscriber & controls, hardware backlight/DDC-CI
//!   brightness initialization & updates, and persistent `niridesk-wl-gamma` Night Light worker.
//! - `telemetry_workers`: Niri `$NIRI_SOCKET` live window/output streams, `PerfOrchestrator`,
//!   on-demand `HardwareMonitor`, coalesced wireless battery probes, `.desktop` mtime watcher,
//!   and Wayland clipboard + `ext-idle-notify-v1` workers.
//! - `wallpaper`: Native mixed-media Wallpaper Engine (`niridesk-stage` / `niridesk-wallpaperd` /
//!   static crossfade), playlist scheduling, and smart pause/mute.
//! - `launchers`: `niridesk-studio` (`systemd-run --user --scope --slice=app.slice` + `--tab`/
//!   `--card`), detached `niridesk-lock`, native `niridesk-capture record`, OCR, color pick, AI streaming,
//!   and persistent `niridesk-theme-sync` worker.
//! - `tests`: Isolated unit tests covering geometry, ephemeral shutdown, wallpaper dispatch, and
//!   Studio cgroup launch isolation.
//!
//! ## Public API & Invariants
//! - Owns ONLY [`BackendHandle`], [`spawn_backend_hub`], the cancel-safe `tokio::select!`
//!   coordinator [`run_backend_worker`], and ordered [`shutdown_backend_resources`], keeping
//!   100% API parity with `daemon/*`, `lib.rs`, `main.rs`, and `tests/daemon_ipc_and_monkey.rs`.
//! - `tokio::select!` arms ONLY poll cancel-safe primitives (`recv()`, `tick()`, `notified()`,
//!   `&mut oneshot::Receiver`); multi-step async handlers execute exclusively inside arm bodies.

mod audio_brightness;
mod dbus_bridge;
mod launchers;
mod telemetry_workers;
mod wallpaper;

#[cfg(test)]
mod tests;

use std::env;
use std::path::Path;
use std::time::{Duration, SystemTime};

use niridesk_ipc::is_valid_studio_card_id;
use niridesk_sys::{BrightnessController, UserDesktopState};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::notifications_dbus::OutboundNotificationSignal;
use crate::state::{BackendCommand, UiEvent};

use audio_brightness::{AudioBrightnessState, init_brightness_controller};
use dbus_bridge::DbusBridge;
use launchers::{
    ScreenRecorderState, SessionLockerHandle, StudioSupervisor, spawn_color_pick,
    spawn_persistent_theme_writer_worker, spawn_screen_ocr, start_ai_stream,
};
use telemetry_workers::{TelemetryState, WirelessBatteryProber};
use wallpaper::WallpaperWorker;

/// Handle owned by the GTK4 main loop for <1µs cached reads (`BrightnessController`)
/// and non-blocking async command submission to the Tokio worker.
#[derive(Clone)]
pub struct BackendHandle {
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
        cmd_tx,
        notif_sig_tx,
        brightness,
    }
}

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

async fn run_backend_worker(
    ephemeral: bool,
    user_state: UserDesktopState,
    brightness: BrightnessController,
    mut cmd_rx: mpsc::UnboundedReceiver<BackendCommand>,
    notif_sig_rx: mpsc::UnboundedReceiver<OutboundNotificationSignal>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) {
    let is_private_probe = env::var("NIRIDESK_PRIVATE_PROBE").ok().as_deref() == Some("1");
    let host_safe_dbus = !ephemeral
        || is_private_probe
        || env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .is_some_and(|a| {
                a.contains("/tmp/") || a.contains("niridesk-") || a.contains("private")
            });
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
    let mut dbus = dbus_init.bridge;

    let mut audio_disp = AudioBrightnessState::start(
        ephemeral,
        allow_compositor_connect,
        &user_state,
        brightness,
        &ui_tx,
        &mut bg_tasks,
    );

    let mut telemetry = TelemetryState::start(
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
    let mut studio = StudioSupervisor::new(ephemeral, ui_tx.clone());
    let mut screen_recorder = ScreenRecorderState::new(ephemeral, ui_tx.clone());
    let (theme_written_tx, mut theme_written_rx) = mpsc::unbounded_channel::<()>();
    let mut theme_writer_tx =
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

    let wp_eof_notify = wallpaper.eof_notify.clone();
    let wp_color_notify = wallpaper.color_field_notify.clone();
    let wp_stage_color_notify = wallpaper.stage_color_field_notify.clone();
    let wp_stage_rail_notify = wallpaper.stage_rail_event_notify.clone();
    let mut clean_shutdown_done = false;

    loop {
        tokio::select! {
            _ = wp_eof_notify.notified(), if !ephemeral => {
                let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                wallpaper.on_eof_notified(&env).await;
            }
            _ = wp_color_notify.notified(), if !ephemeral => {
                wallpaper.on_color_field_notified();
            }
            _ = wp_stage_color_notify.notified(), if !ephemeral => {
                wallpaper.on_stage_color_field_notified();
            }
            _ = wp_stage_rail_notify.notified(), if !ephemeral => {
                wallpaper.on_stage_rail_events_notified();
            }
            Some(locked) = locker_state_rx.recv(), if !ephemeral => {
                wallpaper.on_screen_locked_changed(locked).await;
            }
            boot_res = &mut wallpaper.boot_rx, if !wallpaper.boot_done => {
                wallpaper.boot_done = true;
                if boot_res.is_ok() {
                    let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                    wallpaper.on_boot_scan_ready(&env).await;
                }
            }
            _ = wp_health_ticker.tick(), if !ephemeral => {
                let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                wallpaper.on_health_tick(&env).await;
            }
            _ = record_ticker.tick() => {
                screen_recorder.emit_status_tick();
            }
            _ = playlist_ticker.tick(), if !ephemeral => {
                let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                wallpaper.on_playlist_tick(&env).await;
            }
            _ = desktop_apps_ticker.tick(), if !ephemeral => {
                telemetry.poll_desktop_apps_if_changed().await;
            }
            _ = wireless_battery_ticker.tick(), if !ephemeral => {
                wireless_prober.trigger(dbus.latest_bt_rx());
            }
            Some(()) = telemetry.niri_outputs_rx.recv() => {
                let (updated, dims_changed) = telemetry.process_outputs_changed().await;
                if updated {
                    let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                    wallpaper.sync_on_outputs_changed(dims_changed, &env).await;
                }
            }
            Some((live, focus_changed)) = telemetry.niri_live_rx.recv() => {
                let (perf_transitioned, stage_adjacent) = telemetry.process_niri_live(live, focus_changed).await;
                let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                if let Some(adjacent) = stage_adjacent {
                    wallpaper.sync_stage_window_adjacent(adjacent).await;
                }
                wallpaper.sync_on_niri_live(perf_transitioned, &env).await;
            }
            Some(_audio_snap) = audio_disp.recv_snapshot() => {
                let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                wallpaper.sync_on_audio_snap(&env).await;
            }
            Some(()) = theme_written_rx.recv(), if !ephemeral => {
                while theme_written_rx.try_recv().is_ok() {}
                telemetry.reload_niri_config().await;
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                match cmd {
                    BackendCommand::FocusWorkspaceId(id) => {
                        telemetry.focus_workspace_id(id).await;
                    }
                    BackendCommand::FocusWorkspaceIndex(idx) => {
                        telemetry.focus_workspace_index(idx).await;
                    }
                    BackendCommand::StepWorkspace(dir) => {
                        telemetry.step_workspace(dir).await;
                    }
                    BackendCommand::FocusWindow(win_id) => {
                        if telemetry.is_studio_window(win_id) {
                            studio.wait_pending_forward(Duration::from_millis(600)).await;
                        }
                        telemetry.focus_window(win_id).await;
                    }
                    BackendCommand::CloseWindow(win_id) => {
                        telemetry.close_window(win_id).await;
                    }
                    BackendCommand::ToggleOverview => {
                        telemetry.toggle_overview().await;
                    }
                    BackendCommand::CastSetWindow(id) => {
                        telemetry.cast_set_window(id).await;
                    }
                    BackendCommand::CastSetMonitor(output) => {
                        telemetry.cast_set_monitor(output).await;
                    }
                    BackendCommand::CastClearTarget => {
                        telemetry.cast_clear_target().await;
                    }
                    BackendCommand::CastStop(session_id) => {
                        telemetry.cast_stop(session_id).await;
                    }
                    BackendCommand::CastStopAll(session_ids) => {
                        telemetry.cast_stop_all(session_ids).await;
                    }
                    BackendCommand::WorkspaceRename { name, workspace } => {
                        telemetry.workspace_rename(name, workspace).await;
                    }
                    BackendCommand::WorkspaceClearName { workspace } => {
                        telemetry.workspace_clear_name(workspace).await;
                    }
                    BackendCommand::SetVolumePercent(pct) => {
                        audio_disp.set_volume_percent(pct).await;
                    }
                    BackendCommand::StepVolume(delta) => {
                        audio_disp.step_volume(delta).await;
                    }
                    BackendCommand::ToggleMute => {
                        audio_disp.toggle_mute().await;
                    }
                    BackendCommand::ToggleMicMute => {
                        audio_disp.toggle_mic_mute().await;
                    }
                    BackendCommand::SetOveramp(enabled) => {
                        audio_disp.set_overamp(enabled).await;
                    }
                    BackendCommand::SelectSink(sink_name) => {
                        audio_disp.select_sink(&sink_name).await;
                    }
                    BackendCommand::SetSinkInputVolume {
                        stream_index,
                        percent,
                    } => {
                        audio_disp.set_sink_input_volume(stream_index, percent).await;
                    }
                    BackendCommand::SetSinkInputMute {
                        stream_index,
                        muted,
                    } => {
                        audio_disp.set_sink_input_mute(stream_index, muted).await;
                    }
                    BackendCommand::MoveSinkInput {
                        stream_index,
                        sink_name,
                    } => {
                        audio_disp.move_sink_input_to_sink(stream_index, &sink_name).await;
                    }
                    BackendCommand::SetNightLight { enabled, kelvin } => {
                        audio_disp.set_night_light(enabled, kelvin);
                    }
                    BackendCommand::SetWifiEnabled(enabled) => {
                        dbus.set_wifi_enabled(enabled).await;
                    }
                    BackendCommand::RequestWifiScan => {
                        dbus.request_wifi_scan().await;
                    }
                    BackendCommand::ConnectWifi { ssid } => {
                        dbus.connect_wifi(&ssid).await;
                    }
                    BackendCommand::DisconnectWifi => {
                        dbus.disconnect_wifi().await;
                    }
                    BackendCommand::RefreshNetwork => {
                        dbus.refresh_network().await;
                    }
                    BackendCommand::SetBluetoothPowered(powered) => {
                        dbus.set_bluetooth_powered(powered).await;
                    }
                    BackendCommand::RefreshBluetooth => {
                        dbus.refresh_bluetooth().await;
                    }
                    BackendCommand::SetBluetoothDeviceConnected {
                        object_path,
                        connect,
                    } => {
                        dbus.set_bluetooth_device_connected(&object_path, connect).await;
                    }
                    BackendCommand::RefreshWirelessBatteries => {
                        if !ephemeral {
                            wireless_prober.trigger(dbus.latest_bt_rx());
                        }
                    }
                    BackendCommand::ApplyPerfMode { mode, auto_enabled } => {
                        telemetry.apply_perf_mode(mode, auto_enabled).await;
                        let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                        wallpaper.sync_on_perf_applied(&env).await;
                    }
                    BackendCommand::SetIdleInhibited(inhibited) => {
                        telemetry.set_idle_inhibited(inhibited);
                        dbus.set_idle_inhibit_guard(inhibited).await;
                    }
                    BackendCommand::MediaControl(command) => {
                        dbus.media_control(command).await;
                    }
                    BackendCommand::RefreshMpris => {
                        dbus.refresh_mpris().await;
                    }
                    BackendCommand::RefreshMprisPlayers => {
                        audio_disp.refresh_mpris_players().await;
                    }
                    BackendCommand::SelectMprisPlayer(bus_name) => {
                        audio_disp.select_mpris_player(bus_name).await;
                    }
                    BackendCommand::MprisSeek {
                        bus_name,
                        position_us,
                    } => {
                        audio_disp.seek_mpris_position(bus_name, position_us).await;
                    }
                    BackendCommand::MprisSeekRelative {
                        bus_name,
                        offset_us,
                    } => {
                        audio_disp.seek_mpris_relative(bus_name, offset_us).await;
                    }
                    BackendCommand::MprisPlayerControl { bus_name, command } => {
                        audio_disp.dispatch_mpris_command(bus_name, command).await;
                    }
                    BackendCommand::SampleHardwareOnce => {
                        telemetry.sample_hardware_once();
                    }
                    BackendCommand::PublishClipboard {
                        mime_type,
                        bytes,
                        auto_paste_for_app,
                    } => {
                        telemetry.publish_clipboard(mime_type, bytes, auto_paste_for_app);
                    }
                    BackendCommand::ClearWaylandClipboard => {
                        telemetry.clear_clipboard();
                    }
                    BackendCommand::WriteCrossAppThemePair {
                        dark,
                        light,
                        active_is_dark,
                    } => {
                        if let Some(ref tx) = theme_writer_tx {
                            let scale = telemetry.primary_output_scale();
                            let _ = tx.send((*dark, *light, active_is_dark, scale));
                        }
                    }
                    BackendCommand::ReloadNiriConfig => {
                        if !ephemeral {
                            telemetry.reload_niri_config().await;
                        }
                    }
                    BackendCommand::ReloadPowerTimers => {
                        if !ephemeral {
                            telemetry.reload_power_timers(
                                dbus.logind_cloned(),
                                &locker,
                                &mut bg_tasks,
                            );
                        }
                    }
                    BackendCommand::ReloadPerformancePolicy => {
                        if !ephemeral {
                            telemetry.reload_performance_policy().await;
                            let env =
                                telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                            wallpaper.sync_on_perf_applied(&env).await;
                        }
                    }
                    BackendCommand::ReloadRailLayout(cfg) => {
                        spawn_or_stop_rail_capsule_worker(
                            &cfg,
                            ephemeral,
                            &ui_tx,
                            &mut rail_capsule_task,
                        );
                    }
                    BackendCommand::RefreshDesktopApps => {
                        if !ephemeral {
                            telemetry.refresh_desktop_apps_now().await;
                        }
                    }
                    BackendCommand::OpenStudio(tab_opt) => {
                        studio.open(tab_opt, None, telemetry.has_studio_window());
                    }
                    BackendCommand::OpenStudioCard { tab, card_id } => {
                        if is_valid_studio_card_id(&card_id) {
                            studio.open(Some(tab), Some(&card_id), telemetry.has_studio_window());
                        }
                    }
                    BackendCommand::OpenStudioWelcome => {
                        studio.open_welcome(telemetry.has_studio_window());
                    }
                    BackendCommand::CloseStudio => {
                        studio.close();
                    }
                    BackendCommand::WallpaperCycleNext => {
                        let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                        wallpaper.cycle_next(&env).await;
                    }
                    BackendCommand::WallpaperApplyPath(path) => {
                        let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                        wallpaper.apply_path(&path, &env).await;
                    }
                    BackendCommand::WallpaperReloadDisplay => {
                        if !ephemeral {
                            telemetry.refresh_outputs_non_empty().await;
                            telemetry.reload_performance_policy().await;
                            let env = telemetry.wallpaper_env(audio_disp.audio(), audio_disp.latest_snap());
                            wallpaper.reload_display(&env).await;
                        }
                    }
                    BackendCommand::StageSyncWindowAdjacent(adjacent) => {
                        wallpaper.sync_stage_window_adjacent(adjacent).await;
                    }
                    BackendCommand::StageSyncTheme(req) => {
                        wallpaper.sync_stage_theme(&req).await;
                    }
                    BackendCommand::StageRequest(req) => {
                        wallpaper.send_stage_request(&req).await;
                    }
                    BackendCommand::StageSyncRailState(state) => {
                        wallpaper.sync_stage_rail_state(&state).await;
                    }
                    BackendCommand::StageUploadTrayIcon {
                        icon_hash,
                        width,
                        height,
                        rgba_b64,
                    } => {
                        wallpaper
                            .upload_stage_tray_icon(icon_hash, width, height, rgba_b64)
                            .await;
                    }
                    BackendCommand::ToggleScreenRecord => {
                        screen_recorder.toggle().await;
                    }
                    BackendCommand::RunScreenOcr {
                        preferred_lang,
                        delay_ms,
                    } => {
                        spawn_screen_ocr(ephemeral, preferred_lang, delay_ms, &ui_tx);
                    }
                    BackendCommand::RunColorPick { delay_ms } => {
                        spawn_color_pick(ephemeral, delay_ms, &ui_tx);
                    }
                    cmd @ (BackendCommand::TrayActivate { .. }
                    | BackendCommand::TraySecondaryActivate { .. }
                    | BackendCommand::TrayContextMenu { .. }
                    | BackendCommand::TrayScroll { .. }
                    | BackendCommand::TrayFetchMenu { .. }
                    | BackendCommand::TrayMenuClick { .. }) => {
                        dbus.handle_tray_command(cmd);
                    }
                    BackendCommand::StartAiStream {
                        request_id,
                        conversation_id,
                        settings,
                        messages,
                    } => {
                        start_ai_stream(request_id, conversation_id, settings, messages, &ui_tx);
                    }
                    BackendCommand::ExecutePower(kind) => {
                        dbus.execute_power(kind, &locker).await;
                    }
                    BackendCommand::AuthenticatePolkit {
                        username,
                        cookie,
                        password,
                    } => {
                        dbus.authenticate_polkit(username, cookie, password);
                    }
                    BackendCommand::CancelPolkit { cookie } => {
                        dbus.cancel_polkit(cookie);
                    }
                    BackendCommand::Shutdown(ack_tx) => {
                        if let Some(t) = rail_capsule_task.take() {
                            t.abort();
                        }
                        shutdown_backend_resources(
                            ephemeral,
                            &mut studio,
                            &mut screen_recorder,
                            &mut wallpaper,
                            &mut bg_tasks,
                            &mut audio_disp,
                            &mut telemetry,
                            &mut dbus,
                            &mut theme_writer_tx,
                        )
                        .await;
                        clean_shutdown_done = true;
                        let _ = ack_tx.send(());
                        break;
                    }
                }
            }
        }
    }

    if !clean_shutdown_done {
        if let Some(t) = rail_capsule_task.take() {
            t.abort();
        }
        shutdown_backend_resources(
            ephemeral,
            &mut studio,
            &mut screen_recorder,
            &mut wallpaper,
            &mut bg_tasks,
            &mut audio_disp,
            &mut telemetry,
            &mut dbus,
            &mut theme_writer_tx,
        )
        .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn shutdown_backend_resources(
    ephemeral: bool,
    studio: &mut StudioSupervisor,
    screen_recorder: &mut ScreenRecorderState,
    wallpaper: &mut WallpaperWorker,
    bg_tasks: &mut Vec<JoinHandle<()>>,
    audio_disp: &mut AudioBrightnessState,
    telemetry: &mut TelemetryState,
    dbus: &mut DbusBridge,
    theme_writer_tx: &mut Option<std::sync::mpsc::Sender<launchers::ThemePairJob>>,
) {
    // Only reap supervised Studio children in `--ephemeral` test sessions; live host Studio runs
    // in its own isolated `app.slice` systemd scope specifically so restarting `niridesk-shell`
    // never kills an open `niridesk-studio` window.
    if ephemeral {
        studio.close();
    } else {
        studio.detach();
    }
    screen_recorder.shutdown().await;
    wallpaper.shutdown().await;
    // Abort background relay tasks first so `audio_disp.shutdown_reap()` observes closed
    // receivers and reaps `pactl subscribe` cleanly.
    for task in bg_tasks.drain(..) {
        task.abort();
    }
    audio_disp.shutdown_reap().await;
    telemetry.shutdown_drop();
    dbus.shutdown_drop();
    drop(theme_writer_tx.take());
}

/// Start, restart, or stop the declarative Spatial Rail status capsule worker.
/// Strictly spawns ZERO background tasks/timers when `ephemeral` or no capsule is enabled.
fn spawn_or_stop_rail_capsule_worker(
    cfg: &niridesk_sys::RailLayoutConfig,
    ephemeral: bool,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    slot: &mut Option<JoinHandle<()>>,
) {
    if let Some(prev) = slot.take() {
        prev.abort();
    }
    let clean = cfg.sanitized();
    let has_enabled = clean.capsules.iter().any(|c| c.enabled);
    if ephemeral || !has_enabled {
        let _ = ui_tx.send(UiEvent::RailCapsulesEvaluated(Vec::new()));
        return;
    }
    let min_interval = clean
        .capsules
        .iter()
        .filter(|c| c.enabled)
        .map(|c| c.interval_secs)
        .min()
        .unwrap_or(15)
        .clamp(
            niridesk_sys::MIN_CAPSULE_INTERVAL_SECS,
            niridesk_sys::MAX_CAPSULE_INTERVAL_SECS,
        );
    let tx = ui_tx.clone();
    *slot = Some(tokio::spawn(async move {
        let mut prev: Vec<niridesk_sys::EvaluatedRailCapsule> = Vec::new();
        loop {
            let cfg_iter = clean.clone();
            let evaluated = tokio::task::spawn_blocking(move || {
                niridesk_sys::evaluate_enabled_capsules(&cfg_iter)
            })
            .await
            .unwrap_or_default();
            if evaluated != prev {
                prev = evaluated.clone();
                if tx.send(UiEvent::RailCapsulesEvaluated(evaluated)).is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(u64::from(min_interval))).await;
        }
    }));
}
