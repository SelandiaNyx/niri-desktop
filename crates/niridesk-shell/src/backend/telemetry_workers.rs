//! Compositor IPC, performance orchestration, hardware telemetry, wireless peripheral battery
//! probing, `.desktop` application directory watcher, and Wayland protocol workers.
//!
//! Owns all non-D-Bus background monitoring and Wayland control loops:
//! - Niri `$NIRI_SOCKET` client, live window/workspace/output state stream, occlusion tracking,
//!   and workspace/window navigation commands
//! - 4-stage `PerfOrchestrator` + `performance.json` mtime-guarded hot reload & atomic persistence
//! - On-demand `HardwareMonitor` sampling (triggered only when Quick Control Deck is visible)
//! - Lock-free coalesced wireless peripheral battery probing (`WirelessBatteryProber`) across
//!   BlueZ, UPower, sysfs, and `hidraw` without overlapping concurrent hardware sweeps
//! - Native Wayland `ext-data-control-v1` / `zwlr-data-control-v1` clipboard daemon + `VirtualKeyboard`
//!   terminal-aware auto-paste injection
//! - Native Wayland `ext-idle-notify-v1` idle watcher (Lock / DPMS Off / Suspend)
//! - XDG `.desktop` directory mtime polling for live Omni-Ray app list refresh
//!
//! Explicitly does NOT own D-Bus services (`dbus_bridge.rs`), PipeWire audio or brightness
//! (`audio_brightness.rs`), wallpaper rendering (`wallpaper.rs`), or Studio/locker spawning
//! (`launchers.rs`).
//!
//! ## Safety & Hardware Portability
//! - Zero hardcoded monitor names (`DP-6`, `HDMI-A-1`, `eDP-1`), GPU PCI slots, or CPU layouts.
//! - Primary output and pixel dimensions are resolved dynamically from Niri `outputs()` +
//!   `logical.transform` rotation metadata, falling back cleanly when fields are absent.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use niridesk_ipc::PerfMode;
use niridesk_sys::{
    AudioController, AudioSnapshot, BluetoothSnapshot, HardwareMonitor, LogindManager, NiriAction,
    NiriClient, NiriEvent, NiriLiveState, NiriOutput, PerfOrchestrator, PerfPolicyConfig,
    PowerProfilesClient, UserDesktopState, WorkspaceReference, compute_output_occlusion,
    load_user_desktop_state, probe_wireless_battery_snapshot, scan_desktop_apps, state_root_dir,
};
use niridesk_wayland::{
    ClipboardDaemonHandle, ClipboardEvent, IdleEvent, IdlePowerSchedule, IdleStage,
    IdleWatcherHandle, VirtualKeyboard,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::state::UiEvent;

use super::file_mtime_if_changed;
use super::launchers::SessionLockerHandle;
use super::wallpaper::WallpaperEnv;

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
    niri_client: Option<NiriClient>,
    niri_outputs: HashMap<String, NiriOutput>,
    latest_niri_state: NiriLiveState,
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

    clipboard_daemon: Option<ClipboardDaemonHandle>,
    idle_watcher: Option<IdleWatcherHandle>,
    inh_tx: watch::Sender<bool>,

    ephemeral: bool,
    allow_compositor_connect: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl TelemetryState {
    /// Initialize Niri event streams, `PerfOrchestrator`, Wayland clipboard/idle daemons, and
    /// initial `.desktop` directory snapshot.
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

        let clipboard_daemon =
            start_clipboard_daemon(allow_compositor_connect, ui_tx.clone(), bg_tasks);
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
        let last_primary_dims = primary_output_dims(
            primary_output_name(&latest_niri_state, &niri_outputs).as_deref(),
            &niri_outputs,
        );
        let last_desktop_dir_mtimes = if ephemeral {
            Vec::new()
        } else {
            desktop_dir_mtimes()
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
        let primary_dims = primary_output_dims(primary_output.as_deref(), &self.niri_outputs);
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
            let next_dims = primary_output_dims(primary_out.as_deref(), &self.niri_outputs);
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
            self.last_primary_dims = primary_output_dims(primary_out.as_deref(), &self.niri_outputs);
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
            let mut perf_json = load_user_desktop_state().performance;
            perf_json.mode = outcome.mode.as_slug().to_string();
            if outcome.mode != PerfMode::Gaming {
                perf_json.work_mode = outcome.mode.as_slug().to_string();
            }
            perf_json.auto_dynamic = auto_enabled;
            persist_performance_json(&perf_json);
            let _ = self.ui_tx.send(UiEvent::PerfOutcomeApplied {
                mode: outcome.mode,
                recommended_dnd: outcome.recommended_dnd,
            });
        }
    }

    /// Return the active primary Niri output logical scale (dynamic, zero hardware hardcoding).
    pub(super) fn primary_output_scale(&self) -> f64 {
        let primary_name = primary_output_name(&self.latest_niri_state, &self.niri_outputs);
        primary_name
            .as_deref()
            .and_then(|n| self.niri_outputs.get(n))
            .or_else(|| self.niri_outputs.values().next())
            .and_then(|out| out.logical.as_ref())
            .map(|l| l.scale)
            .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
            .unwrap_or(1.0)
    }

    /// Ask Niri compositor to reload its active KDL configuration file (`LoadConfigFile`).
    pub(super) async fn reload_niri_config(&self) {
        if let Some(ref niri) = self.niri_client
            && let Err(err) = niri.action(NiriAction::LoadConfigFile { path: None }).await
        {
            tracing::warn!(?err, "Niri LoadConfigFile failed during desktop reload");
            let _ = self
                .ui_tx
                .send(UiEvent::NiriConfigReloadFailed(err.to_string()));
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
        self.last_desktop_dir_mtimes = desktop_dir_mtimes();
        if let Ok(apps) = tokio::task::spawn_blocking(scan_desktop_apps).await {
            let _ = self.ui_tx.send(UiEvent::DesktopAppsUpdated(apps));
        }
    }

    pub(super) async fn poll_desktop_apps_if_changed(&mut self) {
        let next_mtimes = desktop_dir_mtimes();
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

    pub(super) async fn focus_workspace_id(&self, id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.focus_workspace_id(id).await;
        }
    }

    pub(super) async fn focus_workspace_index(&self, idx: u8) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri
                .action(NiriAction::FocusWorkspace(WorkspaceReference::Index(idx)))
                .await;
        }
    }

    pub(super) async fn step_workspace(&self, dir: i8) {
        if let Some(ref niri) = self.niri_client {
            let act = if dir < 0 {
                NiriAction::FocusWorkspaceUp
            } else {
                NiriAction::FocusWorkspaceDown
            };
            let _ = niri.action(act).await;
        }
    }

    pub(super) async fn focus_window(&self, win_id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.focus_window(win_id).await;
        }
    }

    /// Return `true` when Niri currently tracks at least one `niridesk-studio` window across
    /// any workspace (even if `niridesk-shell` restarted and lost child PID tracking).
    pub(super) fn has_studio_window(&self) -> bool {
        self.latest_niri_state.windows.values().any(|w| {
            w.app_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case("org.niridesk.Studio"))
        })
    }

    /// Return `true` when `win_id` belongs to a `niridesk-studio` window in Niri's live state.
    pub(super) fn is_studio_window(&self, win_id: u64) -> bool {
        self.latest_niri_state
            .windows
            .get(&win_id)
            .and_then(|w| w.app_id.as_deref())
            .is_some_and(|id| id.eq_ignore_ascii_case("org.niridesk.Studio"))
    }

    pub(super) async fn close_window(&self, win_id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri
                .action(NiriAction::CloseWindow { id: Some(win_id) })
                .await;
        }
    }

    pub(super) async fn toggle_overview(&self) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.toggle_overview().await;
        }
    }

    pub(super) async fn cast_set_window(&self, id: Option<u64>) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.set_dynamic_cast_window(id).await;
        }
    }

    pub(super) async fn cast_set_monitor(&self, output: Option<String>) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.set_dynamic_cast_monitor(output).await;
        }
    }

    pub(super) async fn cast_clear_target(&self) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.clear_dynamic_cast_target().await;
        }
    }

    pub(super) async fn cast_stop(&self, session_id: u64) {
        if let Some(ref niri) = self.niri_client {
            let _ = niri.stop_cast(session_id).await;
        }
    }

    pub(super) async fn cast_stop_all(&self, session_ids: Vec<u64>) {
        if let Some(ref niri) = self.niri_client {
            for sid in session_ids {
                let _ = niri.stop_cast(sid).await;
            }
        }
    }

    pub(super) async fn workspace_rename(&self, name: String, workspace: Option<String>) {
        if let Some(ref niri) = self.niri_client {
            let reference = parse_workspace_ref_opt(workspace.as_deref());
            let _ = niri.set_workspace_name(name, reference).await;
        }
    }

    pub(super) async fn workspace_clear_name(&self, workspace: Option<String>) {
        if let Some(ref niri) = self.niri_client {
            let reference = parse_workspace_ref_opt(workspace.as_deref());
            let _ = niri.unset_workspace_name(reference).await;
        }
    }

    pub(super) fn set_idle_inhibited(&self, inhibited: bool) {
        let _ = self.inh_tx.send(inhibited);
    }

    pub(super) fn publish_clipboard(
        &self,
        mime_type: String,
        bytes: Vec<u8>,
        auto_paste_for_app: Option<Option<String>>,
    ) {
        if let Some(ref cb) = self.clipboard_daemon {
            let _ = cb.set_clipboard(mime_type, bytes);
        }
        if let Some(focused_app) = auto_paste_for_app
            && self.allow_compositor_connect
        {
            tokio::spawn(async move {
                // Wait briefly for compositor focus to return from Omni-Ray before injecting Ctrl+V.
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

    pub(super) fn clear_clipboard(&self) {
        if let Some(ref cb) = self.clipboard_daemon {
            let _ = cb.clear_clipboard();
        }
    }

    pub(super) fn shutdown_drop(&mut self) {
        drop(self.idle_watcher.take());
        drop(self.clipboard_daemon.take());
    }
}

fn parse_workspace_ref_opt(raw: Option<&str>) -> Option<WorkspaceReference> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(idx) = trimmed.parse::<u8>() {
        Some(WorkspaceReference::Index(idx))
    } else {
        Some(WorkspaceReference::Name(trimmed.to_string()))
    }
}

/// Return `true` when any active workspace contains at least one window.
///
/// In Niri's scrolling tiling compositor, tiled, maximized, and fullscreen windows sit flush
/// against the Rail edge so `niridesk-stage` uses this signal to smoothly drive adaptive rail fade.
pub(crate) fn has_adjacent_window_on_active_workspace(live: &NiriLiveState) -> bool {
    live.workspaces.iter().any(|ws| {
        ws.is_active
            && live
                .windows
                .values()
                .any(|w| w.workspace_id == Some(ws.id))
    })
}

pub(super) fn primary_output_name(
    live: &NiriLiveState,
    outputs: &HashMap<String, NiriOutput>,
) -> Option<String> {
    live.focused_workspace()
        .and_then(|w| w.output.clone())
        .or_else(|| outputs.keys().min().cloned())
}

pub(super) fn primary_output_dims(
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

fn start_clipboard_daemon(
    allow_compositor_connect: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    bg_tasks: &mut Vec<JoinHandle<()>>,
) -> Option<ClipboardDaemonHandle> {
    if !allow_compositor_connect || env::var_os("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    match ClipboardDaemonHandle::spawn() {
        Ok((handle, mut clip_rx)) => {
            bg_tasks.push(tokio::spawn(async move {
                while let Some(ev) = clip_rx.recv().await {
                    if let ClipboardEvent::SelectionCaptured {
                        mime_type, bytes, ..
                    } = ev
                    {
                        let _ = ui_tx.send(UiEvent::WaylandClipboardCaptured { mime_type, bytes });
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
}

fn start_idle_watcher(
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
    match IdleWatcherHandle::spawn(schedule) {
        Ok((handle, mut idle_rx)) => {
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

fn persist_performance_json<T: serde::Serialize>(perf: &T) {
    use std::io::Write;
    let path = state_root_dir().join("performance.json");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(perf) {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = path.with_extension(format!("json.tmp-{}-{nanos}", std::process::id()));
        let ok = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut f| {
                f.write_all(format!("{json}\n").as_bytes())?;
                f.sync_all()
            })
            .is_ok();
        if ok {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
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
    orch.policy.custom_game_app_ids = perf.custom_game_app_ids;
    *gaming_mute_wallpaper = perf.gaming_mute_wallpaper;
    *gaming_pause_wallpaper = perf.gaming_pause_wallpaper;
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
