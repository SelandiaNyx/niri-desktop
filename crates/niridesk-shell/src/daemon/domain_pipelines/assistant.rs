//! Assistant session orchestration for the GTK thread. SQLite, profile persistence
//! and prompt history assembly are queued. Every response must still match the
//! chosen conversation, destination and request before it can start HTTP or update UI.
//! Clipboard text arrives only as part of the user's visible draft.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_sys::{AiError, AiSessionManager, AiStreamEvent, AiWorkspaceConfig};

use crate::daemon::ShellCoordinator;
use crate::state::storage::ChatPage;
use crate::state::{BackendCommand, ShellModel, UiEvent, WorkspaceEdit};
use crate::surfaces::ai_drawer::{CfgFeedback, ReplyFailure};

const CHAT_COST: usize = 6 * 1024 * 1024;

enum Selection {
    New,
    Open(Option<String>, Option<i64>),
    Delete(String),
}

impl ShellCoordinator {
    pub(in crate::daemon) fn load_chat_on_open(&mut self) {
        if !self.model.store.chat.loaded && !self.model.store.chat_pending {
            self.select_chat(Selection::Open(None, None));
        }
    }

    fn cancel_request(&mut self) {
        self.active_ai_request_id = None;
        let _ = self.ai_drawer.cancel_active_stream(&self.model);
    }

    fn select_chat(&mut self, selection: Selection) {
        self.cancel_request();
        self.ai_drawer.reset_chat_context();
        let profile = self.model.ai_workspace.active_profile_entry().cloned();
        let title = tr(self.model.locale(), "新对话", "New Chat");
        let token = self.model.store.chat_revision.advance();
        let focus = matches!(selection, Selection::New);
        self.model.store.chat_pending = self.model.store.port.submit(
            CHAT_COST,
            move |worker| {
                let db = &worker.db;
                let mgr = AiSessionManager::new(db);
                let (asked, before) = match selection {
                    Selection::New => {
                        let profile = profile
                            .as_ref()
                            .ok_or_else(|| AiError::InvalidConfig("missing profile".into()))?;
                        (Some(mgr.create_conversation(profile, title)?.id), None)
                    }
                    Selection::Open(cid, before) => (cid, before),
                    Selection::Delete(cid) => {
                        mgr.delete_conversation(&cid)?;
                        (None, None)
                    }
                };
                ChatPage::read(db, profile.as_ref(), asked.as_deref(), before)
            },
            move |coord, result| {
                let mut guard = coord.borrow_mut();
                if !guard.model.store.chat_revision.current(token) {
                    return;
                }
                guard.model.store.chat_pending = false;
                match result {
                    Ok(page) => {
                        guard
                            .ai_drawer
                            .set_active_conversation_id(page.selected.clone());
                        guard.model.store.chat = page;
                        guard.ai_drawer.sync_from_model(&guard.model);
                        if focus && guard.is_surface_key_open("niridesk-ai") {
                            guard.ai_drawer.grab_initial_focus();
                        }
                    }
                    Err(_) => {
                        guard.ai_drawer.sync_from_model(&guard.model);
                        guard.storage_warning(
                            "无法更新对话记录。",
                            "Could not update chat history.",
                        );
                    }
                }
            },
        );
        if !self.model.store.chat_pending && !self.model.ephemeral {
            self.storage_busy();
        }
    }

    fn save_workspace(&mut self, edit: WorkspaceEdit) {
        if self.model.store.workspace_pending {
            return;
        }
        if self.model.ephemeral {
            self.ai_drawer
                .complete_workspace_change(&self.model, CfgFeedback::Preview);
            return;
        }
        self.cancel_request();
        let expected = self.model.ai_workspace.clone();
        self.model.store.workspace_pending = self.model.store.port.submit(
            CHAT_COST,
            move |_| {
                let path = AiWorkspaceConfig::default_path();
                let (result, success, failure) = match edit {
                    WorkspaceEdit::Save(next) => (
                        expected.change_profile(&path, Some(&next)),
                        CfgFeedback::Saved,
                        CfgFeedback::Failed,
                    ),
                    WorkspaceEdit::Undo => (
                        expected.change_profile(&path, None),
                        CfgFeedback::Restored,
                        CfgFeedback::NoUndo,
                    ),
                    WorkspaceEdit::Reload => (
                        AiWorkspaceConfig::load_from(&path),
                        CfgFeedback::Reloaded,
                        CfgFeedback::Failed,
                    ),
                };
                result.map(|next| (next, success)).map_err(|_| failure)
            },
            |coord, updated| {
                let mut guard = coord.borrow_mut();
                guard.model.store.workspace_pending = false;
                match updated {
                    Ok((next, feedback)) => {
                        guard.model.ai_workspace = next;
                        guard
                            .ai_drawer
                            .complete_workspace_change(&guard.model, feedback);
                        let current = guard.ai_drawer.active_conversation_id();
                        guard.select_chat(Selection::Open(current, None));
                    }
                    Err(feedback) => guard
                        .ai_drawer
                        .complete_workspace_change(&guard.model, feedback),
                }
            },
        );
        if !self.model.store.workspace_pending {
            self.ai_drawer
                .complete_workspace_change(&self.model, CfgFeedback::Failed);
            self.storage_busy();
        }
    }

    fn send_prompt(&mut self, prompt: String, diagnostics: bool) {
        let loc = self.model.locale();
        let store = &self.model.store;
        if self.active_ai_request_id.is_some() {
            return;
        }
        if store.chat_pending || store.workspace_pending || self.model.ephemeral {
            self.ai_drawer.set_connecting(false);
            self.ai_drawer.restore_unsent_draft();
            if self.model.ephemeral {
                self.storage_warning(
                    "预览会话不会发送请求。",
                    "Preview sessions cannot send requests.",
                );
            } else {
                self.storage_busy();
            }
            return;
        }
        let selected = self.ai_drawer.active_conversation_id();
        if store.chat.local_only || store.chat.historical || store.chat.selected != selected {
            self.ai_drawer.set_connecting(false);
            self.ai_drawer.restore_unsent_draft();
            self.storage_warning(
                "请新建对话或返回当前接口的最新消息。",
                "Start a chat or return to the latest messages for this endpoint.",
            );
            return;
        }
        let Some(profile) = self.model.ai_workspace.active_profile_entry().cloned() else {
            self.ai_drawer.set_connecting(false);
            self.ai_drawer.restore_unsent_draft();
            return;
        };
        let full = if diagnostics {
            format!("{}\n{prompt}", format_ai_system_diagnostics(&self.model))
        } else {
            prompt
        };
        let fallback = tr(
            loc,
            "你是 NiriDesk 空间桌面的原生系统与开发 AI 助手，回答简洁准确。",
            "You are the native system and coding AI assistant of NiriDesk on Arch Linux. Be concise and accurate.",
        );
        let request_id = self.next_ai_request_id;
        self.next_ai_request_id = request_id.wrapping_add(1).max(1);
        let queued = store.port.submit(
            CHAT_COST + full.len(),
            move |worker| {
                // Never use an implicit fallback or a stale credential after an external
                // edit. The user can reload the file and verify its actual recipient.
                let on_disk = AiWorkspaceConfig::load_from(&AiWorkspaceConfig::default_path())?;
                if on_disk.active_profile_entry() != Some(&profile) {
                    return Err(AiError::InvalidConfig("recipient changed".into()));
                }
                let db = &worker.db;
                let (id, messages) = AiSessionManager::new(db).prepare_send(
                    &profile,
                    selected.as_deref(),
                    &full,
                    fallback,
                )?;
                let page = ChatPage::read(db, Some(&profile), Some(&id), None)?;
                Ok::<_, AiError>((profile, page, id, messages))
            },
            move |coord, result| {
                let mut guard = coord.borrow_mut();
                if guard.active_ai_request_id != Some(request_id) {
                    return;
                }
                if let Ok((profile, page, conversation_id, messages)) = result
                    && guard.model.ai_workspace.active_profile_entry() == Some(&profile)
                    && !page.local_only
                {
                    guard.model.store.chat = page;
                    guard
                        .ai_drawer
                        .set_active_conversation_id(Some(conversation_id.clone()));
                    let cancel = niridesk_sys::AiCancelHandle::default();
                    guard.ai_drawer.begin_stream_ui(
                        conversation_id.clone(),
                        cancel.clone(),
                        &guard.model,
                    );
                    if guard
                        .backend
                        .cmd_tx
                        .send(BackendCommand::StartAiStream {
                            cancel,
                            request_id,
                            conversation_id,
                            settings: Box::new(profile.settings),
                            messages,
                        })
                        .is_ok()
                    {
                        return;
                    }
                }
                guard.active_ai_request_id = None;
                guard.ai_drawer.restore_unsent_draft();
                guard
                    .ai_drawer
                    .finish_stream_ui(Some(ReplyFailure::Unsent), &guard.model);
            },
        );
        if !queued {
            self.ai_drawer.set_connecting(false);
            self.ai_drawer.restore_unsent_draft();
            self.storage_busy();
            return;
        }
        self.active_ai_request_id = Some(request_id);
        self.ai_drawer.set_connecting(true);
        self.ai_drawer.sync_from_model(&self.model);
    }

    fn finish_reply(&mut self, request_id: u64, id: String, reply: String) {
        if reply.trim().is_empty() {
            self.active_ai_request_id = None;
            self.ai_drawer.finish_stream_ui(None, &self.model);
            return;
        }
        let profile = self.model.ai_workspace.active_profile_entry().cloned();
        let queued = self.model.store.port.submit(
            CHAT_COST + reply.len(),
            move |worker| {
                AiSessionManager::new(&worker.db).record_assistant_reply(&id, &reply)?;
                ChatPage::read(&worker.db, profile.as_ref(), Some(&id), None)
            },
            move |coord, result| {
                let mut guard = coord.borrow_mut();
                if guard.active_ai_request_id != Some(request_id) {
                    return;
                }
                guard.active_ai_request_id = None;
                if let Ok(page) = result {
                    guard.model.store.chat = page;
                    guard.ai_drawer.finish_stream_ui(None, &guard.model);
                } else {
                    guard
                        .ai_drawer
                        .finish_stream_ui(Some(ReplyFailure::Storage), &guard.model);
                }
            },
        );
        if !queued {
            self.active_ai_request_id = None;
            self.ai_drawer
                .finish_stream_ui(Some(ReplyFailure::Storage), &self.model);
        }
    }
}

pub(in crate::daemon) fn handle_ai_ui_event(coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    let mut guard = coord.borrow_mut();
    match ev {
        UiEvent::AiNewConversation => guard.select_chat(Selection::New),
        UiEvent::AiSelectConversation(id) => guard.select_chat(Selection::Open(Some(id), None)),
        UiEvent::AiPage { id, before } => {
            if guard.ai_drawer.active_conversation_id().as_ref() == Some(&id) {
                guard.select_chat(Selection::Open(Some(id), before));
            }
        }
        UiEvent::AiDeleteConversation(id) => guard.select_chat(Selection::Delete(id)),
        UiEvent::AiCancelStream => guard.cancel_request(),
        UiEvent::AiSaveWorkspaceConfig(ws) => guard.save_workspace(ws),
        UiEvent::AiSubmitPrompt {
            prompt,
            attach_diagnostics,
        } => {
            guard.send_prompt(prompt, attach_diagnostics);
        }
        UiEvent::AiStreamBatch {
            request_id,
            conversation_id,
            events,
            credit: _credit,
        } => {
            if guard.active_ai_request_id != Some(request_id)
                || guard.model.store.chat.selected.as_ref() != Some(&conversation_id)
            {
                return;
            }
            for event in events {
                let failure = match event {
                    AiStreamEvent::Delta(text) => {
                        guard
                            .ai_drawer
                            .append_stream_delta(false, &text, &guard.model);
                        continue;
                    }
                    AiStreamEvent::ReasoningDelta(text) => {
                        guard
                            .ai_drawer
                            .append_stream_delta(true, &text, &guard.model);
                        continue;
                    }
                    AiStreamEvent::Done { full_text } => {
                        guard.finish_reply(request_id, conversation_id, full_text);
                        return;
                    }
                    AiStreamEvent::Error(_) => ReplyFailure::Interrupted,
                    AiStreamEvent::LimitReached => ReplyFailure::Limit,
                };
                guard.active_ai_request_id = None;
                guard
                    .ai_drawer
                    .finish_stream_ui(Some(failure), &guard.model);
                return;
            }
        }
        _ => tracing::error!("unexpected assistant event"),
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
    // Active document titles can include private text. Diagnostics only carry counts.
    if let Some(ref tele) = model.telemetry {
        out.push_str(&format!(
            "CPU: {:.1}% @ {}MHz, RAM: {:.1}%\n",
            tele.cpu.usage_percent, tele.cpu.cur_freq_mhz, tele.memory.usage_percent
        ));
        if let Some(gpu) = tele.primary_gpu() {
            let usage = gpu
                .usage_percent()
                .map_or_else(|| "unavailable".into(), |v| format!("{v:.1}%"));
            out.push_str(&format!(
                "GPU ({}): {} busy, VRAM {} / {} B\n",
                gpu.info.model_name, usage, gpu.vram_used_bytes, gpu.vram_total_bytes
            ));
        }
    }
    out
}
