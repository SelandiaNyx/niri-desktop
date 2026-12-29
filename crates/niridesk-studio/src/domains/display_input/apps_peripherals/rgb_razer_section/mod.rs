//! Per-interface mouse settings. Controls begin hidden until the user
//! confirms an explicit read. No status command is sent during construction,
//! page changes, permission checks, refresh, or read-only preview.

mod actions;
mod controls;
mod copy_and_math;

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{HidrawDeviceInfo, PollingRate};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    format_razer_battery_badge, format_razer_status_badge, razer_udev_permission_hint,
};
use crate::domains::{DomainCoordinator, build_group_label, build_list, set_badge_state};
use crate::runtime::StudioRuntime;

use actions::wire_razer_actions;
use controls::{build_razer_controls, wire_razer_reactive_bindings};
use copy_and_math::{
    DEFAULT_RAZER_DPI, DEFAULT_RAZER_IDLE_SECS, DEFAULT_RAZER_POLLING, needs_udev_hint,
};

/// Shared mutable UI selection state owned by the Razer subsection closures.
#[derive(Clone)]
pub(super) struct RazerSharedState {
    pub(super) dpi: Rc<Cell<u16>>,
    pub(super) polling: Rc<Cell<PollingRate>>,
    pub(super) sleep_secs: Rc<Cell<u16>>,
    pub(super) suppress_ui: Rc<Cell<bool>>,
}

impl RazerSharedState {
    fn new() -> Self {
        Self {
            dpi: Rc::new(Cell::new(DEFAULT_RAZER_DPI)),
            polling: Rc::new(Cell::new(DEFAULT_RAZER_POLLING)),
            sleep_secs: Rc::new(Cell::new(DEFAULT_RAZER_IDLE_SECS)),
            suppress_ui: Rc::new(Cell::new(false)),
        }
    }
}

/// Build and append the Razer DeathAdder V3 HyperSpeed (`1532:00c4` or `1532:00c5`) subsection under `rgb_body`.
pub(super) fn build_razer_subsection(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    rgb_body: &gtk4::Box,
    device: &HidrawDeviceInfo,
    loc: UiLocale,
) {
    let Some(target) = device.control.as_ref() else {
        return;
    };
    let access = Some(device.permissions.status);
    let razer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let razer_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_title = build_group_label(tr(
        loc,
        "Razer 炼狱蝰蛇 V3 极速版",
        "Razer DeathAdder V3 HyperSpeed",
    ));
    razer_title.set_hexpand(true);

    let (batt_kind, batt_txt) = format_razer_battery_badge(None, access, loc);
    let razer_batt_badge = gtk4::Label::new(None);
    set_badge_state(&razer_batt_badge, batt_kind, &batt_txt);
    razer_batt_badge.add_css_class("nd-tabular");

    let (rz_kind, rz_txt, rz_tip) = format_razer_status_badge(Some(device), loc);
    let razer_status_badge = gtk4::Label::new(None);
    set_badge_state(&razer_status_badge, rz_kind, &rz_txt);
    razer_status_badge.set_tooltip_text(Some(&rz_tip));

    razer_hdr.append(&razer_title);
    razer_hdr.append(&razer_batt_badge);
    razer_hdr.append(&razer_status_badge);
    razer_box.append(&razer_hdr);
    let identity = gtk4::Label::new(Some(&target.label()));
    identity.add_css_class("nd-user-content");
    identity.add_css_class("nd-caption");
    identity.set_xalign(0.0);
    razer_box.append(&identity);

    let razer_udev_hint = gtk4::Label::new(Some(razer_udev_permission_hint(loc)));
    razer_udev_hint.add_css_class("nd-badge");
    razer_udev_hint.add_css_class("nd-badge-warn");
    razer_udev_hint.set_halign(gtk4::Align::Start);
    razer_udev_hint.set_wrap(true);
    razer_udev_hint.set_xalign(0.0);
    razer_udev_hint.set_visible(needs_udev_hint(access));
    razer_box.append(&razer_udev_hint);

    let razer_list = build_list();
    let state = RazerSharedState::new();
    let built = build_razer_controls(runtime, &razer_list, &state, access, loc);

    razer_box.append(&razer_list);
    rgb_body.append(&razer_box);

    wire_razer_reactive_bindings(&state, &built, loc);
    if !runtime.read_only_mode && access == Some(niridesk_rgb::AccessStatus::ReadWrite) {
        wire_razer_actions(
            runtime,
            coord,
            &state,
            &built,
            &razer_batt_badge,
            target.clone(),
            loc,
        );
    }
}
