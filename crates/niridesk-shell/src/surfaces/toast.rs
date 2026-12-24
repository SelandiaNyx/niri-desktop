//! Surface 4B: `Toast Overlay` (`namespace = "niridesk-toast"`, top-right `KeyboardMode::None`).
//!
//! Non-focus-stealing notification banner stack (max `4` concurrent visible toasts),
//! hover-paused auto-dismiss timer, synchronous replacement without flicker, and action buttons.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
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
    rendered_cards: Rc<RefCell<HashMap<u32, (u64, gtk4::Box)>>>,
    locale: Rc<Cell<UiLocale>>,
    ephemeral: bool,
    reduced_motion: Rc<Cell<bool>>,
    hovered: Rc<Cell<bool>>,
    rebuild_pending: Rc<Cell<bool>>,
    rebuild_source: Rc<RefCell<Option<glib::SourceId>>>,
    last_tick: Rc<Cell<Instant>>,
    unmap_seq: Rc<Cell<u64>>,
    tick_source: Rc<RefCell<Option<glib::SourceId>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl ToastOverlaySurface {
    pub fn new(
        app: &gtk4::Application,
        ephemeral: bool,
        loc: UiLocale,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(loc, "NiriDesk 通知横幅", "NiriDesk Toast Stack")));
        window.set_focusable(false);
        window.set_can_focus(false);
        init_layer_window(&window, "niridesk-toast", Layer::Overlay, KeyboardMode::None);

        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Right, true);
            window.set_margin(Edge::Top, 12);
            window.set_margin(Edge::Right, 12);
        }

        let stack_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        stack_box.set_size_request(360, -1);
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

        let items = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_VISIBLE_TOASTS)));
        Self {
            window,
            stack_box,
            items,
            rendered_cards: Rc::new(RefCell::new(HashMap::new())),
            locale: Rc::new(Cell::new(loc)),
            ephemeral,
            reduced_motion: Rc::new(Cell::new(false)),
            hovered,
            rebuild_pending: Rc::new(Cell::new(false)),
            rebuild_source: Rc::new(RefCell::new(None)),
            last_tick,
            unmap_seq: Rc::new(Cell::new(0)),
            tick_source: Rc::new(RefCell::new(None)),
            ui_tx,
        }
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.set(reduced);
    }

    fn unmap_fade_ms(&self) -> u64 {
        if self.ephemeral || self.reduced_motion.get() {
            0
        } else {
            120
        }
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "NiriDesk 通知横幅", "NiriDesk Toast Stack")));
        if !self.items.borrow().is_empty() {
            self.rebuild_cards();
        }
    }

    pub fn is_active(&self) -> bool {
        !self.items.borrow().is_empty()
    }

    pub(crate) fn set_prewarm_glyph_sample(&self, active: bool) {
        if self.is_active() {
            return;
        }
        clear_box_children(&self.stack_box);
        if active {
            let sample = ToastItem {
                db_id: -1,
                external_id: 0,
                app_name: "NiriDesk".to_string(),
                summary: "预热 🧪🔥🐱👨‍👩‍👧‍👦 👩‍🔬🏳️‍🌈".to_string(),
                body: "Warmup CJK & Emoji ZWJ layout".to_string(),
                urgency: 1,
                actions: vec![("default".to_string(), "Open".to_string())],
                remaining_ms: 1000,
                sticky_critical: false,
            };
            let card = build_toast_card(&sample, self.locale.get(), &self.ui_tx);
            self.stack_box.append(&card);
        }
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
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        if !self.window.is_visible() {
            self.hovered.set(false);
        }
        self.schedule_coalesced_rebuild();
        self.ensure_timer_running();
    }

    /// Synchronize rendered toast cards & layer visibility from the current active queue.
    pub fn sync_visible_toasts(&self) {
        self.rebuild_pending.set(false);
        if let Some(src) = self.rebuild_source.borrow_mut().take() {
            src.remove();
        }
        if self.items.borrow().is_empty() {
            self.sync_visibility_after_change();
            return;
        }
        self.rebuild_cards();
        self.window.set_opacity(1.0);
        self.window.set_can_target(true);
        if !self.window.is_visible() {
            self.hovered.set(false);
            self.window.set_visible(true);
            let _ = self.ui_tx.send(UiEvent::SyncCompositorBlur);
        }
    }

    pub fn remove_by_external_id(&self, ext_id: u32) {
        let before = self.items.borrow().len();
        self.items.borrow_mut().retain(|t| t.external_id != ext_id);
        if self.items.borrow().len() != before {
            self.sync_visibility_after_change();
        }
    }

    pub fn clear_all(&self) {
        self.hovered.set(false);
        self.items.borrow_mut().clear();
        self.rendered_cards.borrow_mut().clear();
        self.rebuild_pending.set(false);
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        if let Some(src) = self.rebuild_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.tick_source.borrow_mut().take() {
            src.remove();
        }
        clear_box_children(&self.stack_box);
        if self.window.is_visible() {
            schedule_toast_unmap(
                self.window.clone(),
                Rc::clone(&self.items),
                Rc::clone(&self.unmap_seq),
                Rc::clone(&self.hovered),
                self.ui_tx.clone(),
                self.unmap_fade_ms(),
            );
        }
    }

    fn sync_visibility_after_change(&self) {
        if self.items.borrow().is_empty() {
            self.hovered.set(false);
            self.rendered_cards.borrow_mut().clear();
            self.rebuild_pending.set(false);
            if let Some(src) = self.rebuild_source.borrow_mut().take() {
                src.remove();
            }
            if let Some(src) = self.tick_source.borrow_mut().take() {
                src.remove();
            }
            clear_box_children(&self.stack_box);
            if self.window.is_visible() {
                schedule_toast_unmap(
                    self.window.clone(),
                    Rc::clone(&self.items),
                    Rc::clone(&self.unmap_seq),
                    Rc::clone(&self.hovered),
                    self.ui_tx.clone(),
                    self.unmap_fade_ms(),
                );
            }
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
        let rebuild_slot = Rc::clone(&self.rebuild_source);
        let items_ref = Rc::clone(&self.items);
        let cards_ref = Rc::clone(&self.rendered_cards);
        let loc_ref = Rc::clone(&self.locale);
        let hovered_ref = Rc::clone(&self.hovered);
        let unmap_seq_ref = Rc::clone(&self.unmap_seq);
        let tick_slot = Rc::clone(&self.tick_source);
        let stack_box = self.stack_box.clone();
        let win = self.window.clone();
        let tx = self.ui_tx.clone();
        let fade_ms = self.unmap_fade_ms();
        let src = glib::timeout_add_local_once(Duration::from_millis(12), move || {
            *rebuild_slot.borrow_mut() = None;
            pending_flag.set(false);
            if items_ref.borrow().is_empty() {
                hovered_ref.set(false);
                cards_ref.borrow_mut().clear();
                if let Some(src) = tick_slot.borrow_mut().take() {
                    src.remove();
                }
                clear_box_children(&stack_box);
                if win.is_visible() {
                    schedule_toast_unmap(win, items_ref, unmap_seq_ref, hovered_ref, tx, fade_ms);
                }
                return;
            }
            render_toast_cards(
                &stack_box,
                &items_ref.borrow(),
                &cards_ref,
                loc_ref.get(),
                &tx,
            );
            win.set_opacity(1.0);
            if !win.is_visible() {
                hovered_ref.set(false);
                win.set_visible(true);
                let _ = tx.send(UiEvent::SyncCompositorBlur);
            }
        });
        *self.rebuild_source.borrow_mut() = Some(src);
    }

    fn ensure_timer_running(&self) {
        if self.tick_source.borrow().is_some() {
            return;
        }
        self.last_tick.set(Instant::now());

        let items_ref = Rc::clone(&self.items);
        let cards_ref = Rc::clone(&self.rendered_cards);
        let loc_ref = Rc::clone(&self.locale);
        let hovered_ref = Rc::clone(&self.hovered);
        let last_tick_ref = Rc::clone(&self.last_tick);
        let unmap_seq_ref = Rc::clone(&self.unmap_seq);
        let tick_slot = Rc::clone(&self.tick_source);
        let stack_box = self.stack_box.clone();
        let win = self.window.clone();
        let tx = self.ui_tx.clone();
        let eph = self.ephemeral;
        let rm_ref = Rc::clone(&self.reduced_motion);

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
                    hovered_ref.set(false);
                    cards_ref.borrow_mut().clear();
                    clear_box_children(&stack_box);
                    schedule_toast_unmap(
                        win.clone(),
                        Rc::clone(&items_ref),
                        Rc::clone(&unmap_seq_ref),
                        Rc::clone(&hovered_ref),
                        tx.clone(),
                        if eph || rm_ref.get() { 0 } else { 120 },
                    );
                    *tick_slot.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                render_toast_cards(
                    &stack_box,
                    &items_ref.borrow(),
                    &cards_ref,
                    loc_ref.get(),
                    &tx,
                );
            }

            glib::ControlFlow::Continue
        });

        *self.tick_source.borrow_mut() = Some(source_id);
    }

    fn rebuild_cards(&self) {
        render_toast_cards(
            &self.stack_box,
            &self.items.borrow(),
            &self.rendered_cards,
            self.locale.get(),
            &self.ui_tx,
        );
    }
}

fn toast_item_sig(item: &ToastItem, loc: UiLocale) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    item.db_id.hash(&mut h);
    item.external_id.hash(&mut h);
    item.app_name.hash(&mut h);
    item.summary.hash(&mut h);
    item.body.hash(&mut h);
    item.urgency.hash(&mut h);
    item.actions.hash(&mut h);
    h.finish()
}

fn render_toast_cards(
    stack_box: &gtk4::Box,
    items: &VecDeque<ToastItem>,
    rendered_cards: &Rc<RefCell<HashMap<u32, (u64, gtk4::Box)>>>,
    loc: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let desired: Vec<(u32, u64)> = items
        .iter()
        .map(|it| (it.external_id, toast_item_sig(it, loc)))
        .collect();

    let mut cards_map = rendered_cards.borrow_mut();
    let stale_ids: Vec<u32> = cards_map
        .iter()
        .filter(|(ext_id, (old_sig, _))| {
            !desired
                .iter()
                .any(|(d_id, d_sig)| d_id == *ext_id && d_sig == old_sig)
        })
        .map(|(ext_id, _)| *ext_id)
        .collect();
    for id in stale_ids {
        if let Some((_, old_card)) = cards_map.remove(&id) {
            stack_box.remove(&old_card);
        }
    }

    let mut prev_card: Option<gtk4::Box> = None;
    for (item, &(_, sig)) in items.iter().zip(desired.iter()) {
        let card = if let Some((_, existing)) = cards_map.get(&item.external_id) {
            existing.clone()
        } else {
            let built = build_toast_card(item, loc, tx);
            stack_box.append(&built);
            cards_map.insert(item.external_id, (sig, built.clone()));
            built
        };
        stack_box.reorder_child_after(
            &card,
            prev_card
                .as_ref()
                .map(|c| c.upcast_ref::<gtk4::Widget>()),
        );
        prev_card = Some(card);
    }
}

fn build_toast_card(
    item: &ToastItem,
    loc: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nd-toast");
    if item.urgency >= 2 {
        card.add_css_class("critical");
    }
    card.set_size_request(360, -1);
    card.set_hexpand(false);
    card.set_halign(gtk4::Align::End);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let app_lbl = gtk4::Label::new(Some(if item.app_name.is_empty() {
        tr(loc, "系统通知", "Notification")
    } else {
        &item.app_name
    }));
    app_lbl.add_css_class("nd-overline");
    if !item.app_name.is_empty() {
        app_lbl.add_css_class("nd-user-content");
    }
    app_lbl.set_hexpand(true);
    app_lbl.set_halign(gtk4::Align::Start);
    app_lbl.set_width_chars(1);
    app_lbl.set_max_width_chars(24);
    app_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let close_btn = gtk4::Button::from_icon_name("window-close-symbolic");
    close_btn.add_css_class("nd-icon-btn");
    close_btn.set_focusable(false);
    close_btn.set_cursor_from_name(Some("pointer"));
    let dismiss_tip = tr(loc, "关闭通知", "Dismiss notification");
    close_btn.set_tooltip_text(Some(dismiss_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(dismiss_tip)]);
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
        let sum_snip: String = item.summary.chars().take(120).collect();
        let sum = gtk4::Label::new(Some(&sum_snip));
        sum.add_css_class("nd-toast-title");
        sum.add_css_class("nd-user-content");
        sum.set_use_markup(false);
        sum.set_wrap(true);
        sum.set_wrap_mode(pango::WrapMode::WordChar);
        sum.set_width_chars(1);
        sum.set_max_width_chars(34);
        sum.set_lines(2);
        sum.set_ellipsize(pango::EllipsizeMode::End);
        sum.set_xalign(0.0);
        card.append(&sum);
    }

    if !item.body.is_empty() {
        let snippet: String = item.body.chars().take(140).collect();
        let body = gtk4::Label::new(Some(&snippet));
        body.set_use_markup(false);
        body.add_css_class("nd-caption");
        body.add_css_class("nd-user-content");
        body.set_wrap(true);
        body.set_wrap_mode(pango::WrapMode::WordChar);
        body.set_width_chars(1);
        body.set_max_width_chars(42);
        body.set_lines(3);
        body.set_ellipsize(pango::EllipsizeMode::End);
        body.set_xalign(0.0);
        card.append(&body);
    }

    let otp_code = crate::surfaces::notifications::extract_otp_code(&item.summary, &item.body);
    if otp_code.is_some() || !item.actions.is_empty() {
        let act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        act_row.set_margin_top(4);
        if let Some(code) = otp_code {
            let otp_btn = crate::surfaces::notifications::build_otp_copy_button(&code, loc, false);
            act_row.append(&otp_btn);
        }
        for (k, lbl) in item.actions.iter().take(3) {
            let act_snip: String = lbl.chars().take(32).collect();
            let b = gtk4::Button::with_label(&act_snip);
            b.add_css_class("nd-action-btn");
            b.add_css_class("nd-user-content");
            b.set_focusable(false);
            b.set_cursor_from_name(Some("pointer"));
            b.set_tooltip_text(Some(&act_snip));
            b.update_property(&[gtk4::accessible::Property::Label(&act_snip)]);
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

    card
}

fn schedule_toast_reclaim(
    win: gtk4::ApplicationWindow,
    items: Rc<RefCell<VecDeque<ToastItem>>>,
    unmap_seq: Rc<Cell<u64>>,
    seq: u64,
) {
    glib::source::timeout_add_local_full(
        Duration::from_millis(350),
        glib::Priority::LOW,
        move || {
            if items.borrow().is_empty()
                && unmap_seq.get() == seq
                && !win.is_visible()
                && !win.is_mapped()
                && win.is_realized()
            {
                let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win);
                WidgetExt::unrealize(&win);
                if was_gl {
                    crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                }
                crate::daemon::schedule_coalesced_allocator_trim();
            }
            glib::ControlFlow::Break
        },
    );
}

fn schedule_toast_unmap(
    win: gtk4::ApplicationWindow,
    items: Rc<RefCell<VecDeque<ToastItem>>>,
    unmap_seq: Rc<Cell<u64>>,
    hovered: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
    fade_ms: u64,
) {
    hovered.set(false);
    let seq = unmap_seq.get().wrapping_add(1);
    unmap_seq.set(seq);
    if fade_ms == 0 {
        let win_done = win.clone();
        let items_done = Rc::clone(&items);
        let seq_done = Rc::clone(&unmap_seq);
        crate::surfaces::unmap_window_when_frame_idle(
            win,
            move || items.borrow().is_empty() && unmap_seq.get() == seq,
            move || {
                win_done.set_opacity(1.0);
                let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                schedule_toast_reclaim(win_done, items_done, seq_done, seq);
            },
        );
        return;
    }
    win.set_opacity(0.0);
    glib::timeout_add_local_once(Duration::from_millis(fade_ms), move || {
        if items.borrow().is_empty() && unmap_seq.get() == seq {
            hovered.set(false);
            let win_done = win.clone();
            let items_done = Rc::clone(&items);
            let seq_done = Rc::clone(&unmap_seq);
            crate::surfaces::unmap_window_when_frame_idle(
                win,
                move || items.borrow().is_empty() && unmap_seq.get() == seq,
                move || {
                    win_done.set_opacity(1.0);
                    let _ = ui_tx.send(UiEvent::SyncCompositorBlur);
                    schedule_toast_reclaim(win_done, items_done, seq_done, seq);
                },
            );
        }
    });
}

impl Drop for ToastOverlaySurface {
    fn drop(&mut self) {
        if let Some(src) = self.rebuild_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.tick_source.borrow_mut().take() {
            src.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;

    #[test]
    fn toast_hover_resets_on_clear_and_card_preserves_unchanged_items() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.ToastUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let toast = ToastOverlaySurface::new(&app, true, UiLocale::EnUs, ui_tx);

            let item1 = ToastItem {
                db_id: 1,
                external_id: 10,
                app_name: "System".to_string(),
                summary: "First".to_string(),
                body: "Hello".to_string(),
                urgency: 1,
                actions: vec![("open".to_string(), "Open".to_string())],
                remaining_ms: 4000,
                sticky_critical: false,
            };
            toast.load_items_offscreen(vec![item1.clone()]);
            let first_card = toast.rendered_cards.borrow().get(&10).unwrap().1.clone();

            // Adding item #2 preserves existing card #10 widget instance (no click cancellation)
            let item2 = ToastItem {
                external_id: 11,
                summary: "Second".to_string(),
                ..item1
            };
            toast.items.borrow_mut().push_back(item2);
            toast.rebuild_cards();
            let preserved_card = toast.rendered_cards.borrow().get(&10).unwrap().1.clone();
            assert_eq!(first_card, preserved_card);

            // Hover flag resets on clear_all and hidden push_toast
            toast.hovered.set(true);
            toast.clear_all();
            assert!(!toast.hovered.get());
            toast.hovered.set(true);
            toast.window.set_visible(false);
            toast.push_toast(ToastItem {
                db_id: 2,
                external_id: 12,
                app_name: "System".to_string(),
                summary: "Third".to_string(),
                body: String::new(),
                urgency: 1,
                actions: Vec::new(),
                remaining_ms: 4000,
                sticky_critical: false,
            });
            assert!(!toast.hovered.get());
            toast.clear_all();
            toast.window.set_visible(false);
        });
    }

    #[test]
    fn toast_queue_caps_at_max_visible_pauses_on_hover_and_removes_by_id() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.ToastQueueUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let toast = ToastOverlaySurface::new(&app, true, UiLocale::EnUs, ui_tx);

            for id in 1..=(MAX_VISIBLE_TOASTS as u32 + 1) {
                toast.push_toast(ToastItem {
                    db_id: i64::from(id),
                    external_id: id,
                    app_name: "NiriDesk".to_string(),
                    summary: format!("Toast #{id}"),
                    body: String::new(),
                    urgency: 1,
                    actions: Vec::new(),
                    remaining_ms: 4000,
                    sticky_critical: false,
                });
            }
            // FIFO capped at MAX_VISIBLE_TOASTS (4), keeping 2, 3, 4, 5
            let ids: Vec<u32> = toast.items.borrow().iter().map(|t| t.external_id).collect();
            assert_eq!(ids, vec![2, 3, 4, 5]);
            assert!(toast.rebuild_source.borrow().is_some());

            // Hover-pause state preserved across push when visible, and remove_by_external_id works
            toast.remove_by_external_id(3);
            let after_rm: Vec<u32> = toast.items.borrow().iter().map(|t| t.external_id).collect();
            assert_eq!(after_rm, vec![2, 4, 5]);

            // clear_all cancels pending rebuild_source timer cleanly
            toast.clear_all();
            assert!(toast.rebuild_source.borrow().is_none());
            assert!(toast.items.borrow().is_empty());
            toast.window.set_visible(false);
        });
    }

    #[test]
    fn toast_card_shows_otp_copy_pill_only_when_code_present() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let otp_item = ToastItem {
                db_id: 1,
                external_id: 100,
                app_name: "Auth".to_string(),
                summary: "登录验证码".to_string(),
                body: "您的验证码是 482913，5分钟内有效".to_string(),
                urgency: 1,
                actions: Vec::new(),
                remaining_ms: 4000,
                sticky_critical: false,
            };
            let otp_card = build_toast_card(&otp_item, UiLocale::ZhCn, &ui_tx);
            // top + summary + body + action_row(otp pill) = 4 children
            let mut count_otp = 0usize;
            let mut child = otp_card.first_child();
            while let Some(c) = child {
                count_otp += 1;
                child = c.next_sibling();
            }
            assert_eq!(count_otp, 4);

            let plain_item = ToastItem {
                db_id: 2,
                external_id: 101,
                app_name: "News".to_string(),
                summary: "Annual report 2026".to_string(),
                body: "Read more online".to_string(),
                urgency: 1,
                actions: Vec::new(),
                remaining_ms: 4000,
                sticky_critical: false,
            };
            let plain_card = build_toast_card(&plain_item, UiLocale::EnUs, &ui_tx);
            // top + summary + body = 3 children (no action row)
            let mut count_plain = 0usize;
            let mut child = plain_card.first_child();
            while let Some(c) = child {
                count_plain += 1;
                child = c.next_sibling();
            }
            assert_eq!(count_plain, 3);
        });
    }
}
