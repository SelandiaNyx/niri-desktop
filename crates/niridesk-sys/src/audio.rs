//! Event-driven PipeWire / PulseAudio mixer and clock controller (`AudioController`, `AudioSnapshot`).
//!
//! Links `libpulse.so` (`pulse_library_version`) and orchestrates `pactl --format=json`,
//! `pactl subscribe` event streams, and `pw-metadata` clock queries for sinks, sources, per-app
//! `sink-inputs`, and quantum/rate controls with serialized volume steps and `100%`/`150%` over-amp caps.
//! Does NOT own persistent WirePlumber/PipeWire-Pulse anti-XRUN configs (`audio_guard.rs`) or MPRIS (`dbus_services.rs`).
//! Degradation invariant: failed queries return `AudioError` without panicking or corrupting cached snapshots.

use std::collections::HashMap;
use std::ffi::{CStr, c_char};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock, watch};

// Direct FFI against installed `libpulse.so` (`-lpulse` via build.rs).
unsafe extern "C" {
    fn pa_get_library_version() -> *const c_char;
}

/// Return the linked runtime `libpulse.so` version string (e.g. `"17.0.0"`).
pub fn pulse_library_version() -> String {
    // SAFETY: `pa_get_library_version` takes no arguments and returns a static NUL-terminated C string.
    let ptr = unsafe { pa_get_library_version() };
    if ptr.is_null() {
        return String::from("unknown");
    }
    // SAFETY: Non-null static string from `libpulse`.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio process I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("audio JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("audio command failed: {0}")]
    CommandFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub volume_percent: u16,
    pub muted: bool,
    pub is_default: bool,
    pub icon_name: Option<String>,
    pub active_port: Option<String>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub volume_percent: u16,
    pub muted: bool,
    pub is_default: bool,
    pub is_monitor: bool,
    pub icon_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SinkInputInfo {
    pub index: u32,
    pub sink_index: u32,
    pub app_name: String,
    pub binary_name: Option<String>,
    pub media_name: Option<String>,
    pub icon_name: Option<String>,
    pub pid: Option<u32>,
    pub volume_percent: u16,
    pub muted: bool,
    pub corked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipeWireClockSettings {
    pub quantum: Option<u32>,
    pub force_quantum: Option<u32>,
    pub rate: Option<u32>,
    pub force_rate: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSnapshot {
    pub server_name: String,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub sinks: Vec<SinkInfo>,
    pub sources: Vec<SourceInfo>,
    pub sink_inputs: Vec<SinkInputInfo>,
    pub overamp_enabled: bool,
    pub clock: PipeWireClockSettings,
}

impl AudioSnapshot {
    pub fn active_sink(&self) -> Option<&SinkInfo> {
        self.sinks
            .iter()
            .find(|s| s.is_default)
            .or_else(|| self.sinks.first())
    }

    pub fn active_source(&self) -> Option<&SourceInfo> {
        self.sources
            .iter()
            .find(|s| s.is_default && !s.is_monitor)
            .or_else(|| self.sources.iter().find(|s| !s.is_monitor))
            .or_else(|| self.sources.first())
    }
}

/// Event-driven PipeWire / PulseAudio controller and zero-polling subscriber.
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

    /// Return the active volume ceiling (`150%` when over-amplification is enabled, else `100%`).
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

    /// Read the latest cached `AudioSnapshot` without spawning or awaiting I/O.
    pub async fn cached_snapshot(&self) -> AudioSnapshot {
        let mut snap = self.cache.read().await.clone();
        snap.overamp_enabled = self.is_overamp_enabled();
        snap
    }

    /// Query PipeWire-Pulse (`pactl --format=json`) and `pw-metadata` concurrently, updating the cache.
    pub async fn refresh_snapshot(&self) -> Result<AudioSnapshot, AudioError> {
        let (info_res, sinks_res, sources_res, inputs_res, clock) = tokio::join!(
            run_pactl_json(&["info"]),
            run_pactl_json(&["list", "sinks"]),
            run_pactl_json(&["list", "sources"]),
            run_pactl_json(&["list", "sink-inputs"]),
            query_pipewire_clock_settings(),
        );

        let info = info_res?;
        let sinks_val = sinks_res?;
        let sources_val = sources_res?;
        let inputs_val = inputs_res?;

        let server_name = info
            .get("server_name")
            .and_then(Value::as_str)
            .unwrap_or("PipeWire")
            .to_string();
        let default_sink = info
            .get("default_sink_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let default_source = info
            .get("default_source_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let sinks = parse_sinks_json(&sinks_val, default_sink.as_deref());
        let sources = parse_sources_json(&sources_val, default_source.as_deref());
        let sink_inputs = parse_sink_inputs_json(&inputs_val);

        let snapshot = AudioSnapshot {
            server_name,
            default_sink,
            default_source,
            sinks,
            sources,
            sink_inputs,
            overamp_enabled: self.is_overamp_enabled(),
            clock,
        };

        *self.cache.write().await = snapshot.clone();
        Ok(snapshot)
    }

    /// Step default output sink volume by `delta` percentage points, clamped to `0..=100%` (or `150%` over-amp).
    /// Serializes concurrent steps and queries only the default sink when available to avoid 5x subprocess spam.
    pub async fn step_default_volume(
        &self,
        delta: i16,
    ) -> Result<(u16, bool, Option<String>), AudioError> {
        let _step_guard = self.volume_step_lock.lock().await;

        let limit = i32::from(self.max_volume_percent());
        let (vol_res, mute_res) = tokio::join!(
            run_pactl_text(&["get-sink-volume", "@DEFAULT_SINK@"]),
            run_pactl_text(&["get-sink-mute", "@DEFAULT_SINK@"]),
        );

        if let (Ok(vol_txt), Ok(mute_txt)) = (vol_res, mute_res)
            && let Some(current_pct) = parse_pactl_percent(&vol_txt)
        {
            let target = (i32::from(current_pct) + i32::from(delta)).clamp(0, limit) as u16;
            self.set_sink_volume(None, target).await?;
            let muted = mute_txt.to_ascii_lowercase().contains("yes");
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

    /// Set absolute volume (`0..=max_volume_percent`) on `sink_name` (or `@DEFAULT_SINK@` when `None`).
    pub async fn set_sink_volume(
        &self,
        sink_name: Option<&str>,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(self.max_volume_percent());
        let target = sink_name.unwrap_or("@DEFAULT_SINK@");
        run_pactl_cmd(&["set-sink-volume", target, &format!("{clamped}%")]).await?;
        Ok(clamped)
    }

    /// Toggle mute on `@DEFAULT_SINK@` and return `(volume_percent, muted, device_description)`.
    pub async fn toggle_default_mute(&self) -> Result<(u16, bool, Option<String>), AudioError> {
        run_pactl_cmd(&["set-sink-mute", "@DEFAULT_SINK@", "toggle"]).await?;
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
        let target = sink_name.unwrap_or("@DEFAULT_SINK@");
        let flag = if muted { "1" } else { "0" };
        run_pactl_cmd(&["set-sink-mute", target, flag]).await
    }

    /// Toggle microphone mute on `@DEFAULT_SOURCE@` and return the new `muted` state.
    pub async fn toggle_default_mic_mute(&self) -> Result<bool, AudioError> {
        run_pactl_cmd(&["set-source-mute", "@DEFAULT_SOURCE@", "toggle"]).await?;
        let snap = self.refresh_snapshot().await?;
        Ok(snap.active_source().is_some_and(|s| s.muted))
    }

    pub async fn set_source_mute(
        &self,
        source_name: Option<&str>,
        muted: bool,
    ) -> Result<(), AudioError> {
        let target = source_name.unwrap_or("@DEFAULT_SOURCE@");
        let flag = if muted { "1" } else { "0" };
        run_pactl_cmd(&["set-source-mute", target, flag]).await
    }

    pub async fn set_source_volume(
        &self,
        source_name: Option<&str>,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(150);
        let target = source_name.unwrap_or("@DEFAULT_SOURCE@");
        run_pactl_cmd(&["set-source-volume", target, &format!("{clamped}%")]).await?;
        Ok(clamped)
    }

    /// Switch `@DEFAULT_SINK@` and move all currently playing `SinkInputInfo` streams to `sink_name`.
    pub async fn set_default_sink(&self, sink_name: &str) -> Result<(), AudioError> {
        run_pactl_cmd(&["set-default-sink", sink_name]).await?;
        if let Ok(snap) = self.refresh_snapshot().await {
            for stream in &snap.sink_inputs {
                let _ = self.move_sink_input_to_sink(stream.index, sink_name).await;
            }
            let _ = self.refresh_snapshot().await;
        }
        Ok(())
    }

    /// Switch `@DEFAULT_SOURCE@` (active microphone input).
    pub async fn set_default_source(&self, source_name: &str) -> Result<(), AudioError> {
        run_pactl_cmd(&["set-default-source", source_name]).await
    }

    /// Adjust per-application stream (`sink-input`) volume.
    pub async fn set_sink_input_volume(
        &self,
        stream_index: u32,
        percent: u16,
    ) -> Result<u16, AudioError> {
        let clamped = percent.min(self.max_volume_percent());
        run_pactl_cmd(&[
            "set-sink-input-volume",
            &stream_index.to_string(),
            &format!("{clamped}%"),
        ])
        .await?;
        Ok(clamped)
    }

    /// Mute or unmute a specific application audio stream (`sink-input`).
    pub async fn set_sink_input_mute(
        &self,
        stream_index: u32,
        muted: bool,
    ) -> Result<(), AudioError> {
        let flag = if muted { "1" } else { "0" };
        run_pactl_cmd(&["set-sink-input-mute", &stream_index.to_string(), flag]).await
    }

    /// Route an active application stream (`sink-input`) to a specific output sink.
    pub async fn move_sink_input_to_sink(
        &self,
        stream_index: u32,
        sink_name: &str,
    ) -> Result<(), AudioError> {
        run_pactl_cmd(&["--", "move-sink-input", &stream_index.to_string(), sink_name]).await
    }

    /// Return the next available output sink for cycling an application stream across devices.
    /// Returns `None` when fewer than 2 distinct sinks exist.
    pub fn next_sink_for_input(
        sinks: &[SinkInfo],
        current_sink_index: u32,
    ) -> Option<&SinkInfo> {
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

    /// Override PipeWire hardware clock quantum (`None` or `Some(0)` restores dynamic auto quantum).
    pub async fn set_pipewire_force_quantum(&self, quantum: Option<u32>) -> Result<(), AudioError> {
        let val = quantum.unwrap_or(0).to_string();
        run_pw_metadata_set("clock.force-quantum", &val).await
    }

    /// Override PipeWire hardware sample rate (`None` or `Some(0)` restores dynamic auto sample rate).
    pub async fn set_pipewire_force_rate(&self, rate_hz: Option<u32>) -> Result<(), AudioError> {
        let val = rate_hz.unwrap_or(0).to_string();
        run_pw_metadata_set("clock.force-rate", &val).await
    }

    /// Start a zero-polling event-driven `pactl subscribe` task (`LC_MESSAGES=C`).
    /// Calling `subscribe()` again on the same controller supersedes any earlier subscriber task
    /// and immediately kills + reaps its `pactl subscribe` child so duplicates never accumulate.
    /// Ignores `client` connect/disconnect events to eliminate refresh feedback loops,
    /// coalesces rapid bursts over `50ms`, and broadcasts updated `AudioSnapshot`s.
    pub fn subscribe(&self) -> (watch::Receiver<AudioSnapshot>, tokio::task::JoinHandle<()>) {
        self.subscribe_with_program("pactl")
    }

    fn subscribe_with_program(
        &self,
        program: &str,
    ) -> (watch::Receiver<AudioSnapshot>, tokio::task::JoinHandle<()>) {
        let (tx, rx) = watch::channel(AudioSnapshot::default());
        let controller = self.clone();
        let my_epoch = self.next_sub_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        // Subscribe BEFORE broadcasting `my_epoch` so `sub_epoch_tx` always has >=1 active
        // receiver even on the very first call (preventing `send` from skipping when 0 receivers exist).
        let mut epoch_rx = self.sub_epoch_tx.subscribe();
        let _ = self.sub_epoch_tx.send(my_epoch);
        let _ = *epoch_rx.borrow_and_update();
        let program_name = program.to_string();

        async fn stop_requested(
            tx: &watch::Sender<AudioSnapshot>,
            epoch_rx: &mut watch::Receiver<u64>,
            my_epoch: u64,
        ) {
            if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
                return;
            }
            let wait_epoch = async {
                loop {
                    if *epoch_rx.borrow() != my_epoch || epoch_rx.changed().await.is_err() {
                        break;
                    }
                }
            };
            tokio::select! {
                _ = tx.closed() => {}
                _ = wait_epoch => {}
            }
        }

        async fn terminate_and_reap(child: &mut tokio::process::Child) {
            let _ = child.kill().await;
            let _ = child.wait().await;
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
            loop {
                if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
                    break;
                }

                let mut cmd = Command::new(&program_name);
                cmd.arg("subscribe")
                    .env("LC_MESSAGES", "C")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                let parent_pid = std::process::id() as libc::pid_t;
                // SAFETY: `prctl(PR_SET_PDEATHSIG, SIGKILL)`, `getppid()`, and `_exit(1)` are
                // async-signal-safe syscalls. Re-checking `getppid() != parent_pid` closes the
                // fork-vs-prctl race window so `pactl subscribe` can never outlive parent exit
                // (`SIGTERM`/`SIGKILL`) or leak as an orphan into `niridesk-shell.service`'s cgroup.
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        if libc::getppid() != parent_pid {
                            libc::_exit(1);
                        }
                        Ok(())
                    });
                }
                let child_res = cmd.spawn();

                let Ok(mut child) = child_res else {
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(8));
                    continue;
                };

                let Some(stdout) = child.stdout.take() else {
                    terminate_and_reap(&mut child).await;
                    tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => break,
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(8));
                    continue;
                };
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let mut pending_partial = false;
                let mut saw_line = false;

                loop {
                    if tx.is_closed() || *epoch_rx.borrow() != my_epoch {
                        break;
                    }
                    if !pending_partial {
                        line.clear();
                    }
                    let read_res = tokio::select! {
                        biased;
                        _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                            terminate_and_reap(&mut child).await;
                            return;
                        }
                        res = reader.read_line(&mut line) => res,
                    };
                    match read_res {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if !saw_line {
                                saw_line = true;
                                backoff = Duration::from_millis(500);
                            }
                            pending_partial = false;
                            if !is_relevant_pactl_event(&line) {
                                continue;
                            }
                            // Coalesce rapid volume-wheel / stream burst events over 50ms.
                            tokio::select! {
                                biased;
                                _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                                    terminate_and_reap(&mut child).await;
                                    return;
                                }
                                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                            }
                            // Drain complete buffered lines without discarding partial lines on timeout.
                            loop {
                                line.clear();
                                match tokio::time::timeout(
                                    Duration::from_millis(1),
                                    reader.read_line(&mut line),
                                )
                                .await
                                {
                                    Ok(Ok(0)) | Ok(Err(_)) => break,
                                    Ok(Ok(_)) => continue,
                                    Err(_) => {
                                        // Preserve any partial bytes accumulated before timeout for the next read.
                                        pending_partial = !line.is_empty();
                                        break;
                                    }
                                }
                            }

                            let snap_res = tokio::select! {
                                biased;
                                _ = stop_requested(&tx, &mut epoch_rx, my_epoch) => {
                                    terminate_and_reap(&mut child).await;
                                    return;
                                }
                                res = controller.refresh_snapshot() => res,
                            };
                            if let Ok(snap) = snap_res {
                                let _ = tx.send(snap);
                            }
                        }
                    }
                }

                terminate_and_reap(&mut child).await;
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

async fn run_pactl_text(args: &[&str]) -> Result<String, AudioError> {
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("pactl")
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("pactl command timed out".into()))??;
    if !out.status.success() {
        return Err(AudioError::CommandFailed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_pactl_percent(text: &str) -> Option<u16> {
    for tok in text.split_whitespace() {
        if let Some(num) = tok.strip_suffix('%')
            && let Ok(val) = num.parse::<u16>()
        {
            return Some(val);
        }
    }
    None
}

/// Return `true` only for state-bearing audio topology events (`sink`, `source`, `sink-input`, `server`, `card`),
/// strictly ignoring `client` events so running `pactl list` never triggers a feedback loop!
pub fn is_relevant_pactl_event(line: &str) -> bool {
    // Format under `LC_MESSAGES=C`: `Event 'change' on sink #62`
    let Some((_, on_part)) = line.split_once(" on ") else {
        return false;
    };
    let facility = on_part.split_whitespace().next().unwrap_or("");
    matches!(
        facility,
        "sink" | "source" | "sink-input" | "server" | "card"
    )
}

async fn run_pactl_json(args: &[&str]) -> Result<Value, AudioError> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("pactl")
            .arg("--format=json")
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("pactl json query timed out".into()))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AudioError::CommandFailed(format!(
            "pactl {:?} failed: {stderr}",
            args
        )));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

async fn run_pactl_cmd(args: &[&str]) -> Result<(), AudioError> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("pactl")
            .args(args)
            .env("LC_MESSAGES", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AudioError::CommandFailed("pactl command timed out".into()))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AudioError::CommandFailed(format!(
            "pactl {:?} failed: {stderr}",
            args
        )));
    }
    Ok(())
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
        // E.g. `update: id:0 key:'clock.quantum' value:'1024' type:''`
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

fn parse_average_volume_percent(vol_obj: Option<&Value>) -> u16 {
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

fn parse_sinks_json(val: &Value, default_sink: Option<&str>) -> Vec<SinkInfo> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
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
        let state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("IDLE")
            .to_string();
        let active_port = item
            .get("active_port")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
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

fn parse_sources_json(val: &Value, default_source: Option<&str>) -> Vec<SourceInfo> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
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
        let is_monitor = name.ends_with(".monitor")
            || item
                .get("properties")
                .and_then(|p| p.get("device.class"))
                .and_then(Value::as_str)
                == Some("monitor");
        let icon_name = item
            .get("properties")
            .and_then(|p| p.get("device.icon_name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let is_default = default_source.is_some_and(|d| d == name);

        out.push(SourceInfo {
            index,
            name,
            description,
            volume_percent,
            muted,
            is_default,
            is_monitor,
            icon_name,
        });
    }
    out
}

fn parse_sink_inputs_json(val: &Value) -> Vec<SinkInputInfo> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let sink_index = item.get("sink").and_then(Value::as_u64).unwrap_or(0) as u32;
        let muted = item.get("mute").and_then(Value::as_bool).unwrap_or(false);
        let corked = item.get("corked").and_then(Value::as_bool).unwrap_or(false);
        let volume_percent = parse_average_volume_percent(item.get("volume"));

        let props = item.get("properties");
        let binary_name = props
            .and_then(|p| p.get("application.process.binary"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let app_name = props
            .and_then(|p| p.get("application.name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| binary_name.clone())
            .unwrap_or_else(|| format!("Stream #{index}"));
        let media_name = props
            .and_then(|p| p.get("media.name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let icon_name = props
            .and_then(|p| {
                p.get("application.icon_name")
                    .or_else(|| p.get("media.icon_name"))
            })
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let pid = props
            .and_then(|p| p.get("application.process.id"))
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok());

        out.push(SinkInputInfo {
            index,
            sink_index,
            app_name,
            binary_name,
            media_name,
            icon_name,
            pid,
            volume_percent,
            muted,
            corked,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libpulse_links_and_pactl_event_filter_blocks_client_feedback_loops() {
        let ver = pulse_library_version();
        assert!(!ver.is_empty() && ver != "unknown", "libpulse version: {ver}");

        assert!(is_relevant_pactl_event("Event 'change' on sink #62"));
        assert!(is_relevant_pactl_event("Event 'new' on sink-input #8800"));
        assert!(is_relevant_pactl_event("Event 'change' on source #63"));
        assert!(is_relevant_pactl_event("Event 'change' on server #0"));
        // `client` events MUST be ignored so running `pactl` queries never self-triggers!
        assert!(!is_relevant_pactl_event("Event 'new' on client #9336"));
        assert!(!is_relevant_pactl_event("Event 'remove' on client #9336"));
    }

    #[test]
    fn overamp_ceiling_switches_between_100_and_150_percent() {
        let ctrl = AudioController::new(false);
        assert_eq!(ctrl.max_volume_percent(), 100);
        ctrl.set_overamp_enabled(true);
        assert_eq!(ctrl.max_volume_percent(), 150);

        let clock = parse_pw_metadata_settings(
            "update: id:0 key:'clock.rate' value:'48000' type:''\n\
             update: id:0 key:'clock.quantum' value:'1024' type:''\n\
             update: id:0 key:'clock.force-quantum' value:'256' type:''\n",
        );
        assert_eq!(clock.rate, Some(48_000));
        assert_eq!(clock.quantum, Some(1024));
        assert_eq!(clock.force_quantum, Some(256));
    }

    #[tokio::test]
    async fn queries_live_pipewire_pulse_sinks_and_streams_readonly() {
        let ctrl = AudioController::new(false);
        let Ok(snap) = ctrl.refresh_snapshot().await else {
            return;
        };
        assert!(!snap.server_name.is_empty());
        assert!(!snap.sinks.is_empty(), "expected at least 1 PipeWire output sink");
        let cached = ctrl.cached_snapshot().await;
        assert_eq!(cached.sinks.len(), snap.sinks.len());
    }

    #[tokio::test]
    async fn subscribe_kills_and_reaps_child_on_drop_or_supersede() {
        use std::os::unix::fs::PermissionsExt;

        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-pactl-leak-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&unique_dir);
        std::fs::create_dir_all(&unique_dir).unwrap();

        let pid_log = unique_dir.join("pids.log");
        let mock_pactl = unique_dir.join("mock-pactl");
        std::fs::write(
            &mock_pactl,
            format!(
                "#!/bin/sh\necho \"$$\" >> \"{}\"\nexec sleep 30\n",
                pid_log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&mock_pactl, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ctrl = AudioController::new(false);
        let prog = mock_pactl.to_string_lossy().into_owned();

        // 1. Start first subscription and wait for mock child PID (after initial refresh_snapshot)
        let (_rx1, handle1) = ctrl.subscribe_with_program(&prog);
        let read_pids = || -> Vec<u32> {
            std::fs::read_to_string(&pid_log)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse::<u32>().ok())
                .collect()
        };
        for _ in 0..300 {
            if !read_pids().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pids1 = read_pids();
        assert_eq!(pids1.len(), 1);
        let first_pid = pids1[0];

        // 2. Calling subscribe() again supersedes & reaps the first subscription immediately
        let (rx2, handle2) = ctrl.subscribe_with_program(&prog);
        tokio::time::timeout(Duration::from_millis(500), handle1)
            .await
            .expect("first subscribe task did not stop when superseded")
            .expect("first subscribe panicked");
        assert!(
            !std::path::Path::new(&format!("/proc/{first_pid}")).exists(),
            "first pactl subscribe pid {first_pid} lingered after supersede"
        );

        for _ in 0..300 {
            if read_pids().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pids2 = read_pids();
        assert_eq!(pids2.len(), 2);
        let second_pid = pids2[1];

        // 3. Dropping rx2 kills & reaps second child immediately (<500ms)
        drop(rx2);
        tokio::time::timeout(Duration::from_millis(500), handle2)
            .await
            .expect("second subscribe task did not stop when receiver dropped")
            .expect("second subscribe panicked");
        assert!(
            !std::path::Path::new(&format!("/proc/{second_pid}")).exists(),
            "second pactl subscribe pid {second_pid} lingered after rx drop"
        );

        let _ = std::fs::remove_dir_all(&unique_dir);
    }

    #[tokio::test]
    async fn subscribe_reaps_children_across_eof_reconnect_loops_and_abort() {
        use std::os::unix::fs::PermissionsExt;

        let unique_dir = std::env::temp_dir().join(format!(
            "niridesk-pactl-eof-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&unique_dir);
        std::fs::create_dir_all(&unique_dir).unwrap();

        let pid_log = unique_dir.join("pids.log");
        let mock_pactl = unique_dir.join("mock-pactl-eof");
        // Simulate PipeWire restart: emit one irrelevant line and exit immediately (EOF) on spawn #1,
        // then block on spawn #2 until killed/aborted.
        let count_file = unique_dir.join("count");
        std::fs::write(&count_file, "0").unwrap();
        std::fs::write(
            &mock_pactl,
            format!(
                "#!/bin/sh\necho \"$$\" >> \"{}\"\nc=$(cat \"{}\" 2>/dev/null || echo 0)\nn=$((c + 1))\necho \"$n\" > \"{}\"\nif [ \"$n\" -eq 1 ]; then\n  echo \"Event 'new' on client #1\"\n  exit 0\nfi\nexec sleep 30\n",
                pid_log.display(),
                count_file.display(),
                count_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&mock_pactl, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ctrl = AudioController::new(false);
        let prog = mock_pactl.to_string_lossy().into_owned();
        let (_rx, handle) = ctrl.subscribe_with_program(&prog);

        let read_pids = || -> Vec<u32> {
            std::fs::read_to_string(&pid_log)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| l.trim().parse::<u32>().ok())
                .collect()
        };
        for _ in 0..400 {
            if read_pids().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pids = read_pids();
        assert_eq!(pids.len(), 2, "expected initial EOF + reconnect spawn");

        // First child must already be completely reaped (zero zombie) before/during reconnect!
        let pid1 = pids[0];
        assert!(
            !std::path::Path::new(&format!("/proc/{pid1}")).exists(),
            "EOF pactl subscribe pid {pid1} lingered as zombie or orphan"
        );

        // Aborting the task handle must kill + reap the second child via kill_on_drop + reaper.
        handle.abort();
        let _ = handle.await;
        let pid2 = pids[1];
        for _ in 0..100 {
            if !std::path::Path::new(&format!("/proc/{pid2}")).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !std::path::Path::new(&format!("/proc/{pid2}")).exists(),
            "aborted pactl subscribe pid {pid2} lingered"
        );

        let _ = std::fs::remove_dir_all(&unique_dir);
    }

    #[test]
    fn audio_parsers_handle_malformed_volumes_and_unicode_descriptions() {
        assert_eq!(parse_pactl_percent("Volume: front-left: 65536 /  84% / -4.5 dB"), Some(84));
        assert_eq!(parse_pactl_percent("--% -inf dB bad"), None);
        assert_eq!(parse_pactl_percent(""), None);

        // Extreme channel percentage strings saturate cleanly instead of overflowing u32
        let extreme = serde_json::json!({
            "front-left": { "value_percent": "18446744073709551615%" },
            "front-right": { "value_percent": "50%" }
        });
        assert_eq!(parse_average_volume_percent(Some(&extreme)), u16::MAX);

        // Unicode device description & missing optional fields parse cleanly
        let sinks_json = serde_json::json!([
            {
                "index": 42,
                "name": "alsa_output.usb-dac",
                "description": "🎧 猫猫耳机 (USB-C DAC)",
                "mute": false,
                "state": "RUNNING",
                "volume": {
                    "front-left": { "value_percent": "72%" },
                    "front-right": { "value_percent": "74%" }
                }
            },
            {
                "index": 99,
                "name": "",
                "description": "should skip empty name"
            }
        ]);
        let sinks = parse_sinks_json(&sinks_json, Some("alsa_output.usb-dac"));
        assert_eq!(sinks.len(), 1);
        assert_eq!(sinks[0].description, "🎧 猫猫耳机 (USB-C DAC)");
        assert_eq!(sinks[0].volume_percent, 73);
        assert!(sinks[0].is_default);

        let pw = parse_pw_metadata_settings(
            "update: id:0 key:'clock.quantum' value:'1024' type:''\nupdate: id:0 key:'clock.rate' value:'48000' type:''\n",
        );
        assert_eq!(pw.quantum, Some(1024));
        assert_eq!(pw.rate, Some(48000));
    }

    #[test]
    fn next_sink_for_input_cycles_across_multiple_sinks() {
        let mk = |index: u32, name: &str| SinkInfo {
            index,
            name: name.to_string(),
            description: name.to_string(),
            volume_percent: 60,
            muted: false,
            is_default: index == 1,
            icon_name: None,
            active_port: None,
            state: "RUNNING".to_string(),
        };
        assert_eq!(AudioController::next_sink_for_input(&[], 1), None);
        assert_eq!(
            AudioController::next_sink_for_input(&[mk(1, "speakers")], 1),
            None
        );

        let two = [mk(10, "speakers"), mk(20, "headphones")];
        assert_eq!(
            AudioController::next_sink_for_input(&two, 10).map(|s| s.name.as_str()),
            Some("headphones")
        );
        assert_eq!(
            AudioController::next_sink_for_input(&two, 20).map(|s| s.name.as_str()),
            Some("speakers")
        );
        assert_eq!(
            AudioController::next_sink_for_input(&two, 99).map(|s| s.name.as_str()),
            Some("headphones")
        );
    }
}
