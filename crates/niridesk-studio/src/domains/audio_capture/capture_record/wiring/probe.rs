//! Off-thread binary availability and authoritative daemon recording-state probe for
//! Domain 4 card `"capture-center"`.
//!
//! - **Owns**: [`wire_availability_probe`] querying `PATH` tool readiness and `niridesk-shell`
//!   `recording_active` state with local controller fallback.
//! - **Does NOT own**: Recording start/stop toggling (`recorder.rs`).
//! - **Lifecycle safety**: Runs binary checks via `spawn_blocking`, caps IPC state query at
//!   800 ms, and downgrades every captured GTK widget handle via `glib::WeakRef`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ScreenRecorderController, is_niridesk_capture_available};

use super::super::format_capture_engine_badge;
use super::super::ui_layout::CaptureRecordWidgets;
use super::{recorder::Controls, session};
use crate::domains::{DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Probe `niridesk-capture`/`ffmpeg` availability and initial `recording_active` state off-thread.
pub(super) fn wire_availability_probe(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    native_capture_available: bool,
    controls: Rc<Controls>,
    loc: UiLocale,
) {
    let rec_arc = Arc::clone(&runtime.screen_recorder);
    let sock_init = runtime.socket_path.clone();
    let cap_badge_w = w.cap_engine_badge.downgrade();

    coord.spawn_scoped(
        runtime,
        async move {
            let (rec_ok, cap_ok) = tokio::task::spawn_blocking(move || {
                let rec_ok = ScreenRecorderController::is_installed();
                let cap_ok = native_capture_available || is_niridesk_capture_available();
                (rec_ok, cap_ok)
            })
            .await
            .unwrap_or((false, native_capture_available));

            // Always offer to stop an existing recording, even after a
            // package was removed while its helper was still running.
            let review = session::probe(&sock_init, &rec_arc).await;
            (rec_ok, cap_ok, review)
        },
        move |(rec_ok, cap_ok, review)| {
            let (ek, et, etip) = format_capture_engine_badge(cap_ok, loc);
            if let Some(cap_badge) = cap_badge_w.upgrade() {
                set_badge_state(&cap_badge, ek, et);
                cap_badge.set_tooltip_text(Some(etip));
            }
            controls.probed(rec_ok, review);
        },
    );
}
