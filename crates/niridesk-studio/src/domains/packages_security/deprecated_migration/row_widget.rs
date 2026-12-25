//! Three-zone comparison row widget (`.nd-migration-row`) for deprecated/orphaned foreign
//! packages with replacement selector dropdown, safe terminal migration CTA, and AUR link.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlaggedPackageAuditItem, ForeignPackageHealthStatus, aur_package_web_url,
    build_terminal_migrate_package_command, is_protected_core_package,
};

use super::super::shared::{
    AppControlShared, DomainSyncHooks, spawn_terminal_command_with_refresh,
};
use super::helpers::{format_candidate_repo_chip, format_severity_pill};
use crate::domains::{
    DomainCoordinator, confirm_destructive, configure_ellipsize, make_pill_button, safe_icon,
    set_pointer,
};
use crate::runtime::StudioRuntime;

type RenderSlotWeak = std::rc::Weak<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) fn format_open_aur_error_toast(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无法启动默认浏览器打开 AUR 页面。",
        "Could not launch default browser for the AUR page.",
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_migration_row(
    item: &FlaggedPackageAuditItem,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    migrating_pkgs: &Rc<RefCell<HashSet<String>>>,
    render_slot: &RenderSlotWeak,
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
    let pkg_lbl = gtk4::Label::new(Some(&item.name));
    pkg_lbl.add_css_class("nd-row-title");
    pkg_lbl.add_css_class("nd-tabular");
    pkg_lbl.add_css_class("nd-user-content");
    pkg_lbl.set_halign(gtk4::Align::Start);
    pkg_lbl.set_tooltip_text(Some(&item.name));
    configure_ellipsize(&pkg_lbl, 26);

    let (sev_txt, sev_cls) = format_severity_pill(&item.status, loc);
    let sev_badge = gtk4::Label::new(Some(sev_txt));
    sev_badge.add_css_class("nd-badge");
    sev_badge.add_css_class(sev_cls);
    sev_badge.set_valign(gtk4::Align::Center);

    left_top.append(&pkg_lbl);
    left_top.append(&sev_badge);
    left.append(&left_top);

    let mut meta_txt = item.installed_version.clone();
    if let Some(ref aur_v) = item.aur_version
        && aur_v != &item.installed_version
    {
        meta_txt.push_str(&format!(" -> {aur_v}"));
    }
    let ver_lbl = gtk4::Label::new(Some(&meta_txt));
    ver_lbl.add_css_class("nd-caption");
    ver_lbl.add_css_class("nd-tabular");
    ver_lbl.add_css_class("nd-user-content");
    ver_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&ver_lbl, 34);
    left.append(&ver_lbl);

    if !item.installed_desc.is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&item.installed_desc));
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

    let selected_idx = Rc::new(Cell::new(0_usize));

    if item.replacements.is_empty() {
        let no_rep = gtk4::Label::new(Some(tr(
            loc,
            "暂无自动推荐替代包",
            "No automatic replacement found",
        )));
        no_rep.add_css_class("nd-caption");
        no_rep.set_halign(gtk4::Align::Start);

        let hint = gtk4::Label::new(Some(tr(
            loc,
            "可保留现状或安全卸载此孤立外部包",
            "Keep as-is or safely remove if unused",
        )));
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

        let reason_lbl = gtk4::Label::new(None);
        reason_lbl.add_css_class("nd-caption");
        reason_lbl.add_css_class("nd-user-content");
        reason_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&reason_lbl, 44);

        let update_cand_display = {
            let cands = item.replacements.clone();
            let chip_w = repo_chip.clone();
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

                let reason = if loc.is_zh() {
                    &cand.match_reason_zh
                } else {
                    &cand.match_reason_en
                };
                let full_reason = match cand.maintainer.as_deref() {
                    Some(m) if !m.is_empty() => match loc {
                        UiLocale::ZhCn => format!("维护者：{m} · {reason}"),
                        UiLocale::EnUs => format!("Maintainer: {m} · {reason}"),
                    },
                    _ => reason.clone(),
                };
                reas_w.set_text(&full_reason);
                reas_w.set_tooltip_text(Some(&full_reason));
            }
        };

        if item.replacements.len() == 1 {
            let cand = &item.replacements[0];
            let cand_lbl = gtk4::Label::new(Some(&cand.name));
            cand_lbl.add_css_class("nd-row-title");
            cand_lbl.add_css_class("nd-tabular");
            cand_lbl.add_css_class("nd-user-content");
            cand_lbl.set_halign(gtk4::Align::Start);
            cand_lbl.set_tooltip_text(Some(&cand.name));
            configure_ellipsize(&cand_lbl, 26);
            right_top.append(&cand_lbl);
        } else {
            let names: Vec<&str> = item.replacements.iter().map(|c| c.name.as_str()).collect();
            let model = gtk4::StringList::new(&names);
            let dd = gtk4::DropDown::builder()
                .model(&model)
                .selected(0)
                .build();
            dd.add_css_class("nd-user-content");
            set_pointer(&dd);
            let sel_r = Rc::clone(&selected_idx);
            let upd = update_cand_display.clone();
            dd.connect_selected_notify(move |d| {
                let idx = d.selected() as usize;
                sel_r.set(idx);
                upd(idx);
            });
            right_top.append(&dd);
        }

        right_top.append(&repo_chip);
        right.append(&right_top);
        right.append(&reason_lbl);
        update_cand_display(0);
    }
    row.append(&right);

    // 4. Trailing Action Cluster
    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    trailing.set_valign(gtk4::Align::Center);

    if !item.replacements.is_empty() {
        let is_busy = migrating_pkgs.borrow().contains(&item.name);
        let protected = is_protected_core_package(&item.name);
        let mig_btn = gtk4::Button::with_label(if is_busy {
            tr(loc, "迁移中…", "Migrating…")
        } else {
            tr(loc, "一键终端迁移", "Migrate in Terminal")
        });
        mig_btn.add_css_class("nd-action-primary");
        set_pointer(&mig_btn);

        if runtime.read_only_mode {
            mig_btn.set_sensitive(false);
            mig_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if protected {
            mig_btn.set_sensitive(false);
            mig_btn.set_tooltip_text(Some(tr(
                loc,
                "核心系统软件包已受保护，不可在此迁移移除。",
                "Protected core system package cannot be migrated here.",
            )));
        } else if is_busy {
            mig_btn.set_sensitive(false);
        } else {
            let old_pkg = item.name.clone();
            let cands = item.replacements.clone();
            let sel_r = Rc::clone(&selected_idx);
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            let mig_r = Rc::clone(migrating_pkgs);
            let r_slot_c = render_slot.clone();

            mig_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let Some(cand) = cands.get(sel_r.get()) else {
                    return;
                };
                let new_pkg = cand.name.clone();
                let new_is_aur = !cand.is_official;
                if new_is_aur && shared_c.aur_helper.borrow().is_none() {
                    coord_c.toast(tr(
                        loc,
                        "未检测到 paru 或 yay，请先在上方安装 AUR 助手后再迁移此软件。",
                        "No AUR helper (paru/yay) detected; install one above before migrating to an AUR replacement.",
                    ));
                    return;
                }
                let cmd_res =
                    build_terminal_migrate_package_command(&old_pkg, &new_pkg, new_is_aur);
                if let Err(ref err) = cmd_res {
                    let msg = match loc {
                        UiLocale::ZhCn => format!("无法构建迁移命令：{err}"),
                        UiLocale::EnUs => format!("Cannot build migration command: {err}"),
                    };
                    coord_c.toast(&msg);
                    return;
                }

                let heading = match loc {
                    UiLocale::ZhCn => format!("在终端迁移 {old_pkg} 到 {new_pkg}？"),
                    UiLocale::EnUs => format!("Migrate {old_pkg} to {new_pkg} in terminal?"),
                };
                let body = match (new_is_aur, loc) {
                    (false, UiLocale::ZhCn) => format!(
                        "将打开外部终端先从官方仓库同步安装 {new_pkg}，安装成功后再以安全模式卸载旧包 {old_pkg}（绝不级联删除其他软件）。是否继续？"
                    ),
                    (true, UiLocale::ZhCn) => format!(
                        "将打开外部终端通过 AUR 助手构建安装 {new_pkg}，安装成功后再以安全模式卸载旧包 {old_pkg}（绝不级联删除其他软件）。是否继续？"
                    ),
                    (false, UiLocale::EnUs) => format!(
                        "Opens an interactive terminal to install {new_pkg} via pacman -Syu --needed and then safely remove {old_pkg} via pacman -Rn (never -Rns)."
                    ),
                    (true, UiLocale::EnUs) => format!(
                        "Opens an interactive terminal to build {new_pkg} from AUR and then safely remove {old_pkg} via pacman -Rn (never -Rns)."
                    ),
                };

                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let shared_run = shared_c.clone();
                let hooks_run = hooks_c.clone();
                let mig_run = Rc::clone(&mig_r);
                let old_run = old_pkg.clone();
                let slot_run = r_slot_c.clone();

                confirm_destructive(
                    Some(btn),
                    &heading,
                    &body,
                    tr(loc, "打开终端迁移", "Open Terminal"),
                    move || {
                        mig_run.borrow_mut().insert(old_run.clone());
                        if let Some(slot_rc) = slot_run.upgrade()
                            && let Some(ref f) = *slot_rc.borrow()
                        {
                            f();
                        }
                        spawn_terminal_command_with_refresh(
                            cmd_res,
                            tr(
                                loc,
                                "已启动终端迁移会话，完成后将自动重新巡检。",
                                "Launched terminal migration session; will rescan automatically on exit.",
                            ),
                            tr(loc, "启动迁移终端失败", "Failed launching migration terminal"),
                            tr(
                                loc,
                                "未检测到可用终端模拟器或软件包名非法。",
                                "No supported terminal emulator found or invalid package name.",
                            ),
                            None,
                            &rt_run,
                            &coord_run,
                            &shared_run,
                            &hooks_run,
                            loc,
                        );
                    },
                );
            });
        }
        trailing.append(&mig_btn);
    }

    let aur_btn = make_pill_button(tr(loc, "AUR 页面", "AUR Page"), false);
    if matches!(item.status, ForeignPackageHealthStatus::RemovedFromAur) {
        aur_btn.set_sensitive(false);
        aur_btn.set_tooltip_text(Some(tr(
            loc,
            "该包已从 AUR 移除",
            "Removed from AUR",
        )));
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
