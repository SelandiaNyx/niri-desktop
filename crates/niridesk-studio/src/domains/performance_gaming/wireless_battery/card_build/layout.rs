//! Wireless battery card layout and passive navigation. Device commands
//! require a separate reviewed action on the hardware card.

use super::super::copy_helpers::unreported_caption_copy;
use super::copy::*;
use crate::domains::{build_group_label, build_list, build_section_card, make_pill_button};
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

pub(super) struct CardHandles {
    pub(super) card: gtk4::Box,
    pub(super) summary_badge: gtk4::Label,
    pub(super) refresh_btn: gtk4::Button,
    pub(super) upower_badge: gtk4::Label,
    pub(super) devices_list: gtk4::Box,
    pub(super) controls: gtk4::Button,
    pub(super) kernel: gtk4::Box,
    pub(super) unreported_box: gtk4::Box,
    pub(super) unrep_count_badge: gtk4::Label,
    pub(super) unreported_list: gtk4::Box,
}

/// Build the initial `"perf-wireless-battery"` card chrome and Sections A/B/C.
pub(super) fn build_card_layout(loc: UiLocale) -> CardHandles {
    let (card, actions, body) = build_section_card(card_title(loc), Some(card_subtitle(loc)));

    let summary_badge = gtk4::Label::new(Some(probing_badge_copy(loc)));
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(refresh_button_label(loc), false);
    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    let (upower_badge, devices_list) = build_devices_section(loc, &body);
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    let hint = gtk4::Label::new(Some(controls_hint(loc)));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.set_hexpand(true);
    hint.add_css_class("nd-caption");
    let controls = make_pill_button(open_controls(loc), false);
    controls.set_valign(gtk4::Align::Center);
    row.append(&hint);
    row.append(&controls);
    body.append(&row);
    let kernel = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.append(&kernel);
    let (unreported_box, unrep_count_badge, unreported_list) = build_unreported_section(loc, &body);

    CardHandles {
        card,
        summary_badge,
        refresh_btn,
        upower_badge,
        devices_list,
        controls,
        kernel,
        unreported_box,
        unrep_count_badge,
        unreported_list,
    }
}

/// Section A: Detected wireless devices with battery / permission status.
fn build_devices_section(loc: UiLocale, body: &gtk4::Box) -> (gtk4::Label, gtk4::Box) {
    let devices_section = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let devices_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let devices_title = build_group_label(devices_group_title(loc));
    devices_title.set_hexpand(true);

    let upower_badge = gtk4::Label::new(Some(upower_probing_badge(loc)));
    upower_badge.add_css_class("nd-badge");
    devices_hdr.append(&devices_title);
    devices_hdr.append(&upower_badge);
    devices_section.append(&devices_hdr);

    let devices_list = build_list();
    let init_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    init_row.add_css_class("nd-row");
    let init_lbl = gtk4::Label::new(Some(devices_probing_caption(loc)));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    init_lbl.set_xalign(0.0);
    init_lbl.set_wrap(true);
    init_row.append(&init_lbl);
    devices_list.append(&init_row);
    devices_section.append(&devices_list);
    body.append(&devices_section);

    (upower_badge, devices_list)
}

/// USB receiver hints are hidden when empty.
fn build_unreported_section(
    loc: UiLocale,
    body: &gtk4::Box,
) -> (gtk4::Box, gtk4::Label, gtk4::Box) {
    let unreported_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    unreported_box.set_visible(false);

    let unrep_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let unrep_title = build_group_label(unreported_group_title(loc));
    unrep_title.set_hexpand(true);
    let unrep_count_badge = gtk4::Label::new(None);
    unrep_count_badge.add_css_class("nd-badge");
    unrep_count_badge.add_css_class("nd-tabular");
    unrep_hdr.append(&unrep_title);
    unrep_hdr.append(&unrep_count_badge);
    unreported_box.append(&unrep_hdr);

    let unreported_list = build_list();
    unreported_box.append(&unreported_list);

    let unreported_note = gtk4::Label::new(Some(unreported_caption_copy(loc)));
    unreported_note.add_css_class("nd-caption");
    unreported_note.set_halign(gtk4::Align::Start);
    unreported_note.set_xalign(0.0);
    unreported_note.set_wrap(true);
    unreported_box.append(&unreported_note);
    body.append(&unreported_box);

    (unreported_box, unrep_count_badge, unreported_list)
}
