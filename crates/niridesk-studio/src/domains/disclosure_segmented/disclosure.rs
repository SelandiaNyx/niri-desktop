//! Progressive disclosure container (`build_disclosure`) backed by a `ToggleButton` header
//! and `gtk4::Revealer` body, plus expansion setter/query helpers.
//!
//! Responsibilities:
//! - Keep collapsed card children parented so ancestor walks (`Ctrl+K` deep jumps,
//!   `card_belongs_to_ancestor`, and single-language copy audits) work regardless of fold state.
//! - Synchronize header toggle, arrow icon, and revealer state bidirectionally via
//!   `glib::WeakRef` signal closures guarded against re-entrant feedback.
//!
//! Does NOT own card registration, scrolling, or persistence of expanded state.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use crate::domains::widgets_kit::set_pointer;

pub(super) fn disclosure_icon_name(expanded: bool) -> &'static str {
    if expanded {
        "pan-down-symbolic"
    } else {
        "pan-end-symbolic"
    }
}

/// Build a progressive-disclosure container (`.nd-disclosure`) backed by a `ToggleButton` header
/// and `gtk4::Revealer` body with an optional summary badge.
///
/// WHY `gtk4::Revealer` instead of `gtk4::Expander`:
/// In GTK 4.18+, `GtkExpander` unparents its child while collapsed (`expanded == false`), which
/// breaks ancestor walks (`card_belongs_to_ancestor`, `expand_ancestor_expanders`, and widget-tree
/// single-language auditing). `GtkRevealer` always retains the full `parent()` chain so `Ctrl+K`
/// deep jumps into folded cards auto-expand seamlessly and copy audits inspect folded sections too.
pub fn build_disclosure(
    title: &str,
    summary_badge: Option<&str>,
    expanded: bool,
    child: &impl IsA<gtk4::Widget>,
) -> gtk4::Box {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.add_css_class("nd-disclosure");
    root.set_hexpand(true);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    hdr.set_hexpand(true);
    hdr.set_valign(gtk4::Align::Center);

    let arrow = gtk4::Image::from_icon_name(disclosure_icon_name(expanded));
    arrow.add_css_class("nd-disclosure-arrow");
    arrow.set_pixel_size(14);
    arrow.set_valign(gtk4::Align::Center);
    hdr.append(&arrow);

    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("nd-row-title");
    lbl.set_halign(gtk4::Align::Fill);
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_single_line_mode(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_width_chars(1);
    lbl.set_tooltip_text(Some(title));
    hdr.append(&lbl);

    if let Some(b_txt) = summary_badge {
        let badge = gtk4::Label::new(Some(b_txt));
        badge.add_css_class("nd-badge");
        badge.add_css_class("nd-tabular");
        badge.set_valign(gtk4::Align::Center);
        hdr.append(&badge);
    }

    let toggle = gtk4::ToggleButton::builder()
        .active(expanded)
        .hexpand(true)
        .child(&hdr)
        .build();
    toggle.add_css_class("nd-disclosure-toggle");
    toggle.set_focus_on_click(false);
    set_pointer(&toggle);

    let body_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_wrap.set_margin_top(6);
    body_wrap.set_hexpand(true);
    body_wrap.append(child);

    let revealer = gtk4::Revealer::builder()
        .transition_type(gtk4::RevealerTransitionType::SlideDown)
        .transition_duration(120)
        .reveal_child(expanded)
        .hexpand(true)
        .child(&body_wrap)
        .build();
    revealer.add_css_class("nd-disclosure-body");

    // Capture WeakRefs in both closures so toggle/revealer/arrow never form strong cycles.
    let syncing = Rc::new(Cell::new(false));
    {
        let rev_w = revealer.downgrade();
        let arr_w = arrow.downgrade();
        let sync_c = Rc::clone(&syncing);
        toggle.connect_toggled(move |btn| {
            if sync_c.get() {
                return;
            }
            let active = btn.is_active();
            sync_c.set(true);
            if let Some(rev) = rev_w.upgrade() {
                rev.set_reveal_child(active);
            }
            if let Some(arr) = arr_w.upgrade() {
                arr.set_icon_name(Some(disclosure_icon_name(active)));
            }
            sync_c.set(false);
        });
    }
    {
        let tog_w = toggle.downgrade();
        let arr_w = arrow.downgrade();
        let sync_c = Rc::clone(&syncing);
        revealer.connect_reveal_child_notify(move |rev| {
            if sync_c.get() {
                return;
            }
            let revealed = rev.reveals_child();
            sync_c.set(true);
            if let Some(tog) = tog_w.upgrade() {
                tog.set_active(revealed);
            }
            if let Some(arr) = arr_w.upgrade() {
                arr.set_icon_name(Some(disclosure_icon_name(revealed)));
            }
            sync_c.set(false);
        });
    }

    root.append(&toggle);
    root.append(&revealer);
    root
}

/// Programmatically expand or collapse a container built with [`build_disclosure`].
pub fn set_disclosure_expanded(disc: &gtk4::Box, expanded: bool) {
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Some(rev) = child.downcast_ref::<gtk4::Revealer>() {
            rev.set_reveal_child(expanded);
            return;
        }
        cur = child.next_sibling();
    }
}

/// Query whether a container built with [`build_disclosure`] is currently expanded.
pub fn is_disclosure_expanded(disc: &gtk4::Box) -> bool {
    let mut cur = disc.first_child();
    while let Some(child) = cur {
        if let Some(rev) = child.downcast_ref::<gtk4::Revealer>() {
            return rev.reveals_child();
        }
        cur = child.next_sibling();
    }
    false
}
