//! GTK tile widget builders for Home Card 2 quick toggles, live subsystem cockpit tiles,
//! and Card 3 (`"home-launchpad"`) plain-language shortcuts.
//!
//! - **Owns**: `QuickTileWidgets`, `build_quick_tile`, `set_tile_state`, `disable_tile_read_only`,
//!   `CockpitTileWidgets`, `build_cockpit_tile`, `apply_cockpit_tile_view`,
//!   `format_health_tile_tooltip`, and `build_launchpad_card`.
//! - **Does NOT own**: Pure classifiers (`models_and_classify.rs`) or async probes (`cockpit_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `safe_icon` fallback resolution and marks raw
//!   names with `.nd-user-content`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use super::super::auto_fixes::deep_link_destination_label;
use super::models_and_classify::{CockpitSignal, CockpitSignalView, LAUNCHPAD, QuickTile};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, safe_icon,
    set_badge_state, set_pointer,
};

#[derive(Clone)]
pub(super) struct QuickTileWidgets {
    pub btn: gtk4::Button,
    pub badge: gtk4::Label,
}

pub(super) fn build_quick_tile(kind: QuickTile, loc: UiLocale) -> QuickTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let icon = safe_icon(Some(kind.icon_name()), "emblem-system-symbolic");
    icon.set_pixel_size(18);
    icon.add_css_class("nd-quick-tile-icon");
    icon.set_halign(gtk4::Align::Start);
    icon.set_hexpand(true);
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&badge, 12);
    top.append(&icon);
    top.append(&badge);

    let title = gtk4::Label::new(Some(kind.title(loc)));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Fill);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_width_chars(1);
    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    title_row.append(&title);
    if kind.navigates() {
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(13);
        arrow.add_css_class("nd-quick-tile-arrow");
        title_row.append(&arrow);
    }

    col.append(&top);
    col.append(&title_row);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-quick-tile");
    btn.set_hexpand(true);
    btn.set_tooltip_text(Some(kind.hint(loc)));
    btn.update_property(&[gtk4::accessible::Property::Label(kind.title(loc))]);
    set_pointer(&btn);
    QuickTileWidgets { btn, badge }
}

/// Update a tile's active accent + status badge atomically.
pub(super) fn set_tile_state(
    tile: &QuickTileWidgets,
    active: bool,
    kind: BadgeKind,
    text: &str,
    raw: bool,
) {
    if active {
        tile.btn.add_css_class("active");
    } else {
        tile.btn.remove_css_class("active");
    }
    set_badge_state(&tile.badge, kind, text);
    if raw {
        tile.badge.add_css_class("nd-user-content");
    } else {
        tile.badge.remove_css_class("nd-user-content");
    }
}

pub(super) fn disable_tile_read_only(tile: &QuickTileWidgets, loc: UiLocale) {
    tile.btn.set_sensitive(false);
    tile.btn
        .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
}

#[derive(Clone)]
pub(super) struct CockpitTileWidgets {
    pub btn: gtk4::Button,
    pub badge: gtk4::Label,
    pub detail: gtk4::Label,
}

pub(super) fn build_cockpit_tile(signal: CockpitSignal, loc: UiLocale) -> CockpitTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let (icon_pref, icon_fb) = signal.icon_name();
    let icon = safe_icon(Some(icon_pref), icon_fb);
    icon.set_pixel_size(16);
    icon.add_css_class("nd-quick-tile-icon");
    icon.set_valign(gtk4::Align::Center);

    let title = gtk4::Label::new(Some(signal.title(loc)));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Fill);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_width_chars(1);

    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(12);
    arrow.add_css_class("nd-quick-tile-arrow");
    arrow.set_valign(gtk4::Align::Center);

    top.append(&icon);
    top.append(&title);
    top.append(&arrow);

    let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let badge = gtk4::Label::new(None);
    set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "检测中", "Probing"));
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    let detail = gtk4::Label::new(Some(tr(loc, "正在读取状态…", "Reading state...")));
    detail.add_css_class("nd-caption");
    detail.set_halign(gtk4::Align::Fill);
    detail.set_xalign(0.0);
    detail.set_hexpand(true);
    detail.set_single_line_mode(true);
    detail.set_ellipsize(pango::EllipsizeMode::End);
    detail.set_width_chars(1);

    bottom.append(&badge);
    bottom.append(&detail);

    col.append(&top);
    col.append(&bottom);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-tile");
    btn.set_hexpand(true);
    btn.set_tooltip_text(Some(signal.hint(loc)));
    btn.update_property(&[gtk4::accessible::Property::Label(signal.title(loc))]);
    set_pointer(&btn);

    CockpitTileWidgets { btn, badge, detail }
}

pub(super) fn apply_cockpit_tile_view(tile: &CockpitTileWidgets, view: &CockpitSignalView) {
    set_badge_state(&tile.badge, view.badge_kind, &view.badge_text);
    tile.detail.set_text(&view.detail_text);
    if view.detail_is_raw {
        tile.detail.add_css_class("nd-user-content");
        tile.detail.set_tooltip_text(Some(&view.detail_text));
    } else {
        tile.detail.remove_css_class("nd-user-content");
        tile.detail.set_tooltip_text(None);
    }
}

/// Pure single-language tooltip for `QuickTile::HealthBackup` showing its live smart target.
pub(in crate::domains::home_dashboard) fn format_health_tile_tooltip(
    target: (StudioTab, &str),
    loc: UiLocale,
) -> String {
    let dest = deep_link_destination_label(target.0, target.1, loc);
    match loc {
        UiLocale::ZhCn => format!("{}（{}）", QuickTile::HealthBackup.hint(loc), dest),
        UiLocale::EnUs => format!("{} ({})", QuickTile::HealthBackup.hint(loc), dest),
    }
}

/// Build Card 3 (`"home-launchpad"`): 2×2 Plain-Language Launchpad.
pub(in crate::domains::home_dashboard) fn build_launchpad_card(
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (lp_card, _lp_actions, lp_body) = build_section_card(
        tr(loc, "快速直达工作台", "Launchpad"),
        Some(tr(
            loc,
            "不知道设置藏在哪？从这里按用途直接进入对应的工作台。",
            "Not sure where a setting lives? Jump straight in by what you want to do.",
        )),
    );
    let lp_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    for (idx, spec) in LAUNCHPAD.iter().enumerate() {
        let (title, desc) = match loc {
            UiLocale::ZhCn => (spec.title_zh, spec.desc_zh),
            UiLocale::EnUs => (spec.title_en, spec.desc_en),
        };
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        let icon = safe_icon(Some(spec.icon_name), "applications-system-symbolic");
        icon.set_pixel_size(28);
        icon.add_css_class("nd-launch-icon");
        icon.set_valign(gtk4::Align::Center);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        col.set_hexpand(true);
        let t = gtk4::Label::new(Some(title));
        t.add_css_class("nd-section-title");
        t.set_halign(gtk4::Align::Start);
        configure_ellipsize(&t, 24);
        let d = gtk4::Label::new(Some(desc));
        d.add_css_class("nd-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_xalign(0.0);
        d.set_wrap(true);
        col.append(&t);
        col.append(&d);
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(16);
        arrow.set_valign(gtk4::Align::Center);
        row.append(&icon);
        row.append(&col);
        row.append(&arrow);

        let btn = gtk4::Button::builder().child(&row).build();
        btn.add_css_class("nd-launch-card");
        btn.set_hexpand(true);
        btn.set_tooltip_text(Some(desc));
        btn.update_property(&[gtk4::accessible::Property::Label(title)]);
        set_pointer(&btn);
        let coord_c = coord.clone();
        let (tab, card_id) = (spec.tab, spec.card_id);
        btn.connect_clicked(move |_| coord_c.navigate_to(tab, card_id));
        lp_grid.attach(&btn, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
    lp_body.append(&lp_grid);
    lp_card
}
