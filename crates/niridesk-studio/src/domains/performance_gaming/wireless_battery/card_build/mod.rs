//! Thin facade for the `"perf-wireless-battery"` GTK4 card builder.
//!
//! - **Owns**: Assembling layout widgets, downgrading all captured widgets to `glib::WeakRef`,
//!   wiring Polkit/refresh handlers, clearing the refresh slot on `card.connect_destroy`, and
//!   kicking off the initial asynchronous probe.
//! - **Submodules**:
//!   - `layout`: static widget tree construction for card header and Sections A/B/C.
//!   - `widgets`: `WeakCardWidgets` (`glib::WeakRef` bundle) and shared slot/switch helpers.
//!   - `sanitize`: whitespace-first bounded Bidi/control sanitization for Polkit error toasts.
//!   - `copy`: pure single-language `tr()` copy helpers for card chrome, dialogs, and toasts.
//!   - `actions`: async refresh runner, udev install handler, and BlueZ switch Polkit wiring.
//!   - `tests`: headless unit tests for sanitization and single-language copy purity.
//! - **Does NOT own**: snapshot DOM rendering (`super::snapshot_render`) or severity/label copy
//!   shared across Studio (`super::copy_helpers`).

mod actions;
mod copy;
mod layout;
mod sanitize;
#[cfg(test)]
mod tests;
mod widgets;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_sys::WirelessBatterySnapshot;

use self::actions::{
    RefreshSlot, build_refresh_runner, build_udev_install_handler, wire_bluez_switch,
};
use self::layout::build_card_layout;
use self::widgets::WeakCardWidgets;
use super::snapshot_render::render_wireless_battery_snapshot;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Build Card `"perf-wireless-battery"` at the TOP of Domain 6 Sub-Tab `"power-usb"`.
pub fn build_wireless_battery_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let handles = build_card_layout(loc, runtime.read_only_mode);
    let weak_widgets = WeakCardWidgets::from_handles(&handles);

    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_slot_weak = Rc::downgrade(&refresh_slot);
    let busy_polkit = Rc::new(Cell::new(false));
    let probing = Rc::new(Cell::new(false));
    let syncing_bluez = Rc::new(Cell::new(false));

    let install_udev_with_refresh = build_udev_install_handler(
        runtime,
        coord,
        loc,
        Rc::clone(&busy_polkit),
        refresh_slot_weak.clone(),
        handles.udev_btn.downgrade(),
    );

    let apply_snapshot: Rc<dyn Fn(&WirelessBatterySnapshot)> = {
        let rt_c = runtime.clone();
        let sync_bz = Rc::clone(&syncing_bluez);
        let busy_c = Rc::clone(&busy_polkit);
        let install_fn = Rc::clone(&install_udev_with_refresh);
        let widgets_w = weak_widgets;

        Rc::new(move |snap: &WirelessBatterySnapshot| {
            let Some(widgets) = widgets_w.upgrade_for_render(
                rt_c.clone(),
                Rc::clone(&sync_bz),
                Rc::clone(&busy_c),
                Rc::clone(&install_fn),
            ) else {
                return;
            };
            render_wireless_battery_snapshot(&widgets, snap, loc);
        })
    };

    let run_refresh = build_refresh_runner(
        runtime,
        coord,
        apply_snapshot,
        probing,
        handles.refresh_btn.downgrade(),
    );
    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));

    {
        let slot_clear = Rc::clone(&refresh_slot);
        handles.card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        handles.refresh_btn.connect_clicked(move |_| rf());
    }

    wire_bluez_switch(
        &handles.bluez_switch,
        runtime,
        coord,
        loc,
        syncing_bluez,
        busy_polkit,
        refresh_slot_weak,
    );

    {
        let inst = Rc::clone(&install_udev_with_refresh);
        handles.udev_btn.connect_clicked(move |_| inst(None));
    }

    run_refresh();
    handles.card
}
