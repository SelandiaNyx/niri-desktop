//! Card `"pkg-repo-search"`: One-click safe system upgrade strip (with optional Snapper
//! pre-upgrade snapshot) and live Arch official repo / AUR search.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PackageOpOutcome, RepoSearchResult, run_safe_system_upgrade_via_polkit, search_arch_packages};

use super::super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, format_aur_badge_text,
    sync_after_package_mutation, toast_polkit_package_error,
};
use super::repo_result_row::build_repo_result_row;
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, confirm_destructive,
    make_pill_button, safe_icon, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn format_upgrade_result_banner(outcome: &PackageOpOutcome, loc: UiLocale) -> String {
    match (outcome.success, outcome.snapshot_created.as_deref(), loc) {
        (true, Some(snap_id), UiLocale::ZhCn) => {
            format!("已创建 Snapper 快照 #{snap_id} 并完成全系统更新。")
        }
        (true, None, UiLocale::ZhCn) => "已完成全系统更新。".to_string(),
        (false, Some(snap_id), UiLocale::ZhCn) => {
            format!("已创建 Snapper 快照 #{snap_id}，但系统更新未完全成功，请展开下方日志排查。")
        }
        (false, None, UiLocale::ZhCn) => {
            "全系统更新未成功，请展开下方输出日志排查原因。".to_string()
        }
        (true, Some(snap_id), UiLocale::EnUs) => {
            format!("Created Snapper root snapshot #{snap_id} and completed full system upgrade.")
        }
        (true, None, UiLocale::EnUs) => "Completed full system upgrade.".to_string(),
        (false, Some(snap_id), UiLocale::EnUs) => format!(
            "Created Snapper root snapshot #{snap_id}, but system upgrade reported errors; inspect log below."
        ),
        (false, None, UiLocale::EnUs) => {
            "System upgrade did not complete cleanly; inspect log output below.".to_string()
        }
    }
}

pub(in crate::domains::packages_security) fn format_repo_search_summary(
    count: usize,
    include_aur: bool,
    loc: UiLocale,
) -> String {
    match (include_aur, loc) {
        (true, UiLocale::ZhCn) => format!("检索到 {count} 个官方仓库与 AUR 匹配项"),
        (false, UiLocale::ZhCn) => format!("检索到 {count} 个官方仓库匹配项"),
        (true, UiLocale::EnUs) => format!("Found {count} official & AUR package matches"),
        (false, UiLocale::EnUs) => format!("Found {count} official repository matches"),
    }
}

pub(in crate::domains::packages_security) fn build_repo_search_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (repo_card, repo_actions, repo_body) = build_section_card(
        tr(loc, "安全系统更新与软件源搜索", "Safe System Upgrade & Live Repo Search"),
        Some(tr(
            loc,
            "先建 Snapper 快照再执行完整系统更新；实时检索 Arch 官方仓库与 AUR 软件包并快速安装或卸载。",
            "Run full Arch system upgrades with optional pre-upgrade Snapper snapshots, and search official repos & AUR live.",
        )),
    );

    let aur_badge = gtk4::Label::new(Some(&format_aur_badge_text(
        shared.aur_helper.borrow().as_deref(),
        loc,
    )));
    aur_badge.add_css_class("nd-badge");
    aur_badge.add_css_class("nd-badge-accent");
    repo_actions.append(&aur_badge);

    // ========================================================================
    // 1. One-Click Safe System Upgrade Strip
    // ========================================================================
    let upgrade_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    upgrade_strip.add_css_class("nd-inset");

    let upg_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let upg_icon = safe_icon(
        Some("software-update-available-symbolic"),
        "emblem-system-symbolic",
    );
    upg_icon.set_pixel_size(24);
    upg_icon.set_valign(gtk4::Align::Center);
    upg_top.append(&upg_icon);

    let upg_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    upg_col.set_hexpand(true);
    let upg_title = gtk4::Label::new(Some(tr(
        loc,
        "一键安全全系统更新",
        "One-Click Safe System Upgrade",
    )));
    upg_title.add_css_class("nd-row-title");
    upg_title.set_halign(gtk4::Align::Start);

    let upg_desc = gtk4::Label::new(Some(tr(
        loc,
        "通过 Polkit 执行完整系统同步更新；若已配置 Snapper 根卷，将优先自动留存回滚快照。",
        "Performs a full pacman system upgrade via Polkit; automatically snapshots root via Snapper first when configured.",
    )));
    upg_desc.add_css_class("nd-caption");
    upg_desc.set_halign(gtk4::Align::Start);
    upg_desc.set_wrap(true);
    upg_desc.set_xalign(0.0);
    upg_col.append(&upg_title);
    upg_col.append(&upg_desc);
    upg_top.append(&upg_col);

    let upgrade_btn = gtk4::Button::with_label(tr(loc, "安全全系统更新", "Safe System Upgrade"));
    upgrade_btn.add_css_class("nd-action-primary");
    upgrade_btn.set_valign(gtk4::Align::Center);
    set_pointer(&upgrade_btn);
    if runtime.read_only_mode {
        upgrade_btn.set_sensitive(false);
        upgrade_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    upg_top.append(&upgrade_btn);
    upgrade_strip.append(&upg_top);

    let snap_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let snap_lbl = gtk4::Label::new(Some(tr(
        loc,
        "更新前自动创建 Snapper 快照",
        "Create Snapper snapshot before upgrade",
    )));
    snap_lbl.add_css_class("nd-caption");
    snap_lbl.set_halign(gtk4::Align::Start);
    snap_lbl.set_hexpand(true);

    let snapper_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    snapper_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        snap_lbl.upcast_ref(),
    ])]);
    set_pointer(&snapper_sw);
    if runtime.read_only_mode {
        snapper_sw.set_sensitive(false);
    }
    snap_row.append(&snap_lbl);
    snap_row.append(&snapper_sw);
    upgrade_strip.append(&snap_row);

    let upgrade_outcome_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    upgrade_outcome_box.set_visible(false);
    upgrade_strip.append(&upgrade_outcome_box);

    repo_body.append(&upgrade_strip);

    // Wire Safe System Upgrade button
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let sw_w = snapper_sw;
        let out_box = upgrade_outcome_box;

        upgrade_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            if shared_c.pkg_op_busy.get() {
                coord_c.toast(tr(
                    loc,
                    "当前已有软件包维护任务正在执行，请稍候完成。",
                    "Another package operation is already running; please wait.",
                ));
                return;
            }
            let want_snap = sw_w.is_active();
            let heading = tr(loc, "执行安全全系统更新？", "Run Safe System Upgrade?");
            let body = if want_snap {
                tr(
                    loc,
                    "将先尝试通过 Polkit 创建 Snapper 根卷快照，再同步更新整个 Arch 系统软件包。",
                    "Requests Polkit authorization to create a pre-upgrade Snapper root snapshot (if configured) and run a full pacman system upgrade.",
                )
            } else {
                tr(
                    loc,
                    "已关闭更新前快照，将直接通过 Polkit 同步更新整个 Arch 系统软件包。",
                    "Snapshot before upgrade is toggled off; requests Polkit authorization to run a full pacman system upgrade.",
                )
            };

            let btn_run = btn.downgrade();
            let sw_run = sw_w.downgrade();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let out_run = out_box.downgrade();

            let go = move || {
                if shared_run.pkg_op_busy.replace(true) {
                    coord_run.toast(tr(
                        loc,
                        "当前已有软件包维护任务正在执行，请稍候完成。",
                        "Another package operation is already running; please wait.",
                    ));
                    return;
                }
                if let Some(b) = btn_run.upgrade() {
                    b.set_sensitive(false);
                    b.set_label(tr(loc, "更新中…", "Upgrading…"));
                }
                if let Some(sw) = sw_run.upgrade() {
                    sw.set_sensitive(false);
                }
                if let Some(out) = out_run.upgrade() {
                    clear_box_children(&out);
                    let prog_lbl = gtk4::Label::new(Some(tr(
                        loc,
                        "正在执行系统快照与 pacman 全量同步更新，请稍候…",
                        "Running pre-upgrade snapshot and full pacman system upgrade...",
                    )));
                    prog_lbl.add_css_class("nd-caption");
                    prog_lbl.set_halign(gtk4::Align::Start);
                    out.append(&prog_lbl);
                    out.set_visible(true);
                }

                let btn_done = btn_run.clone();
                let sw_done = sw_run.clone();
                let rt_done = rt_run.clone();
                let coord_done = coord_run.clone();
                let shared_done = shared_run.clone();
                let hooks_done = hooks_run.clone();
                let out_done = out_run.clone();

                coord_run.spawn_scoped(
                    &rt_run,
                    async move { run_safe_system_upgrade_via_polkit(want_snap).await },
                    move |res| {
                        shared_done.pkg_op_busy.set(false);
                        if let Some(b) = btn_done.upgrade() {
                            b.set_sensitive(!rt_done.read_only_mode);
                            b.set_label(tr(loc, "安全全系统更新", "Safe System Upgrade"));
                        }
                        if let Some(sw) = sw_done.upgrade() {
                            sw.set_sensitive(!rt_done.read_only_mode);
                        }
                        let Some(out_done) = out_done.upgrade() else {
                            return;
                        };
                        clear_box_children(&out_done);

                        match res {
                            Ok(outcome) => {
                                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                                if let Some(ref snap_id) = outcome.snapshot_created {
                                    let snap_badge_txt = format!("Snapper #{snap_id}");
                                    let snap_badge = gtk4::Label::new(Some(&snap_badge_txt));
                                    snap_badge.add_css_class("nd-badge");
                                    snap_badge.add_css_class("nd-badge-ok");
                                    snap_badge.add_css_class("nd-user-content");
                                    row.append(&snap_badge);
                                }
                                let banner = format_upgrade_result_banner(&outcome, loc);
                                let banner_lbl = gtk4::Label::new(Some(&banner));
                                banner_lbl.add_css_class("nd-caption");
                                banner_lbl.set_halign(gtk4::Align::Start);
                                banner_lbl.set_wrap(true);
                                banner_lbl.set_xalign(0.0);
                                row.append(&banner_lbl);
                                out_done.append(&row);

                                if !outcome.output_tail.trim().is_empty() {
                                    let exp = gtk4::Expander::builder()
                                        .label(tr(loc, "查看更新输出日志", "View Upgrade Output"))
                                        .expanded(!outcome.success)
                                        .build();
                                    let tail_lbl =
                                        gtk4::Label::new(Some(&outcome.output_tail));
                                    tail_lbl.add_css_class("nd-caption");
                                    tail_lbl.add_css_class("nd-tabular");
                                    tail_lbl.add_css_class("nd-user-content");
                                    tail_lbl.set_halign(gtk4::Align::Start);
                                    tail_lbl.set_xalign(0.0);
                                    tail_lbl.set_selectable(true);
                                    let sc = gtk4::ScrolledWindow::builder()
                                        .hscrollbar_policy(gtk4::PolicyType::Never)
                                        .vscrollbar_policy(gtk4::PolicyType::Automatic)
                                        .max_content_height(150)
                                        .hexpand(true)
                                        .child(&tail_lbl)
                                        .build();
                                    exp.set_child(Some(&sc));
                                    out_done.append(&exp);
                                }
                                out_done.set_visible(true);
                                coord_done.toast(&banner);
                                sync_after_package_mutation(
                                    &rt_done,
                                    &coord_done,
                                    &shared_done,
                                    &hooks_done,
                                    loc,
                                    outcome.success,
                                );
                            }
                            Err(err) => {
                                out_done.set_visible(false);
                                toast_polkit_package_error(
                                    &coord_done,
                                    &err,
                                    "系统更新",
                                    "upgrade system",
                                    loc,
                                );
                            }
                        }
                    },
                );
            };

            if want_snap {
                confirm_suggested_action(
                    Some(btn),
                    heading,
                    body,
                    tr(loc, "授权更新", "Upgrade System"),
                    go,
                );
            } else {
                confirm_destructive(
                    Some(btn),
                    heading,
                    body,
                    tr(loc, "授权更新", "Upgrade System"),
                    go,
                );
            }
        });
    }

    // ========================================================================
    // 2. Live Arch Repo & AUR Package Search
    // ========================================================================
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_margin_top(2);
    sep.set_margin_bottom(2);
    repo_body.append(&sep);

    let search_hdr = gtk4::Label::new(Some(tr(
        loc,
        "实时软件源与 AUR 检索",
        "Live Arch Repo & AUR Search",
    )));
    search_hdr.add_css_class("nd-group-label");
    search_hdr.set_halign(gtk4::Align::Start);
    repo_body.append(&search_hdr);

    let search_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let repo_search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入关键词搜索 Arch 官方仓库或 AUR 软件包（如：Zed、Yazi、Steam）…",
            "Search official Arch repos & AUR packages (e.g. firefox, zed)...",
        ))
        .hexpand(true)
        .build();

    let aur_toggle = gtk4::CheckButton::with_label(tr(loc, "包含 AUR", "Include AUR"));
    aur_toggle.set_active(shared.aur_helper.borrow().is_some());
    aur_toggle.set_valign(gtk4::Align::Center);
    set_pointer(&aur_toggle);
    if shared.aur_helper.borrow().is_none() {
        aur_toggle.set_tooltip_text(Some(tr(
            loc,
            "未检测到 paru 或 yay，检索时将自动回退至官方仓库。",
            "No paru or yay helper detected; search falls back cleanly to official repos.",
        )));
    }

    let search_btn = make_pill_button(tr(loc, "搜索软件源", "Search Repos"), true);
    search_bar.append(&repo_search_entry);
    search_bar.append(&aur_toggle);
    search_bar.append(&search_btn);
    repo_body.append(&search_bar);

    let search_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "输入关键词后点击「搜索软件源」或按 Enter 开始检索（官方包支持一键 Polkit 安装）。",
        "Enter a keyword and click Search Repos (or press Enter); official packages support one-click Polkit install.",
    )));
    search_status_lbl.add_css_class("nd-caption");
    search_status_lbl.set_halign(gtk4::Align::Start);
    search_status_lbl.set_wrap(true);
    search_status_lbl.set_xalign(0.0);
    repo_body.append(&search_status_lbl);

    let results_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let results_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(160)
        .max_content_height(380)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&results_list_box)
        .build();
    repo_body.append(&results_scroller);

    let last_results: Rc<RefCell<Vec<RepoSearchResult>>> = Rc::new(RefCell::new(Vec::new()));

    let render_results: Rc<dyn Fn()> = {
        let list_w = results_list_box.downgrade();
        let aur_b_w = aur_badge.downgrade();
        let aur_t_w = aur_toggle.downgrade();
        let res_ref = Rc::clone(&last_results);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();

        Rc::new(move || {
            let helper_opt = shared_c.aur_helper.borrow().clone();
            if let Some(ab) = aur_b_w.upgrade() {
                ab.set_text(&format_aur_badge_text(helper_opt.as_deref(), loc));
            }
            if let Some(at) = aur_t_w.upgrade() {
                if helper_opt.is_none() {
                    at.set_tooltip_text(Some(tr(
                        loc,
                        "未检测到 paru 或 yay，检索时将自动回退至官方仓库。",
                        "No paru or yay helper detected; search falls back cleanly to official repos.",
                    )));
                } else {
                    at.set_tooltip_text(Some(tr(
                        loc,
                        "同时检索官方仓库与 AUR 社区软件包",
                        "Search official repos and AUR community packages",
                    )));
                }
            }
            let Some(list_w) = list_w.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            let mut results = res_ref.borrow().clone();
            if results.is_empty() {
                return;
            }
            // Refresh live installed status from local pacman DB snapshot where available.
            let installed_names: std::collections::HashSet<String> = shared_c
                .installed_pkgs
                .borrow()
                .iter()
                .map(|p| p.name.clone())
                .collect();
            if !installed_names.is_empty() {
                for item in &mut results {
                    item.installed = installed_names.contains(&item.name);
                }
            }

            let idx = shared_c.app_index.borrow().clone();
            let has_aur_helper = helper_opt.is_some();

            let res_list = build_list();
            for item in results {
                let row = build_repo_result_row(
                    &item,
                    &idx,
                    has_aur_helper,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    &res_ref,
                    loc,
                );
                res_list.append(&row);
            }
            list_w.append(&res_list);
        })
    };

    *hooks.refresh_repo_ui.borrow_mut() = Some(Rc::clone(&render_results));
    {
        let hook_slot = Rc::clone(&hooks.refresh_repo_ui);
        repo_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }

    let trigger_search: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let entry_w = repo_search_entry.clone();
        let aur_w = aur_toggle;
        let btn_w = search_btn.clone();
        let status_w = search_status_lbl;
        let res_ref = Rc::clone(&last_results);
        let render_fn = Rc::clone(&render_results);

        Rc::new(move || {
            let query = entry_w.text().trim().to_string();
            if query.is_empty() {
                status_w.set_text(tr(
                    loc,
                    "请先输入软件包名称或关键词再搜索。",
                    "Enter a package name or keyword before searching.",
                ));
                return;
            }
            let include_aur = aur_w.is_active();
            btn_w.set_sensitive(false);
            status_w.set_text(tr(
                loc,
                "正在检索 Arch 软件源…",
                "Searching Arch package repositories...",
            ));

            let btn_done = btn_w.clone();
            let status_done = status_w.clone();
            let res_done = Rc::clone(&res_ref);
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move { search_arch_packages(&query, include_aur, 40).await },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(items) => {
                            let cnt = items.len();
                            *res_done.borrow_mut() = items;
                            render_done();
                            status_done.remove_css_class("nd-user-content");
                            if cnt == 0 {
                                status_done.set_text(tr(
                                    loc,
                                    "未检索到匹配的软件包，请尝试更换关键词。",
                                    "No matching packages found; try another search term.",
                                ));
                            } else {
                                status_done.set_text(&format_repo_search_summary(
                                    cnt,
                                    include_aur,
                                    loc,
                                ));
                            }
                        }
                        Err(err) => {
                            status_done.remove_css_class("nd-user-content");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("搜索软件源失败：{err}"),
                                UiLocale::EnUs => format!("Repository search failed: {err}"),
                            };
                            status_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let go = Rc::clone(&trigger_search);
        search_btn.connect_clicked(move |_| go());
    }
    {
        let go = Rc::clone(&trigger_search);
        repo_search_entry.connect_activate(move |_| go());
    }

    repo_card
}
