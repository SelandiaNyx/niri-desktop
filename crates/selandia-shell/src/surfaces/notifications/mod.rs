//! Surface 4A: `Notification & Calendar Drawer` (`Mod+N`, `namespace = "selandia-notifications"`,
//! `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! Modular architecture (`AGENTS.md` Rule 3.1):
//! - `mod.rs`: drawer surface shell, calendar grid, keyboard dispatcher, card/stack rendering, and
//!   reusable 1-click OTP copy pill ([`build_otp_copy_button`]).
//! - `grouping.rs`: app-grouped collapsible stack data model & flatten/prune helpers.
//! - `otp_extract.rs`: pure-Rust zero-dependency bilingual 2FA/OTP verification code scanner.
//! - `dnd_schedule.rs`: timed DND snooze presets (`30m`/`1h`/`2h`/`Off`) & quiet-hours scheduler.
//! - `tests.rs`: unit tests covering OTP extraction, grouping, DND schedules, filtering, and GTK.
//!
//! Keyboard controls:
//! - `Up`/`Down` or `j`/`k`: select notification card or stack header
//! - `Return`/`Space`: trigger default action / mark read (or expand/collapse selected stack)
//! - `1`/`2`/`3`: invoke action chip #1/#2/#3 on the selected card (or latest card in a stack)
//! - `Delete`/`BackSpace`/`x`: dismiss selected notification (or clear selected stack)
//! - `c`/`C`: armed two-step Clear All
//! - `d`/`D`: toggle Do Not Disturb
//! - `Left`/`Right` or `h`/`l`: step calendar day
//! - `[`/`]` or `PageUp`/`PageDown`: previous/next month
//! - `t`/`T`: jump to Today
//! - `Ctrl+F`: focus filter entry
//! - `Escape`: clear filter if active, otherwise close drawer.

pub(crate) mod dnd_schedule;
pub(crate) mod grouping;
pub(crate) mod otp_extract;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, IpcClient, ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::NotificationRow;
use selandia_sys::system_ops::notification_rules::silence_app_default;
use tokio::sync::mpsc::UnboundedSender;

use crate::notifications_dbus::NotificationCloseReason;
use crate::state::{
    ShellModel, UiEvent, build_month_calendar_grid, days_in_month, format_unix_hhmm, iso_weekday,
    local_clock_parts, month_en_short, step_calendar_day, step_year_month, weekday_short,
};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, animate_revealer_close, animate_revealer_open,
    clear_box_children, init_layer_window, install_reliable_focus_grab,
    notification_bell_icon_name, trigger_reliable_focus_grab,
};

use self::dnd_schedule::{DndScheduleController, DndSnoozePreset, format_quiet_window};
use self::grouping::{
    DisplayEntry, NotificationGroup, flatten_grouped_entries, group_notifications_by_app,
    prune_expanded_groups, toggle_group_expanded,
};
pub(crate) use self::otp_extract::extract_otp_code;

const MAX_DRAWER_CARDS: usize = 24;

#[derive(Debug, Clone)]
enum SelectableItem {
    Notification(NotificationRow),
    GroupHeader {
        key: String,
        items: Vec<NotificationRow>,
    },
}

#[derive(Clone)]
struct DrawerRenderCtx {
    cards_box: gtk4::Box,
    card_widgets: Rc<RefCell<Vec<gtk4::Box>>>,
    rendered_cards: Rc<RefCell<HashMap<String, (u64, gtk4::Box)>>>,
    selectable_items: Rc<RefCell<Vec<SelectableItem>>>,
    selected_card_idx: Rc<Cell<usize>>,
    expanded_groups: Rc<RefCell<HashSet<String>>>,
    all_rows: Rc<RefCell<Vec<NotificationRow>>>,
    filter_query: Rc<RefCell<String>>,
    cards_sig: Rc<Cell<u64>>,
    locale: Rc<Cell<UiLocale>>,
    last_dnd_enabled: Rc<Cell<bool>>,
    ephemeral: bool,
    ui_tx: UnboundedSender<UiEvent>,
}

impl DrawerRenderCtx {
    fn resync_current(&self) {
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

pub struct NotificationDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    drawer_revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    cal_title_label: gtk4::Label,
    cal_selected_label: gtk4::Label,
    prev_m_btn: gtk4::Button,
    today_btn: gtk4::Button,
    next_m_btn: gtk4::Button,
    cal_grid: gtk4::Grid,
    view_year: Rc<Cell<i32>>,
    view_month: Rc<Cell<i32>>,
    selected_day: Rc<Cell<u8>>,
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
    cal_sig: Rc<Cell<u64>>,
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
            "Selandia 通知与日历",
            "Selandia Notifications & Calendar",
        )));
        init_layer_window(
            &window,
            "selandia-notifications",
            Layer::Overlay,
            KeyboardMode::Exclusive,
        );
        anchor_flyout_for_kind(
            &window,
            model.snapshot.rail_edge,
            FlyoutKind::NotificationDrawer,
        );

        let locale = Rc::new(Cell::new(loc));
        let cal_sig = Rc::new(Cell::new(0_u64));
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
        drawer.add_css_class("nyx-notification-drawer");
        drawer.set_size_request(400, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(0);
        drawer.set_margin_bottom(0);
        drawer.set_margin_start(0);
        drawer.set_margin_end(0);

        // ---------------------------------------------------------------------
        // 1. Interactive Month Calendar Header Card
        // ---------------------------------------------------------------------
        let (init_y, init_m, init_d, _init_dow, _, _) = local_clock_parts();
        let view_year = Rc::new(Cell::new(init_y));
        let view_month = Rc::new(Cell::new(init_m));
        let selected_day = Rc::new(Cell::new(init_d as u8));

        let cal_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cal_card.add_css_class("nyx-bento-card");

        let cal_nav = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let cal_title_label = gtk4::Label::new(None);
        cal_title_label.add_css_class("nyx-section-title");
        cal_title_label.add_css_class("nyx-tabular");
        cal_title_label.set_hexpand(true);
        cal_title_label.set_halign(gtk4::Align::Start);

        let prev_m_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
        prev_m_btn.add_css_class("nyx-icon-btn");
        prev_m_btn.set_cursor_from_name(Some("pointer"));
        let today_btn = gtk4::Button::with_label(tr(loc, "今天", "Today"));
        today_btn.add_css_class("nyx-chip");
        today_btn.set_cursor_from_name(Some("pointer"));
        let next_m_btn = gtk4::Button::from_icon_name("go-next-symbolic");
        next_m_btn.add_css_class("nyx-icon-btn");
        next_m_btn.set_cursor_from_name(Some("pointer"));

        cal_nav.append(&cal_title_label);
        cal_nav.append(&prev_m_btn);
        cal_nav.append(&today_btn);
        cal_nav.append(&next_m_btn);
        cal_card.append(&cal_nav);

        let cal_selected_label = gtk4::Label::new(None);
        cal_selected_label.add_css_class("nyx-caption");
        cal_selected_label.add_css_class("nyx-tabular");
        cal_selected_label.set_halign(gtk4::Align::Start);
        cal_card.append(&cal_selected_label);

        let cal_grid = gtk4::Grid::new();
        cal_grid.set_column_homogeneous(true);
        cal_grid.set_column_spacing(2);
        cal_grid.set_row_spacing(2);
        cal_card.append(&cal_grid);
        drawer.append(&cal_card);

        // ---------------------------------------------------------------------
        // 2. Notification Controls Bar (`勿扰模式`, `全部已读`, `清空`)
        // ---------------------------------------------------------------------
        let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unread_label = gtk4::Label::new(None);
        unread_label.add_css_class("nyx-overline");
        unread_label.set_hexpand(true);
        unread_label.set_halign(gtk4::Align::Start);

        let dnd_btn = gtk4::Button::with_label(tr(loc, "勿扰模式", "DND"));
        dnd_btn.add_css_class("nyx-chip");
        dnd_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            dnd_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }

        let read_btn = gtk4::Button::with_label(tr(loc, "全部已读", "Mark Read"));
        read_btn.add_css_class("nyx-action-btn");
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
        clear_btn.add_css_class("nyx-action-btn");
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
        snooze_label.add_css_class("nyx-overline");
        snooze_label.set_hexpand(true);
        snooze_label.set_halign(gtk4::Align::Start);
        snooze_row.append(&snooze_label);

        let mut snooze_buttons = Vec::with_capacity(DndSnoozePreset::ALL.len());
        let snooze_btn_group: Rc<RefCell<Vec<(DndSnoozePreset, gtk4::Button)>>> =
            Rc::new(RefCell::new(Vec::new()));
        for preset in DndSnoozePreset::ALL {
            let b = gtk4::Button::with_label(preset.label(loc));
            b.add_css_class("nyx-chip");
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
        quiet_label.add_css_class("nyx-overline");
        quiet_label.set_hexpand(true);
        quiet_label.set_halign(gtk4::Align::Start);

        let quiet_toggle_btn = gtk4::Button::with_label(tr(loc, "未启用", "Off"));
        quiet_toggle_btn.add_css_class("nyx-chip");
        quiet_toggle_btn.set_cursor_from_name(Some("pointer"));

        let quiet_window_btn =
            gtk4::Button::with_label(&format_quiet_window(&dnd_schedule.config.borrow()));
        quiet_window_btn.add_css_class("nyx-chip");
        quiet_window_btn.add_css_class("nyx-tabular");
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
        search_entry.add_css_class("nyx-omniray-entry");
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

        // Wire calendar navigation buttons
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let cs = Rc::clone(&cal_sig);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            prev_m_btn.connect_clicked(move |_| {
                let (ny, nm) = step_year_month(vy.get(), vm.get(), -1);
                vy.set(ny);
                vm.set(nm);
                let max_d = days_in_month(ny, nm);
                sd.set(sd.get().min(max_d).max(1));
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd, &loc_ref, &cs);
            });
        }
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let cs = Rc::clone(&cal_sig);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            next_m_btn.connect_clicked(move |_| {
                let (ny, nm) = step_year_month(vy.get(), vm.get(), 1);
                vy.set(ny);
                vm.set(nm);
                let max_d = days_in_month(ny, nm);
                sd.set(sd.get().min(max_d).max(1));
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd, &loc_ref, &cs);
            });
        }
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let cs = Rc::clone(&cal_sig);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            today_btn.connect_clicked(move |_| {
                let (ty, tm, td, _, _, _) = local_clock_parts();
                vy.set(ty);
                vm.set(tm);
                sd.set(td as u8);
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd, &loc_ref, &cs);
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
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let cs = Rc::clone(&cal_sig);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            let rctx = render_ctx.clone();
            let scroller_ref = scroller.clone();
            let win_ref = window.clone();
            let search_ref = search_entry.clone();
            let dnd_focus_ref = dnd_btn.clone();
            let clear_btn_ref = clear_btn.clone();

            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _, state| {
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
                        if !rctx.filter_query.borrow().is_empty() || !search_ref.text().is_empty() {
                            search_ref.set_text("");
                            let _ = dnd_focus_ref.grab_focus();
                            return glib::Propagation::Stop;
                        }
                    } else if !matches!(keyval, gdk4::Key::Up | gdk4::Key::Down) {
                        // Do not intercept Return/KP_Enter/1/2/3 inside the filter entry so IME
                        // candidate confirmation never triggers a card action.
                        return glib::Propagation::Proceed;
                    }
                } else if keyval == gdk4::Key::Escape
                    && (!rctx.filter_query.borrow().is_empty() || !search_ref.text().is_empty())
                {
                    search_ref.set_text("");
                    return glib::Propagation::Stop;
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
                    &vy,
                    &vm,
                    &sd,
                    &loc_ref,
                    &cs,
                    &grid,
                    &title,
                    &sub,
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

        populate_calendar_grid(
            &cal_grid,
            &cal_title_label,
            &cal_selected_label,
            &view_year,
            &view_month,
            &selected_day,
            &locale,
            &cal_sig,
        );

        let surface = Self {
            window,
            drawer_revealer,
            anim_gen: Rc::new(Cell::new(0)),
            cal_title_label,
            cal_selected_label,
            prev_m_btn,
            today_btn,
            next_m_btn,
            cal_grid,
            view_year,
            view_month,
            selected_day,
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
            cal_sig,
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
                    app_name: "Selandia".to_string(),
                    app_icon: "dialog-information-symbolic".to_string(),
                    summary: "预热 🧪🔥🐱👨‍👩‍👧‍👦 👩‍🔬🏳️‍🌈 通知排版".to_string(),
                    body: "夜序猫娘通知排版与换行省略号预热文本 🧪👨‍👩‍👧‍👦 👩‍🔬🏳️‍🌈 Warmup multi-line CJK and Emoji ZWJ wrapping layout inside GtkScrolledWindow".to_string(),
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
                "Selandia 通知与日历",
                "Selandia Notifications & Calendar",
            )));
            let prev_tip = tr(loc, "上个月 ([ / PgUp)", "Previous Month ([ / PgUp)");
            self.prev_m_btn.set_tooltip_text(Some(prev_tip));
            self.prev_m_btn
                .update_property(&[gtk4::accessible::Property::Label(prev_tip)]);

            let next_tip = tr(loc, "下个月 (] / PgDn)", "Next Month (] / PgDn)");
            self.next_m_btn.set_tooltip_text(Some(next_tip));
            self.next_m_btn
                .update_property(&[gtk4::accessible::Property::Label(next_tip)]);

            let today_lbl = tr(loc, "今天", "Today");
            self.today_btn.set_label(today_lbl);
            let today_tip = tr(loc, "回到今天日期", "Jump to today's date");
            self.today_btn.set_tooltip_text(Some(today_tip));
            self.today_btn
                .update_property(&[gtk4::accessible::Property::Label(today_tip)]);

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
            populate_calendar_grid(
                &self.cal_grid,
                &self.cal_title_label,
                &self.cal_selected_label,
                &self.view_year,
                &self.view_month,
                &self.selected_day,
                &self.render_ctx.locale,
                &self.cal_sig,
            );
        }
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.render_ctx.locale.set(loc);
        self.drawer_revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        self.sync_header_only(model);
        populate_calendar_grid(
            &self.cal_grid,
            &self.cal_title_label,
            &self.cal_selected_label,
            &self.view_year,
            &self.view_month,
            &self.selected_day,
            &self.render_ctx.locale,
            &self.cal_sig,
        );

        let rows = model
            .store
            .list_notifications(MAX_DRAWER_CARDS, false)
            .unwrap_or_default();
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
            0x005b => Some(gdk4::Key::bracketleft),
            0x005d => Some(gdk4::Key::bracketright),
            _ => None,
        };
        if let Some(key) = mapped {
            let _ = dispatch_notification_key(
                key,
                &self.view_year,
                &self.view_month,
                &self.selected_day,
                &self.render_ctx.locale,
                &self.cal_sig,
                &self.cal_grid,
                &self.cal_title_label,
                &self.cal_selected_label,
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
        let max_v = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() - dy).clamp(adj.lower(), max_v));
    }

    /// Expose a reference to the notification `ui_tx` for completeness without breaking callers.
    #[allow(dead_code)]
    pub(crate) fn ui_sender(&self) -> &UnboundedSender<UiEvent> {
        &self.ui_tx
    }
}

/// Build a reusable 1-click OTP / 2FA code copy pill for both floating Toasts and Drawer cards.
///
/// The static action verb (`"复制"` / `"Copy"`) remains subject to single-language copy auditing
/// while the extracted `code` span is tagged `.nyx-user-content` so alphanumeric codes never trip
/// locale audits. **Never logs the secret code.**
pub(crate) fn build_otp_copy_button(code: &str, loc: UiLocale, focusable: bool) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("nyx-chip");
    btn.set_focusable(focusable);
    btn.set_cursor_from_name(Some("pointer"));

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let icon = gtk4::Image::from_icon_name("edit-copy-symbolic");
    icon.set_pixel_size(12);
    let verb_lbl = gtk4::Label::new(Some(tr(loc, "复制", "Copy")));
    let code_lbl = gtk4::Label::new(Some(code));
    code_lbl.add_css_class("nyx-tabular");
    code_lbl.add_css_class("nyx-user-content");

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
    btn.connect_clicked(move |_| {
        if let Some(display) = gdk4::Display::default() {
            display.clipboard().set_text(&secret);
        }
        if let Some(b) = btn_weak.upgrade() {
            b.add_css_class("active");
        }
        if let Some(v) = verb_weak.upgrade() {
            v.set_text(tr(loc, "已复制", "Copied"));
        }
        let bw = btn_weak.clone();
        let vw = verb_weak.clone();
        glib::timeout_add_local_once(Duration::from_millis(1800), move || {
            if let Some(b) = bw.upgrade() {
                b.remove_css_class("active");
            }
            if let Some(v) = vw.upgrade() {
                v.set_text(tr(loc, "复制", "Copy"));
            }
        });
    });

    btn
}

fn refresh_snooze_button_classes(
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

fn sync_quiet_buttons(
    toggle_btn: &gtk4::Button,
    window_btn: &gtk4::Button,
    cfg: &selandia_sys::system_ops::notification_rules::DndScheduleConfig,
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

fn trigger_silence_app(
    app_name: String,
    ephemeral: bool,
    loc: UiLocale,
    btn: &gtk4::Button,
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
        let res = gio::spawn_blocking(move || {
            silence_app_default(&app_name).map_err(|e| e.to_string())?;
            // Ask running shell daemon to reload rules immediately (best-effort, bounded timeout).
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let sock = selandia_ipc::default_socket_path();
                let _ = rt.block_on(IpcClient::send_oneshot_with_timeout(
                    &sock,
                    DaemonRequest::ReloadNotificationRules,
                    Duration::from_millis(500),
                ));
            }
            Ok::<(), String>(())
        })
        .await;
        let Some(b) = btn_weak.upgrade() else {
            return;
        };
        match res {
            Ok(Ok(())) => {
                b.add_css_class("active");
                let tip = tr(loc, "已静默此应用弹窗", "Silenced popups for this app");
                b.set_tooltip_text(Some(tip));
                b.update_property(&[gtk4::accessible::Property::Label(tip)]);
            }
            _ => {
                b.set_sensitive(true);
                let tip = tr(loc, "静默规则保存失败", "Failed to save silence rule");
                b.set_tooltip_text(Some(tip));
                b.update_property(&[gtk4::accessible::Property::Label(tip)]);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn dispatch_notification_key(
    keyval: gdk4::Key,
    vy: &Rc<Cell<i32>>,
    vm: &Rc<Cell<i32>>,
    sd: &Rc<Cell<u8>>,
    loc_ref: &Rc<Cell<UiLocale>>,
    cal_sig: &Rc<Cell<u64>>,
    grid: &gtk4::Grid,
    title: &gtk4::Label,
    sub: &gtk4::Label,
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
        let (ny, nm, nd) = step_calendar_day(vy.get(), vm.get(), sd.get(), -1);
        vy.set(ny);
        vm.set(nm);
        sd.set(nd);
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref, cal_sig);
        return true;
    }
    if keyval == gdk4::Key::Right || keyval == gdk4::Key::l {
        let (ny, nm, nd) = step_calendar_day(vy.get(), vm.get(), sd.get(), 1);
        vy.set(ny);
        vm.set(nm);
        sd.set(nd);
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref, cal_sig);
        return true;
    }

    // `[`/`]` or `PageUp`/`PageDown`: prev/next month
    if keyval == gdk4::Key::bracketleft || keyval == gdk4::Key::Page_Up {
        let (ny, nm) = step_year_month(vy.get(), vm.get(), -1);
        vy.set(ny);
        vm.set(nm);
        sd.set(sd.get().min(days_in_month(ny, nm)).max(1));
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref, cal_sig);
        return true;
    }
    if keyval == gdk4::Key::bracketright || keyval == gdk4::Key::Page_Down {
        let (ny, nm) = step_year_month(vy.get(), vm.get(), 1);
        vy.set(ny);
        vm.set(nm);
        sd.set(sd.get().min(days_in_month(ny, nm)).max(1));
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref, cal_sig);
        return true;
    }

    // `t`/`T`: jump to Today
    if keyval == gdk4::Key::t || keyval == gdk4::Key::T {
        let (ty, tm, td, _, _, _) = local_clock_parts();
        vy.set(ty);
        vm.set(tm);
        sd.set(td as u8);
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref, cal_sig);
        return true;
    }

    false
}

fn update_selected_card_highlight(cards: &[gtk4::Box], selected_idx: usize) {
    for (i, card) in cards.iter().enumerate() {
        if i == selected_idx {
            card.add_css_class("selected");
        } else {
            card.remove_css_class("selected");
        }
    }
}

fn scroll_selected_card_into_view(
    scroller: &gtk4::ScrolledWindow,
    cards_box: &gtk4::Box,
    card_opt: Option<&gtk4::Box>,
    idx: usize,
    total: usize,
) {
    let adj = scroller.vadjustment();
    let page = adj.page_size();
    let max_v = (adj.upper() - page).max(adj.lower());
    if let Some(card) = card_opt
        && let Some(bounds) = card.compute_bounds(cards_box)
    {
        let top = f64::from(bounds.y());
        let bottom = top + f64::from(bounds.height());
        let cur = adj.value();
        if top < cur {
            adj.set_value(top.clamp(adj.lower(), max_v));
        } else if bottom > cur + page && page > 0.0 {
            adj.set_value((bottom - page + 8.0).clamp(adj.lower(), max_v));
        }
        return;
    }
    if total > 1 {
        let ratio = (idx as f64) / ((total - 1) as f64);
        adj.set_value((adj.lower() + ratio * (max_v - adj.lower())).clamp(adj.lower(), max_v));
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_calendar_grid(
    grid: &gtk4::Grid,
    title_label: &gtk4::Label,
    selected_label: &gtk4::Label,
    view_year: &Rc<Cell<i32>>,
    view_month: &Rc<Cell<i32>>,
    selected_day: &Rc<Cell<u8>>,
    locale_ref: &Rc<Cell<UiLocale>>,
    cal_sig: &Rc<Cell<u64>>,
) {
    let loc = locale_ref.get();
    let y = view_year.get();
    let m = view_month.get();
    let sel_d = selected_day.get().clamp(1, days_in_month(y, m));
    selected_day.set(sel_d);
    let (today_y, today_m, today_d, _, _, _) = local_clock_parts();

    let mut h = DefaultHasher::new();
    (y, m, sel_d, today_y, today_m, today_d, loc.as_code()).hash(&mut h);
    let sig = h.finish().max(1);
    if cal_sig.get() == sig {
        return;
    }
    cal_sig.set(sig);

    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }

    let sel_dow = iso_weekday(y, m, i32::from(sel_d));
    let wd = weekday_short(i32::from(sel_dow), loc);

    match loc {
        UiLocale::ZhCn => {
            title_label.set_text(&format!("{y}年 {m:02}月"));
            selected_label.set_text(&format!("已选 {y}-{m:02}-{sel_d:02} · {wd}"));
        }
        UiLocale::EnUs => {
            title_label.set_text(&format!("{} {y}", month_en_short(m)));
            selected_label.set_text(&format!("Selected {y}-{m:02}-{sel_d:02} · {wd}"));
        }
    }

    let headers: [&str; 7] = match loc {
        UiLocale::ZhCn => ["一", "二", "三", "四", "五", "六", "日"],
        UiLocale::EnUs => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
    };
    for (col, h) in headers.iter().enumerate() {
        let lbl = gtk4::Label::new(Some(h));
        lbl.add_css_class("nyx-overline");
        grid.attach(&lbl, col as i32, 0, 1, 1);
    }

    let cells = build_month_calendar_grid(y, m);
    for (idx, cell) in cells.iter().enumerate() {
        let col = (idx % 7) as i32;
        let row = (idx / 7) as i32 + 1;

        let btn = gtk4::Button::with_label(&format!("{}", cell.day));
        btn.add_css_class("nyx-calendar-cell");
        if !cell.in_current_month {
            btn.add_css_class("muted");
            btn.set_focusable(false);
            btn.set_can_target(false);
        } else {
            btn.set_cursor_from_name(Some("pointer"));
            let date_tip = format!("{:04}-{:02}-{:02}", cell.year, cell.month, cell.day);
            btn.set_tooltip_text(Some(&date_tip));
            if cell.year == today_y && cell.month == today_m && i32::from(cell.day) == today_d {
                btn.add_css_class("today");
            }
            if cell.day == sel_d {
                btn.add_css_class("selected");
            }
            let vy = Rc::clone(view_year);
            let vm = Rc::clone(view_month);
            let sd = Rc::clone(selected_day);
            let lr = Rc::clone(locale_ref);
            let cs = Rc::clone(cal_sig);
            let g_ref = grid.clone();
            let t_ref = title_label.clone();
            let s_ref = selected_label.clone();
            let day_num = cell.day;
            btn.connect_clicked(move |_| {
                sd.set(day_num);
                populate_calendar_grid(&g_ref, &t_ref, &s_ref, &vy, &vm, &sd, &lr, &cs);
            });
        }
        grid.attach(&btn, col, row, 1, 1);
    }
}

fn sync_drawer_card_widgets(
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
        empty_card.add_css_class("nyx-preview-pane");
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
        empty_title.add_css_class("nyx-section-title");
        let empty_sub = gtk4::Label::new(Some(sub_txt));
        empty_sub.add_css_class("nyx-caption");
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
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nyx-notif-card");
    if group.max_urgency >= 2 {
        card.add_css_class("critical");
    }

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

    let chevron_icon = if expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    };
    let toggle_btn = gtk4::Button::from_icon_name(chevron_icon);
    toggle_btn.add_css_class("nyx-icon-btn");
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

    let app_lbl = gtk4::Label::new(Some(if group.display_app_name.is_empty() {
        tr(loc, "系统通知", "System")
    } else {
        &group.display_app_name
    }));
    app_lbl.add_css_class("nyx-overline");
    if !group.display_app_name.is_empty() {
        app_lbl.add_css_class("nyx-user-content");
    }
    app_lbl.set_hexpand(true);
    app_lbl.set_halign(gtk4::Align::Start);
    app_lbl.set_width_chars(1);
    app_lbl.set_max_width_chars(24);
    app_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let badge_text = format_group_badge(loc, group.unread_count, group.items.len());
    let badge_lbl = gtk4::Label::new(Some(&badge_text));
    badge_lbl.add_css_class("nyx-caption");
    badge_lbl.add_css_class("nyx-tabular");

    let time_str = if group.latest_timestamp_ms() > 0
        && let Some(hhmm) = format_unix_hhmm(group.latest_timestamp_ms() / 1000)
    {
        hhmm
    } else {
        tr(loc, "刚刚", "Now").to_string()
    };
    let time_lbl = gtk4::Label::new(Some(&time_str));
    time_lbl.add_css_class("nyx-caption");
    time_lbl.add_css_class("nyx-tabular");

    top.append(&toggle_btn);
    top.append(&app_lbl);
    top.append(&badge_lbl);
    top.append(&time_lbl);

    if !group.display_app_name.is_empty() {
        let mute_btn = gtk4::Button::from_icon_name("audio-volume-muted-symbolic");
        mute_btn.add_css_class("nyx-icon-btn");
        mute_btn.set_cursor_from_name(Some("pointer"));
        let mute_tip = tr(loc, "静默此应用弹窗", "Silence popups from this app");
        mute_btn.set_tooltip_text(Some(mute_tip));
        mute_btn.update_property(&[gtk4::accessible::Property::Label(mute_tip)]);
        let app_name = group.display_app_name.clone();
        let eph = rctx.ephemeral;
        mute_btn.connect_clicked(move |btn| {
            trigger_silence_app(app_name.clone(), eph, loc, btn);
        });
        top.append(&mute_btn);
    }

    let clear_grp_btn = gtk4::Button::from_icon_name("edit-clear-all-symbolic");
    clear_grp_btn.add_css_class("nyx-icon-btn");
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
    card.append(&top);

    if !expanded {
        let preview = group.latest_summary();
        if !preview.is_empty() {
            let truncated: String = preview.chars().take(120).collect();
            let prev_lbl = gtk4::Label::new(Some(&truncated));
            prev_lbl.set_use_markup(false);
            prev_lbl.add_css_class("nyx-caption");
            prev_lbl.add_css_class("nyx-user-content");
            prev_lbl.set_wrap(true);
            prev_lbl.set_wrap_mode(pango::WrapMode::WordChar);
            prev_lbl.set_lines(1);
            prev_lbl.set_ellipsize(pango::EllipsizeMode::End);
            prev_lbl.set_xalign(0.0);
            card.append(&prev_lbl);
        }
    }

    // Clicking the header body selects it and toggles expand/collapse.
    {
        let sel_ref = Rc::clone(&rctx.selected_card_idx);
        let cards_ref = Rc::clone(&rctx.card_widgets);
        let rctx_c = rctx.clone();
        let key = group.key.clone();
        let card_ref = card.clone();
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        click.connect_pressed(move |_, _, x, y| {
            let hit_button = card_ref
                .pick(x, y, gtk4::PickFlags::DEFAULT)
                .is_some_and(|w| {
                    w.is::<gtk4::Button>() || w.ancestor(gtk4::Button::static_type()).is_some()
                });
            if hit_button {
                return;
            }
            let pos = {
                let cards = cards_ref.borrow();
                cards.iter().position(|c| c == &card_ref)
            };
            if let Some(p) = pos {
                sel_ref.set(p);
            }
            toggle_group_expanded(&mut rctx_c.expanded_groups.borrow_mut(), &key);
            rctx_c.resync_current();
        });
        card.add_controller(click);
    }

    card
}

fn build_notification_card_widget(
    notif: &NotificationRow,
    loc: UiLocale,
    indented: bool,
    rctx: &DrawerRenderCtx,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nyx-notif-card");
    if notif.urgency >= 2 {
        card.add_css_class("critical");
    }
    if indented {
        card.set_margin_start(14);
    }

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let app_lbl = gtk4::Label::new(Some(if notif.app_name.is_empty() {
        tr(loc, "系统通知", "System")
    } else {
        &notif.app_name
    }));
    app_lbl.add_css_class("nyx-overline");
    if !notif.app_name.is_empty() {
        app_lbl.add_css_class("nyx-user-content");
    }
    app_lbl.set_hexpand(true);
    app_lbl.set_halign(gtk4::Align::Start);
    app_lbl.set_width_chars(1);
    app_lbl.set_max_width_chars(24);
    app_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let time_str = if notif.timestamp_ms > 0
        && let Some(hhmm) = format_unix_hhmm(notif.timestamp_ms / 1000)
    {
        hhmm
    } else {
        tr(loc, "刚刚", "Now").to_string()
    };
    let time_lbl = gtk4::Label::new(Some(&time_str));
    time_lbl.add_css_class("nyx-caption");
    time_lbl.add_css_class("nyx-tabular");

    top.append(&app_lbl);
    top.append(&time_lbl);

    if !indented && !notif.app_name.trim().is_empty() {
        let mute_btn = gtk4::Button::from_icon_name("audio-volume-muted-symbolic");
        mute_btn.add_css_class("nyx-icon-btn");
        mute_btn.set_cursor_from_name(Some("pointer"));
        let mute_tip = tr(loc, "静默此应用弹窗", "Silence popups from this app");
        mute_btn.set_tooltip_text(Some(mute_tip));
        mute_btn.update_property(&[gtk4::accessible::Property::Label(mute_tip)]);
        let app_name = notif.app_name.clone();
        let eph = rctx.ephemeral;
        mute_btn.connect_clicked(move |btn| {
            trigger_silence_app(app_name.clone(), eph, loc, btn);
        });
        top.append(&mute_btn);
    }

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nyx-icon-btn");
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
        sum_lbl.add_css_class("nyx-user-content");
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
        body_lbl.add_css_class("nyx-caption");
        body_lbl.add_css_class("nyx-user-content");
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
            abtn.add_css_class("nyx-action-btn");
            abtn.add_css_class("nyx-user-content");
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

pub(crate) fn filter_notifications_by_query(
    rows: &[NotificationRow],
    query: &str,
) -> Vec<NotificationRow> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|r| {
            r.app_name.to_lowercase().contains(&q)
                || r.summary.to_lowercase().contains(&q)
                || r.body.to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub(crate) fn format_drawer_unread_label(
    loc: UiLocale,
    unread: u32,
    query: &str,
    matched: usize,
    total: usize,
) -> String {
    if query.trim().is_empty() {
        match loc {
            UiLocale::ZhCn => format!("通知中心 · {unread} 未读"),
            UiLocale::EnUs => format!("Notifications · {unread} Unread"),
        }
    } else {
        match loc {
            UiLocale::ZhCn => format!("匹配 {matched}/{total} · {unread} 未读"),
            UiLocale::EnUs => format!("{matched}/{total} Shown · {unread} Unread"),
        }
    }
}

pub(crate) fn format_group_badge(loc: UiLocale, unread: usize, total: usize) -> String {
    if unread > 0 {
        match loc {
            UiLocale::ZhCn => format!("{unread} 未读 · {total} 条"),
            UiLocale::EnUs => format!("{unread} unread · {total}"),
        }
    } else {
        match loc {
            UiLocale::ZhCn => format!("{total} 条"),
            UiLocale::EnUs => format!("{total}"),
        }
    }
}

fn display_entry_key(entry: &DisplayEntry) -> String {
    match entry {
        DisplayEntry::Single(n) => format!("n:{}", n.id),
        DisplayEntry::GroupMember { row, .. } => format!("m:{}", row.id),
        DisplayEntry::GroupHeader { group, .. } => format!("g:{}", group.key),
    }
}

fn display_entry_sig(entry: &DisplayEntry, loc: UiLocale) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    match entry {
        DisplayEntry::Single(notif) => {
            0_u8.hash(&mut h);
            hash_notification_row(notif, &mut h);
        }
        DisplayEntry::GroupMember { group_key, row } => {
            1_u8.hash(&mut h);
            group_key.hash(&mut h);
            hash_notification_row(row, &mut h);
        }
        DisplayEntry::GroupHeader { group, expanded } => {
            2_u8.hash(&mut h);
            group.key.hash(&mut h);
            group.display_app_name.hash(&mut h);
            group.items.len().hash(&mut h);
            group.unread_count.hash(&mut h);
            group.max_urgency.hash(&mut h);
            group.latest_timestamp_ms().hash(&mut h);
            group.latest_summary().hash(&mut h);
            expanded.hash(&mut h);
            for item in &group.items {
                item.id.hash(&mut h);
                item.external_id.hash(&mut h);
            }
        }
    }
    h.finish()
}

fn hash_notification_row(notif: &NotificationRow, h: &mut DefaultHasher) {
    notif.id.hash(h);
    notif.external_id.hash(h);
    notif.timestamp_ms.hash(h);
    notif.urgency.hash(h);
    notif.app_name.hash(h);
    notif.summary.hash(h);
    notif.body.hash(h);
    notif.actions.hash(h);
}

pub(crate) fn step_notification_selection(cur: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let clamped = cur.min(len - 1) as isize;
    Some((clamped + delta).rem_euclid(len as isize) as usize)
}
