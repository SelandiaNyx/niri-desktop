//! Session locker (`niridesk-lock`), hardware screen recorder, OCR, color picker, and AI stream.
//!
//! What this file owns:
//! - Single-instance detached `niridesk-lock` launcher with named reaper thread and lock-guard
//!   reset on thread-spawn failure so `RLIMIT_NPROC` exhaustion can never permanently wedge locking.
//! - `ScreenRecorderState` wrapping `ScreenRecorderController` + overflow-safe elapsed tracking.
//! - Async launchers for `run_screen_ocr`, Niri `pick_color`, and AI chat completion streaming.
//!
//! What this file does NOT own: `niridesk-studio` lifecycle (`studio_supervisor.rs`) or cross-app
//! theme writes (`theme_writer.rs`).

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use niridesk_sys::{
    AiChatMessage, AiConnectionSettings, AiStreamEvent, NiriClient, ScreenRecorderConfig,
    ScreenRecorderController, ScreenRecordingResult, run_screen_ocr,
};
use tokio::sync::mpsc;

use super::studio_supervisor::{
    STRIPPED_GUI_ENV_VARS, is_safe_abs_executable, resolve_sibling_or_path_binary,
};
use crate::state::UiEvent;

/// Thread-safe handle to spawn `niridesk-lock` at most once and notify `WallpaperWorker` of
/// lock transitions.
#[derive(Clone)]
pub(in crate::backend) struct SessionLockerHandle {
    active_locker_pid: Arc<AtomicU32>,
    locker_state_tx: mpsc::UnboundedSender<bool>,
}

impl SessionLockerHandle {
    pub(in crate::backend) fn new() -> (Self, mpsc::UnboundedReceiver<bool>) {
        let (locker_state_tx, locker_state_rx) = mpsc::unbounded_channel::<bool>();
        (
            Self {
                active_locker_pid: Arc::new(AtomicU32::new(0)),
                locker_state_tx,
            },
            locker_state_rx,
        )
    }

    pub(in crate::backend) fn spawn_detached(&self) {
        if self
            .active_locker_pid
            .compare_exchange(0, u32::MAX, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let Some(bin) =
            resolve_sibling_or_path_binary("niridesk-lock").filter(|p| is_safe_abs_executable(p))
        else {
            self.active_locker_pid.store(0, Ordering::SeqCst);
            tracing::warn!("niridesk-lock binary not found in sibling dir or $PATH");
            return;
        };
        let mut cmd = std::process::Command::new(bin);
        for key in STRIPPED_GUI_ENV_VARS {
            cmd.env_remove(key);
        }
        let lock_tz = crate::state::current_clock_timezone_override()
            .unwrap_or_else(niridesk_sys::read_system_timezone);
        if !lock_tz.is_empty() && !lock_tz.chars().any(char::is_control) {
            cmd.env("TZ", lock_tz);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `libc::setsid()` is async-signal-safe and detaches `niridesk-lock` into its own
        // session so session-leader signals sent to `niridesk-shell` never interrupt locking.
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id().max(1);
                self.active_locker_pid.store(pid, Ordering::SeqCst);
                let _ = self.locker_state_tx.send(true);
                let slot = Arc::clone(&self.active_locker_pid);
                let state_tx = self.locker_state_tx.clone();
                if let Err(err) = std::thread::Builder::new()
                    .name("niridesk-lock-reap".to_string())
                    .spawn(move || {
                        let _ = child.wait();
                        slot.store(0, Ordering::SeqCst);
                        let _ = state_tx.send(false);
                    })
                {
                    tracing::warn!(
                        %err,
                        pid,
                        "failed to spawn niridesk-lock reaper thread; releasing locker guard"
                    );
                    self.active_locker_pid.store(0, Ordering::SeqCst);
                    let _ = self.locker_state_tx.send(false);
                }
            }
            Err(_) => {
                self.active_locker_pid.store(0, Ordering::SeqCst);
            }
        }
    }
}

/// Hardware screen recorder wrapper supporting live `niridesk-capture record` and ephemeral mock mode.
pub(in crate::backend) struct ScreenRecorderState {
    controller: ScreenRecorderController,
    ephemeral_started: Option<Instant>,
    last_reported_active: bool,
    ephemeral: bool,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl ScreenRecorderState {
    pub(in crate::backend) fn new(ephemeral: bool, ui_tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            controller: ScreenRecorderController::new(),
            ephemeral_started: None,
            last_reported_active: false,
            ephemeral,
            ui_tx,
        }
    }

    pub(in crate::backend) fn emit_status_tick(&mut self) {
        if self.ephemeral {
            if let Some(started) = self.ephemeral_started {
                self.last_reported_active = true;
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                    active: true,
                    elapsed_ms,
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

    pub(in crate::backend) async fn toggle(&mut self) {
        if self.ephemeral {
            if let Some(started) = self.ephemeral_started.take() {
                self.last_reported_active = false;
                let dur = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
                    active: false,
                    elapsed_ms: 0,
                    finished: Some(ScreenRecordingResult {
                        // Inert virtual label (never written to disk and never under `/tmp`).
                        output_path: PathBuf::from("ephemeral.mp4"),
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

    pub(in crate::backend) async fn shutdown(&mut self) {
        if !self.ephemeral {
            let _ = tokio::time::timeout(Duration::from_millis(350), self.controller.stop()).await;
        }
    }
}

pub(in crate::backend) fn spawn_screen_ocr(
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

pub(in crate::backend) fn spawn_color_pick(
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

pub(in crate::backend) fn start_ai_stream(
    cancel: niridesk_sys::AiCancelHandle,
    request_id: u64,
    conversation_id: String,
    settings: Box<AiConnectionSettings>,
    messages: Vec<AiChatMessage>,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
) {
    let ui = ui_tx.clone();
    tokio::spawn(async move {
        if cancel.is_cancelled() {
            return;
        }
        // A fast source can emit hundreds of thousands of single-character
        // deltas. Keep the transport's backpressure all the way to GTK.
        let credits = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
        let mut stream = niridesk_sys::ai::stream_chat_with_cancel(&settings, messages, cancel.clone());
        while !cancel.is_cancelled() {
            let Ok(credit) = credits.clone().acquire_owned().await else { break };
            let mut events = Vec::new();
            match &mut stream {
                Ok(rx) => {
                    if rx.recv_many(&mut events, 128).await == 0 {
                        if cancel.is_cancelled() { break; }
                        events.push(AiStreamEvent::Error("stream closed".into()));
                    }
                }
                Err(err) => events.push(AiStreamEvent::Error(err.to_string())),
            }
            let terminal = events.iter().any(|event| !matches!(event,
                AiStreamEvent::Delta(_) | AiStreamEvent::ReasoningDelta(_)
            ));
            if ui.send(UiEvent::AiStreamBatch {
                request_id,
                conversation_id: conversation_id.clone(),
                events,
                credit: std::sync::Arc::new(credit),
            }).is_err() {
                cancel.cancel();
                break;
            }
            if terminal {
                break;
            }
        }
    });
}
