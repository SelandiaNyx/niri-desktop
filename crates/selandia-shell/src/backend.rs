//! Asynchronous Tokio backend hub connecting `selandia_sys` and `selandia_wayland`
//! subsystems without ever blocking the GTK4 main loop, with clean graceful degradation
//! inside isolated/nested test environments.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use selandia_design::{ThemeTargetPaths, write_cross_app_themes};
use selandia_ipc::StudioTab;
use selandia_sys::{
    AudioController, BluezClient, BrightnessBackend, BrightnessController, HardwareMonitor,
    InhibitGuard, LogindManager, MprisController, NetworkManagerClient, NiriAction, NiriClient,
    PerfOrchestrator, PerfPolicyConfig, PolkitAgentEvent, PolkitAgentRegistration,
    PowerProfilesClient, UserDesktopState, WorkspaceReference, authenticate_polkit_cookie,
};
use selandia_wayland::{
    ClipboardDaemonHandle, ClipboardEvent, IdleEvent, IdlePowerSchedule, IdleStage,
    IdleWatcherHandle, NightLightController, VirtualKeyboard,
};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

use crate::notifications_dbus::{
    DbusNotificationCommand, OutboundNotificationSignal, spawn_notifications_dbus_server,
};
use crate::state::{BackendCommand, PowerActionKind, UiEvent};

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

    // In `--ephemeral` mode, avoid hardware DDC/CI I2C probing/writes on the host's physical monitor
    // while keeping `<1ms` `AtomicU8` brightness state 100% live!
    let brightness = {
        let _enter = rt_handle.enter();
        if ephemeral {
            BrightnessController::spawn_with_backend(
                BrightnessBackend::Unavailable,
                Duration::ZERO,
            )
        } else {
            BrightnessController::spawn_auto()
        }
    };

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

async fn run_backend_worker(
    ephemeral: bool,
    user_state: UserDesktopState,
    brightness: BrightnessController,
    mut cmd_rx: mpsc::UnboundedReceiver<BackendCommand>,
    notif_sig_rx: mpsc::UnboundedReceiver<OutboundNotificationSignal>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) {
    let is_private_probe = env::var("SELANDIA_PRIVATE_PROBE").ok().as_deref() == Some("1");

    // 1. Native `org.freedesktop.Notifications` D-Bus Server
    // When running in isolated nested probe OR normal session, register on session D-Bus.
    // Skip stealing host notifications only if `--ephemeral` was invoked on the live host session without a private bus!
    let host_safe_dbus = !ephemeral
        || is_private_probe
        || env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .is_some_and(|a| a.contains("/tmp/") || a.contains("selandia-") || a.contains("private"));

    let (dbus_notif_tx, mut dbus_notif_rx) = mpsc::unbounded_channel::<DbusNotificationCommand>();
    let _dbus_notif_conn = if host_safe_dbus {
        spawn_notifications_dbus_server(dbus_notif_tx, notif_sig_rx).await
    } else {
        None
    };

    {
        let ui_tx_notif = ui_tx.clone();
        let mut next_id: u32 = 1;
        tokio::spawn(async move {
            while let Some(cmd) = dbus_notif_rx.recv().await {
                match cmd {
                    DbusNotificationCommand::Notify { payload, reply_tx } => {
                        let assigned = if payload.replaces_id != 0 {
                            payload.replaces_id
                        } else {
                            let id = next_id;
                            next_id = next_id.wrapping_add(1).max(1);
                            id
                        };
                        let _ = reply_tx.send(assigned);
                        let _ = ui_tx_notif.send(UiEvent::DbusNotificationArrived {
                            notif: payload,
                            assigned_id: assigned,
                        });
                    }
                    DbusNotificationCommand::Close { id } => {
                        let _ = ui_tx_notif.send(UiEvent::DbusNotificationCloseRequested(id));
                    }
                }
            }
        });
    }

    // 2. Niri `$NIRI_SOCKET` Live EventStream & Client
    let allow_compositor_connect = !ephemeral || is_private_probe;
    let niri_client = if allow_compositor_connect {
        NiriClient::from_env().ok()
    } else {
        None
    };

    // 3. PipeWire / PulseAudio Controller & Event-Driven Subscriber
    let audio = AudioController::new(false);
    if !ephemeral {
        let (mut audio_rx, _audio_task) = audio.subscribe();
        let ui_tx_audio = ui_tx.clone();
        tokio::spawn(async move {
            while audio_rx.changed().await.is_ok() {
                let snap = audio_rx.borrow_and_update().clone();
                let _ = ui_tx_audio.send(UiEvent::AudioUpdated(snap));
            }
        });
    }

    // 4. System D-Bus Clients (`NetworkManager`, `BlueZ`, `PowerProfiles`, `Logind`, `PolkitAgent`)
    let (nm_client, bluez_client, ppd_client, logind_mgr, _polkit_reg) = if !ephemeral {
        let nm = NetworkManagerClient::connect_system().await.ok();
        let bz = BluezClient::connect_system().await.ok();
        let ppd = PowerProfilesClient::connect_system().await.ok();
        let logind = LogindManager::connect_system().await.ok();

        let polkit_reg = if let Ok(sys_conn) = zbus::Connection::system().await {
            match PolkitAgentRegistration::register(sys_conn, &user_state.language.ui_language)
                .await
            {
                Ok((reg, mut polkit_rx)) => {
                    let ui_tx_pk = ui_tx.clone();
                    tokio::spawn(async move {
                        while let Some(ev) = polkit_rx.recv().await {
                            match ev {
                                PolkitAgentEvent::BeginAuthentication(prompt) => {
                                    let _ =
                                        ui_tx_pk.send(UiEvent::PolkitPromptRequested(prompt));
                                }
                                PolkitAgentEvent::CancelAuthentication { cookie } => {
                                    let _ =
                                        ui_tx_pk.send(UiEvent::PolkitPromptCancelled(cookie));
                                }
                            }
                        }
                    });
                    Some(reg)
                }
                Err(err) => {
                    tracing::debug!(?err, "Polkit agent registration skipped");
                    None
                }
            }
        } else {
            None
        };

        (nm, bz, ppd, logind, polkit_reg)
    } else {
        (None, None, None, None, None)
    };

    // Subscribe to `PrepareForSleep` on logind -> spawn `selandia-lock` before system sleep!
    if let Some(ref logind) = logind_mgr
        && let Ok((mut sleep_rx, _sleep_task)) = logind.subscribe_prepare_for_sleep().await
    {
        tokio::spawn(async move {
            while let Some(going_to_sleep) = sleep_rx.recv().await {
                if going_to_sleep {
                    spawn_session_locker_detached();
                }
            }
        });
    }

    // 5. 4-Stage `PerfOrchestrator` + Niri Window-Focus Auto-Gaming Watcher
    let perf_policy = PerfPolicyConfig {
        work_mode: user_state.performance.resolved_work_mode(),
        auto_dynamic: user_state.performance.auto_dynamic,
        gaming_vrr: user_state.performance.gaming_vrr,
        gaming_low_latency_audio: user_state.performance.gaming_low_latency_audio,
        gaming_auto_dnd: user_state.performance.gaming_auto_dnd,
        gaming_mute_wallpaper: user_state.performance.gaming_mute_wallpaper,
        gaming_pause_wallpaper: user_state.performance.gaming_pause_wallpaper,
        custom_game_app_ids: Vec::new(),
    };
    let mut perf_orchestrator = PerfOrchestrator::new(
        ppd_client,
        niri_client.clone(),
        audio.clone(),
        perf_policy,
    );

    let (niri_focus_tx, mut niri_focus_rx) = mpsc::unbounded_channel();
    if let Some(ref niri) = niri_client {
        let (mut niri_state_rx, _niri_ev_rx, _niri_task) = niri.subscribe_events();
        let ui_tx_niri = ui_tx.clone();
        tokio::spawn(async move {
            let mut last_focused_id = None;
            while niri_state_rx.changed().await.is_ok() {
                let live = niri_state_rx.borrow_and_update().clone();
                if live.focused_window_id != last_focused_id {
                    last_focused_id = live.focused_window_id;
                    let _ = niri_focus_tx.send(live.focused_window().cloned());
                }
                let _ = ui_tx_niri.send(UiEvent::NiriUpdated(live));
            }
        });
    }

    // 6. MPRIS Session Client
    let mpris_client = if host_safe_dbus {
        MprisController::connect_session().await.ok()
    } else {
        None
    };

    // Seed initial network/BT/MPRIS snapshots non-blockingly
    if let Some(ref nm) = nm_client {
        let nm_c = nm.clone();
        let ui_c = ui_tx.clone();
        tokio::spawn(async move {
            let status = nm_c.status().await.ok();
            let access_points = nm_c.list_access_points().await.unwrap_or_default();
            let _ = ui_c.send(UiEvent::NetworkUpdated {
                status,
                access_points,
            });
        });
    }
    if let Some(ref bz) = bluez_client {
        let bz_c = bz.clone();
        let ui_c = ui_tx.clone();
        tokio::spawn(async move {
            if let Ok(snap) = bz_c.snapshot().await {
                let _ = ui_c.send(UiEvent::BluetoothUpdated(snap));
            }
        });
    }
    if let Some(ref mp) = mpris_client {
        let mp_c = mp.clone();
        let ui_c = ui_tx.clone();
        tokio::spawn(async move {
            if let Ok(track) = mp_c.active_track().await {
                let _ = ui_c.send(UiEvent::MprisUpdated(track));
            }
        });
    }

    // 7. Native Wayland Clipboard Daemon (`ext-data-control-v1` / `zwlr-data-control-v1`)
    let clipboard_daemon = if allow_compositor_connect && env::var_os("WAYLAND_DISPLAY").is_some() {
        match ClipboardDaemonHandle::spawn() {
            Ok((handle, mut clip_rx)) => {
                let ui_tx_clip = ui_tx.clone();
                tokio::spawn(async move {
                    while let Some(ev) = clip_rx.recv().await {
                        if let ClipboardEvent::SelectionCaptured {
                            mime_type, bytes, ..
                        } = ev
                        {
                            let _ = ui_tx_clip
                                .send(UiEvent::WaylandClipboardCaptured { mime_type, bytes });
                        }
                    }
                });
                Some(handle)
            }
            Err(err) => {
                tracing::debug!(?err, "Wayland clipboard daemon unavailable");
                None
            }
        }
    } else {
        None
    };

    // 8. Native Wayland `ext-idle-notify-v1` Idle Watcher (`power.json` 3-tier schedule)
    let (inh_tx, mut inh_rx) = tokio::sync::watch::channel(false);
    let mut logind_inhibit_guard: Option<InhibitGuard> = None;
    let _idle_watcher = if !ephemeral && env::var_os("WAYLAND_DISPLAY").is_some() {
        let schedule = IdlePowerSchedule {
            lock_timeout: (user_state.power.lock_minutes > 0)
                .then(|| Duration::from_secs(u64::from(user_state.power.lock_minutes) * 60)),
            dpms_off_timeout: (user_state.power.screen_minutes > 0)
                .then(|| Duration::from_secs(u64::from(user_state.power.screen_minutes) * 60)),
            suspend_timeout: (user_state.power.suspend_minutes > 0)
                .then(|| Duration::from_secs(u64::from(user_state.power.suspend_minutes) * 60)),
            lock_ignores_inhibitors: false,
        };
        match IdleWatcherHandle::spawn(schedule) {
            Ok((handle, mut idle_rx)) => {
                let niri_idle = niri_client.clone();
                let logind_idle = logind_mgr.clone();
                tokio::spawn(async move {
                    while let Some(ev) = idle_rx.recv().await {
                        let currently_inhibited = *inh_rx.borrow_and_update();
                        if currently_inhibited {
                            continue;
                        }
                        match ev {
                            IdleEvent::Idled(IdleStage::Lock) => {
                                spawn_session_locker_detached();
                            }
                            IdleEvent::Idled(IdleStage::DpmsOff) => {
                                if let Some(ref niri) = niri_idle {
                                    let _ = niri.set_monitors_powered(false).await;
                                }
                            }
                            IdleEvent::Resumed(IdleStage::DpmsOff) => {
                                if let Some(ref niri) = niri_idle {
                                    let _ = niri.set_monitors_powered(true).await;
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
                });
                Some(handle)
            }
            Err(err) => {
                tracing::debug!(?err, "Wayland ext-idle-notify-v1 watcher unavailable");
                None
            }
        }
    } else {
        None
    };

    // 9. Hardware Monitor (sampled ONLY on-demand when Quick Control Deck is visible!)
    let mut hw_monitor = HardwareMonitor::new();

    // 10. Supervised `selandia-studio` child handle (zero zombies, zero FD leaks!)
    let mut studio_child: Option<Child> = None;

    // 11. Persistent Night Light gamma LUT worker (keeps `zwlr_gamma_control_v1` FD alive while active!)
    let night_light_tx = spawn_persistent_night_light_worker();
    if !ephemeral
        && user_state.night_light.enabled
        && let Some(ref tx) = night_light_tx
    {
        let _ = tx.send((true, u32::from(user_state.night_light.kelvin)));
    }

    loop {
        tokio::select! {
            Some(focused_win) = niri_focus_rx.recv() => {
                if let Some(outcome) = perf_orchestrator.on_focused_window_changed(focused_win.as_ref()).await {
                    let _ = ui_tx.send(UiEvent::PerfOutcomeApplied {
                        mode: outcome.mode,
                        recommended_dnd: outcome.recommended_dnd,
                    });
                }
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                match cmd {
                    BackendCommand::FocusWorkspaceId(id) => {
                        if let Some(ref niri) = niri_client {
                            let _ = niri.focus_workspace_id(id).await;
                        }
                    }
                    BackendCommand::FocusWorkspaceIndex(idx) => {
                        if let Some(ref niri) = niri_client {
                            let _ = niri.action(NiriAction::FocusWorkspace(WorkspaceReference::Index(idx))).await;
                        }
                    }
                    BackendCommand::StepWorkspace(dir) => {
                        if let Some(ref niri) = niri_client {
                            let act = if dir < 0 {
                                NiriAction::FocusWorkspaceUp
                            } else {
                                NiriAction::FocusWorkspaceDown
                            };
                            let _ = niri.action(act).await;
                        }
                    }
                    BackendCommand::FocusWindow(win_id) => {
                        if let Some(ref niri) = niri_client {
                            let _ = niri.focus_window(win_id).await;
                        }
                    }
                    BackendCommand::ToggleOverview => {
                        if let Some(ref niri) = niri_client {
                            let _ = niri.toggle_overview().await;
                        }
                    }
                    BackendCommand::SetVolumePercent(pct) => {
                        if !ephemeral {
                            let _ = audio.set_sink_volume(None, pct).await;
                            if let Ok(snap) = audio.refresh_snapshot().await {
                                let _ = ui_tx.send(UiEvent::AudioUpdated(snap));
                            }
                        }
                    }
                    BackendCommand::StepVolume(delta) => {
                        if !ephemeral
                            && audio.step_default_volume(delta).await.is_ok()
                            && let Ok(snap) = audio.cached_snapshot().await.pipe_ok()
                        {
                            let _ = ui_tx.send(UiEvent::AudioUpdated(snap));
                        }
                    }
                    BackendCommand::ToggleMute => {
                        if !ephemeral && audio.toggle_default_mute().await.is_ok() {
                            let snap = audio.cached_snapshot().await;
                            let _ = ui_tx.send(UiEvent::AudioUpdated(snap));
                        }
                    }
                    BackendCommand::ToggleMicMute => {
                        if !ephemeral && audio.toggle_default_mic_mute().await.is_ok() {
                            let snap = audio.cached_snapshot().await;
                            let _ = ui_tx.send(UiEvent::AudioUpdated(snap));
                        }
                    }
                    BackendCommand::SetOveramp(enabled) => {
                        audio.set_overamp_enabled(enabled);
                        if !ephemeral {
                            let snap = audio.cached_snapshot().await;
                            let _ = ui_tx.send(UiEvent::AudioUpdated(snap));
                        }
                    }
                    BackendCommand::SelectSink(sink_name) => {
                        if !ephemeral && audio.set_default_sink(&sink_name).await.is_ok() {
                            let snap = audio.cached_snapshot().await;
                            let _ = ui_tx.send(UiEvent::AudioUpdated(snap));
                        }
                    }
                    BackendCommand::SetBrightnessPercent(pct) => {
                        brightness.set_percent(pct);
                    }
                    BackendCommand::SetNightLight { enabled, kelvin } => {
                        if allow_compositor_connect
                            && let Some(ref tx) = night_light_tx
                        {
                            let _ = tx.send((enabled, kelvin));
                        }
                    }
                    BackendCommand::SetWifiEnabled(enabled) => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.set_wifi_enabled(enabled).await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated { status, access_points });
                        }
                    }
                    BackendCommand::RequestWifiScan => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.request_wifi_scan().await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated { status, access_points });
                        }
                    }
                    BackendCommand::ConnectWifi { ssid } => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.connect_wifi(&ssid, None).await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated { status, access_points });
                        }
                    }
                    BackendCommand::DisconnectWifi => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.disconnect_wifi().await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated { status, access_points });
                        }
                    }
                    BackendCommand::RefreshNetwork => {
                        if let Some(ref nm) = nm_client {
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated { status, access_points });
                        }
                    }
                    BackendCommand::SetBluetoothPowered(powered) => {
                        if let Some(ref bz) = bluez_client {
                            let _ = bz.set_powered(powered).await;
                            if let Ok(snap) = bz.snapshot().await {
                                let _ = ui_tx.send(UiEvent::BluetoothUpdated(snap));
                            }
                        }
                    }
                    BackendCommand::RefreshBluetooth => {
                        if let Some(ref bz) = bluez_client
                            && let Ok(snap) = bz.snapshot().await
                        {
                            let _ = ui_tx.send(UiEvent::BluetoothUpdated(snap));
                        }
                    }
                    BackendCommand::SetBluetoothDeviceConnected { object_path, connect } => {
                        if let Some(ref bz) = bluez_client {
                            if connect {
                                let _ = bz.connect_device(&object_path).await;
                            } else {
                                let _ = bz.disconnect_device(&object_path).await;
                            }
                            if let Ok(snap) = bz.snapshot().await {
                                let _ = ui_tx.send(UiEvent::BluetoothUpdated(snap));
                            }
                        }
                    }
                    BackendCommand::ApplyPerfMode { mode, auto_enabled } => {
                        perf_orchestrator.set_auto_enabled(auto_enabled);
                        if !ephemeral {
                            let outcome = perf_orchestrator.apply_mode(mode, false).await;
                            let _ = ui_tx.send(UiEvent::PerfOutcomeApplied {
                                mode: outcome.mode,
                                recommended_dnd: outcome.recommended_dnd,
                            });
                        }
                    }
                    BackendCommand::SetIdleInhibited(inhibited) => {
                        let _ = inh_tx.send(inhibited);
                        if !inhibited {
                            logind_inhibit_guard = None;
                        } else if logind_inhibit_guard.is_none()
                            && let Some(ref lg) = logind_mgr
                        {
                            logind_inhibit_guard = lg
                                .inhibit_idle_sleep("selandia-shell", "User enabled Stay-Awake mode")
                                .await
                                .ok();
                        }
                    }
                    BackendCommand::MediaControl(command) => {
                        if let Some(ref mp) = mpris_client {
                            let _ = mp.dispatch(command, None).await;
                            if let Ok(track) = mp.active_track().await {
                                let _ = ui_tx.send(UiEvent::MprisUpdated(track));
                            }
                        }
                    }
                    BackendCommand::RefreshMpris => {
                        if let Some(ref mp) = mpris_client
                            && let Ok(track) = mp.active_track().await
                        {
                            let _ = ui_tx.send(UiEvent::MprisUpdated(track));
                        }
                    }
                    BackendCommand::SampleHardwareOnce => {
                        if let Ok(snap) = hw_monitor.sample() {
                            let _ = ui_tx.send(UiEvent::HardwareSampled(snap));
                        }
                    }
                    BackendCommand::PublishClipboard {
                        mime_type,
                        bytes,
                        auto_paste_for_app,
                    } => {
                        if let Some(ref cb) = clipboard_daemon {
                            let _ = cb.set_clipboard(mime_type, bytes);
                        }
                        if let Some(focused_app) = auto_paste_for_app
                            && allow_compositor_connect
                        {
                            tokio::spawn(async move {
                                // Allow Omni-Ray layer surface keyboard grab to release cleanly
                                // so the underlying Niri window receives the injected paste chord.
                                tokio::time::sleep(Duration::from_millis(35)).await;
                                let _ = tokio::task::spawn_blocking(move || {
                                    if let Ok(mut vkbd) = VirtualKeyboard::connect() {
                                        let _ = vkbd.inject_paste_for_app(focused_app.as_deref());
                                    }
                                })
                                .await;
                            });
                        }
                    }
                    BackendCommand::ClearWaylandClipboard => {
                        if let Some(ref cb) = clipboard_daemon {
                            let _ = cb.clear_clipboard();
                        }
                    }
                    BackendCommand::WriteCrossAppTheme(theme) => {
                        if !ephemeral {
                            drop(tokio::task::spawn_blocking(move || {
                                if let Some(targets) = resolve_host_theme_targets() {
                                    let _ = write_cross_app_themes(&theme, &targets, 1.25);
                                }
                            }));
                        }
                    }
                    BackendCommand::OpenStudio(tab_opt) => {
                        // Reap finished child if any
                        if let Some(ref mut ch) = studio_child
                            && ch.try_wait().ok().flatten().is_some()
                        {
                            studio_child = None;
                        }
                        if !ephemeral {
                            if studio_child.is_none() {
                                studio_child = spawn_studio_child(tab_opt);
                            } else if let Some(tab) = tab_opt {
                                // Forward tab selection via single-instance activation
                                let _ = spawn_studio_child(Some(tab));
                            }
                        }
                    }
                    BackendCommand::CloseStudio => {
                        if let Some(mut ch) = studio_child.take() {
                            let _ = ch.kill().await;
                        }
                    }
                    BackendCommand::ExecutePower(kind) => {
                        if ephemeral {
                            tracing::info!(?kind, "ephemeral mode: skipping destructive power action");
                            continue;
                        }
                        match kind {
                            PowerActionKind::Lock => {
                                spawn_session_locker_detached();
                            }
                            PowerActionKind::Suspend => {
                                spawn_session_locker_detached();
                                tokio::time::sleep(Duration::from_millis(120)).await;
                                if let Some(ref lg) = logind_mgr {
                                    let _ = lg.suspend().await;
                                }
                            }
                            PowerActionKind::Logout => {
                                if let Some(ref lg) = logind_mgr {
                                    let _ = lg.terminate_current_session().await;
                                }
                            }
                            PowerActionKind::Reboot => {
                                if let Some(ref lg) = logind_mgr {
                                    let _ = lg.reboot().await;
                                }
                            }
                            PowerActionKind::PowerOff => {
                                if let Some(ref lg) = logind_mgr {
                                    let _ = lg.power_off().await;
                                }
                            }
                        }
                    }
                    BackendCommand::AuthenticatePolkit {
                        username,
                        cookie,
                        password,
                    } => {
                        let ui_tx_pk = ui_tx.clone();
                        tokio::spawn(async move {
                            let cookie_clone = cookie.clone();
                            match authenticate_polkit_cookie(&username, &cookie, password).await {
                                Ok(outcome) => {
                                    let err_msg = if outcome.authorized {
                                        None
                                    } else {
                                        Some(
                                            outcome
                                                .error_messages
                                                .first()
                                                .cloned()
                                                .unwrap_or_else(|| "密码验证未通过，请重试".to_string()),
                                        )
                                    };
                                    let _ = ui_tx_pk.send(UiEvent::PolkitAuthFinished {
                                        cookie: cookie_clone,
                                        authorized: outcome.authorized,
                                        error_message: err_msg,
                                    });
                                }
                                Err(err) => {
                                    let _ = ui_tx_pk.send(UiEvent::PolkitAuthFinished {
                                        cookie: cookie_clone,
                                        authorized: false,
                                        error_message: Some(err.to_string()),
                                    });
                                }
                            }
                        });
                    }
                }
            }
        }
    }

    if let Some(mut ch) = studio_child.take() {
        let _ = ch.kill().await;
    }
}

trait PipeOk: Sized {
    fn pipe_ok(self) -> Result<Self, ()> {
        Ok(self)
    }
}
impl<T> PipeOk for T {}

fn resolve_host_theme_targets() -> Option<ThemeTargetPaths> {
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(ThemeTargetPaths::under_roots(config_home, data_home))
}

fn spawn_persistent_night_light_worker() -> Option<std::sync::mpsc::Sender<(bool, u32)>> {
    env::var_os("WAYLAND_DISPLAY")?;
    let (tx, rx) = std::sync::mpsc::channel::<(bool, u32)>();
    std::thread::Builder::new()
        .name("selandia-wl-gamma".to_string())
        .spawn(move || {
            let mut ctrl: Option<NightLightController> = None;
            while let Ok((enabled, kelvin)) = rx.recv() {
                let mut latest = (enabled, kelvin);
                while let Ok(next) = rx.try_recv() {
                    latest = next;
                }
                let (en, k) = latest;
                if en {
                    if ctrl.is_none() {
                        ctrl = NightLightController::connect().ok();
                    }
                    if let Some(ref mut c) = ctrl {
                        let _ = c.apply_kelvin(k.clamp(2500, 6500), 1.0);
                    }
                } else if let Some(ref mut c) = ctrl {
                    let _ = c.reset();
                }
            }
        })
        .ok()?;
    Some(tx)
}

fn resolve_sibling_or_path_binary(name: &str) -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .map(|d| d.join(name))
        .find(|p| Path::is_file(p))
}

fn spawn_session_locker_detached() {
    let Some(bin) = resolve_sibling_or_path_binary("selandia-lock") else {
        tracing::warn!("selandia-lock binary not found in sibling dir or $PATH");
        return;
    };
    let mut cmd = std::process::Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        // Reap cleanly on a detached thread so `selandia-lock` never leaves a zombie!
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn spawn_studio_child(tab: Option<StudioTab>) -> Option<Child> {
    let bin = resolve_sibling_or_path_binary("selandia-studio")?;
    let mut cmd = Command::new(bin);
    if let Some(t) = tab {
        cmd.arg(t.as_slug());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd.spawn().ok()
}
