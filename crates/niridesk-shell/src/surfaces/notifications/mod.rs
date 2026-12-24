//! Surface 4A: `Notification & Calendar Drawer` (`Mod+N`, `namespace = "niridesk-notifications"`,
//! `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! Modular architecture (`AGENTS.md` Rule 3.1):
//! - `mod.rs`: surface struct, re-exports, and `NotificationDrawerSurface::new`.
//! - `sync_and_lifecycle.rs`: runtime anchoring, animations, sync, and synthetic input handlers.
//! - `controls_and_keys.rs`: OTP copy pill, snooze/quiet controls, and keyboard dispatcher.
//! - `card_widgets.rs`: `DrawerRenderCtx`, stack headers, notification cards, and widget diffing.
//! - `format_and_sig.rs`: filtering, localized badge strings, and row/group diff signatures.
//! - `calendar_panel/`, `dnd_schedule.rs`, `grouping.rs`, `otp_extract.rs`, `tests.rs`.

pub(crate) mod calendar_panel;
mod card_widgets;
mod controls_and_keys;
pub(crate) mod dnd_schedule;
mod format_and_sig;
pub(crate) mod grouping;
pub(crate) mod otp_extract;
mod sync_and_lifecycle;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::NotificationRow;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{ShellModel, UiEvent};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, init_layer_window, install_reliable_focus_grab,
};

use self::calendar_panel::CalendarPanel;
use self::card_widgets::{DrawerRenderCtx, sync_drawer_card_widgets};
#[cfg(test)]
use self::controls_and_keys::SelectableItem;
use self::controls_and_keys::{dispatch_notification_key, refresh_snooze_button_classes, sync_quiet_buttons};
use self::dnd_schedule::{DndScheduleController, DndSnoozePreset, format_quiet_window};

pub(crate) use self::controls_and_keys::build_otp_copy_button;
#[cfg(test)]
pub(crate) use self::controls_and_keys::step_notification_selection;
pub(crate) use self::format_and_sig::{filter_notifications_by_query, format_drawer_unread_label};
#[cfg(test)]
pub(crate) use self::format_and_sig::format_group_badge;
pub(crate) use self::otp_extract::extract_otp_code;

/// Load the full retained notification history into the scrollable viewport so dismissing a card
/// never causes hidden older records to back-fill ("越删越多").
pub(super) const MAX_DRAWER_CARDS: usize = niridesk_sys::MAX_NOTIFICATION_ENTRIES;

pub struct NotificationDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    drawer_revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    calendar: CalendarPanel,
    #[cfg(test)]
    cal_grid: gtk4::Grid,
    dnd_btn: gtk4::Button,
    snooze_label: gtk4::Label,
    snooze_buttons: Vec<(DndSnoozePreset, gtk4::Button)>,
    quiet_label: gtk4::Label,
    quiet_toggle_btn: gtk4::Button,
    quiet_window_btn: gtk4::Button,
    dnd_schedule: Rc<DndScheduleController>,
    read_btn: gtk4::Button,
    clear_btn: gtk4::Button,
    clear_armed: Rc<Cell<bool>>,
    clear_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    unread_label: gtk4::Label,
    search_entry: gtk4::SearchEntry,
    last_unread_count: Rc<Cell<u32>>,
    scroller: gtk4::ScrolledWindow,
    render_ctx: DrawerRenderCtx,
    header_loc_dnd: Cell<Option<(UiLocale, bool)>>,
    last_unread: Cell<Option<u32>>,
    prewarm_active: Rc<Cell<bool>>,
    pending_focus: Rc<Cell<bool>>,
    had_active_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl NotificationDrawerSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let ephemeral = model.ephemeral;
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "NiriDesk 通知与日历",
            "NiriDesk Notifications & Calendar",
        )));
        init_layer_window(
            &window,
            "niridesk-notifications",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );
        anchor_flyout_for_kind(
            &window,
            model.snapshot.rail_edge,
            FlyoutKind::NotificationDrawer,
        );

        let locale = Rc::new(Cell::new(loc));
        let pending_focus = Rc::new(Cell::new(false));
        let had_active_focus = Rc::new(Cell::new(false));
        let last_dnd_enabled = Rc::new(Cell::new(model.snapshot.dnd_enabled));
        let last_unread_count = Rc::new(Cell::new(model.snapshot.unread_notifications));
        let dnd_schedule = Rc::new(DndScheduleController::new(ephemeral));

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer_revealer = gtk4::Revealer::new();
        drawer_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        drawer_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        drawer_revealer.set_reveal_child(true);
        drawer_revealer.set_vexpand(true);

        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        drawer.add_css_class("nd-notification-drawer");
        drawer.set_size_request(400, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(0);
        drawer.set_margin_bottom(0);
        drawer.set_margin_start(0);
        drawer.set_margin_end(0);

        // ---------------------------------------------------------------------
        // 1. Modular Chinese Lunar Calendar & Inline Scheduled Reminders Card
        // ---------------------------------------------------------------------
        let calendar = CalendarPanel::new(
            loc,
            model.theme.reduced_motion,
            Rc::clone(&locale),
            ui_tx.clone(),
        );
        #[cfg(test)]
        let cal_grid = calendar.cal_grid().clone();
        drawer.append(calendar.card());

        // ---------------------------------------------------------------------
        // 2. Notification Controls Bar (`勿扰模式`, `全部已读`, `清空`)
        // ---------------------------------------------------------------------
        let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unread_label = gtk4::Label::new(None);
        unread_label.add_css_class("nd-overline");
        unread_label.set_hexpand(true);
        unread_label.set_halign(gtk4::Align::Start);

        let dnd_btn = gtk4::Button::with_label(tr(loc, "勿扰模式", "DND"));
        dnd_btn.add_css_class("nd-chip");
        dnd_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            dnd_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }

        let read_btn = gtk4::Button::with_label(tr(loc, "全部已读", "Mark Read"));
        read_btn.add_css_class("nd-action-btn");
        read_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            read_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MarkAllNotificationsRead);
            });
        }

        let clear_armed = Rc::new(Cell::new(false));
        let clear_arm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let clear_btn = gtk4::Button::with_label(tr(loc, "清空", "Clear"));
        clear_btn.add_css_class("nd-action-btn");
        clear_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            let armed = Rc::clone(&clear_armed);
            let timer_ref = Rc::clone(&clear_arm_timer);
            let loc_ref = Rc::clone(&locale);
            clear_btn.connect_clicked(move |btn| {
                if armed.get() {
                    if let Some(src) = timer_ref.borrow_mut().take() {
                        src.remove();
                    }
                    armed.set(false);
                    btn.remove_css_class("destructive");
                    let l = loc_ref.get();
                    btn.set_label(tr(l, "清空", "Clear"));
                    let tip = tr(l, "清空所有历史通知", "Clear all notification history");
                    btn.set_tooltip_text(Some(tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    let _ = tx.send(UiEvent::ClearAllNotifications);
                } else {
                    if let Some(src) = timer_ref.borrow_mut().take() {
                        src.remove();
                    }
                    armed.set(true);
                    btn.add_css_class("destructive");
                    let l = loc_ref.get();
                    btn.set_label(tr(l, "确认清空", "Confirm"));
                    let arm_tip = tr(
                        l,
                        "再次点击确认清空全部通知",
                        "Click again to confirm clearing all notifications",
                    );
                    btn.set_tooltip_text(Some(arm_tip));
                    btn.update_property(&[gtk4::accessible::Property::Label(arm_tip)]);
                    let btn_c = btn.clone();
                    let armed_c = Rc::clone(&armed);
                    let timer_c = Rc::clone(&timer_ref);
                    let loc_c = Rc::clone(&loc_ref);
                    let src = glib::timeout_add_local_once(Duration::from_secs(3), move || {
                        *timer_c.borrow_mut() = None;
                        armed_c.set(false);
                        btn_c.remove_css_class("destructive");
                        let l = loc_c.get();
                        btn_c.set_label(tr(l, "清空", "Clear"));
                        let tip = tr(l, "清空所有历史通知", "Clear all notification history");
                        btn_c.set_tooltip_text(Some(tip));
                        btn_c.update_property(&[gtk4::accessible::Property::Label(tip)]);
                    });
                    *timer_ref.borrow_mut() = Some(src);
                }
            });
        }

        ctrl_row.append(&unread_label);
        ctrl_row.append(&dnd_btn);
        ctrl_row.append(&read_btn);
        ctrl_row.append(&clear_btn);
        drawer.append(&ctrl_row);

        // ---------------------------------------------------------------------
        // 2B. Timed DND Snooze Pills (`30m` / `1h` / `2h` / `Off`) & Quiet Hours
        // ---------------------------------------------------------------------
        let snooze_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let snooze_label = gtk4::Label::new(Some(tr(loc, "定时勿扰", "Snooze")));
        snooze_label.add_css_class("nd-overline");
        snooze_label.set_hexpand(true);
        snooze_label.set_halign(gtk4::Align::Start);
        snooze_row.append(&snooze_label);

        let mut snooze_buttons = Vec::with_capacity(DndSnoozePreset::ALL.len());
        let snooze_btn_group: Rc<RefCell<Vec<(DndSnoozePreset, gtk4::Button)>>> =
            Rc::new(RefCell::new(Vec::new()));
        for preset in DndSnoozePreset::ALL {
            let b = gtk4::Button::with_label(preset.label(loc));
            b.add_css_class("nd-chip");
            b.set_cursor_from_name(Some("pointer"));
            snooze_row.append(&b);
            snooze_buttons.push((preset, b.clone()));
            snooze_btn_group.borrow_mut().push((preset, b));
        }
        for (preset, btn) in &snooze_buttons {
            let sched = Rc::clone(&dnd_schedule);
            let dnd_flag = Rc::clone(&last_dnd_enabled);
            let tx = ui_tx.clone();
            let grp = Rc::clone(&snooze_btn_group);
            let p = *preset;
            btn.connect_clicked(move |_| {
                sched.apply_snooze(p, &dnd_flag, &tx);
                refresh_snooze_button_classes(&grp.borrow(), sched.active_preset.get());
            });
        }
        drawer.append(&snooze_row);

        let quiet_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let quiet_label = gtk4::Label::new(Some(tr(loc, "免打扰时段", "Quiet Hours")));
        quiet_label.add_css_class("nd-overline");
        quiet_label.set_hexpand(true);
        quiet_label.set_halign(gtk4::Align::Start);

        let quiet_toggle_btn = gtk4::Button::with_label(tr(loc, "未启用", "Off"));
        quiet_toggle_btn.add_css_class("nd-chip");
        quiet_toggle_btn.set_cursor_from_name(Some("pointer"));

        let quiet_window_btn =
            gtk4::Button::with_label(&format_quiet_window(&dnd_schedule.config.borrow()));
        quiet_window_btn.add_css_class("nd-chip");
        quiet_window_btn.add_css_class("nd-tabular");
        quiet_window_btn.set_cursor_from_name(Some("pointer"));

        {
            let sched = Rc::clone(&dnd_schedule);
            let dnd_flag = Rc::clone(&last_dnd_enabled);
            let tx = ui_tx.clone();
            let loc_r = Rc::clone(&locale);
            let win_btn = quiet_window_btn.clone();
            quiet_toggle_btn.connect_clicked(move |btn| {
                sched.toggle_quiet_hours(&dnd_flag, &tx);
                sync_quiet_buttons(btn, &win_btn, &sched.config.borrow(), loc_r.get());
            });
        }
        {
            let sched = Rc::clone(&dnd_schedule);
            let dnd_flag = Rc::clone(&last_dnd_enabled);
            let tx = ui_tx.clone();
            let loc_r = Rc::clone(&locale);
            let tog_btn = quiet_toggle_btn.clone();
            quiet_window_btn.connect_clicked(move |btn| {
                sched.cycle_quiet_window(&dnd_flag, &tx);
                sync_quiet_buttons(&tog_btn, btn, &sched.config.borrow(), loc_r.get());
            });
        }

        quiet_row.append(&quiet_label);
        quiet_row.append(&quiet_toggle_btn);
        quiet_row.append(&quiet_window_btn);
        drawer.append(&quiet_row);

        // Arm the 60s quiet-hours ticker ONLY if the persisted schedule has it enabled.
        dnd_schedule.sync_quiet_timer(&last_dnd_enabled, &ui_tx);

        // ---------------------------------------------------------------------
        // 3. Search Filter & Scrollable Grouped Notification Cards List
        // ---------------------------------------------------------------------
        let filter_query = Rc::new(RefCell::new(String::new()));
        let all_rows: Rc<RefCell<Vec<NotificationRow>>> = Rc::new(RefCell::new(Vec::new()));
        let search_entry = gtk4::SearchEntry::new();
        search_entry.add_css_class("nd-omniray-entry");
        search_entry.set_search_delay(120);
        let search_tip = tr(
            loc,
            "按应用名称、标题或正文筛选通知 (Ctrl+F)…",
            "Filter by app, summary, or body (Ctrl+F)…",
        );
        search_entry.set_placeholder_text(Some(search_tip));
        search_entry.set_tooltip_text(Some(search_tip));
        search_entry.update_property(&[gtk4::accessible::Property::Label(search_tip)]);
        drawer.append(&search_entry);

        let scroller = gtk4::ScrolledWindow::new();
        scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroller.set_vexpand(true);
        scroller.set_min_content_height(220);

        let cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        scroller.set_child(Some(&cards_box));
        drawer.append(&scroller);

        drawer_revealer.set_child(Some(&drawer));
        outer.append(&drawer_revealer);
        {
            let outer_c = outer.clone();
            let drawer_c = drawer.clone();
            let tx_c = ui_tx.clone();
            let click = gtk4::GestureClick::new();
            click.set_button(1);
            click.connect_released(move |_, _, x, y| {
                let inside_drawer = outer_c
                    .pick(x, y, gtk4::PickFlags::DEFAULT)
                    .is_some_and(|w| w == drawer_c || w.is_ancestor(&drawer_c));
                if !inside_drawer {
                    let _ = tx_c.send(UiEvent::Surface {
                        surface: ShellSurface::Notifications,
                        action: SurfaceAction::Close,
                    });
                }
            });
            outer.add_controller(click);
        }
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &dnd_btn, &pending_focus);

        // Auto-dismiss drawer if user clicks outside onto another window / desktop.
        {
            let had_focus = Rc::clone(&had_active_focus);
            let tx = ui_tx.clone();
            window.connect_is_active_notify(move |win| {
                if !win.is_visible() {
                    had_focus.set(false);
                    return;
                }
                if win.is_active() {
                    had_focus.set(true);
                } else if had_focus.replace(false) {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::Notifications,
                        action: SurfaceAction::Close,
                    });
                }
            });
        }

        let render_ctx = DrawerRenderCtx {
            cards_box,
            card_widgets: Rc::new(RefCell::new(Vec::new())),
            rendered_cards: Rc::new(RefCell::new(HashMap::new())),
            selectable_items: Rc::new(RefCell::new(Vec::new())),
            selected_card_idx: Rc::new(Cell::new(0)),
            expanded_groups: Rc::new(RefCell::new(HashSet::new())),
            all_rows,
            filter_query,
            cards_sig: Rc::new(Cell::new(0)),
            locale: Rc::clone(&locale),
            last_dnd_enabled: Rc::clone(&last_dnd_enabled),
            ephemeral,
            ui_tx: ui_tx.clone(),
        };

        // Full Capture-phase keyboard navigation (`Mod+N`)
        {
            let cal_weak = calendar.downgrade();
            let rctx = render_ctx.clone();
            let scroller_ref = scroller.clone();
            let win_ref = window.clone();
            let search_ref = search_entry.clone();
            let dnd_focus_ref = dnd_btn.clone();
            let clear_btn_ref = clear_btn.clone();

            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
                let Some(cal_ref) = cal_weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
                if ctrl && (keyval == gdk4::Key::f || keyval == gdk4::Key::F) {
                    let _ = search_ref.grab_focus();
                    return glib::Propagation::Stop;
                }

                let in_entry = GtkWindowExt::focus(&win_ref).is_some_and(|w| {
                    w.is::<gtk4::Editable>()
                        || w.ancestor(gtk4::Editable::static_type()).is_some()
                        || w.is::<gtk4::TextView>()
                        || w.ancestor(gtk4::TextView::static_type()).is_some()
                });
                if in_entry {
                    if keyval == gdk4::Key::Escape {
                        if cal_ref.is_add_entry_open() {
                            cal_ref.close_add_entry();
                            let _ = dnd_focus_ref.grab_focus();
                            return glib::Propagation::Stop;
                        }
                        if !rctx.filter_query.borrow().is_empty() || !search_ref.text().is_empty() {
                            search_ref.set_text("");
                            let _ = dnd_focus_ref.grab_focus();
                            return glib::Propagation::Stop;
                        }
                    } else if !matches!(keyval, gdk4::Key::Up | gdk4::Key::Down)
                        || cal_ref.is_add_entry_open()
                    {
                        // Do not intercept Return/KP_Enter/1/2/3 inside search or reminder entries
                        // so IME confirmation and typing never trigger card shortcuts.
                        return glib::Propagation::Proceed;
                    }
                } else if keyval == gdk4::Key::Escape {
                    if cal_ref.is_add_entry_open() {
                        cal_ref.close_add_entry();
                        return glib::Propagation::Stop;
                    }
                    if !rctx.filter_query.borrow().is_empty() || !search_ref.text().is_empty() {
                        search_ref.set_text("");
                        return glib::Propagation::Stop;
                    }
                }
                if (keyval == gdk4::Key::Return
                    || keyval == gdk4::Key::KP_Enter
                    || keyval == gdk4::Key::space)
                    && let Some(focused) = GtkWindowExt::focus(&win_ref)
                    && (focused.downcast_ref::<gtk4::Button>().is_some()
                        || focused.ancestor(gtk4::Button::static_type()).is_some())
                {
                    return glib::Propagation::Proceed;
                }
                if dispatch_notification_key(
                    keyval,
                    &cal_ref,
                    &rctx,
                    &scroller_ref,
                    &clear_btn_ref,
                ) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            window.add_controller(key_ctrl);
        }

        calendar.sync_from_store(&model.store);

        let surface = Self {
            window,
            drawer_revealer,
            anim_gen: Rc::new(Cell::new(0)),
            calendar,
            #[cfg(test)]
            cal_grid,
            dnd_btn,
            snooze_label,
            snooze_buttons,
            quiet_label,
            quiet_toggle_btn,
            quiet_window_btn,
            dnd_schedule,
            read_btn,
            clear_btn,
            clear_armed,
            clear_arm_timer,
            unread_label,
            search_entry,
            last_unread_count,
            scroller,
            render_ctx,
            header_loc_dnd: Cell::new(None),
            last_unread: Cell::new(None),
            prewarm_active: Rc::new(Cell::new(false)),
            pending_focus,
            had_active_focus,
            ui_tx,
        };
        {
            let rctx = surface.render_ctx.clone();
            let pactive = Rc::clone(&surface.prewarm_active);
            let unread_lbl = surface.unread_label.clone();
            let last_unread = Rc::clone(&surface.last_unread_count);
            surface.search_entry.connect_search_changed(move |entry| {
                let q = entry.text().trim().to_string();
                *rctx.filter_query.borrow_mut() = q.clone();
                let total_rows = rctx.all_rows.borrow().clone();
                if pactive.get() && total_rows.is_empty() {
                    return;
                }
                pactive.set(false);
                let filtered = filter_notifications_by_query(&total_rows, &q);
                let loc = rctx.locale.get();
                unread_lbl.set_text(&format_drawer_unread_label(
                    loc,
                    last_unread.get(),
                    &q,
                    filtered.len(),
                    total_rows.len(),
                ));
                sync_drawer_card_widgets(
                    &rctx,
                    &filtered,
                    total_rows.is_empty(),
                    &q,
                    loc,
                    rctx.last_dnd_enabled.get(),
                );
            });
        }
        surface.sync_from_model(model);
        surface
    }
}

impl Drop for NotificationDrawerSurface {
    fn drop(&mut self) {
        if let Some(src) = self.clear_arm_timer.borrow_mut().take() {
            src.remove();
        }
        self.dnd_schedule.cancel_timers();
    }
}
