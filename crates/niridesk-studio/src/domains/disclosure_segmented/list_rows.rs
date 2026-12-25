//! Frozen Spatial Glass v2 T2a list containers, hairline-separated list rows,
//! circular radio dots, and overline group labels.
//!
//! Responsibilities:
//! - Provide `build_list`, `ListRow`, `build_list_row`, `build_radio_dot`, and `build_group_label`.
//! - Ensure ellipsized row titles and subtitles expose full text via tooltips and never widen parents.
//!
//! Does NOT own row selection state machines, domain actions, or CSS stylesheet definitions.

use gtk4::prelude::*;

use crate::domains::widgets_kit::{safe_icon, set_pointer};

/// T2a borderless hairline-separated list container (`.nd-list`).
/// Child `.nd-row` items automatically draw 1px hairline dividers via CSS `:not(:last-child)`.
pub fn build_list() -> gtk4::Box {
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    list.add_css_class("nd-list");
    list.set_hexpand(true);
    list
}

/// Handle to a T2a list row constructed by [`build_list_row`].
pub struct ListRow {
    /// Root widget to append into a [`build_list`] container (`Button` if activatable, else `Box`).
    pub root: gtk4::Widget,
    /// Present when `activatable == true` for connecting click signals directly.
    pub button: Option<gtk4::Button>,
    pub title: gtk4::Label,
    pub subtitle: Option<gtk4::Label>,
    /// Right-aligned trailing controls slot (append switches, values, badges, sliders, or buttons).
    pub trailing: gtk4::Box,
}

/// Build a canonical T2a borderless list row (`36px` single-line / `48px` with subtitle).
/// Ellipsized titles/subtitles automatically expose full text via tooltips and never widen parents.
pub fn build_list_row(
    icon: Option<&str>,
    title: &str,
    subtitle: Option<&str>,
    activatable: bool,
) -> ListRow {
    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    inner.set_hexpand(true);
    inner.set_valign(gtk4::Align::Center);

    if let Some(icon_name) = icon {
        let img = safe_icon(Some(icon_name), "emblem-system-symbolic");
        img.set_pixel_size(16);
        img.add_css_class("nd-nav-icon");
        img.set_valign(gtk4::Align::Center);
        inner.append(&img);
    }

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    // width_chars(1) prevents long device/rule strings from inflating the minimum window width.
    title_lbl.set_width_chars(1);
    title_lbl.set_tooltip_text(Some(title));
    text_col.append(&title_lbl);

    let sub_lbl = subtitle.map(|s| {
        let lbl = gtk4::Label::new(Some(s));
        lbl.add_css_class("nd-caption");
        lbl.set_halign(gtk4::Align::Fill);
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        lbl.set_tooltip_text(Some(s));
        text_col.append(&lbl);
        lbl
    });

    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing.set_valign(gtk4::Align::Center);
    trailing.set_halign(gtk4::Align::End);

    inner.append(&text_col);
    inner.append(&trailing);

    if activatable {
        let btn = gtk4::Button::builder().child(&inner).build();
        btn.add_css_class("nd-row");
        btn.set_hexpand(true);
        set_pointer(&btn);
        ListRow {
            root: btn.clone().upcast(),
            button: Some(btn),
            title: title_lbl,
            subtitle: sub_lbl,
            trailing,
        }
    } else {
        inner.add_css_class("nd-row");
        ListRow {
            root: inner.upcast(),
            button: None,
            title: title_lbl,
            subtitle: sub_lbl,
            trailing,
        }
    }
}

/// Build an 8px circular selection indicator (`.nd-radio-dot`) for selectable list rows.
pub fn build_radio_dot(active: bool) -> gtk4::Box {
    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("nd-radio-dot");
    if active {
        dot.add_css_class("active");
    }
    dot.set_valign(gtk4::Align::Center);
    dot.set_halign(gtk4::Align::Center);
    dot
}

/// Build an 11px overline group label (`.nd-group-label`) to separate sub-sections inside a card
/// without nesting bordered `.nd-subcard` boxes.
pub fn build_group_label(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("nd-group-label");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl
}
