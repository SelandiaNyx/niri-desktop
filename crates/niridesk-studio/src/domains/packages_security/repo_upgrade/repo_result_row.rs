//! Individual search result row renderer for `"pkg-repo-search"`, handling official repo
//! Polkit install/uninstall and AUR terminal helper launches.

use crate::domains::packages_security::package_actions::{
    Request, Source, install_button, remove_button,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::RepoSearchResult;

use super::super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DesktopAppIndex, DomainCoordinator, app_icon_widget, configure_ellipsize};
use crate::runtime::StudioRuntime;

pub(super) fn build_repo_result_row(
    item: &RepoSearchResult,
    app_index: &DesktopAppIndex,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");

    let resolved_icon = app_index.resolve_icon_for_package(&item.name);
    let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 24);
    row.append(&icon_w);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.add_css_class("nd-user-content");
    col.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let repo_badge = gtk4::Label::new(Some(&item.repo));
    repo_badge.add_css_class("nd-badge");
    repo_badge.add_css_class("nd-user-content");
    if item.is_aur {
        repo_badge.add_css_class("nd-badge-accent");
    }
    top.append(&repo_badge);

    let name_lbl = gtk4::Label::new(Some(&item.name));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, 28);
    top.append(&name_lbl);

    if !item.version.is_empty() {
        let ver_lbl = gtk4::Label::new(Some(&item.version));
        ver_lbl.add_css_class("nd-caption");
        ver_lbl.add_css_class("nd-tabular");
        ver_lbl.add_css_class("nd-user-content");
        configure_ellipsize(&ver_lbl, 18);
        top.append(&ver_lbl);
    }

    if item.installed {
        let inst_badge = gtk4::Label::new(Some(tr(loc, "已安装", "Installed")));
        inst_badge.add_css_class("nd-badge");
        inst_badge.add_css_class("nd-badge-ok");
        top.append(&inst_badge);
    }
    col.append(&top);

    if !item.description.is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&item.description));
        desc_lbl.add_css_class("nd-caption");
        desc_lbl.add_css_class("nd-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&desc_lbl, 66);
        col.append(&desc_lbl);
    }
    row.append(&col);

    if item.installed {
        row.append(&remove_button(
            Request::Package(item.name.clone()),
            runtime,
            coord,
            shared,
            hooks,
            loc,
        ));
    } else {
        let source = if item.is_aur {
            Source::Aur
        } else {
            Source::Repository(&item.repo)
        };
        row.append(&install_button(
            &item.name, source, runtime, coord, shared, hooks, loc,
        ));
    }

    row
}
