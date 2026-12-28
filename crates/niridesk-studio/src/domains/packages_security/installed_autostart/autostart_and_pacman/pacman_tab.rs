//! Installed Arch package rows. Filter locally and share the same non-privileged preview
//! and guarded removal dialog as repository and store results. Never resolve a terminal
//! or run a subprocess on the GTK thread.

use gtk4::prelude::*;
use crate::domains::packages_security::package_actions::{Request, remove_button};
use super::super::browser_card::BrowserRenderState;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::super::shared::{
    AppControlShared, DomainSyncHooks,
    PkgBrowserTab,
};
use super::super::helpers::format_browser_summary;
use super::helpers::{
    MAX_PKG_DESC_CHARS, MAX_PKG_NAME_CHARS, MAX_PKG_VERSION_CHARS, filter_and_sort_packages,
    package_origin_badge_spec, package_tooltip, sanitize_display_text,
};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_list, configure_ellipsize,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

// Single internal call site (`browser_card.rs`); shares the tab builder interface.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::packages_security::installed_autostart) fn populate_arch_packages_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let installed_packages = shared.installed_pkgs.borrow();
    let app_index = shared.app_index.borrow();

    let matched = filter_and_sort_packages(&installed_packages, state.tab, state.sort, state.query);
    let total = matched.len();
    let page = state.pager.window(total);

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 个包"),
        UiLocale::EnUs => format!("{total} Pkgs"),
    });
    summary_lbl.set_text(&format_browser_summary(
        page.clone(),
        total,
        installed_packages.len(),
        false,
        locale,
    ));

    if matched.is_empty() {
        let empty_msg = if state.tab == PkgBrowserTab::Orphans && state.query.is_empty() {
            tr(
                locale,
                "当前系统没有孤立依赖包，非常干净。",
                "No orphan packages detected; your system is clean.",
            )
        } else {
            tr(
                locale,
                "未找到匹配的已安装软件包。",
                "No matching installed packages found.",
            )
        };
        let empty = gtk4::Label::new(Some(empty_msg));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let pkgs_list = build_list();
    for (_, pkg) in matched.into_iter().skip(page.start).take(page.len()) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = app_index.resolve_icon_for_package(&pkg.name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let display_name = sanitize_display_text(&pkg.name, MAX_PKG_NAME_CHARS);
        let display_ver = sanitize_display_text(&pkg.version, MAX_PKG_VERSION_CHARS);
        let display_desc = sanitize_display_text(&pkg.description, MAX_PKG_DESC_CHARS);

        let head_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_lbl = gtk4::Label::new(Some(&display_name));
        name_lbl.add_css_class("nd-row-title");
        name_lbl.add_css_class("nd-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 34);

        let ver_lbl = gtk4::Label::new(Some(&display_ver));
        ver_lbl.add_css_class("nd-caption");
        ver_lbl.add_css_class("nd-tabular");
        ver_lbl.add_css_class("nd-user-content");
        ver_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&ver_lbl, 22);

        head_line.append(&name_lbl);
        head_line.append(&ver_lbl);
        col.append(&head_line);

        if !display_desc.is_empty() {
            let desc_lbl = gtk4::Label::new(Some(&display_desc));
            desc_lbl.add_css_class("nd-caption");
            desc_lbl.add_css_class("nd-user-content");
            desc_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&desc_lbl, 66);
            col.append(&desc_lbl);
        }

        let tip = package_tooltip(pkg);
        col.set_tooltip_text(Some(&tip));
        row.append(&col);

        let (badge_txt, badge_cls) = package_origin_badge_spec(pkg, locale);
        let origin_badge = gtk4::Label::new(Some(badge_txt));
        origin_badge.add_css_class("nd-badge");
        if let Some(cls) = badge_cls {
            origin_badge.add_css_class(cls);
        }
        row.append(&origin_badge);

        if pkg.installed_size_bytes > 0 {
            let sz_txt = format_bytes_compact(pkg.installed_size_bytes);
            let sz_badge = gtk4::Label::new(Some(&sz_txt));
            sz_badge.add_css_class("nd-badge");
            sz_badge.add_css_class("nd-tabular");
            row.append(&sz_badge);
        }

        row.append(&remove_button(
            if state.tab == PkgBrowserTab::Orphans {
                Request::Orphans(vec![pkg.name.clone()])
            } else {
                Request::Package(pkg.name.clone())
            }, rt, coord, shared, hooks, locale,
        ));
        pkgs_list.append(&row);
    }
    container.append(&pkgs_list);
}
