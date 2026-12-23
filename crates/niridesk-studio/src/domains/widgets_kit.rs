//! Frozen Spatial Glass v2 domain widget kit: status badges, confirmation dialogs,
//! safe icon loaders, responsive `DomainFrame` header, hero banners, empty states,
//! and `.nd-domain-card` containers.

use std::cell::RefCell;
use std::path::Path;

use gtk4::prelude::*;
use libadwaita::prelude::*;

use super::coordinator::DomainCoordinator;
use super::subtabs::{SubtabPane, SubtabSpec, build_subtab_bar};

/// Visual tone for domain status pill badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKind {
    Neutral,
    Accent,
    Ok,
    Warn,
    Err,
}

/// Atomically replace sibling `nd-badge-*` semantic classes and update badge text.
pub fn set_badge_state(lbl: &gtk4::Label, kind: BadgeKind, text: &str) {
    for cls in [
        "nd-badge-accent",
        "nd-badge-ok",
        "nd-badge-warn",
        "nd-badge-err",
    ] {
        lbl.remove_css_class(cls);
    }
    lbl.add_css_class("nd-badge");
    match kind {
        BadgeKind::Neutral => {}
        BadgeKind::Accent => lbl.add_css_class("nd-badge-accent"),
        BadgeKind::Ok => lbl.add_css_class("nd-badge-ok"),
        BadgeKind::Warn => lbl.add_css_class("nd-badge-warn"),
        BadgeKind::Err => lbl.add_css_class("nd-badge-err"),
    }
    lbl.set_text(text);
}

/// Present a positive/non-destructive confirmation dialog (`ResponseAppearance::Suggested`)
/// using `libadwaita::AlertDialog` — reserved for safe optimizations and hardware rule installs,
/// keeping red destructive buttons strictly for deletions or risky resets.
pub fn confirm_action(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    present_confirm_dialog(
        parent,
        heading,
        body,
        accept_label,
        libadwaita::ResponseAppearance::Suggested,
        on_confirm,
    );
}

/// Present a destructive confirmation dialog using `libadwaita::AlertDialog`.
pub fn confirm_destructive(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    present_confirm_dialog(
        parent,
        heading,
        body,
        accept_label,
        libadwaita::ResponseAppearance::Destructive,
        on_confirm,
    );
}

fn present_confirm_dialog(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    appearance: libadwaita::ResponseAppearance,
    on_confirm: impl FnOnce() + 'static,
) {
    let cancel_label = if niridesk_design::contains_cjk(accept_label)
        || niridesk_design::contains_cjk(heading)
    {
        "取消"
    } else {
        "Cancel"
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", cancel_label);
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", appearance);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_cb = RefCell::new(Some(on_confirm));
    let win_parent = parent.and_then(|w| w.root().and_then(|r| r.downcast::<gtk4::Window>().ok()));
    dialog.choose(
        win_parent.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |resp| {
            if resp == "confirm"
                && let Some(cb) = confirm_cb.borrow_mut().take()
            {
                cb();
            }
        },
    );
}

/// Set pointer cursor via GTK4 widget API (never forbidden CSS `cursor:`).
pub fn set_pointer(widget: &impl IsA<gtk4::Widget>) {
    widget.set_cursor_from_name(Some("pointer"));
}

/// Create a `gtk4::Image` guaranteed to resolve in the active `GtkIconTheme` (zero missing-glyph boxes).
pub fn safe_icon(preferred: Option<&str>, fallback: &str) -> gtk4::Image {
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        if let Some(p) = preferred
            && !p.is_empty()
            && theme.has_icon(p)
        {
            return gtk4::Image::from_icon_name(p);
        }
        if theme.has_icon(fallback) {
            return gtk4::Image::from_icon_name(fallback);
        }
    }
    gtk4::Image::from_icon_name("emblem-system-symbolic")
}

/// Create a crisp pixel-sized `gtk4::Image` supporting BOTH absolute icon file paths
/// (e.g. `/usr/share/pixmaps/*.png`, Steam/WeChat/Chrome assets) AND `GtkIconTheme` icon names
/// (exact, lowercase, or extension-stripped), with guaranteed clean fallback.
pub fn app_icon_widget(preferred: Option<&str>, fallback: &str, pixel_size: i32) -> gtk4::Image {
    let size = pixel_size.clamp(16, 64);
    let img = (|| -> Option<gtk4::Image> {
        let raw = preferred?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.contains('/') {
            let path = Path::new(raw);
            if path.is_file() {
                return Some(gtk4::Image::from_file(path));
            }
        }
        let display = gdk4::Display::default()?;
        let theme = gtk4::IconTheme::for_display(&display);
        if theme.has_icon(raw) {
            return Some(gtk4::Image::from_icon_name(raw));
        }
        let lower = raw.to_ascii_lowercase();
        if lower != raw && theme.has_icon(&lower) {
            return Some(gtk4::Image::from_icon_name(&lower));
        }
        for ext in [".png", ".svg", ".xpm", ".ico", ".webp"] {
            if let Some(stem) = raw.strip_suffix(ext) {
                if theme.has_icon(stem) {
                    return Some(gtk4::Image::from_icon_name(stem));
                }
                let stem_lower = stem.to_ascii_lowercase();
                if theme.has_icon(&stem_lower) {
                    return Some(gtk4::Image::from_icon_name(&stem_lower));
                }
            }
        }
        None
    })()
    .unwrap_or_else(|| safe_icon(None, fallback));
    img.set_pixel_size(size);
    img.set_valign(gtk4::Align::Center);
    img
}

/// Configure single-line end-ellipsized label via Pango (never forbidden CSS `text-overflow:`).
pub fn configure_ellipsize(label: &gtk4::Label, max_chars: i32) {
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    if max_chars > 0 {
        label.set_max_width_chars(max_chars);
    }
}

/// Shared content clamp width across all Studio domains (`1120px` max / `900px` tighten).
pub const STUDIO_CLAMP_MAX_PX: i32 = 1120;
pub const STUDIO_CLAMP_TIGHTEN_PX: i32 = 900;

/// Create a standard scrollable domain page container (`nd-domain-page`) clamped for 4K readability.
pub fn create_domain_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nd-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page_box.add_css_class("nd-domain-page");
    page_box.set_hexpand(true);

    let clamp = libadwaita::Clamp::builder()
        .maximum_size(STUDIO_CLAMP_MAX_PX)
        .tightening_threshold(STUDIO_CLAMP_TIGHTEN_PX)
        .hexpand(true)
        .child(&page_box)
        .build();
    scroller.set_child(Some(&clamp));
    (scroller, page_box)
}

/// Canonical scrollable viewport for every in-page segmented sub-tab across all Studio domains.
/// Keeps left/right edges pixel-flush with the Context Bar above it without double-clamping.
pub fn create_subtab_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nd-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    page_box.set_hexpand(true);
    page_box.set_margin_top(4);
    page_box.set_margin_bottom(24);
    scroller.set_child(Some(&page_box));
    (scroller, page_box)
}

/// Unified outer frame for every sub-tabbed Studio domain: replaces per-domain hero boilerplate
/// with a single 32px Context Bar (segmented sub-tabs on left + live status badge on right)
/// above the scrollable sub-tab stack, recovering ~160px of permanent vertical viewport space.
pub struct DomainFrame {
    pub outer_scroller: gtk4::ScrolledWindow,
    pub pane: SubtabPane,
    pub status_badge: gtk4::Label,
    pub context_actions: gtk4::Box,
}

/// Construct the canonical outer `ScrolledWindow` + `Clamp(1120/900)` + 32px Context Bar + `Stack`
/// shared by all 10 sub-tabbed Studio domains.
pub fn build_domain_frame(
    badge_text: &str,
    subtabs: &[SubtabSpec<'_>],
    coord: &DomainCoordinator,
) -> DomainFrame {
    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nd-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(12);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(STUDIO_CLAMP_MAX_PX)
        .tightening_threshold(STUDIO_CLAMP_TIGHTEN_PX)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::Crossfade)
        .transition_duration(110)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .vexpand(true)
        .build();
    for (slug, _, _, widget) in subtabs {
        stack.add_named(widget, Some(slug));
    }
    coord.bind_stack_motion(&stack);

    let bar_specs: Vec<(&'static str, &str, &str)> = subtabs
        .iter()
        .map(|(slug, label, icon, _)| (*slug, *label, *icon))
        .collect();
    let (bar_wrapper, switch_to) = build_subtab_bar(&stack, &bar_specs);
    bar_wrapper.set_hexpand(true);

    let context_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    context_bar.add_css_class("nd-context-bar");
    context_bar.set_hexpand(true);
    context_bar.set_valign(gtk4::Align::Center);

    let context_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    context_actions.set_valign(gtk4::Align::Center);

    let status_badge = gtk4::Label::new(Some(badge_text));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-badge-accent");
    status_badge.add_css_class("nd-tabular");
    status_badge.set_hexpand(false);
    status_badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&status_badge, 30);
    status_badge.set_tooltip_text(Some(badge_text));

    context_bar.append(&bar_wrapper);
    context_bar.append(&context_actions);
    context_bar.append(&status_badge);

    let workspace_container = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    workspace_container.add_css_class("nd-subtab-workspace");
    workspace_container.set_hexpand(true);
    workspace_container.set_vexpand(true);
    workspace_container.append(&context_bar);
    workspace_container.append(&stack);
    outer_box.append(&workspace_container);

    if let Some((first, _, _, _)) = subtabs.first() {
        switch_to(first);
    }

    DomainFrame {
        outer_scroller,
        pane: SubtabPane {
            container: workspace_container,
            stack,
            switch_to,
        },
        status_badge,
        context_actions,
    }
}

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

