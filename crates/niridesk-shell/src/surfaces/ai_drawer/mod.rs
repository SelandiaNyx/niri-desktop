//! Surface 4C: Native `AI Assistant Drawer` (`Mod+A`, `namespace = "niridesk-ai"`,
//! `Layer::Overlay`, `KeyboardMode::OnDemand`).
//!
//! ## What This Module Owns
//! - [`AiDrawerSurface`]: edge-anchored `420px` Layer-Shell assistant drawer, conversation
//!   selector (`Ctrl+N` / two-step confirm delete), keyboard-first prompt entry (`Enter` sends,
//!   `Shift+Enter` newline, `Up` recall, `Ctrl+L` focus, `Esc` progressive cancel/close), and
//!   all public streaming/sync lifecycle methods consumed by `daemon/*`.
//! - Coordinates cohesive submodules:
//!   - [`widgets_and_wire`]: header/dropdown/prompt builders, weak-ref key controllers, bounded
//!     reply-duration cache
//!   - [`settings_panel`]: inline endpoint/model/preset configuration drawer
//!   - [`chat_view`]: scrollable history, `33ms` live delta coalescing, code/diagnostics blocks
//!   - [`context_chips`]: clipboard, live telemetry, and off-thread zero-PII hardware diagnostics
//!
//! ## What This Module Does NOT Own
//! - HTTP SSE/NDJSON inference transport (`niridesk_sys::ai` / `backend/`).
//! - Session persistence SQLite storage (`niridesk_sys::AiSessionManager`).

mod chat_view;
mod context_chips;
mod settings_panel;
mod widgets_and_wire;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiCancelHandle, AiConversationRow, AiSessionManager};
use tokio::sync::mpsc::UnboundedSender;

use chat_view::{AiChatView, ChatRenderParams, StreamingStateRefs, localize_default_conv_title};
use context_chips::{AiContextChips, LastUserPrompt};
use settings_panel::AiSettingsPanel;
use widgets_and_wire::{
    PromptWireCtx, build_header_row, build_prompt_input_widgets, build_session_dropdown,
    install_window_key_controller, record_reply_duration, wire_prompt_submission_and_keys,
};

pub(crate) use widgets_and_wire::sync_send_or_stop_button;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    init_layer_window, install_reliable_focus_grab, trigger_reliable_focus_grab,
};

pub struct AiDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    drawer_revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    drawer: gtk4::Box,
    title_label: gtk4::Label,
    new_chat_btn: gtk4::Button,
    delete_chat_btn: gtk4::Button,
    delete_armed: Rc<Cell<bool>>,
    delete_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    close_btn: gtk4::Button,
    session_dropdown: gtk4::DropDown,
    session_ids: Rc<RefCell<Vec<String>>>,
    last_session_items: Rc<RefCell<Vec<(String, String)>>>,
    suppress_session_signal: Rc<Cell<bool>>,
    settings: AiSettingsPanel,
    chat: AiChatView,
    chips: AiContextChips,
    streaming: StreamingStateRefs,
    last_user_prompt: LastUserPrompt,
    prompt_view: gtk4::TextView,
    send_or_stop_btn: gtk4::Button,
    hint_label: gtk4::Label,
    connecting: Rc<Cell<bool>>,
    active_cancel: Rc<RefCell<Option<AiCancelHandle>>>,
    locale: Rc<Cell<UiLocale>>,
    pending_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl AiDrawerSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "NiriDesk AI 智能助手", "NiriDesk AI Assistant")));
        // `KeyboardMode::OnDemand` lets users interact with side-by-side windows while keeping
        // the AI drawer visible for reference instead of locking global keyboard input.
        init_layer_window(
            &window,
            "niridesk-ai",
            Layer::Overlay,
            KeyboardMode::OnDemand,
        );
        anchor_flyout_for_kind(&window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));
        let session_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let last_session_items: Rc<RefCell<Vec<(String, String)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let suppress_session_signal = Rc::new(Cell::new(false));
        let delete_armed = Rc::new(Cell::new(false));
        let delete_arm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let last_user_prompt: LastUserPrompt = Rc::new(RefCell::new(None));
        let connecting = Rc::new(Cell::new(false));
        let active_cancel: Rc<RefCell<Option<AiCancelHandle>>> = Rc::new(RefCell::new(None));
        let streaming = StreamingStateRefs {
            active_conversation_id: Rc::new(RefCell::new(None)),
            streaming_conv_id: Rc::new(RefCell::new(None)),
            streaming_reasoning: Rc::new(RefCell::new(String::new())),
            streaming_content: Rc::new(RefCell::new(String::new())),
            streaming_error: Rc::new(RefCell::new(None)),
            stream_started_at: Rc::new(Cell::new(None)),
            reply_durations_ms: Rc::new(RefCell::new(HashMap::new())),
        };

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer_revealer = gtk4::Revealer::new();
        drawer_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        drawer_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        drawer_revealer.set_reveal_child(true);
        drawer_revealer.set_vexpand(true);

        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, gap);
        drawer.add_css_class("nd-ai-drawer");
        drawer.set_size_request(420, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(0);
        drawer.set_margin_bottom(0);
        drawer.set_margin_start(0);
        drawer.set_margin_end(0);

        // 1. Header: Title + New Chat (`Ctrl+N`) + Two-step Delete + Close (`Esc`)
        let header = build_header_row(
            loc,
            &locale,
            &streaming.active_conversation_id,
            &delete_armed,
            &delete_arm_timer,
            &ui_tx,
        );
        drawer.append(&header.row);

        // Session Selector DropDown (ellipsized factory + search)
        let session_dropdown =
            build_session_dropdown(loc, &suppress_session_signal, &session_ids, &ui_tx);
        drawer.append(&session_dropdown);

        // Prompt TextView created before settings panel so Save Config can return focus cleanly.
        let prompt_widgets = build_prompt_input_widgets(loc);

        // 2. Provider Status Bar & Inline Config Expander
        let settings = AiSettingsPanel::new(model, &locale, &prompt_widgets.prompt_view, &ui_tx);
        settings.append_to(&drawer);

        // 3. Scrollable Message History
        let chat = AiChatView::new();
        drawer.append(chat.widget());

        // 4. 1-Click Context Prompt Chips & Attachment Toggle Chips
        let chips = AiContextChips::new(&locale, &prompt_widgets.prompt_view, &ui_tx);
        drawer.append(chips.widget());

        // 5. Prompt Entry + Send/Stop Button + Shortcut Hints
        drawer.append(&prompt_widgets.input_row);
        drawer.append(&prompt_widgets.hint_label);

        drawer_revealer.set_child(Some(&drawer));
        outer.append(&drawer_revealer);
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &prompt_widgets.prompt_view, &pending_focus);
        wire_prompt_submission_and_keys(PromptWireCtx {
            prompt_view: &prompt_widgets.prompt_view,
            send_or_stop_btn: &prompt_widgets.send_or_stop_btn,
            chips: &chips,
            connecting: &connecting,
            active_cancel: &active_cancel,
            last_user_prompt: &last_user_prompt,
            locale: &locale,
            ui_tx: &ui_tx,
        });
        install_window_key_controller(
            &window,
            &prompt_widgets.prompt_view,
            &settings,
            &connecting,
            &active_cancel,
            &ui_tx,
        );

        let surface = Self {
            window,
            drawer_revealer,
            anim_gen: Rc::new(Cell::new(0)),
            drawer,
            title_label: header.title_label,
            new_chat_btn: header.new_chat_btn,
            delete_chat_btn: header.delete_chat_btn,
            delete_armed,
            delete_arm_timer,
            close_btn: header.close_btn,
            session_dropdown,
            session_ids,
            last_session_items,
            suppress_session_signal,
            settings,
            chat,
            chips,
            streaming,
            last_user_prompt,
            prompt_view: prompt_widgets.prompt_view,
            send_or_stop_btn: prompt_widgets.send_or_stop_btn,
            hint_label: prompt_widgets.hint_label,
            connecting,
            active_cancel,
            locale,
            pending_focus,
            ui_tx,
        };
        surface.populate_config_entries_from_workspace(model);
        surface.sync_from_model(model);
        surface
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.prompt_view, &self.pending_focus);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.drawer_revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_delete_confirm();
        animate_revealer_close(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn disarm_delete_confirm(&self) {
        self.disarm_delete_inner(true);
    }

    pub fn set_config_expanded(&self, expanded: bool) {
        self.settings.set_expanded(expanded);
    }

    pub fn active_conversation_id(&self) -> Option<String> {
        self.streaming.active_conversation_id.borrow().clone()
    }

    pub fn set_active_conversation_id(&self, conv_id: Option<String>) {
        if *self.streaming.active_conversation_id.borrow() != conv_id {
            self.disarm_delete_inner(false);
        }
        *self.streaming.active_conversation_id.borrow_mut() = conv_id;
    }

    fn disarm_delete_inner(&self, only_if_armed: bool) {
        let timer = self.delete_arm_timer.borrow_mut().take();
        if let Some(src) = timer {
            src.remove();
        }
        let was_armed = self.delete_armed.replace(false);
        if !only_if_armed || was_armed {
            self.delete_chat_btn.remove_css_class("destructive");
            let tip = tr(
                self.locale.get(),
                "删除当前对话",
                "Delete current conversation",
            );
            self.delete_chat_btn.set_tooltip_text(Some(tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    }

    pub fn set_connecting(&self, connecting: bool) {
        self.connecting.set(connecting);
        if connecting {
            *self.streaming.streaming_conv_id.borrow_mut() =
                self.streaming.active_conversation_id.borrow().clone();
            *self.streaming.streaming_error.borrow_mut() = None;
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.connecting.get() || self.active_cancel.borrow().is_some()
    }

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

    pub fn append_stream_delta(&self, is_reasoning: bool, delta: &str, _model: &ShellModel) {
        if is_reasoning {
            self.streaming.streaming_reasoning.borrow_mut().push_str(delta);
        } else {
            self.streaming.streaming_content.borrow_mut().push_str(delta);
        }
        self.chat.schedule_live_flush(&self.streaming, &self.locale);
    }

    pub fn finish_stream_ui(&self, error: Option<String>, model: &ShellModel) {
        let stick = self.chat.is_near_bottom();
        let elapsed_ms = self
            .streaming
            .stream_started_at
            .take()
            .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX));
        self.connecting.set(false);
        *self.active_cancel.borrow_mut() = None;
        self.chat.clear_live_widgets();
        self.streaming.streaming_reasoning.borrow_mut().clear();
        self.streaming.streaming_content.borrow_mut().clear();
        if error.is_none() {
            if let Some(ms) = elapsed_ms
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

    pub fn populate_config_entries_from_workspace(&self, model: &ShellModel) {
        self.settings.populate_from_workspace(model);
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);

        let gap = i32::from(model.theme.geometry.layout_gap_px).clamp(6, 12);
        self.drawer.set_spacing(gap);
        self.drawer.set_margin_top(0);
        self.drawer.set_margin_bottom(0);
        self.drawer.set_margin_start(0);
        self.drawer.set_margin_end(0);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });

        self.window
            .set_title(Some(tr(loc, "NiriDesk AI 智能助手", "NiriDesk AI Assistant")));
        self.title_label
            .set_text(tr(loc, "AI 智能助手", "AI Assistant"));
        self.new_chat_btn
            .set_label(tr(loc, "新建对话", "New Chat"));
        self.new_chat_btn.set_tooltip_text(Some(tr(
            loc,
            "新建对话会话 (Ctrl+N)",
            "Start a new conversation (Ctrl+N)",
        )));
        if self.delete_armed.get() {
            let arm_tip = tr(loc, "再次点击确认删除", "Click again to confirm delete");
            self.delete_chat_btn.set_tooltip_text(Some(arm_tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(arm_tip)]);
        } else {
            let del_tip = tr(loc, "删除当前对话", "Delete current conversation");
            self.delete_chat_btn.set_tooltip_text(Some(del_tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(del_tip)]);
        }
        let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
        self.close_btn.set_tooltip_text(Some(close_tip));
        self.close_btn
            .update_property(&[gtk4::accessible::Property::Label(close_tip)]);

        self.settings.sync_from_model(model, loc);
        self.chips.sync_locale(loc);

        let streaming = self.is_streaming();
        sync_send_or_stop_button(&self.send_or_stop_btn, streaming, loc);
        self.hint_label.set_text(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · ↑ 召回上条 · Ctrl+L 聚焦 · Ctrl+N 新对话 · Esc 停止/关闭",
            "Enter Send · Shift+Enter Newline · ↑ Recall · Ctrl+L Focus · Ctrl+N New · Esc Stop/Close",
        ));

        self.sync_session_dropdown(model, loc);

        let open_config = self.settings.open_expander();
        let chips_c = self.chips.clone();
        let conn_ref = Rc::clone(&self.connecting);
        let send_btn_weak = self.send_or_stop_btn.downgrade();
        let last_p = Rc::clone(&self.last_user_prompt);
        let loc_ref = Rc::clone(&self.locale);
        let on_submit_prompt: Rc<dyn Fn(String, bool, bool, bool)> =
            Rc::new(move |prompt_txt, ac, ad, ahw| {
                let cur_loc = loc_ref.get();
                *last_p.borrow_mut() = Some((prompt_txt.clone(), ac, ad, ahw));
                let btn_cb = send_btn_weak.clone();
                chips_c.submit_with_context(prompt_txt, ac, ad, ahw, &conn_ref, || {
                    if let Some(btn) = btn_cb.upgrade() {
                        sync_send_or_stop_button(&btn, true, cur_loc);
                    }
                });
            });

        self.chat.render_messages(ChatRenderParams {
            model,
            is_streaming: self.is_streaming(),
            streaming: &self.streaming,
            last_user_prompt: &self.last_user_prompt,
            ui_tx: &self.ui_tx,
            on_open_config: open_config,
            on_submit_prompt,
        });
    }

    fn sync_session_dropdown(&self, model: &ShellModel, loc: UiLocale) {
        let mgr = AiSessionManager::new(&model.store);
        let convs: Vec<AiConversationRow> = mgr.list_conversations(None, 500).unwrap_or_default();

        self.suppress_session_signal.set(true);
        if convs.is_empty() {
            self.session_ids.borrow_mut().clear();
            let sentinel = vec![(
                String::new(),
                tr(loc, "新对话", "New Chat").to_string(),
            )];
            if *self.last_session_items.borrow() != sentinel {
                let list = gtk4::StringList::new(&[tr(loc, "新对话", "New Chat")]);
                self.session_dropdown.set_model(Some(&list));
                *self.last_session_items.borrow_mut() = sentinel;
            }
            if self.session_dropdown.selected() != 0 {
                self.session_dropdown.set_selected(0);
            }
            *self.streaming.active_conversation_id.borrow_mut() = None;
            self.disarm_delete_inner(false);
            self.delete_chat_btn.set_sensitive(false);
        } else {
            let cur_id = self.streaming.active_conversation_id.borrow().clone();
            let resolved_idx = cur_id
                .as_deref()
                .and_then(|cid| convs.iter().position(|c| c.id == cid))
                .unwrap_or(0);
            *self.streaming.active_conversation_id.borrow_mut() =
                Some(convs[resolved_idx].id.clone());

            let items: Vec<(String, String)> = convs
                .iter()
                .map(|c| (c.id.clone(), localize_default_conv_title(&c.title, loc)))
                .collect();
            let ids: Vec<String> = items.iter().map(|(id, _)| id.clone()).collect();
            *self.session_ids.borrow_mut() = ids;

            if *self.last_session_items.borrow() != items {
                let title_refs: Vec<&str> = items.iter().map(|(_, t)| t.as_str()).collect();
                let list = gtk4::StringList::new(&title_refs);
                self.session_dropdown.set_model(Some(&list));
                *self.last_session_items.borrow_mut() = items;
            }
            if self.session_dropdown.selected() != resolved_idx as u32 {
                self.session_dropdown.set_selected(resolved_idx as u32);
            }
            self.delete_chat_btn.set_sensitive(true);
        }
        self.suppress_session_signal.set(false);
    }

    pub fn handle_synthetic_key(&self, keyval: u32, model: &ShellModel) -> bool {
        if keyval == 0xff1b {
            if self.cancel_active_stream(model) {
                return false;
            }
            return true;
        }
        false
    }

    pub fn handle_synthetic_scroll(&self, dy: f64) {
        self.chat.scroll_by(dy);
    }
}

impl Drop for AiDrawerSurface {
    fn drop(&mut self) {
        if let Some(src) = self.delete_arm_timer.borrow_mut().take() {
            src.remove();
        }
    }
}
