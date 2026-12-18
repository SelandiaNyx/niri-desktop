//! Asynchronous Tokio backend hub connecting `selandia_sys` and `selandia_wayland`
//! subsystems (including non-blocking multi-source wireless peripheral battery probing)
//! without ever blocking the GTK4 main loop, with clean graceful degradation inside
//! isolated/nested test environments.

use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use selandia_design::{ThemeTargetPaths, write_cross_app_themes};
use selandia_ipc::{PerfMode, StudioTab, is_valid_studio_card_id};
use selandia_sys::{
    AiStreamEvent, AspectCategory, AudioController, AudioSnapshot, BluetoothSnapshot, BluezClient,
    BrightnessBackend, BrightnessController, HardwareMonitor, InhibitGuard, LogindManager,
    MprisController, NetworkManagerClient, NiriAction, NiriClient, NiriEvent, NiriLiveState,
    NiriOutput, PerfOrchestrator, PerfPolicyConfig, PolkitAgentEvent, PolkitAgentRegistration,
    PowerProfilesClient, ScreenRecorderConfig, ScreenRecorderController, ScreenRecordingResult,
    SniItemClient, StatusNotifierWatcherHandle, UserDesktopState, WallpaperBackendController,
    WallpaperItem, WallpaperKind, WallpaperLibraryFilter, WallpaperLibrarySnapshot,
    WallpaperRenderAction, WallpaperResolution, WallpaperSource, WallpaperStateFile,
    WorkspaceReference, authenticate_polkit_cookie, compute_output_occlusion,
    load_user_desktop_state, parse_workshop_project_dir, probe_wireless_battery_snapshot,
    run_screen_ocr, scan_desktop_apps, scan_wallpaper_library, sha256_hex, state_root_dir,
    stream_chat_completion,
};
use selandia_wayland::{
    ClipboardDaemonHandle, ClipboardEvent, IdleEvent, IdlePowerSchedule, IdleStage,
    IdleWatcherHandle, NightLightController, VirtualKeyboard,
};
use tokio::process::{Child, Command};
use tokio::sync::{RwLock, mpsc, oneshot};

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
    let host_safe_dbus = !ephemeral
        || is_private_probe
        || env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .is_some_and(|a| {
                a.contains("/tmp/") || a.contains("selandia-") || a.contains("private")
            });

    let mut bg_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::with_capacity(8);
    let (dbus_notif_tx, mut dbus_notif_rx) = mpsc::unbounded_channel::<DbusNotificationCommand>();
    let mut dbus_notif_conn = if host_safe_dbus {
        spawn_notifications_dbus_server(dbus_notif_tx, notif_sig_rx).await
    } else {
        None
    };

    {
        let ui_tx_notif = ui_tx.clone();
        let mut next_id: u32 = 1;
        let mut sync_tag_ids: HashMap<String, u32> = HashMap::new();
        let mut active_ids: HashSet<u32> = HashSet::new();
        bg_tasks.push(tokio::spawn(async move {
            while let Some(cmd) = dbus_notif_rx.recv().await {
                match cmd {
                    DbusNotificationCommand::Notify { payload, reply_tx } => {
                        let assigned = if payload.replaces_id != 0 {
                            payload.replaces_id
                        } else if let Some(ref tag) = payload.sync_tag
                            && let Some(&prev) = sync_tag_ids.get(tag)
                        {
                            prev
                        } else {
                            let id = next_id;
                            next_id = next_id.wrapping_add(1).max(1);
                            if let Some(ref tag) = payload.sync_tag {
                                if sync_tag_ids.len() >= 256 {
                                    sync_tag_ids.clear();
                                }
                                sync_tag_ids.insert(tag.clone(), id);
                            }
                            id
                        };
                        if active_ids.len() >= 1024 {
                            active_ids.clear();
                        }
                        active_ids.insert(assigned);
                        let _ = reply_tx.send(assigned);
                        let _ = ui_tx_notif.send(UiEvent::DbusNotificationArrived {
                            notif: payload,
                            assigned_id: assigned,
                        });
                    }
                    DbusNotificationCommand::Close { id, reply_tx } => {
                        let existed = active_ids.remove(&id);
                        let _ = reply_tx.send(existed);
                        if existed {
                            let _ = ui_tx_notif.send(UiEvent::DbusNotificationCloseRequested(id));
                        }
                    }
                }
            }
        }));
    }

    // 1B. Native Freedesktop & KDE `StatusNotifierWatcher` + `StatusNotifierHost` on Session D-Bus
    let mut sni_conn: Option<zbus::Connection> =
        if host_safe_dbus && env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            match StatusNotifierWatcherHandle::start_session().await {
                Ok(watcher) => {
                    let conn = watcher.connection().clone();
                    let mut items_rx = watcher.watch_items();
                    let mut updates_rx = watcher.watch_item_updates();
                    let ui_tx_tray = ui_tx.clone();
                    bg_tasks.push(tokio::spawn(async move {
                        let initial = watcher.snapshot_all_items(24).await;
                        if !initial.is_empty() {
                            let _ = ui_tx_tray.send(UiEvent::TrayItemsUpdated(initial));
                        }
                        loop {
                            let changed = tokio::select! {
                                res = items_rx.changed() => {
                                    let _ = items_rx.borrow_and_update();
                                    res.is_ok()
                                }
                                res = updates_rx.changed() => {
                                    let _ = updates_rx.borrow_and_update();
                                    if res.is_ok() {
                                        // Coalesce rapid NewIcon + NewToolTip + NewStatus bursts (e.g. Fcitx5 IM toggle).
                                        tokio::time::sleep(Duration::from_millis(45)).await;
                                        let _ = updates_rx.borrow_and_update();
                                    }
                                    res.is_ok()
                                }
                            };
                            if !changed {
                                break;
                            }
                            let snaps = watcher.snapshot_all_items(24).await;
                            let _ = ui_tx_tray.send(UiEvent::TrayItemsUpdated(snaps));
                        }
                    }));
                    Some(conn)
                }
                Err(err) => {
                    tracing::debug!(?err, "StatusNotifierWatcher registration skipped");
                    None
                }
            }
        } else {
            None
        };

    // 2. Niri `$NIRI_SOCKET` Live EventStream & Client
    let allow_compositor_connect = !ephemeral || is_private_probe;
    let niri_client = if allow_compositor_connect {
        NiriClient::from_env().ok()
    } else {
        None
    };

    let mut niri_outputs: HashMap<String, NiriOutput> = HashMap::new();
    if let Some(ref niri) = niri_client
        && let Ok(outs) = niri.outputs().await
    {
        niri_outputs = outs;
    }

    // 3. PipeWire / PulseAudio Controller & Event-Driven Subscriber
    let audio = AudioController::new(false);
    let (audio_internal_tx, mut audio_internal_rx) = mpsc::unbounded_channel::<AudioSnapshot>();
    let mut audio_sub_task: Option<tokio::task::JoinHandle<()>> = None;
    if !ephemeral {
        let (mut audio_rx, audio_task) = audio.subscribe();
        audio_sub_task = Some(audio_task);
        let ui_tx_audio = ui_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            while audio_rx.changed().await.is_ok() {
                let snap = audio_rx.borrow_and_update().clone();
                let _ = audio_internal_tx.send(snap.clone());
                let _ = ui_tx_audio.send(UiEvent::AudioUpdated(snap));
            }
        }));
    }

    // 4. System D-Bus Clients (`NetworkManager`, `BlueZ`, `PowerProfiles`, `Logind`, `PolkitAgent`)
    let (nm_client, bluez_client, ppd_client, logind_mgr, mut polkit_reg) = if !ephemeral {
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
                    bg_tasks.push(tokio::spawn(async move {
                        while let Some(ev) = polkit_rx.recv().await {
                            match ev {
                                PolkitAgentEvent::BeginAuthentication(prompt) => {
                                    let _ = ui_tx_pk.send(UiEvent::PolkitPromptRequested(prompt));
                                }
                                PolkitAgentEvent::CancelAuthentication { cookie } => {
                                    let _ = ui_tx_pk.send(UiEvent::PolkitPromptCancelled(cookie));
                                }
                            }
                        }
                    }));
                    Some(Arc::new(reg))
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

    let active_locker_pid = Arc::new(AtomicU32::new(0));
    let (locker_state_tx, mut locker_state_rx) = mpsc::unbounded_channel::<bool>();
    if let Some(ref logind) = logind_mgr
        && let Ok((mut sleep_rx, sleep_task)) = logind.subscribe_prepare_for_sleep().await
    {
        bg_tasks.push(sleep_task);
        let locker_slot = Arc::clone(&active_locker_pid);
        let locker_tx = locker_state_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            while let Some(going_to_sleep) = sleep_rx.recv().await {
                if going_to_sleep {
                    spawn_session_locker_detached(&locker_slot, &locker_tx);
                }
            }
        }));
    }

    // 5. 4-Stage `PerfOrchestrator` + Niri Window-Focus & Occlusion Watcher
    let mut gaming_mute_wallpaper = user_state.performance.gaming_mute_wallpaper;
    let mut gaming_pause_wallpaper = user_state.performance.gaming_pause_wallpaper;
    let mut current_perf_mode = user_state.performance.resolved_perf_mode();

    let perf_policy = PerfPolicyConfig {
        work_mode: user_state.performance.resolved_work_mode(),
        auto_dynamic: user_state.performance.auto_dynamic,
        gaming_vrr: user_state.performance.gaming_vrr,
        gaming_low_latency_audio: user_state.performance.gaming_low_latency_audio,
        gaming_auto_dnd: user_state.performance.gaming_auto_dnd,
        gaming_mute_wallpaper,
        gaming_pause_wallpaper,
        custom_game_app_ids: Vec::new(),
    };
    let mut perf_orchestrator = PerfOrchestrator::new(
        ppd_client,
        niri_client.clone(),
        audio.clone(),
        perf_policy,
    );

    let (niri_live_tx, mut niri_live_rx) = mpsc::unbounded_channel::<(NiriLiveState, bool)>();
    let (niri_outputs_tx, mut niri_outputs_rx) = mpsc::unbounded_channel::<()>();
    if let Some(ref niri) = niri_client {
        let (mut niri_state_rx, mut niri_ev_rx, niri_task) = niri.subscribe_events();
        bg_tasks.push(niri_task);
        let ui_tx_niri = ui_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            let mut last_focused_id = None;
            while niri_state_rx.changed().await.is_ok() {
                let live = niri_state_rx.borrow_and_update().clone();
                let focus_changed = live.focused_window_id != last_focused_id;
                if focus_changed {
                    last_focused_id = live.focused_window_id;
                }
                let _ = niri_live_tx.send((live.clone(), focus_changed));
                let _ = ui_tx_niri.send(UiEvent::NiriUpdated(live));
            }
        }));
        let out_tx = niri_outputs_tx;
        bg_tasks.push(tokio::spawn(async move {
            while let Some(ev) = niri_ev_rx.recv().await {
                if matches!(
                    ev,
                    NiriEvent::OutputsChanged
                        | NiriEvent::ConfigLoaded { failed: false }
                        | NiriEvent::WorkspacesChanged { .. }
                ) {
                    let _ = out_tx.send(());
                }
            }
        }));
    } else {
        drop(niri_outputs_tx);
    }

    // 6. MPRIS Session Client
    let mpris_client = if host_safe_dbus {
        MprisController::connect_session().await.ok()
    } else {
        None
    };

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
    let (latest_bt_tx, latest_bt_rx) =
        tokio::sync::watch::channel::<Option<BluetoothSnapshot>>(None);
    let wireless_probe_inflight = Arc::new(AtomicBool::new(false));
    let wireless_probe_queued = Arc::new(AtomicBool::new(false));

    if let Some(ref bz) = bluez_client {
        let bz_c = bz.clone();
        let ui_c = ui_tx.clone();
        let bt_watch_tx = latest_bt_tx.clone();
        let bt_watch_rx = latest_bt_rx.clone();
        let wb_inflight = Arc::clone(&wireless_probe_inflight);
        let wb_queued = Arc::clone(&wireless_probe_queued);
        tokio::spawn(async move {
            match bz_c.snapshot().await {
                Ok(snap) => {
                    bt_watch_tx.send_replace(Some(snap.clone()));
                    let _ = ui_c.send(UiEvent::BluetoothUpdated(snap));
                }
                Err(_) => {
                    // BlueZ unavailable at startup: still probe UPower, sysfs, and Razer hidraw.
                    trigger_wireless_battery_probe(&wb_inflight, &wb_queued, &bt_watch_rx, &ui_c);
                }
            }
        });
    } else if !ephemeral {
        trigger_wireless_battery_probe(
            &wireless_probe_inflight,
            &wireless_probe_queued,
            &latest_bt_rx,
            &ui_tx,
        );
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
    let mut clipboard_daemon = if allow_compositor_connect && env::var_os("WAYLAND_DISPLAY").is_some() {
        match ClipboardDaemonHandle::spawn() {
            Ok((handle, mut clip_rx)) => {
                let ui_tx_clip = ui_tx.clone();
                bg_tasks.push(tokio::spawn(async move {
                    while let Some(ev) = clip_rx.recv().await {
                        if let ClipboardEvent::SelectionCaptured {
                            mime_type, bytes, ..
                        } = ev
                        {
                            let _ = ui_tx_clip
                                .send(UiEvent::WaylandClipboardCaptured { mime_type, bytes });
                        }
                    }
                }));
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

    // 8. Native Wayland `ext-idle-notify-v1` Idle Watcher
    let (inh_tx, mut inh_rx) = tokio::sync::watch::channel(false);
    let mut logind_inhibit_guard: Option<InhibitGuard> = None;
    let mut idle_watcher = if !ephemeral && env::var_os("WAYLAND_DISPLAY").is_some() {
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
                let locker_slot = Arc::clone(&active_locker_pid);
                let locker_tx = locker_state_tx.clone();
                bg_tasks.push(tokio::spawn(async move {
                    while let Some(ev) = idle_rx.recv().await {
                        if matches!(ev, IdleEvent::Resumed(IdleStage::DpmsOff)) {
                            if let Some(ref niri) = niri_idle {
                                let _ = niri.set_monitors_powered(true).await;
                            }
                            continue;
                        }
                        let currently_inhibited = *inh_rx.borrow_and_update();
                        if currently_inhibited {
                            continue;
                        }
                        match ev {
                            IdleEvent::Idled(IdleStage::Lock) => {
                                spawn_session_locker_detached(&locker_slot, &locker_tx);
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
    } else {
        None
    };

    // 9. Hardware Monitor (sampled ONLY on-demand when Quick Control Deck is visible!)
    let mut hw_monitor = HardwareMonitor::new();

    // 10. Supervised `selandia-studio` process reaper (`child.wait().await` -> `UiEvent::StudioProcessExited`)
    let active_studio_pid = Arc::new(AtomicU32::new(0));
    let mut studio_kill_tx: Option<oneshot::Sender<()>> = None;

    // 11. Persistent Night Light gamma LUT worker
    let mut night_light_tx = spawn_persistent_night_light_worker();
    if !ephemeral
        && user_state.night_light.enabled
        && let Some(ref tx) = night_light_tx
    {
        let _ = tx.send((true, u32::from(user_state.night_light.kelvin)));
    }

    // 12. Native Wallpaper Engine (`selandia-wallpaperd` primary / `mpvpaper` fallback / static crossfade + smart pause & mute + playlist)
    if !ephemeral {
        WallpaperBackendController::reap_stale_managed_renderer();
    }
    let mut wp_controller = if ephemeral {
        WallpaperBackendController::new(PathBuf::from("/dev/null"), WallpaperStateFile::default())
    } else {
        WallpaperBackendController::from_default_state()
    };
    let wp_eof_notify = wp_controller.wallpaperd_eof_notifier();
    let wp_library: Arc<RwLock<WallpaperLibrarySnapshot>> =
        Arc::new(RwLock::new(WallpaperLibrarySnapshot::default()));
    let (wp_boot_tx, mut wp_boot_rx) = oneshot::channel::<()>();
    if !ephemeral {
        let init_state = wp_controller.state().clone();
        let lib_slot = Arc::clone(&wp_library);
        tokio::spawn(async move {
            if let Ok(scanned) =
                tokio::task::spawn_blocking(move || scan_wallpaper_library(&init_state, &[])).await
            {
                *lib_slot.write().await = scanned;
                let _ = wp_boot_tx.send(());
            }
        });
    } else {
        drop(wp_boot_tx);
    }
    let mut wp_boot_done = ephemeral;

    let mut latest_niri_state = NiriLiveState::default();
    let mut last_primary_dims =
        primary_output_dims(primary_output_name(&latest_niri_state, &niri_outputs).as_deref(), &niri_outputs);
    let mut latest_audio_snap = AudioSnapshot::default();
    let mut last_occluded = false;
    let mut last_perf_mtime: Option<SystemTime> = None;
    let mut last_wp_mtime: Option<SystemTime> = None;

    // 13. Hardware Screen Recorder (`gpu-screen-recorder`) + 1s pulsing status ticker
    let mut screen_recorder = ScreenRecorderController::new();
    let mut ephemeral_rec_started: Option<Instant> = None;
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
    let mut last_desktop_dir_mtimes = if ephemeral {
        Vec::new()
    } else {
        desktop_dir_mtimes()
    };

    let mut wp_health_ticker = tokio::time::interval(Duration::from_millis(1000));
    wp_health_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut wp_boot_retry_left: u8 = if ephemeral { 0 } else { 2 };
    let theme_writer_tx = if ephemeral {
        None
    } else {
        Some(spawn_persistent_theme_writer_worker())
    };

    let mut clean_shutdown_done = false;
    loop {
        tokio::select! {
            _ = wp_eof_notify.notified(), if !ephemeral => {
                // Instant zero-latency playlist advancement when `selandia-wallpaperd` pushes
                // `WallpaperdEvent::VideoEof` on exact `MPV_END_FILE_REASON_EOF`.
                sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                if wp_controller.poll_video_playback_finished().await {
                    advance_wallpaper_playlist_once(
                        &mut wp_controller,
                        &wp_library,
                        &latest_niri_state,
                        &niri_outputs,
                        &audio,
                        &latest_audio_snap,
                        last_occluded,
                        current_perf_mode,
                        gaming_pause_wallpaper,
                        gaming_mute_wallpaper,
                        &ui_tx,
                    )
                    .await;
                }
            }
            Some(locked) = locker_state_rx.recv(), if !ephemeral => {
                let _ = wp_controller.set_screen_locked(locked).await;
            }
            Ok(()) = &mut wp_boot_rx, if !wp_boot_done => {
                wp_boot_done = true;
                if let Some(sel) = wp_controller.state().selection.clone()
                    && !sel.path.is_empty()
                {
                    let lib = wp_library.read().await;
                    if let Some(item) = resolve_wallpaper_item_for_path(&sel.path, &lib, wp_controller.state()) {
                        let primary_out = primary_output_name(&latest_niri_state, &niri_outputs);
                        let primary_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                        let eff_disp = wp_controller
                            .state()
                            .effective_display_for(Some(&item.canonical_key));
                        let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                        if sel.mode == "live" || item.kind != selandia_sys::WallpaperKind::Image {
                            if let Ok(act) = wp_controller.apply_wallpaper_for_output(
                                &item,
                                primary_out.as_deref(),
                                primary_dims,
                                lib.assets_dir.as_deref(),
                            ).await {
                                wp_boot_retry_left = 0;
                                dispatch_wallpaper_render_action(act, &ui_tx);
                                let _ = wp_controller.sync_smart_mute(
                                    &audio,
                                    &latest_audio_snap,
                                    current_perf_mode,
                                    gaming_mute_wallpaper,
                                ).await;
                            }
                        } else {
                            wp_boot_retry_left = 0;
                            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                                image_path: Some(item.media_path.clone()),
                                external_active: false,
                                fallback_notice: None,
                            });
                        }
                    }
                } else {
                    wp_boot_retry_left = 0;
                }
            }
            _ = wp_health_ticker.tick(), if !ephemeral => {
                // Retry late-mounted volumes (e.g. `/mnt/games`) right after reboot if live selection failed initial scan.
                if wp_boot_done && wp_boot_retry_left > 0 && !wp_controller.has_external_renderer() {
                    wp_boot_retry_left = wp_boot_retry_left.saturating_sub(1);
                    if let Some(sel) = wp_controller.state().selection.clone()
                        && sel.mode == "live"
                        && !sel.path.is_empty()
                    {
                        let retry_state = wp_controller.state().clone();
                        if let Ok(scanned) = tokio::task::spawn_blocking(move || {
                            scan_wallpaper_library(&retry_state, &[])
                        })
                        .await
                        {
                            *wp_library.write().await = scanned;
                        }
                        let lib = wp_library.read().await;
                        if let Some(item) = resolve_wallpaper_item_for_path(&sel.path, &lib, wp_controller.state()) {
                            let primary_out = primary_output_name(&latest_niri_state, &niri_outputs);
                            let primary_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                            let eff_disp = wp_controller
                                .state()
                                .effective_display_for(Some(&item.canonical_key));
                            let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                            if let Ok(act) = wp_controller
                                .apply_wallpaper_for_output(&item, primary_out.as_deref(), primary_dims, lib.assets_dir.as_deref())
                                .await
                            {
                                wp_boot_retry_left = 0;
                                dispatch_wallpaper_render_action(act, &ui_tx);
                            }
                        }
                    } else {
                        wp_boot_retry_left = 0;
                    }
                }

                // Check whether selandia-wallpaperd/mpvpaper/linux-wallpaperengine exited or finished video playback.
                let mut advance_on_video_finish = false;
                if let Some((fallback, clean_video_eof)) =
                    wp_controller.poll_external_renderer_exited_with_status()
                {
                    if clean_video_eof && wp_controller.state().playlist.is_finite_playback() {
                        advance_on_video_finish = true;
                    } else {
                        let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                            image_path: fallback,
                            external_active: false,
                            fallback_notice: None,
                        });
                    }
                } else if wp_controller.has_external_renderer() {
                    // Resolve `auto` aspect-ratio fit from live mpv decoded video dimensions once ready.
                    let primary_out = primary_output_name(&latest_niri_state, &niri_outputs);
                    let primary_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                    wp_controller.probe_and_apply_auto_mpv_fit(primary_dims).await;
                    // Apply deferred occlusion pause once the 1.2s first-frame grace window finishes.
                    let _ = wp_controller
                        .sync_smart_pause(last_occluded, current_perf_mode, gaming_pause_wallpaper)
                        .await;
                    if wp_controller.poll_video_playback_finished().await {
                        advance_on_video_finish = true;
                    }
                }

                if advance_on_video_finish {
                    advance_wallpaper_playlist_once(
                        &mut wp_controller,
                        &wp_library,
                        &latest_niri_state,
                        &niri_outputs,
                        &audio,
                        &latest_audio_snap,
                        last_occluded,
                        current_perf_mode,
                        gaming_pause_wallpaper,
                        gaming_mute_wallpaper,
                        &ui_tx,
                    )
                    .await;
                }
            }
            _ = record_ticker.tick() => {
                if ephemeral {
                    if let Some(started) = ephemeral_rec_started {
                        let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                            active: true,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            finished: None,
                            error: None,
                        });
                    }
                } else {
                    let st = screen_recorder.status();
                    if st.active {
                        let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                            active: true,
                            elapsed_ms: st.elapsed_ms,
                            finished: None,
                            error: None,
                        });
                    }
                }
            }
            _ = playlist_ticker.tick(), if !ephemeral => {
                let prev_finite = wp_controller.state().playlist.is_finite_playback();
                sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                if wp_controller.state().playlist.is_finite_playback() != prev_finite {
                    let primary_out = primary_output_name(&latest_niri_state, &niri_outputs);
                    let primary_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                    let _ = wp_controller.apply_display_live(primary_dims).await;
                }
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let next_item_opt = {
                    let lib = wp_library.read().await;
                    wp_controller
                        .poll_playlist_due(now_ms, &lib.items, &WallpaperLibraryFilter::default())
                        .cloned()
                };
                if let Some(next_item) = next_item_opt {
                    let assets = wp_library.read().await.assets_dir.clone();
                    let primary_out = primary_output_name(&latest_niri_state, &niri_outputs);
                    let primary_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                    let eff_disp = wp_controller
                        .state()
                        .effective_display_for(Some(&next_item.canonical_key));
                    let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                    if let Ok(act) = wp_controller
                        .apply_wallpaper_for_output(&next_item, primary_out.as_deref(), primary_dims, assets.as_deref())
                        .await
                    {
                        dispatch_wallpaper_render_action(act, &ui_tx);
                        let _ = wp_controller
                            .sync_smart_pause(
                                last_occluded,
                                current_perf_mode,
                                gaming_pause_wallpaper,
                            )
                            .await;
                        let _ = wp_controller
                            .sync_smart_mute(
                                &audio,
                                &latest_audio_snap,
                                current_perf_mode,
                                gaming_mute_wallpaper,
                            )
                            .await;
                    }
                }
            }
            _ = desktop_apps_ticker.tick(), if !ephemeral => {
                let next_mtimes = desktop_dir_mtimes();
                if next_mtimes != last_desktop_dir_mtimes {
                    last_desktop_dir_mtimes = next_mtimes;
                    if let Ok(apps) = tokio::task::spawn_blocking(scan_desktop_apps).await {
                        let _ = ui_tx.send(UiEvent::DesktopAppsUpdated(apps));
                    }
                }
            }
            _ = wireless_battery_ticker.tick(), if !ephemeral => {
                trigger_wireless_battery_probe(
                    &wireless_probe_inflight,
                    &wireless_probe_queued,
                    &latest_bt_rx,
                    &ui_tx,
                );
            }
            Some(()) = niri_outputs_rx.recv() => {
                while niri_outputs_rx.try_recv().is_ok() {}
                if let Some(ref niri) = niri_client
                    && let Ok(outs) = niri.outputs().await
                    && !outs.is_empty()
                {
                    niri_outputs = outs;
                    let primary_out = primary_output_name(&latest_niri_state, &niri_outputs);
                    let next_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                    if next_dims != last_primary_dims {
                        last_primary_dims = next_dims;
                        if !ephemeral && wp_controller.has_external_renderer() {
                            let _ = wp_controller.apply_display_live(next_dims).await;
                        }
                    }
                    let occluded = compute_output_occlusion(&latest_niri_state, &niri_outputs, None);
                    last_occluded = occluded;
                    if !ephemeral {
                        let _ = wp_controller
                            .sync_smart_pause(occluded, current_perf_mode, gaming_pause_wallpaper)
                            .await;
                    }
                }
            }
            Some((live, focus_changed)) = niri_live_rx.recv() => {
                if niri_outputs.is_empty()
                    && let Some(ref niri) = niri_client
                    && let Ok(outs) = niri.outputs().await
                {
                    niri_outputs = outs;
                    let primary_out = primary_output_name(&live, &niri_outputs);
                    last_primary_dims = primary_output_dims(primary_out.as_deref(), &niri_outputs);
                }
                if focus_changed {
                    if !ephemeral {
                        sync_perf_policy_from_disk_if_changed(
                            &mut perf_orchestrator,
                            &mut gaming_mute_wallpaper,
                            &mut gaming_pause_wallpaper,
                            &mut last_perf_mtime,
                        )
                        .await;
                    }
                    if let Some(outcome) = perf_orchestrator
                        .on_focused_window_changed(live.focused_window())
                        .await
                    {
                        current_perf_mode = outcome.mode;
                        let _ = ui_tx.send(UiEvent::PerfOutcomeApplied {
                            mode: outcome.mode,
                            recommended_dnd: outcome.recommended_dnd,
                        });
                        if !ephemeral {
                            let _ = wp_controller
                                .sync_smart_mute(
                                    &audio,
                                    &latest_audio_snap,
                                    current_perf_mode,
                                    gaming_mute_wallpaper,
                                )
                                .await;
                        }
                    }
                }
                let occluded = compute_output_occlusion(&live, &niri_outputs, None);
                last_occluded = occluded;
                latest_niri_state = live;
                if !ephemeral {
                    sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                    let _ = wp_controller
                        .sync_smart_pause(occluded, current_perf_mode, gaming_pause_wallpaper)
                        .await;
                }
            }
            Some(audio_snap) = audio_internal_rx.recv() => {
                latest_audio_snap = audio_snap;
                if !ephemeral {
                    sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                    let _ = wp_controller
                        .sync_smart_mute(
                            &audio,
                            &latest_audio_snap,
                            current_perf_mode,
                            gaming_mute_wallpaper,
                        )
                        .await;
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
                            let _ = niri
                                .action(NiriAction::FocusWorkspace(WorkspaceReference::Index(idx)))
                                .await;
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
                    BackendCommand::CloseWindow(win_id) => {
                        if let Some(ref niri) = niri_client {
                            let _ = niri
                                .action(NiriAction::CloseWindow { id: Some(win_id) })
                                .await;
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
                            let _ = ui_tx.send(UiEvent::NetworkUpdated {
                                status,
                                access_points,
                            });
                        }
                    }
                    BackendCommand::RequestWifiScan => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.request_wifi_scan().await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated {
                                status,
                                access_points,
                            });
                        }
                    }
                    BackendCommand::ConnectWifi { ssid } => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.connect_wifi(&ssid, None).await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated {
                                status,
                                access_points,
                            });
                        }
                    }
                    BackendCommand::DisconnectWifi => {
                        if let Some(ref nm) = nm_client {
                            let _ = nm.disconnect_wifi().await;
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated {
                                status,
                                access_points,
                            });
                        }
                    }
                    BackendCommand::RefreshNetwork => {
                        if let Some(ref nm) = nm_client {
                            let status = nm.status().await.ok();
                            let access_points = nm.list_access_points().await.unwrap_or_default();
                            let _ = ui_tx.send(UiEvent::NetworkUpdated {
                                status,
                                access_points,
                            });
                        }
                    }
                    BackendCommand::SetBluetoothPowered(powered) => {
                        if let Some(ref bz) = bluez_client {
                            let _ = bz.set_powered(powered).await;
                            if let Ok(snap) = bz.snapshot().await {
                                latest_bt_tx.send_replace(Some(snap.clone()));
                                let _ = ui_tx.send(UiEvent::BluetoothUpdated(snap));
                            }
                        }
                    }
                    BackendCommand::RefreshBluetooth => {
                        if let Some(ref bz) = bluez_client
                            && let Ok(snap) = bz.snapshot().await
                        {
                            latest_bt_tx.send_replace(Some(snap.clone()));
                            let _ = ui_tx.send(UiEvent::BluetoothUpdated(snap));
                        }
                    }
                    BackendCommand::SetBluetoothDeviceConnected {
                        object_path,
                        connect,
                    } => {
                        if let Some(ref bz) = bluez_client {
                            if connect {
                                let _ = bz.connect_device(&object_path).await;
                            } else {
                                let _ = bz.disconnect_device(&object_path).await;
                            }
                            if let Ok(snap) = bz.snapshot().await {
                                latest_bt_tx.send_replace(Some(snap.clone()));
                                let _ = ui_tx.send(UiEvent::BluetoothUpdated(snap));
                            }
                        }
                    }
                    BackendCommand::RefreshWirelessBatteries => {
                        if !ephemeral {
                            trigger_wireless_battery_probe(
                                &wireless_probe_inflight,
                                &wireless_probe_queued,
                                &latest_bt_rx,
                                &ui_tx,
                            );
                        }
                    }
                    BackendCommand::ApplyPerfMode { mode, auto_enabled } => {
                        current_perf_mode = mode;
                        perf_orchestrator.set_auto_enabled(auto_enabled);
                        if !ephemeral {
                            let outcome = perf_orchestrator.apply_mode(mode, false).await;
                            current_perf_mode = outcome.mode;
                            let mut perf_json = load_user_desktop_state().performance;
                            perf_json.mode = outcome.mode.as_slug().to_string();
                            if outcome.mode != PerfMode::Gaming {
                                perf_json.work_mode = outcome.mode.as_slug().to_string();
                            }
                            perf_json.auto_dynamic = auto_enabled;
                            persist_performance_json(&perf_json);
                            let _ = ui_tx.send(UiEvent::PerfOutcomeApplied {
                                mode: outcome.mode,
                                recommended_dnd: outcome.recommended_dnd,
                            });
                            let _ = wp_controller
                                .sync_smart_pause(
                                    last_occluded,
                                    current_perf_mode,
                                    gaming_pause_wallpaper,
                                )
                                .await;
                            let _ = wp_controller
                                .sync_smart_mute(
                                    &audio,
                                    &latest_audio_snap,
                                    current_perf_mode,
                                    gaming_mute_wallpaper,
                                )
                                .await;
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
                                .inhibit_idle_sleep(
                                    "selandia-shell",
                                    "User enabled Stay-Awake mode",
                                )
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
                        if let Some(ref tx) = theme_writer_tx {
                            let _ = tx.send(*theme);
                        }
                    }
                    BackendCommand::OpenStudio(tab_opt) => {
                        launch_or_activate_studio(
                            ephemeral,
                            tab_opt,
                            None,
                            &active_studio_pid,
                            &mut studio_kill_tx,
                            &ui_tx,
                        );
                    }
                    BackendCommand::OpenStudioCard { tab, card_id } => {
                        if is_valid_studio_card_id(&card_id) {
                            launch_or_activate_studio(
                                ephemeral,
                                Some(tab),
                                Some(&card_id),
                                &active_studio_pid,
                                &mut studio_kill_tx,
                                &ui_tx,
                            );
                        }
                    }
                    BackendCommand::CloseStudio => {
                        if let Some(ktx) = studio_kill_tx.take() {
                            let _ = ktx.send(());
                        }
                    }
                    BackendCommand::WallpaperCycleNext => {
                        if !ephemeral {
                            sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                            let next_opt = {
                                let lib = wp_library.read().await;
                                wp_controller
                                    .select_next_wallpaper(
                                        &lib.items,
                                        &WallpaperLibraryFilter::default(),
                                    )
                                    .cloned()
                            };
                            if let Some(item) = next_opt {
                                let now_ms = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map_or(0, |d| d.as_millis() as u64);
                                wp_controller.note_playlist_step(now_ms);
                                let assets = wp_library.read().await.assets_dir.clone();
                                let primary_out =
                                    primary_output_name(&latest_niri_state, &niri_outputs);
                                let primary_dims =
                                    primary_output_dims(primary_out.as_deref(), &niri_outputs);
                                let eff_disp = wp_controller
                                    .state()
                                    .effective_display_for(Some(&item.canonical_key));
                                let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                                if let Ok(act) = wp_controller
                                    .apply_wallpaper_for_output(
                                        &item,
                                        primary_out.as_deref(),
                                        primary_dims,
                                        assets.as_deref(),
                                    )
                                    .await
                                {
                                    dispatch_wallpaper_render_action(act, &ui_tx);
                                    let _ = wp_controller
                                        .sync_smart_pause(
                                            last_occluded,
                                            current_perf_mode,
                                            gaming_pause_wallpaper,
                                        )
                                        .await;
                                    let _ = wp_controller
                                        .sync_smart_mute(
                                            &audio,
                                            &latest_audio_snap,
                                            current_perf_mode,
                                            gaming_mute_wallpaper,
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                    BackendCommand::WallpaperApplyPath(path) => {
                        if !ephemeral {
                            sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                            let (item_opt, assets) = {
                                let lib = wp_library.read().await;
                                (
                                    resolve_wallpaper_item_for_path(
                                        &path,
                                        &lib,
                                        wp_controller.state(),
                                    ),
                                    lib.assets_dir.clone(),
                                )
                            };
                            if let Some(item) = item_opt {
                                let now_ms = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map_or(0, |d| d.as_millis() as u64);
                                wp_controller.note_playlist_step(now_ms);
                                let primary_out =
                                    primary_output_name(&latest_niri_state, &niri_outputs);
                                let primary_dims =
                                    primary_output_dims(primary_out.as_deref(), &niri_outputs);
                                let eff_disp = wp_controller
                                    .state()
                                    .effective_display_for(Some(&item.canonical_key));
                                let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                                if let Ok(act) = wp_controller
                                    .apply_wallpaper_for_output(
                                        &item,
                                        primary_out.as_deref(),
                                        primary_dims,
                                        assets.as_deref(),
                                    )
                                    .await
                                {
                                    dispatch_wallpaper_render_action(act, &ui_tx);
                                    let _ = wp_controller
                                        .sync_smart_pause(
                                            last_occluded,
                                            current_perf_mode,
                                            gaming_pause_wallpaper,
                                        )
                                        .await;
                                    let _ = wp_controller
                                        .sync_smart_mute(
                                            &audio,
                                            &latest_audio_snap,
                                            current_perf_mode,
                                            gaming_mute_wallpaper,
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                    BackendCommand::WallpaperReloadDisplay => {
                        if !ephemeral {
                            sync_wp_controller_prefs_from_disk_if_changed(&mut wp_controller, &mut last_wp_mtime).await;
                            let sel_key = wp_controller
                                .state()
                                .selection
                                .as_ref()
                                .map(|s| s.path.clone());
                            let eff_disp = wp_controller
                                .state()
                                .effective_display_for(sel_key.as_deref());
                            let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
                            if let Some(ref niri) = niri_client
                                && let Ok(outs) = niri.outputs().await
                                && !outs.is_empty()
                            {
                                niri_outputs = outs;
                            }
                            let primary_out =
                                primary_output_name(&latest_niri_state, &niri_outputs);
                            let primary_dims =
                                primary_output_dims(primary_out.as_deref(), &niri_outputs);
                            let _ = wp_controller.apply_display_live(primary_dims).await;
                            let _ = wp_controller
                                .sync_smart_pause(
                                    last_occluded,
                                    current_perf_mode,
                                    gaming_pause_wallpaper,
                                )
                                .await;
                            let _ = wp_controller
                                .sync_smart_mute(
                                    &audio,
                                    &latest_audio_snap,
                                    current_perf_mode,
                                    gaming_mute_wallpaper,
                                )
                                .await;
                        }
                    }
                    BackendCommand::ToggleScreenRecord => {
                        if ephemeral {
                            if let Some(started) = ephemeral_rec_started.take() {
                                let dur = started.elapsed().as_millis() as u64;
                                let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                                    active: false,
                                    elapsed_ms: 0,
                                    finished: Some(ScreenRecordingResult {
                                        output_path: PathBuf::from("/tmp/ephemeral.mp4"),
                                        duration_ms: dur,
                                        file_size_bytes: 0,
                                    }),
                                    error: None,
                                });
                            } else {
                                ephemeral_rec_started = Some(Instant::now());
                                let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                                    active: true,
                                    elapsed_ms: 0,
                                    finished: None,
                                    error: None,
                                });
                            }
                        } else if screen_recorder.status().active {
                            match screen_recorder.stop().await {
                                Ok(res) => {
                                    let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                                        active: false,
                                        elapsed_ms: 0,
                                        finished: res,
                                        error: None,
                                    });
                                }
                                Err(err) => {
                                    let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                                        active: false,
                                        elapsed_ms: 0,
                                        finished: None,
                                        error: Some(err.to_string()),
                                    });
                                }
                            }
                        } else {
                            match screen_recorder.start(&ScreenRecorderConfig::default()) {
                                Ok(st) => {
                                    let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                                        active: st.active,
                                        elapsed_ms: st.elapsed_ms,
                                        finished: None,
                                        error: None,
                                    });
                                }
                                Err(err) => {
                                    let _ = ui_tx.send(UiEvent::ScreenRecordingChanged {
                                        active: false,
                                        elapsed_ms: 0,
                                        finished: None,
                                        error: Some(err.to_string()),
                                    });
                                }
                            }
                        }
                    }
                    BackendCommand::RunScreenOcr {
                        preferred_lang,
                        delay_ms,
                    } => {
                        if !ephemeral {
                            let ui_ocr = ui_tx.clone();
                            tokio::spawn(async move {
                                if delay_ms > 0 {
                                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                                }
                                let res = run_screen_ocr(preferred_lang.as_deref(), true)
                                    .await
                                    .map_err(|e| e.to_string());
                                let _ = ui_ocr.send(UiEvent::OcrCaptureFinished(res));
                            });
                        }
                    }
                    BackendCommand::RunColorPick { delay_ms } => {
                        if !ephemeral {
                            let ui_cp = ui_tx.clone();
                            tokio::spawn(async move {
                                if delay_ms > 0 {
                                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                                }
                                let res = match NiriClient::from_env() {
                                    Ok(client) => client.pick_color().await.map_err(|e| e.to_string()),
                                    Err(e) => Err(e.to_string()),
                                };
                                let _ = ui_cp.send(UiEvent::ColorPickFinished(res));
                            });
                        }
                    }
                    BackendCommand::TrayActivate {
                        registered_id,
                        x,
                        y,
                    } => {
                        if let Some(ref conn) = sni_conn {
                            let c = conn.clone();
                            tokio::spawn(async move {
                                if let Ok(client) =
                                    SniItemClient::from_registered_id(c, &registered_id)
                                {
                                    let _ = client.activate(x, y).await;
                                }
                            });
                        }
                    }
                    BackendCommand::TraySecondaryActivate {
                        registered_id,
                        x,
                        y,
                    } => {
                        if let Some(ref conn) = sni_conn {
                            let c = conn.clone();
                            tokio::spawn(async move {
                                if let Ok(client) =
                                    SniItemClient::from_registered_id(c, &registered_id)
                                {
                                    let _ = client.secondary_activate(x, y).await;
                                }
                            });
                        }
                    }
                    BackendCommand::TrayContextMenu {
                        registered_id,
                        x,
                        y,
                    } => {
                        if let Some(ref conn) = sni_conn {
                            let c = conn.clone();
                            tokio::spawn(async move {
                                if let Ok(client) =
                                    SniItemClient::from_registered_id(c, &registered_id)
                                {
                                    let _ = client.context_menu(x, y).await;
                                }
                            });
                        }
                    }
                    BackendCommand::TrayScroll {
                        registered_id,
                        delta,
                        orientation,
                    } => {
                        if let Some(ref conn) = sni_conn {
                            let c = conn.clone();
                            tokio::spawn(async move {
                                if let Ok(client) =
                                    SniItemClient::from_registered_id(c, &registered_id)
                                {
                                    let _ = client.scroll(delta, orientation).await;
                                }
                            });
                        }
                    }
                    BackendCommand::TrayFetchMenu {
                        registered_id,
                        menu_path,
                    } => {
                        if let Some(ref conn) = sni_conn {
                            let c = conn.clone();
                            let ui_m = ui_tx.clone();
                            tokio::spawn(async move {
                                if let Ok(client) =
                                    SniItemClient::from_registered_id(c, &registered_id)
                                    && let Ok(menu_client) = client.menu_client(&menu_path)
                                    && let Ok((_rev, root)) = menu_client.fetch_full_menu().await
                                {
                                    let _ = ui_m.send(UiEvent::TrayMenuFetched {
                                        registered_id,
                                        menu_path,
                                        root,
                                    });
                                }
                            });
                        }
                    }
                    BackendCommand::TrayMenuClick {
                        registered_id,
                        menu_path,
                        item_id,
                    } => {
                        if let Some(ref conn) = sni_conn {
                            let c = conn.clone();
                            tokio::spawn(async move {
                                if let Ok(client) =
                                    SniItemClient::from_registered_id(c, &registered_id)
                                    && let Ok(menu_client) = client.menu_client(&menu_path)
                                {
                                    let _ = menu_client.click_item(item_id).await;
                                }
                            });
                        }
                    }
                    BackendCommand::StartAiStream {
                        request_id,
                        conversation_id,
                        settings,
                        messages,
                    } => match stream_chat_completion(&settings, messages) {
                        Ok((mut rx, cancel_handle)) => {
                            let _ = ui_tx.send(UiEvent::AiStreamStarted {
                                request_id,
                                conversation_id: conversation_id.clone(),
                                cancel_handle,
                            });
                            let ui_ai = ui_tx.clone();
                            tokio::spawn(async move {
                                while let Some(event) = rx.recv().await {
                                    let _ = ui_ai.send(UiEvent::AiStreamChunk {
                                        request_id,
                                        conversation_id: conversation_id.clone(),
                                        event,
                                    });
                                }
                            });
                        }
                        Err(err) => {
                            let _ = ui_tx.send(UiEvent::AiStreamChunk {
                                request_id,
                                conversation_id,
                                event: AiStreamEvent::Error(err.to_string()),
                            });
                        }
                    },
                    BackendCommand::ExecutePower(kind) => {
                        if ephemeral {
                            tracing::info!(
                                ?kind,
                                "ephemeral mode: skipping destructive power action"
                            );
                            continue;
                        }
                        match kind {
                            PowerActionKind::Lock => {
                                spawn_session_locker_detached(&active_locker_pid, &locker_state_tx);
                            }
                            PowerActionKind::Suspend => {
                                let locker_slot = Arc::clone(&active_locker_pid);
                                let locker_tx = locker_state_tx.clone();
                                let lg_opt = logind_mgr.clone();
                                tokio::spawn(async move {
                                    spawn_session_locker_detached(&locker_slot, &locker_tx);
                                    tokio::time::sleep(Duration::from_millis(120)).await;
                                    if let Some(ref lg) = lg_opt {
                                        let _ = lg.suspend().await;
                                    }
                                });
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
                        let reg_opt = polkit_reg.clone();
                        tokio::spawn(async move {
                            let cookie_clone = cookie.clone();
                            match authenticate_polkit_cookie(&username, &cookie, password.into_vec()).await {
                                Ok(outcome) => {
                                    if outcome.authorized
                                        && let Some(ref reg) = reg_opt
                                    {
                                        reg.complete_authentication(&cookie_clone).await;
                                    }
                                    let err_msg = if outcome.authorized {
                                        None
                                    } else {
                                        outcome.error_messages.first().cloned()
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
                    BackendCommand::CancelPolkit { cookie } => {
                        if let Some(ref reg) = polkit_reg {
                            let reg_c = Arc::clone(reg);
                            tokio::spawn(async move {
                                reg_c.cancel_authentication(&cookie).await;
                            });
                        }
                    }
                    BackendCommand::Shutdown(ack_tx) => {
                        shutdown_backend_resources(
                            ephemeral,
                            &mut studio_kill_tx,
                            &mut screen_recorder,
                            &mut wp_controller,
                            &mut bg_tasks,
                            &mut audio_sub_task,
                            &mut idle_watcher,
                            &mut clipboard_daemon,
                            &mut night_light_tx,
                            &mut logind_inhibit_guard,
                            &mut polkit_reg,
                            &mut sni_conn,
                            &mut dbus_notif_conn,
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
        shutdown_backend_resources(
            ephemeral,
            &mut studio_kill_tx,
            &mut screen_recorder,
            &mut wp_controller,
            &mut bg_tasks,
            &mut audio_sub_task,
            &mut idle_watcher,
            &mut clipboard_daemon,
            &mut night_light_tx,
            &mut logind_inhibit_guard,
            &mut polkit_reg,
            &mut sni_conn,
            &mut dbus_notif_conn,
        )
        .await;
    }
}

/// Spawn a coalesced, non-blocking wireless battery snapshot probe onto Tokio without overlapping
/// concurrent `hidraw` / D-Bus sweeps. If a probe is already active, sets `queued` so one trailing
/// refresh runs immediately with the latest `BluetoothSnapshot` once the active sweep finishes.
fn trigger_wireless_battery_probe(
    inflight: &Arc<AtomicBool>,
    queued: &Arc<AtomicBool>,
    bt_watch_rx: &tokio::sync::watch::Receiver<Option<BluetoothSnapshot>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if inflight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        queued.store(true, Ordering::Release);
        return;
    }

    let inflight_c = Arc::clone(inflight);
    let queued_c = Arc::clone(queued);
    let bt_rx = bt_watch_rx.clone();
    let ui_c = ui_tx.clone();
    tokio::spawn(async move {
        loop {
            queued_c.store(false, Ordering::Release);
            let bt_snap = bt_rx.borrow().clone();
            let snap = probe_wireless_battery_snapshot(bt_snap.as_ref()).await;
            let _ = ui_c.send(UiEvent::WirelessBatteriesUpdated(snap));
            if !queued_c.swap(false, Ordering::AcqRel) {
                inflight_c.store(false, Ordering::Release);
                if queued_c.swap(false, Ordering::AcqRel)
                    && inflight_c
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    continue;
                }
                break;
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn shutdown_backend_resources(
    ephemeral: bool,
    studio_kill_tx: &mut Option<oneshot::Sender<()>>,
    screen_recorder: &mut ScreenRecorderController,
    wp_controller: &mut WallpaperBackendController,
    bg_tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    audio_sub_task: &mut Option<tokio::task::JoinHandle<()>>,
    idle_watcher: &mut Option<IdleWatcherHandle>,
    clipboard_daemon: &mut Option<ClipboardDaemonHandle>,
    night_light_tx: &mut Option<std::sync::mpsc::Sender<(bool, u32)>>,
    logind_inhibit_guard: &mut Option<InhibitGuard>,
    polkit_reg: &mut Option<Arc<PolkitAgentRegistration>>,
    sni_conn: &mut Option<zbus::Connection>,
    dbus_notif_conn: &mut Option<zbus::Connection>,
) {
    if let Some(ktx) = studio_kill_tx.take() {
        let _ = ktx.send(());
    }
    if !ephemeral {
        let _ = tokio::time::timeout(Duration::from_millis(350), screen_recorder.stop()).await;
        let _ = tokio::time::timeout(
            Duration::from_millis(650),
            wp_controller.shutdown_on_exit(),
        )
        .await;
    }
    for task in bg_tasks.drain(..) {
        task.abort();
    }
    if let Some(mut audio_task) = audio_sub_task.take() {
        // Dropping the audio relay receiver triggers `pactl subscribe` kill+reap inside `audio_task`.
        if tokio::time::timeout(Duration::from_millis(250), &mut audio_task)
            .await
            .is_err()
        {
            audio_task.abort();
        }
    }
    drop(idle_watcher.take());
    drop(clipboard_daemon.take());
    drop(night_light_tx.take());
    drop(logind_inhibit_guard.take());
    drop(polkit_reg.take());
    drop(sni_conn.take());
    drop(dbus_notif_conn.take());
}

trait PipeOk: Sized {
    fn pipe_ok(self) -> Result<Self, ()> {
        Ok(self)
    }
}
impl<T> PipeOk for T {}

fn primary_output_name(
    live: &NiriLiveState,
    outputs: &HashMap<String, NiriOutput>,
) -> Option<String> {
    live.focused_workspace()
        .and_then(|w| w.output.clone())
        .or_else(|| outputs.keys().next().cloned())
}

fn primary_output_dims(
    output_name: Option<&str>,
    outputs: &HashMap<String, NiriOutput>,
) -> Option<(u32, u32)> {
    let out = output_name
        .and_then(|name| outputs.get(name))
        .or_else(|| outputs.values().next())?;
    let rotated = out.logical.as_ref().is_some_and(|l| {
        let t = l.transform.to_ascii_lowercase();
        t.contains("90") || t.contains("270")
    });
    if let Some(mode_idx) = out.current_mode
        && let Some(m) = out.modes.get(mode_idx)
        && m.width > 0
        && m.height > 0
    {
        let (w, h) = (u32::from(m.width), u32::from(m.height));
        return Some(if rotated { (h, w) } else { (w, h) });
    }
    out.logical
        .as_ref()
        .filter(|l| l.width > 0 && l.height > 0)
        .map(|l| (l.width, l.height))
}

fn persist_performance_json<T: serde::Serialize>(perf: &T) {
    let path = state_root_dir().join("performance.json");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(perf) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, format!("{json}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

async fn file_mtime_if_changed(path: &Path, last_mtime: &mut Option<SystemTime>) -> bool {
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

async fn sync_perf_policy_from_disk_if_changed(
    orch: &mut PerfOrchestrator,
    gaming_mute_wallpaper: &mut bool,
    gaming_pause_wallpaper: &mut bool,
    last_mtime: &mut Option<SystemTime>,
) {
    let perf_path = state_root_dir().join("performance.json");
    if !file_mtime_if_changed(&perf_path, last_mtime).await {
        return;
    }
    let perf = tokio::task::spawn_blocking(|| load_user_desktop_state().performance)
        .await
        .unwrap_or_default();
    orch.set_auto_enabled(perf.auto_dynamic);
    orch.policy.work_mode = perf.resolved_work_mode();
    orch.policy.gaming_vrr = perf.gaming_vrr;
    orch.policy.gaming_low_latency_audio = perf.gaming_low_latency_audio;
    orch.policy.gaming_auto_dnd = perf.gaming_auto_dnd;
    orch.policy.gaming_mute_wallpaper = perf.gaming_mute_wallpaper;
    orch.policy.gaming_pause_wallpaper = perf.gaming_pause_wallpaper;
    *gaming_mute_wallpaper = perf.gaming_mute_wallpaper;
    *gaming_pause_wallpaper = perf.gaming_pause_wallpaper;
}

async fn sync_wp_controller_prefs_from_disk_if_changed(
    ctrl: &mut WallpaperBackendController,
    last_mtime: &mut Option<SystemTime>,
) {
    let disk_path = WallpaperStateFile::default_path();
    if !file_mtime_if_changed(&disk_path, last_mtime).await {
        return;
    }
    let Ok(fresh) = tokio::task::spawn_blocking(move || WallpaperStateFile::load_from(&disk_path))
        .await
        .unwrap_or_else(|_| Err(selandia_sys::WallpaperError::Io(std::io::Error::other("join error"))))
    else {
        return;
    };
    let st = ctrl.state_mut();
    st.roots = fresh.roots;
    st.display = fresh.display;
    st.engine = fresh.engine;
    st.audio = fresh.audio;
    st.playlist = fresh.playlist;
    st.favorites = fresh.favorites;
    st.rating_filter = fresh.rating_filter;
    st.manual_paused = fresh.manual_paused;
    if let Some(wp_props) = fresh.extra.get("wallpaper_properties") {
        st.extra
            .insert("wallpaper_properties".to_string(), wp_props.clone());
    } else {
        st.extra.remove("wallpaper_properties");
    }
    if let Some(scene_props) = fresh.extra.get("scene_properties") {
        st.extra
            .insert("scene_properties".to_string(), scene_props.clone());
    } else {
        st.extra.remove("scene_properties");
    }
}

fn resolve_wallpaper_item_for_path(
    raw_path: &str,
    lib: &WallpaperLibrarySnapshot,
    state: &WallpaperStateFile,
) -> Option<WallpaperItem> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(found) = lib.items.iter().find(|it| {
        it.canonical_key == trimmed
            || it.media_path == Path::new(trimmed)
            || it.id == trimmed
            || it.workshop_id.as_deref() == Some(trimmed)
    }) {
        return Some(found.clone());
    }

    let path = Path::new(trimmed);
    if path.is_dir() {
        let proj = path.join("project.json");
        if proj.is_file() {
            return parse_workshop_project_dir(path, &proj, state);
        }
    } else if path.is_file() {
        if let Some(parent) = path.parent() {
            let proj = parent.join("project.json");
            if proj.is_file()
                && let Some(item) = parse_workshop_project_dir(parent, &proj, state)
            {
                return Some(item);
            }
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let kind = if matches!(
            ext.as_str(),
            "mp4" | "webm" | "mkv" | "mov" | "m4v" | "avi"
        ) {
            WallpaperKind::Video
        } else {
            WallpaperKind::Image
        };
        let preview = (kind == WallpaperKind::Image).then(|| path.to_path_buf());
        return Some(WallpaperItem {
            id: sha256_hex(trimmed.as_bytes())[..16].to_string(),
            workshop_id: None,
            title: path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Wallpaper")
                .to_string(),
            kind,
            source: WallpaperSource::Local,
            canonical_key: trimmed.to_string(),
            project_dir: None,
            media_path: path.to_path_buf(),
            preview_path: preview,
            tags: Vec::new(),
            resolution: WallpaperResolution::Unknown,
            dimensions: None,
            aspect: AspectCategory::Standard16x9,
            content_rating: "Everyone".to_string(),
            favorite: state.is_favorite(trimmed),
            file_size_bytes: std::fs::metadata(path).map_or(0, |m| m.len()),
            modified_unix_secs: 0,
        });
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn advance_wallpaper_playlist_once(
    wp_controller: &mut WallpaperBackendController,
    wp_library: &Arc<RwLock<WallpaperLibrarySnapshot>>,
    latest_niri_state: &NiriLiveState,
    niri_outputs: &HashMap<String, NiriOutput>,
    audio: &AudioController,
    latest_audio_snap: &AudioSnapshot,
    last_occluded: bool,
    current_perf_mode: PerfMode,
    gaming_pause_wallpaper: bool,
    gaming_mute_wallpaper: bool,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) -> bool {
    let next_item_opt = {
        let lib = wp_library.read().await;
        wp_controller
            .select_next_wallpaper(&lib.items, &WallpaperLibraryFilter::default())
            .cloned()
    };
    let Some(next_item) = next_item_opt else {
        return false;
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    wp_controller.note_playlist_step(now_ms);
    let assets = wp_library.read().await.assets_dir.clone();
    let primary_out = primary_output_name(latest_niri_state, niri_outputs);
    let primary_dims = primary_output_dims(primary_out.as_deref(), niri_outputs);
    let eff_disp = wp_controller
        .state()
        .effective_display_for(Some(&next_item.canonical_key));
    let _ = ui_tx.send(UiEvent::WallpaperDisplayUpdated(eff_disp));
    if let Ok(act) = wp_controller
        .apply_wallpaper_for_output(
            &next_item,
            primary_out.as_deref(),
            primary_dims,
            assets.as_deref(),
        )
        .await
    {
        dispatch_wallpaper_render_action(act, ui_tx);
        let _ = wp_controller
            .sync_smart_pause(last_occluded, current_perf_mode, gaming_pause_wallpaper)
            .await;
        let _ = wp_controller
            .sync_smart_mute(
                audio,
                latest_audio_snap,
                current_perf_mode,
                gaming_mute_wallpaper,
            )
            .await;
        return true;
    }
    false
}

fn dispatch_wallpaper_render_action(
    action: WallpaperRenderAction,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    match action {
        WallpaperRenderAction::NativeGtkCrossfade { image_path } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: Some(image_path),
                external_active: false,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::NativeWallpaperd {
            backdrop_fallback, ..
        }
        | WallpaperRenderAction::ExternalMpvpaper {
            backdrop_fallback, ..
        }
        | WallpaperRenderAction::ExternalSceneEngine {
            backdrop_fallback, ..
        } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: backdrop_fallback,
                external_active: true,
                fallback_notice: None,
            });
        }
        WallpaperRenderAction::FallbackPreview {
            preview_path,
            status_zh,
            status_en,
            ..
        } => {
            let _ = ui_tx.send(UiEvent::WallpaperBackdropUpdated {
                image_path: preview_path,
                external_active: false,
                fallback_notice: Some((status_zh, status_en)),
            });
        }
    }
}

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

fn spawn_persistent_theme_writer_worker() -> std::sync::mpsc::Sender<selandia_design::ResolvedTheme> {
    let (tx, rx) = std::sync::mpsc::channel::<selandia_design::ResolvedTheme>();
    let _ = std::thread::Builder::new()
        .name("selandia-theme-sync".to_string())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                // Drain burst polarity/preset clicks so the final selected theme always wins
                // strictly in order across files and XDG Desktop Portal / GSettings.
                let mut latest = first;
                while let Ok(next) = rx.try_recv() {
                    latest = next;
                }
                if let Some(targets) = resolve_host_theme_targets() {
                    let _ = write_cross_app_themes(&latest, &targets, 1.25);
                }
            }
        });
    tx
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

fn spawn_session_locker_detached(
    active_locker_pid: &Arc<AtomicU32>,
    locker_state_tx: &mpsc::UnboundedSender<bool>,
) {
    if active_locker_pid
        .compare_exchange(0, u32::MAX, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let Some(bin) = resolve_sibling_or_path_binary("selandia-lock") else {
        active_locker_pid.store(0, Ordering::SeqCst);
        tracing::warn!("selandia-lock binary not found in sibling dir or $PATH");
        return;
    };
    let mut cmd = std::process::Command::new(bin);
    let lock_tz = crate::state::current_clock_timezone_override()
        .unwrap_or_else(selandia_sys::read_system_timezone);
    cmd.env("TZ", lock_tz)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.spawn() {
        Ok(mut child) => {
            let pid = child.id().max(1);
            active_locker_pid.store(pid, Ordering::SeqCst);
            let _ = locker_state_tx.send(true);
            let slot = Arc::clone(active_locker_pid);
            let state_tx = locker_state_tx.clone();
            std::thread::spawn(move || {
                let _ = child.wait();
                slot.store(0, Ordering::SeqCst);
                let _ = state_tx.send(false);
            });
        }
        Err(_) => {
            active_locker_pid.store(0, Ordering::SeqCst);
        }
    }
}

fn launch_or_activate_studio(
    ephemeral: bool,
    tab_opt: Option<StudioTab>,
    card_id: Option<&str>,
    active_studio_pid: &Arc<AtomicU32>,
    studio_kill_tx: &mut Option<oneshot::Sender<()>>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if ephemeral {
        return;
    }
    let running_pid = active_studio_pid.load(Ordering::SeqCst);
    if running_pid == 0 {
        if let Some(mut ch) = spawn_studio_child(tab_opt, card_id) {
            let pid = ch.id().unwrap_or(0);
            active_studio_pid.store(pid, Ordering::SeqCst);
            let (kill_tx, kill_rx) = oneshot::channel::<()>();
            *studio_kill_tx = Some(kill_tx);

            let pid_slot = Arc::clone(active_studio_pid);
            let ui_tx_exit = ui_tx.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = ch.wait() => {}
                    _ = kill_rx => {
                        if pid > 0 {
                            // SAFETY: `pid` is our live child process and has not been reaped yet.
                            unsafe {
                                let _ = libc::kill(pid as libc::pid_t, libc::SIGTERM);
                            }
                        }
                        let exited = tokio::time::timeout(
                            Duration::from_millis(800),
                            ch.wait(),
                        )
                        .await;
                        if exited.is_err() {
                            let _ = ch.kill().await;
                            let _ = ch.wait().await;
                        }
                    }
                }
                let _ = pid_slot.compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst);
                let _ = ui_tx_exit.send(UiEvent::StudioProcessExited {
                    pid: (pid > 0).then_some(pid),
                });
            });
        } else {
            let _ = ui_tx.send(UiEvent::StudioProcessExited { pid: None });
        }
    } else if let Some(mut fwd) = spawn_studio_child(tab_opt, card_id) {
        // Single-instance GApplication re-activation (switches tab / deep-jumps card & presents window)
        tokio::spawn(async move {
            let _ = fwd.wait().await;
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StudioLaunchSpec {
    program: String,
    args: Vec<String>,
    use_systemd_scope: bool,
}

fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

fn executable_in_path(bin: &str, search_path: Option<&str>) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let Some(path_var) = search_path else {
        return false;
    };
    env::split_paths(path_var).any(|dir| {
        let candidate = dir.join(bin);
        std::fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    })
}

fn build_studio_launch_spec(
    bin: &Path,
    tab: Option<StudioTab>,
    card_id: Option<&str>,
    search_path: Option<&str>,
    user_systemd_active: bool,
) -> StudioLaunchSpec {
    let bin_str = bin.to_string_lossy().into_owned();
    let mut target_args = Vec::new();
    if let Some(t) = tab {
        target_args.push("--tab".to_string());
        target_args.push(t.as_slug().to_string());
    }
    if let Some(cid) = card_id.filter(|c| is_valid_studio_card_id(c)) {
        target_args.push("--card".to_string());
        target_args.push(cid.to_string());
    }

    if user_systemd_active && executable_in_path("systemd-run", search_path) {
        // Isolate `selandia-studio` inside a transient `app.slice` user scope so Studio and any
        // short-lived helpers never mix into `selandia-shell.service`'s cgroup on restart.
        let mut s_args = vec![
            "--user".to_string(),
            "--scope".to_string(),
            "--slice=app.slice".to_string(),
            "--quiet".to_string(),
            "--collect".to_string(),
            "--".to_string(),
            bin_str,
        ];
        s_args.extend(target_args);
        StudioLaunchSpec {
            program: "systemd-run".to_string(),
            args: s_args,
            use_systemd_scope: true,
        }
    } else {
        StudioLaunchSpec {
            program: bin_str,
            args: target_args,
            use_systemd_scope: false,
        }
    }
}

fn spawn_studio_child(tab: Option<StudioTab>, card_id: Option<&str>) -> Option<Child> {
    let bin = resolve_sibling_or_path_binary("selandia-studio")?;
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_studio_launch_spec(&bin, tab, card_id, path_str, user_systemd_is_active());

    let spawn_with = |program: &str, args: &[String]| -> Option<Child> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        cmd.spawn().ok()
    };

    if let Some(child) = spawn_with(&spec.program, &spec.args) {
        return Some(child);
    }
    if spec.use_systemd_scope {
        let fallback = build_studio_launch_spec(&bin, tab, card_id, path_str, false);
        return spawn_with(&fallback.program, &fallback.args);
    }
    None
}

fn desktop_dir_mtimes() -> Vec<(PathBuf, Option<SystemTime>)> {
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

#[cfg(test)]
mod tests {
    use selandia_sys::{NiriLogicalOutput, NiriOutputMode};

    use super::*;

    #[test]
    fn primary_output_dims_handles_rotation_logical_fallback_and_missing_output() {
        let mut outputs = HashMap::new();
        assert_eq!(primary_output_dims(Some("DP-6"), &outputs), None);

        outputs.insert(
            "DP-6".to_string(),
            NiriOutput {
                name: "DP-6".to_string(),
                make: String::new(),
                model: String::new(),
                serial: None,
                physical_size: None,
                modes: vec![NiriOutputMode {
                    width: 3840,
                    height: 2160,
                    refresh_rate: 160_000,
                    is_preferred: true,
                }],
                current_mode: Some(0),
                is_custom_mode: false,
                vrr_supported: true,
                vrr_enabled: true,
                logical: Some(NiriLogicalOutput {
                    x: 0,
                    y: 0,
                    width: 3072,
                    height: 1728,
                    scale: 1.25,
                    transform: "Normal".to_string(),
                }),
            },
        );
        assert_eq!(primary_output_dims(Some("DP-6"), &outputs), Some((3840, 2160)));

        // Rotated 90° flips mode dimensions cleanly.
        outputs.get_mut("DP-6").unwrap().logical.as_mut().unwrap().transform = "90".to_string();
        assert_eq!(primary_output_dims(Some("DP-6"), &outputs), Some((2160, 3840)));

        // When `current_mode` is missing, falls back to logical dimensions.
        let dp = outputs.get_mut("DP-6").unwrap();
        dp.current_mode = None;
        assert_eq!(primary_output_dims(Some("DP-6"), &outputs), Some((3072, 1728)));
    }

    #[test]
    fn ephemeral_backend_shutdown_unwinds_and_acknowledges_cleanly() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(async {
            let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
            let (_notif_tx, notif_rx) = mpsc::unbounded_channel();
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let brightness = BrightnessController::unavailable();
            let worker = tokio::spawn(run_backend_worker(
                true,
                UserDesktopState::default(),
                brightness,
                cmd_rx,
                notif_rx,
                ui_tx,
            ));

            let (ack_tx, ack_rx) = oneshot::channel();
            cmd_tx.send(BackendCommand::RefreshWirelessBatteries).unwrap();
            cmd_tx.send(BackendCommand::Shutdown(ack_tx)).unwrap();
            tokio::time::timeout(Duration::from_millis(800), ack_rx)
                .await
                .expect("shutdown ack within 800ms")
                .expect("shutdown ack channel");
            tokio::time::timeout(Duration::from_millis(800), worker)
                .await
                .expect("worker task exit within 800ms")
                .expect("worker join");
        });
    }

    #[test]
    fn dispatch_wallpaper_render_action_handles_native_wallpaperd_cleanly() {
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        dispatch_wallpaper_render_action(
            WallpaperRenderAction::NativeWallpaperd {
                pid: 4242,
                video_path: PathBuf::from("/wallpapers/miku.mp4"),
                backdrop_fallback: Some(PathBuf::from("/wallpapers/preview.png")),
            },
            &ui_tx,
        );
        match ui_rx.try_recv().expect("expected WallpaperBackdropUpdated") {
            UiEvent::WallpaperBackdropUpdated {
                image_path,
                external_active,
                fallback_notice,
            } => {
                assert_eq!(image_path, Some(PathBuf::from("/wallpapers/preview.png")));
                assert!(external_active);
                assert!(fallback_notice.is_none());
            }
            _ => panic!("expected UiEvent::WallpaperBackdropUpdated"),
        }
    }

    #[test]
    fn studio_launch_spec_isolates_with_systemd_run_scope_and_falls_back_gracefully() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = env::temp_dir().join(format!("selandia-studio-scope-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let systemd_run = tmp.join("systemd-run");
        std::fs::write(&systemd_run, "#!/bin/sh\nexit 0\n").unwrap();

        let bin = Path::new("/usr/local/bin/selandia-studio");
        let path_str = tmp.to_string_lossy();

        // Non-executable `systemd-run` falls back to direct binary invocation
        std::fs::set_permissions(&systemd_run, std::fs::Permissions::from_mode(0o644)).unwrap();
        let direct = build_studio_launch_spec(
            bin,
            Some(StudioTab::AudioCapture),
            Some("audio-mixer"),
            Some(path_str.as_ref()),
            true,
        );
        assert!(!direct.use_systemd_scope);
        assert_eq!(direct.program, "/usr/local/bin/selandia-studio");
        assert_eq!(
            direct.args,
            vec!["--tab", "audio-capture", "--card", "audio-mixer"]
        );

        // Executable `systemd-run` + active user systemd uses `--user --scope --slice=app.slice`
        // and forwards both `--tab` and validated `--card` cleanly (rejecting invalid card IDs).
        std::fs::set_permissions(&systemd_run, std::fs::Permissions::from_mode(0o755)).unwrap();
        let scoped = build_studio_launch_spec(
            bin,
            Some(StudioTab::AudioCapture),
            Some("audio-mixer"),
            Some(path_str.as_ref()),
            true,
        );
        assert!(scoped.use_systemd_scope);
        assert_eq!(scoped.program, "systemd-run");
        assert_eq!(
            scoped.args,
            vec![
                "--user",
                "--scope",
                "--slice=app.slice",
                "--quiet",
                "--collect",
                "--",
                "/usr/local/bin/selandia-studio",
                "--tab",
                "audio-capture",
                "--card",
                "audio-mixer",
            ]
        );

        // Inactive user systemd falls back cleanly and rejects invalid card IDs
        let inactive = build_studio_launch_spec(
            bin,
            None,
            Some("INVALID/ID"),
            Some(path_str.as_ref()),
            false,
        );
        assert!(!inactive.use_systemd_scope);
        assert_eq!(inactive.program, "/usr/local/bin/selandia-studio");
        assert!(inactive.args.is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
