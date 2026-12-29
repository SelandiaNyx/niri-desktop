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
//! - Quick context attachment chips & off-thread diagnostics worker (`context_chips/`).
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
use tokio::sync::mpsc::UnboundedSender;

use cards_and_bubbles::{
    BubbleParams, build_empty_welcome_card, build_error_retry_card, build_message_bubble,
    sanitize_multiline_display,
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
    pub streaming_error: Rc<RefCell<Option<super::ReplyFailure>>>,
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
    pub on_submit_prompt: Rc<dyn Fn(String, bool, bool)>,
}

/// Scrollable message history and live token-streaming container inside `AiDrawerSurface`.
pub(crate) struct AiChatView {
    scroller: gtk4::ScrolledWindow,
    messages_box: gtk4::Box,
    live_body: Rc<RefCell<Option<glib::WeakRef<gtk4::Label>>>>,
    live_think: Rc<RefCell<Option<glib::WeakRef<gtk4::Label>>>>,
    live_think_expander: Rc<RefCell<Option<glib::WeakRef<gtk4::Expander>>>>,
    live_flush_scheduled: Rc<Cell<bool>>,
    live_flush_timer: Rc<RefCell<Option<glib::SourceId>>>,
    pending_scroll_idle: Rc<RefCell<Option<glib::SourceId>>>,
}

fn cancel_source_slot(slot: &Rc<RefCell<Option<glib::SourceId>>>) {
    let src = slot.borrow_mut().take();
    if let Some(id) = src {
        id.remove();
    }
}

fn schedule_scroll_idle(
    slot: &Rc<RefCell<Option<glib::SourceId>>>,
    scroller: &gtk4::ScrolledWindow,
    target: Option<f64>,
) {
    cancel_source_slot(slot);
    let sc_weak = scroller.downgrade();
    let slot_cb = Rc::clone(slot);
    let src = glib::idle_add_local_once(move || {
        *slot_cb.borrow_mut() = None;
        if let Some(sc) = sc_weak.upgrade() {
            let adj = sc.vadjustment();
            let (lower, upper, page) = (adj.lower(), adj.upper(), adj.page_size());
            let desired = target.unwrap_or(upper - page);
            adj.set_value(markdown_format::clamp_scroll_target(
                desired, lower, upper, page,
            ));
        }
    });
    *slot.borrow_mut() = Some(src);
}

impl Drop for AiChatView {
    fn drop(&mut self) {
        cancel_source_slot(&self.live_flush_timer);
        cancel_source_slot(&self.pending_scroll_idle);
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

        let live_flush_scheduled = Rc::new(Cell::new(false));
        let live_flush_timer = Rc::new(RefCell::new(None));
        let pending_scroll_idle = Rc::new(RefCell::new(None));
        {
            let flush_flag_d = Rc::clone(&live_flush_scheduled);
            let flush_timer_d = Rc::clone(&live_flush_timer);
            let scroll_idle_d = Rc::clone(&pending_scroll_idle);
            scroller.connect_destroy(move |_| {
                flush_flag_d.set(false);
                cancel_source_slot(&flush_timer_d);
                cancel_source_slot(&scroll_idle_d);
            });
        }

        Self {
            scroller,
            messages_box,
            live_body: Rc::new(RefCell::new(None)),
            live_think: Rc::new(RefCell::new(None)),
            live_think_expander: Rc::new(RefCell::new(None)),
            live_flush_scheduled,
            live_flush_timer,
            pending_scroll_idle,
        }
    }

    pub(crate) fn widget(&self) -> &gtk4::ScrolledWindow {
        &self.scroller
    }

    pub(crate) fn clear_live_widgets(&self) {
        cancel_source_slot(&self.live_flush_timer);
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
        let scroll_idle_ref = Rc::clone(&self.pending_scroll_idle);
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
            let think_clean = sanitize_multiline_display(reasoning.trim());
            let content_clean = sanitize_multiline_display(&content);

            let exp_opt = live_exp_ref
                .borrow()
                .as_ref()
                .and_then(glib::WeakRef::upgrade);
            if let Some(exp) = exp_opt {
                let has_think = !think_clean.is_empty();
                exp.set_visible(has_think);
                if has_think {
                    exp.set_expanded(content_clean.trim().is_empty());
                }
            }
            let tl_opt = live_think_ref
                .borrow()
                .as_ref()
                .and_then(glib::WeakRef::upgrade);
            if let Some(tl) = tl_opt {
                tl.set_text(think_clean.as_ref());
            }
            let bl_opt = live_body_ref
                .borrow()
                .as_ref()
                .and_then(glib::WeakRef::upgrade);
            if let Some(bl) = bl_opt {
                let loc = loc_ref.get();
                if content_clean.is_empty() && think_clean.is_empty() {
                    bl.set_text(tr(loc, "正在思考并生成回复…", "Generating response…"));
                } else {
                    bl.set_text(content_clean.as_ref());
                }
            }
            if stick {
                schedule_scroll_idle(&scroll_idle_ref, &scroller, None);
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

        let chat = &params.model.store.chat;
        let active_cid = params.streaming.active_conversation_id.borrow().clone();
        let rows = &chat.transcript.messages;

        if chat.selected != active_cid {
            return;
        }
        if chat.local_only || chat.historical {
            let label = gtk4::Label::new(Some(if chat.local_only {
                tr(loc, "此对话仅在本地查看。请新建对话以使用当前接口。", "Local history only. Start a new chat to use the current endpoint.")
            } else {
                tr(loc, "正在查看较早的消息。返回最新消息后可继续对话。", "Viewing older messages. Return to the latest messages to reply.")
            }));
            label.set_wrap(true);
            label.add_css_class("nd-caption");
            self.messages_box.append(&label);
        }
        if chat.transcript.has_older || chat.historical {
            let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            for (visible, before, label) in [
                (chat.transcript.has_older, rows.first().map(|r| r.id), tr(loc, "较早消息", "Earlier messages")),
                (chat.historical, None, tr(loc, "返回最新", "Latest messages")),
            ] {
                if visible && let Some(cid) = &active_cid {
                    let button = gtk4::Button::with_label(label);
                    button.set_sensitive(!params.is_streaming);
                    button.add_css_class("nd-chip");
                    let tx = params.ui_tx.clone();
                    let id = cid.clone();
                    button.connect_clicked(move |_| {
                        let _ = tx.send(UiEvent::AiPage { id: id.clone(), before });
                    });
                    bar.append(&button);
                }
            }
            self.messages_box.append(&bar);
        }

        let stream_matches_active = {
            let sc = params.streaming.streaming_conv_id.borrow();
            sc.is_some() && *sc == active_cid
        };
        let show_live = params.is_streaming && stream_matches_active;
        let err_opt = if stream_matches_active
            || params.streaming.streaming_conv_id.borrow().is_none()
        {
            *params.streaming.streaming_error.borrow()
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
            *self.live_body.borrow_mut() = body_lbl.as_ref().map(|w| w.downgrade());
            *self.live_think.borrow_mut() = think_lbl.as_ref().map(|w| w.downgrade());
            *self.live_think_expander.borrow_mut() = think_exp.as_ref().map(|w| w.downgrade());
            self.messages_box.append(&bubble);
        }

        if let Some(failure) = err_opt {
            let partial = params.streaming.streaming_content.borrow();
            if stream_matches_active && !partial.is_empty() {
                let (bubble, _, _, _) = build_message_bubble(BubbleParams {
                    is_user: false, show_role_header: true, content: &partial, reasoning: None,
                    is_live: false, duration_ms: None, locale: loc, tx: params.ui_tx,
                });
                self.messages_box.append(&bubble);
            }
            let err_card = build_error_retry_card(
                loc,
                failure,
                params.last_user_prompt,
                &params.streaming.streaming_error,
                params.on_submit_prompt,
            );
            self.messages_box.append(&err_card);
        }

        // Preserve user scroll position across history rebuilds; active sends explicitly scroll to bottom.
        schedule_scroll_idle(&self.pending_scroll_idle, &self.scroller, Some(saved_v));
    }

    pub(crate) fn is_near_bottom(&self) -> bool {
        is_near_bottom(&self.scroller)
    }

    pub(crate) fn scroll_to_bottom(&self) {
        schedule_scroll_idle(&self.pending_scroll_idle, &self.scroller, None);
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
    let (val, upper, page) = (adj.value(), adj.upper(), adj.page_size());
    if !val.is_finite() || !upper.is_finite() || !page.is_finite() {
        return false;
    }
    let threshold = upper - page - 24.0;
    threshold.is_finite() && val >= threshold
}
