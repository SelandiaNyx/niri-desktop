//! Toast card rendering, incremental signature reuse, OTP copy pills, and Bidi/control text
//! sanitization.
//!
//! - **What this file owns**: [`sanitize_toast_text`], [`render_toast_cards`], and
//!   [`build_toast_card`].
//! - **Does NOT own**: Toast queue timers (`mod.rs`) or layer unmap/reclaim (`lifecycle.rs`).
//! - **Safety boundaries**: Strips ASCII/Unicode control chars and Unicode Bidi overrides/isolates
//!   before populating GTK labels or buttons; keeps raw `item.summary`/`item.body` for OTP parsing.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use tokio::sync::mpsc::UnboundedSender;

use super::ToastItem;
use crate::notifications_dbus::NotificationCloseReason;
use crate::state::UiEvent;

/// Strip Unicode Bidi spoofing marks and control chars from untrusted D-Bus notification text and
/// truncate to `max_chars` Unicode scalar values.
pub(super) fn sanitize_toast_text(s: &str, max_chars: usize, single_line: bool) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars.saturating_mul(4)));
    let mut count = 0_usize;
    let mut prev_space = false;
    for ch in s.chars() {
        if count >= max_chars {
            break;
        }
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        if single_line {
            // Check whitespace before control so VT/FF/NEL and all Unicode WS map to `' '`.
            if ch.is_whitespace() {
                if !prev_space {
                    out.push(' ');
                    count += 1;
                    prev_space = true;
                }
            } else if !ch.is_control() {
                out.push(ch);
                count += 1;
                prev_space = false;
            }
        } else if ch == '\n' {
            out.push('\n');
            count += 1;
        } else if !ch.is_control() {
            out.push(ch);
            count += 1;
        }
    }
    out
}

/// Sanitize and trim a toast action button label, returning `None` if empty/whitespace/Bidi-only.
pub(super) fn sanitize_action_label(lbl: &str) -> Option<String> {
    let cleaned = sanitize_toast_text(lbl.trim(), 32, true);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn toast_item_sig(item: &ToastItem, loc: UiLocale) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    item.db_id.hash(&mut h);
    item.external_id.hash(&mut h);
    item.app_name.hash(&mut h);
    item.summary.hash(&mut h);
    item.body.hash(&mut h);
    item.urgency.hash(&mut h);
    item.actions.hash(&mut h);
    h.finish()
}

pub(super) fn render_toast_cards(
    stack_box: &gtk4::Box,
    items: &VecDeque<ToastItem>,
    rendered_cards: &Rc<RefCell<HashMap<u32, (u64, gtk4::Box)>>>,
    loc: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let desired: Vec<(u32, u64)> = items
        .iter()
        .map(|it| (it.external_id, toast_item_sig(it, loc)))
        .collect();

    let mut cards_map = rendered_cards.borrow_mut();
    let stale_ids: Vec<u32> = cards_map
        .iter()
        .filter(|(ext_id, (old_sig, _))| {
            !desired
                .iter()
                .any(|(d_id, d_sig)| d_id == *ext_id && d_sig == old_sig)
        })
        .map(|(ext_id, _)| *ext_id)
        .collect();
    for id in stale_ids {
        if let Some((_, old_card)) = cards_map.remove(&id) {
            stack_box.remove(&old_card);
        }
    }

    let mut prev_card: Option<gtk4::Box> = None;
    for (item, &(_, sig)) in items.iter().zip(desired.iter()) {
        let card = if let Some((_, existing)) = cards_map.get(&item.external_id) {
            existing.clone()
        } else {
            let built = build_toast_card(item, loc, tx);
            stack_box.append(&built);
            cards_map.insert(item.external_id, (sig, built.clone()));
            built
        };
        stack_box.reorder_child_after(
            &card,
            prev_card
                .as_ref()
                .map(|c| c.upcast_ref::<gtk4::Widget>()),
        );
        prev_card = Some(card);
    }
}

pub(super) fn build_toast_card(
    item: &ToastItem,
    loc: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nd-toast");
    if item.urgency >= 2 {
        card.add_css_class("critical");
    }
    card.set_size_request(360, -1);
    card.set_hexpand(false);
    card.set_halign(gtk4::Align::End);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let clean_app = sanitize_toast_text(item.app_name.trim(), 64, true);
    let app_trimmed = clean_app.trim();
    let app_lbl = gtk4::Label::new(Some(if app_trimmed.is_empty() {
        tr(loc, "系统通知", "Notification")
    } else {
        app_trimmed
    }));
    app_lbl.add_css_class("nd-overline");
    if !app_trimmed.is_empty() {
        app_lbl.add_css_class("nd-user-content");
    }
    app_lbl.set_hexpand(true);
    app_lbl.set_halign(gtk4::Align::Start);
    app_lbl.set_width_chars(1);
    app_lbl.set_max_width_chars(24);
    app_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nd-icon-btn");
    close_btn.set_focusable(false);
    close_btn.set_cursor_from_name(Some("pointer"));
    let dismiss_tip = tr(loc, "关闭通知", "Dismiss notification");
    close_btn.set_tooltip_text(Some(dismiss_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(dismiss_tip)]);
    {
        let ext_id = item.external_id;
        let db_id = item.db_id;
        let tx_c = tx.clone();
        close_btn.connect_clicked(move |_| {
            let _ = tx_c.send(UiEvent::DismissNotification {
                db_id,
                external_id: Some(ext_id),
                reason: NotificationCloseReason::DismissedByUser,
            });
        });
    }
    top.append(&app_lbl);
    top.append(&close_btn);
    card.append(&top);

    let sum_snip = sanitize_toast_text(item.summary.trim(), 120, true);
    if !sum_snip.trim().is_empty() {
        let sum = gtk4::Label::new(Some(sum_snip.trim()));
        sum.add_css_class("nd-toast-title");
        sum.add_css_class("nd-user-content");
        sum.set_use_markup(false);
        sum.set_wrap(true);
        sum.set_wrap_mode(pango::WrapMode::WordChar);
        sum.set_width_chars(1);
        sum.set_max_width_chars(34);
        sum.set_lines(2);
        sum.set_ellipsize(pango::EllipsizeMode::End);
        sum.set_xalign(0.0);
        card.append(&sum);
    }

    let snippet = sanitize_toast_text(item.body.trim(), 140, false);
    if !snippet.trim().is_empty() {
        let body = gtk4::Label::new(Some(snippet.trim()));
        body.set_use_markup(false);
        body.add_css_class("nd-caption");
        body.add_css_class("nd-user-content");
        body.set_wrap(true);
        body.set_wrap_mode(pango::WrapMode::WordChar);
        body.set_width_chars(1);
        body.set_max_width_chars(42);
        body.set_lines(3);
        body.set_ellipsize(pango::EllipsizeMode::End);
        body.set_xalign(0.0);
        card.append(&body);
    }

    let otp_code = crate::surfaces::notifications::extract_otp_code(&item.summary, &item.body);
    if otp_code.is_some() || !item.actions.is_empty() {
        let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        act_row.set_margin_top(4);
        if let Some(code) = otp_code {
            let otp_btn = crate::surfaces::notifications::build_otp_copy_button(&code, loc, false);
            act_row.append(&otp_btn);
        }
        for (k, lbl) in item.actions.iter().take(3) {
            let Some(act_snip) = sanitize_action_label(lbl) else {
                continue;
            };
            let b = gtk4::Button::with_label(&act_snip);
            b.add_css_class("nd-action-btn");
            b.add_css_class("nd-user-content");
            b.set_focusable(false);
            b.set_cursor_from_name(Some("pointer"));
            b.set_tooltip_text(Some(&act_snip));
            b.update_property(&[gtk4::accessible::Property::Label(&act_snip)]);
            let db_id = item.db_id;
            let ext_id = item.external_id;
            let key_str = k.clone();
            let tx_c = tx.clone();
            b.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::InvokeNotificationAction {
                    db_id,
                    external_id: Some(ext_id),
                    action_key: key_str.clone(),
                });
            });
            act_row.append(&b);
        }
        if act_row.first_child().is_some() {
            card.append(&act_row);
        }
    }

    card
}
