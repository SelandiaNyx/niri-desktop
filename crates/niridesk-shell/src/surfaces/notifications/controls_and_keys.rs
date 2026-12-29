//! OTP copy pill, DND snooze/quiet-hours button sync, app-silence trigger, and keyboard
//! navigation dispatcher for [`NotificationDrawerSurface`].

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::NotificationRow;
use niridesk_sys::system_ops::notification_rules::silence_app_default;
use tokio::sync::mpsc::UnboundedSender;

use super::calendar_panel::CalendarPanel;
use super::dnd_schedule::{DndSnoozePreset, format_quiet_window};
use super::grouping::toggle_group_expanded;
use super::DrawerRenderCtx;
use crate::notifications_dbus::NotificationCloseReason;
use crate::state::UiEvent;

#[derive(Debug, Clone)]
pub(super) enum SelectableItem {
    Notification(NotificationRow),
    GroupHeader {
        key: String,
        items: Vec<NotificationRow>,
    },
}


/// Offer the privacy marker and text atomically. If GDK refuses the union,
/// a text-only retry would let clipboard history ingest a verification code.
fn concealed_text(code: &str) -> gdk4::ContentProvider {
    let text = gdk4::ContentProvider::for_bytes(
        "text/plain;charset=utf-8",
        &glib::Bytes::from(code.as_bytes()),
    );
    let marker = gdk4::ContentProvider::for_bytes(
        niridesk_wayland::clipboard::PASSWORD_MANAGER_HINT_MIME,
        &glib::Bytes::from_static(b"secret"),
    );
    gdk4::ContentProvider::new_union(&[text, marker])
}

#[test]
fn otp_provider_always_offers_a_concealed_selection() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() { return; }
        let formats = concealed_text("012345").formats();
        assert!(formats.contain_mime_type("text/plain;charset=utf-8"));
        assert!(formats.contain_mime_type(niridesk_wayland::clipboard::PASSWORD_MANAGER_HINT_MIME));
    });
}

/// Build a reusable 1-click OTP / 2FA code copy pill for both floating Toasts and Drawer cards.
///
/// The static action verb (`"复制"` / `"Copy"`) remains subject to single-language copy auditing
/// while the extracted `code` span is tagged `.nd-user-content` so alphanumeric codes never trip
/// locale audits. **Never logs the secret code.**
pub(crate) fn build_otp_copy_button(code: &str, loc: UiLocale, focusable: bool) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nd-chip");
    btn.set_focusable(focusable);
    btn.set_cursor_from_name(Some("pointer"));

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let icon = gtk4::Image::from_icon_name("edit-copy-symbolic");
    icon.set_pixel_size(12);
    let verb_lbl = gtk4::Label::new(Some(tr(loc, "复制", "Copy")));
    let code_lbl = gtk4::Label::new(Some(code));
    code_lbl.add_css_class("nd-tabular");
    code_lbl.add_css_class("nd-user-content");

    inner.append(&icon);
    inner.append(&verb_lbl);
    inner.append(&code_lbl);
    btn.set_child(Some(&inner));

    let tip = tr(loc, "复制验证码到剪贴板", "Copy verification code to clipboard");
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);

    let secret = code.to_string();
    let verb_weak = verb_lbl.downgrade();
    let btn_weak = btn.downgrade();
    let revert_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let timer_on_destroy = Rc::clone(&revert_timer);
    btn.connect_destroy(move |_| {
        let pending = timer_on_destroy.borrow_mut().take();
        if let Some(src) = pending {
            src.remove();
        }
    });
    btn.connect_clicked(move |_| {
        let copied = gdk4::Display::default().is_some_and(|display| {
            let clipboard = display.clipboard();
            let provider = concealed_text(&secret);
            clipboard.set_content(Some(&provider)).is_ok()
                && clipboard.is_local()
                && clipboard.content().as_ref() == Some(&provider)
        });
        let prev = revert_timer.borrow_mut().take();
        if let Some(src) = prev {
            src.remove();
        }
        if let Some(b) = btn_weak.upgrade() {
            if copied { b.add_css_class("active"); } else { b.remove_css_class("active"); }
        }
        if let Some(v) = verb_weak.upgrade() {
            v.set_text(if copied { tr(loc, "已复制", "Copied") } else { tr(loc, "复制失败", "Copy failed") });
        }
        let bw = btn_weak.clone();
        let vw = verb_weak.clone();
        let tw = Rc::downgrade(&revert_timer);
        let src = glib::timeout_add_local_once(Duration::from_millis(1800), move || {
            if let Some(slot) = tw.upgrade() {
                slot.borrow_mut().take();
            }
            if let Some(b) = bw.upgrade() {
                b.remove_css_class("active");
            }
            if let Some(v) = vw.upgrade() {
                v.set_text(tr(loc, "复制", "Copy"));
            }
        });
        *revert_timer.borrow_mut() = Some(src);
    });

    btn
}

pub(super) fn refresh_snooze_button_classes(
    buttons: &[(DndSnoozePreset, gtk4::Button)],
    active: Option<DndSnoozePreset>,
) {
    for (preset, btn) in buttons {
        if Some(*preset) == active && *preset != DndSnoozePreset::Off {
            btn.add_css_class("active");
        } else {
            btn.remove_css_class("active");
        }
    }
}

pub(super) fn sync_quiet_buttons(
    toggle_btn: &gtk4::Button,
    window_btn: &gtk4::Button,
    cfg: &niridesk_sys::system_ops::notification_rules::DndScheduleConfig,
    loc: UiLocale,
) {
    if cfg.quiet_hours_enabled {
        toggle_btn.add_css_class("active");
        toggle_btn.set_label(tr(loc, "已启用", "On"));
    } else {
        toggle_btn.remove_css_class("active");
        toggle_btn.set_label(tr(loc, "未启用", "Off"));
    }
    let tog_tip = tr(
        loc,
        "开关每日定时免打扰时段",
        "Toggle scheduled daily quiet hours",
    );
    toggle_btn.set_tooltip_text(Some(tog_tip));
    toggle_btn.update_property(&[gtk4::accessible::Property::Label(tog_tip)]);

    window_btn.set_label(&format_quiet_window(cfg));
    let win_tip = tr(
        loc,
        "点击切换免打扰时段预设",
        "Click to cycle quiet hours window preset",
    );
    window_btn.set_tooltip_text(Some(win_tip));
    window_btn.update_property(&[gtk4::accessible::Property::Label(win_tip)]);
}

pub(super) fn trigger_silence_app(
    app_name: String,
    ephemeral: bool,
    loc: UiLocale,
    btn: &gtk4::Button,
    ui_tx: UnboundedSender<UiEvent>,
) {
    if app_name.trim().is_empty() {
        return;
    }
    btn.set_sensitive(false);
    if ephemeral {
        btn.add_css_class("active");
        let tip = tr(loc, "已静默此应用弹窗", "Silenced popups for this app");
        btn.set_tooltip_text(Some(tip));
        btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
        return;
    }
    let btn_weak = btn.downgrade();
    glib::MainContext::default().spawn_local(async move {
        let res = gio::spawn_blocking(move || silence_app_default(&app_name)).await;
        let ok = matches!(res, Ok(Ok(_)));
        // Reload after the commit even if the originating row was removed.
        let queued = ok && ui_tx.send(UiEvent::ReloadNotificationRules).is_ok();
        let Some(b) = btn_weak.upgrade() else {
            return;
        };
        if ok {
            b.add_css_class("active");
            let tip = if queued {
                tr(loc, "已保存应用静音规则", "Saved the app silence rule")
            } else {
                tr(loc, "已保存，请重新载入通知规则。", "Saved. Reload notification rules to apply.")
            };
            b.set_tooltip_text(Some(tip));
            b.update_property(&[gtk4::accessible::Property::Label(tip)]);
        } else {
            b.set_sensitive(true);
            let tip = if matches!(res, Ok(Err(niridesk_sys::SystemOpsError::Io(ref e))) if e.kind() == std::io::ErrorKind::AlreadyExists) {
                tr(loc, "规则已变化，请重新确认后再试。", "Rules changed. Review them before trying again.")
            } else {
                tr(loc, "静默规则保存失败", "Failed to save silence rule")
            };
            b.set_tooltip_text(Some(tip));
            b.update_property(&[gtk4::accessible::Property::Label(tip)]);
        }
    });
}

pub(super) fn dispatch_notification_key(
    keyval: gdk4::Key,
    calendar: &CalendarPanel,
    rctx: &DrawerRenderCtx,
    scroller: &gtk4::ScrolledWindow,
    clear_btn: &gtk4::Button,
) -> bool {
    let tx = &rctx.ui_tx;
    if keyval == gdk4::Key::Escape {
        let _ = tx.send(UiEvent::Surface {
            surface: ShellSurface::Notifications,
            action: SurfaceAction::Close,
        });
        return true;
    }

    // `Up`/`Down` or `k`/`j`: select notification card or stack header + auto-scroll
    if keyval == gdk4::Key::Down || keyval == gdk4::Key::j {
        let len = rctx.selectable_items.borrow().len();
        if let Some(next) = step_notification_selection(rctx.selected_card_idx.get(), len, 1) {
            rctx.selected_card_idx.set(next);
            let cards = rctx.card_widgets.borrow();
            update_selected_card_highlight(&cards, next);
            scroll_selected_card_into_view(scroller, &rctx.cards_box, cards.get(next), next, len);
        }
        return true;
    }
    if keyval == gdk4::Key::Up || keyval == gdk4::Key::k {
        let len = rctx.selectable_items.borrow().len();
        if let Some(next) = step_notification_selection(rctx.selected_card_idx.get(), len, -1) {
            rctx.selected_card_idx.set(next);
            let cards = rctx.card_widgets.borrow();
            update_selected_card_highlight(&cards, next);
            scroll_selected_card_into_view(scroller, &rctx.cards_box, cards.get(next), next, len);
        }
        return true;
    }

    // `1`/`2`/`3`: invoke inline D-Bus action #1/#2/#3 on selected notification (or stack latest)
    if let Some(action_idx) = match keyval {
        gdk4::Key::_1 | gdk4::Key::KP_1 => Some(0_usize),
        gdk4::Key::_2 | gdk4::Key::KP_2 => Some(1_usize),
        gdk4::Key::_3 | gdk4::Key::KP_3 => Some(2_usize),
        _ => None,
    } {
        let items = rctx.selectable_items.borrow();
        let target = match items.get(rctx.selected_card_idx.get()) {
            Some(SelectableItem::Notification(n)) => Some(n),
            Some(SelectableItem::GroupHeader { items, .. }) => items.first(),
            None => None,
        };
        if let Some(notif) = target
            && let Some((action_key, _)) = notif.actions.get(action_idx)
        {
            let _ = tx.send(UiEvent::InvokeNotificationAction {
                db_id: notif.id,
                external_id: notif.external_id,
                action_key: action_key.clone(),
            });
        }
        return true;
    }

    // `Return`/`Space`: toggle stack if header selected; else trigger default action or mark read
    if keyval == gdk4::Key::Return
        || keyval == gdk4::Key::KP_Enter
        || keyval == gdk4::Key::space
    {
        let item = rctx
            .selectable_items
            .borrow()
            .get(rctx.selected_card_idx.get())
            .cloned();
        match item {
            Some(SelectableItem::GroupHeader { key, .. }) => {
                toggle_group_expanded(&mut rctx.expanded_groups.borrow_mut(), &key);
                rctx.resync_current();
            }
            Some(SelectableItem::Notification(notif)) => {
                let default_act = notif
                    .actions
                    .iter()
                    .find(|(k, _)| k == "default")
                    .or_else(|| notif.actions.first())
                    .map(|(k, _)| k.clone());
                if let Some(action_key) = default_act {
                    let _ = tx.send(UiEvent::InvokeNotificationAction {
                        db_id: notif.id,
                        external_id: notif.external_id,
                        action_key,
                    });
                } else {
                    let _ = tx.send(UiEvent::MarkNotificationRead(notif.id));
                }
            }
            None => {}
        }
        return true;
    }

    // `Delete`/`BackSpace`/`x`: delete selected notification or entire selected stack
    if keyval == gdk4::Key::Delete
        || keyval == gdk4::Key::BackSpace
        || keyval == gdk4::Key::x
        || keyval == gdk4::Key::X
    {
        let item = rctx
            .selectable_items
            .borrow()
            .get(rctx.selected_card_idx.get())
            .cloned();
        match item {
            Some(SelectableItem::Notification(notif)) => {
                let _ = tx.send(UiEvent::DismissNotification {
                    db_id: notif.id,
                    external_id: notif.external_id,
                    reason: NotificationCloseReason::DismissedByUser,
                });
            }
            Some(SelectableItem::GroupHeader { items, .. }) => {
                for notif in items {
                    let _ = tx.send(UiEvent::DismissNotification {
                        db_id: notif.id,
                        external_id: notif.external_id,
                        reason: NotificationCloseReason::DismissedByUser,
                    });
                }
            }
            None => {}
        }
        return true;
    }

    // `c`/`C`: route through the exact same 2-step armed confirmation button as clicking Clear
    if keyval == gdk4::Key::c || keyval == gdk4::Key::C {
        if !rctx.all_rows.borrow().is_empty() {
            clear_btn.emit_clicked();
        }
        return true;
    }

    // `d`/`D`: toggle Do Not Disturb
    if keyval == gdk4::Key::d || keyval == gdk4::Key::D {
        let _ = tx.send(UiEvent::ToggleDnd);
        return true;
    }

    // `Left`/`Right` or `h`/`l`: move calendar selected day
    if keyval == gdk4::Key::Left || keyval == gdk4::Key::h {
        calendar.step_day(-1);
        return true;
    }
    if keyval == gdk4::Key::Right || keyval == gdk4::Key::l {
        calendar.step_day(1);
        return true;
    }

    // `[`/`]` or `PageUp`/`PageDown`: prev/next month
    if keyval == gdk4::Key::bracketleft || keyval == gdk4::Key::Page_Up {
        calendar.step_month(-1);
        return true;
    }
    if keyval == gdk4::Key::bracketright || keyval == gdk4::Key::Page_Down {
        calendar.step_month(1);
        return true;
    }

    // `t`/`T`: jump to Today
    if keyval == gdk4::Key::t || keyval == gdk4::Key::T {
        calendar.jump_today();
        return true;
    }

    // `a`/`A`: add reminder for the selected date
    if keyval == gdk4::Key::a || keyval == gdk4::Key::A {
        calendar.open_add_entry();
        return true;
    }

    // `v`/`V`: toggle Week Strip / Month Grid calendar mode
    if keyval == gdk4::Key::v || keyval == gdk4::Key::V {
        calendar.toggle_week_mode();
        return true;
    }

    false
}

pub(super) fn update_selected_card_highlight(cards: &[gtk4::Box], selected_idx: usize) {
    for (i, card) in cards.iter().enumerate() {
        if i == selected_idx {
            card.add_css_class("selected");
        } else {
            card.remove_css_class("selected");
        }
    }
}

pub(super) fn scroll_selected_card_into_view(
    scroller: &gtk4::ScrolledWindow,
    cards_box: &gtk4::Box,
    card_opt: Option<&gtk4::Box>,
    idx: usize,
    total: usize,
) {
    let adj = scroller.vadjustment();
    let lower = adj.lower();
    let upper = adj.upper();
    let page = adj.page_size();
    if !lower.is_finite() || !upper.is_finite() || !page.is_finite() {
        return;
    }
    let max_v = (upper - page).max(lower);
    if !max_v.is_finite() || max_v < lower {
        return;
    }
    if let Some(card) = card_opt
        && let Some(bounds) = card.compute_bounds(cards_box)
    {
        let top = f64::from(bounds.y());
        let bottom = top + f64::from(bounds.height());
        let cur = adj.value();
        if !top.is_finite() || !bottom.is_finite() || !cur.is_finite() {
            return;
        }
        if top < cur {
            adj.set_value(top.clamp(lower, max_v));
        } else if bottom > cur + page && page > 0.0 {
            let target = bottom - page + 8.0;
            if target.is_finite() {
                adj.set_value(target.clamp(lower, max_v));
            }
        }
        return;
    }
    if total > 1 {
        let ratio = (idx as f64) / ((total - 1) as f64);
        let target = lower + ratio * (max_v - lower);
        if target.is_finite() {
            adj.set_value(target.clamp(lower, max_v));
        }
    }
}


pub(crate) fn step_notification_selection(cur: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let clamped = cur.min(len - 1) as isize;
    Some((clamped + delta).rem_euclid(len as isize) as usize)
}
