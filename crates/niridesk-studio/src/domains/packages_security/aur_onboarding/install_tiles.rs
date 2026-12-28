//! Source review tiles for installing `paru-bin` or `yay-bin`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::AurHelperChoice;

use super::super::package_actions::wire_helper_review;
use super::helpers::format_aur_helper_tile_copy;
use crate::domains::packages_security::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) fn build_helper_install_tile(
    choice: AurHelperChoice,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    tile.add_css_class("nd-tile");
    tile.set_hexpand(true);

    let (chip_txt, caption_txt, btn_txt) = format_aur_helper_tile_copy(choice, loc);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name_lbl = gtk4::Label::new(Some(choice.package_name()));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-tabular");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    name_lbl.set_hexpand(true);
    name_lbl.set_max_width_chars(22);

    let chip = gtk4::Label::new(Some(chip_txt));
    chip.add_css_class("nd-badge");
    if choice == AurHelperChoice::ParuBin {
        chip.add_css_class("nd-badge-accent");
    }

    hdr.append(&name_lbl);
    hdr.append(&chip);
    tile.append(&hdr);

    let cap = gtk4::Label::new(Some(caption_txt));
    cap.add_css_class("nd-caption");
    cap.set_halign(gtk4::Align::Start);
    cap.set_xalign(0.0);
    cap.set_wrap(true);
    cap.set_vexpand(true);
    tile.append(&cap);

    let btn = gtk4::Button::with_label(btn_txt);
    btn.add_css_class(if choice == AurHelperChoice::ParuBin {
        "nd-action-primary"
    } else {
        "nd-pill-btn"
    });
    btn.set_halign(gtk4::Align::Start);
    set_pointer(&btn);

    if runtime.read_only_mode {
        btn.set_sensitive(false);
        btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        wire_helper_review(&btn, choice, runtime, coord, shared, hooks, loc);
    }

    tile.append(&btn);
    tile
}
