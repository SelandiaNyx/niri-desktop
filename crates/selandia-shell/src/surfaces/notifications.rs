//! Surface 4A: `Notification & Calendar Drawer` (`Mod+N`, `namespace = "selandia-notifications"`, `Layer::Overlay`, `KeyboardMode::Exclusive`).
//!
//! `400px` wide edge-anchored drawer featuring full keyboard control:
//! - `Up`/`Down` or `j`/`k`: select notification card (`.selected` highlight + auto-scroll)
//! - `Return`/`Space`: trigger default action or mark read
//! - `Delete`/`BackSpace`/`x`: delete selected notification
//! - `c`/`C`: clear all notifications
//! - `d`/`D`: toggle Do Not Disturb
//! - `Left`/`Right` or `h`/`l`: move calendar selected day
//! - `[`/`]` or `PageUp`/`PageDown`: previous/next month
//! - `t`/`T`: jump to Today
//! - `Escape`: close drawer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::NotificationRow;
use tokio::sync::mpsc::UnboundedSender;

use crate::notifications_dbus::NotificationCloseReason;
use crate::state::{
    ShellModel, UiEvent, build_month_calendar_grid, days_in_month, iso_weekday, local_clock_parts,
    month_en_short, step_calendar_day, step_year_month, weekday_short,
};
use crate::surfaces::{
    FlyoutKind, anchor_flyout_for_kind, clear_box_children, init_layer_window,
    install_reliable_focus_grab, trigger_reliable_focus_grab,
};

const MAX_DRAWER_CARDS: usize = 24;

pub struct NotificationDrawerSurface {
    pub window: gtk4::ApplicationWindow,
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
    read_btn: gtk4::Button,
    clear_btn: gtk4::Button,
    unread_label: gtk4::Label,
    scroller: gtk4::ScrolledWindow,
    cards_box: gtk4::Box,
    notif_rows: Rc<RefCell<Vec<NotificationRow>>>,
    card_widgets: Rc<RefCell<Vec<gtk4::Box>>>,
    selected_card_idx: Rc<Cell<usize>>,
    locale: Rc<Cell<UiLocale>>,
    pending_focus: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl NotificationDrawerSurface {
    pub fn new(
        app: &gtk4::Application,
        model: &ShellModel,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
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
        let pending_focus = Rc::new(Cell::new(false));
        let notif_rows: Rc<RefCell<Vec<NotificationRow>>> = Rc::new(RefCell::new(Vec::new()));
        let card_widgets: Rc<RefCell<Vec<gtk4::Box>>> = Rc::new(RefCell::new(Vec::new()));
        let selected_card_idx = Rc::new(Cell::new(0usize));

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        drawer.add_css_class("nyx-notification-drawer");
        drawer.set_size_request(400, -1);
        drawer.set_vexpand(true);
        drawer.set_margin_top(16);
        drawer.set_margin_bottom(16);
        drawer.set_margin_start(16);
        drawer.set_margin_end(16);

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
        let today_btn = gtk4::Button::with_label(tr(loc, "今天", "Today"));
        today_btn.add_css_class("nyx-chip");
        let next_m_btn = gtk4::Button::from_icon_name("go-next-symbolic");
        next_m_btn.add_css_class("nyx-icon-btn");

        cal_nav.append(&cal_title_label);
        cal_nav.append(&prev_m_btn);
        cal_nav.append(&today_btn);
        cal_nav.append(&next_m_btn);
        cal_card.append(&cal_nav);

        let cal_selected_label = gtk4::Label::new(None);
        cal_selected_label.add_css_class("nyx-caption");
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

        let dnd_btn = gtk4::Button::with_label(tr(loc, "勿扰模式", "Do Not Disturb"));
        dnd_btn.add_css_class("nyx-chip");
        {
            let tx = ui_tx.clone();
            dnd_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }

        let read_btn = gtk4::Button::with_label(tr(loc, "全部已读", "Mark Read"));
        read_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            read_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MarkAllNotificationsRead);
            });
        }

        let clear_btn = gtk4::Button::with_label(tr(loc, "清空", "Clear"));
        clear_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            clear_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ClearAllNotifications);
            });
        }

        ctrl_row.append(&unread_label);
        ctrl_row.append(&dnd_btn);
        ctrl_row.append(&read_btn);
        ctrl_row.append(&clear_btn);
        drawer.append(&ctrl_row);

        // ---------------------------------------------------------------------
        // 3. Scrollable Notification Cards List
        // ---------------------------------------------------------------------
        let scroller = gtk4::ScrolledWindow::new();
        scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroller.set_vexpand(true);
        scroller.set_min_content_height(220);

        let cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        scroller.set_child(Some(&cards_box));
        drawer.append(&scroller);

        outer.append(&drawer);
        window.set_child(Some(&outer));

        install_reliable_focus_grab(&window, &dnd_btn, &pending_focus);

        // Wire calendar navigation buttons
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            prev_m_btn.connect_clicked(move |_| {
                let (ny, nm) = step_year_month(vy.get(), vm.get(), -1);
                vy.set(ny);
                vm.set(nm);
                let max_d = days_in_month(ny, nm);
                sd.set(sd.get().min(max_d).max(1));
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd, &loc_ref);
            });
        }
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            next_m_btn.connect_clicked(move |_| {
                let (ny, nm) = step_year_month(vy.get(), vm.get(), 1);
                vy.set(ny);
                vm.set(nm);
                let max_d = days_in_month(ny, nm);
                sd.set(sd.get().min(max_d).max(1));
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd, &loc_ref);
            });
        }
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            today_btn.connect_clicked(move |_| {
                let (ty, tm, td, _, _, _) = local_clock_parts();
                vy.set(ty);
                vm.set(tm);
                sd.set(td as u8);
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd, &loc_ref);
            });
        }

        // Full Capture-phase keyboard navigation (`Mod+N`)
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let loc_ref = Rc::clone(&locale);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            let rows_ref = Rc::clone(&notif_rows);
            let cards_ref = Rc::clone(&card_widgets);
            let sel_ref = Rc::clone(&selected_card_idx);
            let scroller_ref = scroller.clone();
            let cards_box_ref = cards_box.clone();
            let tx = ui_tx.clone();

            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
                if dispatch_notification_key(
                    keyval,
                    &vy,
                    &vm,
                    &sd,
                    &loc_ref,
                    &grid,
                    &title,
                    &sub,
                    &rows_ref,
                    &cards_ref,
                    &sel_ref,
                    &scroller_ref,
                    &cards_box_ref,
                    &tx,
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
        );

        let surface = Self {
            window,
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
            read_btn,
            clear_btn,
            unread_label,
            scroller,
            cards_box,
            notif_rows,
            card_widgets,
            selected_card_idx,
            locale,
            pending_focus,
            ui_tx,
        };
        surface.sync_from_model(model);
        surface
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.dnd_btn, &self.pending_focus);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        anchor_flyout_for_kind(
            &self.window,
            model.snapshot.rail_edge,
            FlyoutKind::NotificationDrawer,
        );
    }

    /// Fast `O(1)` header & DND pill update without rebuilding the scrolled card list.
    pub fn sync_header_only(&self, model: &ShellModel) {
        let loc = model.locale();
        let locale_changed = self.locale.replace(loc) != loc;

        self.window.set_title(Some(tr(
            loc,
            "Selandia 通知与日历",
            "Selandia Notifications & Calendar",
        )));
        self.prev_m_btn
            .set_tooltip_text(Some(tr(loc, "上个月 ([ / PgUp)", "Previous Month ([ / PgUp)")));
        self.next_m_btn
            .set_tooltip_text(Some(tr(loc, "下个月 (] / PgDn)", "Next Month (] / PgDn)")));
        self.today_btn.set_label(tr(loc, "今天", "Today"));
        self.read_btn.set_label(tr(loc, "全部已读", "Mark Read"));
        self.clear_btn.set_label(tr(loc, "清空", "Clear"));

        if model.snapshot.dnd_enabled {
            self.dnd_btn.add_css_class("active");
            self.dnd_btn
                .set_label(tr(loc, "勿扰已开启", "DND Active"));
        } else {
            self.dnd_btn.remove_css_class("active");
            self.dnd_btn
                .set_label(tr(loc, "勿扰模式", "Do Not Disturb"));
        }

        let unread_txt = match loc {
            UiLocale::ZhCn => format!("通知中心 · {} 未读", model.snapshot.unread_notifications),
            UiLocale::EnUs => format!("Notifications · {} Unread", model.snapshot.unread_notifications),
        };
        self.unread_label.set_text(&unread_txt);

        if locale_changed {
            populate_calendar_grid(
                &self.cal_grid,
                &self.cal_title_label,
                &self.cal_selected_label,
                &self.view_year,
                &self.view_month,
                &self.selected_day,
                &self.locale,
            );
        }
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.sync_header_only(model);
        populate_calendar_grid(
            &self.cal_grid,
            &self.cal_title_label,
            &self.cal_selected_label,
            &self.view_year,
            &self.view_month,
            &self.selected_day,
            &self.locale,
        );

        clear_box_children(&self.cards_box);
        self.card_widgets.borrow_mut().clear();

        let rows = model
            .store
            .list_notifications(MAX_DRAWER_CARDS, false)
            .unwrap_or_default();

        if rows.is_empty() {
            self.notif_rows.borrow_mut().clear();
            self.selected_card_idx.set(0);
            let empty = gtk4::Label::new(Some(tr(loc, "暂无通知记录", "No notifications")));
            empty.add_css_class("nyx-caption");
            empty.set_margin_top(32);
            self.cards_box.append(&empty);
            return;
        }

        let clamped_sel = self.selected_card_idx.get().min(rows.len() - 1);
        self.selected_card_idx.set(clamped_sel);

        let mut widgets = Vec::with_capacity(rows.len());
        for (idx, notif) in rows.iter().enumerate() {
            let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            card.add_css_class("nyx-notif-card");
            if notif.urgency >= 2 {
                card.add_css_class("critical");
            }
            if idx == clamped_sel {
                card.add_css_class("selected");
            }

            let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let app_lbl = gtk4::Label::new(Some(if notif.app_name.is_empty() {
                tr(loc, "系统通知", "System")
            } else {
                &notif.app_name
            }));
            app_lbl.add_css_class("nyx-overline");
            app_lbl.set_hexpand(true);
            app_lbl.set_halign(gtk4::Align::Start);
            app_lbl.set_ellipsize(pango::EllipsizeMode::End);

            let time_str = if notif.timestamp_ms > 0
                && let Ok(dt) = glib::DateTime::from_unix_local(notif.timestamp_ms / 1000)
            {
                format!("{:02}:{:02}", dt.hour(), dt.minute())
            } else {
                tr(loc, "刚刚", "Now").to_string()
            };
            let time_lbl = gtk4::Label::new(Some(&time_str));
            time_lbl.add_css_class("nyx-caption");
            time_lbl.add_css_class("nyx-tabular");

            let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
            close_btn.add_css_class("nyx-icon-btn");
            close_btn.set_tooltip_text(Some(tr(loc, "移除通知", "Dismiss")));
            {
                let db_id = notif.id;
                let ext_id = notif.external_id;
                let tx = self.ui_tx.clone();
                close_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::DismissNotification {
                        db_id,
                        external_id: ext_id,
                        reason: NotificationCloseReason::DismissedByUser,
                    });
                });
            }

            top.append(&app_lbl);
            top.append(&time_lbl);
            top.append(&close_btn);
            card.append(&top);

            if !notif.summary.is_empty() {
                let sum_lbl = gtk4::Label::new(Some(&notif.summary));
                sum_lbl.set_use_markup(false);
                sum_lbl.set_wrap(true);
                sum_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                sum_lbl.set_xalign(0.0);
                card.append(&sum_lbl);
            }

            if !notif.body.is_empty() {
                let preview_body: String = notif.body.chars().take(280).collect();
                let body_lbl = gtk4::Label::new(Some(&preview_body));
                body_lbl.set_use_markup(false);
                body_lbl.add_css_class("nyx-caption");
                body_lbl.set_wrap(true);
                body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                body_lbl.set_xalign(0.0);
                card.append(&body_lbl);
            }

            if !notif.actions.is_empty() {
                let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                for (act_key, act_label) in notif.actions.iter().take(4) {
                    let abtn = gtk4::Button::with_label(act_label);
                    abtn.add_css_class("nyx-action-btn");
                    let db_id = notif.id;
                    let ext_id = notif.external_id;
                    let key_str = act_key.clone();
                    let tx = self.ui_tx.clone();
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

            // Clicking a card selects it
            {
                let sel_ref = Rc::clone(&self.selected_card_idx);
                let cards_ref = Rc::clone(&self.card_widgets);
                let click = gtk4::GestureClick::new();
                click.set_button(1);
                click.connect_pressed(move |_, _, _, _| {
                    sel_ref.set(idx);
                    update_selected_card_highlight(&cards_ref.borrow(), idx);
                });
                card.add_controller(click);
            }

            self.cards_box.append(&card);
            widgets.push(card);
        }

        *self.notif_rows.borrow_mut() = rows;
        *self.card_widgets.borrow_mut() = widgets;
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
                &self.locale,
                &self.cal_grid,
                &self.cal_title_label,
                &self.cal_selected_label,
                &self.notif_rows,
                &self.card_widgets,
                &self.selected_card_idx,
                &self.scroller,
                &self.cards_box,
                &self.ui_tx,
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
}

#[allow(clippy::too_many_arguments)]
fn dispatch_notification_key(
    keyval: gdk4::Key,
    vy: &Rc<Cell<i32>>,
    vm: &Rc<Cell<i32>>,
    sd: &Rc<Cell<u8>>,
    loc_ref: &Rc<Cell<UiLocale>>,
    grid: &gtk4::Grid,
    title: &gtk4::Label,
    sub: &gtk4::Label,
    rows_ref: &Rc<RefCell<Vec<NotificationRow>>>,
    cards_ref: &Rc<RefCell<Vec<gtk4::Box>>>,
    sel_ref: &Rc<Cell<usize>>,
    scroller: &gtk4::ScrolledWindow,
    cards_box: &gtk4::Box,
    tx: &UnboundedSender<UiEvent>,
) -> bool {
    if keyval == gdk4::Key::Escape {
        let _ = tx.send(UiEvent::Surface {
            surface: ShellSurface::Notifications,
            action: SurfaceAction::Close,
        });
        return true;
    }

    // `Up`/`Down` or `k`/`j`: select notification card + auto-scroll
    if keyval == gdk4::Key::Down || keyval == gdk4::Key::j {
        let len = rows_ref.borrow().len();
        if len > 0 {
            let next = (sel_ref.get() + 1) % len;
            sel_ref.set(next);
            let cards = cards_ref.borrow();
            update_selected_card_highlight(&cards, next);
            scroll_selected_card_into_view(scroller, cards_box, cards.get(next), next, len);
        }
        return true;
    }
    if keyval == gdk4::Key::Up || keyval == gdk4::Key::k {
        let len = rows_ref.borrow().len();
        if len > 0 {
            let cur = sel_ref.get().min(len - 1);
            let next = if cur == 0 { len - 1 } else { cur - 1 };
            sel_ref.set(next);
            let cards = cards_ref.borrow();
            update_selected_card_highlight(&cards, next);
            scroll_selected_card_into_view(scroller, cards_box, cards.get(next), next, len);
        }
        return true;
    }

    // `Return`/`Space`: trigger default action or mark read
    if keyval == gdk4::Key::Return
        || keyval == gdk4::Key::KP_Enter
        || keyval == gdk4::Key::space
    {
        let rows = rows_ref.borrow();
        if let Some(notif) = rows.get(sel_ref.get()) {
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
        return true;
    }

    // `Delete`/`BackSpace`/`x`: delete selected notification
    if keyval == gdk4::Key::Delete
        || keyval == gdk4::Key::BackSpace
        || keyval == gdk4::Key::x
        || keyval == gdk4::Key::X
    {
        let rows = rows_ref.borrow();
        if let Some(notif) = rows.get(sel_ref.get()) {
            let _ = tx.send(UiEvent::DismissNotification {
                db_id: notif.id,
                external_id: notif.external_id,
                reason: NotificationCloseReason::DismissedByUser,
            });
        }
        return true;
    }

    // `c`/`C`: clear all notifications
    if keyval == gdk4::Key::c || keyval == gdk4::Key::C {
        let _ = tx.send(UiEvent::ClearAllNotifications);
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
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref);
        return true;
    }
    if keyval == gdk4::Key::Right || keyval == gdk4::Key::l {
        let (ny, nm, nd) = step_calendar_day(vy.get(), vm.get(), sd.get(), 1);
        vy.set(ny);
        vm.set(nm);
        sd.set(nd);
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref);
        return true;
    }

    // `[`/`]` or `PageUp`/`PageDown`: prev/next month
    if keyval == gdk4::Key::bracketleft || keyval == gdk4::Key::Page_Up {
        let (ny, nm) = step_year_month(vy.get(), vm.get(), -1);
        vy.set(ny);
        vm.set(nm);
        sd.set(sd.get().min(days_in_month(ny, nm)).max(1));
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref);
        return true;
    }
    if keyval == gdk4::Key::bracketright || keyval == gdk4::Key::Page_Down {
        let (ny, nm) = step_year_month(vy.get(), vm.get(), 1);
        vy.set(ny);
        vm.set(nm);
        sd.set(sd.get().min(days_in_month(ny, nm)).max(1));
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref);
        return true;
    }

    // `t`/`T`: jump to Today
    if keyval == gdk4::Key::t || keyval == gdk4::Key::T {
        let (ty, tm, td, _, _, _) = local_clock_parts();
        vy.set(ty);
        vm.set(tm);
        sd.set(td as u8);
        populate_calendar_grid(grid, title, sub, vy, vm, sd, loc_ref);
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

fn populate_calendar_grid(
    grid: &gtk4::Grid,
    title_label: &gtk4::Label,
    selected_label: &gtk4::Label,
    view_year: &Rc<Cell<i32>>,
    view_month: &Rc<Cell<i32>>,
    selected_day: &Rc<Cell<u8>>,
    locale_ref: &Rc<Cell<UiLocale>>,
) {
    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }

    let loc = locale_ref.get();
    let y = view_year.get();
    let m = view_month.get();
    let sel_d = selected_day.get().clamp(1, days_in_month(y, m));
    selected_day.set(sel_d);
    let (today_y, today_m, today_d, _, _, _) = local_clock_parts();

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
        } else {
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
            let g_ref = grid.clone();
            let t_ref = title_label.clone();
            let s_ref = selected_label.clone();
            let day_num = cell.day;
            btn.connect_clicked(move |_| {
                sd.set(day_num);
                populate_calendar_grid(&g_ref, &t_ref, &s_ref, &vy, &vm, &sd, &lr);
            });
        }
        grid.attach(&btn, col, row, 1, 1);
    }
}
