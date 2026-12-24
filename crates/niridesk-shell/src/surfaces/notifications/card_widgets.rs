//! Grouped stack headers, notification cards, and incremental widget diffing for
//! [`NotificationDrawerSurface`].

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;
use tokio::sync::mpsc::UnboundedSender;

use super::controls_and_keys::{
    SelectableItem, build_otp_copy_button, trigger_silence_app, update_selected_card_highlight,
};
use super::format_and_sig::{
    display_entry_key, display_entry_sig, filter_notifications_by_query, format_group_badge,
};
use super::grouping::{
    DisplayEntry, NotificationGroup, flatten_grouped_entries, group_notifications_by_app,
    prune_expanded_groups, toggle_group_expanded,
};
use super::otp_extract::extract_otp_code;
use crate::notifications_dbus::NotificationCloseReason;
use crate::state::{UiEvent, format_unix_hhmm};
use crate::surfaces::{clear_box_children, notification_bell_icon_name};

#[derive(Clone)]
pub(super) struct DrawerRenderCtx {
    pub(super) cards_box: gtk4::Box,
    pub(super) card_widgets: Rc<RefCell<Vec<gtk4::Box>>>,
    pub(super) rendered_cards: Rc<RefCell<HashMap<String, (u64, gtk4::Box)>>>,
    pub(super) selectable_items: Rc<RefCell<Vec<SelectableItem>>>,
    pub(super) selected_card_idx: Rc<Cell<usize>>,
    pub(super) expanded_groups: Rc<RefCell<HashSet<String>>>,
    pub(super) all_rows: Rc<RefCell<Vec<NotificationRow>>>,
    pub(super) filter_query: Rc<RefCell<String>>,
    pub(super) cards_sig: Rc<Cell<u64>>,
    pub(super) locale: Rc<Cell<UiLocale>>,
    pub(super) last_dnd_enabled: Rc<Cell<bool>>,
    pub(super) ephemeral: bool,
    pub(super) ui_tx: UnboundedSender<UiEvent>,
}

impl DrawerRenderCtx {
    pub(super) fn resync_current(&self) {
        let all = self.all_rows.borrow().clone();
        let query = self.filter_query.borrow().clone();
        let filtered = filter_notifications_by_query(&all, &query);
        sync_drawer_card_widgets(
            self,
            &filtered,
            all.is_empty(),
            &query,
            self.locale.get(),
            self.last_dnd_enabled.get(),
        );
    }
}

fn resolve_group_app_icon(app_icon: &str, app_name: &str) -> gtk4::Image {
    let icon = gtk4::Image::new();
    icon.set_pixel_size(18);
    let trimmed = app_icon.trim();
    if trimmed.starts_with('/') {
        let p = std::path::Path::new(trimmed);
        if p.is_file() {
            icon.set_from_file(Some(p));
            return icon;
        }
    }
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        let lower_app = app_name.trim().to_ascii_lowercase();
        for cand in [trimmed, lower_app.as_str()] {
            if !cand.is_empty() && theme.has_icon(cand) {
                icon.set_icon_name(Some(cand));
                return icon;
            }
        }
    }
    icon.set_icon_name(Some("preferences-system-notifications-symbolic"));
    icon
}

pub(super) fn sync_drawer_card_widgets(
    rctx: &DrawerRenderCtx,
    rows: &[NotificationRow],
    no_history: bool,
    query: &str,
    loc: UiLocale,
    dnd_enabled: bool,
) {
    let groups = group_notifications_by_app(rows);
    prune_expanded_groups(&mut rctx.expanded_groups.borrow_mut(), &groups);
    let expanded_snapshot = rctx.expanded_groups.borrow().clone();
    let entries = flatten_grouped_entries(&groups, &expanded_snapshot);

    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    no_history.hash(&mut h);
    query.hash(&mut h);
    rows.len().hash(&mut h);
    if rows.is_empty() {
        dnd_enabled.hash(&mut h);
    } else {
        for r in rows {
            r.id.hash(&mut h);
            r.external_id.hash(&mut h);
            r.timestamp_ms.hash(&mut h);
            r.urgency.hash(&mut h);
            r.app_name.hash(&mut h);
            r.summary.hash(&mut h);
            r.body.hash(&mut h);
            r.read.hash(&mut h);
            r.actions.hash(&mut h);
        }
        let mut exp_keys: Vec<&String> = expanded_snapshot.iter().collect();
        exp_keys.sort();
        exp_keys.hash(&mut h);
    }
    let next_cards_sig = h.finish().max(1);
    if rctx.cards_sig.get() == next_cards_sig {
        let len = rctx.selectable_items.borrow().len();
        if len > 0 {
            let clamped_sel = rctx.selected_card_idx.get().min(len - 1);
            rctx.selected_card_idx.set(clamped_sel);
            update_selected_card_highlight(&rctx.card_widgets.borrow(), clamped_sel);
        }
        return;
    }
    rctx.cards_sig.set(next_cards_sig);

    if entries.is_empty() {
        clear_box_children(&rctx.cards_box);
        rctx.card_widgets.borrow_mut().clear();
        rctx.rendered_cards.borrow_mut().clear();
        rctx.selectable_items.borrow_mut().clear();
        rctx.selected_card_idx.set(0);
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        empty_card.add_css_class("nd-preview-pane");
        empty_card.set_margin_top(24);
        let empty_icon = gtk4::Image::from_icon_name(notification_bell_icon_name(dnd_enabled));
        empty_icon.set_pixel_size(24);
        let (title_txt, sub_txt) = if !no_history && !query.is_empty() {
            (
                tr(loc, "无匹配通知", "No matching notifications"),
                tr(
                    loc,
                    "试试更换关键词或按 Esc 清空筛选",
                    "Try a different keyword or press Esc to clear filter",
                ),
            )
        } else {
            (
                tr(loc, "暂无通知记录", "No notifications"),
                tr(
                    loc,
                    "新收到的桌面提醒会汇总显示在这里",
                    "Incoming desktop alerts will appear here",
                ),
            )
        };
        let empty_title = gtk4::Label::new(Some(title_txt));
        empty_title.add_css_class("nd-section-title");
        let empty_sub = gtk4::Label::new(Some(sub_txt));
        empty_sub.add_css_class("nd-caption");
        empty_sub.set_wrap(true);
        empty_sub.set_justify(gtk4::Justification::Center);
        empty_card.append(&empty_icon);
        empty_card.append(&empty_title);
        empty_card.append(&empty_sub);
        rctx.cards_box.append(&empty_card);
        return;
    }

    let clamped_sel = rctx.selected_card_idx.get().min(entries.len() - 1);
    rctx.selected_card_idx.set(clamped_sel);

    let desired: Vec<(String, u64)> = entries
        .iter()
        .map(|entry| (display_entry_key(entry), display_entry_sig(entry, loc)))
        .collect();

    let mut cache = rctx.rendered_cards.borrow_mut();
    if cache.is_empty() {
        clear_box_children(&rctx.cards_box);
    } else {
        let mut valid_ptrs: HashMap<&str, gtk4::Box> = HashMap::with_capacity(desired.len());
        for (key, sig) in &desired {
            if let Some((old_sig, card)) = cache.get(key)
                && old_sig == sig
            {
                valid_ptrs.insert(key.as_str(), card.clone());
            }
        }
        let keep_set: HashSet<usize> = valid_ptrs.values().map(|w| w.as_ptr() as usize).collect();
        let mut child = rctx.cards_box.first_child();
        while let Some(cur) = child {
            child = cur.next_sibling();
            if !keep_set.contains(&(cur.as_ptr() as usize)) {
                rctx.cards_box.remove(&cur);
            }
        }
        cache.retain(|k, (old_sig, _)| {
            desired
                .iter()
                .any(|(dk, ds)| dk == k && ds == old_sig)
        });
    }

    let mut widgets = Vec::with_capacity(entries.len());
    let mut selectables = Vec::with_capacity(entries.len());
    let mut prev_card: Option<gtk4::Box> = None;

    for (idx, (entry, (key, sig))) in entries.iter().zip(desired).enumerate() {
        let card = if let Some((_, existing)) = cache.get(&key) {
            existing.clone()
        } else {
            let built = match entry {
                DisplayEntry::Single(notif) => {
                    build_notification_card_widget(notif, loc, false, rctx)
                }
                DisplayEntry::GroupMember { row, .. } => {
                    build_notification_card_widget(row, loc, true, rctx)
                }
                DisplayEntry::GroupHeader { group, expanded } => {
                    build_group_header_widget(group, *expanded, loc, rctx)
                }
            };
            rctx.cards_box.append(&built);
            cache.insert(key, (sig, built.clone()));
            built
        };
        if idx == clamped_sel {
            card.add_css_class("selected");
        } else {
            card.remove_css_class("selected");
        }
        rctx.cards_box.reorder_child_after(
            &card,
            prev_card.as_ref().map(|c| c.upcast_ref::<gtk4::Widget>()),
        );
        prev_card = Some(card.clone());
        widgets.push(card);
        selectables.push(match entry {
            DisplayEntry::Single(n) | DisplayEntry::GroupMember { row: n, .. } => {
                SelectableItem::Notification(n.clone())
            }
            DisplayEntry::GroupHeader { group, .. } => SelectableItem::GroupHeader {
                key: group.key.clone(),
                items: group.items.clone(),
            },
        });
    }

    *rctx.selectable_items.borrow_mut() = selectables;
    *rctx.card_widgets.borrow_mut() = widgets;
}

fn build_group_header_widget(
    group: &NotificationGroup,
    expanded: bool,
    loc: UiLocale,
    rctx: &DrawerRenderCtx,
) -> gtk4::Box {
    // Outer wrapper carries the card + 1..=2 subtle bottom stack peek bars when collapsed (Opus 5.5 spec).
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

    // Opus 5.5 header order: [app icon] [app name] [count pill] ... [time] [actions] [chevron right]
    let first_icon = group
        .items
        .first()
        .map_or("", |r| r.app_icon.as_str());
    let app_icon_img = resolve_group_app_icon(first_icon, &group.display_app_name);
    top.append(&app_icon_img);

    let app_lbl = gtk4::Label::new(Some(if group.display_app_name.is_empty() {
        tr(loc, "系统通知", "System")
    } else {
        &group.display_app_name
    }));
    app_lbl.add_css_class("nd-overline");
    if !group.display_app_name.is_empty() {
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
        let rctx_c = rctx.clone();
        let key = group.key.clone();
        toggle_btn.connect_clicked(move |_| {
            toggle_group_expanded(&mut rctx_c.expanded_groups.borrow_mut(), &key);
            rctx_c.resync_current();
        });
    }
    top.append(&toggle_btn);
    card.append(&top);

    if !expanded {
        let preview = group.latest_summary();
        if !preview.is_empty() {
            let truncated: String = preview.chars().take(120).collect();
            let prev_lbl = gtk4::Label::new(Some(&truncated));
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
            let truncated_body: String = first_body.chars().take(120).collect();
            let body_lbl = gtk4::Label::new(Some(&truncated_body));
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

    wrap.append(&card);

    // Visual stacked-card peek bars below collapsed multi-item groups (1 bar for 2 items, 2 bars for >=3).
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

    // Clicking the header body selects it and toggles expand/collapse.
    {
        let sel_ref = Rc::clone(&rctx.selected_card_idx);
        let cards_ref = Rc::clone(&rctx.card_widgets);
        let rctx_c = rctx.clone();
        let key = group.key.clone();
        let wrap_ref = wrap.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |_, _, x, y| {
            let hit_button = wrap_ref
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .is_some_and(|w| {
                    w.is::<gtk4::Button>() || w.ancestor(gtk4::Button::static_type()).is_some()
                });
            if hit_button {
                return;
            }
            let pos = {
                let cards = cards_ref.borrow();
                cards.iter().position(|c| c == &wrap_ref)
            };
            if let Some(p) = pos {
                sel_ref.set(p);
            }
            toggle_group_expanded(&mut rctx_c.expanded_groups.borrow_mut(), &key);
            rctx_c.resync_current();
        });
        wrap.add_controller(click);
    }

    wrap
}

pub(super) fn build_notification_card_widget(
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
        let app_lbl = gtk4::Label::new(Some(if notif.app_name.is_empty() {
            tr(loc, "系统通知", "System")
        } else {
            &notif.app_name
        }));
        app_lbl.add_css_class("nd-overline");
        if !notif.app_name.is_empty() {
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

    if !notif.summary.is_empty() {
        let preview_sum: String = notif.summary.chars().take(120).collect();
        let sum_lbl = gtk4::Label::new(Some(&preview_sum));
        sum_lbl.set_use_markup(false);
        sum_lbl.add_css_class("nd-user-content");
        sum_lbl.set_wrap(true);
        sum_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        sum_lbl.set_lines(2);
        sum_lbl.set_ellipsize(pango::EllipsizeMode::End);
        sum_lbl.set_xalign(0.0);
        card.append(&sum_lbl);
    }

    if !notif.body.is_empty() {
        let preview_body: String = notif.body.chars().take(160).collect();
        let body_lbl = gtk4::Label::new(Some(&preview_body));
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
            let abtn = gtk4::Button::with_label(act_label);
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

    // Clicking a card resolves its live index dynamically so reused cards keep accurate selection.
    {
        let sel_ref = Rc::clone(&rctx.selected_card_idx);
        let cards_ref = Rc::clone(&rctx.card_widgets);
        let card_ref = card.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |_, _, _, _| {
            let cards = cards_ref.borrow();
            if let Some(pos) = cards.iter().position(|c| c == &card_ref) {
                sel_ref.set(pos);
                update_selected_card_highlight(&cards, pos);
            }
        });
        card.add_controller(click);
    }

    card
}
