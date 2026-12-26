//! Welcome/error cards, inline copy pills, and message bubble builders for `ai_drawer/chat_view`.
//!
//! - **What this file owns**: `BubbleParams`, `build_empty_welcome_card`,
//!   `build_error_retry_card`, `build_inline_copy_pill`, and `build_message_bubble`.
//! - **Does NOT own**: Live flush scheduling (`mod.rs`) or Markdown parsing (`markdown_format`).
//! - **Lifecycle safety**: Downgrades `err_card` inside `retry_btn.connect_clicked` and button
//!   handles inside copy-pill feedback timers, and cancels pending copy-pill timers on destroy.
//! - **Display sanitization**: Strips the canonical 17 Unicode Bidi/BOM/ZWSP formatters (including
//!   `U+200D` ZWJ) and non-layout controls from external error/chat/code labels while keeping raw
//!   clipboard copy payloads intact.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use super::super::context_chips::{LastUserPrompt, split_user_hw_diagnostics_context};
use super::markdown_format::{
    ContentSegment, extract_first_code_block, format_reply_telemetry, split_content_segments,
};
use crate::state::UiEvent;

/// Return `true` for the canonical 17 Unicode Bidi/BOM/ZWSP formatters (`U+061C`,
/// `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`). Strips `U+200D`
/// (ZWJ) for full workspace-canonical parity; no `ai_drawer` test asserts emoji ZWJ preservation.
#[inline]
const fn is_bidi_or_zw_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Strip the canonical 17 Unicode Bidi/BOM/ZWSP formatters (including `U+200D`) and C0/C1 controls
/// (keeping `\n` and `\t`) for multi-line GTK labels. Borrows without allocation when `raw` is
/// already clean. `_preserve_zwj` is kept only for signature compatibility with `chat_view/mod.rs`.
pub(super) fn sanitize_multiline_display(raw: &str, _preserve_zwj: bool) -> Cow<'_, str> {
    let strip = |ch: char| {
        is_bidi_or_zw_format(ch) || (ch.is_control() && !matches!(ch, '\n' | '\t'))
    };
    if !raw.chars().any(strip) {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(raw.chars().filter(|&ch| !strip(ch)).collect())
}

/// Grouped parameters for [`build_message_bubble`].
pub(super) struct BubbleParams<'a> {
    pub is_user: bool,
    pub show_role_header: bool,
    pub content: &'a str,
    pub reasoning: Option<&'a str>,
    pub is_live: bool,
    pub duration_ms: Option<u64>,
    pub locale: UiLocale,
    pub tx: &'a UnboundedSender<UiEvent>,
}

pub(super) fn build_empty_welcome_card(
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

pub(super) fn build_error_retry_card(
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
        let card_weak = err_card.downgrade();
        retry_btn.connect_clicked(move |_| {
            *err_slot.borrow_mut() = None;
            let recalled = last_p.borrow().clone();
            if let Some((p, ac, ad, ahw)) = recalled {
                if let Some(card_c) = card_weak.upgrade() {
                    card_c.set_visible(false);
                }
                on_submit_prompt(p, ac, ad, ahw);
            }
        });
    }
    hdr_row.append(&hdr);
    hdr_row.append(&retry_btn);

    let err_clean = sanitize_multiline_display(err_text, false);
    let body = gtk4::Label::new(Some(err_clean.as_ref()));
    body.set_use_markup(false);
    body.add_css_class("nd-caption");
    body.set_selectable(true);
    body.set_wrap(true);
    body.set_wrap_mode(pango::WrapMode::WordChar);
    body.set_xalign(0.0);
    err_card.append(&hdr_row);
    err_card.append(&body);
    err_card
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
    let feedback_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let timer_destroy = Rc::clone(&feedback_timer);
        let gen_destroy = Rc::clone(&feedback_gen);
        btn.connect_destroy(move |_| {
            gen_destroy.set(gen_destroy.get().wrapping_add(1));
            let pending = timer_destroy.borrow_mut().take();
            if let Some(src) = pending {
                src.remove();
            }
        });
    }
    let tx_c = tx.clone();
    btn.connect_clicked(move |b| {
        if let Some(display) = gdk4::Display::default() {
            display.clipboard().set_text(&payload);
        }
        let _ = tx_c.send(UiEvent::CopyPlainText {
            text: payload.clone(),
            toast_label: Some(toast_msg.clone()),
        });

        let prev = feedback_timer.borrow_mut().take();
        if let Some(src) = prev {
            src.remove();
        }
        let cur_gen = feedback_gen.get().wrapping_add(1);
        feedback_gen.set(cur_gen);
        b.set_label(copied_label);
        b.add_css_class("active");

        let weak_btn = b.downgrade();
        let gen_ref = Rc::clone(&feedback_gen);
        let timer_cb = Rc::clone(&feedback_timer);
        let src = glib::timeout_add_local_once(Duration::from_millis(1400), move || {
            *timer_cb.borrow_mut() = None;
            if gen_ref.get() != cur_gen {
                return;
            }
            if let Some(btn_live) = weak_btn.upgrade() {
                btn_live.set_label(label_text);
                btn_live.remove_css_class("active");
            }
        });
        *feedback_timer.borrow_mut() = Some(src);
    });

    btn
}

pub(super) fn build_message_bubble(
    p: BubbleParams<'_>,
) -> (
    gtk4::Box,
    Option<gtk4::Label>,
    Option<gtk4::Label>,
    Option<gtk4::Expander>,
) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-ai-bubble");
    if p.is_user {
        card.add_css_class("user");
        card.set_halign(gtk4::Align::End);
        card.set_margin_start(48);
    }

    if p.show_role_header || p.is_live || !p.is_user {
        let hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let role_lbl = gtk4::Label::new(Some(if p.is_user {
            tr(p.locale, "提问", "You")
        } else {
            tr(p.locale, "AI 回复", "Assistant")
        }));
        role_lbl.add_css_class("nd-overline");
        role_lbl.set_hexpand(true);
        role_lbl.set_halign(gtk4::Align::Start);
        if !p.show_role_header {
            role_lbl.set_text("");
        }
        hdr_row.append(&role_lbl);

        if p.is_live {
            let spinner = gtk4::Spinner::new();
            spinner.start();
            hdr_row.append(&spinner);
        } else if !p.is_user {
            let telemetry_text =
                format_reply_telemetry(p.content.chars().count(), p.duration_ms, p.locale);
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
    if let Some(think) = p.reasoning
        && (p.is_live || !think.trim().is_empty())
    {
        let exp = gtk4::Expander::new(Some(tr(p.locale, "思考过程", "Reasoning")));
        let think_scroll = gtk4::ScrolledWindow::new();
        think_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        think_scroll.set_max_content_height(160);
        think_scroll.set_propagate_natural_height(true);

        let think_clean = sanitize_multiline_display(think.trim(), false);
        let think_lbl = gtk4::Label::new(Some(think_clean.as_ref()));
        think_lbl.set_use_markup(false);
        think_lbl.add_css_class("nd-caption");
        think_lbl.set_wrap(true);
        think_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        think_lbl.set_xalign(0.0);
        think_scroll.set_child(Some(&think_lbl));
        exp.set_child(Some(&think_scroll));

        let has_think = !think_clean.is_empty();
        exp.set_visible(has_think);
        exp.set_expanded(
            p.is_live && has_think && sanitize_multiline_display(p.content, false).trim().is_empty(),
        );
        card.append(&exp);

        if p.is_live {
            think_lbl_out = Some(think_lbl);
            think_exp_out = Some(exp);
        }
    }

    if p.is_user {
        let (prompt_body, hw_diag_opt) = split_user_hw_diagnostics_context(p.content);
        if !prompt_body.is_empty() || hw_diag_opt.is_none() {
            let prompt_clean = sanitize_multiline_display(prompt_body, false);
            let body_lbl = gtk4::Label::new(Some(prompt_clean.as_ref()));
            body_lbl.set_use_markup(false);
            body_lbl.set_selectable(true);
            body_lbl.set_wrap(true);
            body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            body_lbl.set_xalign(0.0);
            card.append(&body_lbl);
        }
        if let Some(diag_md) = hw_diag_opt {
            let exp = gtk4::Expander::new(Some(tr(
                p.locale,
                "已附带脱敏硬件诊断报告",
                "Attached Sanitized Hardware Diagnostics",
            )));
            exp.set_expanded(false);
            let diag_scroll = gtk4::ScrolledWindow::new();
            diag_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
            diag_scroll.set_max_content_height(180);
            diag_scroll.set_propagate_natural_height(true);

            let diag_clean = sanitize_multiline_display(diag_md, false);
            let diag_lbl = gtk4::Label::new(Some(diag_clean.as_ref()));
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

    if p.is_live {
        let live_clean = sanitize_multiline_display(p.content, false);
        let body_lbl = gtk4::Label::new(Some(live_clean.as_ref()));
        body_lbl.set_use_markup(false);
        body_lbl.set_selectable(true);
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
        return (card, Some(body_lbl), think_lbl_out, think_exp_out);
    }

    let segments = split_content_segments(p.content);
    if segments.is_empty() {
        let body_clean = sanitize_multiline_display(p.content, false);
        let body_lbl = gtk4::Label::new(Some(body_clean.as_ref()));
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
                    let txt_clean = sanitize_multiline_display(&txt, false);
                    let lbl = gtk4::Label::new(Some(txt_clean.as_ref()));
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
                    // Drop the borrowed `Cow` before `code` is moved into the copy button closure.
                    let code_lbl = {
                        let code_clean = sanitize_multiline_display(&code, false);
                        gtk4::Label::new(Some(code_clean.as_ref()))
                    };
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
                    let tip = tr(p.locale, "复制代码", "Copy Code");
                    copy_code_btn.set_tooltip_text(Some(tip));
                    copy_code_btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let toast_msg =
                        tr(p.locale, "已复制代码片段", "Copied code block").to_string();
                    let tx_c = p.tx.clone();
                    copy_code_btn.connect_clicked(move |_| {
                        if let Some(display) = gdk4::Display::default() {
                            display.clipboard().set_text(&code);
                        }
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
        tr(p.locale, "复制回复", "Copy Reply"),
        tr(p.locale, "已复制", "Copied"),
        tr(p.locale, "已复制 AI 回复", "Copied AI reply").to_string(),
        p.content.to_string(),
        p.tx,
    );
    actions_row.append(&copy_reply_pill);

    if let Some(first_code) = extract_first_code_block(p.content) {
        let copy_code_pill = build_inline_copy_pill(
            tr(p.locale, "复制代码", "Copy Code"),
            tr(p.locale, "已复制", "Copied"),
            tr(p.locale, "已复制代码片段", "Copied code block").to_string(),
            first_code,
            p.tx,
        );
        actions_row.append(&copy_code_pill);
    }
    card.append(&actions_row);

    (card, None, think_lbl_out, think_exp_out)
}
