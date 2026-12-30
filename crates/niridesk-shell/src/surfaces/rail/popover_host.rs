//! Shared popover lifecycle and accessibility tooltip helpers for `Spatial Rail`.
//!
//! ## What This Module Owns
//! - [`set_accessible_tooltip`]: synchronizes visual hover tooltips and screen-reader labels.
//! - [`ActiveRailPopoverSlot`], [`retire_existing_popover`], and [`present_rail_popover`]:
//!   ensures at most one rail popover is open across all 5 island windows, raises
//!   `KeyboardMode::OnDemand` only while open, and restores `KeyboardMode::None` on dismissal.
//!
//! ## What This Module Does Not Own
//! - Standalone Layer-Shell tray menus used when `niridesk-stage` suspends GTK4 rail islands
//!   (owned by `sni_tray_ui`).
//! - Cast quick menu overlay lifecycle (owned by `cast_menu`).
//!
//! ## Safety & GTK4 Invariants
//! - Deferred `unparent()` via `glib::idle_add_local_once` keeps closing popovers out of
//!   synchronous hide/crossing dispatch to avoid GTK4 `GDK_IS_SURFACE` assertions (GTK #5844).
//! - Always verifies `crate::wayland_bridge::layer_shell_supported()` so offscreen unit tests remain safe.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};

/// Apply both visual hover tooltip and screen-reader accessible label to a rail control widget.
pub(in crate::surfaces) fn set_accessible_tooltip(widget: &impl IsA<gtk4::Widget>, tip: &str) {
    let w = widget.as_ref();
    w.set_tooltip_text(Some(tip));
    w.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Shared active popover slot storing both the live `Popover` and the owning island window so
/// retiring a popover across islands never leaks `KeyboardMode::OnDemand` on the previous island.
pub(in crate::surfaces) type ActiveRailPopoverSlot =
    Rc<RefCell<Option<(gtk4::Popover, gtk4::ApplicationWindow)>>>;

/// GTK can emit `closed` synchronously inside `popdown`. A RefMut in
/// an `if let` scrutinee would survive through the callback, which reads
/// this same slot. Take ownership before calling any window code.
fn dismiss_previous<T>(slot: &RefCell<Option<T>>, dismiss: impl FnOnce(T)) {
    if let Some(previous) = slot.take() {
        dismiss(previous);
    }
}

fn set_menu_keyboard_mode(window: &gtk4::ApplicationWindow, mode: KeyboardMode) {
    // A compositor may offer layer shell even when this window has no
    // layer role. Querying the mode on a regular GtkWindow is invalid.
    if crate::wayland_bridge::layer_shell_supported()
        && window.is_layer_window()
        && window.keyboard_mode() != mode
    {
        window.set_keyboard_mode(mode);
    }
}

/// Dismiss and unparent any active `Spatial Rail` popover before presenting a replacement, always
/// restoring `KeyboardMode::None` on the previous owning island window.
pub(in crate::surfaces) fn retire_existing_popover(slot: &ActiveRailPopoverSlot) {
    dismiss_previous(slot, |(old, old_win)| {
        set_menu_keyboard_mode(&old_win, KeyboardMode::None);
        old.popdown();
        defer_unparent(&old);
    });
}

fn defer_unparent(popover: &gtk4::Popover) {
    // Stay outside synchronous hide/crossing dispatch (GTK issue #5844).
    let weak = popover.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(pop) = weak.upgrade()
            && pop.parent().is_some()
            && !pop.is_visible()
        {
            pop.unparent();
        }
    });
}

/// Parent `popover` onto `anchor_widget`, temporarily raise Layer-Shell `KeyboardMode::OnDemand`
/// while open, and restore `KeyboardMode::None` on dismissal so normal clicks never steal focus.
pub(in crate::surfaces) fn present_rail_popover(
    popover: &gtk4::Popover,
    anchor_widget: &impl IsA<gtk4::Widget>,
    rail_window: &gtk4::ApplicationWindow,
    slot: &ActiveRailPopoverSlot,
) {
    popover.set_parent(anchor_widget);
    let slot_weak = Rc::downgrade(slot);
    popover.connect_closed(move |pop| {
        if let Some(slot_cleanup) = slot_weak.upgrade() {
            // An explicit retirement already took the old menu and owns
            // its cleanup. A late close must not reset a successor's mode.
            let previous = slot_cleanup
                .borrow_mut()
                .take_if(|(current, _)| current == pop);
            let Some((_, window)) = previous else {
                return;
            };
            set_menu_keyboard_mode(&window, KeyboardMode::None);
        }
        defer_unparent(pop);
    });
    *slot.borrow_mut() = Some((popover.clone(), rail_window.clone()));
    set_menu_keyboard_mode(rail_window, KeyboardMode::OnDemand);
    popover.popup();
}

#[cfg(test)]
#[test]
fn synchronous_closed_can_inspect_the_slot_and_open_a_successor() {
    let slot = RefCell::new(Some(1));
    dismiss_previous(&slot, |old| {
        assert_eq!(old, 1);
        assert!(slot.borrow().is_none());
        dismiss_previous(&slot, |_| panic!("duplicate dismissal"));
        slot.replace(Some(2));
    });
    assert_eq!(slot.take(), Some(2));
}
