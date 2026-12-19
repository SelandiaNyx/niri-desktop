//! Scrollable conversation viewport, streaming token coalescer, fenced code extraction, and
//! starter/error cards for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`AiChatView`]: `GtkScrolledWindow` message list, empty-state welcome + starter chips,
//!   live streaming delta coalescing (`33ms`), collapsible reasoning & hardware diagnostics blocks,
//!   fenced Markdown code block extraction ([`split_content_segments`]), Copy Code / Copy Reply
//!   dispatch, and error Retry banner.
//! - [`localize_default_conv_title`] for pure single-language session titles.
//!
//! ## What This Module Does NOT Own
//! - Endpoint/model settings panel (`settings_panel.rs`).
//! - Quick context attachment chips & off-thread diagnostics worker (`context_chips.rs`).
//! - Layer-Shell window setup, prompt `TextView`, or `AiDrawerSurface` public API (`mod.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{AiMessageRow, AiSessionManager};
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

        for msg in rows {
            if msg.role == "system" {
                continue;
            }
            let is_user = msg.role == "user";
            let (bubble, _, _, _) =
                build_message_bubble(is_user, &msg.content, None, false, loc, params.ui_tx);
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
                &live_text,
                Some(reasoning.as_str()),
                true,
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
    empty_card.add_css_class("nyx-preview-pane");
    empty_card.set_margin_top(24);
    let welcome = gtk4::Label::new(Some(tr(
        loc,
        "夜序原生 AI 助手已就绪",
        "Selandia Native AI Assistant Ready",
    )));
    welcome.add_css_class("nyx-section-title");
    welcome.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(tr(
        loc,
        "支持本地 Ollama 与 OpenAI、Gemini、DeepSeek 流式对话；可一键附带剪贴板或脱敏硬件诊断上下文。",
        "Supports local Ollama and OpenAI, Gemini, DeepSeek streaming with one-click clipboard and sanitized diagnostics context.",
    )));
    sub.add_css_class("nyx-caption");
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
        chip.add_css_class("nyx-chip");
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
    cfg_cta.add_css_class("nyx-action-btn");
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
    err_card.add_css_class("nyx-notif-card");
    err_card.add_css_class("critical");
    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hdr = gtk4::Label::new(Some(tr(loc, "请求未完成", "Request Failed")));
    hdr.add_css_class("nyx-overline");
    hdr.set_hexpand(true);
    hdr.set_halign(gtk4::Align::Start);
    let retry_btn = gtk4::Button::with_label(tr(loc, "重试", "Retry"));
    retry_btn.add_css_class("nyx-action-btn");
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
    body.add_css_class("nyx-caption");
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

pub(crate) fn split_content_segments(text: &str) -> Vec<ContentSegment> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut cur_text = String::new();
    let mut cur_code = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                if !cur_code.trim().is_empty() {
                    out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
                }
                cur_code.clear();
                in_fence = false;
            } else {
                if !cur_text.trim().is_empty() {
                    out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
                }
                cur_text.clear();
                in_fence = true;
            }
        } else if in_fence {
            cur_code.push_str(line);
            cur_code.push('\n');
        } else {
            cur_text.push_str(line);
            cur_text.push('\n');
        }
    }
    if in_fence && !cur_code.trim().is_empty() {
        out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
    } else if !cur_text.trim().is_empty() {
        out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
    }
    out
}

fn build_message_bubble(
    is_user: bool,
    content: &str,
    reasoning: Option<&str>,
    is_live: bool,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> (
    gtk4::Box,
    Option<gtk4::Label>,
    Option<gtk4::Label>,
    Option<gtk4::Expander>,
) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nyx-ai-bubble");
    if is_user {
        card.add_css_class("user");
        card.set_halign(gtk4::Align::End);
        card.set_margin_start(48);
    }

    let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let role_lbl = gtk4::Label::new(Some(if is_user {
        tr(locale, "提问", "You")
    } else {
        tr(locale, "AI 回复", "Assistant")
    }));
    role_lbl.add_css_class("nyx-overline");
    role_lbl.set_hexpand(true);
    role_lbl.set_halign(gtk4::Align::Start);
    hdr_row.append(&role_lbl);

    if is_live {
        let spinner = gtk4::Spinner::new();
        spinner.start();
        hdr_row.append(&spinner);
    } else if !is_user {
        let copy_reply_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
        copy_reply_btn.add_css_class("nyx-icon-btn");
        copy_reply_btn.set_cursor_from_name(Some("pointer"));
        copy_reply_btn.set_focus_on_click(false);
        let tip = tr(locale, "复制回复", "Copy Reply");
        copy_reply_btn.set_tooltip_text(Some(tip));
        copy_reply_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
        let full = content.to_string();
        let toast_msg = tr(locale, "已复制 AI 回复", "Copied AI reply").to_string();
        let tx_c = tx.clone();
        copy_reply_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::CopyPlainText {
                text: full.clone(),
                toast_label: Some(toast_msg.clone()),
            });
        });
        hdr_row.append(&copy_reply_btn);
    }
    card.append(&hdr_row);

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
        think_lbl.add_css_class("nyx-caption");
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
            diag_lbl.add_css_class("nyx-caption");
            diag_lbl.add_css_class("nyx-user-content");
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
                    code_box.add_css_class("nyx-code-preview");
                    let code_lbl = gtk4::Label::new(Some(&code));
                    code_lbl.set_use_markup(false);
                    code_lbl.set_selectable(true);
                    code_lbl.set_wrap(true);
                    code_lbl.set_wrap_mode(pango::WrapMode::Char);
                    code_lbl.set_xalign(0.0);
                    code_lbl.set_hexpand(true);

                    let copy_code_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
                    copy_code_btn.add_css_class("nyx-icon-btn");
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

    (card, None, think_lbl_out, think_exp_out)
}
