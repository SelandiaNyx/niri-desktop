//! Instant `Ctrl+K` command & setting jump overlay, digit shortcut mapping, and
//! visible search-entry discovery.
//!
//! - **Owns**: Thin facade re-exporting [`tab_for_digit_shortcut`] and
//!   [`install_ctrl_k_jump_overlay`] across:
//!   - `actions`: focus-safe close, hit execution, toggle, and scrim click dismissal.
//!   - `sanitize`: whitespace-first bounded Bidi/control sanitization for jump labels & queries.
//!   - `shortcuts`: digit shortcut mapping, visible `SearchEntry` discovery, key controllers,
//!     and pure selection/scroll arithmetic.
//!   - `view`: overlay widget construction, pure `tr()` copy helpers, row builders,
//!     list repopulation, and live locale refresh.
//! - **Does NOT own**: Jump catalog assembly or fuzzy scoring (`crate::search_jump`),
//!   window chrome (`window_build`), or navigation history (`nav_history`).
//! - **Safety & lifecycle invariants**:
//!   - All GTK closures capture `glib::WeakRef` widget handles so signal handlers cannot
//!     form strong reference cycles keeping the window or overlay alive after destroy.
//!   - Dynamic jump-list labels (e.g. live Niri keybinds) and programmatic seed queries are
//!     sanitized whitespace-first against control and Unicode Bidi/zero-width characters.

mod actions;
mod applications;
mod sanitize;
mod selection;
mod shortcuts;
mod view;

#[cfg(test)]
mod application_tests;
#[cfg(test)]
mod interaction_tests;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_ipc::StudioTab;

use super::nav_history::{
    CloseJumpFn, NavigateCardFn, RecordHistoryFn, RefreshJumpLocaleFn, ToggleJumpFn,
};
use crate::domains::DomainCoordinator;
use crate::search_jump::JumpItem;

#[cfg(test)]
pub(crate) use shortcuts::tab_for_digit_shortcut;

/// Build and attach the `Ctrl+K` jump overlay plus entry/window keyboard controllers.
// Single internal call site (`window_build`); wires 15 distinct overlay/navigation/hydration handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn install_ctrl_k_jump_overlay(
    window: &libadwaita::ApplicationWindow,
    overlay_host: &gtk4::Overlay,
    stack: &gtk4::Stack,
    catalog: &Rc<RefCell<Vec<JumpItem>>>,
    applications: &Rc<crate::runtime::applications::Library>,
    coord: &DomainCoordinator,
    theme_state: &Rc<RefCell<crate::runtime::ActiveThemeConfig>>,
    activate_tab_fn: Rc<dyn Fn(StudioTab)>,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    navigate_card_fn: NavigateCardFn,
    record_history_fn: RecordHistoryFn,
    go_back_fn: Rc<dyn Fn() -> bool>,
    go_forward_fn: Rc<dyn Fn() -> bool>,
    hydrated_once: Rc<Cell<bool>>,
    pending_post_hydrate_card: Rc<RefCell<Option<(StudioTab, String)>>>,
) -> (ToggleJumpFn, RefreshJumpLocaleFn, CloseJumpFn) {
    let (init_loc, reduced_motion) = {
        let cfg = theme_state.borrow();
        (cfg.locale, cfg.reduced_motion)
    };

    let widgets = view::build_overlay_widgets(overlay_host, init_loc, reduced_motion);
    let state = actions::JumpOverlayState::new(Rc::clone(applications));

    let close_jump = actions::build_close_fn(&widgets, &state);
    actions::install_scrim_click_dismiss(&widgets, &close_jump);

    let repopulate_jump_list = view::build_repopulate_fn(catalog, &widgets, &state, theme_state);
    let execute_hit = actions::build_execute_hit_fn(
        &widgets,
        &state,
        coord,
        activate_tab_fn,
        navigate_card_fn,
        record_history_fn,
        hydrated_once,
        pending_post_hydrate_card,
        Rc::clone(&repopulate_jump_list),
    );

    let sync =
        selection::wire_activation_signals(&widgets, &state, &repopulate_jump_list, &execute_hit);
    shortcuts::install_entry_key_controller(&widgets, &state, &close_jump, &sync);

    let refresh_locale_fn = view::build_refresh_locale_fn(&widgets, &repopulate_jump_list);
    let toggle_fn = actions::build_toggle_fn(
        window,
        &widgets,
        &state,
        theme_state,
        &repopulate_jump_list,
        &close_jump,
    );

    shortcuts::install_window_key_controller(
        window,
        &widgets,
        Rc::clone(&coord.active_oobe),
        stack,
        &toggle_fn,
        &close_jump,
        switch_tab_fn,
        go_back_fn,
        go_forward_fn,
    );

    (toggle_fn, refresh_locale_fn, close_jump)
}
