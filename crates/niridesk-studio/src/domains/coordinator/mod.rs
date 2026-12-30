//! Shared `DomainCoordinator` state bus, async task spawner, card deep-jump registry,
//! and smooth scroll/expander helpers for all 11 Studio domains.
//!
//! Responsibilities:
//! - Own the shared coordinator state connecting the window shell, `Ctrl+K` jump bar,
//!   locale switcher, `Home` overview, and all 10 domain pages.
//! - Submodules split toast/theme/hook dispatch (`hooks_and_toasts`), weak-referenced
//!   card registry & jump orchestration (`card_registry`), and scroll/visibility math
//!   (`scroll_math`).
//!
//! Safety invariants:
//! - Async callbacks and scroll/flash timers are guarded by monotonic generation counters.
//! - Pending scroll/flash `glib::SourceId` handles are tracked and cancelled on supersede,
//!   tab prune, or full rebuild (zero `g_source_remove` warnings on already-fired sources).
//! - Registered cards store `glib::WeakRef` handles so coordinator clones inside widget
//!   closures cannot form strong GTK reference cycles.

mod card_registry;
mod hooks_and_toasts;
mod installed;
mod scroll_math;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};

use crate::runtime::{ActiveThemeConfig, StudioRuntime};

pub(crate) use hooks_and_toasts::Feedback;
pub(super) use scroll_math::scroll_pill_horizontally_into_view;
#[cfg(test)]
pub(super) use scroll_math::{
    compute_centered_pill_x, compute_settled_scroll_y, is_card_visible_within_scroller,
    resolve_scroll_content_root,
};

/// Reference-counted listener so `notify_theme_changed` can snapshot callbacks and drop
/// the `RefCell` borrow before invoking them (preventing re-entrant borrow panics).
pub(super) type ThemeListener = Rc<dyn Fn(&ActiveThemeConfig)>;
pub(super) type ScopedThemeListeners = Rc<RefCell<Vec<(Option<StudioTab>, ThemeListener)>>>;
pub(super) type ScopedHydratedCallbacks = Rc<RefCell<Vec<(Option<StudioTab>, Box<dyn FnOnce()>)>>>;
pub(super) type WeakCardEntry = (
    glib::WeakRef<gtk4::ScrolledWindow>,
    glib::WeakRef<gtk4::Widget>,
);
pub(super) type PendingScrollSources = Rc<RefCell<HashMap<u64, glib::SourceId>>>;
pub(super) type PendingFlashSources = Rc<RefCell<HashMap<String, (u64, glib::SourceId)>>>;

pub type StrHook = Rc<RefCell<Option<Rc<dyn Fn(&str)>>>>;
type ShortcutIndexHook = Rc<RefCell<Option<Rc<dyn Fn(&[niridesk_sys::NiriKeybind])>>>>;
pub type SimpleHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(crate) type LanguageUndoHook = Rc<RefCell<Option<Rc<dyn Fn(niridesk_sys::LanguageDocument)>>>>;
pub type LocaleHook = Rc<RefCell<Option<Rc<dyn Fn(UiLocale)>>>>;
pub type NavigateCardHook = Rc<RefCell<Option<Rc<dyn Fn(StudioTab, &'static str)>>>>;
/// Shared sub-tab switcher returned by [`build_subtab_bar`] / [`build_subtab_workspace`].
pub type SubtabSwitchFn = Rc<dyn Fn(&str)>;

/// Shared coordinator connecting the shell window, `Ctrl+K` jump bar, locale switcher, the `Home`
/// overview, and all 10 domains.
#[derive(Clone)]
pub struct DomainCoordinator {
    pub(super) cards: Rc<RefCell<HashMap<&'static str, WeakCardEntry>>>,
    pub(super) card_owners: Rc<RefCell<HashMap<&'static str, StudioTab>>>,
    /// `card_id -> (sub-tab switcher, sub-tab slug)` for cards that live inside an in-page
    /// segmented sub-tab `gtk4::Stack`. Consulted by `scroll_and_flash_card` so a jump ALWAYS
    /// reveals the owning sub-tab BEFORE computing scroll bounds (a hidden stack child has no
    /// valid allocation, so scrolling first would silently target `y = 0`).
    pub(super) subtab_routes: Rc<RefCell<HashMap<&'static str, (SubtabSwitchFn, &'static str)>>>,
    pub(super) flash_seq: Rc<RefCell<HashMap<String, u64>>>,
    pub(super) scroll_source_seq: Rc<Cell<u64>>,
    pub(super) scroll_sources: PendingScrollSources,
    pub(super) flash_sources: PendingFlashSources,
    pub(super) theme_listeners: ScopedThemeListeners,
    pub(super) building_tab: Rc<Cell<Option<StudioTab>>>,
    pub apply_preset_hook: StrHook,
    pub inspect_keybind_hook: StrHook,
    installed_jump: Rc<installed::Browser>,
    /// The editor owns a weak callback. Callers supply an existing catalog
    /// id only, never a path, raw content or an instruction to write.
    pub(in crate::domains) open_config_hook: StrHook,
    pub(crate) shortcut_index_hook: ShortcutIndexHook,
    pub(crate) shortcut_editing: Rc<Cell<bool>>,
    pub locale_switch_hook: LocaleHook,
    pub(crate) language_selection_hook: LocaleHook,
    pub(crate) language_undo_hook: LanguageUndoHook,
    pub navigate_card_hook: NavigateCardHook,
    pub open_oobe_hook: SimpleHook,
    pub active_tab: Rc<RefCell<StudioTab>>,
    // Children (including app controls) often own a coordinator clone. Never
    // retain their parent window via these handles or through the catalog.
    pub(in crate::domains) applications:
        Rc<RefCell<std::rc::Weak<super::packages_security::ApplicationHub>>>,
    pub toast_overlay: glib::WeakRef<libadwaita::ToastOverlay>,
    pub(super) active_toasts: Rc<RefCell<Vec<glib::WeakRef<libadwaita::Toast>>>>,
    pub overlay_host: glib::WeakRef<gtk4::Overlay>,
    pub editor_dirty: Rc<Cell<bool>>,
    pub active_revert_dialog: Rc<Cell<bool>>,
    pub active_oobe: Rc<Cell<bool>>,
    pub locale: Rc<Cell<UiLocale>>,
    pub reduced_motion: Rc<Cell<bool>>,
    pub(super) generation: Rc<Cell<u64>>,
    pub(super) scroll_gen: Rc<Cell<u64>>,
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
            scroll_source_seq: Rc::new(Cell::new(0)),
            scroll_sources: Rc::new(RefCell::new(HashMap::new())),
            flash_sources: Rc::new(RefCell::new(HashMap::new())),
            theme_listeners: Rc::new(RefCell::new(Vec::new())),
            building_tab: Rc::new(Cell::new(None)),
            apply_preset_hook: Rc::new(RefCell::new(None)),
            inspect_keybind_hook: Rc::new(RefCell::new(None)),
            installed_jump: Rc::default(),
            open_config_hook: Rc::default(),
            shortcut_index_hook: Rc::default(),
            shortcut_editing: Rc::default(),
            locale_switch_hook: Rc::new(RefCell::new(None)),
            language_selection_hook: Rc::new(RefCell::new(None)),
            language_undo_hook: Rc::new(RefCell::new(None)),
            navigate_card_hook: Rc::new(RefCell::new(None)),
            open_oobe_hook: Rc::new(RefCell::new(None)),
            active_tab: Rc::new(RefCell::new(initial_tab)),
            applications: Rc::default(),
            toast_overlay: toast_overlay.downgrade(),
            active_toasts: Rc::new(RefCell::new(Vec::new())),
            overlay_host: overlay_host.downgrade(),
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

    /// Drop card anchors, sub-tab routes, pending flash timers, and theme listeners registered
    /// while building `tab`, plus any entries whose weak widget refs have already been dropped.
    pub fn prune_tab(&self, tab: StudioTab) {
        if tab == StudioTab::PackagesSecurity {
            self.installed_jump.clear();
        }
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
            let mut flash_seq = self.flash_seq.borrow_mut();
            let mut cancelled_flashes = Vec::with_capacity(removed_cards.len());
            {
                let mut flash_sources = self.flash_sources.borrow_mut();
                for id in removed_cards {
                    owners.remove(id);
                    cards.remove(id);
                    routes.remove(id);
                    flash_seq.remove(id);
                    if let Some((_, src)) = flash_sources.remove(id) {
                        cancelled_flashes.push(src);
                    }
                }
            }
            drop((owners, cards, routes, flash_seq));
            for src in cancelled_flashes {
                src.remove();
            }
        }
        self.prune_dead_cards();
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

    pub fn clear_for_rebuild(&self) {
        self.installed_jump.clear();
        self.open_config_hook.borrow_mut().take();
        self.applications.replace(std::rc::Weak::new());
        self.generation.set(self.generation.get().wrapping_add(1));
        self.scroll_gen.set(self.scroll_gen.get().wrapping_add(1));
        self.cancel_pending_scroll_sources();
        self.cancel_all_flash_sources();
        if let Ok(mut g) = self.cards.try_borrow_mut() {
            g.clear();
        }
        if let Ok(mut g) = self.card_owners.try_borrow_mut() {
            g.clear();
        }
        if let Ok(mut g) = self.subtab_routes.try_borrow_mut() {
            g.clear();
        }
        if let Ok(mut g) = self.flash_seq.try_borrow_mut() {
            g.clear();
        }
        if let Ok(mut g) = self.theme_listeners.try_borrow_mut() {
            g.clear();
        }
        if let Ok(mut g) = self.hydrated_callbacks.try_borrow_mut() {
            g.clear();
        }
        self.building_tab.set(None);
        if let Ok(mut g) = self.apply_preset_hook.try_borrow_mut() {
            *g = None;
        }
        if let Ok(mut g) = self.inspect_keybind_hook.try_borrow_mut() {
            *g = None;
        }
        self.editor_dirty.set(false);
        self.shortcut_editing.set(false);
    }

    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    pub(in crate::domains) fn show_config(&self, id: &'static str) {
        self.navigate_to(StudioTab::ConfigsAudit, "configs-editor");
        let callback = self.open_config_hook.borrow().clone();
        if let Some(open) = callback {
            open(id);
        }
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
        let host_weak = self.overlay_host.clone();
        runtime.spawn_on_main(fut, move |val| {
            if gen_ref.get() == expected_gen && host_weak.upgrade().is_some() {
                on_done(val);
            }
        });
    }
}
