//! Streaming response lifecycle state machine for [`AiDrawerSurface`].
//!
//! ## What This Module Owns
//! - Connecting, begin, live delta append, finish, and cancel transitions on
//!   [`AiDrawerSurface`].
//! - Bounded per-session reply-duration telemetry recording via
//!   [`super::widgets_and_wire::record_reply_duration`].
//! - Pure helpers for saturating elapsed-millisecond conversion and duration-record gating.
//!
//! ## What This Module Does NOT Own
//! - HTTP SSE/NDJSON transport (`niridesk_sys::ai` / `backend/`).
//! - Live `33 ms` GTK widget coalescing internals (`chat_view/`).
//! - Window anchoring, session dropdown diffing, or widget construction (`sync.rs` / `builder.rs`).
//!
//! ## State Invariants
//! - `connecting` and `active_cancel` are mutually exclusive after [`AiDrawerSurface::begin_stream_ui`].
//! - Only clean completions (`error.is_none()`) record a cached assistant reply duration, keeping
//!   failed/cancelled turns from polluting latency telemetry.
//! - Cancelling an active stream clears both live chat widgets and streaming buffers before sync.

use std::time::{Duration, Instant};

use niridesk_sys::{AiCancelHandle, AiSessionManager};

use super::AiDrawerSurface;
use super::widgets_and_wire::record_reply_duration;
use crate::state::ShellModel;

/// Convert a measured duration to milliseconds without panicking or wrapping on overflow.
pub(super) fn elapsed_millis_saturating(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

/// Return the latency to persist when a stream completed cleanly with a measured duration.
pub(super) fn should_record_reply_duration(error: Option<&str>, elapsed_ms: Option<u64>) -> Option<u64> {
    if error.is_none() { elapsed_ms } else { None }
}

/// Whether switching from `current` to `next` conversation should disarm the two-step delete button.
pub(super) fn should_disarm_delete_on_conv_change(
    current: Option<&str>,
    next: Option<&str>,
) -> bool {
    current != next
}

impl AiDrawerSurface {
    /// Mark the drawer as awaiting the first streaming connection handle.
    pub fn set_connecting(&self, connecting: bool) {
        self.connecting.set(connecting);
        if connecting {
            *self.streaming.streaming_conv_id.borrow_mut() =
                self.streaming.active_conversation_id.borrow().clone();
            *self.streaming.streaming_error.borrow_mut() = None;
        }
    }

    /// Return `true` while awaiting connection or actively receiving a model stream.
    pub fn is_streaming(&self) -> bool {
        self.connecting.get() || self.active_cancel.borrow().is_some()
    }

    /// Transition from connecting state to an active cancellable stream for `conversation_id`.
    pub fn begin_stream_ui(
        &self,
        conversation_id: String,
        cancel_handle: AiCancelHandle,
        model: &ShellModel,
    ) {
        self.connecting.set(false);
        *self.active_cancel.borrow_mut() = Some(cancel_handle);
        *self.streaming.streaming_conv_id.borrow_mut() = Some(conversation_id.clone());
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        *self.streaming.streaming_error.borrow_mut() = None;
        self.streaming.stream_started_at.set(Some(Instant::now()));
        *self.streaming.active_conversation_id.borrow_mut() = Some(conversation_id);
        self.sync_from_model(model);
        self.chat.scroll_to_bottom();
    }

    /// Append a reasoning or content token delta and schedule the coalesced `33 ms` live flush.
    pub fn append_stream_delta(&self, is_reasoning: bool, delta: &str, _model: &ShellModel) {
        if is_reasoning {
            self.streaming
                .streaming_reasoning
                .borrow_mut()
                .push_str(delta);
        } else {
            self.streaming.streaming_content.borrow_mut().push_str(delta);
        }
        self.chat.schedule_live_flush(&self.streaming, &self.locale);
    }

    /// Finalize a stream, optionally recording bounded reply latency when no error occurred.
    pub fn finish_stream_ui(&self, error: Option<String>, model: &ShellModel) {
        let stick = self.chat.is_near_bottom();
        let elapsed_ms = self
            .streaming
            .stream_started_at
            .take()
            .map(|t| elapsed_millis_saturating(t.elapsed()));
        self.connecting.set(false);
        *self.active_cancel.borrow_mut() = None;
        self.chat.clear_live_widgets();
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        if error.is_none() {
            if let Some(ms) = should_record_reply_duration(error.as_deref(), elapsed_ms)
                && let Some(cid) = self.streaming.streaming_conv_id.borrow().clone()
                && let Ok(rows) = AiSessionManager::new(&model.store).load_messages(&cid)
                && let Some(last_assistant) = rows.iter().rev().find(|r| r.role == "assistant")
            {
                record_reply_duration(
                    &mut self.streaming.reply_durations_ms.borrow_mut(),
                    last_assistant.id,
                    ms,
                );
            }
            *self.streaming.streaming_conv_id.borrow_mut() = None;
        }
        *self.streaming.streaming_error.borrow_mut() = error;
        self.sync_from_model(model);
        if stick {
            self.chat.scroll_to_bottom();
        }
    }

    /// Cancel any pending diagnostics submit, connecting request, or active stream handle.
    pub fn cancel_active_stream(&self, model: &ShellModel) -> bool {
        let had_pending_diag = self.chips.cancel_pending_submit();
        let was_connecting = self.connecting.replace(false);
        let maybe_handle = self.active_cancel.borrow_mut().take();
        if let Some(handle) = maybe_handle {
            handle.cancel();
            self.reset_streaming_buffers_and_sync(model);
            true
        } else if was_connecting || had_pending_diag {
            self.reset_streaming_buffers_and_sync(model);
            true
        } else {
            false
        }
    }

    fn reset_streaming_buffers_and_sync(&self, model: &ShellModel) {
        self.chat.clear_live_widgets();
        self.streaming.stream_started_at.set(None);
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        *self.streaming.streaming_conv_id.borrow_mut() = None;
        *self.streaming.streaming_error.borrow_mut() = None;
        self.sync_from_model(model);
    }
}
