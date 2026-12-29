//! Hardware Lighting & Peripherals ("hardware-rgb-peripherals").
//! Discovery is passive. The separate lighting preview never transmits;
//! confirmed mouse operations require a fresh per-interface capability.

mod devices;
mod ene_section;
#[cfg(test)]
mod tests;

use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::{StudioInitialData, StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(in crate::domains::display_input) fn build_hardware_rgb_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "硬件灯效与外设", "Hardware Lighting & Peripherals"),
        Some(tr(
            loc,
            "预览灯效，查看鼠标权限并按需读取电量。重新扫描不会打开设备或更改权限。",
            "Preview lighting, check mouse access and request battery readings. Rescanning does not open devices or change permissions.",
        )),
    );

    let badge = gtk4::Label::new(None);
    actions.append(&badge);
    let rescan = make_pill_button(tr(loc, "重新扫描", "Rescan"), false);
    actions.append(&rescan);
    let mice = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.append(&mice);
    devices::bind(
        runtime,
        coord,
        &mice,
        &badge,
        &rescan,
        initial.hidraw_devices.as_deref(),
        loc,
    );

    // Construct this once. Recreating on every scan would accumulate theme callbacks.
    ene_section::build_ene_subsection(runtime, coord, &body, loc);
    card
}
