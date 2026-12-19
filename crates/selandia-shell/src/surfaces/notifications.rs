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
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use selandia_design::tr;
use selandia_ipc::{ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::NotificationRow;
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

const MAX_DRAWER_CARDS: usize = 24;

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
    read_btn: gtk4::Button,
    clear_btn: gtk4::Button,
    clear_armed: Rc<Cell<bool>>,
    clear_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    unread_label: gtk4::Label,
    search_entry: gtk4::SearchEntry,
    filter_query: Rc<RefCell<String>>,
    all_rows: Rc<RefCell<Vec<NotificationRow>>>,
    last_dnd_enabled: Rc<Cell<bool>>,
    last_unread_count: Rc<Cell<u32>>,
    scroller: gtk4::ScrolledWindow,
    cards_box: gtk4::Box,
    notif_rows: Rc<RefCell<Vec<NotificationRow>>>,
    card_widgets: Rc<RefCell<Vec<gtk4::Box>>>,
    rendered_cards: Rc<RefCell<HashMap<i64, (u64, gtk4::Box)>>>,
    selected_card_idx: Rc<Cell<usize>>,
    locale: Rc<Cell<UiLocale>>,
    cal_sig: Rc<Cell<u64>>,
    header_loc_dnd: Cell<Option<(UiLocale, bool)>>,
    last_unread: Cell<Option<u32>>,
    cards_sig: Rc<Cell<u64>>,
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
        let notif_rows: Rc<RefCell<Vec<NotificationRow>>> = Rc::new(RefCell::new(Vec::new()));
        let card_widgets: Rc<RefCell<Vec<gtk4::Box>>> = Rc::new(RefCell::new(Vec::new()));
        let selected_card_idx = Rc::new(Cell::new(0usize));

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
            let rows_ref = Rc::clone(&notif_rows);
            let cards_ref = Rc::clone(&card_widgets);
            let sel_ref = Rc::clone(&selected_card_idx);
            let scroller_ref = scroller.clone();
            let cards_box_ref = cards_box.clone();
            let tx = ui_tx.clone();

            let win_ref = window.clone();
            let search_ref = search_entry.clone();
            let dnd_focus_ref = dnd_btn.clone();
            let clear_btn_ref = clear_btn.clone();
            let fq_ref = Rc::clone(&filter_query);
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
                        if !fq_ref.borrow().is_empty() || !search_ref.text().is_empty() {
                            search_ref.set_text("");
                            let _ = dnd_focus_ref.grab_focus();
                            return glib::Propagation::Stop;
                        }
                    } else if !matches!(keyval, gdk4::Key::Up | gdk4::Key::Down) {
                        // Do not intercept Return/KP_Enter inside the filter entry so IME
                        // candidate confirmation (e.g. Fcitx5 Pinyin) never triggers a card action.
                        return glib::Propagation::Proceed;
                    }
                } else if keyval == gdk4::Key::Escape
                    && (!fq_ref.borrow().is_empty() || !search_ref.text().is_empty())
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
                    &rows_ref,
                    &cards_ref,
                    &sel_ref,
                    &scroller_ref,
                    &cards_box_ref,
                    &clear_btn_ref,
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
            read_btn,
            clear_btn,
            clear_armed,
            clear_arm_timer,
            unread_label,
            search_entry,
            filter_query,
            all_rows,
            last_dnd_enabled: Rc::new(Cell::new(model.snapshot.dnd_enabled)),
            last_unread_count: Rc::new(Cell::new(model.snapshot.unread_notifications)),
            scroller,
            cards_box,
            notif_rows,
            card_widgets,
            rendered_cards: Rc::new(RefCell::new(HashMap::new())),
            selected_card_idx,
            locale,
            cal_sig,
            header_loc_dnd: Cell::new(None),
            last_unread: Cell::new(None),
            cards_sig: Rc::new(Cell::new(0)),
            prewarm_active: Rc::new(Cell::new(false)),
            pending_focus,
            had_active_focus,
            ui_tx,
        };
        {
            let fq = Rc::clone(&surface.filter_query);
            let all = Rc::clone(&surface.all_rows);
            let loc_r = Rc::clone(&surface.locale);
            let cbox = surface.cards_box.clone();
            let cwid = Rc::clone(&surface.card_widgets);
            let rcards = Rc::clone(&surface.rendered_cards);
            let nrows = Rc::clone(&surface.notif_rows);
            let sel = Rc::clone(&surface.selected_card_idx);
            let csig = Rc::clone(&surface.cards_sig);
            let pactive = Rc::clone(&surface.prewarm_active);
            let unread_lbl = surface.unread_label.clone();
            let last_dnd = Rc::clone(&surface.last_dnd_enabled);
            let last_unread = Rc::clone(&surface.last_unread_count);
            let tx_c = surface.ui_tx.clone();
            surface.search_entry.connect_search_changed(move |entry| {
                let q = entry.text().trim().to_string();
                *fq.borrow_mut() = q.clone();
                let total_rows = all.borrow();
                if pactive.get() && total_rows.is_empty() {
                    return;
                }
                pactive.set(false);
                let filtered = filter_notifications_by_query(&total_rows, &q);
                let loc = loc_r.get();
                unread_lbl.set_text(&format_drawer_unread_label(
                    loc,
                    last_unread.get(),
                    &q,
                    filtered.len(),
                    total_rows.len(),
                ));
                sync_drawer_card_widgets(
                    &cbox,
                    &filtered,
                    total_rows.is_empty(),
                    &q,
                    loc,
                    last_dnd.get(),
                    &cwid,
                    &rcards,
                    &nrows,
                    &sel,
                    &csig,
                    &tx_c,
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
        self.disarm_clear_confirm(self.locale.get());
        animate_revealer_close(&self.drawer_revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub(crate) fn set_prewarm_card_sample(&self, active: bool) {
        if !self.all_rows.borrow().is_empty() {
            self.prewarm_active.set(false);
            return;
        }
        if active {
            self.prewarm_active.set(true);
            clear_box_children(&self.cards_box);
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
                    self.locale.get(),
                    &self.selected_card_idx,
                    &self.card_widgets,
                    &self.ui_tx,
                );
                self.cards_box.append(&card);
            }
            self.cards_sig.set(0);
        } else {
            self.prewarm_active.set(false);
            self.clear_cached_cards();
        }
    }

    pub fn clear_cached_cards(&self) {
        clear_box_children(&self.cards_box);
        self.card_widgets.borrow_mut().clear();
        self.rendered_cards.borrow_mut().clear();
        self.notif_rows.borrow_mut().clear();
        self.all_rows.borrow_mut().clear();
        self.cards_sig.set(0);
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
        let locale_changed = self.locale.replace(loc) != loc;
        let chrome_changed = self.header_loc_dnd.replace(Some((loc, dnd))) != Some((loc, dnd));

        self.last_dnd_enabled.set(dnd);
        self.last_unread_count.set(unread);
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
            let q = self.filter_query.borrow();
            let all = self.all_rows.borrow();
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
                &self.locale,
                &self.cal_sig,
            );
        }
    }

    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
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
            &self.locale,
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
        *self.all_rows.borrow_mut() = rows;
        let query = self.filter_query.borrow().clone();
        let filtered = filter_notifications_by_query(&self.all_rows.borrow(), &query);
        self.unread_label.set_text(&format_drawer_unread_label(
            loc,
            model.snapshot.unread_notifications,
            &query,
            filtered.len(),
            total_len,
        ));

        sync_drawer_card_widgets(
            &self.cards_box,
            &filtered,
            total_len == 0,
            &query,
            loc,
            model.snapshot.dnd_enabled,
            &self.card_widgets,
            &self.rendered_cards,
            &self.notif_rows,
            &self.selected_card_idx,
            &self.cards_sig,
            &self.ui_tx,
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
                &self.cal_sig,
                &self.cal_grid,
                &self.cal_title_label,
                &self.cal_selected_label,
                &self.notif_rows,
                &self.card_widgets,
                &self.selected_card_idx,
                &self.scroller,
                &self.cards_box,
                &self.clear_btn,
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
    cal_sig: &Rc<Cell<u64>>,
    grid: &gtk4::Grid,
    title: &gtk4::Label,
    sub: &gtk4::Label,
    rows_ref: &Rc<RefCell<Vec<NotificationRow>>>,
    cards_ref: &Rc<RefCell<Vec<gtk4::Box>>>,
    sel_ref: &Rc<Cell<usize>>,
    scroller: &gtk4::ScrolledWindow,
    cards_box: &gtk4::Box,
    clear_btn: &gtk4::Button,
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
        if let Some(next) = step_notification_selection(sel_ref.get(), len, 1) {
            sel_ref.set(next);
            let cards = cards_ref.borrow();
            update_selected_card_highlight(&cards, next);
            scroll_selected_card_into_view(scroller, cards_box, cards.get(next), next, len);
        }
        return true;
    }
    if keyval == gdk4::Key::Up || keyval == gdk4::Key::k {
        let len = rows_ref.borrow().len();
        if let Some(next) = step_notification_selection(sel_ref.get(), len, -1) {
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

    // `c`/`C`: route through the exact same 2-step armed confirmation button as clicking Clear
    // so accidental keypresses never wipe all notification history immediately.
    if keyval == gdk4::Key::c || keyval == gdk4::Key::C {
        if !rows_ref.borrow().is_empty() {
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

#[allow(clippy::too_many_arguments)]
fn sync_drawer_card_widgets(
    cards_box: &gtk4::Box,
    rows: &[NotificationRow],
    no_history: bool,
    query: &str,
    loc: UiLocale,
    dnd_enabled: bool,
    card_widgets: &Rc<RefCell<Vec<gtk4::Box>>>,
    rendered_cards: &Rc<RefCell<HashMap<i64, (u64, gtk4::Box)>>>,
    notif_rows: &Rc<RefCell<Vec<NotificationRow>>>,
    selected_card_idx: &Rc<Cell<usize>>,
    cards_sig: &Cell<u64>,
    ui_tx: &UnboundedSender<UiEvent>,
) {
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
    }
    let next_cards_sig = h.finish().max(1);
    if cards_sig.get() == next_cards_sig {
        if !rows.is_empty() {
            let clamped_sel = selected_card_idx.get().min(rows.len() - 1);
            selected_card_idx.set(clamped_sel);
            update_selected_card_highlight(&card_widgets.borrow(), clamped_sel);
        }
        return;
    }
    cards_sig.set(next_cards_sig);

    if rows.is_empty() {
        clear_box_children(cards_box);
        card_widgets.borrow_mut().clear();
        rendered_cards.borrow_mut().clear();
        notif_rows.borrow_mut().clear();
        selected_card_idx.set(0);
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        empty_card.add_css_class("nyx-preview-pane");
        empty_card.set_margin_top(24);
        let empty_icon =
            gtk4::Image::from_icon_name(notification_bell_icon_name(dnd_enabled));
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
        cards_box.append(&empty_card);
        return;
    }

    let clamped_sel = selected_card_idx.get().min(rows.len() - 1);
    selected_card_idx.set(clamped_sel);

    let desired: Vec<(i64, u64)> = rows
        .iter()
        .map(|n| (n.id, drawer_card_sig(n, loc)))
        .collect();

    let mut cache = rendered_cards.borrow_mut();
    if cache.is_empty() {
        clear_box_children(cards_box);
    } else {
        let mut valid_ptrs: HashMap<i64, gtk4::Box> = HashMap::with_capacity(desired.len());
        for &(id, sig) in &desired {
            if let Some((old_sig, card)) = cache.get(&id)
                && *old_sig == sig
            {
                valid_ptrs.insert(id, card.clone());
            }
        }
        let keep_set: std::collections::HashSet<usize> = valid_ptrs
            .values()
            .map(|w| w.as_ptr() as usize)
            .collect();
        let mut child = cards_box.first_child();
        while let Some(cur) = child {
            child = cur.next_sibling();
            if !keep_set.contains(&(cur.as_ptr() as usize)) {
                cards_box.remove(&cur);
            }
        }
        cache.retain(|id, (old_sig, _)| {
            desired
                .iter()
                .any(|(d_id, d_sig)| d_id == id && d_sig == old_sig)
        });
    }

    let mut widgets = Vec::with_capacity(rows.len());
    let mut prev_card: Option<gtk4::Box> = None;
    for (idx, (notif, &(_, sig))) in rows.iter().zip(desired.iter()).enumerate() {
        let card = if let Some((_, existing)) = cache.get(&notif.id) {
            existing.clone()
        } else {
            let built = build_notification_card_widget(
                notif,
                loc,
                selected_card_idx,
                card_widgets,
                ui_tx,
            );
            cards_box.append(&built);
            cache.insert(notif.id, (sig, built.clone()));
            built
        };
        if idx == clamped_sel {
            card.add_css_class("selected");
        } else {
            card.remove_css_class("selected");
        }
        cards_box.reorder_child_after(
            &card,
            prev_card.as_ref().map(|c| c.upcast_ref::<gtk4::Widget>()),
        );
        prev_card = Some(card.clone());
        widgets.push(card);
    }

    *notif_rows.borrow_mut() = rows.to_vec();
    *card_widgets.borrow_mut() = widgets;
}

fn build_notification_card_widget(
    notif: &NotificationRow,
    loc: UiLocale,
    selected_card_idx: &Rc<Cell<usize>>,
    card_widgets: &Rc<RefCell<Vec<gtk4::Box>>>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nyx-notif-card");
    if notif.urgency >= 2 {
        card.add_css_class("critical");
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
        && let Some(hhmm) = format_unix_hhmm(notif.timestamp_ms / 1000)
    {
        hhmm
    } else {
        tr(loc, "刚刚", "Now").to_string()
    };
    let time_lbl = gtk4::Label::new(Some(&time_str));
    time_lbl.add_css_class("nyx-caption");
    time_lbl.add_css_class("nyx-tabular");

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nyx-icon-btn");
    close_btn.set_cursor_from_name(Some("pointer"));
    let dismiss_tip = tr(loc, "移除通知", "Dismiss");
    close_btn.set_tooltip_text(Some(dismiss_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(dismiss_tip)]);
    {
        let db_id = notif.id;
        let ext_id = notif.external_id;
        let tx = ui_tx.clone();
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
        let preview_sum: String = notif.summary.chars().take(120).collect();
        let sum_lbl = gtk4::Label::new(Some(&preview_sum));
        sum_lbl.set_use_markup(false);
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
        body_lbl.set_wrap(true);
        body_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        body_lbl.set_lines(3);
        body_lbl.set_ellipsize(pango::EllipsizeMode::End);
        body_lbl.set_xalign(0.0);
        card.append(&body_lbl);
    }

    if !notif.actions.is_empty() {
        let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        for (act_key, act_label) in notif.actions.iter().take(4) {
            let abtn = gtk4::Button::with_label(act_label);
            abtn.add_css_class("nyx-action-btn");
            abtn.set_cursor_from_name(Some("pointer"));
            let db_id = notif.id;
            let ext_id = notif.external_id;
            let key_str = act_key.clone();
            let tx = ui_tx.clone();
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
        let sel_ref = Rc::clone(selected_card_idx);
        let cards_ref = Rc::clone(card_widgets);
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

fn format_drawer_unread_label(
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

fn drawer_card_sig(notif: &NotificationRow, loc: UiLocale) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    notif.id.hash(&mut h);
    notif.external_id.hash(&mut h);
    notif.timestamp_ms.hash(&mut h);
    notif.urgency.hash(&mut h);
    notif.app_name.hash(&mut h);
    notif.summary.hash(&mut h);
    notif.body.hash(&mut h);
    notif.actions.hash(&mut h);
    h.finish()
}

pub(crate) fn step_notification_selection(cur: usize, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let clamped = cur.min(len - 1) as isize;
    Some((clamped + delta).rem_euclid(len as isize) as usize)
}

#[cfg(test)]
mod tests {
    use selandia_sys::{NewNotification, StateStore, UserDesktopState};
    use tokio::sync::mpsc;

    use super::*;

    #[test]
    fn notification_selection_stepping_wraps_and_handles_empty() {
        assert_eq!(step_notification_selection(0, 0, 1), None);
        assert_eq!(step_notification_selection(0, 4, 1), Some(1));
        assert_eq!(step_notification_selection(3, 4, 1), Some(0));
        assert_eq!(step_notification_selection(0, 4, -1), Some(3));
        assert_eq!(step_notification_selection(9, 4, -1), Some(2));
    }

    #[test]
    fn drawer_reuses_unchanged_cards_and_skips_redundant_calendar_rebuild() {
        crate::run_on_gtk_test_thread(|| {
            if gtk4::init().is_err() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("com.selandianyx.Shell.NotifDrawerUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();

            let store = StateStore::open_in_memory().unwrap();
            let id1 = store
                .insert_notification(&NewNotification {
                    external_id: Some(1),
                    app_name: "Test".to_string(),
                    app_icon: "dialog-information-symbolic".to_string(),
                    summary: "First".to_string(),
                    body: "Body 1".to_string(),
                    category: "test".to_string(),
                    urgency: 1,
                    actions: Vec::new(),
                    timestamp_ms: 1000,
                    read: false,
                })
                .unwrap();
            let model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let drawer = NotificationDrawerSurface::new(&app, &model, ui_tx);

            let cal_before = drawer.cal_grid.first_child().unwrap();
            let card1_before = drawer.rendered_cards.borrow().get(&id1).unwrap().1.clone();

            let id2 = model
                .store
                .insert_notification(&NewNotification {
                    external_id: Some(2),
                    app_name: "Test".to_string(),
                    app_icon: "dialog-information-symbolic".to_string(),
                    summary: "Second".to_string(),
                    body: "Body 2".to_string(),
                    category: "test".to_string(),
                    urgency: 1,
                    actions: Vec::new(),
                    timestamp_ms: 2000,
                    read: false,
                })
                .unwrap();
            drawer.sync_from_model(&model);

            let cal_after = drawer.cal_grid.first_child().unwrap();
            let card1_after = drawer.rendered_cards.borrow().get(&id1).unwrap().1.clone();
            assert_eq!(cal_before, cal_after);
            assert_eq!(card1_before, card1_after);
            assert!(drawer.rendered_cards.borrow().contains_key(&id2));
        });
    }

    #[test]
    fn notification_filter_matches_app_summary_and_body_case_insensitively() {
        let rows = vec![
            NotificationRow {
                id: 1,
                external_id: Some(10),
                app_name: "Firefox".to_string(),
                app_icon: String::new(),
                summary: "Download Complete".to_string(),
                body: "archlinux.iso saved".to_string(),
                category: String::new(),
                urgency: 1,
                actions: Vec::new(),
                timestamp_ms: 1000,
                read: false,
            },
            NotificationRow {
                id: 2,
                external_id: Some(11),
                app_name: "Cargo".to_string(),
                app_icon: String::new(),
                summary: "Build succeeded".to_string(),
                body: "selandia-shell finished".to_string(),
                category: String::new(),
                urgency: 0,
                actions: Vec::new(),
                timestamp_ms: 2000,
                read: true,
            },
        ];
        assert_eq!(filter_notifications_by_query(&rows, "").len(), 2);
        assert_eq!(filter_notifications_by_query(&rows, "FIREFOX")[0].id, 1);
        assert_eq!(filter_notifications_by_query(&rows, "succeeded")[0].id, 2);
        assert_eq!(filter_notifications_by_query(&rows, "archlinux")[0].id, 1);
        assert!(filter_notifications_by_query(&rows, "nonexistent").is_empty());
        assert_eq!(filter_notifications_by_query(&rows, "   ").len(), 2);
        assert_eq!(filter_notifications_by_query(&rows, "  SELANDIA-SHELL ").len(), 1);
        assert_eq!(
            format_drawer_unread_label(UiLocale::ZhCn, 2, "", 2, 2),
            "通知中心 · 2 未读"
        );
        assert_eq!(
            format_drawer_unread_label(UiLocale::EnUs, 0, "cargo", 1, 4),
            "1/4 Shown · 0 Unread"
        );
        assert_eq!(
            format_drawer_unread_label(UiLocale::ZhCn, 0, "cargo", 1, 4),
            "匹配 1/4 · 0 未读"
        );
    }
}
