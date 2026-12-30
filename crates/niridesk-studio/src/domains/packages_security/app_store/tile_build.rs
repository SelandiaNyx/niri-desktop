//! Curated app tile builder for `app_store` with weak button handles and RO guards.
//!
//! # Responsibilities
//! - Renders each curated app tile (icon, original upstream brand name marked `.nd-user-content`,
//!   package/AUR/status badges, 2-line description, and contextual action footer).
//! - Delegates reviewed Polkit actions and interactive AUR builds to `package_actions`.
//!   Filtering never grants an old selection permission to install.

use crate::domains::packages_security::package_actions::{
    Request, Source, install_button, remove_button,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::CuratedAppEntry;

use crate::domains::packages_security::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, safe_icon};
use crate::runtime::StudioRuntime;

pub(super) fn build_curated_app_tile(
    entry: &CuratedAppEntry,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    tile.add_css_class("nd-tile");
    tile.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = safe_icon(Some(&entry.icon_name), "application-x-executable-symbolic");
    icon.set_pixel_size(24);
    icon.set_valign(gtk4::Align::Center);
    top.append(&icon);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(entry.title(loc.is_zh())));
    title_lbl.add_css_class("nd-row-title");
    // Upstream software brand names (e.g. `Firefox`, `Chromium`, `GIMP`, `OBS Studio`, `Yazi`)
    // are intentionally preserved verbatim rather than awkwardly translated.
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_lbl.set_max_width_chars(22);
    title_lbl.set_tooltip_text(Some(entry.title(loc.is_zh())));
    title_col.append(&title_lbl);

    let badges_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let pkg_badge = gtk4::Label::new(Some(&entry.package_name));
    pkg_badge.add_css_class("nd-badge");
    pkg_badge.add_css_class("nd-user-content");
    pkg_badge.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    pkg_badge.set_max_width_chars(14);
    badges_row.append(&pkg_badge);

    let status_badge = gtk4::Label::new(Some(if entry.installed {
        tr(loc, "已安装", "Installed")
    } else if entry.is_aur {
        "AUR"
    } else {
        tr(loc, "未安装", "Available")
    }));
    status_badge.add_css_class("nd-badge");
    if entry.installed {
        status_badge.add_css_class("nd-badge-ok");
    } else if entry.is_aur {
        status_badge.add_css_class("nd-badge-accent");
    }
    badges_row.append(&status_badge);

    title_col.append(&badges_row);
    top.append(&title_col);
    tile.append(&top);

    let desc_lbl = gtk4::Label::new(Some(entry.desc(loc.is_zh())));
    desc_lbl.add_css_class("nd-caption");
    desc_lbl.set_halign(gtk4::Align::Fill);
    desc_lbl.set_xalign(0.0);
    desc_lbl.set_hexpand(true);
    desc_lbl.set_wrap(true);
    desc_lbl.set_lines(2);
    desc_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    desc_lbl.set_max_width_chars(24);
    desc_lbl.set_vexpand(true);
    desc_lbl.set_tooltip_text(Some(entry.desc(loc.is_zh())));
    tile.append(&desc_lbl);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    footer.set_halign(gtk4::Align::End);

    if entry.installed {
        footer.append(&super::manage::button(
            &entry.package_name,
            runtime,
            coord,
            shared,
            hooks,
            loc,
        ));
        footer.append(&remove_button(
            Request::Package(entry.package_name.clone()),
            runtime,
            coord,
            shared,
            hooks,
            loc,
        ));
    } else {
        let source = if entry.is_aur {
            Source::Aur
        } else {
            Source::Default
        };
        footer.append(&install_button(
            &entry.package_name,
            source,
            runtime,
            coord,
            shared,
            hooks,
            loc,
        ));
    }

    tile.append(&footer);
    tile
}
