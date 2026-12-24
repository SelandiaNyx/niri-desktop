//! Individual notification card builder with Bidi/control text sanitization, bounded action labels,
//! OTP copy button, and weak-ref click selection.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;

use super::DrawerRenderCtx;
use super::sanitize_and_icon::{resolve_group_app_icon, sanitize_notification_text};
use crate::notifications_dbus::NotificationCloseReason;
use crate::state::{UiEvent, format_unix_hhmm};
use crate::surfaces::notifications::controls_and_keys::{
    build_otp_copy_button, trigger_silence_app, update_selected_card_highlight,
};
use crate::surfaces::notifications::otp_extract::extract_otp_code;

pub(in crate::surfaces::notifications) fn build_notification_card_widget(
    notif: &NotificationRow,
    loc: UiLocale,
    indented: bool,
    rctx: &DrawerRenderCtx,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nd-notif-card");
    if notif.urgency >= 2 {
        card.add_css_class("critical");
    }
    if indented {
        card.add_css_class("nd-notif-member");
        card.set_margin_start(12);
    }

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    if !indented {
        let app_icon_img = resolve_group_app_icon(&notif.app_icon, &notif.app_name);
        top.append(&app_icon_img);
        let clean_app_name = sanitize_notification_text(&notif.app_name, 48);
        let app_lbl = gtk4::Label::new(Some(if clean_app_name.is_empty() {
            tr(loc, "系统通知", "System")
        } else {
            &clean_app_name
        }));
        app_lbl.add_css_class("nd-overline");
        if !clean_app_name.is_empty() {
            app_lbl.add_css_class("nd-user-content");
        }
        app_lbl.set_hexpand(true);
        app_lbl.set_halign(gtk4::Align::Start);
        app_lbl.set_width_chars(1);
        app_lbl.set_max_width_chars(22);
        app_lbl.set_ellipsize(pango::EllipsizeMode::End);
        top.append(&app_lbl);
    }

    let time_str = if notif.timestamp_ms > 0
        && let Some(hhmm) = format_unix_hhmm(notif.timestamp_ms / 1000)
    {
        hhmm
    } else {
        tr(loc, "刚刚", "Now").to_string()
    };
    let time_lbl = gtk4::Label::new(Some(&time_str));
    time_lbl.add_css_class("nd-caption");
    time_lbl.add_css_class("nd-tabular");
    if indented {
        time_lbl.set_hexpand(true);
        time_lbl.set_halign(gtk4::Align::Start);
    }

    top.append(&time_lbl);

    if !indented && !notif.app_name.trim().is_empty() {
        let mute_btn = gtk4::Button::from_icon_name("audio-volume-muted-symbolic");
        mute_btn.add_css_class("nd-icon-btn");
        mute_btn.set_cursor_from_name(Some("pointer"));
        let mute_tip = tr(loc, "静默此应用弹窗", "Silence popups from this app");
        mute_btn.set_tooltip_text(Some(mute_tip));
        mute_btn.update_property(&[gtk4::accessible::Property::Label(mute_tip)]);
        let app_name = notif.app_name.clone();
        let eph = rctx.ephemeral;
        let tx = rctx.ui_tx.clone();
        mute_btn.connect_clicked(move |btn| {
            trigger_silence_app(app_name.clone(), eph, loc, btn, tx.clone());
        });
        top.append(&mute_btn);
    }

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nd-icon-btn");
    close_btn.set_cursor_from_name(Some("pointer"));
    let dismiss_tip = tr(loc, "移除通知", "Dismiss");
    close_btn.set_tooltip_text(Some(dismiss_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(dismiss_tip)]);
    {
        let db_id = notif.id;
        let ext_id = notif.external_id;
        let tx = rctx.ui_tx.clone();
        close_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::DismissNotification {
                db_id,
                external_id: ext_id,
                reason: NotificationCloseReason::DismissedByUser,
            });
        });
    }
    top.append(&close_btn);
    card.append(&top);

    let clean_sum = sanitize_notification_text(&notif.summary, 120);
    if !clean_sum.is_empty() {
        let sum_lbl = gtk4::Label::new(Some(&clean_sum));
        sum_lbl.set_use_markup(false);
        sum_lbl.add_css_class("nd-user-content");
        sum_lbl.set_wrap(true);
        sum_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        sum_lbl.set_lines(2);
        sum_lbl.set_ellipsize(pango::EllipsizeMode::End);
        sum_lbl.set_xalign(0.0);
        card.append(&sum_lbl);
    }

    let clean_body = sanitize_notification_text(&notif.body, 160);
    if !clean_body.is_empty() {
        let body_lbl = gtk4::Label::new(Some(&clean_body));
        body_lbl.set_use_markup(false);
        body_lbl.add_css_class("nd-caption");
        body_lbl.add_css_class("nd-user-content");
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_lines(3);
        body_lbl.set_ellipsize(pango::EllipsizeMode::End);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
    }

    let otp_code = extract_otp_code(&notif.summary, &notif.body);
    if otp_code.is_some() || !notif.actions.is_empty() {
        let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        if let Some(code) = otp_code {
            let otp_btn = build_otp_copy_button(&code, loc, true);
            act_row.append(&otp_btn);
        }
        for (act_key, act_label) in notif.actions.iter().take(4) {
            let clean_act = sanitize_notification_text(act_label, 32);
            let abtn = gtk4::Button::with_label(if clean_act.is_empty() {
                tr(loc, "操作", "Action")
            } else {
                &clean_act
            });
            abtn.add_css_class("nd-action-btn");
            abtn.add_css_class("nd-user-content");
            abtn.set_cursor_from_name(Some("pointer"));
            let db_id = notif.id;
            let ext_id = notif.external_id;
            let key_str = act_key.clone();
            let tx = rctx.ui_tx.clone();
            abtn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::InvokeNotificationAction {
                    db_id,
                    external_id: ext_id,
                    action_key: key_str.clone(),
                });
            });
            act_row.append(&abtn);
        }
        card.append(&act_row);
    }

    // Clicking a card resolves its live index dynamically via weak references (zero self-cycles).
    {
        let sel_ref = Rc::clone(&rctx.selected_card_idx);
        let cards_w = Rc::downgrade(&rctx.card_widgets);
        let card_w = card.downgrade();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |_, _, _, _| {
            let (Some(cards_rc), Some(card_ref)) = (cards_w.upgrade(), card_w.upgrade()) else {
                return;
            };
            let cards = cards_rc.borrow();
            if let Some(pos) = cards.iter().position(|c| c == &card_ref) {
                sel_ref.set(pos);
                update_selected_card_highlight(&cards, pos);
            }
        });
        card.add_controller(click);
    }

    card
}
