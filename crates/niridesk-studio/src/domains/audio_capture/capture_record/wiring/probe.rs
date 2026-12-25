//! Off-thread binary availability and authoritative daemon recording-state probe for
//! Domain 4 card `"capture-center"`.
//!
//! - **Owns**: [`wire_availability_probe`] querying `PATH` tool readiness and `niridesk-shell`
//!   `recording_active` state with local controller fallback.
//! - **Does NOT own**: Recording start/stop toggling (`recorder.rs`).
//! - **Lifecycle safety**: Runs binary checks via `spawn_blocking`, caps IPC state query at
//!   450 ms, and downgrades every captured GTK widget handle via `glib::WeakRef`.

use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{ScreenRecorderController, is_niridesk_capture_available};

use super::super::format_capture_engine_badge;
use super::super::ui_layout::CaptureRecordWidgets;
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Timeout for the initial `niridesk-shell` `GetStateSnapshot` recording-state probe.
const DAEMON_PROBE_TIMEOUT: Duration = Duration::from_millis(450);

/// Probe `niridesk-capture`/`ffmpeg` availability and initial `recording_active` state off-thread.
pub(super) fn wire_availability_probe(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    native_capture_available: bool,
    loc: UiLocale,
) {
    let rec_arc = Arc::clone(&runtime.screen_recorder);
    let sock_init = runtime.socket_path.clone();
    let ro_init = runtime.read_only_mode;
    let btn_w = w.rec_toggle_btn.downgrade();
    let inst_w = w.rec_install_btn.downgrade();
    let badge_w = w.rec_badge.downgrade();
    let cap_badge_w = w.cap_engine_badge.downgrade();
    let opts_w = w.rec_opts.downgrade();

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

            let active = if rec_ok {
                // Prefer `niridesk-shell`'s authoritative `recording_active` state so recordings
                // started via hotkey or Rail pill show accurately inside Studio immediately.
                let daemon_active = match tokio::time::timeout(
                    DAEMON_PROBE_TIMEOUT,
                    IpcClient::send_oneshot(&sock_init, DaemonRequest::GetStateSnapshot),
                )
                .await
                {
                    Ok(Ok(DaemonResponse::StateSnapshot(snap))) => Some(snap.recording_active),
                    _ => None,
                };
                match daemon_active {
                    Some(active) => active,
                    None => rec_arc.lock().await.status().active,
                }
            } else {
                false
            };
            (rec_ok, cap_ok, active)
        },
        move |(rec_ok, cap_ok, active)| {
            let (ek, et, etip) = format_capture_engine_badge(cap_ok, loc);
            if let Some(cap_badge) = cap_badge_w.upgrade() {
                set_badge_state(&cap_badge, ek, et);
                cap_badge.set_tooltip_text(Some(etip));
            }
            if !rec_ok {
                if let Some(inst) = inst_w.upgrade() {
                    inst.set_visible(true);
                }
                if let Some(btn) = btn_w.upgrade() {
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(
                        loc,
                        "缺少 niridesk-capture 或 ffmpeg，无法启动硬件录屏",
                        "niridesk-capture or ffmpeg is missing; cannot start recording",
                    )));
                }
                if let Some(badge) = badge_w.upgrade() {
                    set_badge_state(
                        &badge,
                        BadgeKind::Warn,
                        tr(loc, "缺少依赖", "Missing dependency"),
                    );
                    badge.set_tooltip_text(Some(tr(
                        loc,
                        "请确保 niridesk-capture 与 ffmpeg 可用",
                        "Ensure both niridesk-capture and ffmpeg are available",
                    )));
                }
                return;
            }
            if let Some(inst) = inst_w.upgrade() {
                inst.set_visible(false);
            }
            if let Some(btn) = btn_w.upgrade() {
                btn.set_sensitive(!ro_init);
                if active {
                    btn.remove_css_class("nd-action-primary");
                    btn.add_css_class("nd-action-danger");
                    btn.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                }
            }
            if let Some(badge) = badge_w.upgrade() {
                if active {
                    set_badge_state(&badge, BadgeKind::Err, tr(loc, "● 录制中", "● REC"));
                } else {
                    set_badge_state(
                        &badge,
                        BadgeKind::Ok,
                        tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                    );
                    badge.set_tooltip_text(None);
                }
            }
            if active
                && let Some(opts) = opts_w.upgrade()
            {
                opts.set_sensitive(false);
            }
        },
    );
}
