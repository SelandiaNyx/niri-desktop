//! Header toolbar and searchable session dropdown builders for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - [`HeaderWidgets`] and [`build_header_row`]: title label, New Chat (`Ctrl+N`), two-step Delete
//!   confirmation button with a 3-second weak-ref disarm timer, and Close button.
//! - [`build_session_dropdown`]: ellipsized searchable conversation selector with signal
//!   suppression guard.
//!
//! ## What This Module Does NOT Own
//! - Prompt input widgets or keyboard controllers (`prompt_input.rs`, `window_keys.rs`).
//! - Session dropdown diffing/sync logic (`super::super::sync`).
//!
//! ## Reference-Cycle Safety
//! The deferred delete-confirmation disarm timer captures `btn.downgrade()` and checks `upgrade()`
//! before mutating styling, tooltips, or accessible labels, preventing timer-retained widget cycles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

pub(in super::super) struct HeaderWidgets {
    pub row: gtk4::Box,
    pub title_label: gtk4::Label,
    pub new_chat_btn: gtk4::Button,
    pub delete_chat_btn: gtk4::Button,
    pub close_btn: gtk4::Button,
}

pub(in super::super) fn build_header_row(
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
        let armed_destroy = Rc::clone(delete_armed);
        let timer_destroy = Rc::clone(delete_arm_timer);
        delete_chat_btn.connect_destroy(move |_| {
            armed_destroy.set(false);
            let pending = timer_destroy.borrow_mut().take();
            if let Some(src) = pending {
                src.remove();
            }
        });
    }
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
                let prev = arm_timer.borrow_mut().take();
                if let Some(src) = prev {
                    src.remove();
                }
                armed.set(false);
                btn.remove_css_class("destructive");
                let tip = tr(loc_ref.get(), "删除当前对话", "Delete current conversation");
                btn.set_tooltip_text(Some(tip));
                btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                let _ = tx.send(UiEvent::AiDeleteConversation(cid));
            } else {
                let prev = arm_timer.borrow_mut().take();
                if let Some(src) = prev {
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

/// Return `true` for the canonical 17 Unicode Bidi/BOM/ZWSP formatters, deliberately keeping
/// `U+200D` (ZWJ) so emoji ZWJ sequences in conversation titles render intact.
#[inline]
const fn is_bidi_or_zw_format_except_zwj(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize persisted/external conversation titles for single-line dropdown display, collapsing
/// whitespace *before* stripping remaining controls and Bidi/BOM/ZWSP formatters (preserving ZWJ).
fn sanitize_session_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_bidi_or_zw_format_except_zwj(ch) {
            continue;
        }
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

pub(in super::super) fn build_session_dropdown(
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
                let clean_title = sanitize_session_title(&str_obj.string());
                lbl.set_text(&clean_title);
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
