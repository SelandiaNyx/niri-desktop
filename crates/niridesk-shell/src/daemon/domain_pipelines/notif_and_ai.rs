//! Notification drawer/D-Bus action handlers and AI Assistant Drawer streaming pipeline.
//!
//! - **What this file owns**: [`handle_notification_ui_event`], `format_ai_system_diagnostics`,
//!   and [`handle_ai_ui_event`].
//! - **Explicitly does NOT own**: Notification ingestion (`ingestion.rs`) or HTTP/SSE client transport.
//! - **Concurrency invariant**: `active_ai_request_id` drops late `AiStreamStarted`/`AiStreamChunk`
//!   events after cancel or conversation switch.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_sys::{AiSessionManager, AiStreamEvent, AiWorkspaceConfig};

use super::super::ShellCoordinator;
use super::super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::super::theme_engine::schedule_deferred_theme_housekeeping;
use crate::notifications_dbus::OutboundNotificationSignal;
use crate::state::{BackendCommand, ShellModel, UiEvent};

fn sync_notification_unread_and_drawer(guard: &mut ShellCoordinator) {
    guard.model.snapshot.unread_notifications =
        guard.model.store.unread_notification_count().unwrap_or(0);
    guard.rail.sync_notification_badge_only(&guard.model);
    guard.sync_stage_rail_if_changed();
    guard.notif_drawer_dirty = true;
    if guard.is_surface_key_open("niridesk-notifications") {
        guard.notif_drawer_dirty = false;
        guard.notif_drawer.sync_from_model(&guard.model);
    }
}

/// Handle interactive and D-Bus-driven notification drawer/toast lifecycle events.
pub(in crate::daemon) fn handle_notification_ui_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::DismissNotification {
            db_id,
            external_id,
            reason,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.delete_notification(db_id);
            }
            if let Some(ext_id) = external_id {
                if db_id >= 0 {
                    guard.model.ext_id_to_db_id.remove(&ext_id);
                    guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                }
                guard.toast.remove_by_external_id(ext_id);
                if guard.model.active_dbus_ext_ids.remove(&ext_id) {
                    let _ = guard
                        .backend
                        .notif_sig_tx
                        .send(OutboundNotificationSignal::Closed { id: ext_id, reason });
                }
            }
            sync_notification_unread_and_drawer(&mut guard);
        }
        UiEvent::InvokeNotificationAction {
            db_id,
            external_id,
            action_key,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.mark_notification_read(db_id);
            }
            if let Some(ext_id) = external_id {
                guard.toast.remove_by_external_id(ext_id);
                let _ = guard.backend.notif_sig_tx.send(
                    OutboundNotificationSignal::ActionInvoked {
                        id: ext_id,
                        action_key,
                    },
                );
            }
            sync_notification_unread_and_drawer(&mut guard);
        }
        UiEvent::MarkNotificationRead(db_id) => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.mark_notification_read(db_id);
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_surface_key_open("niridesk-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::MarkAllNotificationsRead => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.mark_all_notifications_read();
            guard.model.snapshot.unread_notifications = 0;
            guard.rail.sync_notification_badge_only(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_surface_key_open("niridesk-notifications") {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::ClearAllNotifications => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.model.store.clear_notifications();
                guard.model.snapshot.unread_notifications = 0;
                guard.model.ext_id_to_db_id.clear();
                guard.model.sync_tag_to_ext_id.clear();
                let remaining_ext_ids: Vec<u32> =
                    guard.model.active_dbus_ext_ids.drain().collect();
                for ext_id in remaining_ext_ids {
                    let _ = guard.backend.notif_sig_tx.send(
                        OutboundNotificationSignal::Closed {
                            id: ext_id,
                            reason:
                                crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                        },
                    );
                }
                guard.toast.clear_all();
                guard.rail.sync_notification_badge_only(&guard.model);
                guard.sync_stage_rail_if_changed();
                if guard.is_surface_key_open("niridesk-notifications") {
                    guard.notif_drawer_dirty = false;
                    guard.notif_drawer.sync_from_model(&guard.model);
                } else {
                    guard.notif_drawer.clear_cached_cards();
                    guard.notif_drawer_dirty = true;
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::DbusNotificationArrived { notif, assigned_id } => {
            rc_coord
                .borrow_mut()
                .ingest_notification(*notif, assigned_id, true);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::DbusNotificationCloseRequested(ext_id) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(db_id) = guard.model.ext_id_to_db_id.remove(&ext_id) {
                    let _ = guard.model.store.delete_notification(db_id);
                }
                guard.model.active_dbus_ext_ids.remove(&ext_id);
                guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                guard.toast.remove_by_external_id(ext_id);
                guard.model.snapshot.unread_notifications =
                    guard.model.store.unread_notification_count().unwrap_or(0);
                guard.rail.sync_notification_badge_only(&guard.model);
                guard.stage_rail_dirty = true;
                guard.notif_drawer_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        _ => {
            tracing::error!(
                "unexpected non-notification UiEvent routed to handle_notification_ui_event"
            );
        }
    }
}

fn format_ai_system_diagnostics(model: &ShellModel) -> String {
    let mut out = String::from("[NiriDesk System Diagnostics]\n");
    out.push_str(&format!(
        "Theme: {} (dark={}, edge={})\n",
        model.snapshot.active_theme_preset,
        model.snapshot.dark_mode,
        model.snapshot.rail_edge.as_slug()
    ));
    out.push_str(&format!(
        "PerfMode: {} (auto={}), Volume: {}% (muted={}), RunningWindows: {}, TrayItems: {}\n",
        model.snapshot.perf_mode.as_slug(),
        model.snapshot.perf_auto,
        model.snapshot.audio_volume_percent,
        model.snapshot.audio_muted,
        model.snapshot.running_window_count,
        model.snapshot.tray_item_count,
    ));
    if let Some(ref app_id) = model.snapshot.focused_app_id {
        out.push_str(&format!(
            "FocusedWindow: {} ({})\n",
            app_id,
            model.snapshot.focused_title.as_deref().unwrap_or("")
        ));
    }
    if let Some(ref tele) = model.telemetry {
        out.push_str(&format!(
            "CPU: {:.1}% @ {}MHz, RAM: {:.1}%\n",
            tele.cpu.usage_percent, tele.cpu.cur_freq_mhz, tele.memory.usage_percent
        ));
        if let Some(gpu) = tele.primary_gpu() {
            out.push_str(&format!(
                "GPU ({}): {:.1}% busy, VRAM {} / {} B\n",
                gpu.info.model_name, gpu.busy_percent, gpu.vram_used_bytes, gpu.vram_total_bytes
            ));
        }
    }
    out
}

/// Handle AI Assistant Drawer conversation management, prompt enrichment, and streaming tokens.
pub(in crate::daemon) fn handle_ai_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::AiNewConversation => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
            let loc = guard.model.locale();
            if let Some(profile) = guard.model.ai_workspace.active_profile_entry() {
                let mgr = AiSessionManager::new(&guard.model.store);
                if let Ok(conv) =
                    mgr.create_conversation(profile, tr(loc, "新对话", "New Chat"))
                {
                    guard.ai_drawer.set_active_conversation_id(Some(conv.id));
                }
            }
            guard.ai_drawer.sync_from_model(&guard.model);
            guard.ai_drawer.grab_initial_focus();
        }
        UiEvent::AiSelectConversation(cid) => {
            let guard = rc_coord.borrow();
            guard.ai_drawer.set_active_conversation_id(Some(cid));
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiDeleteConversation(cid) => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
            let mgr = AiSessionManager::new(&guard.model.store);
            let _ = mgr.delete_conversation(&cid);
            guard.ai_drawer.set_active_conversation_id(None);
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiCancelStream => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
        }
        UiEvent::AiSaveWorkspaceConfig(ws) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.ai_workspace = *ws;
            if !guard.model.ephemeral {
                let _ = guard
                    .model
                    .ai_workspace
                    .save_to(&AiWorkspaceConfig::default_path());
            }
            guard
                .ai_drawer
                .populate_config_entries_from_workspace(&guard.model);
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiSubmitPrompt {
            prompt,
            attach_clipboard,
            attach_diagnostics,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let Some(profile) = guard.model.ai_workspace.active_profile_entry().cloned() else {
                return;
            };
            let mut full_prompt = String::new();
            if attach_clipboard
                && let Ok(rows) = guard.model.store.recent_clipboard_summaries(1)
                && let Some(top) = rows.first()
                && !top.mime_type.starts_with("image/")
                && let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(top.id)
            {
                let clip_str = String::from_utf8_lossy(&payload[..payload.len().min(8192)]);
                if !clip_str.trim().is_empty() {
                    full_prompt.push_str("[Clipboard Context]\n```\n");
                    full_prompt.push_str(clip_str.trim());
                    full_prompt.push_str("\n```\n\n");
                }
            }
            if attach_diagnostics {
                full_prompt.push_str(&format_ai_system_diagnostics(&guard.model));
                full_prompt.push('\n');
            }
            full_prompt.push_str(&prompt);

            let mgr = AiSessionManager::new(&guard.model.store);
            let conv_row = if let Some(cid) = guard.ai_drawer.active_conversation_id()
                && let Ok(existing) = mgr.list_conversations(None, 500)
                && let Some(found) = existing.into_iter().find(|c| c.id == cid)
            {
                found
            } else {
                let title_snippet: String = prompt.chars().take(28).collect();
                let Ok(created) = mgr.create_conversation(&profile, &title_snippet) else {
                    return;
                };
                guard
                    .ai_drawer
                    .set_active_conversation_id(Some(created.id.clone()));
                created
            };

            let _ = mgr.record_user_prompt(&conv_row.id, &full_prompt);
            let fallback_sys = tr(
                guard.model.locale(),
                "你是 NiriDesk 空间桌面的原生系统与开发 AI 助手，回答简洁准确。",
                "You are the native system and coding AI assistant of NiriDesk on Arch Linux. Be concise and accurate.",
            );
            let Ok(messages) = mgr.build_context_messages(&conv_row, fallback_sys) else {
                return;
            };

            let req_id = guard.next_ai_request_id;
            guard.next_ai_request_id = guard.next_ai_request_id.wrapping_add(1).max(1);
            guard.active_ai_request_id = Some(req_id);
            guard.ai_drawer.set_connecting(true);
            guard.ai_drawer.sync_from_model(&guard.model);

            guard.backend.send(BackendCommand::StartAiStream {
                request_id: req_id,
                conversation_id: conv_row.id,
                settings: Box::new(profile.settings),
                messages,
            });
        }
        UiEvent::AiStreamStarted {
            request_id,
            conversation_id,
            cancel_handle,
        } => {
            let guard = rc_coord.borrow();
            if guard.active_ai_request_id == Some(request_id) {
                guard
                    .ai_drawer
                    .begin_stream_ui(conversation_id, cancel_handle, &guard.model);
            } else {
                cancel_handle.cancel();
            }
        }
        UiEvent::AiStreamChunk {
            request_id,
            conversation_id,
            event,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if guard.active_ai_request_id != Some(request_id) {
                return;
            }
            match event {
                AiStreamEvent::Delta(d) => {
                    guard.ai_drawer.append_stream_delta(false, &d, &guard.model);
                }
                AiStreamEvent::ReasoningDelta(rd) => {
                    guard
                        .ai_drawer
                        .append_stream_delta(true, &rd, &guard.model);
                }
                AiStreamEvent::Done { full_text } => {
                    guard.active_ai_request_id = None;
                    if !full_text.trim().is_empty() {
                        let mgr = AiSessionManager::new(&guard.model.store);
                        let _ = mgr.record_assistant_reply(&conversation_id, &full_text);
                    }
                    guard.ai_drawer.finish_stream_ui(None, &guard.model);
                }
                AiStreamEvent::Error(err_msg) => {
                    guard.active_ai_request_id = None;
                    guard
                        .ai_drawer
                        .finish_stream_ui(Some(err_msg), &guard.model);
                }
            }
        }
        UiEvent::AiStartStream {
            conversation_id,
            settings,
            messages,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let req_id = guard.next_ai_request_id;
            guard.next_ai_request_id = guard.next_ai_request_id.wrapping_add(1).max(1);
            guard.active_ai_request_id = Some(req_id);
            guard.backend.send(BackendCommand::StartAiStream {
                request_id: req_id,
                conversation_id,
                settings,
                messages,
            });
        }
        _ => {
            tracing::error!("unexpected non-AI UiEvent routed to handle_ai_ui_event");
        }
    }
}
