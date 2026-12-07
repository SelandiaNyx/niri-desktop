//! Surface 4B: `Toast Overlay` (`namespace = "selandia-toast"`, top-right `KeyboardMode::None`).
//!
//! Non-focus-stealing notification banner stack (max `4` concurrent visible toasts),
//! hover-paused auto-dismiss timer, synchronous replacement without flicker, and action buttons.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::tr;
use selandia_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::notifications_dbus::NotificationCloseReason;
use crate::state::UiEvent;
use crate::surfaces::{clear_box_children, init_layer_window};

const MAX_VISIBLE_TOASTS: usize = 4;

#[derive(Debug, Clone)]
pub struct ToastItem {
    pub db_id: i64,
    pub external_id: u32,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub urgency: u8,
    pub actions: Vec<(String, String)>,
    pub remaining_ms: i64,
    pub sticky_critical: bool,
}

pub struct ToastOverlaySurface {
    pub window: gtk4::ApplicationWindow,
    stack_box: gtk4::Box,
    items: Rc<RefCell<VecDeque<ToastItem>>>,
    locale: Rc<Cell<UiLocale>>,
    hovered: Rc<Cell<bool>>,
    rebuild_pending: Rc<Cell<bool>>,
    last_tick: Rc<Cell<Instant>>,
    unmap_seq: Rc<Cell<u64>>,
    tick_source: Rc<RefCell<Option<glib::SourceId>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl ToastOverlaySurface {
    pub fn new(app: &gtk4::Application, loc: UiLocale, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "Selandia 通知横幅", "Selandia Toast Stack")));
        window.set_focusable(false);
        window.set_can_focus(false);
        init_layer_window(&window, "selandia-toast", Layer::Overlay, KeyboardMode::None);

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Right, true);
            window.set_margin(Edge::Top, 16);
            window.set_margin(Edge::Right, 16);
        }

        let stack_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        stack_box.set_margin_top(8);
        stack_box.set_margin_bottom(8);
        stack_box.set_margin_start(8);
        stack_box.set_margin_end(8);
        window.set_child(Some(&stack_box));

        let hovered = Rc::new(Cell::new(false));
        let last_tick = Rc::new(Cell::new(Instant::now()));
        {
            let hov_enter = Rc::clone(&hovered);
            let hov_leave = Rc::clone(&hovered);
            let tick_leave = Rc::clone(&last_tick);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                hov_enter.set(true);
            });
            motion.connect_leave(move |_| {
                hov_leave.set(false);
                tick_leave.set(Instant::now());
            });
            window.add_controller(motion);
        }

        Self {
            window,
            stack_box,
            items: Rc::new(RefCell::new(VecDeque::with_capacity(MAX_VISIBLE_TOASTS))),
            locale: Rc::new(Cell::new(loc)),
            hovered,
            rebuild_pending: Rc::new(Cell::new(false)),
            last_tick,
            unmap_seq: Rc::new(Cell::new(0)),
            tick_source: Rc::new(RefCell::new(None)),
            ui_tx,
        }
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "Selandia 通知横幅", "Selandia Toast Stack")));
        if !self.items.borrow().is_empty() {
            self.rebuild_cards();
        }
    }

    pub fn is_active(&self) -> bool {
        !self.items.borrow().is_empty()
    }

    pub fn load_items_offscreen(&self, list: Vec<ToastItem>) {
        let mut q = self.items.borrow_mut();
        q.clear();
        for item in list.into_iter().take(MAX_VISIBLE_TOASTS) {
            q.push_back(item);
        }
        drop(q);
        self.rebuild_cards();
    }

    pub fn push_toast(&self, item: ToastItem) {
        {
            let mut q = self.items.borrow_mut();
            if let Some(existing) = q.iter_mut().find(|t| t.external_id == item.external_id) {
                *existing = item;
            } else {
                if q.len() >= MAX_VISIBLE_TOASTS {
                    q.pop_front();
                }
                q.push_back(item);
            }
        }
        if self.stack_box.first_child().is_none() {
            self.rebuild_cards();
        } else {
            self.schedule_coalesced_rebuild();
        }
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        self.window.set_opacity(1.0);
        if !self.window.is_visible() {
            self.window.set_visible(true);
        }
        self.ensure_timer_running();
    }

    pub fn remove_by_external_id(&self, ext_id: u32) {
        let before = self.items.borrow().len();
        self.items.borrow_mut().retain(|t| t.external_id != ext_id);
        if self.items.borrow().len() != before {
            self.sync_visibility_after_change();
        }
    }

    pub fn clear_all(&self) {
        self.items.borrow_mut().clear();
        self.rebuild_pending.set(false);
        if let Some(src) = self.tick_source.borrow_mut().take() {
            src.remove();
        }
        clear_box_children(&self.stack_box);
        schedule_toast_unmap(
            self.window.clone(),
            Rc::clone(&self.items),
            Rc::clone(&self.unmap_seq),
        );
    }

    fn sync_visibility_after_change(&self) {
        if self.items.borrow().is_empty() {
            self.rebuild_pending.set(false);
            if let Some(src) = self.tick_source.borrow_mut().take() {
                src.remove();
            }
            clear_box_children(&self.stack_box);
            schedule_toast_unmap(
                self.window.clone(),
                Rc::clone(&self.items),
                Rc::clone(&self.unmap_seq),
            );
        } else {
            self.schedule_coalesced_rebuild();
        }
    }

    fn schedule_coalesced_rebuild(&self) {
        if self.rebuild_pending.get() {
            return;
        }
        self.rebuild_pending.set(true);
        let pending_flag = Rc::clone(&self.rebuild_pending);
        let items_ref = Rc::clone(&self.items);
        let loc_ref = Rc::clone(&self.locale);
        let stack_box = self.stack_box.clone();
        let tx = self.ui_tx.clone();
        glib::timeout_add_local_once(Duration::from_millis(10), move || {
            pending_flag.set(false);
            if !items_ref.borrow().is_empty() {
                render_toast_cards(&stack_box, &items_ref.borrow(), loc_ref.get(), &tx);
            }
        });
    }

    fn ensure_timer_running(&self) {
        if self.tick_source.borrow().is_some() {
            return;
        }
        self.last_tick.set(Instant::now());

        let items_ref = Rc::clone(&self.items);
        let loc_ref = Rc::clone(&self.locale);
        let hovered_ref = Rc::clone(&self.hovered);
        let last_tick_ref = Rc::clone(&self.last_tick);
        let unmap_seq_ref = Rc::clone(&self.unmap_seq);
        let tick_slot = Rc::clone(&self.tick_source);
        let stack_box = self.stack_box.clone();
        let win = self.window.clone();
        let tx = self.ui_tx.clone();

        let source_id = glib::timeout_add_local(Duration::from_millis(250), move || {
            let now = Instant::now();
            let elapsed_ms =
                i64::try_from(now.duration_since(last_tick_ref.get()).as_millis()).unwrap_or(250);
            last_tick_ref.set(now);

            if hovered_ref.get() {
                return glib::ControlFlow::Continue;
            }

            let mut expired_ids = Vec::new();
            {
                let mut q = items_ref.borrow_mut();
                for toast in q.iter_mut() {
                    if !toast.sticky_critical {
                        toast.remaining_ms -= elapsed_ms;
                        if toast.remaining_ms <= 0 {
                            expired_ids.push(toast.external_id);
                        }
                    }
                }
                if !expired_ids.is_empty() {
                    q.retain(|t| !expired_ids.contains(&t.external_id));
                }
            }

            if !expired_ids.is_empty() {
                for ext_id in expired_ids {
                    let _ = tx.send(UiEvent::DismissNotification {
                        db_id: -1,
                        external_id: Some(ext_id),
                        reason: NotificationCloseReason::Expired,
                    });
                }
                if items_ref.borrow().is_empty() {
                    clear_box_children(&stack_box);
                    schedule_toast_unmap(
                        win.clone(),
                        Rc::clone(&items_ref),
                        Rc::clone(&unmap_seq_ref),
                    );
                    *tick_slot.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                render_toast_cards(&stack_box, &items_ref.borrow(), loc_ref.get(), &tx);
            }

            glib::ControlFlow::Continue
        });

        *self.tick_source.borrow_mut() = Some(source_id);
    }

    fn rebuild_cards(&self) {
        render_toast_cards(
            &self.stack_box,
            &self.items.borrow(),
            self.locale.get(),
            &self.ui_tx,
        );
    }
}

fn render_toast_cards(
    stack_box: &gtk4::Box,
    items: &VecDeque<ToastItem>,
    loc: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    clear_box_children(stack_box);

    for item in items {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        card.add_css_class("nyx-toast");
        if item.urgency >= 2 {
            card.add_css_class("critical");
        }
        card.set_size_request(360, -1);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let app_lbl = gtk4::Label::new(Some(if item.app_name.is_empty() {
            tr(loc, "系统通知", "Notification")
        } else {
            &item.app_name
        }));
        app_lbl.add_css_class("nyx-overline");
        app_lbl.set_hexpand(true);
        app_lbl.set_halign(gtk4::Align::Start);
        app_lbl.set_ellipsize(pango::EllipsizeMode::End);

        let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("nyx-icon-btn");
        close_btn.set_focusable(false);
        {
            let ext_id = item.external_id;
            let db_id = item.db_id;
            let tx_c = tx.clone();
            close_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::DismissNotification {
                    db_id,
                    external_id: Some(ext_id),
                    reason: NotificationCloseReason::DismissedByUser,
                });
            });
        }
        top.append(&app_lbl);
        top.append(&close_btn);
        card.append(&top);

        if !item.summary.is_empty() {
            let sum = gtk4::Label::new(Some(&item.summary));
            sum.set_use_markup(false);
            sum.set_wrap(true);
            sum.set_wrap_mode(pango::WrapMode::WordChar);
            sum.set_xalign(0.0);
            card.append(&sum);
        }

        if !item.body.is_empty() {
            let snippet: String = item.body.chars().take(140).collect();
            let body = gtk4::Label::new(Some(&snippet));
            body.set_use_markup(false);
            body.add_css_class("nyx-caption");
            body.set_wrap(true);
            body.set_wrap_mode(pango::WrapMode::WordChar);
            body.set_xalign(0.0);
            card.append(&body);
        }

        if !item.actions.is_empty() {
            let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            for (k, lbl) in item.actions.iter().take(3) {
                let b = gtk4::Button::with_label(lbl);
                b.add_css_class("nyx-action-btn");
                b.set_focusable(false);
                let db_id = item.db_id;
                let ext_id = item.external_id;
                let key_str = k.clone();
                let tx_c = tx.clone();
                b.connect_clicked(move |_| {
                    let _ = tx_c.send(UiEvent::InvokeNotificationAction {
                        db_id,
                        external_id: Some(ext_id),
                        action_key: key_str.clone(),
                    });
                });
                act_row.append(&b);
            }
            card.append(&act_row);
        }

        stack_box.append(&card);
    }
}

fn schedule_toast_unmap(
    win: gtk4::ApplicationWindow,
    items: Rc<RefCell<VecDeque<ToastItem>>>,
    unmap_seq: Rc<Cell<u64>>,
) {
    let seq = unmap_seq.get().wrapping_add(1);
    unmap_seq.set(seq);
    win.set_opacity(0.0);
    glib::timeout_add_local_once(Duration::from_millis(48), move || {
        if items.borrow().is_empty() && unmap_seq.get() == seq {
            win.set_visible(false);
            win.set_opacity(1.0);
        }
    });
}
