//! Grouped stack headers, notification cards, and incremental widget diffing for
//! [`NotificationDrawerSurface`].
//!
//! Decomposed into cohesive submodules:
//! - `sanitize_and_icon`: Bidi/control text sanitizer and bounded zero-TOCTOU icon resolver.
//! - `group_header`: Collapsible app notification stack header with weak-ref click/toggle handlers.
//! - `notif_card`: Individual notification card with sanitized action labels and weak-ref selection.
//! - `tests`: Bidi/control sanitization and icon path/name rejection unit tests.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;
use tokio::sync::mpsc::UnboundedSender;

use super::controls_and_keys::{SelectableItem, update_selected_card_highlight};
use super::format_and_sig::{
    display_entry_key, display_entry_sig, filter_notifications_by_query,
};
use super::grouping::{
    DisplayEntry, flatten_grouped_entries, group_notifications_by_app, prune_expanded_groups,
};
use crate::state::UiEvent;
use crate::surfaces::{clear_box_children, notification_bell_icon_name};

mod group_header;
mod notif_card;
mod sanitize_and_icon;

#[cfg(test)]
mod tests;

pub(super) use notif_card::build_notification_card_widget;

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

#[derive(Clone)]
pub(super) struct WeakDrawerRenderCtx {
    cards_box: glib::WeakRef<gtk4::Box>,
    card_widgets: Weak<RefCell<Vec<gtk4::Box>>>,
    rendered_cards: Weak<RefCell<HashMap<String, (u64, gtk4::Box)>>>,
    selectable_items: Weak<RefCell<Vec<SelectableItem>>>,
    selected_card_idx: Rc<Cell<usize>>,
    expanded_groups: Weak<RefCell<HashSet<String>>>,
    all_rows: Weak<RefCell<Vec<NotificationRow>>>,
    filter_query: Weak<RefCell<String>>,
    cards_sig: Rc<Cell<u64>>,
    locale: Rc<Cell<UiLocale>>,
    last_dnd_enabled: Rc<Cell<bool>>,
    ephemeral: bool,
    ui_tx: UnboundedSender<UiEvent>,
}

impl DrawerRenderCtx {
    pub(super) fn downgrade(&self) -> WeakDrawerRenderCtx {
        WeakDrawerRenderCtx {
            cards_box: self.cards_box.downgrade(),
            card_widgets: Rc::downgrade(&self.card_widgets),
            rendered_cards: Rc::downgrade(&self.rendered_cards),
            selectable_items: Rc::downgrade(&self.selectable_items),
            selected_card_idx: Rc::clone(&self.selected_card_idx),
            expanded_groups: Rc::downgrade(&self.expanded_groups),
            all_rows: Rc::downgrade(&self.all_rows),
            filter_query: Rc::downgrade(&self.filter_query),
            cards_sig: Rc::clone(&self.cards_sig),
            locale: Rc::clone(&self.locale),
            last_dnd_enabled: Rc::clone(&self.last_dnd_enabled),
            ephemeral: self.ephemeral,
            ui_tx: self.ui_tx.clone(),
        }
    }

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

impl WeakDrawerRenderCtx {
    pub(super) fn upgrade(&self) -> Option<DrawerRenderCtx> {
        Some(DrawerRenderCtx {
            cards_box: self.cards_box.upgrade()?,
            card_widgets: self.card_widgets.upgrade()?,
            rendered_cards: self.rendered_cards.upgrade()?,
            selectable_items: self.selectable_items.upgrade()?,
            selected_card_idx: Rc::clone(&self.selected_card_idx),
            expanded_groups: self.expanded_groups.upgrade()?,
            all_rows: self.all_rows.upgrade()?,
            filter_query: self.filter_query.upgrade()?,
            cards_sig: Rc::clone(&self.cards_sig),
            locale: Rc::clone(&self.locale),
            last_dnd_enabled: Rc::clone(&self.last_dnd_enabled),
            ephemeral: self.ephemeral,
            ui_tx: self.ui_tx.clone(),
        })
    }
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
                    group_header::build_group_header_widget(group, *expanded, loc, rctx)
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
