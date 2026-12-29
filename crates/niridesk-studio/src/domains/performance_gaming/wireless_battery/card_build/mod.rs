//! Single-flight passive refresh and links to explicitly reviewed controls.
//! No permission change, hardware command, or service activation is allowed.

mod copy;
mod kernel;
mod layout;
#[cfg(test)]
mod tests;
mod widgets;

use std::{cell::Cell, rc::Rc};

use gtk4::prelude::*;
use niridesk_ipc::StudioTab;
use niridesk_sys::probe_wireless_battery_snapshot;

use self::layout::build_card_layout;
use self::widgets::WeakCardWidgets;
use super::snapshot_render::render_wireless_battery_snapshot;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub fn build_wireless_battery_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let handles = build_card_layout(loc);
    kernel::bind(runtime, coord, &handles.kernel, loc);
    let jump = coord.clone();
    handles.controls.connect_clicked(move |_| {
        jump.navigate_to(StudioTab::DisplayInput, "hardware-rgb-peripherals");
    });
    let widgets = WeakCardWidgets::from_handles(&handles);
    let seq = Rc::new(Cell::new(0_u64));
    let invalid = seq.clone();
    handles
        .card
        .connect_destroy(move |_| invalid.set(invalid.get().wrapping_add(1)));
    let worker = coord.clone();
    let rt = runtime.clone();
    let refresh = move |button: &gtk4::Button| {
        if !button.is_sensitive() {
            return;
        }
        button.set_sensitive(false);
        let generation = seq.get().wrapping_add(1);
        seq.set(generation);
        let seq = seq.clone();
        let button = button.downgrade();
        let widgets = widgets.clone();
        worker.spawn_scoped(
            &rt,
            async { probe_wireless_battery_snapshot(None).await },
            move |snap| {
                if seq.get() != generation {
                    return;
                }
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                }
                if let Some(ui) = widgets.upgrade_for_render() {
                    render_wireless_battery_snapshot(&ui, &snap, loc);
                }
            },
        );
    };
    refresh(&handles.refresh_btn);
    handles.refresh_btn.connect_clicked(refresh);
    handles.card
}
