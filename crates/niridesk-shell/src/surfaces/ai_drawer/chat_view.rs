//! Scrollable conversation viewport, streaming token coalescer, fenced code extraction, and
//! starter/error cards for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`AiChatView`]: `GtkScrolledWindow` message list, empty-state welcome + starter chips,
//!   live streaming delta coalescing (`33ms`), collapsible reasoning & hardware diagnostics blocks,
//!   variable-length/nested fenced Markdown code block extraction ([`split_content_segments`],
//!   [`extract_first_code_block`]), inline Copy Reply / Copy Code pills with `"Copied"` feedback,
//!   zero-timer `tnum` response length/duration telemetry micro-badges, and error Retry banner.
//! - [`localize_default_conv_title`] and [`format_reply_telemetry`] for pure single-language copy.
//!
//! ## What This Module Does NOT Own
//! - Endpoint/model settings panel (`settings_panel.rs`).
//! - Quick context attachment chips & off-thread diagnostics worker (`context_chips.rs`).
//! - Layer-Shell window setup, prompt `TextView`, or `AiDrawerSurface` public API (`mod.rs`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AiMessageRow, AiSessionManager};
use tokio::sync::mpsc::UnboundedSender;

use super::context_chips::{LastUserPrompt, split_user_hw_diagnostics_context};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::clear_box_children;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ContentSegment {
    Text(String),
    Code(String),
}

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
        let scroller = self.scroller.clone();
        let loc_ref = Rc::clone(locale);
        let src = glib::timeout_add_local_once(Duration::from_millis(33), move || {
            *timer_slot.borrow_mut() = None;
            flush_flag.set(false);
            if *stream_conv.borrow() != *active_conv.borrow() {
                return;
            }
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
                let sc = scroller.clone();
                glib::idle_add_local_once(move || {
                    let a = sc.vadjustment();
                    a.set_value((a.upper() - a.page_size()).max(a.lower()));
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
            let (bubble, _, _, _) = build_message_bubble(
                is_user,
                show_role_header,
                &msg.content,
                None,
                false,
                duration_ms,
                loc,
                params.ui_tx,
            );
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
            let (bubble, body_lbl, think_lbl, think_exp) = build_message_bubble(
                false,
                prev_is_user != Some(false),
                &live_text,
                Some(reasoning.as_str()),
                true,
                None,
                loc,
                params.ui_tx,
            );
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
        let sc = self.scroller.clone();
        glib::idle_add_local_once(move || {
            let adj = sc.vadjustment();
            let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
            adj.set_value(saved_v.clamp(adj.lower(), max_v));
        });
    }

    pub(crate) fn is_near_bottom(&self) -> bool {
        is_near_bottom(&self.scroller)
    }

    pub(crate) fn scroll_to_bottom(&self) {
        let scroller = self.scroller.clone();
        glib::idle_add_local_once(move || {
            let adj = scroller.vadjustment();
            adj.set_value((adj.upper() - adj.page_size()).max(adj.lower()));
        });
    }

    pub(crate) fn scroll_by(&self, dy: f64) {
        if !dy.is_finite() {
            return;
        }
        let adj = self.scroller.vadjustment();
        let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() - dy).clamp(adj.lower(), max_v));
    }
}

fn build_empty_welcome_card(
    loc: UiLocale,
    on_open_config: Rc<dyn Fn()>,
    on_submit_prompt: Rc<dyn Fn(String, bool, bool, bool)>,
) -> gtk4::Box {
    let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    empty_card.add_css_class("nd-preview-pane");
    empty_card.set_margin_top(24);
    let welcome = gtk4::Label::new(Some(tr(
        loc,
        "NiriDesk 原生 AI 助手已就绪",
        "NiriDesk Native AI Assistant Ready",
    )));
    welcome.add_css_class("nd-section-title");
    welcome.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(tr(
        loc,
        "支持本地 Ollama 与 OpenAI、Gemini、DeepSeek 流式对话；可一键附带剪贴板或脱敏硬件诊断上下文。",
        "Supports local Ollama and OpenAI, Gemini, DeepSeek streaming with one-click clipboard and sanitized diagnostics context.",
    )));
    sub.add_css_class("nd-caption");
    sub.set_wrap(true);
    sub.set_xalign(0.0);

    let starters_flow = gtk4::FlowBox::new();
    starters_flow.set_selection_mode(gtk4::SelectionMode::None);
    starters_flow.set_column_spacing(6);
    starters_flow.set_row_spacing(6);
    starters_flow.set_max_children_per_line(2);
    starters_flow.set_homogeneous(false);

    let starters: [(&str, bool, bool); 3] = match loc {
        UiLocale::ZhCn => [
            ("总结系统与硬件状态", true, true),
            ("解释最近的桌面报错", false, false),
            ("编写工作区快捷键配置", false, false),
        ],
        UiLocale::EnUs => [
            ("Summarize system status", true, true),
            ("Explain recent errors", false, false),
            ("Draft a keybind snippet", false, false),
        ],
    };
    for (prompt_txt, with_sys_diag, with_hw_diag) in starters {
        let chip = gtk4::Button::with_label(prompt_txt);
        chip.add_css_class("nd-chip");
        chip.set_cursor_from_name(Some("pointer"));
        chip.set_focus_on_click(false);
        let p_owned = prompt_txt.to_string();
        let submit_cb = Rc::clone(&on_submit_prompt);
        chip.connect_clicked(move |_| {
            submit_cb(p_owned.clone(), false, with_sys_diag, with_hw_diag);
        });
        starters_flow.insert(&chip, -1);
        if let Some(child) = chip.parent() {
            child.set_focusable(false);
        }
    }

    let cfg_cta = gtk4::Button::with_label(tr(loc, "配置接口", "Configure Endpoint"));
    cfg_cta.add_css_class("nd-action-btn");
    cfg_cta.set_cursor_from_name(Some("pointer"));
    cfg_cta.set_halign(gtk4::Align::Start);
    cfg_cta.set_focus_on_click(false);
    cfg_cta.connect_clicked(move |_| {
        on_open_config();
    });

    empty_card.append(&welcome);
    empty_card.append(&sub);
    empty_card.append(&starters_flow);
    empty_card.append(&cfg_cta);
    empty_card
}

fn build_error_retry_card(
    loc: UiLocale,
    err_text: &str,
    last_user_prompt: &LastUserPrompt,
    streaming_error: &Rc<RefCell<Option<String>>>,
    on_submit_prompt: Rc<dyn Fn(String, bool, bool, bool)>,
) -> gtk4::Box {
    let err_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    err_card.add_css_class("nd-notif-card");
    err_card.add_css_class("critical");
    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hdr = gtk4::Label::new(Some(tr(loc, "请求未完成", "Request Failed")));
    hdr.add_css_class("nd-overline");
    hdr.set_hexpand(true);
    hdr.set_halign(gtk4::Align::Start);
    let retry_btn = gtk4::Button::with_label(tr(loc, "重试", "Retry"));
    retry_btn.add_css_class("nd-action-btn");
    retry_btn.set_cursor_from_name(Some("pointer"));
    retry_btn.set_focus_on_click(false);
    {
        let last_p = Rc::clone(last_user_prompt);
        let err_slot = Rc::clone(streaming_error);
        let card_c = err_card.clone();
        retry_btn.connect_clicked(move |_| {
            *err_slot.borrow_mut() = None;
            let recalled = last_p.borrow().clone();
            if let Some((p, ac, ad, ahw)) = recalled {
                card_c.set_visible(false);
                on_submit_prompt(p, ac, ad, ahw);
            }
        });
    }
    hdr_row.append(&hdr);
    hdr_row.append(&retry_btn);

    let body = gtk4::Label::new(Some(err_text));
    body.add_css_class("nd-caption");
    body.set_selectable(true);
    body.set_wrap(true);
    body.set_wrap_mode(pango::WrapMode::WordChar);
    body.set_xalign(0.0);
    err_card.append(&hdr_row);
    err_card.append(&body);
    err_card
}

pub(crate) fn localize_default_conv_title(title: &str, locale: UiLocale) -> String {
    match (title.trim(), locale) {
        ("" | "New Chat" | "新对话" | "新建对话", UiLocale::ZhCn) => "新对话".to_string(),
        ("" | "New Chat" | "新对话" | "新建对话", UiLocale::EnUs) => "New Chat".to_string(),
        (other, _) => other.to_string(),
    }
}

fn is_near_bottom(scroller: &gtk4::ScrolledWindow) -> bool {
    let adj = scroller.vadjustment();
    adj.value() >= adj.upper() - adj.page_size() - 24.0
}

/// Count leading backticks on a trimmed fence line, returning `Some(fence_len)` when the line
/// opens a fenced code block (3+ backticks, optional info/language tag).
fn parse_backtick_fence_opener(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
    (ticks >= 3).then_some(ticks)
}

/// Return `true` when `line` closes an open backtick fence of length `open_len` (at least
/// `open_len` backticks followed solely by optional whitespace).
fn is_backtick_fence_closer(line: &str, open_len: usize) -> bool {
    let trimmed = line.trim_start();
    let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
    ticks >= open_len && trimmed[ticks..].trim().is_empty()
}

/// Split Markdown text into plain prose and fenced code block segments.
/// Supports variable-length backtick fences (` ``` `, ` ```` `, etc.) so nested triple-backtick
/// blocks inside a 4-backtick outer fence remain intact, and gracefully yields unclosed fences
/// at EOF (e.g. truncated or streamed responses).
pub(crate) fn split_content_segments(text: &str) -> Vec<ContentSegment> {
    let mut out = Vec::new();
    let mut open_fence_len: Option<usize> = None;
    let mut cur_text = String::new();
    let mut cur_code = String::new();
    for line in text.lines() {
        if let Some(fence_len) = open_fence_len {
            if is_backtick_fence_closer(line, fence_len) {
                if !cur_code.trim().is_empty() {
                    out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
                }
                cur_code.clear();
                open_fence_len = None;
            } else {
                cur_code.push_str(line);
                cur_code.push('\n');
            }
        } else if let Some(fence_len) = parse_backtick_fence_opener(line) {
            if !cur_text.trim().is_empty() {
                out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
            }
            cur_text.clear();
            open_fence_len = Some(fence_len);
        } else {
            cur_text.push_str(line);
            cur_text.push('\n');
        }
    }
    if open_fence_len.is_some() && !cur_code.trim().is_empty() {
        out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
    } else if !cur_text.trim().is_empty() {
        out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
    }
    out
}

/// Extract the first non-empty fenced code block from a Markdown reply, skipping language tags
/// and empty/whitespace-only fences. Returns `None` when no code block is present.
pub(crate) fn extract_first_code_block(markdown: &str) -> Option<String> {
    split_content_segments(markdown)
        .into_iter()
        .find_map(|seg| match seg {
            ContentSegment::Code(code) => Some(code),
            ContentSegment::Text(_) => None,
        })
}

/// Format compact, strictly single-language `tnum` response length and optional duration telemetry.
/// Uses pure Chinese units in `zh_CN` so `validate_single_language_copy` rejects zero ASCII leaks.
pub(crate) fn format_reply_telemetry(
    char_count: usize,
    duration_ms: Option<u64>,
    locale: UiLocale,
) -> String {
    match (duration_ms, locale) {
        (Some(ms), UiLocale::ZhCn) if ms < 1_000 => {
            format!("{char_count} 字 · {ms} 毫秒")
        }
        (Some(ms), UiLocale::ZhCn) => {
            let secs = (ms as f64) / 1_000.0;
            format!("{char_count} 字 · {secs:.1} 秒")
        }
        (Some(ms), UiLocale::EnUs) if ms < 1_000 => {
            format!("{char_count} chars · {ms}ms")
        }
        (Some(ms), UiLocale::EnUs) => {
            let secs = (ms as f64) / 1_000.0;
            format!("{char_count} chars · {secs:.1}s")
        }
        (None, UiLocale::ZhCn) => format!("{char_count} 字"),
        (None, UiLocale::EnUs) => format!("{char_count} chars"),
    }
}

/// Apply OpenType tabular numerals (`tnum=1`) via Pango attributes without introducing custom CSS.
fn apply_tabular_numerals(label: &gtk4::Label) {
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrFontFeatures::new("tnum=1"));
    label.set_attributes(Some(&attrs));
}

/// Build a compact inline copy pill that copies via the GDK clipboard (plus the shell clipboard
/// event bus for history & toast sync) and shows brief `"Copied"` / `"已复制"` feedback using a
/// single click-triggered one-shot timer guarded by a weak button reference.
fn build_inline_copy_pill(
    label_text: &'static str,
    copied_label: &'static str,
    toast_msg: String,
    payload: String,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Button {
    let btn = gtk4::Button::with_label(label_text);
    btn.add_css_class("nd-chip");
    btn.set_cursor_from_name(Some("pointer"));
    btn.set_focus_on_click(false);
    btn.set_tooltip_text(Some(label_text));
    btn.update_property(&[gtk4::accessible::Property::Label(label_text)]);

    let feedback_gen = Rc::new(Cell::new(0u64));
    let tx_c = tx.clone();
    btn.connect_clicked(move |b| {
        if let Some(display) = gdk4::Display::default() {
            display.clipboard().set_text(&payload);
        }
        let _ = tx_c.send(UiEvent::CopyPlainText {
            text: payload.clone(),
            toast_label: Some(toast_msg.clone()),
        });

        let cur_gen = feedback_gen.get().wrapping_add(1);
        feedback_gen.set(cur_gen);
        b.set_label(copied_label);
        b.add_css_class("active");

        let weak_btn = b.downgrade();
        let gen_ref = Rc::clone(&feedback_gen);
        glib::timeout_add_local_once(Duration::from_millis(1400), move || {
            if gen_ref.get() != cur_gen {
                return;
            }
            if let Some(btn_live) = weak_btn.upgrade() {
                btn_live.set_label(label_text);
                btn_live.remove_css_class("active");
            }
        });
    });

    btn
}

#[allow(clippy::too_many_arguments)]
fn build_message_bubble(
    is_user: bool,
    show_role_header: bool,
    content: &str,
    reasoning: Option<&str>,
    is_live: bool,
    duration_ms: Option<u64>,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> (
    gtk4::Box,
    Option<gtk4::Label>,
    Option<gtk4::Label>,
    Option<gtk4::Expander>,
) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-ai-bubble");
    if is_user {
        card.add_css_class("user");
        card.set_halign(gtk4::Align::End);
        card.set_margin_start(48);
    }

    if show_role_header || is_live || !is_user {
        let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let role_lbl = gtk4::Label::new(Some(if is_user {
            tr(locale, "提问", "You")
        } else {
            tr(locale, "AI 回复", "Assistant")
        }));
        role_lbl.add_css_class("nd-overline");
        role_lbl.set_hexpand(true);
        role_lbl.set_halign(gtk4::Align::Start);
        if !show_role_header {
            role_lbl.set_text("");
        }
        hdr_row.append(&role_lbl);

        if is_live {
            let spinner = gtk4::Spinner::new();
            spinner.start();
            hdr_row.append(&spinner);
        } else if !is_user {
            let telemetry_text =
                format_reply_telemetry(content.chars().count(), duration_ms, locale);
            let telemetry_lbl = gtk4::Label::new(Some(&telemetry_text));
            telemetry_lbl.add_css_class("nd-caption");
            telemetry_lbl.set_halign(gtk4::Align::End);
            telemetry_lbl.set_valign(gtk4::Align::Center);
            apply_tabular_numerals(&telemetry_lbl);
            hdr_row.append(&telemetry_lbl);
        }
        card.append(&hdr_row);
    }

    let mut think_lbl_out = None;
    let mut think_exp_out = None;
    if let Some(think) = reasoning
        && (is_live || !think.trim().is_empty())
    {
        let exp = gtk4::Expander::new(Some(tr(locale, "思考过程", "Reasoning")));
        let think_scroll = gtk4::ScrolledWindow::new();
        think_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        think_scroll.set_max_content_height(160);
        think_scroll.set_propagate_natural_height(true);

        let think_lbl = gtk4::Label::new(Some(think.trim()));
        think_lbl.add_css_class("nd-caption");
        think_lbl.set_wrap(true);
        think_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        think_lbl.set_xalign(0.0);
        think_scroll.set_child(Some(&think_lbl));
        exp.set_child(Some(&think_scroll));

        let has_think = !think.trim().is_empty();
        exp.set_visible(has_think);
        exp.set_expanded(is_live && has_think && content.trim().is_empty());
        card.append(&exp);

        if is_live {
            think_lbl_out = Some(think_lbl);
            think_exp_out = Some(exp);
        }
    }

    if is_user {
        let (prompt_body, hw_diag_opt) = split_user_hw_diagnostics_context(content);
        if !prompt_body.is_empty() || hw_diag_opt.is_none() {
            let body_lbl = gtk4::Label::new(Some(prompt_body));
            body_lbl.set_use_markup(false);
            body_lbl.set_selectable(true);
            body_lbl.set_wrap(true);
            body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            body_lbl.set_xalign(0.0);
            card.append(&body_lbl);
        }
        if let Some(diag_md) = hw_diag_opt {
            let exp = gtk4::Expander::new(Some(tr(
                locale,
                "已附带脱敏硬件诊断报告",
                "Attached Sanitized Hardware Diagnostics",
            )));
            exp.set_expanded(false);
            let diag_scroll = gtk4::ScrolledWindow::new();
            diag_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
            diag_scroll.set_max_content_height(180);
            diag_scroll.set_propagate_natural_height(true);

            let diag_lbl = gtk4::Label::new(Some(diag_md));
            diag_lbl.add_css_class("nd-caption");
            diag_lbl.add_css_class("nd-user-content");
            diag_lbl.set_use_markup(false);
            diag_lbl.set_selectable(true);
            diag_lbl.set_wrap(true);
            diag_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            diag_lbl.set_xalign(0.0);
            diag_scroll.set_child(Some(&diag_lbl));
            exp.set_child(Some(&diag_scroll));
            card.append(&exp);
        }
        return (card, None, think_lbl_out, think_exp_out);
    }

    if is_live {
        let body_lbl = gtk4::Label::new(Some(content));
        body_lbl.set_use_markup(false);
        body_lbl.set_selectable(true);
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
        return (card, Some(body_lbl), think_lbl_out, think_exp_out);
    }

    let segments = split_content_segments(content);
    if segments.is_empty() {
        let body_lbl = gtk4::Label::new(Some(content));
        body_lbl.set_use_markup(false);
        body_lbl.set_selectable(true);
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
    } else {
        for seg in segments {
            match seg {
                ContentSegment::Text(txt) => {
                    let lbl = gtk4::Label::new(Some(&txt));
                    lbl.set_use_markup(false);
                    lbl.set_selectable(true);
                    lbl.set_wrap(true);
                    lbl.set_wrap_mode(pango::WrapMode::WordChar);
                    lbl.set_xalign(0.0);
                    card.append(&lbl);
                }
                ContentSegment::Code(code) => {
                    let code_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    code_box.add_css_class("nd-code-preview");
                    let code_lbl = gtk4::Label::new(Some(&code));
                    code_lbl.set_use_markup(false);
                    code_lbl.set_selectable(true);
                    code_lbl.set_wrap(true);
                    code_lbl.set_wrap_mode(pango::WrapMode::Char);
                    code_lbl.set_xalign(0.0);
                    code_lbl.set_hexpand(true);

                    let copy_code_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
                    copy_code_btn.add_css_class("nd-icon-btn");
                    copy_code_btn.set_cursor_from_name(Some("pointer"));
                    copy_code_btn.set_valign(gtk4::Align::Start);
                    copy_code_btn.set_focus_on_click(false);
                    let tip = tr(locale, "复制代码", "Copy Code");
                    copy_code_btn.set_tooltip_text(Some(tip));
                    copy_code_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let toast_msg =
                        tr(locale, "已复制代码片段", "Copied code block").to_string();
                    let tx_c = tx.clone();
                    copy_code_btn.connect_clicked(move |_| {
                        let _ = tx_c.send(UiEvent::CopyPlainText {
                            text: code.clone(),
                            toast_label: Some(toast_msg.clone()),
                        });
                    });

                    code_box.append(&code_lbl);
                    code_box.append(&copy_code_btn);
                    card.append(&code_box);
                }
            }
        }
    }

    let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    actions_row.set_halign(gtk4::Align::Start);
    actions_row.set_margin_top(2);

    let copy_reply_pill = build_inline_copy_pill(
        tr(locale, "复制回复", "Copy Reply"),
        tr(locale, "已复制", "Copied"),
        tr(locale, "已复制 AI 回复", "Copied AI reply").to_string(),
        content.to_string(),
        tx,
    );
    actions_row.append(&copy_reply_pill);

    if let Some(first_code) = extract_first_code_block(content) {
        let copy_code_pill = build_inline_copy_pill(
            tr(locale, "复制代码", "Copy Code"),
            tr(locale, "已复制", "Copied"),
            tr(locale, "已复制代码片段", "Copied code block").to_string(),
            first_code,
            tx,
        );
        actions_row.append(&copy_code_pill);
    }
    card.append(&actions_row);

    (card, None, think_lbl_out, think_exp_out)
}
