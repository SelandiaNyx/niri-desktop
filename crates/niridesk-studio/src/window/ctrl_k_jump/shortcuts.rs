//! Digit-shortcut mapping, visible search-entry discovery, pure selection/scroll helpers,
//! and capture-phase keyboard controllers for the `Ctrl+K` jump overlay.
//!
//! - **Owns**: `tab_for_digit_shortcut`, `find_visible_search_entry`,
//!   `next_selection_index`, `compute_row_scroll_target`, `install_entry_key_controller`,
//!   and `install_window_key_controller`.
//! - **Does NOT own**: Widget construction (`view`), overlay open/close/hit actions (`actions`),
//!   or catalog ranking (`crate::search_jump`).
//! - **Focus & lifecycle invariant**:
//!   - All controllers capture `glib::WeakRef` handles to widgets.
//!   - `Alt+Home` (not `Ctrl+Home`) switches to Overview so `TextView` config editors retain
//!     standard document-start navigation.

use std::cell::Cell;
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;

use super::actions::JumpOverlayState;
use super::view::OverlayWidgets;
use crate::window::nav_history::{CloseJumpFn, ToggleJumpFn};

/// Map top-row and numpad digits (`1..=9`, `0`) to Studio's 10 domain tabs.
pub(crate) fn tab_for_digit_shortcut(keyval: gdk4::Key) -> Option<StudioTab> {
    match keyval {
        gdk4::Key::_1 | gdk4::Key::KP_1 => Some(StudioTab::Appearance),
        gdk4::Key::_2 | gdk4::Key::KP_2 => Some(StudioTab::Wallpapers),
        gdk4::Key::_3 | gdk4::Key::KP_3 => Some(StudioTab::DisplayInput),
        gdk4::Key::_4 | gdk4::Key::KP_4 => Some(StudioTab::AudioCapture),
        gdk4::Key::_5 | gdk4::Key::KP_5 => Some(StudioTab::NetworkRemote),
        gdk4::Key::_6 | gdk4::Key::KP_6 => Some(StudioTab::PerformanceGaming),
        gdk4::Key::_7 | gdk4::Key::KP_7 => Some(StudioTab::StorageServices),
        gdk4::Key::_8 | gdk4::Key::KP_8 => Some(StudioTab::PackagesSecurity),
        gdk4::Key::_9 | gdk4::Key::KP_9 => Some(StudioTab::NotificationsKeybinds),
        gdk4::Key::_0 | gdk4::Key::KP_0 => Some(StudioTab::ConfigsAudit),
        _ => None,
    }
}

/// Depth-first search for the first visible, sensitive `SearchEntry` under `root`.
pub(super) fn find_visible_search_entry(root: &gtk4::Widget) -> Option<gtk4::SearchEntry> {
    // Stack keeps hidden pages visible as properties, and can even keep
    // the outgoing one mapped during a crossfade. Follow its live child.
    if !root.is_mapped()
        || !root.is_visible()
        || !root.is_child_visible()
        || !root.is_sensitive()
        || !root.can_focus()
    {
        return None;
    }
    if let Some(stack) = root.downcast_ref::<gtk4::Stack>() {
        return stack
            .visible_child()
            .as_ref()
            .and_then(find_visible_search_entry);
    }
    if let Some(revealer) = root.downcast_ref::<gtk4::Revealer>()
        && !revealer.reveals_child()
    {
        return None;
    }
    // GtkSearchEntry may delegate focus to its internal GtkText.
    if let Some(se) = root.downcast_ref::<gtk4::SearchEntry>() {
        return Some(se.clone());
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_visible_search_entry(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// Compute the next selected row index with wrap-around when stepping Up/Down.
///
/// Returns `None` when `len == 0`. Negative/unselected `current` values normalize to `0`
/// before stepping so pressing Up/Down on an unselected list behaves deterministically.
pub(super) fn next_selection_index(current: i32, len: usize, down: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len_isize = isize::try_from(len).ok()?;
    let cur = if current < 0 {
        0_isize
    } else {
        (current as isize).rem_euclid(len_isize)
    };
    let delta = if down { 1_isize } else { -1_isize };
    usize::try_from((cur + delta).rem_euclid(len_isize)).ok()
}

/// Compute a new vertical scroll adjustment value to bring a row into view, or `None` if it
/// already fits within `[view_top, view_top + page_size]`.
pub(super) fn compute_row_scroll_target(
    row_top: f64,
    row_height: f64,
    view_top: f64,
    page_size: f64,
) -> Option<f64> {
    if !row_top.is_finite()
        || !row_height.is_finite()
        || !view_top.is_finite()
        || !page_size.is_finite()
    {
        return None;
    }
    let row_bottom = row_top + row_height.max(0.0);
    let view_bottom = view_top + page_size;
    if !row_bottom.is_finite() || !view_bottom.is_finite() {
        return None;
    }
    if row_top < view_top {
        Some(row_top.max(0.0))
    } else if row_bottom > view_bottom && page_size > 0.0 {
        // Clamp to `row_top` so oversized rows (`row_height > page_size`) align their header at
        // the top of the viewport instead of scrolling their start out of view.
        let target = (row_bottom - page_size).min(row_top).max(0.0);
        (target > view_top).then_some(target)
    } else {
        None
    }
}

/// Install Up/Down/Escape navigation on the overlay's `SearchEntry`.
pub(super) fn install_entry_key_controller(
    widgets: &OverlayWidgets,
    state: &JumpOverlayState,
    close_jump: &CloseJumpFn,
    sync: &Rc<dyn Fn()>,
) {
    let sync = Rc::clone(sync);
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let list_w = widgets.results_list.downgrade();
    let scroll_w = widgets.results_scroll.downgrade();
    let close_esc = Rc::clone(close_jump);
    let hits_ref = Rc::clone(&state.current_hits);

    key_ctrl.connect_key_pressed(move |_, keyval, _, _| {
        if keyval == gdk4::Key::Escape {
            close_esc();
            return glib::Propagation::Stop;
        }
        if matches!(
            keyval,
            gdk4::Key::Down | gdk4::Key::Up | gdk4::Key::KP_Down | gdk4::Key::KP_Up
        ) {
            sync();
            let (Some(list_now), Some(scroll_now)) = (list_w.upgrade(), scroll_w.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            let len = hits_ref.borrow().len();
            let cur = list_now.selected_row().map_or(0, |r| r.index());
            if let Some(next_idx) = next_selection_index(
                cur,
                len,
                matches!(keyval, gdk4::Key::Down | gdk4::Key::KP_Down),
            ) && let Ok(next_i32) = i32::try_from(next_idx)
                && let Some(row) = list_now.row_at_index(next_i32)
            {
                list_now.select_row(Some(&row));
                if let Some(bounds) = row.compute_bounds(&list_now) {
                    let vadj = scroll_now.vadjustment();
                    if let Some(target) = compute_row_scroll_target(
                        f64::from(bounds.y()),
                        f64::from(bounds.height()),
                        vadj.value(),
                        vadj.page_size(),
                    ) {
                        vadj.set_value(target);
                    }
                }
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });

    widgets.search_entry.add_controller(key_ctrl);
}

/// Install global window shortcuts (`Ctrl+K`, `Ctrl+F`, `Ctrl+1..0`, `Alt+1..0`,
/// `Alt+Left/Right`, `Alt+Home`, `Escape`).
// Single internal call site (`ctrl_k_jump::mod`); wires 8 window/overlay/navigation handles for global shortcuts.
#[allow(clippy::too_many_arguments)]
pub(super) fn install_window_key_controller(
    window: &libadwaita::ApplicationWindow,
    widgets: &OverlayWidgets,
    welcome_open: Rc<Cell<bool>>,
    stack: &gtk4::Stack,
    toggle_fn: &ToggleJumpFn,
    close_jump: &CloseJumpFn,
    switch_tab_fn: Rc<dyn Fn(StudioTab)>,
    go_back_fn: Rc<dyn Fn() -> bool>,
    go_forward_fn: Rc<dyn Fn() -> bool>,
) {
    let win_keys = gtk4::EventControllerKey::new();
    win_keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let tj = Rc::clone(toggle_fn);
    let close_w = Rc::clone(close_jump);
    let scrim_w = widgets.scrim.downgrade();
    let entry_w = widgets.search_entry.downgrade();
    let stack_w = stack.downgrade();
    let window_w = window.downgrade();

    win_keys.connect_key_pressed(move |_, keyval, _, state| {
        // Navigation belongs to the topmost sheet. Removing the active
        // window row on refresh can temporarily leave it without a focus
        // widget, so route Escape here even during that gap.
        if let Some(dialog) = window_w.upgrade().and_then(|w| w.visible_dialog()) {
            if keyval == gdk4::Key::Escape && dialog.has_css_class("nd-app-editor") {
                let _ = dialog.close();
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        // The welcome overlay sits above this jump overlay. Routing
        // keyboard input behind it could execute a command out of view.
        if welcome_open.get() {
            return glib::Propagation::Proceed;
        }
        let ctrl = state.contains(gdk4::ModifierType::CONTROL_MASK);
        let alt = state.contains(gdk4::ModifierType::ALT_MASK);
        let super_mod = state.contains(gdk4::ModifierType::SUPER_MASK);
        let scrim_vis = scrim_w.upgrade().is_some_and(|s| s.is_visible());

        if ctrl && !alt && !super_mod && (keyval == gdk4::Key::k || keyval == gdk4::Key::K) {
            tj(None);
            return glib::Propagation::Stop;
        }
        if ctrl && !alt && !super_mod && (keyval == gdk4::Key::f || keyval == gdk4::Key::F) {
            if scrim_vis {
                if let Some(entry) = entry_w.upgrade() {
                    let _ = entry.grab_focus();
                }
            } else if !stack_w
                .upgrade()
                .and_then(|stack| stack.visible_child())
                .and_then(|page| find_visible_search_entry(&page))
                .is_some_and(|entry| entry.grab_focus())
            {
                tj(None);
            }
            return glib::Propagation::Stop;
        }
        if keyval == gdk4::Key::Escape && scrim_vis {
            close_w();
            return glib::Propagation::Stop;
        }
        if ((ctrl && !alt) || (alt && !ctrl))
            && !super_mod
            && !scrim_vis
            && let Some(t) = tab_for_digit_shortcut(keyval)
        {
            switch_tab_fn(t);
            return glib::Propagation::Stop;
        }
        if alt && !ctrl && !super_mod && !scrim_vis {
            if keyval == gdk4::Key::Left || keyval == gdk4::Key::KP_Left {
                let _ = go_back_fn();
                return glib::Propagation::Stop;
            }
            if keyval == gdk4::Key::Right || keyval == gdk4::Key::KP_Right {
                let _ = go_forward_fn();
                return glib::Propagation::Stop;
            }
        }
        // `Alt+Home` -> Overview. Deliberately NOT `Ctrl+Home`, which text editors (config
        // editor `TextView`) need for "jump to document start".
        if alt
            && !ctrl
            && !super_mod
            && !scrim_vis
            && (keyval == gdk4::Key::Home || keyval == gdk4::Key::KP_Home)
        {
            switch_tab_fn(StudioTab::Home);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });

    window.add_controller(win_keys);
}
