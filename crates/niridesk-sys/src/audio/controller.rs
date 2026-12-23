//! Async Tokio [`AudioController`], event-coalescing native `libpulse` subscription task,
//! and `pw-metadata` PipeWire clock quantum/rate helpers.
//!
//! - **What this file owns**:
//!   - [`AudioController`]: async mixer facade wrapping blocking `pulse_ops` calls on `spawn_blocking`.
//!   - `subscribe()`: zero-polling `pa_context_subscribe` loop with `50 ms` burst coalescing and
//!     epoch-based supersede / receiver-drop cleanup.
//!   - `query_pipewire_clock_settings` / `parse_pw_metadata_settings` / `is_relevant_pactl_event`.
//! - **Explicitly does NOT own**: Raw `libpulse` C ABI (`pulse_ffi.rs`), `PulseSession` (`pulse_client.rs`),
//!   or persistent anti-XRUN drop-ins (`audio_guard.rs`).
//! - **Safety & degradation invariants**: Subscription workers always join cleanly on supersede or drop;
//!   failed `pw-metadata` queries fall back to `PipeWireClockSettings::default()`.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

#[cfg(test)]
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock, mpsc, watch};

use super::pulse_ops;
use super::{AudioError, AudioSnapshot, PipeWireClockSettings, SinkInfo};

/// Event-driven PipeWire / PulseAudio controller backed by native `libpulse` FFI.
#[derive(Clone)]
pub struct AudioController {
    overamp_enabled: Arc<AtomicBool>,
    cache: Arc<RwLock<AudioSnapshot>>,
    volume_step_lock: Arc<Mutex<()>>,
    next_sub_epoch: Arc<AtomicU64>,
    sub_epoch_tx: watch::Sender<u64>,
}

impl Default for AudioController {
    fn default() -> Self {
        Self::new(false)
    }
}

impl AudioController {
    pub fn new(overamp_enabled: bool) -> Self {
        let (sub_epoch_tx, _) = watch::channel(0_u64);
        Self {
            overamp_enabled: Arc::new(AtomicBool::new(overamp_enabled)),
            cache: Arc::new(RwLock::new(AudioSnapshot {
                overamp_enabled,
                ..AudioSnapshot::default()
            })),
            volume_step_lock: Arc::new(Mutex::new(())),
            next_sub_epoch: Arc::new(AtomicU64::new(0)),
            sub_epoch_tx,
        }
    }

    pub fn max_volume_percent(&self) -> u16 {
        if self.overamp_enabled.load(Ordering::Relaxed) {
            150
        } else {
            100
        }
    }

    pub fn is_overamp_enabled(&self) -> bool {
        self.overamp_enabled.load(Ordering::Relaxed)
    }

    pub fn set_overamp_enabled(&self, enabled: bool) {
        self.overamp_enabled.store(enabled, Ordering::Relaxed);
    }

    pub async fn cached_snapshot(&self) -> AudioSnapshot {
        let mut snap = self.cache.read().await.clone();
        snap.overamp_enabled = self.is_overamp_enabled();
        snap
    }

    /// Query PipeWire-Pulse directly via `libpulse` FFI and `pw-metadata`, updating the cache.
    pub async fn refresh_snapshot(&self) -> Result<AudioSnapshot, AudioError> {
        let overamp = self.is_overamp_enabled();
        let (snap_res, clock) = tokio::join!(
            tokio::task::spawn_blocking(move || pulse_ops::query_snapshot_blocking(overamp)),
            query_pipewire_clock_settings(),
        );
        let mut snapshot = snap_res
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        snapshot.clock = clock;
        *self.cache.write().await = snapshot.clone();
        Ok(snapshot)
    }

    /// Step default output sink volume by `delta` percentage points, clamped to `0..=100%` (or `150%`).
    pub async fn step_default_volume(
        &self,
        delta: i16,
    ) -> Result<(u16, bool, Option<String>), AudioError> {
        let _step_guard = self.volume_step_lock.lock().await;
        let limit = i32::from(self.max_volume_percent());

        if let Ok(Ok((current_pct, muted))) =
            tokio::task::spawn_blocking(pulse_ops::get_default_sink_vol_mute).await
        {
            let target = (i32::from(current_pct) + i32::from(delta)).clamp(0, limit) as u16;
            self.set_sink_volume(None, target).await?;
            let mut guard = self.cache.write().await;
            if let Some(idx) = guard
                .sinks
                .iter()
                .position(|s| s.is_default)
                .or_else(|| (!guard.sinks.is_empty()).then_some(0))
            {
                guard.sinks[idx].volume_percent = target;
                guard.sinks[idx].muted = muted;
            }
            let label = guard.active_sink().map(|s| s.description.clone());
            return Ok((target, muted, label));
        }

        let snap = self.refresh_snapshot().await?;
        let current = snap.active_sink().map_or(65_i32, |s| i32::from(s.volume_percent));
        let target = (current + i32::from(delta)).clamp(0, limit) as u16;
        self.set_sink_volume(None, target).await?;
        let muted = snap.active_sink().is_some_and(|s| s.muted);
        let label = snap.active_sink().map(|s| s.description.clone());
        Ok((target, muted, label))
    }

    pub async fn set_sink_volume(
        &self,
        sink_name: Option<&str>,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(self.max_volume_percent());
        let name_owned = sink_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_volume_blocking(name_owned.as_deref(), clamped)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        Ok(clamped)
    }

    pub async fn toggle_default_mute(&self) -> Result<(u16, bool, Option<String>), AudioError> {
        tokio::task::spawn_blocking(pulse_ops::toggle_default_sink_mute_blocking)
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        let snap = self.refresh_snapshot().await?;
        let vol = snap.active_sink().map_or(0, |s| s.volume_percent);
        let muted = snap.active_sink().is_some_and(|s| s.muted);
        let label = snap.active_sink().map(|s| s.description.clone());
        Ok((vol, muted, label))
    }

    pub async fn set_sink_mute(
        &self,
        sink_name: Option<&str>,
        muted: bool,
    ) -> Result<(), AudioError> {
        let name_owned = sink_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_mute_blocking(name_owned.as_deref(), muted)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn toggle_default_mic_mute(&self) -> Result<bool, AudioError> {
        tokio::task::spawn_blocking(pulse_ops::toggle_default_source_mute_blocking)
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        let snap = self.refresh_snapshot().await?;
        Ok(snap.active_source().is_some_and(|s| s.muted))
    }

    pub async fn set_source_mute(
        &self,
        source_name: Option<&str>,
        muted: bool,
    ) -> Result<(), AudioError> {
        let name_owned = source_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_source_mute_blocking(name_owned.as_deref(), muted)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn set_source_volume(
        &self,
        source_name: Option<&str>,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(150);
        let name_owned = source_name.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_source_volume_blocking(name_owned.as_deref(), clamped)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        Ok(clamped)
    }

    pub async fn set_default_sink(&self, sink_name: &str) -> Result<(), AudioError> {
        let name_owned = sink_name.to_string();
        tokio::task::spawn_blocking(move || pulse_ops::set_default_sink_blocking(&name_owned))
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        if let Ok(snap) = self.refresh_snapshot().await {
            for stream in &snap.sink_inputs {
                let _ = self.move_sink_input_to_sink(stream.index, sink_name).await;
            }
            let _ = self.refresh_snapshot().await;
        }
        Ok(())
    }

    pub async fn set_default_source(&self, source_name: &str) -> Result<(), AudioError> {
        let name_owned = source_name.to_string();
        tokio::task::spawn_blocking(move || pulse_ops::set_default_source_blocking(&name_owned))
            .await
            .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn set_sink_input_volume(
        &self,
        stream_index: u32,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(self.max_volume_percent());
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_input_volume_blocking(stream_index, clamped)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))??;
        Ok(clamped)
    }

    pub async fn set_sink_input_mute(
        &self,
        stream_index: u32,
        muted: bool,
    ) -> Result<(), AudioError> {
        tokio::task::spawn_blocking(move || {
            pulse_ops::set_sink_input_mute_blocking(stream_index, muted)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub async fn move_sink_input_to_sink(
        &self,
        stream_index: u32,
        sink_name: &str,
    ) -> Result<(), AudioError> {
        let name_owned = sink_name.to_string();
        tokio::task::spawn_blocking(move || {
            pulse_ops::move_sink_input_blocking(stream_index, &name_owned)
        })
        .await
        .map_err(|e| AudioError::CommandFailed(e.to_string()))?
    }

    pub fn next_sink_for_input(sinks: &[SinkInfo], current_sink_index: u32) -> Option<&SinkInfo> {
        if sinks.len() < 2 {
            return None;
        }
        let pos = sinks
            .iter()
            .position(|s| s.index == current_sink_index)
            .unwrap_or(0);
        let next = (pos + 1) % sinks.len();
        sinks.get(next).filter(|s| s.index != current_sink_index)
    }

    pub async fn set_pipewire_force_quantum(&self, quantum: Option<u32>) -> Result<(), AudioError> {
        let val = quantum.unwrap_or(0).to_string();
        run_pw_metadata_set("clock.force-quantum", &val).await
    }

    pub async fn set_pipewire_force_rate(&self, rate_hz: Option<u32>) -> Result<(), AudioError> {
        let val = rate_hz.unwrap_or(0).to_string();
        run_pw_metadata_set("clock.force-rate", &val).await
    }

    /// Start a zero-polling native `libpulse` `pa_context_subscribe` task with `50 ms` coalescing.
    /// Superseding or dropping the returned receiver stops the worker cleanly with zero orphans.
    pub fn subscribe(&self) -> (watch::Receiver<AudioSnapshot>, tokio::task::JoinHandle<()>) {
        let (tx, rx) = watch::channel(AudioSnapshot::default());
        let controller = self.clone();
        let my_epoch = self.next_sub_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let mut epoch_rx = self.sub_epoch_tx.subscribe();
        let _ = self.sub_epoch_tx.send(my_epoch);
        let _ = *epoch_rx.borrow_and_update();

        async fn stop_requested(
            tx: &watch::Sender<AudioSnapshot>,
            epoch_rx: &mut watch::Receiver<u64>,
            my_epoch: u64,
        ) {
            if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
                return;
            }
            let wait_epoch = async {
                while *epoch_rx.borrow() == my_epoch && epoch_rx.changed().await.is_ok() {}
            };
            tokio::select! {
                _ = tx.closed() => {}
                _ = wait_epoch => {}
            }
        }

        let handle = tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => return,
                res = controller.refresh_snapshot() => {
                    if let Ok(initial) = res {
                        let _ = tx.send(initial);
                    }
                }
            }

            let mut backoff = Duration::from_millis(500);
            while !tx.is_closed() && *epoch_rx.borrow() == my_epoch {
                let stop_flag = Arc::new(AtomicBool::new(false));
                let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
                let flag_worker = Arc::clone(&stop_flag);
                let worker = std::thread::Builder::new()
                    .name("niridesk-pulse-sub".into())
                    .spawn(move || pulse_ops::run_pulse_event_loop(flag_worker, ev_tx));

                let Ok(worker_handle) = worker else {
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(8));
                    continue;
                };

                loop {
                    let ev = tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            stop_flag.store(true, Ordering::Release);
                            let _ = worker_handle.join();
                            return;
                        }
                        item = ev_rx.recv() => item,
                    };
                    if ev.is_none() {
                        break;
                    }
                    backoff = Duration::from_millis(500);
                    // Coalesce burst events over 50ms before querying a fresh snapshot.
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            stop_flag.store(true, Ordering::Release);
                            let _ = worker_handle.join();
                            return;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                    while ev_rx.try_recv().is_ok() {}

                    let snap_res = tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            stop_flag.store(true, Ordering::Release);
                            let _ = worker_handle.join();
                            return;
                        }
                        res = controller.refresh_snapshot() => res,
                    };
                    if let Ok(snap) = snap_res {
                        let _ = tx.send(snap);
                    }
                }

                stop_flag.store(true, Ordering::Release);
                let _ = worker_handle.join();
                tokio::select! {
                    biased;
                    _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => break,
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(8));
            }
        });

        (rx, handle)
    }
}

/// Return `true` only for state-bearing audio topology events (`sink`, `source`, `sink-input`, `server`, `card`).
pub fn is_relevant_pactl_event(line: &str) -> bool {
    let Some((_, on_part)) = line.split_once(" on ") else {
        return false;
    };
    let facility = on_part.split_whitespace().next().unwrap_or("");
    matches!(
        facility,
        "sink" | "source" | "sink-input" | "server" | "card"
    )
}

/// Read PipeWire runtime clock settings via `pw-metadata -n settings 0`.
pub async fn query_pipewire_clock_settings() -> PipeWireClockSettings {
    let Ok(Ok(output)) = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("pw-metadata")
            .args(["-n", "settings", "0"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    else {
        return PipeWireClockSettings::default();
    };
    if !output.status.success() {
        return PipeWireClockSettings::default();
    }
    parse_pw_metadata_settings(&String::from_utf8_lossy(&output.stdout))
}

pub fn parse_pw_metadata_settings(stdout: &str) -> PipeWireClockSettings {
    let mut map: HashMap<String, u32> = HashMap::new();
    for line in stdout.lines() {
        let Some(k_start) = line.find("key:'") else {
            continue;
        };
        let after_k = &line[k_start + 5..];
        let Some(k_end) = after_k.find('\'') else {
            continue;
        };
        let key = &after_k[..k_end];

        let Some(v_start) = after_k.find("value:'") else {
            continue;
        };
        let after_v = &after_k[v_start + 7..];
        let Some(v_end) = after_v.find('\'') else {
            continue;
        };
        if let Ok(num) = after_v[..v_end].trim().parse::<u32>() {
            map.insert(key.to_string(), num);
        }
    }

    PipeWireClockSettings {
        quantum: map.get("clock.quantum").copied(),
        force_quantum: map.get("clock.force-quantum").copied().filter(|&v| v > 0),
        rate: map.get("clock.rate").copied(),
        force_rate: map.get("clock.force-rate").copied().filter(|&v| v > 0),
    }
}

async fn run_pw_metadata_set(key: &str, value: &str) -> Result<(), AudioError> {
    let output = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new("pw-metadata")
            .args(["-n", "settings", "0", key, value])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("pw-metadata timed out".into()))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AudioError::CommandFailed(format!(
            "pw-metadata {key}={value} failed: {stderr}"
        )));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn parse_pactl_percent(text: &str) -> Option<u16> {
    for tok in text.split_whitespace() {
        if let Some(num) = tok.strip_suffix('%')
            && let Ok(val) = num.parse::<u16>()
        {
            return Some(val);
        }
    }
    None
}

#[cfg(test)]
pub(super) fn parse_average_volume_percent(vol_obj: Option<&Value>) -> u16 {
    let Some(map) = vol_obj.and_then(Value::as_object) else {
        return 0;
    };
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for ch in map.values() {
        if let Some(pct_str) = ch.get("value_percent").and_then(Value::as_str)
            && let Ok(pct) = pct_str.trim().trim_end_matches('%').parse::<u64>()
        {
            sum = sum.saturating_add(pct);
            count += 1;
        }
    }
    sum.saturating_add(count / 2)
        .checked_div(count)
        .map_or(0, |avg| avg.min(u64::from(u16::MAX)) as u16)
}

#[cfg(test)]
pub(super) fn parse_sinks_json(val: &Value, default_sink: Option<&str>) -> Vec<SinkInfo> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let name = item.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        if name.is_empty() {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();
        let muted = item.get("mute").and_then(Value::as_bool).unwrap_or(false);
        let volume_percent = parse_average_volume_percent(item.get("volume"));
        let state = item.get("state").and_then(Value::as_str).unwrap_or("IDLE").to_string();
        let active_port = item.get("active_port").and_then(Value::as_str).map(ToOwned::to_owned);
        let icon_name = item
            .get("properties")
            .and_then(|p| p.get("device.icon_name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let is_default = default_sink.is_some_and(|d| d == name);
        out.push(SinkInfo {
            index,
            name,
            description,
            volume_percent,
            muted,
            is_default,
            icon_name,
            active_port,
            state,
        });
    }
    out
}
