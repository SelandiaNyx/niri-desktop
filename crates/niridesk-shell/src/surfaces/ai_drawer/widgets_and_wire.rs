//! Header/dropdown/prompt widget builders, weak-reference keyboard & submit wiring, and bounded
//! reply-duration cache helpers for `AiDrawerSurface`.
//!
//! ## What This Module Owns
//! - [`build_header_row`]: title bar, New Chat (`Ctrl+N`), two-step Delete confirmation (using a
//!   weak widget handle inside the 3-second disarm timer), and Close button.
//! - [`build_session_dropdown`]: ellipsized searchable conversation selector.
//! - [`build_prompt_input_widgets`] and [`wire_prompt_submission_and_keys`]: prompt `TextView`,
//!   Send/Stop button, shortcut hint label, IME-safe `Enter`/`Shift+Enter`/`Up` recall handling.
//! - [`install_window_key_controller`]: `Esc` progressive cancel/close, `Ctrl+N`, `Ctrl+L`.
//! - [`record_reply_duration`] and [`MAX_REPLY_DURATIONS_CACHE`] bounding per-session telemetry.
//! - [`sync_send_or_stop_button`] keeping label, CSS classes, tooltip, and a11y label aligned.
//!
//! ## What This Module Does NOT Own
//! - Layer-Shell window lifecycle or public `AiDrawerSurface` methods (`mod.rs`).
//! - Streaming message rendering (`chat_view.rs`), settings (`settings_panel.rs`), or context
//!   chips (`context_chips.rs`).
//!
//! ## Reference-Cycle & Memory Safety
//! All `EventControllerKey` callbacks and deferred disarm timers downgrade GTK widget handles
//! (`downgrade()` / `upgrade()`) so `Window -> Controller -> Window`, `TextView -> Controller ->
//! TextView`, and timer closures never retain strong reference cycles.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::AiCancelHandle;
use tokio::sync::mpsc::UnboundedSender;

use super::context_chips::{AiContextChips, LastUserPrompt};
use super::settings_panel::AiSettingsPanel;
use crate::state::UiEvent;

/// Upper bound on cached assistant message durations inside a single daemon session.
pub(super) const MAX_REPLY_DURATIONS_CACHE: usize = 256;

/// Insert a completed assistant reply duration while keeping the map bounded at
/// [`MAX_REPLY_DURATIONS_CACHE`], evicting the smallest (oldest) `message_id` when full.
pub(super) fn record_reply_duration(map: &mut HashMap<i64, u64>, message_id: i64, elapsed_ms: u64) {
    if map.len() >= MAX_REPLY_DURATIONS_CACHE
        && !map.contains_key(&message_id)
        && let Some(&oldest_id) = map.keys().min()
    {
        map.remove(&oldest_id);
    }
    map.insert(message_id, elapsed_ms);
}

pub(super) struct HeaderWidgets {
    pub row: gtk4::Box,
    pub title_label: gtk4::Label,
    pub new_chat_btn: gtk4::Button,
    pub delete_chat_btn: gtk4::Button,
    pub close_btn: gtk4::Button,
}

pub(super) fn build_header_row(
    loc: UiLocale,
    locale: &Rc<Cell<UiLocale>>,
    active_conversation_id: &Rc<RefCell<Option<String>>>,
    delete_armed: &Rc<Cell<bool>>,
    delete_arm_timer: &Rc<RefCell<Option<glib::SourceId>>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> HeaderWidgets {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title_label = gtk4::Label::new(Some(tr(loc, "AI 智能助手", "AI Assistant")));
    title_label.add_css_class("nd-section-title");
    title_label.set_hexpand(true);
    title_label.set_halign(gtk4::Align::Start);

    let new_chat_btn = gtk4::Button::with_label(tr(loc, "新建对话", "New Chat"));
    new_chat_btn.add_css_class("nd-action-btn");
    new_chat_btn.set_cursor_from_name(Some("pointer"));
    new_chat_btn.set_focus_on_click(false);
    new_chat_btn.set_tooltip_text(Some(tr(
        loc,
        "新建对话会话 (Ctrl+N)",
        "Start a new conversation (Ctrl+N)",
    )));
    {
        let tx = ui_tx.clone();
        new_chat_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::AiNewConversation);
        });
    }

    let delete_chat_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
    delete_chat_btn.add_css_class("nd-icon-btn");
    delete_chat_btn.set_cursor_from_name(Some("pointer"));
    delete_chat_btn.set_focus_on_click(false);
    let delete_tip = tr(loc, "删除当前对话", "Delete current conversation");
    delete_chat_btn.set_tooltip_text(Some(delete_tip));
    delete_chat_btn.update_property(&[gtk4::accessible::Property::Label(delete_tip)]);
    {
        let tx = ui_tx.clone();
        let active_conv = Rc::clone(active_conversation_id);
        let armed = Rc::clone(delete_armed);
        let arm_timer = Rc::clone(delete_arm_timer);
        let loc_ref = Rc::clone(locale);
        delete_chat_btn.connect_clicked(move |btn| {
            let maybe_id = active_conv.borrow().clone();
            let Some(cid) = maybe_id else {
                return;
            };
            if armed.get() {
                if let Some(src) = arm_timer.borrow_mut().take() {
                    src.remove();
                }
                armed.set(false);
                btn.remove_css_class("destructive");
                let tip = tr(loc_ref.get(), "删除当前对话", "Delete current conversation");
                btn.set_tooltip_text(Some(tip));
                btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                let _ = tx.send(UiEvent::AiDeleteConversation(cid));
            } else {
                if let Some(src) = arm_timer.borrow_mut().take() {
                    src.remove();
                }
                armed.set(true);
                btn.add_css_class("destructive");
                let arm_tip = tr(
                    loc_ref.get(),
                    "再次点击确认删除",
                    "Click again to confirm delete",
                );
                btn.set_tooltip_text(Some(arm_tip));
                btn.update_property(&[gtk4::accessible::Property::Label(arm_tip)]);

                let btn_weak = btn.downgrade();
                let armed_c = Rc::clone(&armed);
                let timer_c = Rc::clone(&arm_timer);
                let loc_c = Rc::clone(&loc_ref);
                let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                    *timer_c.borrow_mut() = None;
                    armed_c.set(false);
                    if let Some(btn_alive) = btn_weak.upgrade() {
                        btn_alive.remove_css_class("destructive");
                        let tip = tr(loc_c.get(), "删除当前对话", "Delete current conversation");
                        btn_alive.set_tooltip_text(Some(tip));
                        btn_alive.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    }
                });
                *arm_timer.borrow_mut() = Some(src);
            }
        });
    }

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nd-icon-btn");
    close_btn.set_cursor_from_name(Some("pointer"));
    close_btn.set_focus_on_click(false);
    let close_tip = tr(loc, "关闭 (Esc)", "Close (Esc)");
    close_btn.set_tooltip_text(Some(close_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(close_tip)]);
    {
        let tx = ui_tx.clone();
        close_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::AiDrawer,
                action: SurfaceAction::Close,
            });
        });
    }

    row.append(&title_label);
    row.append(&new_chat_btn);
    row.append(&delete_chat_btn);
    row.append(&close_btn);

    HeaderWidgets {
        row,
        title_label,
        new_chat_btn,
        delete_chat_btn,
        close_btn,
    }
}

pub(super) fn build_session_dropdown(
    loc: UiLocale,
    suppress_session_signal: &Rc<Cell<bool>>,
    session_ids: &Rc<RefCell<Vec<String>>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> gtk4::DropDown {
    let session_dropdown = gtk4::DropDown::from_strings(&[tr(loc, "新对话", "New Chat")]);
    session_dropdown.set_hexpand(true);
    session_dropdown.set_enable_search(true);
    {
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
                let lbl = gtk4::Label::new(None);
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_xalign(0.0);
                lbl.set_ellipsize(pango::EllipsizeMode::End);
                lbl.set_max_width_chars(32);
                item.set_child(Some(&lbl));
            }
        });
        factory.connect_bind(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
                && let Some(str_obj) = item.item().and_downcast::<gtk4::StringObject>()
                && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
            {
                lbl.set_text(&str_obj.string());
            }
        });
        session_dropdown.set_factory(Some(&factory));
    }
    {
        let sup = Rc::clone(suppress_session_signal);
        let ids_ref = Rc::clone(session_ids);
        let tx = ui_tx.clone();
        session_dropdown.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let selected_cid = ids_ref.borrow().get(idx).cloned();
            if let Some(cid) = selected_cid {
                let _ = tx.send(UiEvent::AiSelectConversation(cid));
            }
        });
    }
    session_dropdown
}

pub(super) struct PromptInputWidgets {
    pub input_row: gtk4::Box,
    pub prompt_view: gtk4::TextView,
    pub send_or_stop_btn: gtk4::Button,
    pub hint_label: gtk4::Label,
}

pub(super) fn build_prompt_input_widgets(loc: UiLocale) -> PromptInputWidgets {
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

pub(super) struct PromptWireCtx<'a> {
    pub prompt_view: &'a gtk4::TextView,
    pub send_or_stop_btn: &'a gtk4::Button,
    pub chips: &'a AiContextChips,
    pub connecting: &'a Rc<Cell<bool>>,
    pub active_cancel: &'a Rc<RefCell<Option<AiCancelHandle>>>,
    pub last_user_prompt: &'a LastUserPrompt,
    pub locale: &'a Rc<Cell<UiLocale>>,
    pub ui_tx: &'a UnboundedSender<UiEvent>,
}

pub(super) fn wire_prompt_submission_and_keys(ctx: PromptWireCtx<'_>) {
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
            let raw = buf
                .text(&buf.start_iter(), &buf.end_iter(), false)
                .trim()
                .to_string();
            let (attach_clip, attach_sys_diag, attach_hw_diag) = chips_c.selection_flags();

            let cur_loc = loc_ref.get();
            let effective_prompt = if raw.is_empty() && attach_hw_diag {
                tr(
                    cur_loc,
                    "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。",
                    "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations.",
                )
                .to_string()
            } else if raw.is_empty() && attach_sys_diag {
                tr(
                    cur_loc,
                    "请分析当前系统与桌面运行状态并给出优化建议。",
                    "Analyze the current desktop and hardware status and suggest optimizations.",
                )
                .to_string()
            } else {
                raw
            };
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

pub(super) fn install_window_key_controller(
    window: &gtk4::ApplicationWindow,
    prompt_view: &gtk4::TextView,
    settings: &AiSettingsPanel,
    connecting: &Rc<Cell<bool>>,
    active_cancel: &Rc<RefCell<Option<AiCancelHandle>>>,
    ui_tx: &UnboundedSender<UiEvent>,
) {
    // Weak handles avoid `ApplicationWindow -> EventControllerKey -> ApplicationWindow` cycles.
    let win_weak = window.downgrade();
    let pv_weak = prompt_view.downgrade();
    let conn_ref = Rc::clone(connecting);
    let cancel_ref = Rc::clone(active_cancel);
    let tx = ui_tx.clone();
    let collapse_settings = settings.escape_collapser(prompt_view);
    let win_keys = gtk4::EventControllerKey::new();
    win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    win_keys.connect_key_pressed(move |_, keyval, _, state| {
        let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);

        if keyval == gdk4::Key::Escape {
            if let Some(win) = win_weak.upgrade()
                && GtkWindowExt::focus(&win)
                    .is_some_and(|w| w.ancestor(gtk4::Popover::static_type()).is_some())
            {
                return glib::Propagation::Proceed;
            }
            if collapse_settings() {
                return glib::Propagation::Stop;
            }
            if conn_ref.get() || cancel_ref.borrow().is_some() {
                let _ = tx.send(UiEvent::AiCancelStream);
            } else {
                let _ = tx.send(UiEvent::Surface {
                    surface: ShellSurface::AiDrawer,
                    action: SurfaceAction::Close,
                });
            }
            return glib::Propagation::Stop;
        }

        if ctrl && (keyval == gdk4::Key::n || keyval == gdk4::Key::N) {
            let _ = tx.send(UiEvent::AiNewConversation);
            return glib::Propagation::Stop;
        }

        if ctrl && (keyval == gdk4::Key::l || keyval == gdk4::Key::L) {
            if let Some(pv) = pv_weak.upgrade() {
                let _ = pv.grab_focus();
            }
            return glib::Propagation::Stop;
        }

        glib::Propagation::Proceed
    });
    window.add_controller(win_keys);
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
