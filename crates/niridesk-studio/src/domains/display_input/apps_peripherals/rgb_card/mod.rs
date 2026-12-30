//! Hardware Lighting & Peripherals ("hardware-rgb-peripherals").
//! Only the explicit mouse check can start HID discovery. The lighting
//! preview is independent. No global snapshot holds device identities.

mod devices;
mod ene_section;
#[cfg(test)]
mod tests;

use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(in crate::domains::display_input) fn build_hardware_rgb_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "硬件灯效与外设", "Hardware Lighting & Peripherals"),
        Some(tr(
            loc,
            "灯效预览无需扫描。检查鼠标会读取键盘、鼠标等外设的识别信息和权限，读取电量需另行确认。",
            "Preview lighting without scanning. Checking the mouse reads details and permissions for connected devices, including keyboards. Battery readings require separate confirmation.",
        )),
    );

    let badge = gtk4::Label::new(None);
    actions.append(&badge);
    let rescan = make_pill_button(tr(loc, "检查鼠标", "Check mouse"), false);
    actions.append(&rescan);
    let mice = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.append(&mice);
    devices::bind(
        runtime,
        coord,
        &mice,
        &badge,
        &rescan,
        niridesk_rgb::probe_hidraw_devices,
        loc,
    );

    // Construct this once. Recreating on every scan would accumulate theme callbacks.
    ene_section::build_ene_subsection(runtime, coord, &body, loc);
    card
}
