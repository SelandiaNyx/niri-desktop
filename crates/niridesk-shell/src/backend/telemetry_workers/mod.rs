//! Compositor IPC, performance orchestration, hardware telemetry, wireless peripheral battery
//! probing, `.desktop` application directory watcher, and Wayland protocol workers.
//!
//! # Submodules
//! - [`niri_actions`]: Niri IPC actions, dynamic cast control, primary output dims, and adjacency.
//! - [`wayland_and_disk`]: Wayland clipboard/idle watchers, `fs_safe` `0o600` atomic
//!   `performance.json` persistence, and XDG `.desktop` directory mtime polling.
//!
//! # Safety & Hardware Portability
//! - Zero hardcoded monitor names, GPU PCI slots, or CPU layouts.
//! - Synchronous disk reads/writes (`performance.json` and `desktop_dir_mtimes`) are offloaded
//!   via `tokio::task::spawn_blocking`.

mod niri_actions;
mod paste;
mod wayland_and_disk;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use niridesk_ipc::PerfMode;
use niridesk_sys::{
    AudioController, AudioSnapshot, BluetoothSnapshot, HardwareMonitor, LogindManager, NiriClient,
    NiriEvent, NiriLiveState, NiriOutput, PerfOrchestrator, PerfPolicyConfig, PowerProfilesClient,
    UserDesktopState, compute_output_occlusion, load_user_desktop_state,
    probe_wireless_battery_snapshot, scan_desktop_apps,
};
use niridesk_wayland::{ClipboardDaemonHandle, IdleWatcherHandle};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::state::UiEvent;

use super::launchers::SessionLockerHandle;
use super::wallpaper::WallpaperEnv;

pub(super) use niri_actions::has_adjacent_window_on_active_workspace;
#[cfg(test)]
pub(super) use niri_actions::primary_output_dims;
use niri_actions::{primary_output_dims as calc_primary_output_dims, primary_output_name};
use wayland_and_disk::{
    desktop_dir_mtimes, persist_performance_json, start_clipboard_daemon, start_idle_watcher,
    sync_perf_policy_from_disk_if_changed,
};

/// Lock-free single-flight + trailing-refresh trigger for wireless peripheral battery sweeps.
/// Prevents overlapping `hidraw` / UPower / BlueZ D-Bus sweeps while ensuring burst refreshes
/// never miss a final update.
#[derive(Clone)]
pub(super) struct WirelessBatteryProber {
    inflight: Arc<AtomicBool>,
    queued: Arc<AtomicBool>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl WirelessBatteryProber {
    pub(super) fn new(ui_tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            inflight: Arc::new(AtomicBool::new(false)),
            queued: Arc::new(AtomicBool::new(false)),
            ui_tx,
        }
    }

    pub(super) fn trigger(&self, bt_watch_rx: &watch::Receiver<Option<BluetoothSnapshot>>) {
        if self
            .inflight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.queued.store(true, Ordering::Release);
            return;
        }

        let inflight_c = Arc::clone(&self.inflight);
        let queued_c = Arc::clone(&self.queued);
        let bt_rx = bt_watch_rx.clone();
        let ui_c = self.ui_tx.clone();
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
}

/// Consolidated state for Niri IPC, performance policy, hardware monitor, Wayland clipboard/idle,
/// and `.desktop` app directory watching.
pub(super) struct TelemetryState {
    pub(super) niri_client: Option<NiriClient>,
    pub(super) niri_outputs: HashMap<String, NiriOutput>,
    pub(super) latest_niri_state: NiriLiveState,
    last_primary_dims: Option<(u32, u32)>,
    last_occluded: bool,
    last_stage_window_adjacent: Option<bool>,
    pub(super) niri_live_rx: mpsc::UnboundedReceiver<(NiriLiveState, bool)>,
    pub(super) niri_outputs_rx: mpsc::UnboundedReceiver<()>,

    perf_orchestrator: PerfOrchestrator,
    current_perf_mode: PerfMode,
    gaming_mute_wallpaper: bool,
    gaming_pause_wallpaper: bool,
    last_perf_mtime: Option<SystemTime>,

    hw_monitor: HardwareMonitor,
    last_desktop_dir_mtimes: Vec<(PathBuf, Option<SystemTime>)>,

    pub(super) clipboard_daemon: Option<ClipboardDaemonHandle>,
    pub(super) idle_watcher: Option<IdleWatcherHandle>,
    pub(super) inh_tx: watch::Sender<bool>,

    ephemeral: bool,
    pub(super) allow_compositor_connect: bool,
    pub(super) ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl TelemetryState {
    /// Initialize Niri event streams, `PerfOrchestrator`, Wayland clipboard/idle daemons, and
    /// initial `.desktop` directory snapshot.
    // One-shot worker startup passes explicit isolation flags, clients, and task vec (9 args).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start(
        ephemeral: bool,
        allow_compositor_connect: bool,
        user_state: &UserDesktopState,
        ppd_client: Option<PowerProfilesClient>,
        logind_mgr: Option<LogindManager>,
        audio: &AudioController,
        locker: &SessionLockerHandle,
        ui_tx: &mpsc::UnboundedSender<UiEvent>,
        bg_tasks: &mut Vec<JoinHandle<()>>,
    ) -> Self {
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

        let gaming_mute_wallpaper = user_state.performance.gaming_mute_wallpaper;
        let gaming_pause_wallpaper = user_state.performance.gaming_pause_wallpaper;
        let current_perf_mode = user_state.performance.resolved_perf_mode();
        let perf_policy = PerfPolicyConfig {
            work_mode: user_state.performance.resolved_work_mode(),
            auto_dynamic: user_state.performance.auto_dynamic,
            gaming_vrr: user_state.performance.gaming_vrr,
            gaming_low_latency_audio: user_state.performance.gaming_low_latency_audio,
            gaming_auto_dnd: user_state.performance.gaming_auto_dnd,
            gaming_mute_wallpaper,
            gaming_pause_wallpaper,
            custom_game_app_ids: user_state.performance.custom_game_app_ids.clone(),
        };
        let perf_orchestrator = PerfOrchestrator::new(
            ppd_client,
            niri_client.clone(),
            audio.clone(),
            perf_policy,
        );

        let (niri_live_tx, niri_live_rx) = mpsc::unbounded_channel::<(NiriLiveState, bool)>();
        let (niri_outputs_tx, niri_outputs_rx) = mpsc::unbounded_channel::<()>();
        if let Some(ref niri) = niri_client {
            let (mut niri_state_rx, mut niri_ev_rx, niri_task) = niri.subscribe_events();
            bg_tasks.push(niri_task);
            let ui_tx_niri = ui_tx.clone();
            let niri_casts_client = niri.clone();
            bg_tasks.push(tokio::spawn(async move {
                let mut last_focused_id = None;
                let mut was_connected = false;
                while niri_state_rx.changed().await.is_ok() {
                    let live = niri_state_rx.borrow_and_update().clone();
                    if live.connected && !was_connected {
                        was_connected = true;
                        let c = niri_casts_client.clone();
                        let tx_c = ui_tx_niri.clone();
                        tokio::spawn(async move {
                            if let Ok(casts) = c.casts().await {
                                let _ = tx_c.send(UiEvent::NiriCastsSynced(casts));
                            }
                        });
                    } else if !live.connected {
                        was_connected = false;
                    }
                    let focus_changed = live.focused_window_id != last_focused_id;
                    if focus_changed {
                        last_focused_id = live.focused_window_id;
                    }
                    let _ = niri_live_tx.send((live.clone(), focus_changed));
                    let _ = ui_tx_niri.send(UiEvent::NiriUpdated(live));
                }
            }));
            bg_tasks.push(tokio::spawn(async move {
                while let Some(ev) = niri_ev_rx.recv().await {
                    if matches!(
                        ev,
                        NiriEvent::OutputsChanged
                            | NiriEvent::ConfigLoaded { failed: false }
                            | NiriEvent::WorkspacesChanged { .. }
                    ) {
                        let _ = niri_outputs_tx.send(());
                    }
                }
            }));
        }

        let clipboard_ui = ui_tx.clone();
        let clipboard_daemon = tokio::task::spawn_blocking(move || {
            start_clipboard_daemon(allow_compositor_connect, clipboard_ui)
        }).await.ok().flatten();
        let (inh_tx, inh_rx) = watch::channel(false);
        let idle_watcher = start_idle_watcher(
            ephemeral,
            user_state,
            niri_client.clone(),
            logind_mgr,
            locker.clone(),
            inh_rx,
            bg_tasks,
        );

        let latest_niri_state = NiriLiveState::default();
        let last_primary_dims = calc_primary_output_dims(
            primary_output_name(&latest_niri_state, &niri_outputs).as_deref(),
            &niri_outputs,
        );
        let last_desktop_dir_mtimes = if ephemeral {
            Vec::new()
        } else {
            tokio::task::spawn_blocking(desktop_dir_mtimes)
                .await
                .unwrap_or_default()
        };

        Self {
            niri_client,
            niri_outputs,
            latest_niri_state,
            last_primary_dims,
            last_occluded: false,
            last_stage_window_adjacent: None,
            niri_live_rx,
            niri_outputs_rx,
            perf_orchestrator,
            current_perf_mode,
            gaming_mute_wallpaper,
            gaming_pause_wallpaper,
            last_perf_mtime: None,
            hw_monitor: HardwareMonitor::new(),
            last_desktop_dir_mtimes,
            clipboard_daemon,
            idle_watcher,
            inh_tx,
            ephemeral,
            allow_compositor_connect,
            ui_tx: ui_tx.clone(),
        }
    }

    /// Borrow a lightweight snapshot of display/occlusion/performance parameters for wallpaper sync.
    pub(super) fn wallpaper_env<'a>(
        &self,
        audio: &'a AudioController,
        audio_snap: &'a AudioSnapshot,
    ) -> WallpaperEnv<'a> {
        let primary_output = primary_output_name(&self.latest_niri_state, &self.niri_outputs);
        let primary_dims = calc_primary_output_dims(primary_output.as_deref(), &self.niri_outputs);
        WallpaperEnv {
            primary_output,
            primary_dims,
            occluded: self.last_occluded,
            perf_mode: self.current_perf_mode,
            gaming_pause_wallpaper: self.gaming_pause_wallpaper,
            gaming_mute_wallpaper: self.gaming_mute_wallpaper,
            audio,
            audio_snap,
        }
    }

    /// Drain coalesced Niri output-change notifications and recompute primary dims & occlusion.
    /// Returns `(outputs_updated, dims_changed)`.
    pub(super) async fn process_outputs_changed(&mut self) -> (bool, bool) {
        while self.niri_outputs_rx.try_recv().is_ok() {}
        if let Some(ref niri) = self.niri_client
            && let Ok(outs) = niri.outputs().await
            && !outs.is_empty()
        {
            self.niri_outputs = outs;
            let primary_out = primary_output_name(&self.latest_niri_state, &self.niri_outputs);
            let next_dims = calc_primary_output_dims(primary_out.as_deref(), &self.niri_outputs);
            let dims_changed = next_dims != self.last_primary_dims;
            if dims_changed {
                self.last_primary_dims = next_dims;
            }
            self.last_occluded =
                compute_output_occlusion(&self.latest_niri_state, &self.niri_outputs, None);
            return (true, dims_changed);
        }
        (false, false)
    }

    /// Refresh cached `niri_outputs` synchronously during manual wallpaper display reloads.
    pub(super) async fn refresh_outputs_non_empty(&mut self) {
        if let Some(ref niri) = self.niri_client
            && let Ok(outs) = niri.outputs().await
            && !outs.is_empty()
        {
            self.niri_outputs = outs;
        }
    }

    /// Apply an incoming Niri live state snapshot, running dynamic performance classification on
    /// window focus changes and updating occlusion & stage window-adjacency tracking.
    /// Returns `(perf_transitioned, stage_adjacent_changed)`.
    pub(super) async fn process_niri_live(
        &mut self,
        live: NiriLiveState,
        focus_changed: bool,
    ) -> (bool, Option<bool>) {
        if self.niri_outputs.is_empty()
            && let Some(ref niri) = self.niri_client
            && let Ok(outs) = niri.outputs().await
        {
            self.niri_outputs = outs;
            let primary_out = primary_output_name(&live, &self.niri_outputs);
            self.last_primary_dims =
                calc_primary_output_dims(primary_out.as_deref(), &self.niri_outputs);
        }

        let mut perf_transitioned = false;
        if focus_changed {
            if !self.ephemeral {
                sync_perf_policy_from_disk_if_changed(
                    &mut self.perf_orchestrator,
                    &mut self.gaming_mute_wallpaper,
                    &mut self.gaming_pause_wallpaper,
                    &mut self.last_perf_mtime,
                )
                .await;
            }
            if let Some(outcome) = self
                .perf_orchestrator
                .on_focused_window_changed(live.focused_window())
                .await
            {
                self.current_perf_mode = outcome.mode;
                let _ = self.ui_tx.send(UiEvent::PerfOutcomeApplied {
                    mode: outcome.mode,
                    recommended_dnd: outcome.recommended_dnd,
                });
                perf_transitioned = true;
            }
        }

        let adjacent = has_adjacent_window_on_active_workspace(&live);
        let stage_adjacent_changed = if self.last_stage_window_adjacent != Some(adjacent) {
            self.last_stage_window_adjacent = Some(adjacent);
            Some(adjacent)
        } else {
            None
        };

        self.last_occluded = compute_output_occlusion(&live, &self.niri_outputs, None);
        self.latest_niri_state = live;
        (perf_transitioned, stage_adjacent_changed)
    }

    pub(super) async fn apply_perf_mode(&mut self, mode: PerfMode, auto_enabled: bool) {
        self.current_perf_mode = mode;
        self.perf_orchestrator.set_auto_enabled(auto_enabled);
        if !self.ephemeral {
            let outcome = self.perf_orchestrator.apply_mode(mode, false).await;
            self.current_perf_mode = outcome.mode;
            let resolved_mode = outcome.mode;
            let _ = tokio::task::spawn_blocking(move || {
                let mut perf_json = load_user_desktop_state().performance;
                perf_json.mode = resolved_mode.as_slug().to_string();
                if resolved_mode != PerfMode::Gaming {
                    perf_json.work_mode = resolved_mode.as_slug().to_string();
                }
                perf_json.auto_dynamic = auto_enabled;
                persist_performance_json(&perf_json);
            })
            .await;
            let _ = self.ui_tx.send(UiEvent::PerfOutcomeApplied {
                mode: outcome.mode,
                recommended_dnd: outcome.recommended_dnd,
            });
        }
    }

    /// Force-reload `performance.json` (including wallpaper gaming flags & custom game app IDs).
    pub(super) async fn reload_performance_policy(&mut self) {
        self.last_perf_mtime = None;
        sync_perf_policy_from_disk_if_changed(
            &mut self.perf_orchestrator,
            &mut self.gaming_mute_wallpaper,
            &mut self.gaming_pause_wallpaper,
            &mut self.last_perf_mtime,
        )
        .await;
    }

    /// Rebuild `IdleWatcherHandle` live from freshly loaded `power.json` timers so Studio idle
    /// Auto-Lock / Screen-Off / Suspend changes take effect without restarting `niridesk-shell`.
    pub(super) fn reload_power_timers(
        &mut self,
        logind_mgr: Option<LogindManager>,
        locker: &SessionLockerHandle,
        bg_tasks: &mut Vec<JoinHandle<()>>,
    ) {
        if self.ephemeral {
            return;
        }
        // Reap finished background task handles so repeated reloads never leak `JoinHandle`s.
        bg_tasks.retain(|h| !h.is_finished());
        let fresh_state = load_user_desktop_state();
        drop(self.idle_watcher.take());
        self.idle_watcher = start_idle_watcher(
            self.ephemeral,
            &fresh_state,
            self.niri_client.clone(),
            logind_mgr,
            locker.clone(),
            self.inh_tx.subscribe(),
            bg_tasks,
        );
    }

    /// Force an immediate `.desktop` application rescan (triggered on `Super+Ctrl+R`).
    pub(super) async fn refresh_desktop_apps_now(&mut self) {
        self.last_desktop_dir_mtimes = tokio::task::spawn_blocking(desktop_dir_mtimes)
            .await
            .unwrap_or_default();
        if let Ok(apps) = tokio::task::spawn_blocking(scan_desktop_apps).await {
            let _ = self.ui_tx.send(UiEvent::DesktopAppsUpdated(apps));
        }
    }

    pub(super) async fn poll_desktop_apps_if_changed(&mut self) {
        let next_mtimes = tokio::task::spawn_blocking(desktop_dir_mtimes)
            .await
            .unwrap_or_default();
        if next_mtimes != self.last_desktop_dir_mtimes {
            self.last_desktop_dir_mtimes = next_mtimes;
            if let Ok(apps) = tokio::task::spawn_blocking(scan_desktop_apps).await {
                let _ = self.ui_tx.send(UiEvent::DesktopAppsUpdated(apps));
            }
        }
    }

    pub(super) fn sample_hardware_once(&mut self) {
        if let Ok(snap) = self.hw_monitor.sample() {
            let _ = self.ui_tx.send(UiEvent::HardwareSampled(snap));
        }
    }
}
