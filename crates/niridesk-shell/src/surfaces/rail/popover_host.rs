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
//! - Always verifies `gtk4_layer_shell::is_supported()` so offscreen unit tests remain safe.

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

/// Dismiss and unparent any active `Spatial Rail` popover before presenting a replacement, always
/// restoring `KeyboardMode::None` on the previous owning island window.
pub(in crate::surfaces) fn retire_existing_popover(slot: &ActiveRailPopoverSlot) {
    if let Some((old, old_win)) = slot.borrow_mut().take() {
        if gtk4_layer_shell::is_supported() && old_win.keyboard_mode() != KeyboardMode::None {
            old_win.set_keyboard_mode(KeyboardMode::None);
        }
        old.popdown();
        // Defer `unparent()` out of synchronous hide/crossing dispatch to prevent GTK4
        // `GDK_IS_SURFACE` assertions on closing layer-shell popovers (GTK issue #5844).
        glib::idle_add_local_once(move || {
            if old.parent().is_some() && !old.is_visible() {
                old.unparent();
            }
        });
    }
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
    let slot_cleanup = Rc::clone(slot);
    let win_cleanup = rail_window.clone();
    popover.connect_closed(move |pop| {
        let matches_self = slot_cleanup
            .borrow()
            .as_ref()
            .is_some_and(|(cur, _)| cur == pop);
        if matches_self {
            let _ = slot_cleanup.borrow_mut().take();
            if gtk4_layer_shell::is_supported() && win_cleanup.keyboard_mode() != KeyboardMode::None
            {
                win_cleanup.set_keyboard_mode(KeyboardMode::None);
            }
        }
        let pop_unparent = pop.clone();
        glib::idle_add_local_once(move || {
            if pop_unparent.parent().is_some() && !pop_unparent.is_visible() {
                pop_unparent.unparent();
            }
        });
    });
    *slot.borrow_mut() = Some((popover.clone(), rail_window.clone()));
    if gtk4_layer_shell::is_supported() && rail_window.keyboard_mode() != KeyboardMode::OnDemand {
        rail_window.set_keyboard_mode(KeyboardMode::OnDemand);
    }
    popover.popup();
}
