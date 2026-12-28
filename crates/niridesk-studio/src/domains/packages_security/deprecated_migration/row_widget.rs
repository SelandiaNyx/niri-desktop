//! Three-zone comparison row widget (`.nd-migration-row`) for deprecated/orphaned foreign
//! packages with replacement selector dropdown, separately reviewed install and removal, and AUR link.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlaggedPackageAuditItem, ForeignPackageHealthStatus, aur_package_web_url,
    is_protected_core_package,
};

use super::super::package_actions::{Request, Source, install_button, remove_button};
use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::helpers::{
    MAX_PKG_DESC_CHARS, MAX_PKG_NAME_CHARS, format_candidate_repo_chip,
    format_candidate_version_line, format_migrate_confirm_copy, format_no_replacement_copy,
    format_package_version_meta, format_replacement_reason, format_severity_pill,
    sanitize_migration_display_text,
};
use crate::domains::{
    DomainCoordinator, clear_box_children, configure_ellipsize, make_pill_button, safe_icon,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) fn format_open_aur_error_toast(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无法启动默认浏览器打开 AUR 页面。",
        "Could not launch default browser for the AUR page.",
    )
}

pub(super) fn build_migration_row(
    item: &FlaggedPackageAuditItem,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.add_css_class("nd-row");
    row.add_css_class("nd-migration-row");
    row.set_hexpand(true);

    // 1. Left Zone — Installed Package
    let left = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    left.set_hexpand(true);
    left.set_size_request(200, -1);

    let left_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let safe_pkg_name = sanitize_migration_display_text(&item.name, MAX_PKG_NAME_CHARS);
    let pkg_lbl = gtk4::Label::new(Some(&safe_pkg_name));
    pkg_lbl.add_css_class("nd-row-title");
    pkg_lbl.add_css_class("nd-tabular");
    pkg_lbl.add_css_class("nd-user-content");
    pkg_lbl.set_halign(gtk4::Align::Start);
    pkg_lbl.set_tooltip_text(Some(&safe_pkg_name));
    configure_ellipsize(&pkg_lbl, 26);

    let (sev_txt, sev_cls) = format_severity_pill(&item.status, loc);
    let sev_badge = gtk4::Label::new(Some(sev_txt));
    sev_badge.add_css_class("nd-badge");
    sev_badge.add_css_class(sev_cls);
    sev_badge.set_valign(gtk4::Align::Center);

    left_top.append(&pkg_lbl);
    left_top.append(&sev_badge);
    left.append(&left_top);

    let meta_txt =
        format_package_version_meta(&item.installed_version, item.aur_version.as_deref());
    let ver_lbl = gtk4::Label::new(Some(&meta_txt));
    ver_lbl.add_css_class("nd-caption");
    ver_lbl.add_css_class("nd-tabular");
    ver_lbl.add_css_class("nd-user-content");
    ver_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&ver_lbl, 34);
    left.append(&ver_lbl);

    let safe_desc = sanitize_migration_display_text(&item.installed_desc, MAX_PKG_DESC_CHARS);
    if !safe_desc.is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&safe_desc));
        desc_lbl.add_css_class("nd-caption");
        desc_lbl.add_css_class("nd-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&desc_lbl, 42);
        left.append(&desc_lbl);
    }
    row.append(&left);

    // 2. Center Arrow
    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(16);
    arrow.add_css_class("nd-nav-icon");
    arrow.set_valign(gtk4::Align::Center);
    row.append(&arrow);

    // 3. Right Zone — Recommended Replacement
    let right = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    right.set_hexpand(true);
    right.set_size_request(220, -1);

    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing.set_valign(gtk4::Align::Center);
    let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    trailing.append(&controls);

    if item.replacements.is_empty() {
        let (no_rep_txt, hint_txt) = format_no_replacement_copy(&item.status, loc);
        let no_rep = gtk4::Label::new(Some(no_rep_txt));
        no_rep.add_css_class("nd-caption");
        no_rep.set_halign(gtk4::Align::Start);

        let hint = gtk4::Label::new(Some(hint_txt));
        hint.add_css_class("nd-caption");
        hint.set_halign(gtk4::Align::Start);
        hint.set_wrap(true);
        hint.set_xalign(0.0);

        right.append(&no_rep);
        right.append(&hint);
    } else {
        let right_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let repo_chip = gtk4::Label::new(None);
        repo_chip.add_css_class("nd-badge");
        repo_chip.set_valign(gtk4::Align::Center);

        let cand_ver_lbl = gtk4::Label::new(None);
        cand_ver_lbl.add_css_class("nd-caption");
        cand_ver_lbl.add_css_class("nd-tabular");
        cand_ver_lbl.add_css_class("nd-user-content");
        cand_ver_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&cand_ver_lbl, 34);

        let reason_lbl = gtk4::Label::new(None);
        reason_lbl.add_css_class("nd-caption");
        reason_lbl.add_css_class("nd-user-content");
        reason_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&reason_lbl, 44);

        let update_cand_display = {
            let cands = item.replacements.clone();
            let old = item.name.clone();
            let runtime = runtime.clone();
            let coord = coord.clone();
            let shared = shared.clone();
            let hooks = hooks.clone();
            let controls = controls.downgrade();
            let chip_w = repo_chip.clone();
            let ver_w = cand_ver_lbl.clone();
            let reas_w = reason_lbl.clone();
            move |idx: usize| {
                let Some(cand) = cands.get(idx) else {
                    return;
                };
                for cls in ["nd-badge-ok", "nd-badge-accent", "nd-user-content"] {
                    chip_w.remove_css_class(cls);
                }
                let (chip_txt, chip_cls, is_user_content) = format_candidate_repo_chip(cand, loc);
                chip_w.add_css_class(chip_cls);
                if is_user_content {
                    chip_w.add_css_class("nd-user-content");
                }
                chip_w.set_text(&chip_txt);

                let ver_txt = format_candidate_version_line(&cand.version);
                ver_w.set_text(&ver_txt);
                ver_w.set_visible(!ver_txt.is_empty());

                let full_reason = format_replacement_reason(cand, loc);
                reas_w.set_text(&full_reason);
                reas_w.set_tooltip_text(Some(&full_reason));

                // Rebuild the action when selection or installed state changes.
                // The removal is always a new review, even after a successful build.
                let Some(controls) = controls.upgrade() else {
                    return;
                };
                clear_box_children(&controls);
                if old == cand.name || is_protected_core_package(&old) {
                    return;
                }
                let button = if cand.is_installed {
                    let req = Request::Replaced {
                        old: old.clone(),
                        new: cand.name.clone(),
                    };
                    let button = remove_button(req, &runtime, &coord, &shared, &hooks, loc);
                    button.set_label(tr(loc, "复核旧包", "Review old package"));
                    button
                } else {
                    let source = if cand.is_official {
                        Source::Repository(&cand.repo)
                    } else {
                        Source::Aur
                    };
                    let button =
                        install_button(&cand.name, source, &runtime, &coord, &shared, &hooks, loc);
                    if cand.is_official {
                        button.set_label(tr(loc, "安装替代包", "Install replacement"));
                    }
                    button
                };
                if button.is_sensitive() {
                    let (_, detail) =
                        format_migrate_confirm_copy(&old, &cand.name, !cand.is_official, loc);
                    button.set_tooltip_text(Some(&detail));
                }
                controls.append(&button);
            }
        };

        if item.replacements.len() == 1 {
            let cand = &item.replacements[0];
            let safe_cand_name = sanitize_migration_display_text(&cand.name, MAX_PKG_NAME_CHARS);
            let cand_lbl = gtk4::Label::new(Some(&safe_cand_name));
            cand_lbl.add_css_class("nd-row-title");
            cand_lbl.add_css_class("nd-tabular");
            cand_lbl.add_css_class("nd-user-content");
            cand_lbl.set_halign(gtk4::Align::Start);
            cand_lbl.set_tooltip_text(Some(&safe_cand_name));
            configure_ellipsize(&cand_lbl, 26);
            right_top.append(&cand_lbl);
        } else {
            let names: Vec<String> = item
                .replacements
                .iter()
                .map(|c| sanitize_migration_display_text(&c.name, MAX_PKG_NAME_CHARS))
                .collect();
            let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
            let model = gtk4::StringList::new(&name_refs);
            let dd = gtk4::DropDown::builder().model(&model).selected(0).build();
            dd.add_css_class("nd-user-content");
            set_pointer(&dd);
            let upd = update_cand_display.clone();
            dd.connect_selected_notify(move |d| {
                let idx = d.selected() as usize;
                upd(idx);
            });
            right_top.append(&dd);
        }

        right_top.append(&repo_chip);
        right.append(&right_top);
        right.append(&cand_ver_lbl);
        right.append(&reason_lbl);
        update_cand_display(0);
    }
    row.append(&right);

    let aur_btn = make_pill_button(tr(loc, "AUR 页面", "AUR Page"), false);
    if matches!(item.status, ForeignPackageHealthStatus::RemovedFromAur) {
        aur_btn.set_sensitive(false);
        aur_btn.set_tooltip_text(Some(tr(loc, "该包已从 AUR 移除", "Removed from AUR")));
    } else {
        let pkg_name = item.name.clone();
        let coord_u = coord.clone();
        aur_btn.set_tooltip_text(Some(tr(
            loc,
            "在默认浏览器打开该软件包的 AUR 页面",
            "Open AUR package page in default browser",
        )));
        aur_btn.connect_clicked(move |_| {
            let Ok(url) = aur_package_web_url(&pkg_name) else {
                return;
            };
            let coord_launch = coord_u.clone();
            let toast_w = coord_u.toast_overlay.downgrade();
            let expected_gen = coord_u.generation();
            gtk4::gio::AppInfo::launch_default_for_uri_async(
                &url,
                gtk4::gio::AppLaunchContext::NONE,
                gtk4::gio::Cancellable::NONE,
                move |res| {
                    if let Err(err) = res {
                        tracing::warn!(%err, "launch_default_for_uri_async failed for AUR package URL");
                        if coord_launch.generation() == expected_gen
                            && toast_w.upgrade().is_some_and(|t| t.is_mapped())
                        {
                            coord_launch.toast(format_open_aur_error_toast(loc));
                        }
                    }
                },
            );
        });
    }
    trailing.append(&aur_btn);

    row.append(&trailing);
    row
}
