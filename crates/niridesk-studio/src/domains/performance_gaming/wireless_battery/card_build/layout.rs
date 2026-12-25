//! Static GTK4 widget layout construction for `"perf-wireless-battery"`.
//!
//! - **Owns**: Creating the section card header and Sections A/B/C initial skeleton with CSS
//!   classes, accessibility relations, read-only guards, and pure `tr()` placeholder copy.
//! - **Does NOT own**: Async probing, Polkit dialogs, or live snapshot rendering.

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;

use super::copy::{
    bluez_checking_desc, bluez_row_title, card_subtitle, card_title, devices_group_title,
    devices_probing_caption, probing_badge_copy, read_only_tooltip, readiness_group_title,
    refresh_button_label, udev_install_button_label, udev_row_desc, udev_row_title,
    unreported_group_title, upower_probing_badge,
};
use super::super::copy_helpers::unreported_caption_copy;
use crate::domains::{build_group_label, build_list, build_section_card, make_pill_button, safe_icon, set_pointer};

/// Concrete GTK handles returned by [`build_card_layout`] for initial signal wiring and
/// downgrading into [`super::widgets::WeakCardWidgets`].
pub(super) struct CardHandles {
    pub(super) card: gtk4::Box,
    pub(super) summary_badge: gtk4::Label,
    pub(super) refresh_btn: gtk4::Button,
    pub(super) upower_badge: gtk4::Label,
    pub(super) devices_list: gtk4::Box,
    pub(super) bluez_desc: gtk4::Label,
    pub(super) bluez_badge: gtk4::Label,
    pub(super) bluez_switch: gtk4::Switch,
    pub(super) udev_badge: gtk4::Label,
    pub(super) udev_btn: gtk4::Button,
    pub(super) unreported_box: gtk4::Box,
    pub(super) unrep_count_badge: gtk4::Label,
    pub(super) unreported_list: gtk4::Box,
}

/// Build the initial `"perf-wireless-battery"` card chrome and Sections A/B/C.
pub(super) fn build_card_layout(loc: UiLocale, read_only_mode: bool) -> CardHandles {
    let (card, actions, body) = build_section_card(card_title(loc), Some(card_subtitle(loc)));

    let summary_badge = gtk4::Label::new(Some(probing_badge_copy(loc)));
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(refresh_button_label(loc), false);
    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    let (upower_badge, devices_list) = build_devices_section(loc, &body);
    let (bluez_desc, bluez_badge, bluez_switch, udev_badge, udev_btn) =
        build_readiness_section(loc, read_only_mode, &body);
    let (unreported_box, unrep_count_badge, unreported_list) =
        build_unreported_section(loc, &body);

    CardHandles {
        card,
        summary_badge,
        refresh_btn,
        upower_badge,
        devices_list,
        bluez_desc,
        bluez_badge,
        bluez_switch,
        udev_badge,
        udev_btn,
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

/// Section B: One-click BlueZ Experimental and peripheral udev readiness controls.
fn build_readiness_section(
    loc: UiLocale,
    read_only_mode: bool,
    body: &gtk4::Box,
) -> (
    gtk4::Label,
    gtk4::Label,
    gtk4::Switch,
    gtk4::Label,
    gtk4::Button,
) {
    body.append(&build_group_label(readiness_group_title(loc)));
    let readiness_box = build_list();

    // Row 1: BlueZ Experimental Battery Reporting
    let bluez_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    bluez_row.add_css_class("nd-row");
    let bluez_icon = safe_icon(
        Some("bluetooth-active-symbolic"),
        "network-bluetooth-symbolic",
    );
    bluez_icon.set_pixel_size(16);
    bluez_icon.add_css_class("nd-nav-icon");
    let bluez_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bluez_col.set_hexpand(true);
    let bluez_lbl = gtk4::Label::new(Some(bluez_row_title(loc)));
    bluez_lbl.add_css_class("nd-row-title");
    bluez_lbl.set_halign(gtk4::Align::Start);
    let bluez_desc = gtk4::Label::new(Some(bluez_checking_desc(loc)));
    bluez_desc.add_css_class("nd-caption");
    bluez_desc.set_halign(gtk4::Align::Start);
    bluez_desc.set_xalign(0.0);
    bluez_desc.set_wrap(true);
    bluez_col.append(&bluez_lbl);
    bluez_col.append(&bluez_desc);

    let bluez_badge = gtk4::Label::new(Some(probing_badge_copy(loc)));
    bluez_badge.add_css_class("nd-badge");
    bluez_badge.set_valign(gtk4::Align::Center);

    let bluez_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    bluez_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bluez_lbl.upcast_ref(),
    ])]);
    set_pointer(&bluez_switch);

    bluez_row.append(&bluez_icon);
    bluez_row.append(&bluez_col);
    bluez_row.append(&bluez_badge);
    bluez_row.append(&bluez_switch);
    readiness_box.append(&bluez_row);

    // Row 2: Universal Peripheral udev uaccess Rules
    let udev_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    udev_row.add_css_class("nd-row");
    let udev_icon = safe_icon(Some("security-high-symbolic"), "emblem-system-symbolic");
    udev_icon.set_pixel_size(16);
    udev_icon.add_css_class("nd-nav-icon");
    let udev_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    udev_col.set_hexpand(true);
    let udev_lbl = gtk4::Label::new(Some(udev_row_title(loc)));
    udev_lbl.add_css_class("nd-row-title");
    udev_lbl.set_halign(gtk4::Align::Start);
    let udev_desc = gtk4::Label::new(Some(udev_row_desc(loc)));
    udev_desc.add_css_class("nd-caption");
    udev_desc.set_halign(gtk4::Align::Start);
    udev_desc.set_xalign(0.0);
    udev_desc.set_wrap(true);
    udev_col.append(&udev_lbl);
    udev_col.append(&udev_desc);

    let udev_badge = gtk4::Label::new(Some(probing_badge_copy(loc)));
    udev_badge.add_css_class("nd-badge");
    udev_badge.set_valign(gtk4::Align::Center);

    let udev_btn = gtk4::Button::with_label(udev_install_button_label(loc));
    udev_btn.add_css_class("nd-pill-btn");
    udev_btn.set_valign(gtk4::Align::Center);
    set_pointer(&udev_btn);
    if read_only_mode {
        udev_btn.set_sensitive(false);
        udev_btn.set_tooltip_text(Some(read_only_tooltip(loc)));
    }

    udev_row.append(&udev_icon);
    udev_row.append(&udev_col);
    udev_row.append(&udev_badge);
    udev_row.append(&udev_btn);
    readiness_box.append(&udev_row);
    body.append(&readiness_box);

    (bluez_desc, bluez_badge, bluez_switch, udev_badge, udev_btn)
}

/// Section C: Unreported 2.4GHz USB peripherals (hidden when empty).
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
