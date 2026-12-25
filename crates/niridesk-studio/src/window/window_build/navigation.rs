//! Tab switching, card deep-jump, row/tab lookup maps, and header back / rail selection
//! wiring for `niridesk-studio`.
//!
//! - **Owns**: Navigation state cells, `activate_tab_only_fn`, `sync_back_btn_fn`,
//!   `record_history_fn`, `switch_tab_fn`, `navigate_card_fn`, and `hdr_back_btn`/`nav_list`
//!   signal connections.
//! - **Does NOT own**: Widget construction (`chrome`), Back/Forward replay & mouse side buttons
//!   (`history_nav`), `NavHistory` data structure (`nav_history`), or overlays.
//! - **Cycle-prevention & re-entrancy invariants**:
//!   - `activate_tab_only_fn` and `sync_back_btn_fn` capture `glib::WeakRef` handles to all GTK
//!     widgets so `nav_list` and `hdr_back_btn` signals never pin the widget tree alive.
//!   - `navigate_card_fn` reads `DomainCoordinator` through `coord_slot`, which
//!     `window::destroy` clears to break widget -> closure -> coordinator cycles.
//!   - Overlay close callbacks are cloned out of their `RefCell` slots before invocation so
//!     re-entrant close hooks cannot trigger a `BorrowMutError`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;

use super::chrome::StudioChrome;
use super::history_nav::build_history_nav;
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;
use crate::window::nav_history::{
    CloseJumpFn, NavHistory, NavigateCardFn, RecordHistoryFn, RowTabMap, TabRowMap,
    domain_descriptor, format_back_button_tooltip,
};

/// Navigation closures and shared state maps returned by [`build_nav_wiring`].
pub(super) struct NavHandles {
    pub(super) suppress_nav_signal: Rc<Cell<bool>>,
    pub(super) row_tab_map: RowTabMap,
    pub(super) tab_row_map: TabRowMap,
    pub(super) hydrated_once: Rc<Cell<bool>>,
    pub(super) pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>>,
    pub(super) close_jump_slot: Rc<RefCell<Option<CloseJumpFn>>>,
    pub(super) close_oobe_slot: Rc<RefCell<Option<CloseJumpFn>>>,
    pub(super) coord_slot: Rc<RefCell<Option<DomainCoordinator>>>,
    pub(super) activate_tab_only_fn: Rc<dyn Fn(StudioTab)>,
    pub(super) sync_back_btn_fn: Rc<dyn Fn()>,
    pub(super) record_history_fn: RecordHistoryFn,
    pub(super) switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    pub(super) navigate_card_fn: NavigateCardFn,
    pub(super) go_back_fn: Rc<dyn Fn() -> bool>,
    pub(super) go_forward_fn: Rc<dyn Fn() -> bool>,
    pub(super) can_go_back_fn: Rc<dyn Fn() -> bool>,
    pub(super) can_go_forward_fn: Rc<dyn Fn() -> bool>,
    pub(super) history_len_fn: Rc<dyn Fn() -> usize>,
}

/// Wire tab navigation, Back/Forward history, header back button, and rail row handlers.
pub(super) fn build_nav_wiring(
    chrome: &StudioChrome,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    initial_tab: StudioTab,
) -> NavHandles {
    // Tab navigation synchronizer (row <-> tab resolution strictly via the maps below)
    let suppress_nav_signal = Rc::new(Cell::new(false));
    let row_tab_map: RowTabMap = Rc::new(RefCell::new(HashMap::new()));
    let tab_row_map: TabRowMap = Rc::new(RefCell::new(HashMap::new()));
    let hydrated_once = Rc::new(Cell::new(false));
    let pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>> =
        Rc::new(RefCell::new(None));
    let nav_history = Rc::new(RefCell::new(NavHistory::new(initial_tab)));
    let close_jump_slot: Rc<RefCell<Option<CloseJumpFn>>> = Rc::new(RefCell::new(None));
    let close_oobe_slot: Rc<RefCell<Option<CloseJumpFn>>> = Rc::new(RefCell::new(None));
    let coord_slot: Rc<RefCell<Option<DomainCoordinator>>> =
        Rc::new(RefCell::new(Some(coord.clone())));

    // Low-level tab switcher that updates visible stack page + rail selection WITHOUT pushing history
    // (used by internal locale/hydration rebuilds and Back/Forward history replay).
    let activate_tab_only_fn: Rc<dyn Fn(StudioTab)> = {
        let st_weak = chrome.stack.downgrade();
        let nl_weak = chrome.nav_list.downgrade();
        let active_ref = Rc::clone(&coord.active_tab);
        let hdr_lbl_weak = chrome.hdr_active_domain.downgrade();
        let hdr_box_weak = chrome.header_title_box.downgrade();
        let sup = Rc::clone(&suppress_nav_signal);
        let theme_ref = Rc::clone(&runtime.theme_state);
        let rows_ref = Rc::clone(&tab_row_map);

        Rc::new(move |tab: StudioTab| {
            {
                *active_ref.borrow_mut() = tab;
            }
            if let Some(st) = st_weak.upgrade()
                && st.child_by_name(tab.as_slug()).is_some()
            {
                st.set_visible_child_name(tab.as_slug());
            }
            let loc = theme_ref.borrow().locale;
            let desc = domain_descriptor(tab);
            if let Some(hdr_lbl) = hdr_lbl_weak.upgrade() {
                hdr_lbl.set_text(desc.title(loc));
                hdr_lbl.set_tooltip_text(Some(desc.subtitle(loc)));
            }
            if let Some(hdr_box) = hdr_box_weak.upgrade() {
                hdr_box.set_tooltip_text(Some(desc.subtitle(loc)));
            }
            let row_opt = rows_ref.borrow().get(&tab).cloned();
            if let (Some(nl), Some(row)) = (nl_weak.upgrade(), row_opt) {
                sup.set(true);
                nl.select_row(Some(&row));
                sup.set(false);
            }
        })
    };

    let sync_back_btn_fn: Rc<dyn Fn()> = {
        let btn_weak = chrome.hdr_back_btn.downgrade();
        let hist_ref = Rc::clone(&nav_history);
        let theme_ref = Rc::clone(&runtime.theme_state);
        Rc::new(move || {
            let Some(btn) = btn_weak.upgrade() else {
                return;
            };
            let loc = theme_ref.borrow().locale;
            let (can_back, prev_tab) = {
                let h = hist_ref.borrow();
                (h.can_go_back(), h.back_target().map(|loc_item| loc_item.tab))
            };
            btn.set_sensitive(can_back);
            if can_back {
                set_pointer(&btn);
            } else {
                btn.set_cursor_from_name(None);
            }
            let tip = format_back_button_tooltip(prev_tab, loc);
            btn.set_tooltip_text(Some(&tip));
            btn.update_property(&[gtk4::accessible::Property::Label(&tip)]);
        })
    };
    sync_back_btn_fn();

    let record_history_fn: RecordHistoryFn = {
        let hist_ref = Rc::clone(&nav_history);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        Rc::new(move |tab: StudioTab, card_id: Option<&str>| {
            hist_ref
                .borrow_mut()
                .push(tab, card_id.map(ToOwned::to_owned));
            sync_btn();
        })
    };

    let switch_tab_fn: Rc<dyn Fn(StudioTab)> = {
        let act = Rc::clone(&activate_tab_only_fn);
        let rec = Rc::clone(&record_history_fn);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        Rc::new(move |tab: StudioTab| {
            *pending_ref.borrow_mut() = None;
            rec(tab, None);
            act(tab);
        })
    };

    let navigate_card_fn: NavigateCardFn = {
        let act = Rc::clone(&activate_tab_only_fn);
        let hist_ref = Rc::clone(&nav_history);
        let sync_btn = Rc::clone(&sync_back_btn_fn);
        let coord_ref = Rc::clone(&coord_slot);
        let hydrated_ref = Rc::clone(&hydrated_once);
        let pending_ref = Rc::clone(&pending_post_hydrate_card);
        let close_slot = Rc::clone(&close_jump_slot);
        let close_oobe_s = Rc::clone(&close_oobe_slot);
        Rc::new(move |tab: StudioTab, card_id: &str, replace_initial: bool| {
            let close_fn = close_slot.borrow().clone();
            if let Some(close_fn) = close_fn {
                close_fn();
            }
            let close_oobe = close_oobe_s.borrow().clone();
            if let Some(close_oobe) = close_oobe {
                close_oobe();
            }
            {
                let mut h = hist_ref.borrow_mut();
                if replace_initial {
                    h.replace_current(tab, Some(card_id.to_string()));
                } else {
                    h.push(tab, Some(card_id.to_string()));
                }
            }
            act(tab);
            if !hydrated_ref.get() {
                *pending_ref.borrow_mut() = Some((tab, card_id.to_string()));
            }
            let coord_opt = coord_ref.borrow().clone();
            if let Some(coord_nav) = coord_opt {
                coord_nav.scroll_and_flash_card(card_id);
            }
            sync_btn();
        })
    };

    let hist = build_history_nav(
        &nav_history,
        &activate_tab_only_fn,
        &sync_back_btn_fn,
        &coord_slot,
        &hydrated_once,
        &pending_post_hydrate_card,
        &close_jump_slot,
    );

    {
        let gb = Rc::clone(&hist.go_back_fn);
        chrome.hdr_back_btn.connect_clicked(move |_| {
            let _ = gb();
        });
    }

    {
        let nav_hook = Rc::clone(&navigate_card_fn);
        *coord.navigate_card_hook.borrow_mut() = Some(Rc::new(move |tab, card_id| {
            nav_hook(tab, card_id, false);
        }));
    }

    {
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        let map = Rc::clone(&row_tab_map);
        chrome.nav_list.connect_row_selected(move |_, row_opt| {
            if sup.get() {
                return;
            }
            let tab_opt = row_opt.and_then(|row| map.borrow().get(&row.index()).copied());
            if let Some(tab) = tab_opt {
                sw(tab);
            }
        });
    }
    {
        // Keyboard activation (Enter/Space) on an already-selected row re-asserts the page;
        // header rows are non-activatable and absent from `map`, so they are ignored twice over.
        let sw = Rc::clone(&switch_tab_fn);
        let sup = Rc::clone(&suppress_nav_signal);
        let map = Rc::clone(&row_tab_map);
        chrome.nav_list.connect_row_activated(move |_, row| {
            if sup.get() {
                return;
            }
            let tab_opt = map.borrow().get(&row.index()).copied();
            if let Some(tab) = tab_opt {
                sw(tab);
            }
        });
    }

    NavHandles {
        suppress_nav_signal,
        row_tab_map,
        tab_row_map,
        hydrated_once,
        pending_post_hydrate_card,
        close_jump_slot,
        close_oobe_slot,
        coord_slot,
        activate_tab_only_fn,
        sync_back_btn_fn,
        record_history_fn,
        switch_tab_fn,
        navigate_card_fn,
        go_back_fn: hist.go_back_fn,
        go_forward_fn: hist.go_forward_fn,
        can_go_back_fn: hist.can_go_back_fn,
        can_go_forward_fn: hist.can_go_forward_fn,
        history_len_fn: hist.history_len_fn,
    }
}
