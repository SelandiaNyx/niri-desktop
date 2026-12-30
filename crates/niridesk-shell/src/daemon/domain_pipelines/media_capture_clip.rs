//! MPRIS media controls, screen recording/OCR/color-pick outcomes, desktop app launching, and
//! Omni-Ray clipboard persistence/copy `UiEvent` handlers.
//!
//! - **What this file owns**: [`handle_media_or_capture_event`] and [`handle_app_or_clipboard_event`].
//! - **Explicitly does NOT own**: Clipboard ingestion (`ingestion.rs`) or notifications/AI (`notifications.rs`, `assistant.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, ShellSurface, SurfaceAction, UiLocale};

use super::super::ShellCoordinator;
use super::super::theme_engine::schedule_deferred_theme_housekeeping;
use crate::state::{BackendCommand, UiEvent};

/// Handle MPRIS playback forwarding, hardware screen recording state, and OCR capture outcomes.
pub(in crate::daemon) fn handle_media_or_capture_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::MediaControl(cmd) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::MediaControl(cmd));
        }
        UiEvent::ToggleScreenRecord => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ToggleScreenRecord);
        }
        UiEvent::TriggerOcrCapture => {
            let guard = rc_coord.borrow();
            let pref = if guard.model.locale().is_zh() {
                Some("chi_sim+eng".to_string())
            } else {
                Some("eng".to_string())
            };
            let delay_ms = if guard.omniray.window.is_visible() {
                160
            } else {
                0
            };
            guard.backend.send(BackendCommand::RunScreenOcr {
                preferred_lang: pref,
                delay_ms,
            });
        }
        UiEvent::TriggerColorPick => {
            let guard = rc_coord.borrow();
            let delay_ms = if guard.omniray.window.is_visible() {
                160
            } else {
                0
            };
            guard
                .backend
                .send(BackendCommand::RunColorPick { delay_ms });
        }
        UiEvent::ScreenRecordingChanged {
            active,
            elapsed_ms,
            finished,
            error,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let was_active = guard.model.snapshot.recording_active;
            guard.model.snapshot.recording_active = active;
            guard.model.recording_elapsed_ms = elapsed_ms;
            guard.rail.sync_recording_pill(&guard.model);
            guard.sync_stage_rail_if_changed();
            let loc = guard.model.locale();

            if let Some(err_msg) = error {
                let label = match err_msg.as_str() {
                    "recording_settings" => tr(loc, "录屏设置已更改或不可用，请重新检查。", "Recording settings changed or are unavailable. Check them again."),
                    "recording_start_failed" => tr(loc, "录屏未能启动，请检查录制来源和保存位置。", "Recording could not start. Check the source and save location."),
                    "recording_cancelled" => tr(loc, "已取消录屏。", "Recording cancelled."),
                    _ => tr(loc, "录屏已结束，无法确认文件已保存。", "Recording ended. The save could not be verified."),
                };
                guard.present_osd(&OsdPayload::Custom {
                    icon: "dialog-error-symbolic".to_string(),
                    label: label.into(),
                    progress: None,
                });
            } else if let Some(res) = finished {
                let label = if res.file_size_bytes == 0 || guard.model.ephemeral {
                    tr(loc, "已结束模拟录屏。", "Recording simulation ended.").into()
                } else {
                    let path = res.output_path.display();
                    format!("{} {path}", tr(loc, "录屏已保存到", "Recording saved to"))
                };
                guard.present_osd(&OsdPayload::Custom {
                    icon: "media-record-symbolic".to_string(),
                    label,
                    progress: None,
                });
            } else if active && !was_active {
                guard.present_osd(&OsdPayload::Custom {
                    icon: "media-record-symbolic".to_string(),
                    label: tr(loc, "硬件屏幕录制已开始", "Screen Recording Started")
                        .to_string(),
                    progress: None,
                });
            }
        }
        UiEvent::OcrCaptureFinished(res) => {
            let mut guard = rc_coord.borrow_mut();
            let loc = guard.model.locale();
            match res {
                Ok(outcome) => {
                    if outcome.text.trim().is_empty() {
                        guard.present_osd(&OsdPayload::Custom {
                            icon: "edit-find-symbolic".to_string(),
                            label: tr(loc, "选区内未识别到文字", "No text detected in region")
                                .to_string(),
                            progress: None,
                        });
                    } else {
                        let char_cnt = outcome.text.chars().count();
                        let summary = match loc {
                            UiLocale::ZhCn => {
                                format!("OCR 识字完成（共 {char_cnt} 字，已复制）")
                            }
                            UiLocale::EnUs => format!("OCR copied ({char_cnt} chars)"),
                        };
                        // A lock-screen or shared-display toast must never
                        // expose text extracted from the selected screen area.
                        guard.publish_text(outcome.text, Some(OsdPayload::Custom {
                            icon: "edit-copy-symbolic".to_string(),
                            label: summary,
                            progress: None,
                        }));
                    }
                }
                Err(err) => {
                    if !err.contains("cancelled") {
                        guard.present_osd(&OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: err,
                            progress: None,
                        });
                    }
                }
            }
        }
        UiEvent::ColorPickFinished(res) => {
            let mut guard = rc_coord.borrow_mut();
            let loc = guard.model.locale();
            match res {
                Ok(Some((r, g, b))) => {
                    let hex = format!("#{:02X}{:02X}{:02X}", r, g, b);
                    if !guard.record_swatch(r, g, b) {
                        tracing::warn!("color swatch queue unavailable");
                    }
                    let label = match loc {
                        UiLocale::ZhCn => format!("已复制 {hex}（RGB {r}, {g}, {b}）"),
                        UiLocale::EnUs => format!("Copied {hex} (RGB {r}, {g}, {b})"),
                    };
                    let icon = format!("color-swatch:{hex}");
                    guard.publish_text(hex, Some(OsdPayload::Custom { icon, label, progress: None }));
                }
                Ok(None) => {}
                Err(err) => {
                    if !err.contains("cancelled") {
                        guard.present_osd(&OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: err,
                            progress: None,
                        });
                    }
                }
            }
        }
        _ => {
            tracing::error!(
                "unexpected non-media/capture UiEvent routed to handle_media_or_capture_event"
            );
        }
    }
}

/// Handle desktop app launching and Omni-Ray clipboard persistence/copy actions.
pub(in crate::daemon) fn handle_app_or_clipboard_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::LaunchDesktopApp { app, gpu_mode } => {
            super::launcher::launch(rc_coord, *app, gpu_mode);
        }
        UiEvent::ActivateClipboardRow {
            row_id,
            mime_type,
            auto_paste,
        } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Clipboard,
                SurfaceAction::Close,
                false,
            );
            rc_coord.borrow().activate_clip(row_id, mime_type, auto_paste);
        }
        UiEvent::LoadClipboardPreview(id) => rc_coord.borrow().load_clip_preview(id),
        UiEvent::ExpandSnippet { key, template } => ShellCoordinator::expand_snippet(rc_coord, key, template),
        UiEvent::EditSnippet(cmd) => {
            let guard = rc_coord.borrow();
            guard.omniray.edit_snippet(&guard.model, cmd);
        }
        UiEvent::TogglePinClipboard { row_id, pinned } => {
            rc_coord.borrow().change_clips(move |db| db.set_clipboard_pinned(row_id, pinned));
        }
        UiEvent::DeleteClipboardRow(id) => {
            rc_coord.borrow().change_clips(move |db| db.delete_clipboard_entry(id));
        }
        UiEvent::ClearClipboardHistory => {
            if rc_coord.borrow_mut().clear_clipboard() {
                schedule_deferred_theme_housekeeping(rc_coord);
            }
        }
        UiEvent::CopyTextAndClose { text, label } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            rc_coord.borrow_mut().publish_text(text, Some(OsdPayload::Custom {
                icon: "edit-copy-symbolic".to_string(),
                label,
                progress: None,
            }));
        }
        UiEvent::CopyPlainText { text, toast_label } => {
            rc_coord.borrow_mut().publish_text(text, toast_label.map(|label| OsdPayload::Custom {
                icon: "edit-copy-symbolic".to_string(),
                label,
                progress: None,
            }));
        }
        _ => {
            tracing::error!(
                "unexpected non-app/clipboard UiEvent routed to handle_app_or_clipboard_event"
            );
        }
    }
}
