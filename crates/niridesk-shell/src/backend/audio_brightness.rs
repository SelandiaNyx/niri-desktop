//! PipeWire/PulseAudio, display backlight/DDC-CI brightness, and Night Light gamma worker.
//!
//! Owns all audio/luminance control paths in `niridesk-shell`:
//! - `AudioController` subscription relay (forwarding `AudioSnapshot` to both the GTK UI and the
//!   internal wallpaper smart-mute watcher) plus volume, mute, mic mute, overamp, and sink switch
//! - `BrightnessController` initialization (auto-probing sysfs backlight / DDC-CI on host or
//!   `Unavailable` under `--ephemeral`) and cached non-blocking percentage updates
//! - Dedicated persistent OS thread (`niridesk-wl-gamma`) driving `NightLightController` over
//!   Wayland `wlr-gamma-control-unstable-v1` with burst-drain coalescing across `[2500K..6500K]`
//!
//! Explicitly does NOT own D-Bus services (`dbus_bridge.rs`), Niri IPC or hardware telemetry
//! (`telemetry_workers.rs`), wallpaper rendering (`wallpaper.rs`), or theme writing (`launchers.rs`).
//!
//! ## Shutdown Invariant
//! - During shutdown, caller MUST abort `bg_tasks` (which drops the audio `watch::Receiver` relay)
//!   BEFORE calling [`AudioBrightnessState::shutdown_reap`], so `niridesk_sys::audio` observes the
//!   closed subscriber channel and kills/reaps `pactl subscribe` cleanly without orphan processes.

use std::env;
use std::time::Duration;

use niridesk_ipc::MediaCommand;
use niridesk_sys::dbus_services::select_mpris_track;
use niridesk_sys::{
    AudioController, AudioSnapshot, BrightnessBackend, BrightnessController, MprisController,
    UserDesktopState,
};
use niridesk_wayland::NightLightController;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::state::UiEvent;

/// Runtime controller bundle for PipeWire audio, backlight/DDC-CI brightness, Night Light LUT,
/// and per-app / multi-player MPRIS 2.0 Quick Deck controls.
pub(super) struct AudioBrightnessState {
    audio: AudioController,
    latest_audio_snap: AudioSnapshot,
    audio_internal_rx: mpsc::UnboundedReceiver<AudioSnapshot>,
    audio_sub_task: Option<JoinHandle<()>>,
    _brightness: BrightnessController,
    night_light_tx: Option<std::sync::mpsc::Sender<(bool, u32)>>,
    mpris: Option<MprisController>,
    selected_mpris_bus: Option<String>,
    ephemeral: bool,
    host_safe_dbus: bool,
    allow_compositor_connect: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

/// Initialize the cached `<1µs` read `BrightnessController` onto the active Tokio runtime.
pub(super) fn init_brightness_controller(
    rt_handle: &tokio::runtime::Handle,
    ephemeral: bool,
) -> BrightnessController {
    let _enter = rt_handle.enter();
    if ephemeral {
        BrightnessController::spawn_with_backend(BrightnessBackend::Unavailable, Duration::ZERO)
    } else {
        BrightnessController::spawn_auto()
    }
}

impl AudioBrightnessState {
    /// Start audio subscriber relay and persistent Night Light gamma worker.
    pub(super) fn start(
        ephemeral: bool,
        allow_compositor_connect: bool,
        user_state: &UserDesktopState,
        brightness: BrightnessController,
        ui_tx: &mpsc::UnboundedSender<UiEvent>,
        bg_tasks: &mut Vec<JoinHandle<()>>,
    ) -> Self {
        let audio = AudioController::new(user_state.appearance.audio_overamp);
        let (audio_internal_tx, audio_internal_rx) = mpsc::unbounded_channel::<AudioSnapshot>();
        let mut audio_sub_task = None;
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

            // Relay real hardware brightness probe & updates into `ShellModel.snapshot.brightness_percent`
            // so QuickDeck & `niridesk-ctl status` never stay pinned to a stale `100%` boot default.
            if !matches!(brightness.backend(), BrightnessBackend::Unavailable) {
                let mut bright_rx = brightness.subscribe_percent();
                let ui_tx_bright = ui_tx.clone();
                let initial_pct = *bright_rx.borrow();
                let _ = ui_tx_bright.send(UiEvent::BrightnessUpdated(initial_pct));
                bg_tasks.push(tokio::spawn(async move {
                    while bright_rx.changed().await.is_ok() {
                        let pct = *bright_rx.borrow_and_update();
                        let _ = ui_tx_bright.send(UiEvent::BrightnessUpdated(pct));
                    }
                }));
            }
        }

        let night_light_tx = spawn_persistent_night_light_worker();
        if !ephemeral
            && user_state.night_light.enabled
            && let Some(ref tx) = night_light_tx
        {
            let _ = tx.send((true, u32::from(user_state.night_light.kelvin)));
        }

        let is_private_probe = env::var("NIRIDESK_PRIVATE_PROBE").ok().as_deref() == Some("1");
        let host_safe_dbus = !ephemeral
            || is_private_probe
            || env::var("DBUS_SESSION_BUS_ADDRESS")
                .ok()
                .is_some_and(|a| {
                    a.contains("/tmp/") || a.contains("niridesk-") || a.contains("private")
                });
        Self {
            audio,
            latest_audio_snap: AudioSnapshot::default(),
            audio_internal_rx,
            audio_sub_task,
            _brightness: brightness,
            night_light_tx,
            mpris: None,
            selected_mpris_bus: None,
            ephemeral,
            host_safe_dbus,
            allow_compositor_connect,
            ui_tx: ui_tx.clone(),
        }
    }

    pub(super) fn audio(&self) -> &AudioController {
        &self.audio
    }

    pub(super) fn latest_snap(&self) -> &AudioSnapshot {
        &self.latest_audio_snap
    }

    /// Cancel-safe receiver helper for `tokio::select!`. Updates `latest_audio_snap` atomically
    /// only after `recv().await` yields a snapshot.
    pub(super) async fn recv_snapshot(&mut self) -> Option<AudioSnapshot> {
        let snap = self.audio_internal_rx.recv().await?;
        self.latest_audio_snap = snap.clone();
        Some(snap)
    }

    pub(super) async fn set_volume_percent(&self, pct: u16) {
        if !self.ephemeral {
            let _ = self.audio.set_sink_volume(None, pct).await;
            if let Ok(snap) = self.audio.refresh_snapshot().await {
                let _ = self.ui_tx.send(UiEvent::AudioUpdated(snap));
            }
        }
    }

    pub(super) async fn step_volume(&self, delta: i16) {
        if !self.ephemeral && self.audio.step_default_volume(delta).await.is_ok() {
            self.publish_cached_snapshot().await;
        }
    }

    pub(super) async fn toggle_mute(&self) {
        if !self.ephemeral && self.audio.toggle_default_mute().await.is_ok() {
            self.publish_cached_snapshot().await;
        }
    }

    pub(super) async fn toggle_mic_mute(&self) {
        if !self.ephemeral && self.audio.toggle_default_mic_mute().await.is_ok() {
            self.publish_cached_snapshot().await;
        }
    }

    pub(super) async fn set_overamp(&self, enabled: bool) {
        self.audio.set_overamp_enabled(enabled);
        if !self.ephemeral {
            self.publish_cached_snapshot().await;
        }
    }

    pub(super) async fn select_sink(&self, sink_name: &str) {
        if !self.ephemeral && self.audio.set_default_sink(sink_name).await.is_ok() {
            self.publish_cached_snapshot().await;
        }
    }

    pub(super) async fn set_sink_input_volume(&self, stream_index: u32, percent: u16) {
        if !self.ephemeral
            && self
                .audio
                .set_sink_input_volume(stream_index, percent)
                .await
                .is_ok()
            && let Ok(snap) = self.audio.refresh_snapshot().await
        {
            let _ = self.ui_tx.send(UiEvent::AudioUpdated(snap));
        }
    }

    pub(super) async fn set_sink_input_mute(&self, stream_index: u32, muted: bool) {
        if !self.ephemeral
            && self
                .audio
                .set_sink_input_mute(stream_index, muted)
                .await
                .is_ok()
            && let Ok(snap) = self.audio.refresh_snapshot().await
        {
            let _ = self.ui_tx.send(UiEvent::AudioUpdated(snap));
        }
    }

    pub(super) async fn move_sink_input_to_sink(&self, stream_index: u32, sink_name: &str) {
        if !self.ephemeral
            && self
                .audio
                .move_sink_input_to_sink(stream_index, sink_name)
                .await
                .is_ok()
            && let Ok(snap) = self.audio.refresh_snapshot().await
        {
            let _ = self.ui_tx.send(UiEvent::AudioUpdated(snap));
        }
    }

    async fn ensure_mpris(&mut self) -> Option<MprisController> {
        if self.ephemeral || !self.host_safe_dbus {
            return None;
        }
        if let Some(ref mp) = self.mpris {
            return Some(mp.clone());
        }
        let mp = MprisController::connect_session().await.ok()?;
        self.mpris = Some(mp.clone());
        Some(mp)
    }

    pub(super) async fn refresh_mpris_players(&mut self) {
        let Some(mp) = self.ensure_mpris().await else {
            return;
        };
        match mp.list_tracks().await {
            Ok(tracks) => {
                let selected =
                    select_mpris_track(&tracks, self.selected_mpris_bus.as_deref()).cloned();
                let _ = self.ui_tx.send(UiEvent::MprisPlayersUpdated(tracks));
                let _ = self.ui_tx.send(UiEvent::MprisUpdated(selected));
            }
            Err(_) => {
                self.mpris = None;
            }
        }
    }

    pub(super) async fn select_mpris_player(&mut self, bus_name: String) {
        self.selected_mpris_bus = Some(bus_name.clone());
        self.refresh_mpris_players().await;
    }

    pub(super) async fn dispatch_mpris_command(&mut self, bus_name: String, command: MediaCommand) {
        let Some(mp) = self.ensure_mpris().await else {
            return;
        };
        if mp.dispatch(command, Some(&bus_name)).await.is_err() {
            self.mpris = None;
            return;
        }
        tokio::time::sleep(Duration::from_millis(55)).await;
        if let Ok(tracks) = mp.list_tracks().await {
            let selected = select_mpris_track(&tracks, Some(&bus_name)).cloned();
            let _ = self.ui_tx.send(UiEvent::MprisPlayersUpdated(tracks));
            let _ = self.ui_tx.send(UiEvent::MprisUpdated(selected));
        }
    }

    pub(super) async fn seek_mpris_position(
        &mut self,
        bus_name: Option<String>,
        position_us: i64,
    ) {
        let Some(mp) = self.ensure_mpris().await else {
            return;
        };
        let target = bus_name.or_else(|| self.selected_mpris_bus.clone());
        if mp.set_position(target.as_deref(), position_us).await.is_err() {
            self.mpris = None;
            return;
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
        if let Ok(tracks) = mp.list_tracks().await {
            let selected = select_mpris_track(&tracks, target.as_deref()).cloned();
            let _ = self.ui_tx.send(UiEvent::MprisPlayersUpdated(tracks));
            let _ = self.ui_tx.send(UiEvent::MprisUpdated(selected));
        }
    }

    pub(super) async fn seek_mpris_relative(
        &mut self,
        bus_name: Option<String>,
        offset_us: i64,
    ) {
        let Some(mp) = self.ensure_mpris().await else {
            return;
        };
        let target = bus_name.or_else(|| self.selected_mpris_bus.clone());
        if mp.seek_relative(target.as_deref(), offset_us).await.is_err() {
            self.mpris = None;
            return;
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
        if let Ok(tracks) = mp.list_tracks().await {
            let selected = select_mpris_track(&tracks, target.as_deref()).cloned();
            let _ = self.ui_tx.send(UiEvent::MprisPlayersUpdated(tracks));
            let _ = self.ui_tx.send(UiEvent::MprisUpdated(selected));
        }
    }

    async fn publish_cached_snapshot(&self) {
        let snap = self.audio.cached_snapshot().await;
        let _ = self.ui_tx.send(UiEvent::AudioUpdated(snap));
    }

    pub(super) fn set_night_light(&self, enabled: bool, kelvin: u32) {
        if self.allow_compositor_connect
            && let Some(ref tx) = self.night_light_tx
        {
            let _ = tx.send((enabled, kelvin));
        }
    }

    /// Reap the PipeWire subscriber task (after `bg_tasks` dropped its relay receiver) and close
    /// the Night Light thread channel so `niridesk-wl-gamma` resets/exits cleanly.
    pub(super) async fn shutdown_reap(&mut self) {
        if let Some(mut audio_task) = self.audio_sub_task.take() {
            // Dropping the audio relay receiver triggers `pactl subscribe` kill+reap inside `audio_task`.
            if tokio::time::timeout(Duration::from_millis(250), &mut audio_task)
                .await
                .is_err()
            {
                audio_task.abort();
            }
        }
        drop(self.night_light_tx.take());
    }
}

fn spawn_persistent_night_light_worker() -> Option<std::sync::mpsc::Sender<(bool, u32)>> {
    env::var_os("WAYLAND_DISPLAY")?;
    let (tx, rx) = std::sync::mpsc::channel::<(bool, u32)>();
    std::thread::Builder::new()
        .name("niridesk-wl-gamma".to_string())
        .spawn(move || {
            let mut ctrl: Option<NightLightController> = None;
            while let Ok((enabled, kelvin)) = rx.recv() {
                // Drain burst slider movements so only the final target Kelvin hits Wayland gamma LUTs.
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
