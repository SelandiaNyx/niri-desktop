//! Single owner for screen recording, shared by legacy shortcuts and reviewed
//! Studio requests. A transition exclusively holds the controller while the
//! rest of the backend keeps servicing independent desktop operations. Never
//! enqueue another toggle behind a slow launch or finalization.

use std::sync::Arc;
use std::time::Instant;

use niridesk_ipc::{DaemonRequest, DaemonResponse, ErrorCode};
use niridesk_sys::{ScreenRecorderConfig, ScreenRecorderController, ScreenRecordingResult};
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use crate::state::UiEvent;

#[cfg(test)]
mod tests;

type Reply = oneshot::Sender<DaemonResponse>;

fn unavailable(reason: &'static str) -> DaemonResponse {
    DaemonResponse::Error {
        code: ErrorCode::SubsystemUnavailable,
        message: reason.into(),
    }
}

fn revision() -> Option<[u8; 16]> {
    // The process-local lifetime must not accidentally match the previous
    // daemon's first session. A failed random source disables reviewed writes.
    niridesk_sys::passkey::random_bytes().ok()
}

struct Pending {
    revision: [u8; 16],
    cancel: oneshot::Sender<()>,
}

async fn cancellation(cancel: Option<oneshot::Receiver<()>>) {
    if let Some(cancel) = cancel
        && cancel.await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

pub(in crate::backend) struct ScreenRecorderState {
    pending: Mutex<Option<Pending>>,
    session: Arc<Mutex<Session>>,
    closing: watch::Sender<bool>,
}

impl ScreenRecorderState {
    pub(in crate::backend) fn new(ephemeral: bool, ui_tx: mpsc::UnboundedSender<UiEvent>) -> Self {
        Self {
            session: Arc::new(Mutex::new(Session {
                controller: ScreenRecorderController::new(),
                simulated: None,
                active: false,
                ephemeral,
                revision: revision(),
                ui_tx,
            })),
            closing: watch::channel(false).0,
            pending: Mutex::new(None),
        }
    }

    pub(in crate::backend) fn emit_status_tick(&self) {
        if let Ok(mut session) = self.session.try_lock()
            && let Some(elapsed) = session.observe()
        {
            session.notify(elapsed, None, None);
        }
    }

    pub(in crate::backend) fn dispatch(&self, request: DaemonRequest, reply: Option<Reply>) {
        if reply.as_ref().is_some_and(Reply::is_closed) {
            return;
        }
        // Reserve the slot before spawning. Two commands received in one
        // event-loop turn must not both run after the first command completes.
        let Ok(mut session) = self.session.clone().try_lock_owned() else {
            // A stop using the *previous idle* token can cancel a pending
            // chooser only. It cannot stop the new recording after commit.
            let cancelled = self.cancel_pending(&request);
            if let Some(reply) = reply {
                let _ = reply.send(if cancelled {
                    DaemonResponse::Ack {
                        message: "recording_cancel_requested".into(),
                    }
                } else {
                    unavailable("recording_busy")
                });
            }
            return;
        };
        let mut cancel = None;
        if let DaemonRequest::SetScreenRecording {
            active: true,
            revision,
            ..
        } = &request
            && !session.active
            && !session.ephemeral
            && session.revision == Some(*revision)
            && let Ok(mut pending) = self.pending.try_lock()
        {
            let (tx, rx) = oneshot::channel();
            *pending = Some(Pending {
                revision: *revision,
                cancel: tx,
            });
            cancel = Some(rx);
        }
        let mut closing = self.closing.subscribe();
        tokio::spawn(async move {
            if *closing.borrow() || reply.as_ref().is_some_and(Reply::is_closed) {
                return;
            }
            let response = session.handle(request, &mut closing, cancel).await;
            // Release the slot before waking the client. An immediate read
            // after a completed write must see the new revision.
            drop(session);
            if let Some(reply) = reply {
                let _ = reply.send(response);
            }
        });
    }

    fn cancel_pending(&self, request: &DaemonRequest) -> bool {
        if let DaemonRequest::SetScreenRecording {
            active: false,
            revision,
            settings: None,
        } = request
            && let Ok(mut pending) = self.pending.try_lock()
            && pending
                .as_ref()
                .is_some_and(|attempt| attempt.revision == *revision)
            && let Some(attempt) = pending.take()
        {
            return attempt.cancel.send(()).is_ok();
        }
        false
    }

    /// Cancel pending launches but never interrupt a stop already finalizing.
    /// The daemon only extends its ordinary shutdown budget for a live job.
    pub(in crate::backend) fn begin_shutdown(&self) -> bool {
        self.closing.send_replace(true);
        self.session
            .try_lock()
            .map_or(true, |session| session.active)
    }

    pub(in crate::backend) async fn shutdown(&self) {
        self.begin_shutdown();
        let mut session = self.session.lock().await;
        if !session.ephemeral && session.active {
            let _ = session.controller.stop().await;
            session.active = false;
        }
    }
}

struct Session {
    controller: ScreenRecorderController,
    simulated: Option<Instant>,
    active: bool,
    ephemeral: bool,
    revision: Option<[u8; 16]>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
}

impl Session {
    fn notify(
        &self,
        elapsed_ms: u64,
        finished: Option<ScreenRecordingResult>,
        error: Option<&str>,
    ) {
        let _ = self.ui_tx.send(UiEvent::ScreenRecordingChanged {
            active: self.active,
            elapsed_ms,
            finished,
            error: error.map(str::to_owned),
        });
    }

    /// An externally ended recording invalidates the previous stop token.
    /// No final receipt was checked, so it cannot trigger a saved message.
    fn observe(&mut self) -> Option<u64> {
        if !self.active {
            return None;
        }
        if let Some(started) = self.simulated {
            return Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
        }
        let current = self.controller.status();
        if current.active {
            return Some(current.elapsed_ms);
        }
        self.active = false;
        self.revision = revision();
        self.notify(0, None, Some("recording_ended"));
        None
    }

    fn response(&self, finished: Option<&ScreenRecordingResult>) -> DaemonResponse {
        let Some(revision) = self.revision else {
            return unavailable("recording_unconfirmed");
        };
        let saved = finished.filter(|file| !self.ephemeral && file.file_size_bytes > 0);
        DaemonResponse::ScreenRecording {
            active: self.active,
            revision,
            output_path: saved
                .and_then(|file| file.output_path.to_str())
                .unwrap_or_default()
                .into(),
            duration_ms: saved.map_or(0, |file| file.duration_ms),
            file_size_bytes: saved.map_or(0, |file| file.file_size_bytes),
        }
    }

    async fn handle(
        &mut self,
        request: DaemonRequest,
        closing: &mut watch::Receiver<bool>,
        cancel: Option<oneshot::Receiver<()>>,
    ) -> DaemonResponse {
        let was_active = self.active;
        self.observe();
        let legacy = request == DaemonRequest::ScreenRecordToggle;
        let settings = match request {
            DaemonRequest::GetScreenRecording => return self.response(None),
            DaemonRequest::SetScreenRecording {
                active,
                revision,
                settings,
            } => {
                if self.revision != Some(revision) {
                    return unavailable("recording_changed");
                }
                if active != settings.is_some() {
                    return unavailable("recording_settings");
                }
                if self.active == active {
                    return self.response(None);
                }
                settings
            }
            // A late stop must not start another recording if the previous
            // helper died just before we observed its process exit.
            DaemonRequest::ScreenRecordToggle if was_active == self.active => None,
            _ => return unavailable("recording_changed"),
        };

        // Consume this revision even on a failed launch or interrupted stop.
        // After any uncertainty a fresh read is mandatory before retrying.
        self.revision = revision();
        let result = if self.ephemeral {
            Ok(self.simulate())
        } else if self.active {
            match self.controller.stop().await {
                Ok(Some(file)) => Ok(Some(file)),
                _ => Err("recording_not_saved"),
            }
        } else {
            tokio::select! {
                biased;
                _ = closing.changed() => Err("recording_cancelled"),
                _ = cancellation(cancel) => Err("recording_cancelled"),
                result = self.start(settings) => result.map(|()| None),
            }
        };
        match result {
            Ok(finished) => {
                self.active = finished.is_none();
                let response = if legacy {
                    DaemonResponse::Ack {
                        message: "screen_record_toggled".into(),
                    }
                } else {
                    self.response(finished.as_ref())
                };
                self.notify(0, finished, None);
                response
            }
            Err(error) => {
                self.active = false;
                self.notify(0, None, Some(error));
                unavailable(error)
            }
        }
    }

    async fn start(&mut self, settings: Option<[u8; 32]>) -> Result<(), &'static str> {
        let config = tokio::task::spawn_blocking(move || ScreenRecorderConfig::for_start(settings))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or("recording_settings")?;
        self.controller
            .start_confirmed(&config)
            .await
            .map(|_| ())
            .map_err(|_| "recording_start_failed")
    }

    fn simulate(&mut self) -> Option<ScreenRecordingResult> {
        if let Some(started) = self.simulated.take() {
            Some(ScreenRecordingResult {
                // Existing test event only. Never publish this as a file.
                output_path: "ephemeral.mp4".into(),
                duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                file_size_bytes: 0,
            })
        } else {
            self.simulated = Some(Instant::now());
            None
        }
    }
}
