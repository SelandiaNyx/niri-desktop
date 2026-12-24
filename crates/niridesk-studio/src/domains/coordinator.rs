//! Shared `DomainCoordinator` state bus, async task spawner, card deep-jump registry,
//! and smooth scroll/expander helpers for all 11 Studio domains.
//!
//! Safety invariant: async callbacks are guarded by monotonic generation counters;
//! zero GTK main-thread blocking I/O or `Rc` self-reference cycles.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use crate::runtime::{ActiveThemeConfig, StudioRuntime};

type ThemeListener = Box<dyn Fn(&ActiveThemeConfig)>;
type ScopedThemeListeners = Rc<RefCell<Vec<(Option<StudioTab>, ThemeListener)>>>;
type ScopedHydratedCallbacks = Rc<RefCell<Vec<(Option<StudioTab>, Box<dyn FnOnce()>)>>>;
pub type StrHook = Rc<RefCell<Option<Box<dyn Fn(&str)>>>>;
pub type SimpleHook = Rc<RefCell<Option<Box<dyn Fn()>>>>;
pub type LocaleHook = Rc<RefCell<Option<Box<dyn Fn(UiLocale)>>>>;
pub type NavigateCardHook = Rc<RefCell<Option<Box<dyn Fn(StudioTab, &'static str)>>>>;
/// Shared sub-tab switcher returned by [`build_subtab_bar`] / [`build_subtab_workspace`].
pub type SubtabSwitchFn = Rc<dyn Fn(&str)>;

/// Shared coordinator connecting the shell window, `Ctrl+K` jump bar, locale switcher, the `Home`
/// overview, and all 10 domains.
#[derive(Clone)]
pub struct DomainCoordinator {
    cards: Rc<RefCell<HashMap<&'static str, (gtk4::ScrolledWindow, gtk4::Widget)>>>,
    card_owners: Rc<RefCell<HashMap<&'static str, StudioTab>>>,
    /// `card_id -> (sub-tab switcher, sub-tab slug)` for cards that live inside an in-page
    /// segmented sub-tab `gtk4::Stack`. Consulted by `scroll_and_flash_card` so a jump ALWAYS
    /// reveals the owning sub-tab BEFORE computing scroll bounds (a hidden stack child has no
    /// valid allocation, so scrolling first would silently target `y = 0`).
    subtab_routes: Rc<RefCell<HashMap<&'static str, (SubtabSwitchFn, &'static str)>>>,
    flash_seq: Rc<RefCell<HashMap<String, u64>>>,
    theme_listeners: ScopedThemeListeners,
    building_tab: Rc<Cell<Option<StudioTab>>>,
    pub apply_preset_hook: StrHook,
    pub inspect_keybind_hook: StrHook,
    pub locale_switch_hook: LocaleHook,
    pub navigate_card_hook: NavigateCardHook,
    pub open_oobe_hook: SimpleHook,
    pub active_tab: Rc<RefCell<StudioTab>>,
    pub toast_overlay: libadwaita::ToastOverlay,
    active_toasts: Rc<RefCell<Vec<glib::WeakRef<libadwaita::Toast>>>>,
    pub overlay_host: gtk4::Overlay,
    pub editor_dirty: Rc<Cell<bool>>,
    pub active_revert_dialog: Rc<Cell<bool>>,
    pub active_oobe: Rc<Cell<bool>>,
    pub locale: Rc<Cell<UiLocale>>,
    pub reduced_motion: Rc<Cell<bool>>,
    generation: Rc<Cell<u64>>,
    scroll_gen: Rc<Cell<u64>>,
    /// Tracks whether async cold-start hydration has completed (so Home doesn't double-fire
    /// secondary probes once during the initial fast frame and again on hydration rebuild).
    hydrated: Rc<Cell<bool>>,
    hydrated_callbacks: ScopedHydratedCallbacks,
}

impl DomainCoordinator {
    pub fn new(
        toast_overlay: libadwaita::ToastOverlay,
        overlay_host: gtk4::Overlay,
        initial_tab: StudioTab,
    ) -> Self {
        Self {
            cards: Rc::new(RefCell::new(HashMap::new())),
            card_owners: Rc::new(RefCell::new(HashMap::new())),
            subtab_routes: Rc::new(RefCell::new(HashMap::new())),
            flash_seq: Rc::new(RefCell::new(HashMap::new())),
            theme_listeners: Rc::new(RefCell::new(Vec::new())),
            building_tab: Rc::new(Cell::new(None)),
            apply_preset_hook: Rc::new(RefCell::new(None)),
            inspect_keybind_hook: Rc::new(RefCell::new(None)),
            locale_switch_hook: Rc::new(RefCell::new(None)),
            navigate_card_hook: Rc::new(RefCell::new(None)),
            open_oobe_hook: Rc::new(RefCell::new(None)),
            active_tab: Rc::new(RefCell::new(initial_tab)),
            toast_overlay,
            active_toasts: Rc::new(RefCell::new(Vec::new())),
            overlay_host,
            editor_dirty: Rc::new(Cell::new(false)),
            active_revert_dialog: Rc::new(Cell::new(false)),
            active_oobe: Rc::new(Cell::new(false)),
            locale: Rc::new(Cell::new(UiLocale::default())),
            reduced_motion: Rc::new(Cell::new(false)),
            generation: Rc::new(Cell::new(0)),
            scroll_gen: Rc::new(Cell::new(0)),
            hydrated: Rc::new(Cell::new(false)),
            hydrated_callbacks: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn set_hydrated(&self, hydrated: bool) {
        self.hydrated.set(hydrated);
    }

    pub fn is_hydrated(&self) -> bool {
        self.hydrated.get()
    }

    /// Open the first-run OOBE welcome wizard overlay if installed by the Studio window shell.
    pub fn open_oobe_wizard(&self) {
        if let Some(ref hook) = *self.open_oobe_hook.borrow() {
            hook();
        }
    }

    /// Run `cb` immediately if hydration has already completed; otherwise enqueue it so
    /// `preserve_active` hydration on the same tab (e.g. Home while Ctrl+K is open) still
    /// launches its deferred probes without tearing down focused widgets.
    pub fn on_hydrated_once(&self, cb: impl FnOnce() + 'static) {
        if self.hydrated.get() {
            cb();
        } else {
            self.hydrated_callbacks
                .borrow_mut()
                .push((self.building_tab.get(), Box::new(cb)));
        }
    }

    /// Drain and run all queued post-hydration callbacks (invoked on `preserve_active` hydration).
    pub fn fire_hydrated_callbacks(&self) {
        let pending: Vec<_> = std::mem::take(&mut *self.hydrated_callbacks.borrow_mut());
        for (_, cb) in pending {
            cb();
        }
    }

    /// Tag subsequent card registrations and theme listeners with their owning `StudioTab`
    /// so `preserve_active` hydration can prune detached inactive tabs without leaking closures.
    pub fn set_building_tab(&self, tab: Option<StudioTab>) {
        self.building_tab.set(tab);
    }

    /// Drop card anchors, sub-tab routes, and theme listeners registered while building `tab`.
    pub fn prune_tab(&self, tab: StudioTab) {
        let removed_cards: Vec<&'static str> = self
            .card_owners
            .borrow()
            .iter()
            .filter_map(|(id, owner)| (*owner == tab).then_some(*id))
            .collect();
        if !removed_cards.is_empty() {
            let mut owners = self.card_owners.borrow_mut();
            let mut cards = self.cards.borrow_mut();
            let mut routes = self.subtab_routes.borrow_mut();
            for id in removed_cards {
                owners.remove(id);
                cards.remove(id);
                routes.remove(id);
            }
        }
        self.theme_listeners
            .borrow_mut()
            .retain(|(owner, _)| *owner != Some(tab));
        self.hydrated_callbacks
            .borrow_mut()
            .retain(|(owner, _)| *owner != Some(tab));
    }

    pub fn set_locale(&self, locale: UiLocale) {
        self.locale.set(locale);
    }

    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.set(reduced);
    }

    /// Synchronize an in-page sub-tab `gtk4::Stack`'s transition mode with `reduced_motion`
    /// both immediately and whenever the live theme changes.
    pub fn bind_stack_motion(&self, stack: &gtk4::Stack) {
        let apply = |st: &gtk4::Stack, reduced: bool| {
            st.set_transition_type(if reduced {
                gtk4::StackTransitionType::None
            } else {
                gtk4::StackTransitionType::Crossfade
            });
            st.set_transition_duration(if reduced { 0 } else { 110 });
        };
        apply(stack, self.reduced_motion.get());
        let st_weak = stack.downgrade();
        self.on_theme_changed(move |cfg| {
            if let Some(st) = st_weak.upgrade() {
                apply(&st, cfg.reduced_motion);
            }
        });
    }

    pub fn present_toast(&self, toast: libadwaita::Toast) {
        let mut active = self.active_toasts.borrow_mut();
        active.retain(|w| w.upgrade().is_some());
        active.push(toast.downgrade());
        drop(active);
        self.toast_overlay.add_toast(toast);
        crate::i18n_helpers::localize_gtk_stock_chrome(
            self.toast_overlay.upcast_ref::<gtk4::Widget>(),
            self.locale.get(),
        );
    }

    pub fn toast(&self, msg: &str) {
        let toast = libadwaita::Toast::builder()
            .title(msg)
            .timeout(3)
            .build();
        self.present_toast(toast);
    }

    /// Dismiss all active toasts using Libadwaita 1.0+ `Toast::dismiss()` (compatible with
    /// Libadwaita 1.5 without requiring `adw_toast_overlay_dismiss_all` from 1.7+).
    pub fn dismiss_all_toasts(&self) {
        let toasts: Vec<libadwaita::Toast> = self
            .active_toasts
            .borrow_mut()
            .drain(..)
            .filter_map(|w| w.upgrade())
            .collect();
        for toast in toasts {
            toast.dismiss();
        }
    }

    pub fn clear_for_rebuild(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.scroll_gen.set(self.scroll_gen.get().wrapping_add(1));
        self.cards.borrow_mut().clear();
        self.card_owners.borrow_mut().clear();
        self.subtab_routes.borrow_mut().clear();
        self.flash_seq.borrow_mut().clear();
        self.theme_listeners.borrow_mut().clear();
        self.hydrated_callbacks.borrow_mut().clear();
        self.building_tab.set(None);
        *self.apply_preset_hook.borrow_mut() = None;
        *self.inspect_keybind_hook.borrow_mut() = None;
        self.editor_dirty.set(false);
    }

    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    /// Run a background future on the main loop only if the UI generation has not changed
    /// (no locale/window rebuild occurred) and the coordinator's overlay host is still alive.
    pub fn spawn_scoped<T, Fut, F>(&self, runtime: &StudioRuntime, fut: Fut, on_done: F)
    where
        T: Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
        F: FnOnce(T) + 'static,
    {
        let gen_ref = Rc::clone(&self.generation);
        let expected_gen = gen_ref.get();
        let host_weak = self.overlay_host.downgrade();
        runtime.spawn_on_main(fut, move |val| {
            if gen_ref.get() == expected_gen && host_weak.upgrade().is_some() {
                on_done(val);
            }
        });
    }

    pub fn register_card(
        &self,
        card_id: &'static str,
        scroller: &gtk4::ScrolledWindow,
        card: &impl IsA<gtk4::Widget>,
    ) {
        self.cards.borrow_mut().insert(
            card_id,
            (scroller.clone(), card.upcast_ref::<gtk4::Widget>().clone()),
        );
        if let Some(tab) = self.building_tab.get() {
            self.card_owners.borrow_mut().insert(card_id, tab);
        }
    }

    /// Register `card` (scrolled by `scroller`) that lives inside the sub-tab `subtab_slug` of an
    /// in-page segmented workspace. `Ctrl+K` / `navigate_to` jumps first call
    /// `subtab_switch(subtab_slug)` and only THEN scroll + flash the card.
    pub fn register_card_in_subtab(
        &self,
        card_id: &'static str,
        subtab_switch: &SubtabSwitchFn,
        subtab_slug: &'static str,
        scroller: &gtk4::ScrolledWindow,
        card: &impl IsA<gtk4::Widget>,
    ) {
        self.register_card(card_id, scroller, card);
        self.subtab_routes
            .borrow_mut()
            .insert(card_id, (Rc::clone(subtab_switch), subtab_slug));
    }

    /// Register `card` inside the same `ScrolledWindow` and sub-tab route as an
    /// already-registered `sibling_card_id` without altering the parent domain router.
    pub fn register_card_alongside(
        &self,
        card_id: &'static str,
        sibling_card_id: &str,
        card: &impl IsA<gtk4::Widget>,
    ) {
        let scroller = self
            .cards
            .borrow()
            .get(sibling_card_id)
            .map(|(sc, _)| sc.clone());
        let Some(scroller) = scroller else {
            return;
        };
        let route = self
            .subtab_routes
            .borrow()
            .get(sibling_card_id)
            .map(|(sw, slug)| (Rc::clone(sw), *slug));
        if let Some((ref switch_fn, slug)) = route {
            self.register_card_in_subtab(card_id, switch_fn, slug, &scroller, card);
        } else {
            self.register_card(card_id, &scroller, card);
        }
    }

    /// Whether `card_id` is currently registered (used by self-tests and jump-catalog audits).
    pub fn has_card(&self, card_id: &str) -> bool {
        self.cards.borrow().contains_key(card_id)
    }

    /// Return all registered card anchor IDs in sorted deterministic order.
    pub fn registered_card_ids(&self) -> Vec<&'static str> {
        let mut ids: Vec<&'static str> = self.cards.borrow().keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// Verify that the widget registered for `card_id` is `ancestor` or a descendant of it.
    pub fn card_belongs_to_ancestor(
        &self,
        card_id: &str,
        ancestor: &impl IsA<gtk4::Widget>,
    ) -> bool {
        let target = ancestor.upcast_ref::<gtk4::Widget>();
        let Some((_, card)) = self.cards.borrow().get(card_id).cloned() else {
            return false;
        };
        let mut cur = Some(card);
        while let Some(widget) = cur {
            if widget == *target {
                return true;
            }
            cur = widget.parent();
        }
        false
    }

    pub fn on_theme_changed(&self, listener: impl Fn(&ActiveThemeConfig) + 'static) {
        self.theme_listeners
            .borrow_mut()
            .push((self.building_tab.get(), Box::new(listener)));
    }

    pub fn notify_theme_changed(&self, cfg: &ActiveThemeConfig) {
        for (_, cb) in self.theme_listeners.borrow().iter() {
            cb(cfg);
        }
    }

    pub fn request_locale_switch(&self, locale: UiLocale) {
        let cb_opt = self.locale_switch_hook.borrow();
        if let Some(ref cb) = *cb_opt {
            cb(locale);
        }
    }

    pub fn navigate_to(&self, tab: StudioTab, card_id: &'static str) {
        let cb_opt = self.navigate_card_hook.borrow();
        if let Some(ref cb) = *cb_opt {
            cb(tab, card_id);
        }
    }

    /// Reveal the owning in-page sub-tab for `card_id` without adding a transient `.jump-flash`
    /// highlight (used by `--render-screenshots` for pixel-clean sub-tab capture).
    pub fn reveal_card_subtab_silent(&self, card_id: &str) {
        let route = self
            .subtab_routes
            .borrow()
            .get(card_id)
            .map(|(sw, slug)| (Rc::clone(sw), *slug));
        if let Some((switch_fn, slug)) = route {
            switch_fn(slug);
        }
    }

    /// Scroll `card_id`'s parent `ScrolledWindow` to bring `card_id` into focus and flash its border.
    ///
    /// Unwraps GTK4's internal `GtkViewport` before calling `compute_bounds` so coordinates are
    /// always content-relative (never shifted by `-vadj.value()`), and executes multi-pass
    /// settled scrolling (`idle` -> `90ms` -> `220ms`) with generation cancellation so outer-tab
    /// and inner-subtab switches always land cleanly on the target card.
    pub fn scroll_and_flash_card(&self, card_id: &str) {
        // Reveal the owning in-page sub-tab first. The switcher is cloned out of the registry
        // BEFORE invocation so a switcher that (re)registers routes can never hit a `RefCell`
        // double-borrow panic.
        let route = self
            .subtab_routes
            .borrow()
            .get(card_id)
            .map(|(sw, slug)| (Rc::clone(sw), *slug));
        if let Some((switch_fn, slug)) = route {
            switch_fn(slug);
        }

        let entry = self.cards.borrow().get(card_id).cloned();
        let Some((scroller, card)) = entry else {
            let loc = self.locale.get();
            self.toast(tr(
                loc,
                "当前设备未检测到对应硬件，该模块已自动隐藏",
                "Hardware not detected on this machine; section hidden.",
            ));
            return;
        };

        // Expand any enclosing progressive-disclosure `GtkExpander` BEFORE visibility checks so
        // `Ctrl+K` jumps targeting folded sections reveal cleanly instead of firing false-positive
        // "hardware not detected" toasts.
        expand_ancestor_expanders(&card, scroller.upcast_ref());

        if !is_card_visible_within_scroller(&card, &scroller) {
            let loc = self.locale.get();
            self.toast(tr(
                loc,
                "当前设备未检测到对应硬件，该模块已自动隐藏",
                "Hardware not detected on this machine; section hidden.",
            ));
            return;
        }

        let flash_target = if !card.has_css_class("nd-domain-card")
            && !card.has_css_class("nd-autofix-banner")
            && let Some(first) = card.first_child()
            && first.has_css_class("nd-domain-card")
        {
            first
        } else {
            card.clone()
        };
        flash_target.add_css_class("jump-flash");
        let seq_key = card_id.to_string();
        let next_seq = {
            let mut map = self.flash_seq.borrow_mut();
            let val = map.get(&seq_key).copied().unwrap_or(0).wrapping_add(1);
            map.insert(seq_key.clone(), val);
            val
        };

        let next_scroll_gen = self.scroll_gen.get().wrapping_add(1);
        self.scroll_gen.set(next_scroll_gen);
        let expected_coord_gen = self.generation.get();

        // Multi-pass settled scroll: outer stack (120ms) + inner sub-tab stack (110ms) + async
        // layout adjustments settle across idle -> 90ms -> 220ms; newer jumps cancel older ones.
        let schedule_scroll_pass = |scroller_src: &gtk4::ScrolledWindow, card_src: &gtk4::Widget| {
            let sc_weak = scroller_src.downgrade();
            let card_weak = card_src.downgrade();
            let sgen_ref = Rc::clone(&self.scroll_gen);
            let cgen_ref = Rc::clone(&self.generation);
            move || {
                if sgen_ref.get() != next_scroll_gen || cgen_ref.get() != expected_coord_gen {
                    return;
                }
                if let (Some(sc), Some(c)) = (sc_weak.upgrade(), card_weak.upgrade()) {
                    scroll_card_into_view_once(&sc, &c);
                }
            }
        };

        glib::idle_add_local_once(schedule_scroll_pass(&scroller, &card));
        glib::timeout_add_local_once(
            Duration::from_millis(90),
            schedule_scroll_pass(&scroller, &card),
        );
        glib::timeout_add_local_once(
            Duration::from_millis(220),
            schedule_scroll_pass(&scroller, &card),
        );

        let seq_map = Rc::clone(&self.flash_seq);
        let coord_gen_ref = Rc::clone(&self.generation);
        let flash_weak = flash_target.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(1400), move || {
            if coord_gen_ref.get() == expected_coord_gen
                && seq_map.borrow().get(&seq_key).copied() == Some(next_seq)
                && let Some(target) = flash_weak.upgrade()
            {
                target.remove_css_class("jump-flash");
            }
        });
    }
}

/// Unwrap GTK4's implicit `GtkViewport` wrapper so `compute_bounds` returns layout coordinates
/// relative to the scrollable content root (invariant to current scroll adjustment values).
pub(super) fn resolve_scroll_content_root(scroller: &gtk4::ScrolledWindow) -> Option<gtk4::Widget> {
    let child = scroller.child()?;
    if let Ok(vp) = child.clone().downcast::<gtk4::Viewport>() {
        vp.child().or(Some(child))
    } else {
        Some(child)
    }
}

pub(super) fn compute_settled_scroll_y(card_y: f64, upper: f64, page_size: f64) -> f64 {
    let max_y = (upper - page_size).max(0.0);
    (card_y - 16.0).clamp(0.0, max_y)
}

pub(super) fn compute_centered_pill_x(pill_left: f64, pill_w: f64, upper: f64, page_size: f64) -> f64 {
    if page_size <= 0.0 || upper <= page_size {
        return 0.0;
    }
    let max_x = (upper - page_size).max(0.0);
    if pill_w >= page_size {
        pill_left.clamp(0.0, max_x)
    } else {
        (pill_left + pill_w * 0.5 - page_size * 0.5).clamp(0.0, max_x)
    }
}

/// Walk up from `widget` to `stop_at`, expanding every ancestor `gtk4::Revealer`
/// (from [`build_disclosure`]) and legacy `gtk4::Expander` so deep-jumped cards inside
/// folded progressive-disclosure sections become visible before scrolling.
fn expand_ancestor_expanders(widget: &gtk4::Widget, stop_at: &gtk4::Widget) {
    let mut cur = widget.parent();
    while let Some(w) = cur {
        if let Some(rev) = w.downcast_ref::<gtk4::Revealer>()
            && !rev.reveals_child()
        {
            rev.set_reveal_child(true);
        } else if let Some(exp) = w.downcast_ref::<gtk4::Expander>()
            && !exp.is_expanded()
        {
            exp.set_expanded(true);
        }
        if w == *stop_at {
            break;
        }
        cur = w.parent();
    }
}

/// Check widget `:visible` flags along the parent chain up to `scroller` (`gtk_widget_get_visible`)
/// rather than `gtk_widget_is_visible`, which returns `false` whenever the top-level window is
/// unmapped (such as during `--self-test` or cold-start before `present()`).
pub(super) fn is_card_visible_within_scroller(card: &gtk4::Widget, scroller: &gtk4::ScrolledWindow) -> bool {
    let scroller_w = scroller.upcast_ref::<gtk4::Widget>();
    let mut cur = Some(card.clone());
    while let Some(w) = cur {
        if !w.get_visible() {
            return false;
        }
        if w == *scroller_w {
            return true;
        }
        cur = w.parent();
    }
    card.get_visible()
}

fn scroll_card_into_view_once(scroller: &gtk4::ScrolledWindow, card: &gtk4::Widget) -> bool {
    if !is_card_visible_within_scroller(card, scroller) {
        return false;
    }
    let Some(content_root) = resolve_scroll_content_root(scroller) else {
        return false;
    };
    let Some(bounds) = card.compute_bounds(&content_root) else {
        return false;
    };
    let vadj = scroller.vadjustment();
    let upper = vadj.upper();
    let page_size = vadj.page_size();
    if bounds.height() <= 0.0 && bounds.y() == 0.0 && upper <= page_size {
        return false;
    }
    let target_y = compute_settled_scroll_y(f64::from(bounds.y()), upper, page_size);
    vadj.set_value(target_y);
    true
}

pub(super) fn scroll_pill_horizontally_into_view(
    scroller: &gtk4::ScrolledWindow,
    pill: &gtk4::Widget,
    bar_root: &gtk4::Widget,
) {
    let hadj = scroller.hadjustment();
    let page_size = hadj.page_size();
    let upper = hadj.upper();
    if page_size <= 0.0 || upper <= page_size {
        return;
    }
    let Some(bounds) = pill.compute_bounds(bar_root) else {
        return;
    };
    let pill_w = f64::from(bounds.width());
    if pill_w <= 0.0 {
        return;
    }
    let target_x = compute_centered_pill_x(f64::from(bounds.x()), pill_w, upper, page_size);
    hadj.set_value(target_x);
}

