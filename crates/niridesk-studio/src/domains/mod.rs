//! Shared domain UI primitives, scroll-and-flash card anchor registry, and cross-domain hooks
//! across the `Home` overview dashboard and all 10 complete NiriDesk Studio domains.
//!
//! - **Owns**: `DomainCoordinator` (card anchor registry, sub-tab-aware `Ctrl+K` jump routing,
//!   theme listeners, generation-scoped async callbacks), shared card/hero/pill builders, the
//!   reusable segmented in-page sub-tab workspace (`build_subtab_bar` / `build_subtab_workspace`),
//!   and the desktop-app icon index.
//! - **Does NOT own**: any domain's business logic (each lives in its own `domains/<name>.rs`) or
//!   any system write path (always delegated to `niridesk-sys`).
//! - **Fault isolation**: every registry is cleared atomically in `clear_for_rebuild()` so a stale
//!   sub-tab switcher or card anchor from a previous locale/hydration rebuild can never be invoked.

pub mod appearance;
pub mod audio_capture;
pub mod configs_audit;
pub mod display_input;
pub mod home_dashboard;
pub mod network_remote;
pub mod notifications_keybinds;
pub mod packages_security;
pub mod performance_gaming;
pub mod storage_services;
pub mod wallpapers;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{DesktopAppEntry, ProcessEntry};

use crate::runtime::{ActiveThemeConfig, StudioRuntime};

type ThemeListener = Box<dyn Fn(&ActiveThemeConfig)>;
type ScopedThemeListeners = Rc<RefCell<Vec<(Option<StudioTab>, ThemeListener)>>>;
type ScopedHydratedCallbacks = Rc<RefCell<Vec<(Option<StudioTab>, Box<dyn FnOnce()>)>>>;
pub type StrHook = Rc<RefCell<Option<Box<dyn Fn(&str)>>>>;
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
    pub active_tab: Rc<RefCell<StudioTab>>,
    pub toast_overlay: libadwaita::ToastOverlay,
    active_toasts: Rc<RefCell<Vec<glib::WeakRef<libadwaita::Toast>>>>,
    pub overlay_host: gtk4::Overlay,
    pub editor_dirty: Rc<Cell<bool>>,
    pub active_revert_dialog: Rc<Cell<bool>>,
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
            active_tab: Rc::new(RefCell::new(initial_tab)),
            toast_overlay,
            active_toasts: Rc::new(RefCell::new(Vec::new())),
            overlay_host,
            editor_dirty: Rc::new(Cell::new(false)),
            active_revert_dialog: Rc::new(Cell::new(false)),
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
fn resolve_scroll_content_root(scroller: &gtk4::ScrolledWindow) -> Option<gtk4::Widget> {
    let child = scroller.child()?;
    if let Ok(vp) = child.clone().downcast::<gtk4::Viewport>() {
        vp.child().or(Some(child))
    } else {
        Some(child)
    }
}

fn compute_settled_scroll_y(card_y: f64, upper: f64, page_size: f64) -> f64 {
    let max_y = (upper - page_size).max(0.0);
    (card_y - 16.0).clamp(0.0, max_y)
}

fn compute_centered_pill_x(pill_left: f64, pill_w: f64, upper: f64, page_size: f64) -> f64 {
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
fn is_card_visible_within_scroller(card: &gtk4::Widget, scroller: &gtk4::ScrolledWindow) -> bool {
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

fn scroll_pill_horizontally_into_view(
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

/// Visual tone for domain status pill badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKind {
    Neutral,
    Accent,
    Ok,
    Warn,
    Err,
}

/// Atomically replace sibling `nd-badge-*` semantic classes and update badge text.
pub fn set_badge_state(lbl: &gtk4::Label, kind: BadgeKind, text: &str) {
    for cls in [
        "nd-badge-accent",
        "nd-badge-ok",
        "nd-badge-warn",
        "nd-badge-err",
    ] {
        lbl.remove_css_class(cls);
    }
    lbl.add_css_class("nd-badge");
    match kind {
        BadgeKind::Neutral => {}
        BadgeKind::Accent => lbl.add_css_class("nd-badge-accent"),
        BadgeKind::Ok => lbl.add_css_class("nd-badge-ok"),
        BadgeKind::Warn => lbl.add_css_class("nd-badge-warn"),
        BadgeKind::Err => lbl.add_css_class("nd-badge-err"),
    }
    lbl.set_text(text);
}

/// Present a positive/non-destructive confirmation dialog (`ResponseAppearance::Suggested`)
/// using `libadwaita::AlertDialog` — reserved for safe optimizations and hardware rule installs,
/// keeping red destructive buttons strictly for deletions or risky resets.
pub fn confirm_action(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    present_confirm_dialog(
        parent,
        heading,
        body,
        accept_label,
        libadwaita::ResponseAppearance::Suggested,
        on_confirm,
    );
}

/// Present a destructive confirmation dialog using `libadwaita::AlertDialog`.
pub fn confirm_destructive(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    present_confirm_dialog(
        parent,
        heading,
        body,
        accept_label,
        libadwaita::ResponseAppearance::Destructive,
        on_confirm,
    );
}

fn present_confirm_dialog(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    appearance: libadwaita::ResponseAppearance,
    on_confirm: impl FnOnce() + 'static,
) {
    let cancel_label = if niridesk_design::contains_cjk(accept_label)
        || niridesk_design::contains_cjk(heading)
    {
        "取消"
    } else {
        "Cancel"
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", cancel_label);
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", appearance);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_cb = RefCell::new(Some(on_confirm));
    let win_parent = parent.and_then(|w| w.root().and_then(|r| r.downcast::<gtk4::Window>().ok()));
    dialog.choose(
        win_parent.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |resp| {
            if resp == "confirm"
                && let Some(cb) = confirm_cb.borrow_mut().take()
            {
                cb();
            }
        },
    );
}

/// Set pointer cursor via GTK4 widget API (never forbidden CSS `cursor:`).
pub fn set_pointer(widget: &impl IsA<gtk4::Widget>) {
    widget.set_cursor_from_name(Some("pointer"));
}

/// Create a `gtk4::Image` guaranteed to resolve in the active `GtkIconTheme` (zero missing-glyph boxes).
pub fn safe_icon(preferred: Option<&str>, fallback: &str) -> gtk4::Image {
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        if let Some(p) = preferred
            && !p.is_empty()
            && theme.has_icon(p)
        {
            return gtk4::Image::from_icon_name(p);
        }
        if theme.has_icon(fallback) {
            return gtk4::Image::from_icon_name(fallback);
        }
    }
    gtk4::Image::from_icon_name("emblem-system-symbolic")
}

/// Create a crisp pixel-sized `gtk4::Image` supporting BOTH absolute icon file paths
/// (e.g. `/usr/share/pixmaps/*.png`, Steam/WeChat/Chrome assets) AND `GtkIconTheme` icon names
/// (exact, lowercase, or extension-stripped), with guaranteed clean fallback.
pub fn app_icon_widget(preferred: Option<&str>, fallback: &str, pixel_size: i32) -> gtk4::Image {
    let size = pixel_size.clamp(16, 64);
    let img = (|| -> Option<gtk4::Image> {
        let raw = preferred?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.contains('/') {
            let path = Path::new(raw);
            if path.is_file() {
                return Some(gtk4::Image::from_file(path));
            }
        }
        let display = gdk4::Display::default()?;
        let theme = gtk4::IconTheme::for_display(&display);
        if theme.has_icon(raw) {
            return Some(gtk4::Image::from_icon_name(raw));
        }
        let lower = raw.to_ascii_lowercase();
        if lower != raw && theme.has_icon(&lower) {
            return Some(gtk4::Image::from_icon_name(&lower));
        }
        for ext in [".png", ".svg", ".xpm", ".ico", ".webp"] {
            if let Some(stem) = raw.strip_suffix(ext) {
                if theme.has_icon(stem) {
                    return Some(gtk4::Image::from_icon_name(stem));
                }
                let stem_lower = stem.to_ascii_lowercase();
                if theme.has_icon(&stem_lower) {
                    return Some(gtk4::Image::from_icon_name(&stem_lower));
                }
            }
        }
        None
    })()
    .unwrap_or_else(|| safe_icon(None, fallback));
    img.set_pixel_size(size);
    img.set_valign(gtk4::Align::Center);
    img
}

/// Score a multi-token search query against primary (title/name/ID) and secondary
/// (description/command/keywords) fields. Returns `None` if any whitespace-separated token
/// fails to match, or `Some(score)` ranked higher for exact / prefix / primary matches.
pub fn score_search_match(
    query: &str,
    primary_fields: &[&str],
    secondary_fields: &[&str],
) -> Option<u32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let primary_lower: Vec<String> = primary_fields
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();
    let secondary_lower: Vec<String> = secondary_fields
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();

    let mut total: u32 = 0;
    for tok in trimmed.split_whitespace() {
        let tok_l = tok.to_lowercase();
        let mut best: u32 = 0;

        for field in &primary_lower {
            if *field == tok_l {
                best = best.max(120);
            } else if field.starts_with(&tok_l) {
                best = best.max(85);
            } else if contains_at_token_boundary(field, &tok_l) {
                best = best.max(65);
            } else if field.contains(&tok_l) {
                best = best.max(45);
            }
        }
        if best == 0 {
            for field in &secondary_lower {
                if *field == tok_l {
                    best = best.max(35);
                } else if contains_at_token_boundary(field, &tok_l) {
                    best = best.max(25);
                } else if field.contains(&tok_l) {
                    best = best.max(15);
                }
            }
        }
        if best == 0 {
            return None;
        }
        total = total.saturating_add(best);
    }
    Some(total)
}

fn contains_at_token_boundary(haystack: &str, needle: &str) -> bool {
    for (idx, _) in haystack.match_indices(needle) {
        if idx == 0 {
            return true;
        }
        if let Some(prev) = haystack[..idx].chars().next_back()
            && matches!(prev, ' ' | '-' | '_' | '.' | '/' | ':' | '(' | '[')
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
struct IndexedAppMeta {
    prio: u8,
    desktop_id: String,
    icon: Option<String>,
    name_en: String,
    name_zh: Option<String>,
}

/// Fast O(1) priority-ranked lookup index mapping running processes and Arch packages
/// to their installed `.desktop` application icons and localized display names.
///
/// Enforces strict isolation for container/wrapper `.desktop` entries (e.g. Waydroid Android
/// sub-apps `waydroid.<pkg>.desktop` or `portable`/`gpu-run` wrappers) so sub-apps never
/// hijack the host runtime (`waydroid`) or native host apps (`google-chrome`).
#[derive(Debug, Clone, Default)]
pub struct DesktopAppIndex {
    by_key: HashMap<String, IndexedAppMeta>,
}

impl DesktopAppIndex {
    pub fn from_apps(apps: &[DesktopAppEntry]) -> Self {
        let mut by_key: HashMap<String, IndexedAppMeta> = HashMap::with_capacity(apps.len() * 4);

        let mut insert_key = |key: String,
                              prio: u8,
                              desktop_id: &str,
                              val: &(Option<String>, String, Option<String>)| {
            if key.is_empty() {
                return;
            }
            by_key
                .entry(key)
                .and_modify(|existing| {
                    let better_prio = prio > existing.prio;
                    let same_prio_gains_icon =
                        prio == existing.prio && existing.icon.is_none() && val.0.is_some();
                    if better_prio || same_prio_gains_icon {
                        *existing = IndexedAppMeta {
                            prio,
                            desktop_id: desktop_id.to_string(),
                            icon: val.0.clone(),
                            name_en: val.1.clone(),
                            name_zh: val.2.clone(),
                        };
                    }
                })
                .or_insert_with(|| IndexedAppMeta {
                    prio,
                    desktop_id: desktop_id.to_string(),
                    icon: val.0.clone(),
                    name_en: val.1.clone(),
                    name_zh: val.2.clone(),
                });
        };

        for app in apps {
            let val = (app.icon.clone(), app.name_en.clone(), app.name_zh.clone());
            let did = app.desktop_id.as_str();
            let stem = did
                .strip_suffix(".desktop")
                .unwrap_or(did)
                .to_ascii_lowercase();

            // Waydroid-exported Android sub-apps (`Exec=waydroid app launch <android.pkg>` or
            // `desktop_id` = `waydroid.<pkg>.desktop`) must ONLY index their own desktop_id
            // and exact Android package ID — never hijack `"waydroid"` or host app names like `"chrome"`.
            if let Some(android_pkg) = extract_waydroid_subapp_package(app, &stem) {
                insert_key(stem, 90, did, &val);
                if !android_pkg.is_empty() {
                    insert_key(android_pkg, 95, did, &val);
                }
                continue;
            }

            // 1. Exact desktop_id stem (highest precedence, e.g. `waydroid`, `google-chrome`, `alacritty`)
            insert_key(stem.clone(), 100, did, &val);

            // 2. StartupWMClass (non-generic)
            if let Some(ref wm) = app.startup_wm_class {
                let wm_l = wm.trim().to_ascii_lowercase();
                if !wm_l.is_empty() && !is_generic_app_token(&wm_l) {
                    insert_key(wm_l, 85, did, &val);
                }
            }

            // 3. Primary executable basename (skips wrappers like `env`, `gpu-run`, `portable`, `sh`)
            if let Some((bin, is_subcommand)) = extract_desktop_exec_binary(&app.exec_argv) {
                let prio = if bin == stem {
                    95
                } else if is_subcommand {
                    45
                } else {
                    80
                };
                insert_key(bin.clone(), prio, did, &val);
                if let Some(stripped) = strip_common_bin_suffix(&bin)
                    && !is_generic_app_token(stripped)
                {
                    insert_key(stripped.to_string(), prio.saturating_sub(5), did, &val);
                }
            }

            // 4. Reverse-DNS last segment (e.g. `org.gnome.Nautilus` -> `nautilus`, skipping generic `desktop`/`app`)
            if let Some(last_seg) = stem.rsplit('.').next()
                && last_seg != stem
                && last_seg.len() >= 2
                && !is_generic_app_token(last_seg)
            {
                insert_key(last_seg.to_string(), 70, did, &val);
            }

            // 5. Single-word English name (lowest precedence, skipping generic words)
            let lower_en = app.name_en.trim().to_ascii_lowercase();
            if !lower_en.is_empty()
                && !lower_en.contains(' ')
                && !is_generic_app_token(&lower_en)
            {
                insert_key(lower_en, 60, did, &val);
            }
        }
        Self { by_key }
    }

    fn resolve_meta_for_process(&self, proc: &ProcessEntry) -> Option<&IndexedAppMeta> {
        let mut candidates: Vec<String> = Vec::with_capacity(8);
        let cmd_tokens: Vec<String> = proc
            .cmdline
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();
        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc.cmdline.to_ascii_lowercase();

        // 1. Explicit `--desktop_file_hint=<id>` (e.g. Waydroid graphics composer)
        for tok in &cmd_tokens {
            if let Some(hint) = tok.strip_prefix("--desktop_file_hint=") {
                let stem = hint
                    .trim()
                    .strip_suffix(".desktop")
                    .unwrap_or(hint.trim())
                    .to_ascii_lowercase();
                if !stem.is_empty() {
                    candidates.push(stem);
                }
            }
        }

        // 2. Direct Android package process name inside Waydroid (e.g. `com.bilibili.azurlane`)
        if let Some(first_tok) = cmd_tokens.first() {
            let t = first_tok.trim().to_ascii_lowercase();
            if t.contains('.') && !t.contains('/') {
                candidates.push(t);
            }
        }

        // 3. Primary executable (and launched script basename for interpreters like `python3 /usr/bin/waydroid`)
        let mut primary_bin: Option<String> = None;
        if let Some((bin, script_opt)) = extract_process_exec_and_script(&cmd_tokens) {
            if let Some(script) = script_opt {
                candidates.push(script);
            }
            primary_bin = Some(bin.clone());
            if !is_interpreter_or_shell(&bin) {
                candidates.push(bin.clone());
                if let Some(stripped) = strip_common_bin_suffix(&bin) {
                    candidates.push(stripped.to_string());
                }
            }
        }

        // 4. Process `comm` (kernel `/proc/<pid>/comm`)
        if !comm_lower.is_empty() && !is_interpreter_or_shell(&comm_lower) {
            candidates.push(comm_lower.clone());
            if let Some(stripped) = strip_common_bin_suffix(&comm_lower) {
                candidates.push(stripped.to_string());
            }
        }

        // 5. Well-known multi-process / container path heuristics — strictly skipped for shells
        //    and generic CLI tools (so `rg waydroid` or `nvim chrome.conf` is never mislabeled!)
        let is_cli_util = is_cli_or_shell_utility(&comm_lower)
            || primary_bin
                .as_deref()
                .is_some_and(is_cli_or_shell_utility);
        if !is_cli_util {
            let first_exec_lower = cmd_tokens
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            for (needle, alias) in [
                ("/opt/google/chrome/", "google-chrome"),
                ("/opt/antigravity/", "antigravity"),
                ("antigravity", "antigravity"),
                ("zed-editor", "zed"),
                ("zeditor", "zed"),
                ("steamwebhelper", "steam"),
                ("steamapps", "steam"),
                ("vendor.waydroid", "waydroid"),
                ("service.waydroid", "waydroid"),
                ("/usr/bin/waydroid", "waydroid"),
                ("/var/lib/waydroid", "waydroid"),
                ("waydroid0", "waydroid"),
                ("wechat", "wechat"),
                ("linuxqq", "qq"),
                ("discord", "discord"),
                ("obs-studio", "com.obsproject.studio"),
                ("lutris", "net.lutris.lutris"),
                ("fcitx5", "fcitx5"),
            ] {
                if first_exec_lower.contains(needle)
                    || comm_lower.contains(needle)
                    || cmd_lower.contains(needle)
                {
                    candidates.push(alias.to_string());
                }
            }
        }

        for key in &candidates {
            if let Some(meta) = self.by_key.get(key) {
                return Some(meta);
            }
        }
        None
    }

    /// Resolve the matched `.desktop` ID for a running `/proc` process entry (used for live CPU re-pinning).
    pub fn resolve_desktop_id_for_process(&self, proc: &ProcessEntry) -> Option<&str> {
        self.resolve_meta_for_process(proc)
            .map(|m| m.desktop_id.as_str())
    }

    /// Resolve structured application identity (`app_key`, localized `display_name`, `icon`,
    /// and whether a real `.desktop` entry matched) for Windows-style grouped process trees.
    pub fn resolve_process_app_identity(
        &self,
        proc: &ProcessEntry,
        locale: UiLocale,
    ) -> Option<niridesk_sys::ProcessAppIdentity> {
        if let Some(meta) = self.resolve_meta_for_process(proc) {
            let display_name = if locale.is_zh() {
                meta.name_zh
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(meta.name_en.as_str())
                    .to_string()
            } else {
                meta.name_en.clone()
            };
            let app_key = meta
                .desktop_id
                .trim()
                .trim_end_matches(".desktop")
                .to_ascii_lowercase();
            return Some(niridesk_sys::ProcessAppIdentity {
                app_key,
                display_name,
                icon: meta.icon.clone(),
                is_desktop_app: true,
            });
        }

        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc.cmdline.to_ascii_lowercase();
        semantic_process_icon(&comm_lower, &cmd_lower).map(|icon| {
            niridesk_sys::ProcessAppIdentity {
                app_key: String::new(),
                display_name: proc.name.clone(),
                icon: Some(icon.to_string()),
                is_desktop_app: false,
            }
        })
    }

    /// Resolve `(icon_spec, friendly_display_name)` for a live `/proc` process entry.
    pub fn resolve_for_process(
        &self,
        proc: &ProcessEntry,
        locale: UiLocale,
    ) -> (Option<String>, Option<String>) {
        if let Some(meta) = self.resolve_meta_for_process(proc) {
            let friendly = if locale.is_zh() {
                meta.name_zh
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(meta.name_en.as_str())
                    .to_string()
            } else {
                meta.name_en.clone()
            };
            return (meta.icon.clone(), Some(friendly));
        }

        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc.cmdline.to_ascii_lowercase();
        let fallback_icon = semantic_process_icon(&comm_lower, &cmd_lower);
        (fallback_icon.map(ToOwned::to_owned), None)
    }

    /// Resolve an icon name/path for an installed Arch Linux package (`pacman`).
    pub fn resolve_icon_for_package(&self, pkg_name: &str) -> String {
        let lower = pkg_name.trim().to_ascii_lowercase();
        let stripped = strip_common_pkg_suffix(&lower);

        for candidate in [lower.as_str(), stripped] {
            if let Some(meta) = self.by_key.get(candidate)
                && let Some(ref icon) = meta.icon
            {
                return icon.clone();
            }
        }

        // Known package -> desktop/icon aliases
        let alias = match lower.as_str() {
            "google-chrome" | "google-chrome-stable" => Some("google-chrome"),
            "antigravity-latest-bin" | "antigravity-cli" => Some("antigravity"),
            "wechat" | "wechat-bin" => Some("wechat"),
            "linuxqq" => Some("qq"),
            "neovim" => Some("nvim"),
            "zed" => Some("zed"),
            "yazi" => Some("yazi"),
            "nautilus" => Some("org.gnome.Nautilus"),
            "alacritty" => Some("Alacritty"),
            "steam" => Some("steam"),
            "lutris" => Some("lutris"),
            "obs-studio" => Some("com.obsproject.Studio"),
            "mpv" => Some("mpv"),
            "firefox" => Some("firefox"),
            "telegram-desktop" => Some("telegram"),
            "discord" => Some("discord"),
            "docker" | "docker-compose" | "docker-buildx" => Some("drive-multidisk-symbolic"),
            "waydroid" => Some("waydroid"),
            "niri" => Some("video-display-symbolic"),
            "btop" | "nvtop" | "htop" | "lazygit" | "fzf" | "fd" | "ripgrep" | "fish" | "bash" => {
                Some("utilities-terminal-symbolic")
            }
            "fcitx5" | "fcitx5-rime" | "fcitx5-gtk" | "fcitx5-qt" | "fcitx5-configtool" => {
                Some("input-keyboard-symbolic")
            }
            "pipewire" | "pipewire-pulse" | "pipewire-alsa" | "wireplumber" => {
                Some("audio-speakers-symbolic")
            }
            "networkmanager" | "doggo" | "curl" | "openssh" => Some("network-wireless-symbolic"),
            "bluez" | "blueman" => Some("bluetooth-symbolic"),
            "rust" | "rust-analyzer" | "rust-src" | "lua-language-server" | "stylua"
            | "tree-sitter-cli" | "git" | "gcc" | "clang" | "nodejs" | "npm" => {
                Some("applications-development-symbolic")
            }
            "greetd" | "polkit" | "gnome-keyring" | "gcr-4" | "ufw" | "restic" | "snapper" => {
                Some("security-high-symbolic")
            }
            _ => None,
        };
        if let Some(a) = alias {
            if let Some(meta) = self.by_key.get(&a.to_ascii_lowercase())
                && let Some(ref icon) = meta.icon
            {
                return icon.clone();
            }
            return a.to_string();
        }

        // Check active GtkIconTheme directly by package name (Papirus ships icons for hundreds of packages)
        if let Some(display) = gdk4::Display::default() {
            let theme = gtk4::IconTheme::for_display(&display);
            if theme.has_icon(&lower) {
                return lower;
            }
            if stripped != lower && theme.has_icon(stripped) {
                return stripped.to_string();
            }
        }

        // Semantic package-category symbolic fallback
        if lower.starts_with("lib") || lower.ends_with("-libs") {
            "application-x-sharedlib-symbolic".to_string()
        } else if lower.contains("font") || lower.starts_with("ttf-") || lower.starts_with("otf-") {
            "font-x-generic-symbolic".to_string()
        } else if lower.starts_with("linux")
            || lower.contains("mesa")
            || lower.contains("vulkan")
            || lower.contains("intel-")
            || lower.contains("amd-")
            || lower.contains("nvidia")
        {
            "computer-symbolic".to_string()
        } else if lower.starts_with("python-")
            || lower.starts_with("perl-")
            || lower.starts_with("rust")
            || lower.contains("-devel")
        {
            "applications-development-symbolic".to_string()
        } else if lower.contains("icon-theme") || lower.contains("cursor") || lower.contains("gtk")
        {
            "preferences-desktop-appearance-symbolic".to_string()
        } else {
            "package-x-generic-symbolic".to_string()
        }
    }
}

fn extract_waydroid_subapp_package(app: &DesktopAppEntry, stem_lower: &str) -> Option<String> {
    if let Some(rest) = stem_lower.strip_prefix("waydroid.")
        && !rest.is_empty()
    {
        return Some(rest.to_string());
    }
    let first_base = app
        .exec_argv
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    if first_base.as_deref() == Some("waydroid")
        && app
            .exec_argv
            .get(1)
            .is_some_and(|a| a.eq_ignore_ascii_case("app"))
    {
        if app
            .exec_argv
            .get(2)
            .is_some_and(|a| a.eq_ignore_ascii_case("launch"))
            && let Some(pkg) = app.exec_argv.get(3)
        {
            return Some(pkg.trim().to_ascii_lowercase());
        }
        return Some(String::new());
    }
    None
}

fn is_generic_app_token(tok: &str) -> bool {
    matches!(
        tok,
        "desktop"
            | "app"
            | "application"
            | "gui"
            | "bin"
            | "client"
            | "server"
            | "helper"
            | "service"
            | "settings"
            | "config"
            | "launcher"
            | "player"
            | "viewer"
            | "editor"
            | "browser"
            | "terminal"
            | "manager"
            | "studio"
            | "plus"
            | "api"
            | "main"
            | "portable"
            | "flatpak"
            | "snap"
            | "python"
            | "python3"
    )
}

fn is_interpreter_or_shell(bin: &str) -> bool {
    matches!(
        bin,
        "sh" | "bash"
            | "fish"
            | "zsh"
            | "dash"
            | "python"
            | "python3"
            | "perl"
            | "ruby"
            | "node"
            | "lua"
            | "env"
    )
}

fn is_cli_or_shell_utility(bin: &str) -> bool {
    is_interpreter_or_shell(bin)
        || matches!(
            bin,
            "rg" | "grep"
                | "egrep"
                | "fgrep"
                | "find"
                | "fd"
                | "cat"
                | "less"
                | "more"
                | "tail"
                | "head"
                | "nvim"
                | "vim"
                | "vi"
                | "git"
                | "cargo"
                | "rustc"
                | "sed"
                | "awk"
                | "ps"
                | "pgrep"
                | "pkill"
                | "kill"
                | "sudo"
                | "doas"
                | "man"
                | "ls"
                | "cp"
                | "mv"
                | "rm"
                | "tar"
                | "curl"
                | "wget"
                | "ssh"
                | "systemctl"
                | "journalctl"
                | "top"
                | "btop"
                | "htop"
                | "nvtop"
                | "bat"
                | "eza"
        )
}

/// Extract `(binary_basename, is_subcommand_variant)` from a `.desktop` `Exec` argv,
/// skipping launcher wrappers (`env`, `gpu-run igpu --`, `portable`, `gamemoderun`, etc.).
fn extract_desktop_exec_binary(argv: &[String]) -> Option<(String, bool)> {
    let mut i = 0;
    while i < argv.len() {
        let t = argv[i].trim();
        if t.is_empty() || t.starts_with('-') || t.contains('=') || t.starts_with('%') {
            i += 1;
            continue;
        }
        let base = Path::new(t)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(t)
            .to_ascii_lowercase();
        if base == "gpu-run" {
            // `gpu-run <mode> -- <real-bin> ...`
            if let Some(sep_pos) = argv[i + 1..].iter().position(|a| a == "--") {
                i = i + 1 + sep_pos + 1;
                continue;
            }
            i += 1;
            continue;
        }
        if matches!(
            base.as_str(),
            "env"
                | "sh"
                | "bash"
                | "fish"
                | "zsh"
                | "setsid"
                | "dbus-run-session"
                | "gamemoderun"
                | "mangohud"
                | "prime-run"
                | "gamescope"
                | "portable"
                | "flatpak"
                | "snap"
                | "firejail"
                | "bwrap"
                | "xdg-open"
                | "wine"
                | "proton"
                | "python"
                | "python3"
                | "perl"
                | "ruby"
                | "node"
                | "java"
        ) {
            i += 1;
            continue;
        }
        let is_subcmd = argv[i + 1..].iter().any(|a| {
            matches!(
                a.as_str(),
                "--base" | "--calc" | "--draw" | "--impress" | "--math" | "--writer"
            )
        });
        return Some((base, is_subcmd));
    }
    None
}

/// Extract `(exec_basename, optional_script_basename)` from a live `/proc/<pid>/cmdline`.
fn extract_process_exec_and_script(argv: &[String]) -> Option<(String, Option<String>)> {
    let mut i = 0;
    while i < argv.len() {
        let t = argv[i].trim();
        if t.is_empty() || t.starts_with('-') || t.contains('=') {
            i += 1;
            continue;
        }
        let base = Path::new(t)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(t)
            .to_ascii_lowercase();
        if matches!(
            base.as_str(),
            "env" | "setsid" | "dbus-run-session" | "gamemoderun"
        ) {
            i += 1;
            continue;
        }
        let script = if matches!(base.as_str(), "python" | "python3" | "perl" | "ruby" | "node") {
            argv[i + 1..].iter().find_map(|arg| {
                let a = arg.trim();
                if a.is_empty() || a.starts_with('-') {
                    return None;
                }
                let sb = Path::new(a)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(a)
                    .to_ascii_lowercase();
                if sb.is_empty() || is_generic_app_token(&sb) {
                    None
                } else {
                    Some(sb)
                }
            })
        } else {
            None
        };
        return Some((base, script));
    }
    None
}

fn strip_common_bin_suffix(name: &str) -> Option<&str> {
    for suffix in ["-stable", "-bin", "-git", "-desktop", "-editor"] {
        if let Some(s) = name.strip_suffix(suffix)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn strip_common_pkg_suffix(name: &str) -> &str {
    for suffix in ["-latest-bin", "-bin", "-git", "-stable", "-desktop"] {
        if let Some(s) = name.strip_suffix(suffix)
            && !s.is_empty()
        {
            return s;
        }
    }
    name
}

fn semantic_process_icon(comm: &str, cmdline: &str) -> Option<&'static str> {
    if comm.starts_with("niridesk-") || cmdline.contains("niridesk-") {
        Some("preferences-system-symbolic")
    } else if comm.contains("chrome") || comm.contains("chromium") {
        Some("google-chrome")
    } else if comm.contains("firefox") {
        Some("firefox")
    } else if comm.contains("niri") || comm.contains("xwayland") {
        Some("video-display-symbolic")
    } else if comm.contains("pipewire") || comm.contains("wireplumber") || comm.contains("pulse") {
        Some("audio-speakers-symbolic")
    } else if comm.contains("fcitx") {
        Some("input-keyboard-symbolic")
    } else if comm.contains("network") || comm.contains("wpa_") || comm.contains("ssh") {
        Some("network-wireless-symbolic")
    } else if comm.contains("bluetooth") {
        Some("bluetooth-symbolic")
    } else if comm.contains("docker") || comm.contains("containerd") {
        Some("drive-multidisk-symbolic")
    } else if matches!(
        comm,
        "fish" | "bash" | "zsh" | "sh" | "yazi" | "btop" | "nvtop" | "lazygit" | "tmux"
    ) || comm.contains("alacritty")
    {
        Some("utilities-terminal-symbolic")
    } else if matches!(
        comm,
        "nvim" | "vim" | "rustc" | "cargo" | "rust-analyzer" | "lua-language-se" | "node"
            | "python" | "python3" | "gcc" | "cc1plus" | "ld" | "mold" | "clangd"
    ) {
        Some("applications-development-symbolic")
    } else if comm.contains("systemd")
        || comm.contains("dbus")
        || comm.contains("portal")
        || comm.contains("polkit")
        || comm.contains("udev")
    {
        Some("emblem-system-symbolic")
    } else if comm.contains("mpv") || comm.contains("ffmpeg") || comm.contains("obs") {
        Some("multimedia-player-symbolic")
    } else {
        Some("application-x-executable-symbolic")
    }
}

/// Configure single-line end-ellipsized label via Pango (never forbidden CSS `text-overflow:`).
pub fn configure_ellipsize(label: &gtk4::Label, max_chars: i32) {
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    if max_chars > 0 {
        label.set_max_width_chars(max_chars);
    }
}

/// Shared content clamp width across all Studio domains (`1120px` max / `900px` tighten).
pub const STUDIO_CLAMP_MAX_PX: i32 = 1120;
pub const STUDIO_CLAMP_TIGHTEN_PX: i32 = 900;

/// Create a standard scrollable domain page container (`nd-domain-page`) clamped for 4K readability.
pub fn create_domain_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nd-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page_box.add_css_class("nd-domain-page");
    page_box.set_hexpand(true);

    let clamp = libadwaita::Clamp::builder()
        .maximum_size(STUDIO_CLAMP_MAX_PX)
        .tightening_threshold(STUDIO_CLAMP_TIGHTEN_PX)
        .hexpand(true)
        .child(&page_box)
        .build();
    scroller.set_child(Some(&clamp));
    (scroller, page_box)
}

/// Canonical scrollable viewport for every in-page segmented sub-tab across all Studio domains.
/// Keeps left/right edges pixel-flush with the Context Bar above it without double-clamping.
pub fn create_subtab_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nd-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page_box.set_hexpand(true);
    page_box.set_margin_top(4);
    page_box.set_margin_bottom(24);
    scroller.set_child(Some(&page_box));
    (scroller, page_box)
}

/// Unified outer frame for every sub-tabbed Studio domain: replaces per-domain hero boilerplate
/// with a single 32px Context Bar (segmented sub-tabs on left + live status badge on right)
/// above the scrollable sub-tab stack, recovering ~160px of permanent vertical viewport space.
pub struct DomainFrame {
    pub outer_scroller: gtk4::ScrolledWindow,
    pub pane: SubtabPane,
    pub status_badge: gtk4::Label,
    pub context_actions: gtk4::Box,
}

/// Construct the canonical outer `ScrolledWindow` + `Clamp(1120/900)` + 32px Context Bar + `Stack`
/// shared by all 10 sub-tabbed Studio domains.
pub fn build_domain_frame(
    badge_text: &str,
    subtabs: &[SubtabSpec<'_>],
    coord: &DomainCoordinator,
) -> DomainFrame {
    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nd-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(12);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(STUDIO_CLAMP_MAX_PX)
        .tightening_threshold(STUDIO_CLAMP_TIGHTEN_PX)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .transition_duration(110)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    for (slug, _, _, widget) in subtabs {
        stack.add_named(widget, Some(slug));
    }
    coord.bind_stack_motion(&stack);

    let bar_specs: Vec<(&'static str, &str, &str)> = subtabs
        .iter()
        .map(|(slug, label, icon, _)| (*slug, *label, *icon))
        .collect();
    let (bar_wrapper, switch_to) = build_subtab_bar(&stack, &bar_specs);
    bar_wrapper.set_hexpand(true);

    let context_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    context_bar.add_css_class("nd-context-bar");
    context_bar.set_hexpand(true);
    context_bar.set_valign(gtk4::Align::Center);

    let context_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    context_actions.set_valign(gtk4::Align::Center);

    let status_badge = gtk4::Label::new(Some(badge_text));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-badge-accent");
    status_badge.add_css_class("nd-tabular");
    status_badge.set_hexpand(false);
    status_badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&status_badge, 30);
    status_badge.set_tooltip_text(Some(badge_text));

    context_bar.append(&bar_wrapper);
    context_bar.append(&context_actions);
    context_bar.append(&status_badge);

    let workspace_container = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    workspace_container.add_css_class("nd-subtab-workspace");
    workspace_container.set_hexpand(true);
    workspace_container.set_vexpand(true);
    workspace_container.append(&context_bar);
    workspace_container.append(&stack);
    outer_box.append(&workspace_container);

    if let Some((first, _, _, _)) = subtabs.first() {
        switch_to(first);
    }

    DomainFrame {
        outer_scroller,
        pane: SubtabPane {
            container: workspace_container,
            stack,
            switch_to,
        },
        status_badge,
        context_actions,
    }
}

/// Compact single-row header strip for `Home` (`StudioTab::Home`), replacing the tall Hero box
/// while keeping direct `badge` child placement compatible with `wrap_hero_health_badge`.
pub fn build_home_header(
    title: &str,
    subtitle: &str,
    initial_badge: &str,
) -> (gtk4::Box, gtk4::Label) {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    header.add_css_class("nd-home-header");
    header.set_hexpand(true);
    header.set_valign(gtk4::Align::Center);

    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    left_col.set_hexpand(true);
    left_col.set_valign(gtk4::Align::Center);

    let headline = gtk4::Label::new(Some(title));
    headline.add_css_class("nd-headline");
    headline.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nd-caption");
    sub.set_halign(gtk4::Align::Fill);
    sub.set_xalign(0.0);
    sub.set_hexpand(true);
    sub.set_single_line_mode(true);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    sub.set_width_chars(1);
    sub.set_tooltip_text(Some(subtitle));

    left_col.append(&headline);
    left_col.append(&sub);

    let badge = gtk4::Label::new(Some(initial_badge));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-badge-accent");
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    header.append(&left_col);
    header.append(&badge);
    (header, badge)
}

/// Reusable full-width empty-state placeholder card with icon, heading, and calm guidance copy.
pub fn build_empty_state(icon_name: &str, title: &str, subtitle: &str) -> gtk4::Box {
    let box_root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_root.add_css_class("nd-empty-state");
    box_root.set_hexpand(true);
    box_root.set_halign(gtk4::Align::Fill);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_halign(gtk4::Align::Center);
    row.set_valign(gtk4::Align::Center);

    let icon = safe_icon(Some(icon_name), "dialog-information-symbolic");
    icon.set_pixel_size(22);
    icon.add_css_class("nd-nav-icon");

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let t_lbl = gtk4::Label::new(Some(title));
    t_lbl.add_css_class("nd-nav-title");
    t_lbl.set_halign(gtk4::Align::Start);

    let s_lbl = gtk4::Label::new(Some(subtitle));
    s_lbl.add_css_class("nd-caption");
    s_lbl.set_halign(gtk4::Align::Start);
    s_lbl.set_xalign(0.0);
    s_lbl.set_wrap(true);

    col.append(&t_lbl);
    col.append(&s_lbl);
    row.append(&icon);
    row.append(&col);
    box_root.append(&row);
    box_root
}

/// Build the pure single-language editorial hero banner at the top of a domain.
pub fn build_domain_hero(
    category_overline: &str,
    title: &str,
    subtitle: &str,
    initial_badge: &str,
) -> (gtk4::Box, gtk4::Label) {
    let hero = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    hero.add_css_class("nd-domain-hero");
    hero.set_hexpand(true);

    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    left_col.set_hexpand(true);

    let overline = gtk4::Label::new(Some(category_overline));
    overline.add_css_class("nd-overline");
    overline.set_halign(gtk4::Align::Start);

    let headline = gtk4::Label::new(Some(title));
    headline.add_css_class("nd-headline");
    headline.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nd-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_wrap(true);
    sub.set_xalign(0.0);

    left_col.append(&overline);
    left_col.append(&headline);
    left_col.append(&sub);

    let badge = gtk4::Label::new(Some(initial_badge));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-badge-accent");
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    hero.append(&left_col);
    hero.append(&badge);
    (hero, badge)
}

/// Build a structured `.nd-domain-card` with pure single-language header & right-hand action box.
pub fn build_section_card(
    title: &str,
    subtitle: Option<&str>,
) -> (gtk4::Box, gtk4::Box, gtk4::Box) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("nd-domain-card");
    card.set_hexpand(true);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    header_row.set_hexpand(true);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let lbl_title = gtk4::Label::new(Some(title));
    lbl_title.add_css_class("nd-section-title");
    lbl_title.set_halign(gtk4::Align::Fill);
    lbl_title.set_xalign(0.0);
    lbl_title.set_hexpand(true);
    lbl_title.set_single_line_mode(true);
    lbl_title.set_ellipsize(pango::EllipsizeMode::End);
    lbl_title.set_width_chars(1);
    lbl_title.set_tooltip_text(Some(title));
    title_col.append(&lbl_title);

    if let Some(sub_txt) = subtitle {
        let sub_lbl = gtk4::Label::new(Some(sub_txt));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.set_halign(gtk4::Align::Start);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        sub_lbl.set_natural_wrap_mode(gtk4::NaturalWrapMode::None);
        title_col.append(&sub_lbl);
    }

    let header_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    header_actions.set_valign(gtk4::Align::Center);

    header_row.append(&title_col);
    header_row.append(&header_actions);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_hexpand(true);

    card.append(&header_row);
    card.append(&body);

    (card, header_actions, body)
}

// ============================================================================
// Unified 3-Tier Surface, List Row, Segmented Radio, Disclosure & Grid Primitives
// ============================================================================

/// T2a borderless hairline-separated list container (`.nd-list`).
/// Child `.nd-row` items automatically draw 1px hairline dividers via CSS `:not(:last-child)`.
pub fn build_list() -> gtk4::Box {
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    list.add_css_class("nd-list");
    list.set_hexpand(true);
    list
}

/// Handle to a T2a list row constructed by [`build_list_row`].
pub struct ListRow {
    /// Root widget to append into a [`build_list`] container (`Button` if activatable, else `Box`).
    pub root: gtk4::Widget,
    /// Present when `activatable == true` for connecting click signals directly.
    pub button: Option<gtk4::Button>,
    pub title: gtk4::Label,
    pub subtitle: Option<gtk4::Label>,
    /// Right-aligned trailing controls slot (append switches, values, badges, sliders, or buttons).
    pub trailing: gtk4::Box,
}

/// Build a canonical T2a borderless list row (`36px` single-line / `48px` with subtitle).
/// Ellipsized titles/subtitles automatically expose full text via tooltips and never widen parents.
pub fn build_list_row(
    icon: Option<&str>,
    title: &str,
    subtitle: Option<&str>,
    activatable: bool,
) -> ListRow {
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    inner.set_hexpand(true);
    inner.set_valign(gtk4::Align::Center);

    if let Some(icon_name) = icon {
        let img = safe_icon(Some(icon_name), "emblem-system-symbolic");
        img.set_pixel_size(16);
        img.add_css_class("nd-nav-icon");
        img.set_valign(gtk4::Align::Center);
        inner.append(&img);
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    title_lbl.set_width_chars(1);
    title_lbl.set_tooltip_text(Some(title));
    text_col.append(&title_lbl);

    let sub_lbl = subtitle.map(|s| {
        let lbl = gtk4::Label::new(Some(s));
        lbl.add_css_class("nd-caption");
        lbl.set_halign(gtk4::Align::Fill);
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        lbl.set_tooltip_text(Some(s));
        text_col.append(&lbl);
        lbl
    });

    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing.set_valign(gtk4::Align::Center);
    trailing.set_halign(gtk4::Align::End);

    inner.append(&text_col);
    inner.append(&trailing);

    if activatable {
        let btn = gtk4::Button::builder().child(&inner).build();
        btn.add_css_class("nd-row");
        btn.set_hexpand(true);
        set_pointer(&btn);
        ListRow {
            root: btn.clone().upcast(),
            button: Some(btn),
            title: title_lbl,
            subtitle: sub_lbl,
            trailing,
        }
    } else {
        inner.add_css_class("nd-row");
        ListRow {
            root: inner.upcast(),
            button: None,
            title: title_lbl,
            subtitle: sub_lbl,
            trailing,
        }
    }
}

/// Build an 8px circular selection indicator (`.nd-radio-dot`) for selectable list rows.
pub fn build_radio_dot(active: bool) -> gtk4::Box {
    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("nd-radio-dot");
    if active {
        dot.add_css_class("active");
    }
    dot.set_valign(gtk4::Align::Center);
    dot.set_halign(gtk4::Align::Center);
    dot
}

/// Build an 11px overline group label (`.nd-group-label`) to separate sub-sections inside a card
/// without nesting bordered `.nd-subcard` boxes.
pub fn build_group_label(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nd-group-label");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl
}

/// Unified 28px 1-of-N segmented radio control backed by grouped `gtk4::ToggleButton`s.
/// Programmatic [`Self::set_active`] updates suppress `on_select` to prevent telemetry feedback loops.
#[derive(Clone)]
pub struct SegmentedControl<T: Copy + PartialEq + 'static> {
    pub container: gtk4::Box,
    suppress: Rc<Cell<bool>>,
    buttons: Rc<Vec<(T, gtk4::ToggleButton)>>,
}

impl<T: Copy + PartialEq + 'static> SegmentedControl<T> {
    /// Update the selected option programmatically without firing `on_select`.
    pub fn set_active(&self, value: T) {
        self.suppress.set(true);
        for (opt, btn) in self.buttons.iter() {
            if *opt == value && !btn.is_active() {
                btn.set_active(true);
            }
        }
        self.suppress.set(false);
    }

    /// Enable or disable a single option (e.g. an uninstalled scheduler) without disabling peers.
    pub fn set_option_sensitive(&self, value: T, sensitive: bool) {
        for (opt, btn) in self.buttons.iter() {
            if *opt == value {
                btn.set_sensitive(sensitive);
            }
        }
    }

    /// Enable or disable all options (e.g. during `read_only_mode` or async apply).
    pub fn set_sensitive(&self, sensitive: bool) {
        for (_, btn) in self.buttons.iter() {
            btn.set_sensitive(sensitive);
        }
    }

    /// Update an option's visible label in place.
    pub fn set_option_label(&self, value: T, label: &str) {
        for (opt, btn) in self.buttons.iter() {
            if *opt == value {
                btn.set_label(label);
            }
        }
    }

    /// Update an option's tooltip in place.
    pub fn set_option_tooltip(&self, value: T, tooltip: Option<&str>) {
        for (opt, btn) in self.buttons.iter() {
            if *opt == value {
                btn.set_tooltip_text(tooltip);
            }
        }
    }
}

/// Build a unified 1-of-N segmented radio bar (`.nd-segmented` + grouped `.nd-seg-btn` items).
/// Each option tuple is `(value, label, optional_tooltip)`.
pub fn build_segmented<T: Copy + PartialEq + 'static>(
    options: &[(T, &str, Option<&str>)],
    active: T,
    on_select: impl Fn(T) + 'static,
) -> SegmentedControl<T> {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    container.add_css_class("nd-segmented");
    container.add_css_class("linked");
    container.set_halign(gtk4::Align::Start);
    container.set_valign(gtk4::Align::Center);

    let suppress = Rc::new(Cell::new(true));
    let on_select_rc: Rc<dyn Fn(T)> = Rc::new(on_select);
    let mut buttons: Vec<(T, gtk4::ToggleButton)> = Vec::with_capacity(options.len());
    let mut first_btn: Option<gtk4::ToggleButton> = None;

    for &(val, label, tip) in options {
        let btn = gtk4::ToggleButton::with_label(label);
        btn.add_css_class("nd-seg-btn");
        btn.set_hexpand(false);
        set_pointer(&btn);
        if let Some(t) = tip {
            btn.set_tooltip_text(Some(t));
        }
        if let Some(ref group_head) = first_btn {
            btn.set_group(Some(group_head));
        } else {
            first_btn = Some(btn.clone());
        }
        btn.set_active(val == active);

        let sup_c = Rc::clone(&suppress);
        let cb_c = Rc::clone(&on_select_rc);
        btn.connect_toggled(move |tb| {
            if !sup_c.get() && tb.is_active() {
                cb_c(val);
            }
        });

        container.append(&btn);
        buttons.push((val, btn));
    }
    suppress.set(false);

    SegmentedControl {
        container,
        suppress,
        buttons: Rc::new(buttons),
    }
}

/// Build a progressive-disclosure container (`.nd-disclosure`) backed by a `ToggleButton` header
/// and `gtk4::Revealer` body with an optional summary badge.
///
/// WHY `gtk4::Revealer` instead of `gtk4::Expander`:
/// In GTK 4.18+, `GtkExpander` unparents its child while collapsed (`expanded == false`), which
/// breaks ancestor walks (`card_belongs_to_ancestor`, `expand_ancestor_expanders`, and widget-tree
/// single-language auditing). `GtkRevealer` always retains the full `parent()` chain so `Ctrl+K`
/// deep jumps into folded cards auto-expand seamlessly and copy audits inspect folded sections too.
pub fn build_disclosure(
    title: &str,
    summary_badge: Option<&str>,
    expanded: bool,
    child: &impl IsA<gtk4::Widget>,
) -> gtk4::Box {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.add_css_class("nd-disclosure");
    root.set_hexpand(true);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    hdr.set_hexpand(true);
    hdr.set_valign(gtk4::Align::Center);

    let arrow = gtk4::Image::from_icon_name(if expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    });
    arrow.add_css_class("nd-disclosure-arrow");
    arrow.set_pixel_size(14);
    arrow.set_valign(gtk4::Align::Center);
    hdr.append(&arrow);

    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nd-row-title");
    lbl.set_halign(gtk4::Align::Fill);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_single_line_mode(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_width_chars(1);
    lbl.set_tooltip_text(Some(title));
    hdr.append(&lbl);

    if let Some(b_txt) = summary_badge {
        let badge = gtk4::Label::new(Some(b_txt));
        badge.add_css_class("nd-badge");
        badge.add_css_class("nd-tabular");
        badge.set_valign(gtk4::Align::Center);
        hdr.append(&badge);
    }

    let toggle = gtk4::ToggleButton::builder()
        .active(expanded)
        .hexpand(true)
        .child(&hdr)
        .build();
    toggle.add_css_class("nd-disclosure-toggle");
    toggle.set_focus_on_click(false);
    set_pointer(&toggle);

    let body_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_wrap.set_margin_top(6);
    body_wrap.set_hexpand(true);
    body_wrap.append(child);

    let revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideDown)
        .transition_duration(120)
        .reveal_child(expanded)
        .hexpand(true)
        .child(&body_wrap)
        .build();
    revealer.add_css_class("nd-disclosure-body");

    let syncing = Rc::new(Cell::new(false));
    {
        let rev_w = revealer.downgrade();
        let arr_w = arrow.downgrade();
        let sync_c = Rc::clone(&syncing);
        toggle.connect_toggled(move |btn| {
            if sync_c.get() {
                return;
            }
            let active = btn.is_active();
            sync_c.set(true);
            if let Some(rev) = rev_w.upgrade() {
                rev.set_reveal_child(active);
            }
            if let Some(arr) = arr_w.upgrade() {
                arr.set_icon_name(Some(if active {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
            sync_c.set(false);
        });
    }
    {
        let tog_w = toggle.downgrade();
        let arr_w = arrow.downgrade();
        let sync_c = Rc::clone(&syncing);
        revealer.connect_reveal_child_notify(move |rev| {
            if sync_c.get() {
                return;
            }
            let revealed = rev.reveals_child();
            sync_c.set(true);
            if let Some(tog) = tog_w.upgrade() {
                tog.set_active(revealed);
            }
            if let Some(arr) = arr_w.upgrade() {
                arr.set_icon_name(Some(if revealed {
                    "pan-down-symbolic"
                } else {
                    "pan-end-symbolic"
                }));
            }
            sync_c.set(false);
        });
    }

    root.append(&toggle);
    root.append(&revealer);
    root
}

/// Programmatically expand or collapse a container built with [`build_disclosure`].
pub fn set_disclosure_expanded(disc: &gtk4::Box, expanded: bool) {
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Some(rev) = child.downcast_ref::<gtk4::Revealer>() {
            rev.set_reveal_child(expanded);
            return;
        }
        cur = child.next_sibling();
    }
}

/// Query whether a container built with [`build_disclosure`] is currently expanded.
pub fn is_disclosure_expanded(disc: &gtk4::Box) -> bool {
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Some(rev) = child.downcast_ref::<gtk4::Revealer>() {
            return rev.reveals_child();
        }
        cur = child.next_sibling();
    }
    false
}

/// Build a responsive homogeneous tile grid (`FlowBox`) with zero extra `FlowBoxChild` chrome.
/// Use [`append_tile_to_grid`] to insert tiles with non-focusable wrappers (clean Tab navigation).
///
/// **GTK4 `FlowBox` natural-width note**: `FlowBox` computes columns from children's *natural*
/// width. Any ellipsized `Label` inside a tile must call `set_max_width_chars(N)` (e.g. `22..28`)
/// so long device/package names never inflate natural width and collapse a 2- or 3-column grid
/// into 1 column with extra vertical whitespace.
pub fn build_tile_grid(max_cols: u32) -> gtk4::FlowBox {
    let grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(max_cols.max(1))
        .column_spacing(8)
        .row_spacing(8)
        .hexpand(true)
        .build();
    grid.add_css_class("nd-tile-grid");
    grid
}

/// Insert a tile widget into a [`build_tile_grid`] `FlowBox`, setting an optional minimum width
/// (`min_child_w > 0`) for automatic reflow and marking its `FlowBoxChild` wrapper unfocusable.
pub fn append_tile_to_grid(
    grid: &gtk4::FlowBox,
    child: &impl IsA<gtk4::Widget>,
    min_child_w: i32,
) {
    if min_child_w > 0 {
        child.set_size_request(min_child_w, -1);
    }
    let fb_child = gtk4::FlowBoxChild::new();
    fb_child.set_focusable(false);
    fb_child.set_child(Some(child));
    grid.insert(&fb_child, -1);
}

/// Build a canonical 2-column form grid (`column_spacing 16`, `row_spacing 8`, homogeneous columns).
pub fn build_form_grid() -> gtk4::Grid {
    gtk4::Grid::builder()
        .column_spacing(16)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build()
}

pub fn make_pill_button(label: &str, active: bool) -> gtk4::Button {
    let b = gtk4::Button::with_label(label);
    b.add_css_class("nd-pill-btn");
    if active {
        b.add_css_class("active");
    }
    set_pointer(&b);
    b
}

pub fn set_pill_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn labeled_field(label: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    widget.upcast_ref::<gtk4::Widget>().update_relation(&[
        gtk4::accessible::Relation::LabelledBy(&[lbl.upcast_ref::<gtk4::Accessible>()]),
    ]);
    col.append(&lbl);
    col.append(widget);
    col
}

// ============================================================================
// Reusable In-Page Segmented Sub-Tab Workspace
// ============================================================================
//
// WHY: long domains used to stack 6-10 cards in one endless vertical scroll. A segmented pill
// bar + `gtk4::Stack` lets a domain split into a few focused sub-pages while each sub-page keeps
// its own `ScrolledWindow` (so `register_card_in_subtab` can scroll the correct viewport).

/// One sub-tab descriptor: `(slug, localized label, symbolic icon name, page widget)`.
pub type SubtabSpec<'a> = (&'static str, &'a str, &'a str, gtk4::Widget);

/// Handle to a constructed sub-tab workspace.
pub struct SubtabPane {
    /// Vertical container: segmented bar on top, `stack` below (append this to the domain page).
    pub container: gtk4::Box,
    /// The page stack; children are named by sub-tab slug.
    pub stack: gtk4::Stack,
    /// Switch to a sub-tab by slug (unknown slugs are ignored safely, never panic).
    pub switch_to: SubtabSwitchFn,
}

/// Build a segmented pill-tab bar (`.nd-subtab-bar` / `.nd-subtab-btn`) driving `stack`,
/// wrapped in a non-width-propagating horizontal `GtkScrolledWindow` so long `en_US` 5-tab
/// labels never force the `1120px` Studio window wider.
///
/// Every `(slug, ..)` in `tabs` must already be a named child of `stack` (or be added by the
/// caller before the switcher is invoked); missing children are skipped without warnings so a
/// partially-built domain degrades instead of emitting `GtkStack` criticals.
pub fn build_subtab_bar(
    stack: &gtk4::Stack,
    tabs: &[(&'static str, &str, &str)],
) -> (gtk4::Box, SubtabSwitchFn) {
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    bar.add_css_class("nd-subtab-bar");
    bar.set_halign(gtk4::Align::Start);

    type SubtabButtons = Rc<RefCell<Vec<(&'static str, glib::WeakRef<gtk4::Button>)>>>;
    let buttons: SubtabButtons = Rc::new(RefCell::new(Vec::with_capacity(tabs.len())));
    let mut created_btns: Vec<(&'static str, gtk4::Button)> = Vec::with_capacity(tabs.len());
    for (slug, label, icon_name) in tabs {
        let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
        let icon = safe_icon(Some(icon_name), "view-grid-symbolic");
        icon.set_pixel_size(15);
        let lbl = gtk4::Label::new(Some(label));
        inner.append(&icon);
        inner.append(&lbl);
        let btn = gtk4::Button::builder().child(&inner).build();
        btn.add_css_class("nd-subtab-btn");
        btn.update_property(&[gtk4::accessible::Property::Label(label)]);
        set_pointer(&btn);
        bar.append(&btn);
        buttons.borrow_mut().push((slug, btn.downgrade()));
        created_btns.push((slug, btn));
    }

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&bar)
        .build();

    let pill_scroll_gen = Rc::new(Cell::new(0_u64));
    let switch_to: SubtabSwitchFn = {
        let st_weak = stack.downgrade();
        let btns = Rc::clone(&buttons);
        let sc_weak = scroller.downgrade();
        let bar_weak = bar.downgrade();
        let pgen = Rc::clone(&pill_scroll_gen);
        Rc::new(move |slug: &str| {
            let Some(st) = st_weak.upgrade() else {
                return;
            };
            if st.child_by_name(slug).is_none() {
                return;
            }
            st.set_visible_child_name(slug);
            let mut active_btn: Option<gtk4::Button> = None;
            for (s, bw) in btns.borrow().iter() {
                let Some(b) = bw.upgrade() else {
                    continue;
                };
                let active = *s == slug;
                if active {
                    b.add_css_class("active");
                    active_btn = Some(b);
                } else {
                    b.remove_css_class("active");
                }
            }
            if let Some(btn) = active_btn {
                let next_gen = pgen.get().wrapping_add(1);
                pgen.set(next_gen);

                let btn_weak = btn.downgrade();
                if let (Some(sc), Some(bar_root)) = (sc_weak.upgrade(), bar_weak.upgrade()) {
                    scroll_pill_horizontally_into_view(&sc, btn.upcast_ref(), bar_root.upcast_ref());
                }
                let schedule_pill_pass = || {
                    let sc_w = sc_weak.clone();
                    let b_w = btn_weak.clone();
                    let root_w = bar_weak.clone();
                    let gen_ref = Rc::clone(&pgen);
                    move || {
                        if gen_ref.get() != next_gen {
                            return;
                        }
                        if let (Some(sc), Some(b), Some(root)) =
                            (sc_w.upgrade(), b_w.upgrade(), root_w.upgrade())
                        {
                            scroll_pill_horizontally_into_view(
                                &sc,
                                b.upcast_ref(),
                                root.upcast_ref(),
                            );
                        }
                    }
                };
                glib::idle_add_local_once(schedule_pill_pass());
                glib::timeout_add_local_once(Duration::from_millis(90), schedule_pill_pass());
            }
        })
    };

    for (slug, btn) in &created_btns {
        let sw = Rc::clone(&switch_to);
        let target: &'static str = slug;
        btn.connect_clicked(move |_| sw(target));
    }

    let wrapper = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    wrapper.set_hexpand(true);
    wrapper.append(&scroller);

    (wrapper, switch_to)
}

/// Build a complete segmented sub-tab workspace from `(slug, label, icon_name, widget)` tuples.
/// The first tab is shown initially.
pub fn build_subtab_workspace(tabs: &[SubtabSpec<'_>]) -> SubtabPane {
    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .transition_duration(110)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    for (slug, _, _, widget) in tabs {
        stack.add_named(widget, Some(slug));
    }
    let bar_specs: Vec<(&'static str, &str, &str)> = tabs
        .iter()
        .map(|(slug, label, icon, _)| (*slug, *label, *icon))
        .collect();
    let (bar, switch_to) = build_subtab_bar(&stack, &bar_specs);

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    container.add_css_class("nd-subtab-workspace");
    container.set_hexpand(true);
    container.set_vexpand(true);
    container.append(&bar);
    container.append(&stack);

    if let Some((first, _, _, _)) = tabs.first() {
        switch_to(first);
    }
    SubtabPane {
        container,
        stack,
        switch_to,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn settled_scroll_math_clamps_to_content_bounds_and_centers_subtab_pills() {
        assert_eq!(compute_settled_scroll_y(0.0, 1200.0, 600.0), 0.0);
        assert_eq!(compute_settled_scroll_y(10.0, 1200.0, 600.0), 0.0);
        assert_eq!(compute_settled_scroll_y(420.0, 1200.0, 600.0), 404.0);
        assert_eq!(compute_settled_scroll_y(950.0, 1200.0, 600.0), 600.0);
        assert_eq!(compute_settled_scroll_y(250.0, 400.0, 600.0), 0.0);

        // Subtab pill horizontal centering
        assert_eq!(compute_centered_pill_x(0.0, 120.0, 600.0, 700.0), 0.0);
        assert_eq!(compute_centered_pill_x(40.0, 120.0, 1000.0, 500.0), 0.0);
        assert_eq!(compute_centered_pill_x(440.0, 120.0, 1000.0, 500.0), 250.0);
        assert_eq!(compute_centered_pill_x(880.0, 120.0, 1000.0, 500.0), 500.0);
    }

    #[test]
    fn coordinator_unwraps_viewport_handles_hidden_cards_and_audits_ancestors() {
        if !crate::init_adw_test_display() {
            return;
        }
        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        toast_overlay.set_child(Some(&overlay_host));
        let win = gtk4::Window::new();
        win.set_child(Some(&toast_overlay));
        let coord = DomainCoordinator::new(toast_overlay, overlay_host.clone(), StudioTab::Home);

        let (scroller, page) = create_domain_scroller();
        overlay_host.set_child(Some(&scroller));
        let content_root = resolve_scroll_content_root(&scroller)
            .expect("ScrolledWindow must unwrap GtkViewport to its Clamp child");
        assert!(
            content_root.is::<libadwaita::Clamp>(),
            "resolved root must be Clamp, not GtkViewport"
        );

        let visible_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        visible_card.add_css_class("nd-domain-card");
        page.append(&visible_card);

        let hidden_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        hidden_card.add_css_class("nd-domain-card");
        hidden_card.set_visible(false);
        page.append(&hidden_card);

        // Even when the top-level GtkWindow has not been presented (`!visible_card.is_visible()`),
        // `is_card_visible_within_scroller` only rejects widgets actually hidden inside `scroller`.
        assert!(!visible_card.is_visible());
        assert!(is_card_visible_within_scroller(
            visible_card.upcast_ref(),
            &scroller
        ));
        assert!(!is_card_visible_within_scroller(
            hidden_card.upcast_ref(),
            &scroller
        ));

        coord.register_card("visible-test-card", &scroller, &visible_card);
        coord.register_card("hidden-test-card", &scroller, &hidden_card);

        assert_eq!(
            coord.registered_card_ids(),
            vec!["hidden-test-card", "visible-test-card"]
        );
        assert!(coord.card_belongs_to_ancestor("visible-test-card", &scroller));
        let unrelated = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        assert!(!coord.card_belongs_to_ancestor("visible-test-card", &unrelated));

        // Hidden card emits toast cleanly without flashing or panicking.
        for loc in UiLocale::ALL {
            coord.set_locale(loc);
            let msg = tr(
                loc,
                "当前设备未检测到对应硬件，该模块已自动隐藏",
                "Hardware not detected on this machine; section hidden.",
            );
            assert_eq!(validate_single_language_copy(loc, msg), Ok(()));
            coord.scroll_and_flash_card("hidden-test-card");
            assert!(!hidden_card.has_css_class("jump-flash"));
        }

        // Visible card acquires jump-flash and unmounts cleanly on rebuild.
        coord.scroll_and_flash_card("visible-test-card");
        assert!(visible_card.has_css_class("jump-flash"));

        // Card inside a collapsed `build_disclosure` keeps its parent chain & auto-expands before visibility checks.
        let folded_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        folded_card.add_css_class("nd-domain-card");
        let exp = build_disclosure("Advanced", Some("1"), false, &folded_card);
        page.append(&exp);
        assert!(!is_disclosure_expanded(&exp));
        coord.register_card("folded-test-card", &scroller, &folded_card);
        assert!(
            coord.card_belongs_to_ancestor("folded-test-card", &page),
            "collapsed build_disclosure must preserve full GTK parent chain"
        );
        coord.scroll_and_flash_card("folded-test-card");
        assert!(
            is_disclosure_expanded(&exp),
            "scroll_and_flash_card must auto-expand ancestor disclosure Revealer"
        );
        assert!(folded_card.has_css_class("jump-flash"));

        // SegmentedControl suppresses `on_select` during programmatic `set_active`.
        let fires = Rc::new(Cell::new(0_u32));
        let fires_c = Rc::clone(&fires);
        let seg = build_segmented(
            &[(1_u8, "One", None), (2_u8, "Two", Some("Second"))],
            1,
            move |_| fires_c.set(fires_c.get() + 1),
        );
        seg.set_active(2);
        assert_eq!(fires.get(), 0, "programmatic set_active must not fire callback");

        coord.clear_for_rebuild();
        assert!(coord.registered_card_ids().is_empty());
        win.close();
    }
}
