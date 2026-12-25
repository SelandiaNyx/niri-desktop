//! Razer DeathAdder V3 HyperSpeed (`1532:00c5`) subsection for `"hardware-rgb-peripherals"`.
//!
//! Owns the thin facade ([`RazerSectionHandles`], [`build_razer_subsection`]) delegating pure
//! helpers to [`copy_and_math`], widgets/reactive bindings to [`controls`], and async read/apply
//! handlers to [`actions`]. Does NOT own ENE ARGB (`rgb_card/ene_section/`), udev/rescan
//! (`rgb_card/probe_and_udev.rs`), or hidraw I/O (`rgb_helpers.rs`).
//! Zero `unsafe` and zero panicking unwrap/expect paths; callbacks hold only weak widget handles.

mod actions;
mod controls;
mod copy_and_math;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, HidrawDeviceInfo, PollingRate};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    format_razer_battery_badge, format_razer_status_badge, razer_udev_permission_hint,
};
use crate::domains::{DomainCoordinator, build_group_label, build_list, set_badge_state};
use crate::runtime::StudioRuntime;

use actions::{RazerDeviceRefs, wire_razer_actions};
use controls::{build_razer_controls, wire_razer_reactive_bindings};
use copy_and_math::{
    DEFAULT_RAZER_DPI, DEFAULT_RAZER_IDLE_SECS, DEFAULT_RAZER_POLLING, needs_udev_hint,
};

/// Widget and callback handles returned to `rgb_card/mod.rs` for probe updates and rescan toggling.
pub(super) struct RazerSectionHandles {
    pub(super) razer_box: gtk4::Box,
    pub(super) razer_batt_badge: gtk4::Label,
    pub(super) razer_status_badge: gtk4::Label,
    pub(super) razer_udev_hint: gtk4::Label,
    pub(super) read_razer_btn: gtk4::Button,
    pub(super) apply_razer_btn: gtk4::Button,
    pub(super) trigger_razer_read: Rc<dyn Fn(bool)>,
}

/// Shared mutable UI selection state owned by the Razer subsection closures.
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

/// Build and append the Razer DeathAdder V3 HyperSpeed (`1532:00c5`) subsection under `rgb_body`.
pub(super) fn build_razer_subsection(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    rgb_body: &gtk4::Box,
    init_razer: Option<&HidrawDeviceInfo>,
    razer_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    razer_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) -> RazerSectionHandles {
    let razer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    razer_box.set_visible(init_razer.is_some());

    let razer_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_title = build_group_label(tr(
        loc,
        "Razer 炼狱蝰蛇 V3 极速版",
        "Razer DeathAdder V3 HyperSpeed (1532:00c5)",
    ));
    razer_title.set_hexpand(true);

    let (batt_kind, batt_txt) = format_razer_battery_badge(None, razer_access.get(), loc);
    let razer_batt_badge = gtk4::Label::new(None);
    set_badge_state(&razer_batt_badge, batt_kind, &batt_txt);
    razer_batt_badge.add_css_class("nd-tabular");
    razer_batt_badge.set_visible(init_razer.is_some());

    let (rz_kind, rz_txt, rz_tip) = format_razer_status_badge(init_razer, loc);
    let razer_status_badge = gtk4::Label::new(None);
    set_badge_state(&razer_status_badge, rz_kind, &rz_txt);
    razer_status_badge.set_tooltip_text(Some(&rz_tip));

    razer_hdr.append(&razer_title);
    razer_hdr.append(&razer_batt_badge);
    razer_hdr.append(&razer_status_badge);
    razer_box.append(&razer_hdr);

    let razer_udev_hint = gtk4::Label::new(Some(razer_udev_permission_hint(loc)));
    razer_udev_hint.add_css_class("nd-badge");
    razer_udev_hint.add_css_class("nd-badge-warn");
    razer_udev_hint.set_halign(gtk4::Align::Start);
    razer_udev_hint.set_wrap(true);
    razer_udev_hint.set_xalign(0.0);
    razer_udev_hint.set_visible(needs_udev_hint(razer_access.get()));
    razer_box.append(&razer_udev_hint);

    let razer_list = build_list();
    let state = RazerSharedState::new();
    let built = build_razer_controls(runtime, &razer_list, &state, razer_access, loc);

    razer_box.append(&razer_list);
    rgb_body.append(&razer_box);

    wire_razer_reactive_bindings(&state, &built, loc);
    let device_refs = RazerDeviceRefs {
        dev_path: razer_dev_path,
        access: razer_access,
    };
    let trigger_razer_read = wire_razer_actions(
        runtime,
        coord,
        &state,
        &built,
        &razer_batt_badge,
        device_refs,
        loc,
    );

    RazerSectionHandles {
        razer_box,
        razer_batt_badge,
        razer_status_badge,
        razer_udev_hint,
        read_razer_btn: built.read_btn,
        apply_razer_btn: built.apply_btn,
        trigger_razer_read,
    }
}
