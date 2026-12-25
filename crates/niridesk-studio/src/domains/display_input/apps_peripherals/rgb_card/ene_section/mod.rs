//! Motherboard ARGB (`0cf2:7750` ENE MS-ARGB) subsection for `"hardware-rgb-peripherals"`.
//!
//! What this module owns:
//! - Thin facade exposing [`EneSectionHandles`] and [`build_ene_subsection`] with exact API parity
//!   for `rgb_card/mod.rs`.
//! - Delegating pure math/sanitization/copy helpers to [`copy_and_math`], widget construction and
//!   reactive theme/slider bindings to [`controls`], and async action wiring to [`actions`].
//!
//! What this module does NOT own:
//! - Razer wireless mouse controls (`rgb_razer_section.rs`).
//! - Polkit udev rule installation or hidraw rescan loop (`probe_and_udev.rs`).
//! - Hardware protocol I/O or blocking workers (`rgb_helpers.rs` / `niridesk-rgb`).
//!
//! Safety and lifecycle boundaries:
//! - Zero `unsafe`, zero panicking `.unwrap()`/`.expect()` paths in production code.
//! - Every UI callback captures `glib::WeakRef` / `WeakSegmentedControl` handles so no strong
//!   widget cycles form across `sync_theme_btn <-> apply_ene_btn` or async completions.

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
use niridesk_rgb::{AccessStatus, HidrawDeviceInfo, RgbColor, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, format_ene_status_badge,
};
use crate::domains::{DomainCoordinator, build_group_label, build_list, set_badge_state};
use crate::runtime::StudioRuntime;

use actions::wire_ene_action_buttons;
use controls::{build_ene_controls, wire_ene_reactive_bindings};
use copy_and_math::{
    DEFAULT_ENE_BRIGHTNESS, ENE_BADGE_MAX_CHARS, ENE_TOOLTIP_MAX_CHARS, sanitize_ene_display_text,
};

/// Widget handles returned to `rgb_card/mod.rs` for probe updates and rescan sensitivity toggling.
pub(super) struct EneSectionHandles {
    pub(super) ene_box: gtk4::Box,
    pub(super) ene_status_badge: gtk4::Label,
    pub(super) sync_theme_btn: gtk4::Button,
    pub(super) apply_ene_btn: gtk4::Button,
}

/// Shared mutable UI selection state owned by the ENE subsection closures.
pub(super) struct EneSharedState {
    pub(super) color: Rc<Cell<RgbColor>>,
    pub(super) color_src: Rc<Cell<ArgbColorSource>>,
    pub(super) mode: Rc<Cell<RgbMode>>,
    pub(super) brightness: Rc<Cell<u8>>,
}

impl EneSharedState {
    fn new(init_accent: RgbColor) -> Self {
        Self {
            color: Rc::new(Cell::new(init_accent)),
            color_src: Rc::new(Cell::new(ArgbColorSource::ThemeAccent)),
            mode: Rc::new(Cell::new(RgbMode::Static)),
            brightness: Rc::new(Cell::new(DEFAULT_ENE_BRIGHTNESS)),
        }
    }
}

/// Build and append the motherboard ARGB (ENE MS-ARGB) control subsection under `parent`.
pub(super) fn build_ene_subsection(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    parent: &gtk4::Box,
    init_ene: Option<&HidrawDeviceInfo>,
    ene_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    ene_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) -> EneSectionHandles {
    let ene_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    ene_box.set_visible(init_ene.is_some());

    let ene_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ene_title = build_group_label(tr(
        loc,
        "主板 ARGB 灯效",
        "Motherboard ARGB (0cf2:7750 ENE MS-ARGB)",
    ));
    ene_title.set_hexpand(true);

    let (ene_kind, raw_ene_txt, raw_ene_tip) = format_ene_status_badge(init_ene, loc);
    let ene_txt = sanitize_ene_display_text(&raw_ene_txt, ENE_BADGE_MAX_CHARS);
    let ene_tip = sanitize_ene_display_text(&raw_ene_tip, ENE_TOOLTIP_MAX_CHARS);
    let ene_status_badge = gtk4::Label::new(None);
    set_badge_state(&ene_status_badge, ene_kind, &ene_txt);
    ene_status_badge.set_tooltip_text(Some(&ene_tip));

    ene_hdr.append(&ene_title);
    ene_hdr.append(&ene_status_badge);
    ene_box.append(&ene_hdr);

    let ene_list = build_list();
    let init_accent = RgbColor::from(runtime.theme_state.borrow().resolved.roles.accent);
    let state = EneSharedState::new(init_accent);
    let built = build_ene_controls(runtime, &ene_list, &state, init_accent, ene_access, loc);

    ene_box.append(&ene_list);
    parent.append(&ene_box);

    wire_ene_reactive_bindings(coord, &state, &built);
    wire_ene_action_buttons(runtime, coord, &state, &built, ene_dev_path, ene_access, loc);

    EneSectionHandles {
        ene_box,
        ene_status_badge,
        sync_theme_btn: built.sync_theme_btn,
        apply_ene_btn: built.apply_ene_btn,
    }
}
