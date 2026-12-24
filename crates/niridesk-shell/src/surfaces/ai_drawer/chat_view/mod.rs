//! Scrollable conversation viewport, streaming token coalescer, fenced code extraction, and
//! starter/error cards for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`AiChatView`]: `GtkScrolledWindow` message list, live `33 ms` streaming delta coalescing,
//!   weak-ref scroll guards, and delegation to:
//!   - `markdown_format`: fenced code extraction, title localization, reply telemetry formatting,
//!     and finite-safe scroll clamping.
//!   - `cards_and_bubbles`: welcome/error cards (weak-ref retry cycle break), inline copy pills,
//!     and message bubbles (`BubbleParams`).
//!
//! ## What This Module Does NOT Own
//! - Endpoint/model settings panel (`settings_panel.rs`).
//! - Quick context attachment chips & off-thread diagnostics worker (`context_chips.rs`).
//! - Layer-Shell window setup, prompt `TextView`, or `AiDrawerSurface` public API (`mod.rs`).

mod cards_and_bubbles;
mod markdown_format;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiMessageRow, AiSessionManager};
use tokio::sync::mpsc::UnboundedSender;

use cards_and_bubbles::{
    BubbleParams, build_empty_welcome_card, build_error_retry_card, build_message_bubble,
};
#[cfg(test)]
pub(super) use markdown_format::clamp_scroll_target;
#[cfg(test)]
pub(crate) use markdown_format::{
    ContentSegment, extract_first_code_block, format_reply_telemetry, split_content_segments,
};
pub(crate) use markdown_format::localize_default_conv_title;
use super::context_chips::LastUserPrompt;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::clear_box_children;

/// Shared streaming buffers owned by `AiDrawerSurface` and read by the 33ms live flush timer.
pub(crate) struct StreamingStateRefs {
    pub active_conversation_id: Rc<RefCell<Option<String>>>,
    pub streaming_conv_id: Rc<RefCell<Option<String>>>,
    pub streaming_reasoning: Rc<RefCell<String>>,
    pub streaming_content: Rc<RefCell<String>>,
    pub streaming_error: Rc<RefCell<Option<String>>>,
    pub stream_started_at: Rc<Cell<Option<Instant>>>,
    /// Maps completed assistant `AiMessageRow.id` -> elapsed wall-clock milliseconds for zero-timer
    /// `tnum` telemetry badges across conversation switches within the current session.
    pub reply_durations_ms: Rc<RefCell<HashMap<i64, u64>>>,
}

/// Callback parameters supplied when rendering message history / empty / error cards.
pub(crate) struct ChatRenderParams<'a> {
    pub model: &'a ShellModel,
    pub is_streaming: bool,
    pub streaming: &'a StreamingStateRefs,
    pub last_user_prompt: &'a LastUserPrompt,
    pub ui_tx: &'a UnboundedSender<UiEvent>,
    pub on_open_config: Rc<dyn Fn()>,
    pub on_submit_prompt: Rc<dyn Fn(String, bool, bool, bool)>,
}

/// Scrollable message history and live token-streaming container inside `AiDrawerSurface`.
pub(crate) struct AiChatView {
    scroller: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    live_body: Rc<RefCell<Option<gtk4::Label>>>,
    live_think: Rc<RefCell<Option<gtk4::Label>>>,
    live_think_expander: Rc<RefCell<Option<gtk4::Expander>>>,
    live_flush_scheduled: Rc<Cell<bool>>,
    live_flush_timer: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Drop for AiChatView {
    fn drop(&mut self) {
        if let Some(src) = self.live_flush_timer.borrow_mut().take() {
            src.remove();
        }
    }
}

impl AiChatView {
    pub(crate) fn new() -> Self {
        let scroller = gtk4::ScrolledWindow::new();
        scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroller.set_vexpand(true);
        // Keep a compact minimum so expanded endpoint settings never push input offscreen at 720p.
        scroller.set_min_content_height(140);

        let messages_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        messages_box.set_margin_end(8);
        scroller.set_child(Some(&messages_box));

        Self {
            scroller,
            messages_box,
            live_body: Rc::new(RefCell::new(None)),
            live_think: Rc::new(RefCell::new(None)),
            live_think_expander: Rc::new(RefCell::new(None)),
            live_flush_scheduled: Rc::new(Cell::new(false)),
            live_flush_timer: Rc::new(RefCell::new(None)),
        }
    }

    pub(crate) fn widget(&self) -> &gtk4::ScrolledWindow {
        &self.scroller
    }

    pub(crate) fn clear_live_widgets(&self) {
        if let Some(src) = self.live_flush_timer.borrow_mut().take() {
            src.remove();
        }
        self.live_flush_scheduled.set(false);
        *self.live_body.borrow_mut() = None;
        *self.live_think.borrow_mut() = None;
        *self.live_think_expander.borrow_mut() = None;
    }

    pub(crate) fn schedule_live_flush(
        &self,
        streaming: &StreamingStateRefs,
        locale: &Rc<Cell<UiLocale>>,
    ) {
        if self.live_flush_scheduled.replace(true) {
            return;
        }
        let flush_flag = Rc::clone(&self.live_flush_scheduled);
        let timer_slot = Rc::clone(&self.live_flush_timer);
        let live_body_ref = Rc::clone(&self.live_body);
        let live_think_ref = Rc::clone(&self.live_think);
        let live_exp_ref = Rc::clone(&self.live_think_expander);
        let stream_conv = Rc::clone(&streaming.streaming_conv_id);
        let active_conv = Rc::clone(&streaming.active_conversation_id);
        let reasoning_ref = Rc::clone(&streaming.streaming_reasoning);
        let content_ref = Rc::clone(&streaming.streaming_content);
        let scroller_weak = self.scroller.downgrade();
        let loc_ref = Rc::clone(locale);
        let src = glib::timeout_add_local_once(Duration::from_millis(33), move || {
            *timer_slot.borrow_mut() = None;
            flush_flag.set(false);
            if *stream_conv.borrow() != *active_conv.borrow() {
                return;
            }
            let Some(scroller) = scroller_weak.upgrade() else {
                return;
            };
            let stick = is_near_bottom(&scroller);
            let reasoning = reasoning_ref.borrow().clone();
            let content = content_ref.borrow().clone();
            let think_trimmed = reasoning.trim();

            if let Some(ref exp) = *live_exp_ref.borrow() {
                let has_think = !think_trimmed.is_empty();
                exp.set_visible(has_think);
                if has_think {
                    exp.set_expanded(content.trim().is_empty());
                }
            }
            if let Some(ref tl) = *live_think_ref.borrow() {
                tl.set_text(think_trimmed);
            }
            if let Some(ref bl) = *live_body_ref.borrow() {
                let loc = loc_ref.get();
                if content.is_empty() && think_trimmed.is_empty() {
                    bl.set_text(tr(loc, "正在思考并生成回复…", "Generating response…"));
                } else {
                    bl.set_text(&content);
                }
            }
            if stick {
                let sc_weak = scroller.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(sc) = sc_weak.upgrade() {
                        let a = sc.vadjustment();
                        a.set_value((a.upper() - a.page_size()).max(a.lower()));
                    }
                });
            }
        });
        *self.live_flush_timer.borrow_mut() = Some(src);
    }

    pub(crate) fn render_messages(&self, params: ChatRenderParams<'_>) {
        let loc = params.model.locale();
        let saved_v = self.scroller.vadjustment().value();

        *self.live_body.borrow_mut() = None;
        *self.live_think.borrow_mut() = None;
        *self.live_think_expander.borrow_mut() = None;
        clear_box_children(&self.messages_box);

        let mgr = AiSessionManager::new(&params.model.store);
        let active_cid = params.streaming.active_conversation_id.borrow().clone();
        let rows: Vec<AiMessageRow> = active_cid
            .as_deref()
            .and_then(|cid| mgr.load_messages(cid).ok())
            .unwrap_or_default();

        let stream_matches_active = {
            let sc = params.streaming.streaming_conv_id.borrow();
            sc.is_some() && *sc == active_cid
        };
        let show_live = params.is_streaming && stream_matches_active;
        let err_opt = if stream_matches_active
            || params.streaming.streaming_conv_id.borrow().is_none()
        {
            params.streaming.streaming_error.borrow().clone()
        } else {
            None
        };

        if rows.is_empty() && !show_live && err_opt.is_none() {
            let empty_card = build_empty_welcome_card(
                loc,
                params.on_open_config,
                params.on_submit_prompt,
            );
            self.messages_box.append(&empty_card);
            return;
        }

        let mut prev_is_user: Option<bool> = None;
        for msg in rows {
            if msg.role == "system" {
                continue;
            }
            let is_user = msg.role == "user";
            let show_role_header = prev_is_user != Some(is_user);
            prev_is_user = Some(is_user);
            let duration_ms = (!is_user)
                .then(|| params.streaming.reply_durations_ms.borrow().get(&msg.id).copied())
                .flatten();
            let (bubble, _, _, _) = build_message_bubble(BubbleParams {
                is_user,
                show_role_header,
                content: &msg.content,
                reasoning: None,
                is_live: false,
                duration_ms,
                locale: loc,
                tx: params.ui_tx,
            });
            self.messages_box.append(&bubble);
        }

        if show_live {
            let reasoning = params.streaming.streaming_reasoning.borrow().clone();
            let content = params.streaming.streaming_content.borrow().clone();
            let live_text = if content.is_empty() && reasoning.is_empty() {
                tr(loc, "正在思考并生成回复…", "Generating response…").to_string()
            } else {
                content
            };
            let (bubble, body_lbl, think_lbl, think_exp) = build_message_bubble(BubbleParams {
                is_user: false,
                show_role_header: prev_is_user != Some(false),
                content: &live_text,
                reasoning: Some(reasoning.as_str()),
                is_live: true,
                duration_ms: None,
                locale: loc,
                tx: params.ui_tx,
            });
            *self.live_body.borrow_mut() = body_lbl;
            *self.live_think.borrow_mut() = think_lbl;
            *self.live_think_expander.borrow_mut() = think_exp;
            self.messages_box.append(&bubble);
        }

        if let Some(err_text) = err_opt {
            let err_card = build_error_retry_card(
                loc,
                &err_text,
                params.last_user_prompt,
                &params.streaming.streaming_error,
                params.on_submit_prompt,
            );
            self.messages_box.append(&err_card);
        }

        // Preserve user scroll position across history rebuilds; active sends explicitly scroll to bottom.
        let sc_weak = self.scroller.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(sc) = sc_weak.upgrade() {
                let adj = sc.vadjustment();
                adj.set_value(markdown_format::clamp_scroll_target(
                    saved_v,
                    adj.lower(),
                    adj.upper(),
                    adj.page_size(),
                ));
            }
        });
    }

    pub(crate) fn is_near_bottom(&self) -> bool {
        is_near_bottom(&self.scroller)
    }

    pub(crate) fn scroll_to_bottom(&self) {
        let sc_weak = self.scroller.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(scroller) = sc_weak.upgrade() {
                let adj = scroller.vadjustment();
                adj.set_value((adj.upper() - adj.page_size()).max(adj.lower()));
            }
        });
    }

    pub(crate) fn scroll_by(&self, dy: f64) {
        if !dy.is_finite() {
            return;
        }
        let adj = self.scroller.vadjustment();
        adj.set_value(markdown_format::clamp_scroll_target(
            adj.value() - dy,
            adj.lower(),
            adj.upper(),
            adj.page_size(),
        ));
    }
}

fn is_near_bottom(scroller: &gtk4::ScrolledWindow) -> bool {
    let adj = scroller.vadjustment();
    adj.value() >= adj.upper() - adj.page_size() - 24.0
}
