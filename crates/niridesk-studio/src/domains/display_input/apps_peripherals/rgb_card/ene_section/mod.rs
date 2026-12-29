//! Local ARGB preview. Several products share the same USB identity and
//! the ENE commit command may be persistent. No hardware handles, permission
//! changes or commands enter this panel.

mod actions;
mod controls;
mod copy_and_math;
#[cfg(test)]
mod tests;

use crate::domains::display_input::apps_peripherals::rgb_helpers::ArgbColorSource;
use crate::domains::{DomainCoordinator, build_group_label, build_list};
use crate::runtime::StudioRuntime;
use actions::wire_ene_action_buttons;
use controls::{build_ene_controls, wire_ene_reactive_bindings};
use copy_and_math::DEFAULT_ENE_BRIGHTNESS;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{RgbColor, RgbMode};
use std::{cell::Cell, rc::Rc};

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

pub(super) fn build_ene_subsection(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    parent: &gtk4::Box,
    loc: UiLocale,
) {
    let title = build_group_label(tr(loc, "ARGB 灯效预览", "ARGB lighting preview"));
    parent.append(&title);
    let note = gtk4::Label::new(Some(tr(
        loc,
        "多种设备共用同一 USB 标识，无法确认灯效能否恢复。这里只预览颜色和亮度，不向硬件写入。",
        "Several devices share the same USB ID. Restoring their lighting is unverified, so this preview never writes to hardware.",
    )));
    note.add_css_class("nd-caption");
    note.set_wrap(true);
    note.set_xalign(0.0);
    parent.append(&note);
    let list = build_list();
    let accent = RgbColor::from(runtime.theme_state.borrow().resolved.roles.accent);
    let state = EneSharedState::new(accent);
    let built = build_ene_controls(runtime, &list, &state, accent, loc);
    parent.append(&list);
    wire_ene_reactive_bindings(coord, &state, &built);
    wire_ene_action_buttons(runtime, &state, &built, loc);
}
