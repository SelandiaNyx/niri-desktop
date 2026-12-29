//! Model synchronization, session dropdown diffing, anchor/animation lifecycle, and synthetic
//! input handlers for [`AiDrawerSurface`].
//!
//! ## What This Module Owns
//! - Pure layout/copy/selection planners ([`resolve_drawer_gap`], [`drawer_transition_duration_ms`],
//!   [`delete_btn_tooltip`], [`plan_session_dropdown`]).
//! - [`AiDrawerSurface`] focus, anchor, open/close animation, delete-confirm disarm, active
//!   conversation selection, `sync_from_model`, `sync_session_dropdown`, and synthetic key/scroll
//!   entry points used by `daemon/*` and the chaos probe.
//!
//! ## What This Module Does NOT Own
//! - Initial widget tree construction (`builder.rs`).
//! - Streaming state transitions and latency caching (`stream_state.rs`).
//! - Chat message card rendering (`chat_view/`) or settings validation (`settings_panel/`).
//!
//! ## Safety & Copy-Purity Invariants
//! - The prompt submission callback passed into `chat_view` downgrades `send_or_stop_btn`
//!   (`downgrade()` / `upgrade()`) to avoid strong widget reference cycles.
//! - All UI labels, tooltips, and accessible names flow through `niridesk_design::tr`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AiConversationRow;

use super::AiDrawerSurface;
use super::chat_view::{ChatRenderParams, localize_default_conv_title};
use super::stream_state::should_disarm_delete_on_conv_change;
use super::sync_send_or_stop_button;
use crate::state::ShellModel;
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    trigger_reliable_focus_grab,
};

/// Default crossfade transition duration for opening/closing the AI drawer.
pub(super) const DRAWER_TRANSITION_MS: u32 = 140;

/// Compute drawer crossfade duration, collapsing to `0 ms` when reduced motion is enabled.
pub(super) const fn drawer_transition_duration_ms(reduced_motion: bool) -> u32 {
    if reduced_motion {
        0
    } else {
        DRAWER_TRANSITION_MS
    }
}

/// Clamp theme layout spacing into the AI drawer's comfortable vertical rhythm (`6..=12 px`).
pub(super) fn resolve_drawer_gap(layout_gap_px: u16) -> i32 {
    i32::from(layout_gap_px).clamp(6, 12)
}

/// Single-language tooltip & accessible label for the two-step delete button.
pub(super) fn delete_btn_tooltip(armed: bool, loc: UiLocale) -> &'static str {
    if armed {
        tr(loc, "再次点击确认删除", "Click again to confirm delete")
    } else {
        tr(loc, "删除当前对话", "Delete current conversation")
    }
}

/// Pure snapshot of what the conversation selector dropdown should display after a sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionDropdownPlan {
    pub resolved_idx: usize,
    pub active_id: Option<String>,
    pub items: Vec<(String, String)>,
    pub is_empty: bool,
}

/// Compute the conversation dropdown model items and active selection without touching GTK.
pub(super) fn plan_session_dropdown(
    convs: &[AiConversationRow],
    current_id: Option<&str>,
    loc: UiLocale,
) -> SessionDropdownPlan {
    if convs.is_empty() {
        return SessionDropdownPlan {
            resolved_idx: 0,
            active_id: None,
            items: vec![(String::new(), tr(loc, "新对话", "New Chat").to_string())],
            is_empty: true,
        };
    }

    let resolved_idx = current_id
        .and_then(|cid| convs.iter().position(|c| c.id == cid))
        .unwrap_or(0);
    let active_id = Some(convs[resolved_idx].id.clone());
    let items = convs
        .iter()
        .map(|c| (c.id.clone(), localize_default_conv_title(&c.title, loc)))
        .collect();
    SessionDropdownPlan {
        resolved_idx,
        active_id,
        items,
        is_empty: false,
    }
}

impl AiDrawerSurface {
    /// Request reliable keyboard focus on the prompt `TextView` when the surface becomes mapped.
    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.prompt_view, &self.pending_focus);
    }

    /// Re-apply Layer-Shell edge anchoring and reduced-motion timing after shell layout changes.
    pub fn update_anchor(&self, model: &ShellModel) {
        self.drawer_revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        self.drawer_revealer
            .set_transition_duration(drawer_transition_duration_ms(model.theme.reduced_motion));
        anchor_flyout_for_kind(&self.window, model.snapshot.rail_edge, FlyoutKind::AiDrawer);
    }

    /// Animate the drawer open using the shared generation-guarded revealer helper.
    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(
            &self.drawer_revealer,
            DRAWER_TRANSITION_MS,
            reduced_motion,
            &self.anim_gen,
        );
    }

    /// Disarm pending delete confirmation and animate the drawer closed.
    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_delete_confirm();
        animate_revealer_close(
            &self.drawer_revealer,
            DRAWER_TRANSITION_MS,
            reduced_motion,
            &self.anim_gen,
        );
    }

    /// Clear retry state on conversation or provider changes. Keeping the editor's
    /// visible draft is safe; hidden request data must not follow a new recipient.
    pub(crate) fn reset_chat_context(&self) {
        *self.last_user_prompt.borrow_mut() = None;
        self.streaming.streaming_content.borrow_mut().clear();
        self.streaming.streaming_reasoning.borrow_mut().clear();
        *self.streaming.streaming_error.borrow_mut() = None;
        *self.streaming.streaming_conv_id.borrow_mut() = None;
    }

    pub(crate) fn restore_unsent_draft(&self) {
        if self.prompt_view.buffer().char_count() == 0
            && let Some((text, _, _)) = &*self.last_user_prompt.borrow() {
            self.prompt_view.buffer().set_text(text);
        }
    }

    /// Reset two-step delete confirmation if currently armed.
    pub fn disarm_delete_confirm(&self) {
        self.disarm_delete_inner(true);
    }

    /// Programmatically expand or collapse the inline provider settings panel.
    pub fn set_config_expanded(&self, expanded: bool) {
        self.settings.set_expanded(expanded);
    }

    /// Return the currently selected conversation identifier, if any.
    pub fn active_conversation_id(&self) -> Option<String> {
        self.streaming.active_conversation_id.borrow().clone()
    }

    /// Update the active conversation ID, disarming delete confirmation on conversation switch.
    pub fn set_active_conversation_id(&self, conv_id: Option<String>) {
        let should_disarm = should_disarm_delete_on_conv_change(
            self.streaming.active_conversation_id.borrow().as_deref(),
            conv_id.as_deref(),
        );
        if should_disarm {
            self.disarm_delete_inner(false);
        }
        *self.streaming.active_conversation_id.borrow_mut() = conv_id;
    }

    pub(super) fn disarm_delete_inner(&self, only_if_armed: bool) {
        let timer = self.delete_arm_timer.borrow_mut().take();
        if let Some(src) = timer {
            src.remove();
        }
        let was_armed = self.delete_armed.replace(false);
        if !only_if_armed || was_armed {
            self.delete_chat_btn.remove_css_class("destructive");
            let tip = delete_btn_tooltip(false, self.locale.get());
            self.delete_chat_btn.set_tooltip_text(Some(tip));
            self.delete_chat_btn
                .update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    }

    /// Hydrate provider endpoint/model entry fields from the persisted AI workspace config.
    pub fn populate_config_entries_from_workspace(&self, model: &ShellModel) {
        self.settings.populate_from_workspace(model);
    }

    pub(crate) fn complete_workspace_change(&self, model: &ShellModel, feedback: super::CfgFeedback) {
        self.settings.complete(model, feedback);
        self.sync_from_model(model);
    }

    /// Synchronize drawer chrome, locale copy, settings panel, dropdown, and chat history.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);

        let gap = resolve_drawer_gap(model.theme.geometry.layout_gap_px);
        self.drawer.set_spacing(gap);
        self.drawer.set_margin_top(0);
        self.drawer.set_margin_bottom(0);
        self.drawer.set_margin_start(0);
        self.drawer.set_margin_end(0);
        self.drawer_revealer
            .set_transition_duration(drawer_transition_duration_ms(model.theme.reduced_motion));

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
        let del_tip = delete_btn_tooltip(self.delete_armed.get(), loc);
        self.delete_chat_btn.set_tooltip_text(Some(del_tip));
        self.delete_chat_btn
            .update_property(&[gtk4::accessible::Property::Label(del_tip)]);
        let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
        self.close_btn.set_tooltip_text(Some(close_tip));
        self.close_btn
            .update_property(&[gtk4::accessible::Property::Label(close_tip)]);

        self.settings.sync_from_model(model, loc);
        self.chips.sync_locale(loc);

        sync_send_or_stop_button(&self.send_or_stop_btn, self.is_streaming(), loc);
        self.hint_label.set_text(tr(
            loc,
            "Enter 发送 · Shift+Enter 换行 · ↑ 召回上条 · Ctrl+L 聚焦 · Ctrl+N 新对话 · Esc 停止/关闭",
            "Enter Send · Shift+Enter Newline · ↑ Recall · Ctrl+L Focus · Ctrl+N New · Esc Stop/Close",
        ));

        self.sync_session_dropdown(model, loc);

        let open_config = self.settings.open_expander();
        let on_submit_prompt = self.build_submit_prompt_callback();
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

    fn build_submit_prompt_callback(&self) -> Rc<dyn Fn(String, bool, bool)> {
        let chips_c = self.chips.clone();
        let conn_ref = Rc::clone(&self.connecting);
        // Downgrade widget handle so retry/starter callbacks never retain a strong widget cycle.
        let send_btn_weak = self.send_or_stop_btn.downgrade();
        let last_p = Rc::clone(&self.last_user_prompt);
        let loc_ref = Rc::clone(&self.locale);
        Rc::new(move |prompt_txt, ad, ahw| {
            let cur_loc = loc_ref.get();
            *last_p.borrow_mut() = Some((prompt_txt.clone(), ad, ahw));
            let btn_cb = send_btn_weak.clone();
            chips_c.submit_with_context(prompt_txt, ad, ahw, &conn_ref, || {
                if let Some(btn) = btn_cb.upgrade() {
                    sync_send_or_stop_button(&btn, true, cur_loc);
                }
            });
        })
    }

    fn sync_session_dropdown(&self, model: &ShellModel, loc: UiLocale) {
        let convs = &model.store.chat.index;
        let current_id = self.streaming.active_conversation_id.borrow().clone();
        let plan = plan_session_dropdown(convs, current_id.as_deref(), loc);

        self.suppress_session_signal.set(true);
        if plan.is_empty {
            self.session_ids.borrow_mut().clear();
            self.disarm_delete_inner(false);
            self.delete_chat_btn.set_sensitive(false);
        } else {
            let ids: Vec<String> = plan.items.iter().map(|(id, _)| id.clone()).collect();
            *self.session_ids.borrow_mut() = ids;
            self.delete_chat_btn.set_sensitive(true);
        }
        *self.streaming.active_conversation_id.borrow_mut() = plan.active_id;

        if *self.last_session_items.borrow() != plan.items {
            let title_refs: Vec<&str> = plan.items.iter().map(|(_, t)| t.as_str()).collect();
            let list = gtk4::StringList::new(&title_refs);
            self.session_dropdown.set_model(Some(&list));
            *self.last_session_items.borrow_mut() = plan.items;
        }
        let target_idx = u32::try_from(plan.resolved_idx).unwrap_or(0);
        if self.session_dropdown.selected() != target_idx {
            self.session_dropdown.set_selected(target_idx);
        }
        self.suppress_session_signal.set(false);
    }

    /// Handle synthetic key events from the chaos probe (`Esc` cancels active stream before close).
    pub fn handle_synthetic_key(&self, keyval: u32, model: &ShellModel) -> bool {
        if keyval == 0xff1b {
            if self.cancel_active_stream(model) {
                return false;
            }
            return true;
        }
        false
    }

    /// Handle synthetic vertical scroll deltas from the chaos probe.
    pub fn handle_synthetic_scroll(&self, dy: f64) {
        self.chat.scroll_by(dy);
    }
}
