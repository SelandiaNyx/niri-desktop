//! Bounded Back/Forward history replay closures and capture-phase mouse side-button
//! navigation (buttons 8 & 9) for `niridesk-studio`.
//!
//! - **Owns**: `replay_history_target`, `go_back_fn`, `go_forward_fn`, history capability
//!   queries, and `install_mouse_nav`.
//! - **Does NOT own**: `NavHistory` storage (`nav_history`) or rail/tab selection wiring
//!   (`navigation`).
//! - **Safety & cycle-prevention invariants**:
//!   - Reads `DomainCoordinator` through `coord_slot` (cleared on `window::destroy`) so
//!     `hdr_back_btn` and `mouse_nav` closures cannot pin the widget tree alive.
//!   - Clones `close_jump_slot` out of its `RefCell` before invoking to stay re-entrancy safe.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;

use crate::domains::DomainCoordinator;
use crate::window::nav_history::{CloseJumpFn, NavHistory, NavLocation};

/// Back/Forward replay and query closures built from the shared navigation state.
pub(super) struct HistoryNavFns {
    pub(super) go_back_fn: Rc<dyn Fn() -> bool>,
    pub(super) go_forward_fn: Rc<dyn Fn() -> bool>,
    pub(super) can_go_back_fn: Rc<dyn Fn() -> bool>,
    pub(super) can_go_forward_fn: Rc<dyn Fn() -> bool>,
    pub(super) history_len_fn: Rc<dyn Fn() -> usize>,
}

/// Build the Back/Forward replay closures sharing `nav_history` and the destroy-cleared `coord_slot`.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_history_nav(
    nav_history: &Rc<RefCell<NavHistory>>,
    activate_tab_only_fn: &Rc<dyn Fn(StudioTab)>,
    sync_back_btn_fn: &Rc<dyn Fn()>,
    coord_slot: &Rc<RefCell<Option<DomainCoordinator>>>,
    hydrated_once: &Rc<Cell<bool>>,
    pending_post_hydrate_card: &Rc<RefCell<Option<(StudioTab, String)>>>,
    close_jump_slot: &Rc<RefCell<Option<CloseJumpFn>>>,
) -> HistoryNavFns {
    let replay_history_target = {
        let act = Rc::clone(activate_tab_only_fn);
        let coord_ref = Rc::clone(coord_slot);
        let hydrated_ref = Rc::clone(hydrated_once);
        let pending_ref = Rc::clone(pending_post_hydrate_card);
        let close_slot = Rc::clone(close_jump_slot);
        Rc::new(move |target: NavLocation| {
            let close_fn = close_slot.borrow().clone();
            if let Some(close_fn) = close_fn {
                close_fn();
            }
            act(target.tab);
            if !hydrated_ref.get() {
                *pending_ref.borrow_mut() =
                    target.card_id.as_ref().map(|c| (target.tab, c.clone()));
            }
            if let Some(ref cid) = target.card_id {
                let coord_opt = coord_ref.borrow().clone();
                if let Some(coord_rep) = coord_opt {
                    coord_rep.scroll_and_flash_card(cid);
                }
            }
        })
    };

    let go_back_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(nav_history);
        let replay = Rc::clone(&replay_history_target);
        let sync_btn = Rc::clone(sync_back_btn_fn);
        Rc::new(move || {
            let target = {
                let mut h = hist_ref.borrow_mut();
                if h.replaying {
                    None
                } else if let Some(loc_entry) = h.go_back() {
                    h.replaying = true;
                    Some(loc_entry)
                } else {
                    None
                }
            };
            let Some(loc_entry) = target else {
                return false;
            };
            replay(loc_entry);
            hist_ref.borrow_mut().replaying = false;
            sync_btn();
            true
        })
    };

    let go_forward_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(nav_history);
        let replay = Rc::clone(&replay_history_target);
        let sync_btn = Rc::clone(sync_back_btn_fn);
        Rc::new(move || {
            let target = {
                let mut h = hist_ref.borrow_mut();
                if h.replaying {
                    None
                } else if let Some(loc_entry) = h.go_forward() {
                    h.replaying = true;
                    Some(loc_entry)
                } else {
                    None
                }
            };
            let Some(loc_entry) = target else {
                return false;
            };
            replay(loc_entry);
            hist_ref.borrow_mut().replaying = false;
            sync_btn();
            true
        })
    };

    let can_go_back_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(nav_history);
        Rc::new(move || hist_ref.borrow().can_go_back())
    };
    let can_go_forward_fn: Rc<dyn Fn() -> bool> = {
        let hist_ref = Rc::clone(nav_history);
        Rc::new(move || hist_ref.borrow().can_go_forward())
    };
    let history_len_fn: Rc<dyn Fn() -> usize> = {
        let hist_ref = Rc::clone(nav_history);
        Rc::new(move || hist_ref.borrow().len())
    };

    HistoryNavFns {
        go_back_fn,
        go_forward_fn,
        can_go_back_fn,
        can_go_forward_fn,
        history_len_fn,
    }
}

/// Bind Mouse Back / Forward side buttons (button 8 & button 9) via a Capture-phase `GestureClick`.
pub(super) fn install_mouse_nav(
    window: &libadwaita::ApplicationWindow,
    go_back_fn: &Rc<dyn Fn() -> bool>,
    go_forward_fn: &Rc<dyn Fn() -> bool>,
    close_jump_fn: &CloseJumpFn,
) {
    let mouse_nav = gtk4::GestureClick::new();
    mouse_nav.set_button(0);
    mouse_nav.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let gb = Rc::clone(go_back_fn);
    let gf = Rc::clone(go_forward_fn);
    let close_j = Rc::clone(close_jump_fn);
    mouse_nav.connect_pressed(move |ctrl, _n_press, _x, _y| match ctrl.current_button() {
        8 => {
            ctrl.set_state(gtk4::EventSequenceState::Claimed);
            close_j();
            let _ = gb();
        }
        9 => {
            ctrl.set_state(gtk4::EventSequenceState::Claimed);
            close_j();
            let _ = gf();
        }
        _ => {}
    });
    window.add_controller(mouse_nav);
}
