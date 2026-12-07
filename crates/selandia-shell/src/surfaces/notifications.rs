//! Surface 4A: `Notification & Calendar Drawer` (`namespace = "selandia-notifications"`, `Layer::Overlay`).
//!
//! `400px` wide edge-anchored drawer featuring:
//! - Interactive Monday-first Month Calendar (`‹` / `今天` / `›` + day selection)
//! - DND toggle (`勿扰`), Mark All Read (`全部已读`), Clear All (`清空通知`)
//! - Grouped persistent SQLite notification history cards with urgency spines & D-Bus action buttons.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_ipc::{ShellSurface, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use crate::notifications_dbus::NotificationCloseReason;
use crate::state::{
    ShellModel, UiEvent, build_month_calendar_grid, local_clock_parts, step_year_month,
    weekday_zh_short,
};
use crate::surfaces::{anchor_flyout_beside_rail, clear_box_children, init_layer_window};

const MAX_DRAWER_CARDS: usize = 20;

pub struct NotificationDrawerSurface {
    pub window: gtk4::ApplicationWindow,
    cal_title_label: gtk4::Label,
    cal_selected_label: gtk4::Label,
    cal_grid: gtk4::Grid,
    view_year: Rc<Cell<i32>>,
    view_month: Rc<Cell<i32>>,
    selected_day: Rc<Cell<u8>>,
    dnd_btn: gtk4::Button,
    unread_label: gtk4::Label,
    scroller: gtk4::ScrolledWindow,
    cards_box: gtk4::Box,
    ui_tx: UnboundedSender<UiEvent>,
}

impl NotificationDrawerSurface {
    pub fn new(app: &gtk4::Application, model: &ShellModel, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("Selandia Notifications & Calendar"));
        init_layer_window(
            &window,
            "selandia-notifications",
            Layer::Overlay,
            KeyboardMode::OnDemand,
        );
        anchor_flyout_beside_rail(&window, model.snapshot.rail_edge, true);

        {
            let tx = ui_tx.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
                if keyval == gdk4::Key::Escape {
                    let _ = tx.send(UiEvent::Surface {
                        surface: ShellSurface::Notifications,
                        action: SurfaceAction::Close,
                    });
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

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
        let (init_y, init_m, init_d, init_dow, _, _) = local_clock_parts();
        let view_year = Rc::new(Cell::new(init_y));
        let view_month = Rc::new(Cell::new(init_m));
        let selected_day = Rc::new(Cell::new(init_d as u8));

        let cal_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        cal_card.add_css_class("nyx-bento-card");

        let cal_nav = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let cal_title_label = gtk4::Label::new(Some(&format!("{init_y}年 {init_m:02}月")));
        cal_title_label.add_css_class("nyx-section-title");
        cal_title_label.add_css_class("nyx-tabular");
        cal_title_label.set_hexpand(true);
        cal_title_label.set_halign(gtk4::Align::Start);

        let prev_m_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
        prev_m_btn.add_css_class("nyx-icon-btn");
        let today_btn = gtk4::Button::with_label("今天");
        today_btn.add_css_class("nyx-chip");
        let next_m_btn = gtk4::Button::from_icon_name("go-next-symbolic");
        next_m_btn.add_css_class("nyx-icon-btn");

        cal_nav.append(&cal_title_label);
        cal_nav.append(&prev_m_btn);
        cal_nav.append(&today_btn);
        cal_nav.append(&next_m_btn);
        cal_card.append(&cal_nav);

        let cal_selected_label = gtk4::Label::new(Some(&format!(
            "今日 {init_m:02}月{init_d:02}日 · {}",
            weekday_zh_short(init_dow)
        )));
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
        // 2. Notification Controls Bar (`勿扰 DND`, `全部已读`, `清空通知`)
        // ---------------------------------------------------------------------
        let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let unread_label = gtk4::Label::new(Some("通知历史 · 0 未读"));
        unread_label.add_css_class("nyx-overline");
        unread_label.set_hexpand(true);
        unread_label.set_halign(gtk4::Align::Start);

        let dnd_btn = gtk4::Button::with_label("勿扰 DND");
        dnd_btn.add_css_class("nyx-chip");
        {
            let tx = ui_tx.clone();
            dnd_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::ToggleDnd);
            });
        }

        let read_btn = gtk4::Button::with_label("已读");
        read_btn.add_css_class("nyx-action-btn");
        {
            let tx = ui_tx.clone();
            read_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MarkAllNotificationsRead);
            });
        }

        let clear_btn = gtk4::Button::with_label("清空");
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

        let cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        scroller.set_child(Some(&cards_box));
        drawer.append(&scroller);

        outer.append(&drawer);
        window.set_child(Some(&outer));

        // Wire calendar navigation buttons
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            prev_m_btn.connect_clicked(move |_| {
                let (ny, nm) = step_year_month(vy.get(), vm.get(), -1);
                vy.set(ny);
                vm.set(nm);
                sd.set(1);
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd);
            });
        }
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            next_m_btn.connect_clicked(move |_| {
                let (ny, nm) = step_year_month(vy.get(), vm.get(), 1);
                vy.set(ny);
                vm.set(nm);
                sd.set(1);
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd);
            });
        }
        {
            let vy = Rc::clone(&view_year);
            let vm = Rc::clone(&view_month);
            let sd = Rc::clone(&selected_day);
            let grid = cal_grid.clone();
            let title = cal_title_label.clone();
            let sub = cal_selected_label.clone();
            today_btn.connect_clicked(move |_| {
                let (ty, tm, td, _, _, _) = local_clock_parts();
                vy.set(ty);
                vm.set(tm);
                sd.set(td as u8);
                populate_calendar_grid(&grid, &title, &sub, &vy, &vm, &sd);
            });
        }

        populate_calendar_grid(
            &cal_grid,
            &cal_title_label,
            &cal_selected_label,
            &view_year,
            &view_month,
            &selected_day,
        );

        let surface = Self {
            window,
            cal_title_label,
            cal_selected_label,
            cal_grid,
            view_year,
            view_month,
            selected_day,
            dnd_btn,
            unread_label,
            scroller,
            cards_box,
            ui_tx,
        };
        surface.sync_from_model(model);
        surface
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        anchor_flyout_beside_rail(&self.window, model.snapshot.rail_edge, true);
    }

    /// Fast `O(1)` header & DND pill update without rebuilding the scrolled card list.
    pub fn sync_header_only(&self, model: &ShellModel) {
        if model.snapshot.dnd_enabled {
            self.dnd_btn.add_css_class("active");
            self.dnd_btn.set_label("勿扰已开启");
        } else {
            self.dnd_btn.remove_css_class("active");
            self.dnd_btn.set_label("勿扰 DND");
        }

        self.unread_label.set_text(&format!(
            "通知中心 · {} 未读",
            model.snapshot.unread_notifications
        ));
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let _ = (
            &self.cal_title_label,
            &self.cal_selected_label,
            &self.cal_grid,
            &self.view_year,
            &self.view_month,
            &self.selected_day,
        );
        self.sync_header_only(model);

        clear_box_children(&self.cards_box);
        let rows = model
            .store
            .list_notifications(MAX_DRAWER_CARDS, false)
            .unwrap_or_default();

        if rows.is_empty() {
            let empty = gtk4::Label::new(Some("通知列表清净无扰"));
            empty.add_css_class("nyx-caption");
            empty.set_margin_top(32);
            self.cards_box.append(&empty);
            return;
        }

        for notif in rows {
            let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            card.add_css_class("nyx-notif-card");
            if notif.urgency >= 2 {
                card.add_css_class("critical");
            }

            let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let app_lbl = gtk4::Label::new(Some(if notif.app_name.is_empty() {
                "系统通知"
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
                "刚刚".to_string()
            };
            let time_lbl = gtk4::Label::new(Some(&time_str));
            time_lbl.add_css_class("nyx-caption");
            time_lbl.add_css_class("nyx-tabular");

            let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
            close_btn.add_css_class("nyx-icon-btn");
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
                // Plain `set_text` (`use_markup = false`) guarantees zero Pango markup warnings!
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

            self.cards_box.append(&card);
        }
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

fn populate_calendar_grid(
    grid: &gtk4::Grid,
    title_label: &gtk4::Label,
    selected_label: &gtk4::Label,
    view_year: &Rc<Cell<i32>>,
    view_month: &Rc<Cell<i32>>,
    selected_day: &Rc<Cell<u8>>,
) {
    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }

    let y = view_year.get();
    let m = view_month.get();
    let sel_d = selected_day.get();
    let (today_y, today_m, today_d, _, _, _) = local_clock_parts();

    title_label.set_text(&format!("{y}年 {m:02}月"));
    let sel_dow = crate::state::iso_weekday(y, m, i32::from(sel_d));
    selected_label.set_text(&format!(
        "选中 {y}-{m:02}-{sel_d:02} · {}",
        weekday_zh_short(i32::from(sel_dow))
    ));

    const HEADERS: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
    for (col, h) in HEADERS.iter().enumerate() {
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
            } else if cell.day == sel_d {
                btn.add_css_class("selected");
            }
            let vy = Rc::clone(view_year);
            let vm = Rc::clone(view_month);
            let sd = Rc::clone(selected_day);
            let g_ref = grid.clone();
            let t_ref = title_label.clone();
            let s_ref = selected_label.clone();
            let day_num = cell.day;
            btn.connect_clicked(move |_| {
                sd.set(day_num);
                populate_calendar_grid(&g_ref, &t_ref, &s_ref, &vy, &vm, &sd);
            });
        }
        grid.attach(&btn, col, row, 1, 1);
    }
}
