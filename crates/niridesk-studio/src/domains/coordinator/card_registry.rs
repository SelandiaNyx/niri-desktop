//! Weak-referenced card anchor registry, sub-tab route binding, and cancellable
//! multi-pass `scroll_and_flash_card` orchestration for `DomainCoordinator`.
//!
//! Safety invariants:
//! - Cards are stored as `(WeakRef<ScrolledWindow>, WeakRef<Widget>)` to eliminate strong
//!   GTK reference cycles when coordinator clones live inside widget signal closures.
//! - Every scheduled scroll and flash `glib::SourceId` removes its own map entry upon firing
//!   and is explicitly cancelled (after dropping `RefCell` borrows) on supersede/prune/rebuild.

use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;

use super::scroll_math::{
    expand_ancestor_expanders, is_card_visible_within_scroller, scroll_card_into_view_once,
};
use super::{DomainCoordinator, SubtabSwitchFn};

impl DomainCoordinator {
    /// Remove any registered card whose weak `ScrolledWindow` or `Widget` has been dropped.
    pub(super) fn prune_dead_cards(&self) {
        let dead_ids: Vec<&'static str> = self
            .cards
            .borrow()
            .iter()
            .filter_map(|(id, (sc_w, card_w))| {
                (sc_w.upgrade().is_none() || card_w.upgrade().is_none()).then_some(*id)
            })
            .collect();
        if dead_ids.is_empty() {
            return;
        }
        let mut cards = self.cards.borrow_mut();
        let mut owners = self.card_owners.borrow_mut();
        let mut routes = self.subtab_routes.borrow_mut();
        let mut flash_seq = self.flash_seq.borrow_mut();
        let mut dead_flash_sources = Vec::new();
        if let Ok(mut fs) = self.flash_sources.try_borrow_mut() {
            for id in &dead_ids {
                if let Some((_, src)) = fs.remove(*id) {
                    dead_flash_sources.push(src);
                }
            }
        }
        for id in dead_ids {
            cards.remove(id);
            owners.remove(id);
            routes.remove(id);
            flash_seq.remove(id);
        }
        drop(flash_seq);
        drop(routes);
        drop(owners);
        drop(cards);
        for src in dead_flash_sources {
            src.remove();
        }
    }

    pub(super) fn cancel_pending_scroll_sources(&self) {
        let sources: Vec<glib::SourceId> = self
            .scroll_sources
            .try_borrow_mut()
            .map(|mut g| g.drain().map(|(_, src)| src).collect())
            .unwrap_or_default();
        for src in sources {
            src.remove();
        }
    }

    pub(super) fn cancel_all_flash_sources(&self) {
        let sources: Vec<glib::SourceId> = self
            .flash_sources
            .try_borrow_mut()
            .map(|mut g| g.drain().map(|(_, (_, src))| src).collect())
            .unwrap_or_default();
        for src in sources {
            src.remove();
        }
    }

    fn cancel_flash_source(&self, seq_key: &str) {
        let prev = self.flash_sources.borrow_mut().remove(seq_key);
        if let Some((_, src)) = prev {
            src.remove();
        }
    }

    /// A hidden subpage can own a registered widget whose last allocation is
    /// nonempty. Both the map state and the allocation must match the export.
    pub(crate) fn mapped_card(&self, card_id: &str) -> bool {
        self.upgrade_card(card_id)
            .is_some_and(|(_, card)| card.is_mapped() && card.width() > 0 && card.height() > 0)
    }

    /// Only a card owned by the active tab can receive keyboard focus.
    /// Looking for a filter across the full page could steal focus for a
    /// sibling card or a page still fading out behind the selected one.
    pub(crate) fn active_card_widget(&self, card_id: &str) -> Option<gtk4::Widget> {
        if self.card_owners.borrow().get(card_id) != Some(&*self.active_tab.borrow()) {
            return None;
        }
        let (_, card) = self.upgrade_card(card_id)?;
        card.is_mapped().then_some(card)
    }

    fn upgrade_card(&self, card_id: &str) -> Option<(gtk4::ScrolledWindow, gtk4::Widget)> {
        let (sc_w, card_w) = self.cards.borrow().get(card_id)?.clone();
        Some((sc_w.upgrade()?, card_w.upgrade()?))
    }

    pub fn register_card(
        &self,
        card_id: &'static str,
        scroller: &gtk4::ScrolledWindow,
        card: &impl IsA<gtk4::Widget>,
    ) {
        self.prune_dead_cards();
        self.cards.borrow_mut().insert(
            card_id,
            (
                scroller.downgrade(),
                card.upcast_ref::<gtk4::Widget>().downgrade(),
            ),
        );
        self.subtab_routes.borrow_mut().remove(card_id);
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
        let Some((scroller, _)) = self.upgrade_card(sibling_card_id) else {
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

    /// Whether `card_id` is currently registered and still alive (used by self-tests and jump audits).
    pub fn has_card(&self, card_id: &str) -> bool {
        self.cards
            .borrow()
            .get(card_id)
            .is_some_and(|(sc_w, card_w)| sc_w.upgrade().is_some() && card_w.upgrade().is_some())
    }

    /// Return all live registered card anchor IDs in sorted deterministic order.
    pub fn registered_card_ids(&self) -> Vec<&'static str> {
        let mut ids: Vec<&'static str> = self
            .cards
            .borrow()
            .iter()
            .filter_map(|(id, (sc_w, card_w))| {
                (sc_w.upgrade().is_some() && card_w.upgrade().is_some()).then_some(*id)
            })
            .collect();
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
        let Some((_, card)) = self.upgrade_card(card_id) else {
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
    /// settled scrolling (`idle` -> `90ms` -> `220ms`) with generation and `SourceId` cancellation
    /// so outer-tab and inner-subtab switches always land cleanly on the target card.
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

        let Some((scroller, card)) = self.upgrade_card(card_id) else {
            let loc = self.locale.get();
            self.toast(tr(
                loc,
                "当前设备未检测到对应硬件，该模块已自动隐藏",
                "Hardware not detected on this machine; section hidden.",
            ));
            return;
        };

        // Expand any enclosing progressive-disclosure `GtkRevealer`/`GtkExpander` BEFORE
        // visibility checks so `Ctrl+K` jumps targeting folded sections reveal cleanly instead
        // of firing false-positive "hardware not detected" toasts.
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

        // Cancel superseded scroll and flash timers before queueing fresh passes.
        self.cancel_pending_scroll_sources();
        self.cancel_flash_source(&seq_key);

        // Multi-pass settled scroll: outer stack (120ms) + inner sub-tab stack (110ms) + async
        // layout adjustments settle across idle -> 90ms -> 220ms; newer jumps cancel older ones.
        let schedule_scroll_pass = |delay: Option<Duration>| {
            let token = self.scroll_source_seq.get().wrapping_add(1);
            self.scroll_source_seq.set(token);
            let sources_ref = Rc::clone(&self.scroll_sources);
            let sc_weak = scroller.downgrade();
            let card_weak = card.downgrade();
            let sgen_ref = Rc::clone(&self.scroll_gen);
            let cgen_ref = Rc::clone(&self.generation);
            let run = move || {
                sources_ref.borrow_mut().remove(&token);
                if sgen_ref.get() != next_scroll_gen || cgen_ref.get() != expected_coord_gen {
                    return;
                }
                if let (Some(sc), Some(c)) = (sc_weak.upgrade(), card_weak.upgrade()) {
                    scroll_card_into_view_once(&sc, &c);
                }
            };
            let src_id = match delay {
                None => glib::idle_add_local_once(run),
                Some(d) => glib::timeout_add_local_once(d, run),
            };
            self.scroll_sources.borrow_mut().insert(token, src_id);
        };

        schedule_scroll_pass(None);
        schedule_scroll_pass(Some(Duration::from_millis(90)));
        schedule_scroll_pass(Some(Duration::from_millis(220)));

        let flash_sources_ref = Rc::clone(&self.flash_sources);
        let seq_map = Rc::clone(&self.flash_seq);
        let coord_gen_ref = Rc::clone(&self.generation);
        let flash_weak = flash_target.downgrade();
        let key_for_cb = seq_key.clone();
        let flash_src = glib::timeout_add_local_once(Duration::from_millis(1400), move || {
            {
                let mut active = flash_sources_ref.borrow_mut();
                if active.get(&key_for_cb).is_some_and(|(s, _)| *s == next_seq) {
                    active.remove(&key_for_cb);
                }
            }
            let is_current = coord_gen_ref.get() == expected_coord_gen
                && seq_map.borrow().get(&key_for_cb).copied() == Some(next_seq);
            if is_current
                && let Some(target) = flash_weak.upgrade()
            {
                target.remove_css_class("jump-flash");
            }
        });
        self.flash_sources
            .borrow_mut()
            .insert(seq_key, (next_seq, flash_src));
    }
}
