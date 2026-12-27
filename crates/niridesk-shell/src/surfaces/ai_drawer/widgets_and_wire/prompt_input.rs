//! Prompt input widgets, Send/Stop button synchronization, and weak-reference submission/key
//! wiring for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - [`PromptInputWidgets`] and [`build_prompt_input_widgets`]: scrolled `TextView`, Send/Stop
//!   button, and shortcut hint caption.
//! - [`resolve_effective_prompt`]: localized default prompt fallback when submitting empty text
//!   with diagnostic context chips selected.
//! - [`PromptWireCtx`] and [`wire_prompt_submission_and_keys`]: submit/cancel dispatch, IME
//!   preedit-safe `Enter`/`Shift+Enter` handling, and `Up` arrow prompt/chip recall.
//! - [`sync_send_or_stop_button`]: keeps label, CSS classes, tooltip, and accessible label aligned.
//!
//! ## What This Module Does NOT Own
//! - Window-level `Esc`/`Ctrl+N`/`Ctrl+L` shortcuts (`window_keys.rs`).
//! - Header toolbar or session dropdown (`header_and_sessions.rs`).
//! - Context chip data loading or hardware diagnostics workers (`super::super::context_chips`).
//!
//! ## Reference-Cycle Safety
//! Submission closures and `EventControllerKey` callbacks downgrade `prompt_view` and
//! `send_or_stop_btn` (`downgrade()` / `upgrade()`) so `TextView -> Controller -> TextView`
//! strong reference cycles cannot form.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AiCancelHandle;
use niridesk_sys::text_sanitize::sanitize_multiline;
use tokio::sync::mpsc::UnboundedSender;

use super::super::context_chips::{AiContextChips, LastUserPrompt};
use crate::state::UiEvent;

pub(in super::super) struct PromptInputWidgets {
    pub input_row: gtk4::Box,
    pub prompt_view: gtk4::TextView,
    pub send_or_stop_btn: gtk4::Button,
    pub hint_label: gtk4::Label,
}

pub(in super::super) fn build_prompt_input_widgets(loc: UiLocale) -> PromptInputWidgets {
    let prompt_scroller = gtk4::ScrolledWindow::new();
    prompt_scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    prompt_scroller.set_min_content_height(54);
    prompt_scroller.set_max_content_height(108);
    prompt_scroller.set_hexpand(true);

    let prompt_view = gtk4::TextView::new();
    prompt_view.add_css_class("nd-omniray-entry");
    prompt_view.set_accepts_tab(false);
    prompt_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    prompt_view.set_top_margin(8);
    prompt_view.set_bottom_margin(8);
    prompt_view.set_left_margin(10);
    prompt_view.set_right_margin(10);
    prompt_scroller.set_child(Some(&prompt_view));

    let input_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let send_or_stop_btn = gtk4::Button::with_label(tr(loc, "发送", "Send"));
    send_or_stop_btn.add_css_class("nd-action-btn");
    send_or_stop_btn.set_cursor_from_name(Some("pointer"));
    send_or_stop_btn.set_valign(gtk4::Align::Fill);
    send_or_stop_btn.set_focus_on_click(false);
    sync_send_or_stop_button(&send_or_stop_btn, false, loc);

    input_row.append(&prompt_scroller);
    input_row.append(&send_or_stop_btn);

    let hint_label = gtk4::Label::new(Some(tr(
        loc,
        "Enter 发送 · Shift+Enter 换行 · ↑ 召回上条 · Ctrl+L 聚焦 · Ctrl+N 新对话 · Esc 停止/关闭",
        "Enter Send · Shift+Enter Newline · ↑ Recall · Ctrl+L Focus · Ctrl+N New · Esc Stop/Close",
    )));
    hint_label.add_css_class("nd-caption");
    hint_label.set_halign(gtk4::Align::Start);

    PromptInputWidgets {
        input_row,
        prompt_view,
        send_or_stop_btn,
        hint_label,
    }
}

pub(in super::super) struct PromptWireCtx<'a> {
    pub prompt_view: &'a gtk4::TextView,
    pub send_or_stop_btn: &'a gtk4::Button,
    pub chips: &'a AiContextChips,
    pub connecting: &'a Rc<Cell<bool>>,
    pub active_cancel: &'a Rc<RefCell<Option<AiCancelHandle>>>,
    pub last_user_prompt: &'a LastUserPrompt,
    pub locale: &'a Rc<Cell<UiLocale>>,
    pub ui_tx: &'a UnboundedSender<UiEvent>,
}

/// Resolve the prompt sent to the backend, stripping Bidi/invisible format characters and
/// non-`\n`/`\t` controls (while normalizing `\r\n`/`\r` to `\n`) before checking visibility and
/// trimming, and substituting localized diagnostic instructions (or an empty string when no
/// diagnostic chip is active) if nothing visible remains.
pub(super) fn resolve_effective_prompt(
    raw: &str,
    attach_sys_diag: bool,
    attach_hw_diag: bool,
    loc: UiLocale,
) -> String {
    let cleaned = sanitize_multiline(raw, usize::MAX);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        if attach_hw_diag {
            tr(
                loc,
                "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。",
                "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations.",
            )
            .to_string()
        } else if attach_sys_diag {
            tr(
                loc,
                "请分析当前系统与桌面运行状态并给出优化建议。",
                "Analyze the current desktop and hardware status and suggest optimizations.",
            )
            .to_string()
        } else {
            String::new()
        }
    } else {
        trimmed.to_string()
    }
}

pub(in super::super) fn wire_prompt_submission_and_keys(ctx: PromptWireCtx<'_>) {
    let PromptWireCtx {
        prompt_view,
        send_or_stop_btn,
        chips,
        connecting,
        active_cancel,
        last_user_prompt,
        locale,
        ui_tx,
    } = ctx;
    // Weak handles prevent `TextView -> EventControllerKey -> TextView` strong reference cycles.
    let submit_prompt = {
        let pv_weak = prompt_view.downgrade();
        let chips_c = chips.clone();
        let conn_ref = Rc::clone(connecting);
        let cancel_ref = Rc::clone(active_cancel);
        let send_btn_weak = send_or_stop_btn.downgrade();
        let last_prompt = Rc::clone(last_user_prompt);
        let loc_ref = Rc::clone(locale);
        let tx = ui_tx.clone();
        move || {
            let Some(pv) = pv_weak.upgrade() else {
                return;
            };
            if conn_ref.get() || cancel_ref.borrow().is_some() {
                let _ = tx.send(UiEvent::AiCancelStream);
                let _ = pv.grab_focus();
                return;
            }
            let buf = pv.buffer();
            let raw = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            let (attach_clip, attach_sys_diag, attach_hw_diag) = chips_c.selection_flags();

            let cur_loc = loc_ref.get();
            let effective_prompt =
                resolve_effective_prompt(&raw, attach_sys_diag, attach_hw_diag, cur_loc);
            if effective_prompt.is_empty() {
                let _ = pv.grab_focus();
                return;
            }
            buf.set_text("");
            *last_prompt.borrow_mut() = Some((
                effective_prompt.clone(),
                attach_clip,
                attach_sys_diag,
                attach_hw_diag,
            ));
            let send_btn_cb = send_btn_weak.clone();
            chips_c.submit_with_context(
                effective_prompt,
                attach_clip,
                attach_sys_diag,
                attach_hw_diag,
                &conn_ref,
                || {
                    if let Some(btn) = send_btn_cb.upgrade() {
                        sync_send_or_stop_button(&btn, true, cur_loc);
                    }
                },
            );
            let _ = pv.grab_focus();
        }
    };

    {
        let sp = submit_prompt.clone();
        send_or_stop_btn.connect_clicked(move |_| sp());
    }

    // Prompt view key handler (`Enter` sends outside IME preedit; `Shift+Enter` newline; `Up` recall)
    let preedit_active = Rc::new(Cell::new(false));
    {
        let pre_flag = Rc::clone(&preedit_active);
        prompt_view.connect_preedit_changed(move |_, preedit| {
            pre_flag.set(!preedit.is_empty());
        });
    }
    {
        let sp = submit_prompt;
        let pv_weak = prompt_view.downgrade();
        let last_prompt_ref = Rc::clone(last_user_prompt);
        let chips_c = chips.clone();
        let pre_flag = Rc::clone(&preedit_active);
        let prompt_keys = gtk4::EventControllerKey::new();
        prompt_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        prompt_keys.connect_key_pressed(move |_, keyval, _, state| {
            if pre_flag.get() {
                return glib::Propagation::Proceed;
            }
            let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);
            let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
            if (keyval == gdk4::Key::Return || keyval == gdk4::Key::KP_Enter) && !ctrl {
                if shift {
                    if let Some(pv) = pv_weak.upgrade() {
                        pv.buffer().insert_at_cursor("\n");
                    }
                } else {
                    sp();
                }
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Up
                && !ctrl
                && !shift
                && let Some(pv) = pv_weak.upgrade()
            {
                let buf = pv.buffer();
                if buf.char_count() == 0 {
                    let prev = last_prompt_ref.borrow().clone();
                    if let Some((prev_txt, prev_clip, prev_diag, prev_hw)) = prev {
                        buf.set_text(&prev_txt);
                        let end = buf.end_iter();
                        buf.place_cursor(&end);
                        chips_c.apply_recall_flags(prev_clip, prev_diag, prev_hw);
                        return glib::Propagation::Stop;
                    }
                }
            }
            glib::Propagation::Proceed
        });
        prompt_view.add_controller(prompt_keys);
    }
}

pub(crate) fn sync_send_or_stop_button(btn: &gtk4::Button, streaming: bool, loc: UiLocale) {
    if streaming {
        btn.set_label(tr(loc, "停止", "Stop"));
        btn.add_css_class("destructive");
        btn.remove_css_class("primary");
        let tip = tr(loc, "停止生成 (Esc)", "Stop generating (Esc)");
        btn.set_tooltip_text(Some(tip));
        btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    } else {
        btn.set_label(tr(loc, "发送", "Send"));
        btn.remove_css_class("destructive");
        btn.add_css_class("primary");
        let tip = tr(loc, "发送消息 (Enter)", "Send message (Enter)");
        btn.set_tooltip_text(Some(tip));
        btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
    }
}
