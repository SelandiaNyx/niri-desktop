//! Hardware recording toggle wiring for Domain 4 card `"capture-center"`.
//!
//! - **Owns**: [`wire_recording_toggle`] persisting `screen-recorder.json` off-thread, delegating
//!   toggle requests to `niridesk-shell` (single authoritative recorder owner) with local offline
//!   fallback, and updating button/badge/status UI state.
//! - **Does NOT own**: Availability probing (`probe.rs`), screenshot actions (`screenshots.rs`),
//!   or Bidi error sanitization (`sanitize.rs`).
//! - **Lifecycle safety**: All captured GTK widget handles are downgraded via `glib::WeakRef` to
//!   prevent strong self-capture cycles across click and async completion closures.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{
    ScreenRecorderConfig, ScreenRecorderController, ScreenRecorderStatus, ScreenRecordingResult,
};

use super::super::ui_layout::CaptureRecordWidgets;
use super::sanitize::{
    format_daemon_timeout_error, format_recorder_error, format_recording_started_status,
    format_unexpected_daemon_reply, sanitize_path_display,
};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

const DAEMON_TOGGLE_TIMEOUT: Duration = Duration::from_millis(800);
const DAEMON_SETTLE_DELAY: Duration = Duration::from_millis(120);
const DAEMON_VERIFY_TIMEOUT: Duration = Duration::from_millis(500);

enum RecorderToggleOutcome {
    Started(ScreenRecorderStatus),
    StoppedLocal(ScreenRecordingResult),
    StoppedDaemon,
}

async fn toggle_recording_async(
    socket_path: PathBuf,
    rec_arc: Arc<tokio::sync::Mutex<ScreenRecorderController>>,
    snap_cfg: ScreenRecorderConfig,
    loc: UiLocale,
) -> Result<RecorderToggleOutcome, String> {
    // Always persist the selected recording config (`screen-recorder.json`) first so
    // `niridesk-shell` (single authoritative recorder owner) and `Mod+Shift+R` use the exact
    // FPS/codec/target/audio settings chosen in Studio.
    let save_cfg = snap_cfg.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || save_cfg.save_default())
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()))
    {
        tracing::warn!(%err, "failed saving screen-recorder.json");
    }

    // Prefer delegating to `niridesk-shell` when online so Studio, `Mod+Shift+R`, and the Rail
    // `● REC` pill share ONE `niridesk-capture record` process (zero duplicate encoder contention
    // or split-brain toggle inversion).
    let daemon_res = tokio::time::timeout(
        DAEMON_TOGGLE_TIMEOUT,
        IpcClient::send_oneshot(&socket_path, DaemonRequest::ScreenRecordToggle),
    )
    .await;
    if let Ok(Ok(DaemonResponse::Ack { .. })) = daemon_res {
        // Brief settle so `ScreenRecorderState::toggle` updates `recording_active`.
        tokio::time::sleep(DAEMON_SETTLE_DELAY).await;
        let now_active = match tokio::time::timeout(
            DAEMON_VERIFY_TIMEOUT,
            IpcClient::send_oneshot(&socket_path, DaemonRequest::GetStateSnapshot),
        )
        .await
        {
            Ok(Ok(DaemonResponse::StateSnapshot(snap))) => snap.recording_active,
            Ok(Ok(other)) => {
                return Err(format_unexpected_daemon_reply(&format!("{other:?}"), loc));
            }
            Ok(Err(err)) => return Err(err.to_string()),
            Err(_) => return Err(format_daemon_timeout_error(loc).to_string()),
        };
        if now_active {
            return Ok(RecorderToggleOutcome::Started(ScreenRecorderStatus {
                installed: true,
                active: true,
                pid: None,
                elapsed_ms: 0,
                fps: snap_cfg.fps.as_u32(),
                output_path: Some(snap_cfg.output_dir.clone()),
            }));
        }
        return Ok(RecorderToggleOutcome::StoppedDaemon);
    }

    // Fallback to local Studio-owned recorder ONLY when `niridesk-shell` is offline.
    let mut guard = rec_arc.lock().await;
    if guard.status().active {
        match guard.stop().await {
            Ok(Some(done)) => Ok(RecorderToggleOutcome::StoppedLocal(done)),
            Ok(None) => Ok(RecorderToggleOutcome::StoppedDaemon),
            Err(err) => Err(err.to_string()),
        }
    } else {
        guard
            .start(&snap_cfg)
            .map(RecorderToggleOutcome::Started)
            .map_err(|err| err.to_string())
    }
}

/// Wire the hardware recording start/stop button with weak widget references.
pub(super) fn wire_recording_toggle(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    last_capture_dir: Rc<RefCell<PathBuf>>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let cfg = Rc::clone(&w.rec_cfg);
    let badge_w = w.rec_badge.downgrade();
    let opts_w = w.rec_opts.downgrade();
    let st_lbl_w = w.cap_status_lbl.downgrade();
    let coord_c = coord.clone();

    w.rec_toggle_btn.connect_clicked(move |btn| {
        if rt.read_only_mode {
            return;
        }
        btn.set_sensitive(false);
        let rec_arc = Arc::clone(&rt.screen_recorder);
        let snap_cfg = cfg.borrow().clone();
        let btn_done_w = btn.downgrade();
        let badge_done_w = badge_w.clone();
        let opts_done_w = opts_w.clone();
        let st_done_w = st_lbl_w.clone();
        let coord_done = coord_c.clone();
        let dir_done = Rc::clone(&last_capture_dir);
        let socket_path = rt.socket_path.clone();

        coord_c.spawn_scoped(
            &rt,
            toggle_recording_async(socket_path, rec_arc, snap_cfg, loc),
            move |res| {
                if let Some(btn_done) = btn_done_w.upgrade() {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(RecorderToggleOutcome::Started(_)) => {
                            btn_done.remove_css_class("nd-action-primary");
                            btn_done.add_css_class("nd-action-danger");
                            btn_done.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                        }
                        Ok(RecorderToggleOutcome::StoppedLocal(_))
                        | Ok(RecorderToggleOutcome::StoppedDaemon)
                        | Err(_) => {
                            btn_done.remove_css_class("nd-action-danger");
                            btn_done.add_css_class("nd-action-primary");
                            btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
                        }
                    }
                }
                match res {
                    Ok(RecorderToggleOutcome::Started(status)) => {
                        if let Some(badge_done) = badge_done_w.upgrade() {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "● 录制中", "● REC"),
                            );
                        }
                        if let Some(opts_done) = opts_done_w.upgrade() {
                            opts_done.set_sensitive(false);
                        }
                        if let Some(st_done) = st_done_w.upgrade() {
                            let started_msg = format_recording_started_status(status.fps, loc);
                            st_done.remove_css_class("nd-user-content");
                            st_done.set_text(&started_msg);
                            st_done.set_tooltip_text(None);
                        }
                    }
                    Ok(RecorderToggleOutcome::StoppedLocal(done)) => {
                        if let Some(badge_done) = badge_done_w.upgrade() {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "录屏已保存", "Recording Saved"),
                            );
                        }
                        if let Some(opts_done) = opts_done_w.upgrade() {
                            opts_done.set_sensitive(true);
                        }
                        if let Some(parent) = done.output_path.parent() {
                            *dir_done.borrow_mut() = parent.to_path_buf();
                        }
                        let safe_path = sanitize_path_display(&done.output_path.display().to_string());
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.add_css_class("nd-user-content");
                            st_done.set_text(&safe_path);
                            st_done.set_tooltip_text(Some(&safe_path));
                        }
                        coord_done.toast(tr(loc, "录屏文件已保存。", "Screen recording saved."));
                    }
                    Ok(RecorderToggleOutcome::StoppedDaemon) => {
                        if let Some(opts_done) = opts_done_w.upgrade() {
                            opts_done.set_sensitive(true);
                        }
                        if let Some(badge_done) = badge_done_w.upgrade() {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                            );
                        }
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.remove_css_class("nd-user-content");
                            st_done.set_text(tr(
                                loc,
                                "录屏已停止并由桌面守护进程保存。",
                                "Screen recording stopped and saved by shell daemon.",
                            ));
                            st_done.set_tooltip_text(None);
                        }
                    }
                    Err(err) => {
                        if let Some(opts_done) = opts_done_w.upgrade() {
                            opts_done.set_sensitive(true);
                        }
                        let msg = format_recorder_error(&err, loc);
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.remove_css_class("nd-user-content");
                            st_done.set_text(&msg);
                            st_done.set_tooltip_text(Some(&msg));
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}
