//! MPRIS media controls, screen recording/OCR/color-pick outcomes, desktop app launching, and
//! Omni-Ray clipboard persistence/copy `UiEvent` handlers.
//!
//! - **What this file owns**: [`handle_media_or_capture_event`] and [`handle_app_or_clipboard_event`].
//! - **Explicitly does NOT own**: Clipboard ingestion (`ingestion.rs`) or notifications/AI (`notif_and_ai.rs`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::launch_desktop_app;

use super::super::ShellCoordinator;
use super::super::theme_engine::schedule_deferred_theme_housekeeping;
use crate::state::{BackendCommand, OmniMode, UiEvent, now_epoch_ms};
use crate::surfaces::toast::ToastItem;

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
                guard.present_osd(&OsdPayload::Custom {
                    icon: "dialog-error-symbolic".to_string(),
                    label: err_msg,
                    progress: None,
                });
            } else if let Some(res) = finished {
                let path_disp = res.output_path.display();
                let label = match loc {
                    UiLocale::ZhCn => format!("录屏已保存：{path_disp}"),
                    UiLocale::EnUs => format!("Recording saved: {path_disp}"),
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
                        let bytes = outcome.text.as_bytes().to_vec();
                        guard.ingest_clipboard_bytes(
                            "text/plain;charset=utf-8".to_string(),
                            bytes.clone(),
                        );
                        guard.backend.send(BackendCommand::PublishClipboard {
                            mime_type: "text/plain;charset=utf-8".to_string(),
                            bytes,
                            auto_paste_for_app: None,
                        });
                        let char_cnt = outcome.text.chars().count();
                        let summary = match loc {
                            UiLocale::ZhCn => {
                                format!("OCR 识字完成（共 {char_cnt} 字，已复制）")
                            }
                            UiLocale::EnUs => format!("OCR copied ({char_cnt} chars)"),
                        };
                        guard.present_osd(&OsdPayload::Custom {
                            icon: "edit-copy-symbolic".to_string(),
                            label: summary.clone(),
                            progress: None,
                        });
                        if !guard.model.snapshot.dnd_enabled {
                            let ext_id = guard.model.next_notif_external_id;
                            guard.model.next_notif_external_id =
                                guard.model.next_notif_external_id.wrapping_add(1).max(1);
                            guard.toast.push_toast(ToastItem {
                                db_id: -1,
                                external_id: ext_id,
                                app_name: "OCR".to_string(),
                                summary,
                                body: outcome.text.chars().take(120).collect(),
                                urgency: 1,
                                actions: Vec::new(),
                                remaining_ms: 4500,
                                sticky_critical: false,
                            });
                        }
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
                    if !guard.model.ephemeral {
                        let json_path = niridesk_sys::default_color_swatches_json_path();
                        let _ = niridesk_sys::record_picked_color_swatch(
                            &guard.model.store,
                            Some(&json_path),
                            r,
                            g,
                            b,
                            255,
                        );
                    }
                    let bytes = hex.as_bytes().to_vec();
                    guard.ingest_clipboard_bytes(
                        "text/plain;charset=utf-8".to_string(),
                        bytes.clone(),
                    );
                    guard.backend.send(BackendCommand::PublishClipboard {
                        mime_type: "text/plain;charset=utf-8".to_string(),
                        bytes,
                        auto_paste_for_app: None,
                    });
                    let label = match loc {
                        UiLocale::ZhCn => format!("已复制 {hex}（RGB {r}, {g}, {b}）"),
                        UiLocale::EnUs => format!("Copied {hex} (RGB {r}, {g}, {b})"),
                    };
                    guard.present_osd(&OsdPayload::Custom {
                        icon: format!("color-swatch:{hex}"),
                        label,
                        progress: None,
                    });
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

fn refresh_omniray_clipboard_if_open(guard: &mut ShellCoordinator) {
    guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
    if guard.is_surface_key_open("niridesk-omniray")
        && guard.omniray.current_mode() == OmniMode::Clipboard
    {
        guard.omniray.refresh_results(&guard.model);
    }
}

/// Handle desktop app launching and Omni-Ray clipboard persistence/copy actions.
pub(in crate::daemon) fn handle_app_or_clipboard_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::LaunchDesktopApp { app, gpu_mode } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                // Pass `gpu_mode` directly (`GpuLaunchMode::Auto` unless user explicitly forced
                // dGPU via Shift+Enter): `launch_desktop_app` freshly reads `gpu_app_prefs.json`,
                // `cpu_affinity_prefs.json`, and `app_launch_profiles.json` from disk so Studio
                // changes (including dGPU -> Auto downgrades) take effect immediately without restart.
                if launch_desktop_app(&app, gpu_mode).is_ok() {
                    let _ = guard
                        .model
                        .store
                        .record_app_launch(&app.desktop_id, now_epoch_ms());
                }
            }
            drop(guard);
            let mut mguard = rc_coord.borrow_mut();
            mguard.model.omni_data_gen = mguard.model.omni_data_gen.wrapping_add(1);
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
            let guard = rc_coord.borrow();
            let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(row_id) else {
                return;
            };
            let paste_target = auto_paste.then(|| guard.model.snapshot.focused_app_id.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type,
                bytes: payload,
                auto_paste_for_app: paste_target,
            });
        }
        UiEvent::LoadClipboardPreview(row_id) => {
            let guard = rc_coord.borrow();
            if !guard.is_omniray_open() {
                return;
            }
            if let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(row_id) {
                guard
                    .omniray
                    .apply_loaded_clipboard_preview(row_id, &payload, &guard.model);
            }
        }
        UiEvent::TogglePinClipboard { row_id, pinned } => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.set_clipboard_pinned(row_id, pinned);
            refresh_omniray_clipboard_if_open(&mut guard);
        }
        UiEvent::DeleteClipboardRow(row_id) => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.delete_clipboard_entry(row_id);
            refresh_omniray_clipboard_if_open(&mut guard);
        }
        UiEvent::ClearClipboardHistory => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.model.store.clear_unpinned_clipboard();
                guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
                guard.backend.send(BackendCommand::ClearWaylandClipboard);
                guard.omniray_clip_dirty = false;
                guard.omniray.clear_transient_caches();
                if guard.is_surface_key_open("niridesk-omniray")
                    && guard.omniray.current_mode() == OmniMode::Clipboard
                {
                    guard.omniray.refresh_results(&guard.model);
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::CopyTextAndClose { text, label } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            let mut guard = rc_coord.borrow_mut();
            let bytes = text.into_bytes();
            guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_string(), bytes.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes,
                auto_paste_for_app: None,
            });
            guard.present_osd(&OsdPayload::Custom {
                icon: "edit-copy-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::CopyPlainText { text, toast_label } => {
            let mut guard = rc_coord.borrow_mut();
            let bytes = text.into_bytes();
            guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_string(), bytes.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes,
                auto_paste_for_app: None,
            });
            if let Some(label) = toast_label {
                guard.present_osd(&OsdPayload::Custom {
                    icon: "edit-copy-symbolic".to_string(),
                    label,
                    progress: None,
                });
            }
        }
        _ => {
            tracing::error!(
                "unexpected non-app/clipboard UiEvent routed to handle_app_or_clipboard_event"
            );
        }
    }
}
