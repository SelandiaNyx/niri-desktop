//! Runtime lifecycle, anchoring, animations, header/calendar/model sync, and synthetic
//! test input handlers for [`NotificationDrawerSurface`].

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;
use tokio::sync::mpsc::UnboundedSender;

use super::card_widgets::{build_notification_card_widget, sync_drawer_card_widgets};
use super::controls_and_keys::{
    dispatch_notification_key, refresh_snooze_button_classes, sync_quiet_buttons,
};
use super::dnd_schedule::DndSnoozePreset;
use super::format_and_sig::{filter_notifications_by_query, format_drawer_unread_label};
use super::{MAX_DRAWER_CARDS, NotificationDrawerSurface};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    clear_box_children, trigger_reliable_focus_grab,
};

impl NotificationDrawerSurface {

    pub fn grab_initial_focus(&self) {
        self.had_active_focus.set(false);
        trigger_reliable_focus_grab(&self.dnd_btn, &self.pending_focus);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.drawer_revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        anchor_flyout_for_kind(
            &self.window,
            model.snapshot.rail_edge,
            FlyoutKind::NotificationDrawer,
        );
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        self.disarm_clear_confirm(self.render_ctx.locale.get());
        animate_revealer_close(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub(crate) fn set_prewarm_card_sample(&self, active: bool) {
        if !self.render_ctx.all_rows.borrow().is_empty() {
            self.prewarm_active.set(false);
            return;
        }
        if active {
            self.prewarm_active.set(true);
            clear_box_children(&self.render_ctx.cards_box);
            for i in 0..20_i64 {
                let sample = NotificationRow {
                    id: -1 - i,
                    external_id: None,
                    app_name: "NiriDesk".to_string(),
                    app_icon: "dialog-information-symbolic".to_string(),
                    summary: "预热 🧪🔥🐱👨‍👩‍👧‍👦 👩‍🔬🏳️‍🌈 通知排版".to_string(),
                    body: "空间猫娘通知排版与换行省略号预热文本 🧪👨‍👩‍👧‍👦 👩‍🔬🏳️‍🌈 Warmup multi-line CJK and Emoji ZWJ wrapping layout inside GtkScrolledWindow".to_string(),
                    category: String::new(),
                    urgency: if i == 0 { 2 } else { 1 },
                    actions: vec![
                        ("default".to_string(), "打开".to_string()),
                        ("dismiss".to_string(), "忽略".to_string()),
                    ],
                    timestamp_ms: 0,
                    read: true,
                };
                let card = build_notification_card_widget(
                    &sample,
                    self.render_ctx.locale.get(),
                    false,
                    &self.render_ctx,
                );
                self.render_ctx.cards_box.append(&card);
            }
            self.render_ctx.cards_sig.set(0);
        } else {
            self.prewarm_active.set(false);
            self.clear_cached_cards();
        }
    }

    pub fn clear_cached_cards(&self) {
        clear_box_children(&self.render_ctx.cards_box);
        self.render_ctx.card_widgets.borrow_mut().clear();
        self.render_ctx.rendered_cards.borrow_mut().clear();
        self.render_ctx.selectable_items.borrow_mut().clear();
        self.render_ctx.expanded_groups.borrow_mut().clear();
        self.render_ctx.all_rows.borrow_mut().clear();
        self.render_ctx.cards_sig.set(0);
    }

    fn disarm_clear_confirm(&self, loc: UiLocale) {
        if let Some(src) = self.clear_arm_timer.borrow_mut().take() {
            src.remove();
        }
        if self.clear_armed.replace(false) {
            self.clear_btn.remove_css_class("destructive");
            self.clear_btn.set_label(tr(loc, "清空", "Clear"));
            let clear_tip = tr(loc, "清空所有历史通知", "Clear all notification history");
            self.clear_btn.set_tooltip_text(Some(clear_tip));
            self.clear_btn
                .update_property(&[gtk4::accessible::Property::Label(clear_tip)]);
        }
    }

    /// Fast `O(1)` header & DND pill update without rebuilding the scrolled card list.
    pub fn sync_header_only(&self, model: &ShellModel) {
        let loc = model.locale();
        let dnd = model.snapshot.dnd_enabled;
        let unread = model.snapshot.unread_notifications;
        let locale_changed = self.render_ctx.locale.replace(loc) != loc;
        let chrome_changed = self.header_loc_dnd.replace(Some((loc, dnd))) != Some((loc, dnd));

        self.render_ctx.last_dnd_enabled.set(dnd);
        self.last_unread_count.set(unread);
        self.dnd_schedule.observe_dnd_state(dnd);
        refresh_snooze_button_classes(&self.snooze_buttons, self.dnd_schedule.active_preset.get());

        if chrome_changed {
            self.window.set_title(Some(tr(
                loc,
                "NiriDesk 通知与日历",
                "NiriDesk Notifications & Calendar",
            )));
            self.calendar.sync_chrome_labels();

            let read_lbl = tr(loc, "全部已读", "Mark Read");
            self.read_btn.set_label(read_lbl);
            let read_tip = tr(loc, "将所有通知标记为已读", "Mark all notifications as read");
            self.read_btn.set_tooltip_text(Some(read_tip));
            self.read_btn
                .update_property(&[gtk4::accessible::Property::Label(read_tip)]);

            let clear_lbl = tr(loc, "清空", "Clear");
            if !self.clear_armed.get() {
                self.clear_btn.set_label(clear_lbl);
                let clear_tip = tr(loc, "清空所有历史通知", "Clear all notification history");
                self.clear_btn.set_tooltip_text(Some(clear_tip));
                self.clear_btn
                    .update_property(&[gtk4::accessible::Property::Label(clear_tip)]);
            }

            if dnd {
                self.dnd_btn.add_css_class("active");
                self.dnd_btn
                    .set_label(tr(loc, "勿扰已开启", "DND Active"));
            } else {
                self.dnd_btn.remove_css_class("active");
                self.dnd_btn
                    .set_label(tr(loc, "勿扰模式", "DND"));
            }
            let dnd_tip = tr(
                loc,
                "开启或关闭桌面勿扰模式",
                "Toggle desktop Do Not Disturb mode",
            );
            self.dnd_btn.set_tooltip_text(Some(dnd_tip));
            self.dnd_btn
                .update_property(&[gtk4::accessible::Property::Label(dnd_tip)]);

            self.snooze_label
                .set_text(tr(loc, "定时勿扰", "Snooze"));
            for (preset, btn) in &self.snooze_buttons {
                btn.set_label(preset.label(loc));
                let tip = match preset {
                    DndSnoozePreset::Minutes30 => {
                        tr(loc, "开启 30 分钟勿扰", "Snooze notifications for 30 minutes")
                    }
                    DndSnoozePreset::Hours1 => {
                        tr(loc, "开启 1 小时勿扰", "Snooze notifications for 1 hour")
                    }
                    DndSnoozePreset::Hours2 => {
                        tr(loc, "开启 2 小时勿扰", "Snooze notifications for 2 hours")
                    }
                    DndSnoozePreset::Off => {
                        tr(loc, "关闭勿扰与定时", "Disable DND and cancel snooze")
                    }
                };
                btn.set_tooltip_text(Some(tip));
                btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
            }

            self.quiet_label
                .set_text(tr(loc, "免打扰时段", "Quiet Hours"));
            sync_quiet_buttons(
                &self.quiet_toggle_btn,
                &self.quiet_window_btn,
                &self.dnd_schedule.config.borrow(),
                loc,
            );

            let search_tip = tr(
                loc,
                "按应用名称、标题或正文筛选通知 (Ctrl+F)…",
                "Filter by app, summary, or body (Ctrl+F)…",
            );
            self.search_entry.set_placeholder_text(Some(search_tip));
            self.search_entry.set_tooltip_text(Some(search_tip));
            self.search_entry
                .update_property(&[gtk4::accessible::Property::Label(search_tip)]);
            let clear_search_tip = tr(loc, "清空筛选", "Clear filter");
            let mut child_opt = self.search_entry.first_child();
            while let Some(child) = child_opt {
                if let Some(img) = child.downcast_ref::<gtk4::Image>()
                    && img.icon_name().as_deref() == Some("edit-clear-symbolic")
                {
                    img.set_tooltip_text(Some(clear_search_tip));
                    img.update_property(&[gtk4::accessible::Property::Label(clear_search_tip)]);
                }
                child_opt = child.next_sibling();
            }
        }

        if chrome_changed || self.last_unread.replace(Some(unread)) != Some(unread) {
            let q = self.render_ctx.filter_query.borrow();
            let all = self.render_ctx.all_rows.borrow();
            let matched = if q.is_empty() {
                all.len()
            } else {
                filter_notifications_by_query(&all, &q).len()
            };
            self.unread_label.set_text(&format_drawer_unread_label(
                loc,
                unread,
                &q,
                matched,
                all.len(),
            ));
            let empty_read_tip = tr(loc, "当前没有未读通知", "No unread notifications");
            let active_read_tip = tr(loc, "将所有通知标记为已读", "Mark all notifications as read");
            let read_tip = if unread > 0 {
                active_read_tip
            } else {
                empty_read_tip
            };
            self.read_btn.set_tooltip_text(Some(read_tip));
            self.read_btn
                .update_property(&[gtk4::accessible::Property::Label(read_tip)]);
            self.read_btn.set_sensitive(unread > 0);
        }

        if locale_changed {
            self.calendar.sync_from_store(&model.store);
        }
    }

    pub(crate) fn finish_reminder_add(&self, saved: bool) {
        self.calendar.finish_add(saved);
    }

    /// Refresh only the Lunar calendar & selected-day reminders from SQLite (zero notification list churn).
    pub fn sync_calendar_only(&self, model: &ShellModel) {
        self.render_ctx.locale.set(model.locale());
        self.calendar.mark_reminders_dirty();
        self.calendar.sync_from_store(&model.store);
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.render_ctx.locale.set(loc);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        self.calendar.set_reduced_motion(model.theme.reduced_motion);
        self.sync_header_only(model);
        self.calendar.sync_from_store(&model.store);

        let rows: Vec<_> = model.store.notifications().take(MAX_DRAWER_CARDS).cloned()
            .map(|mut row| {
                // A stored notification may outlive its D-Bus actions, or keep an
                // ID that a different notification has since replaced.
                if !row.external_id.is_some_and(|id| {
                    model.ext_id_to_db_id.get(&id) == Some(&row.id)
                        && model.active_dbus_ext_ids.get(&id).is_some_and(|lease| lease.active())
                }) {
                    row.actions.clear();
                }
                row
            }).collect();
        self.clear_btn.set_sensitive(!rows.is_empty());
        if rows.is_empty() {
            self.disarm_clear_confirm(loc);
            let empty_clear_tip = tr(loc, "通知列表已清空", "No notifications to clear");
            self.clear_btn.set_tooltip_text(Some(empty_clear_tip));
            self.clear_btn
                .update_property(&[gtk4::accessible::Property::Label(empty_clear_tip)]);
        } else if !self.clear_armed.get() {
            let clear_tip = tr(loc, "清空所有历史通知", "Clear all notification history");
            self.clear_btn.set_tooltip_text(Some(clear_tip));
            self.clear_btn
                .update_property(&[gtk4::accessible::Property::Label(clear_tip)]);
        }

        let total_len = rows.len();
        if self.prewarm_active.get() && total_len == 0 {
            return;
        }
        self.prewarm_active.set(false);
        *self.render_ctx.all_rows.borrow_mut() = rows;
        let query = self.render_ctx.filter_query.borrow().clone();
        let filtered = filter_notifications_by_query(&self.render_ctx.all_rows.borrow(), &query);
        self.unread_label.set_text(&format_drawer_unread_label(
            loc,
            model.snapshot.unread_notifications,
            &query,
            filtered.len(),
            total_len,
        ));

        sync_drawer_card_widgets(
            &self.render_ctx,
            &filtered,
            total_len == 0,
            &query,
            loc,
            model.snapshot.dnd_enabled,
        );
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        if keyval == 0xff1b {
            return true;
        }
        let mapped = match keyval {
            0xff52 => Some(gdk4::Key::Up),
            0xff54 => Some(gdk4::Key::Down),
            0xff51 => Some(gdk4::Key::Left),
            0xff53 => Some(gdk4::Key::Right),
            0xff0d | 0xff8d => Some(gdk4::Key::Return),
            0xff08 => Some(gdk4::Key::BackSpace),
            0xffff => Some(gdk4::Key::Delete),
            0xff55 => Some(gdk4::Key::Page_Up),
            0xff56 => Some(gdk4::Key::Page_Down),
            0x0020 => Some(gdk4::Key::space),
            0x0031 => Some(gdk4::Key::_1),
            0x0032 => Some(gdk4::Key::_2),
            0x0033 => Some(gdk4::Key::_3),
            0x006a | 0x004a => Some(gdk4::Key::j),
            0x006b | 0x004b => Some(gdk4::Key::k),
            0x0068 | 0x0048 => Some(gdk4::Key::h),
            0x006c | 0x004c => Some(gdk4::Key::l),
            0x0078 | 0x0058 => Some(gdk4::Key::x),
            0x0063 | 0x0043 => Some(gdk4::Key::c),
            0x0064 | 0x0044 => Some(gdk4::Key::d),
            0x0074 | 0x0054 => Some(gdk4::Key::t),
            0x0061 | 0x0041 => Some(gdk4::Key::a),
            0x0076 | 0x0056 => Some(gdk4::Key::v),
            0x005b => Some(gdk4::Key::bracketleft),
            0x005d => Some(gdk4::Key::bracketright),
            _ => None,
        };
        if let Some(key) = mapped {
            let _ = dispatch_notification_key(
                key,
                &self.calendar,
                &self.render_ctx,
                &self.scroller,
                &self.clear_btn,
            );
        }
        false
    }

    pub fn handle_synthetic_scroll(&self, dy: f64) {
        if !dy.is_finite() {
            return;
        }
        let adj = self.scroller.vadjustment();
        let lower = adj.lower();
        let upper = adj.upper();
        let page = adj.page_size();
        let cur = adj.value();
        if !lower.is_finite() || !upper.is_finite() || !page.is_finite() || !cur.is_finite() {
            return;
        }
        let max_v = (upper - page).max(lower);
        let target = cur - dy;
        if !max_v.is_finite() || max_v < lower || !target.is_finite() {
            return;
        }
        adj.set_value(target.clamp(lower, max_v));
    }

    /// Expose a reference to the notification `ui_tx` for completeness without breaking callers.
    // Intentionally retained pub(crate) accessor for ui_tx completeness; no current in-crate callers.
    #[allow(dead_code)]
    pub(crate) fn ui_sender(&self) -> &UnboundedSender<UiEvent> {
        &self.ui_tx
    }
}
