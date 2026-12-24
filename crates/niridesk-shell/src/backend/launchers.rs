//! Supervised child-process launchers, capture tools, AI stream starter, and theme sync worker.
//!
//! Owns all process/task launchers triggered by `niridesk-shell`:
//! - `niridesk-studio` supervised lifecycle (`build_studio_launch_spec`, `spawn_studio_child`,
//!   `StudioSupervisor`): isolates Studio inside transient `systemd-run --user --scope
//!   --slice=app.slice --quiet --collect` cgroups when user systemd is active (falling back to
//!   direct spawn), forwards `--tab` and validated `--card` deep-jump arguments, and cleanly
//!   reaps/terminates the supervised process on close or shell shutdown
//! - Detached `niridesk-lock` session locker launcher (`SessionLockerHandle`) with independent TZ
//!   override forwarding and single-instance atomic PID guard
//! - Hardware screen recorder (`ScreenRecorderState`) + 1s elapsed status tick + ephemeral mock mode
//! - Screen OCR (`run_screen_ocr`), Niri color picker (`pick_color`), and AI chat completion stream
//! - Persistent cross-app theme sync thread (`niridesk-theme-sync`) coalescing burst theme swaps
//!
//! Explicitly does NOT own D-Bus protocols (`dbus_bridge.rs`), PipeWire/brightness (`audio_brightness.rs`),
//! Niri/telemetry workers (`telemetry_workers.rs`), or wallpaper rendering (`wallpaper.rs`).
//!
//! ## Cgroup & Reaping Invariants
//! - Studio is intentionally launched into `app.slice` instead of `niridesk-shell.service`'s cgroup
//!   so restarting `niridesk-shell` never kills an open `niridesk-studio` window or its helpers.
//! - Binary resolution inspects the sibling executable directory first (supporting cargo `target/`
//!   runs without PATH installation) before scanning `$PATH`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use niridesk_design::{ResolvedTheme, ThemeTargetPaths, write_cross_app_themes_pair};
use niridesk_ipc::{StudioTab, is_valid_studio_card_id};
use niridesk_sys::{
    AiChatMessage, AiConnectionSettings, AiStreamEvent, NiriClient, ScreenRecorderConfig,
    ScreenRecorderController, ScreenRecordingResult, run_screen_ocr, stream_chat_completion,
};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

use crate::state::UiEvent;

/// Resolved command invocation for launching or re-activating `niridesk-studio`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StudioLaunchSpec {
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) use_systemd_scope: bool,
}

/// Return `true` when launching Studio must create a cold primary instance inside `app.slice`
/// rather than a short-lived warm single-instance D-Bus forwarder (`active_pid != 0` or a live
/// Niri Studio window already exists across any workspace).
pub(super) fn should_spawn_cold_studio(running_pid: u32, studio_window_present: bool) -> bool {
    running_pid == 0 && !studio_window_present
}

/// Supervised lifecycle tracker for the single-instance `niridesk-studio` child process.
pub(super) struct StudioSupervisor {
    active_pid: Arc<AtomicU32>,
    kill_tx: Option<oneshot::Sender<()>>,
    pending_forward: Option<oneshot::Receiver<()>>,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl StudioSupervisor {
    pub(super) fn new(ephemeral: bool, ui_tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            active_pid: Arc::new(AtomicU32::new(0)),
            kill_tx: None,
            pending_forward: None,
            ephemeral,
            ui_tx,
        }
    }

    /// Launch Studio cold in `app.slice` or send a direct warm `HANDLES_COMMAND_LINE` D-Bus
    /// re-activation (`--tab` / `--card`), recording a completion signal when forwarding warm so
    /// subsequent Niri `FocusWindow` calls do not focus Studio before it switches cards.
    pub(super) fn open(
        &mut self,
        tab_opt: Option<StudioTab>,
        card_id: Option<&str>,
        studio_window_present: bool,
    ) {
        if self.ephemeral {
            return;
        }
        let running_pid = self.active_pid.load(Ordering::SeqCst);
        if should_spawn_cold_studio(running_pid, studio_window_present) {
            self.pending_forward = None;
            if let Some(ch) = spawn_studio_child(tab_opt, card_id, false) {
                let pid = ch.id().unwrap_or(0);
                self.active_pid.store(pid, Ordering::SeqCst);
                let (kill_tx, kill_rx) = oneshot::channel::<()>();
                self.kill_tx = Some(kill_tx);

                let pid_slot = Arc::clone(&self.active_pid);
                let ui_tx_exit = self.ui_tx.clone();
                tokio::spawn(supervise_studio_child(
                    ch,
                    pid,
                    pid_slot,
                    ui_tx_exit,
                    kill_rx,
                ));
            } else {
                let _ = self.ui_tx.send(UiEvent::StudioProcessExited { pid: None });
            }
        } else if let Some(mut fwd) = spawn_studio_child(tab_opt, card_id, true) {
            // Single-instance GApplication re-activation: run direct (primary Studio instance is
            // already in `app.slice`) so D-Bus forwarding exits rapidly without transient systemd
            // scope overhead, and signal `pending_forward` so `FocusWindow` waits for card jump.
            let (done_tx, done_rx) = oneshot::channel();
            self.pending_forward = Some(done_rx);
            tokio::spawn(async move {
                let _ = fwd.wait().await;
                let _ = done_tx.send(());
            });
        }
    }

    /// Launch Studio directly into the first-run OOBE welcome wizard (`--welcome`),
    /// reusing the same `app.slice` cgroup isolation rules as [`Self::open`].
    pub(super) fn open_welcome(&mut self, studio_window_present: bool) {
        if self.ephemeral {
            return;
        }
        let running_pid = self.active_pid.load(Ordering::SeqCst);
        if should_spawn_cold_studio(running_pid, studio_window_present) {
            self.pending_forward = None;
            if let Some(ch) = spawn_studio_welcome_child(false) {
                let pid = ch.id().unwrap_or(0);
                self.active_pid.store(pid, Ordering::SeqCst);
                let (kill_tx, kill_rx) = oneshot::channel::<()>();
                self.kill_tx = Some(kill_tx);
                let pid_slot = Arc::clone(&self.active_pid);
                let ui_tx_exit = self.ui_tx.clone();
                tokio::spawn(supervise_studio_child(
                    ch,
                    pid,
                    pid_slot,
                    ui_tx_exit,
                    kill_rx,
                ));
            } else {
                let _ = self.ui_tx.send(UiEvent::StudioProcessExited { pid: None });
            }
        } else if let Some(mut fwd) = spawn_studio_welcome_child(true) {
            let (done_tx, done_rx) = oneshot::channel();
            self.pending_forward = Some(done_rx);
            tokio::spawn(async move {
                let _ = fwd.wait().await;
                let _ = done_tx.send(());
            });
        }
    }

    /// Await completion of the most recent warm `--tab`/`--card` D-Bus forwarder (bounded by
    /// `timeout`) so `NiriAction::FocusWindow` brings up Studio after the card switch completes.
    pub(super) async fn wait_pending_forward(&mut self, timeout: Duration) {
        if let Some(rx) = self.pending_forward.take() {
            let _ = tokio::time::timeout(timeout, rx).await;
        }
    }

    pub(super) fn close(&mut self) {
        self.pending_forward = None;
        if let Some(ktx) = self.kill_tx.take() {
            let _ = ktx.send(());
        }
    }

    /// Release supervisor handle without killing an isolated live `niridesk-studio` window on
    /// `niridesk-shell` daemon restart (preserving `app.slice` cgroup isolation).
    pub(super) fn detach(&mut self) {
        self.pending_forward = None;
        // Dropping `kill_tx` causes `kill_rx` to resolve with `Err(RecvError)`. The supervisor
        // task explicitly keeps `ch` alive and awaits exit without sending SIGTERM/SIGKILL.
        let _ = self.kill_tx.take();
    }
}

/// Supervise a live `niridesk-studio` child process until it exits or receives an explicit `Ok(())`
/// close signal on `kill_rx`. If `kill_tx` is dropped via [`StudioSupervisor::detach`], the task
/// disarms cancellation and waits passively so `ch` is NEVER killed on shell restart.
async fn supervise_studio_child(
    mut ch: Child,
    pid: u32,
    pid_slot: Arc<AtomicU32>,
    ui_tx_exit: mpsc::UnboundedSender<UiEvent>,
    kill_rx: oneshot::Receiver<()>,
) {
    let mut kill_rx = Some(kill_rx);
    loop {
        tokio::select! {
            _ = ch.wait() => {
                break;
            }
            res = async {
                match kill_rx.as_mut() {
                    Some(rx) => rx.await,
                    None => std::future::pending().await,
                }
            } => {
                match res {
                    Err(_) => {
                        // `detach()` dropped `kill_tx`: disarm cancellation and keep `ch` alive
                        // until it exits naturally (never drop `Child` with `kill_on_drop`!).
                        kill_rx = None;
                    }
                    Ok(()) => {
                        if pid > 0 {
                            // SAFETY: `pid` is our live child process and has not been reaped yet.
                            unsafe {
                                let _ = libc::kill(pid as libc::pid_t, libc::SIGTERM);
                            }
                        }
                        let exited =
                            tokio::time::timeout(Duration::from_millis(800), ch.wait()).await;
                        if exited.is_err() {
                            let _ = ch.kill().await;
                            let _ = ch.wait().await;
                        }
                        break;
                    }
                }
            }
        }
    }
    let _ = pid_slot.compare_exchange(pid, 0, Ordering::SeqCst, Ordering::SeqCst);
    let _ = ui_tx_exit.send(UiEvent::StudioProcessExited {
        pid: (pid > 0).then_some(pid),
    });
}

/// Thread-safe handle to spawn `niridesk-lock` at most once and notify `WallpaperWorker` of
/// lock transitions.
#[derive(Clone)]
pub(super) struct SessionLockerHandle {
    active_locker_pid: Arc<AtomicU32>,
    locker_state_tx: mpsc::UnboundedSender<bool>,
}

impl SessionLockerHandle {
    pub(super) fn new() -> (Self, mpsc::UnboundedReceiver<bool>) {
        let (locker_state_tx, locker_state_rx) = mpsc::unbounded_channel::<bool>();
        (
            Self {
                active_locker_pid: Arc::new(AtomicU32::new(0)),
                locker_state_tx,
            },
            locker_state_rx,
        )
    }

    pub(super) fn spawn_detached(&self) {
        if self
            .active_locker_pid
            .compare_exchange(0, u32::MAX, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let Some(bin) = resolve_sibling_or_path_binary("niridesk-lock") else {
            self.active_locker_pid.store(0, Ordering::SeqCst);
            tracing::warn!("niridesk-lock binary not found in sibling dir or $PATH");
            return;
        };
        let mut cmd = std::process::Command::new(bin);
        let lock_tz = crate::state::current_clock_timezone_override()
            .unwrap_or_else(niridesk_sys::read_system_timezone);
        cmd.env("TZ", lock_tz)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id().max(1);
                self.active_locker_pid.store(pid, Ordering::SeqCst);
                let _ = self.locker_state_tx.send(true);
                let slot = Arc::clone(&self.active_locker_pid);
                let state_tx = self.locker_state_tx.clone();
                std::thread::spawn(move || {
                    let _ = child.wait();
                    slot.store(0, Ordering::SeqCst);
                    let _ = state_tx.send(false);
                });
            }
            Err(_) => {
                self.active_locker_pid.store(0, Ordering::SeqCst);
            }
        }
    }
}

/// Hardware screen recorder wrapper supporting live `niridesk-capture record` and ephemeral mock mode.
pub(super) struct ScreenRecorderState {
    controller: ScreenRecorderController,
    ephemeral_started: Option<Instant>,
    last_reported_active: bool,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl ScreenRecorderState {
    pub(super) fn new(ephemeral: bool, ui_tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            controller: ScreenRecorderController::new(),
            ephemeral_started: None,
            last_reported_active: false,
            ephemeral,
            ui_tx,
        }
    }

    pub(super) fn emit_status_tick(&mut self) {
        if self.ephemeral {
            if let Some(started) = self.ephemeral_started {
                self.last_reported_active = true;
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                    active: true,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    finished: None,
                    error: None,
                });
            }
        } else {
            let st = self.controller.status();
            if st.active {
                self.last_reported_active = true;
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                    active: true,
                    elapsed_ms: st.elapsed_ms,
                    finished: None,
                    error: None,
                });
            } else if self.last_reported_active {
                // `niridesk-capture record` exited unexpectedly (crash / external signal): clear the
                // Rail `● REC` pill immediately instead of leaving `recording_active` stuck true.
                self.last_reported_active = false;
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                    active: false,
                    elapsed_ms: 0,
                    finished: None,
                    error: None,
                });
            }
        }
    }

    pub(super) async fn toggle(&mut self) {
        if self.ephemeral {
            if let Some(started) = self.ephemeral_started.take() {
                self.last_reported_active = false;
                let dur = started.elapsed().as_millis() as u64;
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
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
                self.ephemeral_started = Some(Instant::now());
                self.last_reported_active = true;
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                    active: true,
                    elapsed_ms: 0,
                    finished: None,
                    error: None,
                });
            }
        } else if self.controller.status().active {
            self.last_reported_active = false;
            match self.controller.stop().await {
                Ok(res) => {
                    let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                        active: false,
                        elapsed_ms: 0,
                        finished: res,
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                        active: false,
                        elapsed_ms: 0,
                        finished: None,
                        error: Some(err.to_string()),
                    });
                }
            }
        } else {
            let cfg = ScreenRecorderConfig::load_default();
            match self.controller.start(&cfg) {
                Ok(st) => {
                    self.last_reported_active = st.active;
                    let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                        active: st.active,
                        elapsed_ms: st.elapsed_ms,
                        finished: None,
                        error: None,
                    });
                }
                Err(err) => {
                    self.last_reported_active = false;
                    let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                        active: false,
                        elapsed_ms: 0,
                        finished: None,
                        error: Some(err.to_string()),
                    });
                }
            }
        }
    }

    pub(super) async fn shutdown(&mut self) {
        if !self.ephemeral {
            let _ = tokio::time::timeout(Duration::from_millis(350), self.controller.stop()).await;
        }
    }
}

pub(super) fn spawn_screen_ocr(
    ephemeral: bool,
    preferred_lang: Option<String>,
    delay_ms: u64,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if ephemeral {
        return;
    }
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

pub(super) fn spawn_color_pick(
    ephemeral: bool,
    delay_ms: u64,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    if ephemeral {
        return;
    }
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

pub(super) fn start_ai_stream(
    request_id: u64,
    conversation_id: String,
    settings: Box<AiConnectionSettings>,
    messages: Vec<AiChatMessage>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    match stream_chat_completion(&settings, messages) {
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
    }
}

pub(super) type ThemePairJob = (ResolvedTheme, ResolvedTheme, bool, f64);

pub(super) fn spawn_persistent_theme_writer_worker(
    theme_written_tx: mpsc::UnboundedSender<()>,
) -> std::sync::mpsc::Sender<ThemePairJob> {
    let (tx, rx) = std::sync::mpsc::channel::<ThemePairJob>();
    let _ = std::thread::Builder::new()
        .name("niridesk-theme-sync".to_string())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                // Drain burst polarity/preset clicks so the final selected theme always wins
                // strictly in order across files and XDG Desktop Portal / GSettings.
                let mut latest = first;
                while let Ok(next) = rx.try_recv() {
                    latest = next;
                }
                let (dark_theme, light_theme, active_is_dark, scale) = latest;
                let safe_scale = if scale.is_finite() && (0.5..=4.0).contains(&scale) {
                    scale
                } else {
                    1.0
                };
                if let Some(targets) = resolve_host_theme_targets()
                    && write_cross_app_themes_pair(
                        &dark_theme,
                        &light_theme,
                        active_is_dark,
                        &targets,
                        safe_scale,
                    )
                    .is_ok()
                {
                    let _ = theme_written_tx.send(());
                }
            }
        });
    tx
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

fn user_systemd_is_active() -> bool {
    env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .is_some_and(|dir| Path::new(&dir).join("systemd/private").exists())
}

pub(super) fn executable_in_path(bin: &str, search_path: Option<&str>) -> bool {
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

pub(super) fn build_studio_launch_spec(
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
        // Isolate `niridesk-studio` inside a transient `app.slice` user scope so Studio and any
        // short-lived helpers never mix into `niridesk-shell.service`'s cgroup on restart.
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

/// Build [`StudioLaunchSpec`] taking `is_warm_activation` into account: cold launches stay
/// isolated inside `systemd-run --user --scope --slice=app.slice`, whereas warm single-instance
/// D-Bus forwarders run directly because the primary instance already lives inside `app.slice`.
pub(super) fn build_studio_launch_spec_for_activation(
    bin: &Path,
    tab: Option<StudioTab>,
    card_id: Option<&str>,
    search_path: Option<&str>,
    user_systemd_active: bool,
    is_warm_activation: bool,
) -> StudioLaunchSpec {
    build_studio_launch_spec(
        bin,
        tab,
        card_id,
        search_path,
        user_systemd_active && !is_warm_activation,
    )
}

fn spawn_studio_child(
    tab: Option<StudioTab>,
    card_id: Option<&str>,
    force_direct: bool,
) -> Option<Child> {
    let bin = resolve_sibling_or_path_binary("niridesk-studio")?;
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_studio_launch_spec_for_activation(
        &bin,
        tab,
        card_id,
        path_str,
        user_systemd_is_active(),
        force_direct,
    );

    let spawn_with = |program: &str, args: &[String]| -> Option<Child> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Never SIGKILL an isolated `niridesk-studio` instance when `niridesk-shell` restarts;
            // explicit closes send SIGTERM via `supervise_studio_child`.
            .kill_on_drop(false);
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

/// Build [`StudioLaunchSpec`] passing `--welcome` for the first-run OOBE wizard.
pub(super) fn build_studio_welcome_launch_spec(
    bin: &Path,
    search_path: Option<&str>,
    user_systemd_active: bool,
) -> StudioLaunchSpec {
    let bin_str = bin.to_string_lossy().into_owned();
    if user_systemd_active && executable_in_path("systemd-run", search_path) {
        StudioLaunchSpec {
            program: "systemd-run".to_string(),
            args: vec![
                "--user".to_string(),
                "--scope".to_string(),
                "--slice=app.slice".to_string(),
                "--quiet".to_string(),
                "--collect".to_string(),
                "--".to_string(),
                bin_str,
                "--welcome".to_string(),
            ],
            use_systemd_scope: true,
        }
    } else {
        StudioLaunchSpec {
            program: bin_str,
            args: vec!["--welcome".to_string()],
            use_systemd_scope: false,
        }
    }
}

fn spawn_studio_welcome_child(force_direct: bool) -> Option<Child> {
    let bin = resolve_sibling_or_path_binary("niridesk-studio")?;
    let env_path = env::var_os("PATH");
    let path_str = env_path.as_ref().and_then(|p| p.to_str());
    let spec = build_studio_welcome_launch_spec(
        &bin,
        path_str,
        user_systemd_is_active() && !force_direct,
    );
    let spawn_with = |program: &str, args: &[String]| -> Option<Child> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        cmd.spawn().ok()
    };
    if let Some(child) = spawn_with(&spec.program, &spec.args) {
        return Some(child);
    }
    if spec.use_systemd_scope {
        let fallback = build_studio_welcome_launch_spec(&bin, path_str, false);
        return spawn_with(&fallback.program, &fallback.args);
    }
    None
}

#[cfg(test)]
mod studio_detach_tests {
    use super::*;

    #[tokio::test]
    async fn supervisor_detach_never_kills_live_child_even_with_kill_on_drop() {
        let child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .expect("spawn sleep");
        let pid = child.id().expect("child pid");
        let pid_slot = Arc::new(AtomicU32::new(pid));
        let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
        let (kill_tx, kill_rx) = oneshot::channel();
        let task = tokio::spawn(supervise_studio_child(
            child,
            pid,
            Arc::clone(&pid_slot),
            ui_tx,
            kill_rx,
        ));

        // Simulate `StudioSupervisor::detach()` dropping `kill_tx` during shell restart.
        drop(kill_tx);
        tokio::time::sleep(Duration::from_millis(120)).await;

        // Child MUST still be alive (`kill(pid, 0) == 0`).
        // SAFETY: probe-only signal 0 checks existence of our own test child.
        let alive = unsafe { libc::kill(pid as libc::pid_t, 0) };
        assert_eq!(alive, 0, "detach() must not SIGKILL live child pid {pid}");

        // Clean up test child so no orphan remains.
        unsafe {
            let _ = libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
}
