//! Surface 4B: `Toast Overlay` (`namespace = "niridesk-toast"`, top-right `KeyboardMode::None`).
//!
//! - **What this module owns**: Non-focus-stealing notification banner stack (max `4` concurrent
//!   visible toasts), hover-paused auto-dismiss timer, synchronous replacement without flicker,
//!   and coordination with [`card_builder`] and [`lifecycle`].
//! - **Does NOT own**: Notification history panel (`crate::surfaces::notifications`) or D-Bus
//!   ingestion (`crate::notifications_dbus`).
//! - **Safety boundaries**: Downgrades GTK widget handles (`downgrade()`) inside all deferred
//!   timers so destroyed surfaces are never pinned alive, and strips Unicode Bidi/control chars
//!   inside [`card_builder::sanitize_toast_text`].

mod card_builder;
mod lifecycle;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use card_builder::render_toast_cards;
use lifecycle::schedule_toast_unmap;

use crate::notifications_dbus::NotificationCloseReason;
use crate::state::UiEvent;
use crate::surfaces::{clear_box_children, init_layer_window};

const MAX_VISIBLE_TOASTS: usize = 4;

/// Insert or replace a toast in `q`; when full, evict the oldest non-sticky item first, falling
/// back to the oldest item overall only if every queued item is `sticky_critical`.
pub(super) fn push_toast_into_queue(q: &mut VecDeque<ToastItem>, item: ToastItem) {
    if let Some(existing) = q.iter_mut().find(|t| t.external_id == item.external_id) {
        *existing = item;
        return;
    }
    if q.len() >= MAX_VISIBLE_TOASTS {
        if let Some(idx) = q.iter().position(|t| !t.sticky_critical) {
            q.remove(idx);
        } else {
            q.pop_front();
        }
    }
    q.push_back(item);
}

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

        if crate::wayland_bridge::layer_shell_supported() {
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
            let card = card_builder::build_toast_card(&sample, self.locale.get(), &self.ui_tx);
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
            push_toast_into_queue(&mut q, item);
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
        if self.items.borrow().iter().any(|t| !t.sticky_critical) {
            self.ensure_timer_running();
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
        let stack_weak = self.stack_box.downgrade();
        let win_weak = self.window.downgrade();
        let tx = self.ui_tx.clone();
        let fade_ms = self.unmap_fade_ms();
        let src = glib::timeout_add_local_once(Duration::from_millis(12), move || {
            *rebuild_slot.borrow_mut() = None;
            pending_flag.set(false);
            let (Some(stack_box), Some(win)) = (stack_weak.upgrade(), win_weak.upgrade()) else {
                return;
            };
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
        let stack_weak = self.stack_box.downgrade();
        let win_weak = self.window.downgrade();
        let tx = self.ui_tx.clone();
        let eph = self.ephemeral;
        let rm_ref = Rc::clone(&self.reduced_motion);

        let source_id = glib::timeout_add_local(Duration::from_millis(250), move || {
            let (Some(stack_box), Some(win)) = (stack_weak.upgrade(), win_weak.upgrade()) else {
                *tick_slot.borrow_mut() = None;
                return glib::ControlFlow::Break;
            };
            let now = Instant::now();
            let elapsed_ms =
                i64::try_from(now.duration_since(last_tick_ref.get()).as_millis()).unwrap_or(250);
            last_tick_ref.set(now);

            if hovered_ref.get() {
                return glib::ControlFlow::Continue;
            }

            let mut expired = Vec::new();
            {
                let mut q = items_ref.borrow_mut();
                for toast in q.iter_mut() {
                    if !toast.sticky_critical {
                        toast.remaining_ms = toast.remaining_ms.saturating_sub(elapsed_ms);
                        if toast.remaining_ms <= 0 {
                            expired.push((toast.db_id, toast.external_id));
                        }
                    }
                }
                if !expired.is_empty() {
                    q.retain(|t| !expired.iter().any(|(_, ext_id)| *ext_id == t.external_id));
                }
            }

            if !expired.is_empty() {
                for (db_id, ext_id) in expired {
                    let _ = tx.send(UiEvent::DismissNotification {
                        db_id,
                        external_id: Some(ext_id),
                        reason: NotificationCloseReason::Expired,
                    });
                }
                if items_ref.borrow().is_empty() {
                    // Clear the slot before unmap/cleanup callbacks and returning Break so
                    // re-entrant callers never observe a dead SourceId.
                    *tick_slot.borrow_mut() = None;
                    hovered_ref.set(false);
                    cards_ref.borrow_mut().clear();
                    clear_box_children(&stack_box);
                    schedule_toast_unmap(
                        win,
                        Rc::clone(&items_ref),
                        Rc::clone(&unmap_seq_ref),
                        Rc::clone(&hovered_ref),
                        tx.clone(),
                        if eph || rm_ref.get() { 0 } else { 120 },
                    );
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

impl Drop for ToastOverlaySurface {
    fn drop(&mut self) {
        self.unmap_seq.set(self.unmap_seq.get().wrapping_add(1));
        if let Some(src) = self.rebuild_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.tick_source.borrow_mut().take() {
            src.remove();
        }
    }
}
