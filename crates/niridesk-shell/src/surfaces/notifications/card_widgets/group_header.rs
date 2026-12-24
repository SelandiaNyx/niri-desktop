//! Collapsible application notification stack header builder with weak-ref toggle/click handlers.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::DrawerRenderCtx;
use super::sanitize_and_icon::{resolve_group_app_icon, sanitize_notification_text};
use crate::notifications_dbus::NotificationCloseReason;
use crate::state::{UiEvent, format_unix_hhmm};
use crate::surfaces::notifications::controls_and_keys::trigger_silence_app;
use crate::surfaces::notifications::format_and_sig::format_group_badge;
use crate::surfaces::notifications::grouping::{NotificationGroup, toggle_group_expanded};

pub(super) fn build_group_header_widget(
    group: &NotificationGroup,
    expanded: bool,
    loc: UiLocale,
    rctx: &DrawerRenderCtx,
) -> gtk4::Box {
    // Outer wrapper carries the card + 1..=2 subtle bottom stack peek bars when collapsed.
    let wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    wrap.add_css_class("nd-notif-stack-wrap");

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nd-notif-card");
    card.add_css_class("nd-notif-group-header");
    if expanded {
        card.add_css_class("expanded");
    }
    if group.max_urgency >= 2 {
        card.add_css_class("critical");
    }

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let first_icon = group.items.first().map_or("", |r| r.app_icon.as_str());
    let app_icon_img = resolve_group_app_icon(first_icon, &group.display_app_name);
    top.append(&app_icon_img);

    let clean_app_name = sanitize_notification_text(&group.display_app_name, 48);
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
    app_lbl.set_max_width_chars(20);
    app_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let badge_text = format_group_badge(loc, group.unread_count, group.items.len());
    let badge_lbl = gtk4::Label::new(Some(&badge_text));
    badge_lbl.add_css_class("nd-notif-count-pill");
    badge_lbl.add_css_class("nd-tabular");
    if group.unread_count > 0 {
        badge_lbl.add_css_class("has-unread");
    }

    let time_str = if group.latest_timestamp_ms() > 0
        && let Some(hhmm) = format_unix_hhmm(group.latest_timestamp_ms() / 1000)
    {
        hhmm
    } else {
        tr(loc, "刚刚", "Now").to_string()
    };
    let time_lbl = gtk4::Label::new(Some(&time_str));
    time_lbl.add_css_class("nd-caption");
    time_lbl.add_css_class("nd-tabular");

    top.append(&app_lbl);
    top.append(&badge_lbl);
    top.append(&time_lbl);

    if !group.display_app_name.is_empty() {
        let mute_btn = gtk4::Button::from_icon_name("audio-volume-muted-symbolic");
        mute_btn.add_css_class("nd-icon-btn");
        mute_btn.set_cursor_from_name(Some("pointer"));
        let mute_tip = tr(loc, "静默此应用弹窗", "Silence popups from this app");
        mute_btn.set_tooltip_text(Some(mute_tip));
        mute_btn.update_property(&[gtk4::accessible::Property::Label(mute_tip)]);
        let app_name = group.display_app_name.clone();
        let eph = rctx.ephemeral;
        let tx = rctx.ui_tx.clone();
        mute_btn.connect_clicked(move |btn| {
            trigger_silence_app(app_name.clone(), eph, loc, btn, tx.clone());
        });
        top.append(&mute_btn);
    }

    let clear_grp_btn = gtk4::Button::from_icon_name("edit-clear-all-symbolic");
    clear_grp_btn.add_css_class("nd-icon-btn");
    clear_grp_btn.set_cursor_from_name(Some("pointer"));
    let clear_tip = tr(loc, "清空此组通知", "Clear notification group");
    clear_grp_btn.set_tooltip_text(Some(clear_tip));
    clear_grp_btn.update_property(&[gtk4::accessible::Property::Label(clear_tip)]);
    {
        let items = group.items.clone();
        let tx = rctx.ui_tx.clone();
        clear_grp_btn.connect_clicked(move |_| {
            for notif in &items {
                let _ = tx.send(UiEvent::DismissNotification {
                    db_id: notif.id,
                    external_id: notif.external_id,
                    reason: NotificationCloseReason::DismissedByUser,
                });
            }
        });
    }
    top.append(&clear_grp_btn);

    let chevron_icon = if expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    };
    let toggle_btn = gtk4::Button::from_icon_name(chevron_icon);
    toggle_btn.add_css_class("nd-icon-btn");
    toggle_btn.set_cursor_from_name(Some("pointer"));
    let toggle_tip = if expanded {
        tr(loc, "折叠此应用通知组", "Collapse notification group")
    } else {
        tr(loc, "展开此应用通知组", "Expand notification group")
    };
    toggle_btn.set_tooltip_text(Some(toggle_tip));
    toggle_btn.update_property(&[gtk4::accessible::Property::Label(toggle_tip)]);
    {
        let rctx_w = rctx.downgrade();
        let key = group.key.clone();
        toggle_btn.connect_clicked(move |_| {
            if let Some(rctx_c) = rctx_w.upgrade() {
                toggle_group_expanded(&mut rctx_c.expanded_groups.borrow_mut(), &key);
                rctx_c.resync_current();
            }
        });
    }
    top.append(&toggle_btn);
    card.append(&top);

    if !expanded {
        let preview = group.latest_summary();
        let clean_preview = sanitize_notification_text(preview, 120);
        if !clean_preview.is_empty() {
            let prev_lbl = gtk4::Label::new(Some(&clean_preview));
            prev_lbl.set_use_markup(false);
            prev_lbl.add_css_class("nd-user-content");
            prev_lbl.set_wrap(true);
            prev_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            prev_lbl.set_lines(1);
            prev_lbl.set_ellipsize(pango::EllipsizeMode::End);
            prev_lbl.set_xalign(0.0);
            card.append(&prev_lbl);
        }
        if let Some(first_body) = group
            .items
            .first()
            .map(|r| r.body.trim())
            .filter(|b| !b.is_empty() && *b != preview)
        {
            let clean_body = sanitize_notification_text(first_body, 120);
            if !clean_body.is_empty() {
                let body_lbl = gtk4::Label::new(Some(&clean_body));
                body_lbl.set_use_markup(false);
                body_lbl.add_css_class("nd-caption");
                body_lbl.add_css_class("nd-user-content");
                body_lbl.set_wrap(true);
                body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                body_lbl.set_lines(1);
                body_lbl.set_ellipsize(pango::EllipsizeMode::End);
                body_lbl.set_xalign(0.0);
                card.append(&body_lbl);
            }
        }
    }

    wrap.append(&card);

    // Visual stacked-card peek bars below collapsed multi-item groups.
    if !expanded && group.max_urgency < 2 {
        let peek1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        peek1.add_css_class("nd-stack-peek-1");
        peek1.set_margin_start(8);
        peek1.set_margin_end(8);
        wrap.append(&peek1);
        if group.items.len() >= 3 {
            let peek2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            peek2.add_css_class("nd-stack-peek-2");
            peek2.set_margin_start(16);
            peek2.set_margin_end(16);
            wrap.append(&peek2);
        }
    }

    // Clicking the header body selects it and toggles expand/collapse (all weak refs).
    {
        let rctx_w = rctx.downgrade();
        let key = group.key.clone();
        let wrap_w = wrap.downgrade();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |_, _, x, y| {
            let (Some(wrap_ref), Some(rctx_c)) = (wrap_w.upgrade(), rctx_w.upgrade()) else {
                return;
            };
            let hit_button = wrap_ref
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .is_some_and(|w| {
                    w.is::<gtk4::Button>() || w.ancestor(gtk4::Button::static_type()).is_some()
                });
            if hit_button {
                return;
            }
            let pos = {
                let cards = rctx_c.card_widgets.borrow();
                cards.iter().position(|c| c == &wrap_ref)
            };
            if let Some(p) = pos {
                rctx_c.selected_card_idx.set(p);
            }
            toggle_group_expanded(&mut rctx_c.expanded_groups.borrow_mut(), &key);
            rctx_c.resync_current();
        });
        wrap.add_controller(click);
    }

    wrap
}
