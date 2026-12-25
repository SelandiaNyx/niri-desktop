//! Domain editorial headers, empty-state placeholders, hero banners, and `.nd-domain-card`
//! section card constructors.
//!
//! Responsibilities:
//! - Build the compact single-row `Home` header (`build_home_header`).
//! - Build reusable empty-state feedback cards (`build_empty_state`).
//! - Build editorial domain hero banners (`build_domain_hero`).
//! - Build structured `.nd-domain-card` containers with ellipsized titles and action slots
//!   (`build_section_card`).
//!
//! Does NOT own badge state mutation, scrolling viewports, or domain-specific copy/logic.
//! Safety & ABI invariants:
//! - Strictly `gtk4` `v4_12` APIs (uses `NaturalWrapMode::None` for horizontal-width stability).
//! - Zero `.unwrap()` / `.expect()` calls and zero `unsafe` blocks.

use gtk4::prelude::*;

use super::icons_text::safe_icon;

/// Compact single-row header strip for `Home` (`StudioTab::Home`), replacing the tall Hero box
/// while keeping direct `badge` child placement compatible with `wrap_hero_health_badge`.
pub fn build_home_header(
    title: &str,
    subtitle: &str,
    initial_badge: &str,
) -> (gtk4::Box, gtk4::Label) {
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    header.add_css_class("nd-home-header");
    header.set_hexpand(true);
    header.set_valign(gtk4::Align::Center);

    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    left_col.set_hexpand(true);
    left_col.set_valign(gtk4::Align::Center);

    let headline = gtk4::Label::new(Some(title));
    headline.add_css_class("nd-headline");
    headline.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nd-caption");
    sub.set_halign(gtk4::Align::Fill);
    sub.set_xalign(0.0);
    sub.set_hexpand(true);
    sub.set_single_line_mode(true);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    sub.set_width_chars(1);
    sub.set_tooltip_text(Some(subtitle));

    left_col.append(&headline);
    left_col.append(&sub);

    let badge = gtk4::Label::new(Some(initial_badge));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-badge-accent");
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    header.append(&left_col);
    header.append(&badge);
    (header, badge)
}

/// Reusable full-width empty-state placeholder card with icon, heading, and calm guidance copy.
pub fn build_empty_state(icon_name: &str, title: &str, subtitle: &str) -> gtk4::Box {
    let box_root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_root.add_css_class("nd-empty-state");
    box_root.set_hexpand(true);
    box_root.set_halign(gtk4::Align::Fill);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_halign(gtk4::Align::Center);
    row.set_valign(gtk4::Align::Center);

    let icon = safe_icon(Some(icon_name), "dialog-information-symbolic");
    icon.set_pixel_size(22);
    icon.add_css_class("nd-nav-icon");

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let t_lbl = gtk4::Label::new(Some(title));
    t_lbl.add_css_class("nd-nav-title");
    t_lbl.set_halign(gtk4::Align::Start);

    let s_lbl = gtk4::Label::new(Some(subtitle));
    s_lbl.add_css_class("nd-caption");
    s_lbl.set_halign(gtk4::Align::Start);
    s_lbl.set_xalign(0.0);
    s_lbl.set_wrap(true);

    col.append(&t_lbl);
    col.append(&s_lbl);
    row.append(&icon);
    row.append(&col);
    box_root.append(&row);
    box_root
}

/// Build the pure single-language editorial hero banner at the top of a domain.
pub fn build_domain_hero(
    category_overline: &str,
    title: &str,
    subtitle: &str,
    initial_badge: &str,
) -> (gtk4::Box, gtk4::Label) {
    let hero = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    hero.add_css_class("nd-domain-hero");
    hero.set_hexpand(true);

    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    left_col.set_hexpand(true);

    let overline = gtk4::Label::new(Some(category_overline));
    overline.add_css_class("nd-overline");
    overline.set_halign(gtk4::Align::Start);

    let headline = gtk4::Label::new(Some(title));
    headline.add_css_class("nd-headline");
    headline.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nd-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_wrap(true);
    sub.set_xalign(0.0);

    left_col.append(&overline);
    left_col.append(&headline);
    left_col.append(&sub);

    let badge = gtk4::Label::new(Some(initial_badge));
    badge.add_css_class("nd-badge");
    badge.add_css_class("nd-badge-accent");
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    hero.append(&left_col);
    hero.append(&badge);
    (hero, badge)
}

/// Build a structured `.nd-domain-card` with pure single-language header & right-hand action box.
pub fn build_section_card(
    title: &str,
    subtitle: Option<&str>,
) -> (gtk4::Box, gtk4::Box, gtk4::Box) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("nd-domain-card");
    card.set_hexpand(true);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    header_row.set_hexpand(true);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let lbl_title = gtk4::Label::new(Some(title));
    lbl_title.add_css_class("nd-section-title");
    lbl_title.set_halign(gtk4::Align::Fill);
    lbl_title.set_xalign(0.0);
    lbl_title.set_hexpand(true);
    lbl_title.set_single_line_mode(true);
    lbl_title.set_ellipsize(pango::EllipsizeMode::End);
    lbl_title.set_width_chars(1);
    lbl_title.set_tooltip_text(Some(title));
    title_col.append(&lbl_title);

    if let Some(sub_txt) = subtitle {
        let sub_lbl = gtk4::Label::new(Some(sub_txt));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.set_halign(gtk4::Align::Start);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        // Prevent subtitle text from expanding the card's natural width inside narrow panes.
        sub_lbl.set_natural_wrap_mode(gtk4::NaturalWrapMode::None);
        title_col.append(&sub_lbl);
    }

    let header_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    header_actions.set_valign(gtk4::Align::Center);

    header_row.append(&title_col);
    header_row.append(&header_actions);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_hexpand(true);

    card.append(&header_row);
    card.append(&body);

    (card, header_actions, body)
}
