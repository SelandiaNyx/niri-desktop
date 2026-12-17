//! Sub-tab 2 (`"repo"`) — One-Click Safe System Upgrade, Live Arch Repo & AUR Package Search
//! (`"pkg-repo-search"`), and Arch Package Inventory & Safe Maintenance (`"pkg-inventory"`).
//!
//! - **Owns**:
//!   - `"pkg-repo-search"`: Pre-upgrade Snapper `root` snapshot switch + `Safe System Upgrade`
//!     Polkit runner (`run_safe_system_upgrade_via_polkit`), live `pacman -Ss` / `paru -Ss` / `yay -Ss`
//!     search (`search_arch_packages`), official repo one-click Polkit install/uninstall, and AUR
//!     terminal helper launch (`build_terminal_install_command`).
//!   - `"pkg-inventory"`: Installed package stats grid, `checkupdates` probe, orphan/cache cleanup,
//!     and optional tools checklist.
//! - **Does NOT own**: Curated App Store (`app_store.rs`), Installed/Autostart browser
//!   (`installed_autostart.rs`), or host firewall/ports (`firewall_ports.rs`).
//! - **Safety & degradation**: Never runs partial upgrades (`pacman -Sy <pkg>`) or blind `-Rns`
//!   cascades; degrades gracefully when `paru`/`yay` or `snapper` are absent on any Arch machine.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ArchPackageReport, PackageOpOutcome, RepoSearchResult, build_terminal_cache_clean_command,
    build_terminal_install_command, build_terminal_orphan_cleanup_command,
    install_official_packages_via_polkit, is_protected_core_package, probe_arch_packages,
    run_safe_system_upgrade_via_polkit, search_arch_packages, uninstall_packages_via_polkit,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, format_aur_badge_text, format_hero_pkg_badge,
    spawn_terminal_command, sync_after_package_mutation, toast_polkit_package_error,
};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, build_section_card, clear_box_children,
    confirm_destructive, configure_ellipsize, make_pill_button, safe_icon, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) fn format_upgrade_result_banner(outcome: &PackageOpOutcome, loc: UiLocale) -> String {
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

pub(super) fn format_repo_search_summary(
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

pub(super) fn build_repo_search_card(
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
    aur_badge.add_css_class("nyx-badge");
    aur_badge.add_css_class("nyx-badge-accent");
    repo_actions.append(&aur_badge);

    // ========================================================================
    // 1. One-Click Safe System Upgrade Strip
    // ========================================================================
    let upgrade_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    upgrade_strip.add_css_class("nyx-subcard");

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
    upg_title.add_css_class("nyx-nav-title");
    upg_title.set_halign(gtk4::Align::Start);

    let upg_desc = gtk4::Label::new(Some(tr(
        loc,
        "通过 Polkit 执行完整系统同步更新；若已配置 Snapper 根卷，将优先自动留存回滚快照。",
        "Performs a full pacman system upgrade via Polkit; automatically snapshots root via Snapper first when configured.",
    )));
    upg_desc.add_css_class("nyx-caption");
    upg_desc.set_halign(gtk4::Align::Start);
    upg_desc.set_wrap(true);
    upg_desc.set_xalign(0.0);
    upg_col.append(&upg_title);
    upg_col.append(&upg_desc);
    upg_top.append(&upg_col);

    let upgrade_btn = gtk4::Button::with_label(tr(loc, "安全全系统更新", "Safe System Upgrade"));
    upgrade_btn.add_css_class("nyx-action-primary");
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
    snap_lbl.add_css_class("nyx-caption");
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

            let btn_run = btn.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let out_run = out_box.clone();

            confirm_destructive(
                Some(btn),
                heading,
                body,
                tr(loc, "授权更新", "Upgrade System"),
                move || {
                    if shared_run.pkg_op_busy.replace(true) {
                        coord_run.toast(tr(
                            loc,
                            "当前已有软件包维护任务正在执行，请稍候完成。",
                            "Another package operation is already running; please wait.",
                        ));
                        return;
                    }
                    btn_run.set_sensitive(false);
                    btn_run.set_label(tr(loc, "更新中…", "Upgrading…"));
                    clear_box_children(&out_run);
                    let prog_lbl = gtk4::Label::new(Some(tr(
                        loc,
                        "正在执行系统快照与 pacman 全量同步更新，请稍候…",
                        "Running pre-upgrade snapshot and full pacman system upgrade...",
                    )));
                    prog_lbl.add_css_class("nyx-caption");
                    prog_lbl.set_halign(gtk4::Align::Start);
                    out_run.append(&prog_lbl);
                    out_run.set_visible(true);

                    let btn_done = btn_run.clone();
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
                            btn_done.set_sensitive(true);
                            btn_done.set_label(tr(loc, "安全全系统更新", "Safe System Upgrade"));
                            clear_box_children(&out_done);

                            match res {
                                Ok(outcome) => {
                                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                                    if let Some(ref snap_id) = outcome.snapshot_created {
                                        let snap_badge_txt = format!("Snapper #{snap_id}");
                                        let snap_badge = gtk4::Label::new(Some(&snap_badge_txt));
                                        snap_badge.add_css_class("nyx-badge");
                                        snap_badge.add_css_class("nyx-badge-ok");
                                        snap_badge.add_css_class("nyx-user-content");
                                        row.append(&snap_badge);
                                    }
                                    let banner = format_upgrade_result_banner(&outcome, loc);
                                    let banner_lbl = gtk4::Label::new(Some(&banner));
                                    banner_lbl.add_css_class("nyx-caption");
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
                                        tail_lbl.add_css_class("nyx-caption");
                                        tail_lbl.add_css_class("nyx-tabular");
                                        tail_lbl.add_css_class("nyx-user-content");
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
                },
            );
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
    search_hdr.add_css_class("nyx-nav-title");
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
    aur_toggle.set_active(true);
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
    search_status_lbl.add_css_class("nyx-caption");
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
        let list_w = results_list_box;
        let res_ref = Rc::clone(&last_results);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();

        Rc::new(move || {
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
            let has_aur_helper = shared_c.aur_helper.borrow().is_some();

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
                list_w.append(&row);
            }
        })
    };

    *hooks.refresh_repo_ui.borrow_mut() = Some(Rc::clone(&render_results));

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
                            status_done.remove_css_class("nyx-user-content");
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
                            status_done.remove_css_class("nyx-user-content");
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

#[allow(clippy::too_many_arguments)]
fn build_repo_result_row(
    item: &RepoSearchResult,
    app_index: &DesktopAppIndex,
    has_aur_helper: bool,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    res_ref: &Rc<RefCell<Vec<RepoSearchResult>>>,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nyx-subcard");

    let resolved_icon = app_index.resolve_icon_for_package(&item.name);
    let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 24);
    row.append(&icon_w);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.add_css_class("nyx-user-content");
    col.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let repo_badge = gtk4::Label::new(Some(&item.repo));
    repo_badge.add_css_class("nyx-badge");
    repo_badge.add_css_class("nyx-user-content");
    if item.is_aur {
        repo_badge.add_css_class("nyx-badge-accent");
    }
    top.append(&repo_badge);

    let name_lbl = gtk4::Label::new(Some(&item.name));
    name_lbl.add_css_class("nyx-nav-title");
    name_lbl.add_css_class("nyx-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, 28);
    top.append(&name_lbl);

    if !item.version.is_empty() {
        let ver_lbl = gtk4::Label::new(Some(&item.version));
        ver_lbl.add_css_class("nyx-caption");
        ver_lbl.add_css_class("nyx-tabular");
        ver_lbl.add_css_class("nyx-user-content");
        configure_ellipsize(&ver_lbl, 18);
        top.append(&ver_lbl);
    }

    if item.installed {
        let inst_badge = gtk4::Label::new(Some(tr(loc, "已安装", "Installed")));
        inst_badge.add_css_class("nyx-badge");
        inst_badge.add_css_class("nyx-badge-ok");
        top.append(&inst_badge);
    }
    col.append(&top);

    if !item.description.is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&item.description));
        desc_lbl.add_css_class("nyx-caption");
        desc_lbl.add_css_class("nyx-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&desc_lbl, 66);
        col.append(&desc_lbl);
    }
    row.append(&col);

    if item.installed {
        let protected = is_protected_core_package(&item.name);
        let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
        uninstall_btn.add_css_class("nyx-action-danger");
        set_pointer(&uninstall_btn);

        if runtime.read_only_mode {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if protected {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(
                loc,
                "核心系统软件包已受保护，不可在此卸载。",
                "Protected core system package cannot be uninstalled here.",
            )));
        } else {
            let pkg_owned = item.name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            let res_c = Rc::clone(res_ref);

            uninstall_btn.connect_clicked(move |btn| {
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
                let heading = match loc {
                    UiLocale::ZhCn => format!("卸载 {pkg_owned}？"),
                    UiLocale::EnUs => format!("Uninstall {pkg_owned}?"),
                };
                let body = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 弹窗请求管理员权限安全移除软件包 {pkg_owned}。"
                    ),
                    UiLocale::EnUs => format!(
                        "Requests Polkit authorization to cleanly remove package {pkg_owned}."
                    ),
                };

                let btn_run = btn.clone();
                let pkg_run = pkg_owned.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let shared_run = shared_c.clone();
                let hooks_run = hooks_c.clone();
                let res_run = Rc::clone(&res_c);

                confirm_destructive(
                    Some(btn),
                    &heading,
                    &body,
                    tr(loc, "授权卸载", "Uninstall"),
                    move || {
                        if shared_run.pkg_op_busy.replace(true) {
                            coord_run.toast(tr(
                                loc,
                                "当前已有软件包维护任务正在执行，请稍候完成。",
                                "Another package operation is already running; please wait.",
                            ));
                            return;
                        }
                        btn_run.set_sensitive(false);
                        btn_run.set_label(tr(loc, "卸载中…", "Removing…"));

                        let btn_done = btn_run.clone();
                        let pkg_arg = vec![pkg_run.clone()];
                        let rt_done = rt_run.clone();
                        let coord_done = coord_run.clone();
                        let shared_done = shared_run.clone();
                        let hooks_done = hooks_run.clone();
                        let res_done = Rc::clone(&res_run);

                        coord_run.spawn_scoped(
                            &rt_run,
                            async move { uninstall_packages_via_polkit(&pkg_arg).await },
                            move |res| {
                                shared_done.pkg_op_busy.set(false);
                                btn_done.set_sensitive(true);
                                btn_done.set_label(tr(loc, "卸载", "Uninstall"));
                                match res {
                                    Ok(outcome) if outcome.success => {
                                        for r in res_done.borrow_mut().iter_mut() {
                                            if r.name == pkg_run {
                                                r.installed = false;
                                            }
                                        }
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!("已卸载：{pkg_run}"),
                                            UiLocale::EnUs => format!("Uninstalled {pkg_run}"),
                                        };
                                        coord_done.toast(&msg);
                                        sync_after_package_mutation(
                                            &rt_done,
                                            &coord_done,
                                            &shared_done,
                                            &hooks_done,
                                            loc,
                                        );
                                    }
                                    Ok(outcome) => {
                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("卸载失败：{}", outcome.summary)
                                            }
                                            UiLocale::EnUs => {
                                                format!("Uninstall failed: {}", outcome.summary)
                                            }
                                        };
                                        coord_done.toast(&msg);
                                    }
                                    Err(err) => toast_polkit_package_error(
                                        &coord_done,
                                        &err,
                                        "卸载软件包",
                                        "uninstall package",
                                        loc,
                                    ),
                                }
                            },
                        );
                    },
                );
            });
        }
        row.append(&uninstall_btn);
    } else if !item.is_aur {
        let install_btn = gtk4::Button::with_label(tr(loc, "安装", "Install"));
        install_btn.add_css_class("nyx-action-primary");
        set_pointer(&install_btn);

        if runtime.read_only_mode {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            let pkg_owned = item.name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            let res_c = Rc::clone(res_ref);

            install_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                if shared_c.pkg_op_busy.replace(true) {
                    coord_c.toast(tr(
                        loc,
                        "当前已有软件包维护任务正在执行，请稍候完成。",
                        "Another package operation is already running; please wait.",
                    ));
                    return;
                }
                btn.set_sensitive(false);
                btn.set_label(tr(loc, "安装中…", "Installing…"));

                let btn_done = btn.clone();
                let pkg_run = pkg_owned.clone();
                let pkg_arg = vec![pkg_owned.clone()];
                let rt_done = rt_c.clone();
                let coord_done = coord_c.clone();
                let shared_done = shared_c.clone();
                let hooks_done = hooks_c.clone();
                let res_done = Rc::clone(&res_c);

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { install_official_packages_via_polkit(&pkg_arg).await },
                    move |res| {
                        shared_done.pkg_op_busy.set(false);
                        btn_done.set_sensitive(true);
                        btn_done.set_label(tr(loc, "安装", "Install"));
                        match res {
                            Ok(outcome) if outcome.success => {
                                for r in res_done.borrow_mut().iter_mut() {
                                    if r.name == pkg_run {
                                        r.installed = true;
                                    }
                                }
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("已安装：{pkg_run}"),
                                    UiLocale::EnUs => format!("Installed {pkg_run}"),
                                };
                                coord_done.toast(&msg);
                                sync_after_package_mutation(
                                    &rt_done,
                                    &coord_done,
                                    &shared_done,
                                    &hooks_done,
                                    loc,
                                );
                            }
                            Ok(outcome) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("安装失败：{}", outcome.summary),
                                    UiLocale::EnUs => format!("Install failed: {}", outcome.summary),
                                };
                                coord_done.toast(&msg);
                            }
                            Err(err) => toast_polkit_package_error(
                                &coord_done,
                                &err,
                                "安装软件包",
                                "install package",
                                loc,
                            ),
                        }
                    },
                );
            });
        }
        row.append(&install_btn);
    } else {
        let aur_btn = gtk4::Button::with_label(if has_aur_helper {
            tr(loc, "终端安装", "Install in Terminal")
        } else {
            tr(loc, "需 AUR 助手", "Needs AUR Helper")
        });
        aur_btn.add_css_class("nyx-pill-btn");
        set_pointer(&aur_btn);

        if runtime.read_only_mode {
            aur_btn.set_sensitive(false);
            aur_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if !has_aur_helper {
            aur_btn.set_sensitive(false);
            aur_btn.set_tooltip_text(Some(tr(
                loc,
                "未检测到 paru 或 yay，请先在终端安装 AUR 助手后再构建 AUR 包。",
                "No paru or yay helper detected; install an AUR helper before building AUR packages.",
            )));
        } else {
            aur_btn.set_tooltip_text(Some(tr(
                loc,
                "在外部终端通过 paru / yay 交互构建并安装此 AUR 软件包",
                "Open interactive terminal to build and install this AUR package with paru / yay",
            )));
            let pkg_owned = item.name.clone();
            let coord_c = coord.clone();
            aur_btn.connect_clicked(move |_| {
                spawn_terminal_command(
                    build_terminal_install_command(&[pkg_owned.as_str()], true),
                    tr(
                        loc,
                        "已启动终端 AUR 安装会话，请在终端中审阅 PKGBUILD 并确认。",
                        "Launched interactive terminal AUR install session.",
                    ),
                    tr(loc, "启动终端安装失败", "Failed launching terminal installer"),
                    tr(
                        loc,
                        "未检测到可用终端模拟器或软件包名非法。",
                        "No supported terminal emulator found or invalid package name.",
                    ),
                    None,
                    &coord_c,
                    loc,
                );
            });
        }
        row.append(&aur_btn);
    }

    row
}

pub(super) fn build_inventory_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (pkg_card, pkg_actions, pkg_body) = build_section_card(
        tr(loc, "软件包统计与安全维护", "Arch Package Summary & Maintenance"),
        Some(tr(
            loc,
            "只读统计系统已安装包与缓存占用；孤立包与缓存清理在交互式终端内安全执行。",
            "Read-only pacman statistics and safe interactive terminal maintenance (never runs silent sudo or partial upgrades).",
        )),
    );

    let aur_txt = format_aur_badge_text(initial.arch_packages.aur_helper.as_deref(), loc);
    let aur_badge = gtk4::Label::new(Some(&aur_txt));
    aur_badge.add_css_class("nyx-badge");
    aur_badge.add_css_class("nyx-badge-accent");

    let check_upd_btn = gtk4::Button::with_label(tr(loc, "检查可用更新", "Check Updates"));
    check_upd_btn.add_css_class("nyx-pill-btn");
    set_pointer(&check_upd_btn);

    pkg_actions.append(&aur_badge);
    pkg_actions.append(&check_upd_btn);

    let pkg_summary_grid = build_pkg_summary_grid(&initial.arch_packages, loc);
    pkg_body.append(&pkg_summary_grid);

    let pkg_maint_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pkg_maint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "日常清理维护：",
        "Package Maintenance:",
    )));
    pkg_maint_lbl.add_css_class("nyx-caption");
    pkg_maint_lbl.set_halign(gtk4::Align::Start);
    pkg_maint_lbl.set_hexpand(true);

    let btn_clean_orphans = make_pill_button(tr(loc, "清理孤立依赖", "Clean Orphans"), false);
    btn_clean_orphans.set_visible(!initial.arch_packages.orphan_packages.is_empty());
    let btn_clean_cache = make_pill_button(tr(loc, "清理软件缓存", "Clean Cache"), false);

    if runtime.read_only_mode {
        btn_clean_orphans.set_sensitive(false);
        btn_clean_orphans.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        btn_clean_cache.set_sensitive(false);
        btn_clean_cache.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        btn_clean_orphans.set_tooltip_text(Some(tr(
            loc,
            "在交互式终端中安全移除不再被依赖的孤立软件包",
            "Safely remove unrequired orphan packages in an interactive terminal",
        )));
        btn_clean_cache.set_tooltip_text(Some(tr(
            loc,
            "在交互式终端中安全清理冗余 pacman 软件包缓存",
            "Safely prune old pacman package cache tarballs in an interactive terminal",
        )));
    }

    pkg_maint_bar.append(&pkg_maint_lbl);
    pkg_maint_bar.append(&btn_clean_orphans);
    pkg_maint_bar.append(&btn_clean_cache);
    pkg_body.append(&pkg_maint_bar);

    let upd_expander = gtk4::Expander::builder()
        .expanded(false)
        .visible(false)
        .build();
    populate_pending_updates_expander(&upd_expander, &initial.arch_packages.pending_repo_updates, loc);
    pkg_body.append(&upd_expander);

    let tools_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let pkg_cmd_lbl = gtk4::Label::new(Some(tr(
        loc,
        "所有安装、卸载与维护命令均在用户终端窗口中透明执行，严格遵循完整系统同步与安全卸载规范。",
        "All package installs, removals, and maintenance tasks open interactively in your terminal emulator.",
    )));
    pkg_cmd_lbl.add_css_class("nyx-caption");
    pkg_cmd_lbl.set_halign(gtk4::Align::Start);
    pkg_cmd_lbl.set_wrap(true);
    pkg_cmd_lbl.set_xalign(0.0);

    {
        let idx = shared.app_index.borrow();
        populate_optional_tools(
            &tools_box,
            &initial.arch_packages,
            &idx,
            runtime,
            &pkg_cmd_lbl,
            coord,
            loc,
        );
    }

    pkg_body.append(&tools_box);
    pkg_body.append(&pkg_cmd_lbl);

    // Register cross-card sync hook so Store/Repo actions keep Summary & Tools up to date.
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let sum_grid = pkg_summary_grid.clone();
        let t_box = tools_box.clone();
        let cmd_c = pkg_cmd_lbl.clone();
        let orphans_btn = btn_clean_orphans.clone();
        let aur_b = aur_badge;
        let exp_w = upd_expander.clone();

        *hooks.refresh_inventory_ui.borrow_mut() = Some(Rc::new(move |rep: ArchPackageReport| {
            aur_b.set_text(&format_aur_badge_text(rep.aur_helper.as_deref(), loc));
            populate_pkg_summary_grid(&sum_grid, &rep, loc);
            if !rep.pending_repo_updates.is_empty() {
                populate_pending_updates_expander(&exp_w, &rep.pending_repo_updates, loc);
            }
            orphans_btn.set_visible(!rep.orphan_packages.is_empty());
            let idx = shared_c.app_index.borrow();
            populate_optional_tools(&t_box, &rep, &idx, &rt_c, &cmd_c, &coord_c, loc);
        }));
    }

    // Wire orphan cleanup
    {
        let rt_c = runtime.clone();
        let orphans_ref = Rc::clone(&shared.orphan_pkgs);
        let cmd_c = pkg_cmd_lbl.clone();
        let coord_c = coord.clone();
        btn_clean_orphans.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let orphans = orphans_ref.borrow().clone();
            if orphans.is_empty() {
                coord_c.toast(tr(
                    loc,
                    "当前系统没有可清理的孤立依赖包。",
                    "No orphan packages detected.",
                ));
                return;
            }
            let preview_items: Vec<&str> = orphans.iter().take(12).map(String::as_str).collect();
            let mut preview = preview_items.join(", ");
            if orphans.len() > 12 {
                preview.push_str(&format!(" … (+{})", orphans.len() - 12));
            }
            let heading = match loc {
                UiLocale::ZhCn => format!("在终端清理 {} 个孤立依赖包？", orphans.len()),
                UiLocale::EnUs => format!("Clean {} orphan packages in terminal?", orphans.len()),
            };
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将打开外部终端安全卸载以下不再被依赖的孤立软件包（不会自动级联删除其他软件）：\n{preview}"
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- to remove these unrequired orphan packages:\n{preview}"
                ),
            };
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command(
                        build_terminal_orphan_cleanup_command(&orphans),
                        tr(
                            loc,
                            "已启动终端清理孤立依赖会话，请在终端内确认操作。",
                            "Launched interactive terminal orphan cleanup session.",
                        ),
                        tr(loc, "启动终端清理失败", "Failed launching orphan cleanup terminal"),
                        tr(
                            loc,
                            "未检测到可用终端模拟器或软件包名称非法。",
                            "No supported terminal emulator found or invalid package identifier.",
                        ),
                        Some(&cmd_run),
                        &coord_run,
                        loc,
                    );
                },
            );
        });
    }

    // Wire cache cleanup
    {
        let rt_c = runtime.clone();
        let cmd_c = pkg_cmd_lbl.clone();
        let coord_c = coord.clone();
        btn_clean_cache.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = tr(loc, "在终端清理软件包缓存？", "Clean package cache in terminal?");
            let body = tr(
                loc,
                "将打开外部终端安全清理冗余 pacman 缓存文件（优先保留最近两个版本以便回滚），请在终端内确认。",
                "Opens an interactive terminal to safely prune old cached package tarballs (runs paccache -rk2 when installed, else pacman -Sc).",
            );
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                heading,
                body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command(
                        build_terminal_cache_clean_command(),
                        tr(
                            loc,
                            "已启动终端缓存清理会话，请在终端内确认操作。",
                            "Launched interactive terminal package cache cleanup session.",
                        ),
                        tr(loc, "启动缓存清理终端失败", "Failed launching cache cleanup terminal"),
                        tr(
                            loc,
                            "未检测到可用终端模拟器来执行缓存清理。",
                            "No supported terminal emulator found to clean cache.",
                        ),
                        Some(&cmd_run),
                        &coord_run,
                        loc,
                    );
                },
            );
        });
    }

    // Wire Check Updates button (syncs inventory + shared installed/orphans + browser!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid;
        let exp_upd = upd_expander;
        let t_box = tools_box;
        let cmd_lbl = pkg_cmd_lbl;
        let clean_orphans_w = btn_clean_orphans;
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let coord_c = coord.clone();

        check_upd_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            cmd_lbl.set_text(tr(
                loc,
                "正在通过 checkupdates 只读查询仓库更新…",
                "Querying checkupdates...",
            ));
            let btn_done = btn.clone();
            let grid_done = sum_grid.clone();
            let exp_done = exp_upd.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let orphans_btn_done = clean_orphans_w.clone();
            let shared_done = shared_c.clone();
            let hooks_done = hooks_c.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_arch_packages(true), move |rep| {
                btn_done.set_sensitive(true);
                hooks_done
                    .hero_badge
                    .set_text(&format_hero_pkg_badge(rep.installed_count, loc));
                populate_pkg_summary_grid(&grid_done, &rep, loc);
                populate_pending_updates_expander(&exp_done, &rep.pending_repo_updates, loc);
                orphans_btn_done.set_visible(!rep.orphan_packages.is_empty());
                *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
                {
                    let idx = shared_done.app_index.borrow();
                    populate_optional_tools(
                        &t_done,
                        &rep,
                        &idx,
                        &rt_done,
                        &cmd_done,
                        &coord_done,
                        loc,
                    );
                }
                *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages;
                hooks_done.trigger_browser();

                let msg = match loc {
                    UiLocale::ZhCn => format!(
                        "查询完成：当前共有 {} 个待更新软件包。",
                        rep.pending_repo_updates.len()
                    ),
                    UiLocale::EnUs => format!(
                        "Check complete: {} pending package updates.",
                        rep.pending_repo_updates.len()
                    ),
                };
                cmd_done.set_text(&msg);
                coord_done.toast(&msg);
            });
        });
    }

    pkg_card
}

fn build_pkg_summary_grid(rep: &ArchPackageReport, locale: UiLocale) -> gtk4::Grid {
    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    populate_pkg_summary_grid(&grid, rep, locale);
    grid
}

fn populate_pkg_summary_grid(grid: &gtk4::Grid, rep: &ArchPackageReport, locale: UiLocale) {
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let cache_sz = format_bytes_compact(rep.pacman_cache_bytes);
    let cells = [
        (
            tr(locale, "已安装软件包", "Installed"),
            rep.installed_count.to_string(),
            tr(
                locale,
                "当前系统通过 pacman/AUR 安装的软件包总数",
                "Total installed Arch packages reported by pacman",
            ),
        ),
        (
            tr(locale, "孤立依赖包", "Orphans"),
            rep.orphan_packages.len().to_string(),
            tr(
                locale,
                "不再被任何显式安装包依赖的可清理包数量",
                "Unrequired dependency packages removable cleanly",
            ),
        ),
        (
            tr(locale, "pacman 缓存", "Package Cache"),
            cache_sz,
            tr(
                locale,
                "/var/cache/pacman/pkg 占用磁盘空间",
                "Disk space occupied by /var/cache/pacman/pkg",
            ),
        ),
        (
            tr(locale, "可用更新", "Pending Updates"),
            rep.pending_repo_updates.len().to_string(),
            tr(
                locale,
                "只读 checkupdates 检测到的待同步仓库更新",
                "Pending repository updates detected via read-only checkupdates",
            ),
        ),
    ];
    for (col_idx, (title, value, tip)) in cells.into_iter().enumerate() {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        cell.add_css_class("nyx-subcard");
        cell.set_tooltip_text(Some(tip));
        let cap = gtk4::Label::new(Some(title));
        cap.add_css_class("nyx-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(&value));
        val.add_css_class("nyx-metric-sm");
        val.set_halign(gtk4::Align::Start);
        cell.append(&cap);
        cell.append(&val);
        grid.attach(&cell, col_idx as i32, 0, 1, 1);
    }
}

fn populate_pending_updates_expander(
    exp: &gtk4::Expander,
    updates: &[String],
    locale: UiLocale,
) {
    if updates.is_empty() {
        exp.set_visible(false);
        exp.set_child(gtk4::Widget::NONE);
        return;
    }
    let title = match locale {
        UiLocale::ZhCn => format!("查看 {} 个待更新软件包列表", updates.len()),
        UiLocale::EnUs => format!("View {} pending package updates", updates.len()),
    };
    exp.set_label(Some(&title));
    let shown: Vec<&str> = updates.iter().take(60).map(String::as_str).collect();
    let mut text = shown.join("\n");
    if updates.len() > 60 {
        let extra = updates.len() - 60;
        text.push_str(&format!("\n... (+{extra})"));
    }
    let lbl = gtk4::Label::new(Some(&text));
    lbl.add_css_class("nyx-caption");
    lbl.add_css_class("nyx-tabular");
    lbl.add_css_class("nyx-user-content");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_selectable(true);

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(140)
        .hexpand(true)
        .child(&lbl)
        .build();
    scroller.add_css_class("nyx-subcard");
    exp.set_child(Some(&scroller));
    exp.set_visible(true);
}

fn populate_optional_tools(
    container: &gtk4::Box,
    rep: &ArchPackageReport,
    app_index: &DesktopAppIndex,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);

    for tool in &rep.optional_tools {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let resolved_icon = app_index.resolve_icon_for_package(&tool.package_name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let title = gtk4::Label::new(Some(tool.label(locale.is_zh())));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);

        let pkg_disp = if locale.is_zh() && tool.package_name == "tesseract-data-chi_sim" {
            "chi_sim.traineddata"
        } else {
            tool.package_name.as_str()
        };
        let sub = gtk4::Label::new(Some(pkg_disp));
        sub.add_css_class("nyx-caption");
        sub.add_css_class("nyx-user-content");
        sub.set_halign(gtk4::Align::Start);

        col.append(&title);
        col.append(&sub);
        row.append(&col);

        let state_badge = gtk4::Label::new(Some(if tool.installed {
            tr(locale, "已安装", "Installed")
        } else if tool.is_aur {
            "AUR"
        } else {
            "pacman"
        }));
        state_badge.add_css_class("nyx-badge");
        if tool.installed {
            state_badge.add_css_class("nyx-badge-ok");
        }
        row.append(&state_badge);

        if !tool.installed {
            let install_btn =
                gtk4::Button::with_label(tr(locale, "终端安装", "Install in Terminal"));
            install_btn.add_css_class("nyx-action-primary");
            if rt.read_only_mode {
                install_btn.set_sensitive(false);
                install_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                install_btn.set_tooltip_text(Some(tr(
                    locale,
                    "在外部终端中交互式确认并安装此组件",
                    "Launch external terminal to confirm and install this package",
                )));
            }
            set_pointer(&install_btn);

            let pkg_owned = tool.package_name.clone();
            let is_aur = tool.is_aur;
            let rt_c = rt.clone();
            let cmd_c = cmd_lbl.clone();
            let coord_c = coord.clone();

            install_btn.connect_clicked(move |_| {
                if rt_c.read_only_mode {
                    return;
                }
                spawn_terminal_command(
                    build_terminal_install_command(&[pkg_owned.as_str()], is_aur),
                    tr(
                        locale,
                        "已启动终端安装会话，请在终端中确认安装。",
                        "Launched interactive terminal installation session.",
                    ),
                    tr(locale, "启动终端安装失败", "Failed launching terminal installer"),
                    tr(
                        locale,
                        "未检测到可用终端模拟器来执行安装命令。",
                        "No supported terminal emulator found to launch installer.",
                    ),
                    Some(&cmd_c),
                    &coord_c,
                    locale,
                );
            });
            row.append(&install_btn);
        }

        container.append(&row);
    }
}
