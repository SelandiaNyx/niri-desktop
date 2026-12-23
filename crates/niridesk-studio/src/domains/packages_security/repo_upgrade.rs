//! Sub-tab 2 (`"repo"`) — One-Click Safe System Upgrade, Live Arch Repo & AUR Package Search
//! (`"pkg-repo-search"`), Arch Package Inventory & Safe Maintenance (`"pkg-inventory"`), and
//! Arch Mirrorlist Speed Benchmarker & Reorder Card (`"pkg-mirrorlist"`).
//!
//! - **Owns**:
//!   - `"pkg-repo-search"`: Pre-upgrade Snapper `root` snapshot switch + `Safe System Upgrade`
//!     Polkit runner (`run_safe_system_upgrade_via_polkit`), live `pacman -Ss` / `paru -Ss` / `yay -Ss`
//!     search (`search_arch_packages`), official repo one-click Polkit install/uninstall, and AUR
//!     terminal helper launch (`build_terminal_install_command`).
//!   - `"pkg-inventory"`: Installed package stats grid, `checkupdates` probe, orphan/cache cleanup,
//!     and optional tools checklist.
//!   - `"pkg-mirrorlist"`: `/etc/pacman.d/mirrorlist` inspector, bounded `curl` RTT benchmarker,
//!     fastest-first sorting, mirror toggling/reordering, backup, and Polkit save.
//! - **Does NOT own**: Curated App Store (`app_store.rs`), Installed/Autostart browser
//!   (`installed_autostart.rs`), or host firewall/ports (`firewall_ports.rs`).
//! - **Safety & degradation**: Never runs partial upgrades (`pacman -Sy <pkg>`) or blind `-Rns`
//!   cascades; refuses saving a mirrorlist with zero enabled mirrors; degrades gracefully when
//!   `paru`/`yay`, `snapper`, or network access are absent on any Arch machine.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ArchMirrorEntry, ArchMirrorlistDocument, ArchPackageReport, MirrorProbeStatus,
    MirrorRegionPreset, PackageOpOutcome, RepoSearchResult, SystemOpsError, benchmark_mirrors,
    build_terminal_cache_clean_command, build_terminal_install_command,
    build_terminal_orphan_cleanup_command, curated_mirror_region_presets,
    install_official_packages_via_polkit, is_protected_core_package, merge_mirror_preset_into_doc,
    probe_arch_packages, probe_pacman_mirrorlist, run_safe_system_upgrade_via_polkit,
    save_mirrorlist_via_polkit, search_arch_packages, sort_mirrors_fastest_first,
    uninstall_packages_via_polkit,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, format_aur_badge_text,
    format_hero_pkg_badge, spawn_terminal_command_with_refresh, sync_after_package_mutation,
    toast_polkit_package_error,
};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_group_label,
    build_list, build_section_card, clear_box_children, confirm_destructive, configure_ellipsize,
    make_pill_button, safe_icon, set_badge_state, set_pill_active, set_pointer,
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
        let protected = is_protected_core_package(&item.name);
        let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
        uninstall_btn.add_css_class("nd-action-danger");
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
                                            false,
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
        install_btn.add_css_class("nd-action-primary");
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
                                    false,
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
        aur_btn.add_css_class("nd-pill-btn");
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
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            aur_btn.connect_clicked(move |_| {
                spawn_terminal_command_with_refresh(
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
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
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
    aur_badge.add_css_class("nd-badge");
    aur_badge.add_css_class("nd-badge-accent");

    let check_upd_btn = gtk4::Button::with_label(tr(loc, "检查可用更新", "Check Updates"));
    check_upd_btn.add_css_class("nd-pill-btn");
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
    pkg_maint_lbl.add_css_class("nd-caption");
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
    pkg_cmd_lbl.add_css_class("nd-caption");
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
            shared,
            hooks,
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
        let hooks_c = hooks.clone();
        let sum_grid = pkg_summary_grid.downgrade();
        let t_box = tools_box.downgrade();
        let cmd_c = pkg_cmd_lbl.downgrade();
        let orphans_btn = btn_clean_orphans.downgrade();
        let aur_b = aur_badge.downgrade();
        let exp_w = upd_expander.downgrade();

        *hooks.refresh_inventory_ui.borrow_mut() =
            Some(Rc::new(move |rep: ArchPackageReport, clear_pending: bool| {
                if let Some(ab) = aur_b.upgrade() {
                    ab.set_text(&format_aur_badge_text(rep.aur_helper.as_deref(), loc));
                }
                if let Some(sg) = sum_grid.upgrade() {
                    populate_pkg_summary_grid(&sg, &rep, loc);
                }
                if let Some(exp) = exp_w.upgrade()
                    && (clear_pending || !rep.pending_repo_updates.is_empty())
                {
                    populate_pending_updates_expander(&exp, &rep.pending_repo_updates, loc);
                }
                if let Some(ob) = orphans_btn.upgrade() {
                    ob.set_visible(!rep.orphan_packages.is_empty());
                }
                if let (Some(tb), Some(cmd)) = (t_box.upgrade(), cmd_c.upgrade()) {
                    let idx = shared_c.app_index.borrow();
                    populate_optional_tools(
                        &tb,
                        &rep,
                        &idx,
                        &rt_c,
                        &cmd,
                        &coord_c,
                        &shared_c,
                        &hooks_c,
                        loc,
                    );
                }
            }));
    }
    {
        let hook_slot = Rc::clone(&hooks.refresh_inventory_ui);
        pkg_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }

    // Wire orphan cleanup
    {
        let rt_c = runtime.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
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
                    "将打开外部终端运行 sudo pacman -Rn -- 安全卸载以下不再被依赖的孤立软件包（不会自动级联删除其他软件）：\n{preview}"
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- to remove these unrequired orphan packages:\n{preview}"
                ),
            };
            let rt_run = rt_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command_with_refresh(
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

    // Wire cache cleanup
    {
        let rt_c = runtime.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let cmd_c = pkg_cmd_lbl.clone();
        let coord_c = coord.clone();
        btn_clean_cache.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = tr(loc, "在终端清理软件包缓存？", "Clean package cache in terminal?");
            let body = tr(
                loc,
                "将打开外部终端安全清理冗余 pacman 缓存文件（优先执行 paccache -rk2 保留最近两个版本，未安装时回退 pacman -Sc），请在终端内确认。",
                "Opens an interactive terminal to safely prune old cached package tarballs (runs paccache -rk2 when installed, else pacman -Sc).",
            );
            let rt_run = rt_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                heading,
                body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command_with_refresh(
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

    // Wire Check Updates button (syncs inventory + shared installed/orphans/aur_helper + store/repo/browser!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid;
        let exp_upd = upd_expander;
        let t_box = tools_box;
        let cmd_lbl = pkg_cmd_lbl;
        let clean_orphans_w = btn_clean_orphans;
        let aur_b = aur_badge;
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
            let btn_done = btn.downgrade();
            let grid_done = sum_grid.clone();
            let exp_done = exp_upd.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let orphans_btn_done = clean_orphans_w.clone();
            let aur_done = aur_b.clone();
            let shared_done = shared_c.clone();
            let hooks_done = hooks_c.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_arch_packages(true), move |rep| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(true);
                }
                *shared_done.aur_helper.borrow_mut() = rep.aur_helper.clone();
                aur_done.set_text(&format_aur_badge_text(rep.aur_helper.as_deref(), loc));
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
                        &shared_done,
                        &hooks_done,
                        loc,
                    );
                }
                *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages;
                hooks_done.trigger_store();
                hooks_done.trigger_repo();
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

    let mirrorlist_card = build_mirrorlist_card(runtime, coord, loc);
    coord.register_card_alongside("pkg-mirrorlist", "pkg-repo-search", &mirrorlist_card);

    let wrapper = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    wrapper.set_hexpand(true);
    wrapper.append(&pkg_card);
    wrapper.append(&mirrorlist_card);
    wrapper
}

pub(super) fn format_mirror_enabled_badge(
    enabled: usize,
    total: usize,
    loc: UiLocale,
) -> (String, BadgeKind) {
    let txt = if loc.is_zh() {
        format!("{enabled}/{total} 已启用")
    } else {
        format!("{enabled}/{total} Enabled")
    };
    let kind = if total == 0 {
        BadgeKind::Neutral
    } else if enabled == 0 {
        BadgeKind::Err
    } else {
        BadgeKind::Ok
    };
    (txt, kind)
}

pub(super) fn format_mirror_rtt_badge(
    entry: &ArchMirrorEntry,
    loc: UiLocale,
) -> (String, BadgeKind) {
    match (entry.probe_status, entry.rtt_ms) {
        (MirrorProbeStatus::Reachable, Some(ms)) => {
            let kind = if ms < 250 {
                BadgeKind::Ok
            } else {
                BadgeKind::Warn
            };
            (format!("{ms}ms"), kind)
        }
        (MirrorProbeStatus::Timeout, _) => (
            tr(loc, "超时", "Timeout").to_string(),
            BadgeKind::Warn,
        ),
        (MirrorProbeStatus::Unreachable, _) => (
            tr(loc, "不可达", "Unreachable").to_string(),
            BadgeKind::Err,
        ),
        _ => (
            tr(loc, "未测速", "Untested").to_string(),
            BadgeKind::Neutral,
        ),
    }
}

pub(super) fn format_mirror_benchmark_summary(
    reachable: usize,
    total: usize,
    fastest_ms: Option<u64>,
    loc: UiLocale,
) -> String {
    match (loc, fastest_ms) {
        (UiLocale::ZhCn, Some(ms)) => {
            format!("测速完成：{reachable}/{total} 个镜像可达，最快 RTT {ms}ms。")
        }
        (UiLocale::ZhCn, None) => {
            format!("测速完成：{total} 个镜像当前均不可达或超时（离线环境不影响现有配置）。")
        }
        (UiLocale::EnUs, Some(ms)) => {
            format!("Benchmark finished: {reachable}/{total} mirrors reachable (fastest RTT {ms}ms).")
        }
        (UiLocale::EnUs, None) => {
            format!("Benchmark finished: 0/{total} mirrors reachable (offline or timed out).")
        }
    }
}

pub(super) fn mirror_region_preset_label(
    preset: MirrorRegionPreset,
    loc: UiLocale,
) -> &'static str {
    match preset {
        MirrorRegionPreset::ChinaMainland => tr(loc, "中国大陆", "China Mainland"),
        MirrorRegionPreset::GlobalFastly => tr(loc, "全球通用", "Global"),
        MirrorRegionPreset::AsiaPacific => tr(loc, "亚太", "APAC"),
        MirrorRegionPreset::Europe => tr(loc, "欧洲", "Europe"),
        MirrorRegionPreset::NorthAmerica => tr(loc, "北美", "North America"),
    }
}

pub(super) fn format_mirror_preset_loaded_toast(
    preset: MirrorRegionPreset,
    loc: UiLocale,
) -> String {
    let region = mirror_region_preset_label(preset, loc);
    match loc {
        UiLocale::ZhCn => {
            format!("已载入{region}镜像预设，建议点击「测速全部镜像」后保存。")
        }
        UiLocale::EnUs => {
            format!("Loaded {region} mirror preset; click Benchmark RTT then Save Mirrorlist.")
        }
    }
}

/// Build Card `"pkg-mirrorlist"` (Arch Mirrorlist Speed Benchmarker & Reorder Card).
fn build_mirrorlist_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Arch 软件源 Mirrorlist 测速与排序",
            "Arch Mirrorlist Speed Benchmarker",
        ),
        Some(tr(
            loc,
            "异步检测 /etc/pacman.d/mirrorlist 镜像站 RTT 延迟，按最快优先排序并切换启停，保存前自动留存备份。",
            "Probe live RTT latency across /etc/pacman.d/mirrorlist servers, sort fastest-first, toggle mirrors, and save via Polkit with backup.",
        )),
    );

    let enabled_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading...")));
    enabled_badge.add_css_class("nd-badge");
    enabled_badge.add_css_class("nd-tabular");
    let reload_btn = make_pill_button(tr(loc, "重新读取", "Reload"), false);
    let bench_btn = make_pill_button(tr(loc, "测速全部镜像", "Benchmark RTT"), false);
    let sort_btn = make_pill_button(tr(loc, "按最快排序", "Sort Fastest"), false);
    let save_btn = make_pill_button(tr(loc, "保存 Mirrorlist", "Save Mirrorlist"), true);

    if runtime.read_only_mode {
        bench_btn.set_sensitive(false);
        sort_btn.set_sensitive(false);
        save_btn.set_sensitive(false);
        bench_btn.set_tooltip_text(Some(ro_tip));
        sort_btn.set_tooltip_text(Some(ro_tip));
        save_btn.set_tooltip_text(Some(ro_tip));
    }

    actions.append(&enabled_badge);
    actions.append(&reload_btn);
    actions.append(&bench_btn);
    actions.append(&sort_btn);
    actions.append(&save_btn);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台解析 /etc/pacman.d/mirrorlist…",
        "Reading /etc/pacman.d/mirrorlist in the background...",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    // Regional Mirror Presets Strip (stages candidates in memory; saving always requires Polkit)
    let preset_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    preset_strip.set_hexpand(true);
    let preset_lbl = build_group_label(tr(loc, "地区预设", "Region Presets"));
    preset_lbl.set_valign(gtk4::Align::Center);
    preset_lbl.set_margin_top(0);
    preset_strip.append(&preset_lbl);

    let preset_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let preset_btns: Rc<RefCell<Vec<(MirrorRegionPreset, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for spec in curated_mirror_region_presets() {
        let lbl = mirror_region_preset_label(spec.preset, loc);
        let p_btn = make_pill_button(lbl, false);
        preset_flow.insert(&p_btn, -1);
        preset_btns.borrow_mut().push((spec.preset, p_btn));
    }
    super::shared::set_flow_children_unfocusable(&preset_flow);
    preset_strip.append(&preset_flow);
    body.append(&preset_strip);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(170)
        .max_content_height(360)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&scroller);

    let doc_state: Rc<RefCell<ArchMirrorlistDocument>> =
        Rc::new(RefCell::new(ArchMirrorlistDocument::default()));
    let entries_state: Rc<RefCell<Vec<ArchMirrorEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));
    let busy_flag = Rc::new(Cell::new(false));
    type RenderMirrorsSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_slot: RenderMirrorsSlot = Rc::new(RefCell::new(None));

    let render_fn: Rc<dyn Fn()> = {
        let lb = list_box.downgrade();
        let ent_r = Rc::clone(&entries_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let badge_w = enabled_badge.downgrade();
        let r_slot = Rc::downgrade(&render_slot);
        let ro = runtime.read_only_mode;

        Rc::new(move || {
            let (Some(lb), Some(badge_w)) = (lb.upgrade(), badge_w.upgrade()) else {
                return;
            };
            clear_box_children(&lb);
            if !probed_r.get() {
                return;
            }
            let entries = ent_r.borrow().clone();
            let enabled_cnt = entries.iter().filter(|e| e.enabled).count();
            let (b_txt, b_kind) = format_mirror_enabled_badge(enabled_cnt, entries.len(), loc);
            set_badge_state(&badge_w, b_kind, &b_txt);

            // Render staged entries even when `/etc/pacman.d/mirrorlist` was initially empty or
            // absent if the user loaded a regional preset.
            if entries.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未读取到 /etc/pacman.d/mirrorlist 中的有效镜像条目。",
                    "No mirror entries found in /etc/pacman.d/mirrorlist.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            let is_busy = busy_r.get();
            let total_rows = entries.len();
            let mirrors_list = build_list();
            for (idx, entry) in entries.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let toggle = gtk4::Switch::builder()
                    .active(entry.enabled)
                    .valign(gtk4::Align::Center)
                    .build();
                let sw_label = match loc {
                    UiLocale::ZhCn => format!("切换镜像 #{} ({})", idx + 1, entry.url),
                    UiLocale::EnUs => format!("Toggle mirror #{} ({})", idx + 1, entry.url),
                };
                toggle.update_property(&[gtk4::accessible::Property::Label(&sw_label)]);
                set_pointer(&toggle);
                if ro || is_busy {
                    toggle.set_sensitive(false);
                    if ro {
                        toggle.set_tooltip_text(Some(ro_tip));
                    }
                } else {
                    let ent_t = Rc::clone(&ent_r);
                    let busy_t = Rc::clone(&busy_r);
                    let badge_t = badge_w.downgrade();
                    // Update state & header badge in place: NEVER destroy a Switch inside its own `state-set` handler!
                    toggle.connect_state_set(move |_, active| {
                        if busy_t.get() {
                            return glib::Propagation::Stop;
                        }
                        let (enabled_now, total_now) = {
                            let mut list = ent_t.borrow_mut();
                            if let Some(item) = list.get_mut(idx) {
                                item.enabled = active;
                            }
                            (list.iter().filter(|e| e.enabled).count(), list.len())
                        };
                        if let Some(bw) = badge_t.upgrade() {
                            let (txt, kind) =
                                format_mirror_enabled_badge(enabled_now, total_now, loc);
                            set_badge_state(&bw, kind, &txt);
                        }
                        glib::Propagation::Proceed
                    });
                }
                row.append(&toggle);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let url_lbl = gtk4::Label::new(Some(&entry.url));
                url_lbl.add_css_class("nd-row-title");
                url_lbl.add_css_class("nd-user-content");
                url_lbl.set_halign(gtk4::Align::Start);
                url_lbl.set_tooltip_text(Some(&entry.url));
                configure_ellipsize(&url_lbl, 52);
                col.append(&url_lbl);

                if entry.region_header.is_some() || entry.comment_header.is_some() {
                    let meta_parts: Vec<&str> = [
                        entry.region_header.as_deref(),
                        entry.comment_header.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    let meta_lbl = gtk4::Label::new(Some(&meta_parts.join(" · ")));
                    meta_lbl.add_css_class("nd-caption");
                    meta_lbl.add_css_class("nd-user-content");
                    meta_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&meta_lbl, 56);
                    col.append(&meta_lbl);
                }
                row.append(&col);

                let (rtt_txt, rtt_kind) = format_mirror_rtt_badge(entry, loc);
                let rtt_badge = gtk4::Label::new(Some(&rtt_txt));
                rtt_badge.add_css_class("nd-badge");
                rtt_badge.add_css_class("nd-tabular");
                set_badge_state(&rtt_badge, rtt_kind, &rtt_txt);
                row.append(&rtt_badge);

                let up_btn = make_pill_button("↑", false);
                up_btn.set_tooltip_text(Some(tr(loc, "上移优先度", "Move up")));
                let up_lbl = match loc {
                    UiLocale::ZhCn => format!("上移镜像 #{} ({})", idx + 1, entry.url),
                    UiLocale::EnUs => format!("Move mirror #{} up ({})", idx + 1, entry.url),
                };
                up_btn.update_property(&[gtk4::accessible::Property::Label(&up_lbl)]);
                up_btn.set_sensitive(!ro && !is_busy && idx > 0);
                if !ro && !is_busy && idx > 0 {
                    let ent_u = Rc::clone(&ent_r);
                    let busy_u = Rc::clone(&busy_r);
                    let slot_u = r_slot.clone();
                    up_btn.connect_clicked(move |_| {
                        if busy_u.get() {
                            return;
                        }
                        ent_u.borrow_mut().swap(idx, idx - 1);
                        if let Some(slot_rc) = slot_u.upgrade()
                            && let Some(ref f) = *slot_rc.borrow()
                        {
                            f();
                        }
                    });
                }

                let dn_btn = make_pill_button("↓", false);
                dn_btn.set_tooltip_text(Some(tr(loc, "下移优先度", "Move down")));
                let dn_lbl = match loc {
                    UiLocale::ZhCn => format!("下移镜像 #{} ({})", idx + 1, entry.url),
                    UiLocale::EnUs => format!("Move mirror #{} down ({})", idx + 1, entry.url),
                };
                dn_btn.update_property(&[gtk4::accessible::Property::Label(&dn_lbl)]);
                dn_btn.set_sensitive(!ro && !is_busy && idx + 1 < total_rows);
                if !ro && !is_busy && idx + 1 < total_rows {
                    let ent_d = Rc::clone(&ent_r);
                    let busy_d = Rc::clone(&busy_r);
                    let slot_d = r_slot.clone();
                    dn_btn.connect_clicked(move |_| {
                        if busy_d.get() {
                            return;
                        }
                        ent_d.borrow_mut().swap(idx, idx + 1);
                        if let Some(slot_rc) = slot_d.upgrade()
                            && let Some(ref f) = *slot_rc.borrow()
                        {
                            f();
                        }
                    });
                }

                row.append(&up_btn);
                row.append(&dn_btn);
                mirrors_list.append(&row);
            }
            lb.append(&mirrors_list);
        })
    };

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    {
        let rs_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            rs_clear.borrow_mut().take();
        });
    }

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let doc_r = Rc::clone(&doc_state);
        let ent_r = Rc::clone(&entries_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.downgrade();
        let rel_w = reload_btn.downgrade();

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            if let Some(rel) = rel_w.upgrade() {
                rel.set_sensitive(false);
            }
            let doc_done = Rc::clone(&doc_r);
            let ent_done = Rc::clone(&ent_r);
            let probed_done = Rc::clone(&probed_r);
            let r_done = Rc::clone(&r_fn);
            let st_done = st_lbl.clone();
            let rel_done = rel_w.clone();
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_pacman_mirrorlist)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(rel) = rel_done.upgrade() {
                        rel.set_sensitive(true);
                    }
                    let doc = match res {
                        Ok(d) => d,
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 mirrorlist 失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading mirrorlist: {err}"),
                            };
                            if let Some(st) = st_done.upgrade() {
                                st.add_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                            return;
                        }
                    };
                    probed_done.set(true);
                    let count = doc.entries.len();
                    let enabled = doc.entries.iter().filter(|e| e.enabled).count();
                    *ent_done.borrow_mut() = doc.entries.clone();
                    *doc_done.borrow_mut() = doc;
                    r_done();
                    let msg = if count == 0 {
                        tr(
                            loc,
                            "未检测到 /etc/pacman.d/mirrorlist 中的镜像配置。",
                            "No mirrors found in /etc/pacman.d/mirrorlist.",
                        )
                        .to_string()
                    } else if loc.is_zh() {
                        format!("已读取 /etc/pacman.d/mirrorlist（共 {count} 条镜像，已启用 {enabled} 条）。")
                    } else {
                        format!("Loaded {count} mirrors from /etc/pacman.d/mirrorlist ({enabled} enabled).")
                    };
                    if let Some(st) = st_done.upgrade() {
                        st.remove_css_class("error");
                        st.set_text(&msg);
                    }
                    if notify_toast {
                        coord_done.toast(&msg);
                    }
                },
            );
        })
    };

    {
        let tl = Rc::clone(&trigger_load);
        let pbtns = Rc::clone(&preset_btns);
        reload_btn.connect_clicked(move |_| {
            for (_, b) in pbtns.borrow().iter() {
                set_pill_active(b, false);
            }
            tl(true);
        });
    }

    // Wire Regional Mirror Presets Strip (merges into staging list without mutating disk)
    for (preset, p_btn) in preset_btns.borrow().iter() {
        let preset_val = *preset;
        let doc_r = Rc::clone(&doc_state);
        let ent_r = Rc::clone(&entries_state);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.clone();
        let coord_p = coord.clone();
        let pbtns_r = Rc::clone(&preset_btns);

        p_btn.connect_clicked(move |_| {
            if busy_r.get() {
                return;
            }
            let merged = {
                let doc = doc_r.borrow();
                merge_mirror_preset_into_doc(&doc, preset_val)
            };
            probed_r.set(true);
            *ent_r.borrow_mut() = merged;
            for (p, b) in pbtns_r.borrow().iter() {
                set_pill_active(b, *p == preset_val);
            }
            r_fn();
            let msg = format_mirror_preset_loaded_toast(preset_val, loc);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(&msg);
            coord_p.toast(&msg);
        });
    }

    // Benchmark all mirrors asynchronously with bounded concurrency
    {
        let rt = runtime.clone();
        let coord_b = coord.clone();
        let ent_r = Rc::clone(&entries_state);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.downgrade();
        let ben_w = bench_btn.clone();
        let srt_w = sort_btn.clone();
        let sav_w = save_btn.clone();
        let rel_w = reload_btn.clone();

        ben_w.connect_clicked(move |btn| {
            if busy_r.get() {
                return;
            }
            let snapshot = ent_r.borrow().clone();
            if snapshot.is_empty() {
                coord_b.toast(tr(
                    loc,
                    "当前暂无可供测速的镜像条目。",
                    "No mirrors available to benchmark.",
                ));
                return;
            }
            busy_r.set(true);
            btn.set_sensitive(false);
            srt_w.set_sensitive(false);
            sav_w.set_sensitive(false);
            rel_w.set_sensitive(false);
            r_fn();
            if let Some(st) = st_lbl.upgrade() {
                st.remove_css_class("error");
                st.set_text(tr(
                    loc,
                    "正在并发测速所有镜像站 RTT 延迟（每站上限 3s）…",
                    "Benchmarking live mirror RTT latencies (3s max per mirror)...",
                ));
            }

            let ent_done = Rc::clone(&ent_r);
            let busy_done = Rc::clone(&busy_r);
            let r_done = Rc::clone(&r_fn);
            let st_done = st_lbl.clone();
            let ben_done = btn.downgrade();
            let srt_done = srt_w.downgrade();
            let sav_done = sav_w.downgrade();
            let rel_done = rel_w.downgrade();
            let coord_done = coord_b.clone();
            let ro = rt.read_only_mode;

            coord_b.spawn_scoped(
                &rt,
                async move { benchmark_mirrors(&snapshot).await },
                move |benchmarked| {
                    busy_done.set(false);
                    if let Some(b) = ben_done.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(r) = rel_done.upgrade() {
                        r.set_sensitive(true);
                    }
                    if let Some(s) = srt_done.upgrade() {
                        s.set_sensitive(!ro);
                    }
                    if let Some(sv) = sav_done.upgrade() {
                        sv.set_sensitive(!ro);
                    }

                    // Merge measured RTT/status into current user order & enable flags (never clobber reorder!).
                    let probed_map: std::collections::HashMap<
                        usize,
                        (Option<u64>, MirrorProbeStatus, Option<String>),
                    > = benchmarked
                        .into_iter()
                        .map(|e| (e.id, (e.rtt_ms, e.probe_status, e.probe_detail)))
                        .collect();
                    let (reachable, fastest_ms, total) = {
                        let mut current = ent_done.borrow_mut();
                        for e in current.iter_mut() {
                            if let Some((rtt, st, det)) = probed_map.get(&e.id) {
                                e.rtt_ms = *rtt;
                                e.probe_status = *st;
                                e.probe_detail = det.clone();
                            }
                        }
                        let reach = current
                            .iter()
                            .filter(|e| e.probe_status == MirrorProbeStatus::Reachable)
                            .count();
                        let fast = current
                            .iter()
                            .filter(|e| e.probe_status == MirrorProbeStatus::Reachable)
                            .filter_map(|e| e.rtt_ms)
                            .min();
                        (reach, fast, current.len())
                    };
                    r_done();

                    let msg = format_mirror_benchmark_summary(reachable, total, fastest_ms, loc);
                    if let Some(st) = st_done.upgrade() {
                        st.set_text(&msg);
                    }
                    coord_done.toast(&msg);
                },
            );
        });
    }

    // Sort fastest-first
    {
        let rt_ro = runtime.read_only_mode;
        let ent_r = Rc::clone(&entries_state);
        let busy_r = Rc::clone(&busy_flag);
        let r_fn = Rc::clone(&render_fn);
        let st_lbl = status_lbl.clone();
        let coord_s = coord.clone();
        sort_btn.connect_clicked(move |_| {
            if rt_ro || busy_r.get() {
                return;
            }
            {
                let mut list = ent_r.borrow_mut();
                sort_mirrors_fastest_first(&mut list);
            }
            r_fn();
            let msg = tr(
                loc,
                "已按最快 RTT 延迟排序镜像列表，点击「保存 Mirrorlist」即可应用。",
                "Sorted mirrors fastest-first; click Save Mirrorlist to apply.",
            );
            st_lbl.remove_css_class("error");
            st_lbl.set_text(msg);
            coord_s.toast(msg);
        });
    }

    // Save via Polkit with backup & >= 1 enabled mirror guard
    {
        let rt = runtime.clone();
        let coord_sv = coord.clone();
        let doc_r = Rc::clone(&doc_state);
        let ent_r = Rc::clone(&entries_state);
        let busy_r = Rc::clone(&busy_flag);
        let ben_w = bench_btn;
        let srt_w = sort_btn;
        let rel_w = reload_btn;
        let st_lbl = status_lbl;
        let r_fn = render_fn;

        save_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let entries_snap = ent_r.borrow().clone();
            let enabled_count = entries_snap.iter().filter(|e| e.enabled).count();
            if enabled_count == 0 {
                st_lbl.add_css_class("error");
                let msg = tr(
                    loc,
                    "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                    "Refused save: at least one enabled mirror is required.",
                );
                st_lbl.set_text(msg);
                coord_sv.toast(msg);
                return;
            }

            let doc_snap = doc_r.borrow().clone();
            let body = if loc.is_zh() {
                format!(
                    "将把 {enabled_count} 个已启用镜像与当前排序写入 /etc/pacman.d/mirrorlist（写入前自动创建配置备份并请求 Polkit 授权）。是否继续？"
                )
            } else {
                format!(
                    "Write {enabled_count} enabled mirrors in current order to /etc/pacman.d/mirrorlist via Polkit? Existing file will be backed up to config-backups first."
                )
            };

            let btn_run = btn.downgrade();
            let ben_run = ben_w.downgrade();
            let srt_run = srt_w.downgrade();
            let rel_run = rel_w.downgrade();
            let rt_run = rt.clone();
            let coord_run = coord_sv.clone();
            let busy_run = Rc::clone(&busy_r);
            let st_run = st_lbl.downgrade();
            let doc_out = Rc::clone(&doc_r);
            let ent_out = Rc::clone(&ent_r);
            let r_out = Rc::clone(&r_fn);

            confirm_destructive(
                Some(btn),
                tr(loc, "保存 Arch Mirrorlist", "Save Arch Mirrorlist"),
                &body,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    if busy_run.replace(true) {
                        return;
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = ben_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = srt_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = rel_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    r_out();
                    if let Some(st) = st_run.upgrade() {
                        st.remove_css_class("error");
                        st.set_text(tr(
                            loc,
                            "正在备份并请求 Polkit 鉴权保存 /etc/pacman.d/mirrorlist…",
                            "Backing up and requesting Polkit authorization to save /etc/pacman.d/mirrorlist...",
                        ));
                    }

                    let btn_done = btn_run.clone();
                    let ben_done = ben_run.clone();
                    let srt_done = srt_run.clone();
                    let rel_done = rel_run.clone();
                    let busy_done = Rc::clone(&busy_run);
                    let st_done = st_run.clone();
                    let coord_done = coord_run.clone();
                    let doc_done = Rc::clone(&doc_out);
                    let ent_done = Rc::clone(&ent_out);
                    let r_done = Rc::clone(&r_out);
                    let entries_for_bg = entries_snap.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = save_mirrorlist_via_polkit(&doc_snap, &entries_for_bg).await;
                            let reloaded = if res.is_ok() {
                                Some(
                                    tokio::task::spawn_blocking(probe_pacman_mirrorlist)
                                        .await
                                        .ok(),
                                )
                            } else {
                                None
                            };
                            (res, reloaded)
                        },
                        move |(res, reloaded)| {
                            busy_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(!rt_run.read_only_mode);
                            }
                            if let Some(b) = ben_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            if let Some(b) = srt_done.upgrade() {
                                b.set_sensitive(!rt_run.read_only_mode);
                            }
                            if let Some(b) = rel_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            match res {
                                Ok(_) => {
                                    if let Some(Some(new_doc)) = reloaded {
                                        // Preserve measured RTT badges across matching URLs
                                        let rtt_map: std::collections::HashMap<
                                            String,
                                            (Option<u64>, MirrorProbeStatus),
                                        > = ent_done
                                            .borrow()
                                            .iter()
                                            .map(|e| (e.url.clone(), (e.rtt_ms, e.probe_status)))
                                            .collect();
                                        let mut updated_entries = new_doc.entries.clone();
                                        for e in &mut updated_entries {
                                            if let Some(&(rtt, st)) = rtt_map.get(&e.url) {
                                                e.rtt_ms = rtt;
                                                e.probe_status = st;
                                            }
                                        }
                                        *ent_done.borrow_mut() = updated_entries;
                                        *doc_done.borrow_mut() = new_doc;
                                    }
                                    r_done();
                                    let msg = tr(
                                        loc,
                                        "已备份并成功更新 /etc/pacman.d/mirrorlist。",
                                        "Backed up and saved /etc/pacman.d/mirrorlist.",
                                    );
                                    if let Some(st) = st_done.upgrade() {
                                        st.remove_css_class("error");
                                        st.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    r_done();
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，Mirrorlist 配置保持不变。",
                                        "Polkit authentication cancelled; mirrorlist unchanged.",
                                    );
                                    if let Some(st) = st_done.upgrade() {
                                        st.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(err) => {
                                    r_done();
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("保存 Mirrorlist 失败：{err}"),
                                        UiLocale::EnUs => format!("Failed saving mirrorlist: {err}"),
                                    };
                                    if let Some(st) = st_done.upgrade() {
                                        st.add_css_class("error");
                                        st.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    trigger_load(false);
    card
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
        cell.add_css_class("nd-tile");
        cell.set_tooltip_text(Some(tip));
        let cap = gtk4::Label::new(Some(title));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(&value));
        val.add_css_class("nd-metric-sm");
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
    lbl.add_css_class("nd-caption");
    lbl.add_css_class("nd-tabular");
    lbl.add_css_class("nd-user-content");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_selectable(true);

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(96)
        .max_content_height(140)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&lbl)
        .build();
    scroller.add_css_class("nd-inset");
    exp.set_child(Some(&scroller));
    exp.set_visible(true);
}

#[allow(clippy::too_many_arguments)]
fn populate_optional_tools(
    container: &gtk4::Box,
    rep: &ArchPackageReport,
    app_index: &DesktopAppIndex,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    locale: UiLocale,
) {
    clear_box_children(container);
    let has_aur_helper = shared.aur_helper.borrow().is_some();

    let tools_list = build_list();
    for tool in &rep.optional_tools {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = app_index.resolve_icon_for_package(&tool.package_name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let title = gtk4::Label::new(Some(tool.label(locale.is_zh())));
        title.add_css_class("nd-row-title");
        title.set_halign(gtk4::Align::Start);

        let sub = gtk4::Label::new(Some(&tool.package_name));
        sub.add_css_class("nd-caption");
        sub.add_css_class("nd-user-content");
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
        state_badge.add_css_class("nd-badge");
        if tool.installed {
            state_badge.add_css_class("nd-badge-ok");
        }
        row.append(&state_badge);

        if !tool.installed {
            let needs_helper = tool.is_aur && !has_aur_helper;
            let install_btn = gtk4::Button::with_label(if needs_helper {
                tr(locale, "需 AUR 助手", "Needs AUR Helper")
            } else {
                tr(locale, "终端安装", "Install in Terminal")
            });
            install_btn.add_css_class(if needs_helper {
                "nd-pill-btn"
            } else {
                "nd-action-primary"
            });
            if rt.read_only_mode {
                install_btn.set_sensitive(false);
                install_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else if needs_helper {
                install_btn.set_sensitive(false);
                install_btn.set_tooltip_text(Some(tr(
                    locale,
                    "未检测到 paru 或 yay，请先安装 AUR 助手后再安装此组件。",
                    "No paru or yay helper detected; install an AUR helper first.",
                )));
            } else {
                install_btn.set_tooltip_text(Some(tr(
                    locale,
                    "在外部终端中交互式确认并安装此组件",
                    "Launch external terminal to confirm and install this package",
                )));
            }
            set_pointer(&install_btn);

            if !needs_helper {
                let pkg_owned = tool.package_name.clone();
                let is_aur = tool.is_aur;
                let rt_c = rt.clone();
                let cmd_c = cmd_lbl.clone();
                let coord_c = coord.clone();
                let shared_c = shared.clone();
                let hooks_c = hooks.clone();

                install_btn.connect_clicked(move |_| {
                    if rt_c.read_only_mode {
                        return;
                    }
                    spawn_terminal_command_with_refresh(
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
                        &rt_c,
                        &coord_c,
                        &shared_c,
                        &hooks_c,
                        locale,
                    );
                });
            }
            row.append(&install_btn);
        }

        tools_list.append(&row);
    }
    container.append(&tools_list);
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn mirrorlist_ui_copy_and_badges_pass_single_language_audit() {
        let sample = ArchMirrorEntry {
            id: 0,
            url: "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch".into(),
            enabled: true,
            region_header: Some("China".into()),
            comment_header: None,
            rtt_ms: Some(42),
            probe_status: MirrorProbeStatus::Reachable,
            probe_detail: None,
        };
        for loc in UiLocale::ALL {
            for (en, tot) in [(0, 4), (2, 4), (0, 0)] {
                let (txt, _) = format_mirror_enabled_badge(en, tot, loc);
                validate_single_language_copy(loc, &txt).unwrap();
            }
            for status in [
                MirrorProbeStatus::Reachable,
                MirrorProbeStatus::Timeout,
                MirrorProbeStatus::Unreachable,
                MirrorProbeStatus::Untested,
            ] {
                let mut e = sample.clone();
                e.probe_status = status;
                let (txt, _) = format_mirror_rtt_badge(&e, loc);
                validate_single_language_copy(loc, &txt).unwrap();
            }
            for fast in [Some(35), None] {
                let sum = format_mirror_benchmark_summary(3, 5, fast, loc);
                validate_single_language_copy(loc, &sum).unwrap();
            }
            for preset in [
                MirrorRegionPreset::ChinaMainland,
                MirrorRegionPreset::GlobalFastly,
                MirrorRegionPreset::AsiaPacific,
                MirrorRegionPreset::Europe,
                MirrorRegionPreset::NorthAmerica,
            ] {
                let lbl = mirror_region_preset_label(preset, loc);
                validate_single_language_copy(loc, lbl).unwrap();
                let toast = format_mirror_preset_loaded_toast(preset, loc);
                validate_single_language_copy(loc, &toast).unwrap();
            }
            for static_copy in [
                tr(loc, "地区预设", "Region Presets"),
                tr(
                    loc,
                    "Arch 软件源 Mirrorlist 测速与排序",
                    "Arch Mirrorlist Speed Benchmarker",
                ),
                tr(
                    loc,
                    "异步检测 /etc/pacman.d/mirrorlist 镜像站 RTT 延迟，按最快优先排序并切换启停，保存前自动留存备份。",
                    "Probe live RTT latency across /etc/pacman.d/mirrorlist servers, sort fastest-first, toggle mirrors, and save via Polkit with backup.",
                ),
                tr(loc, "测速全部镜像", "Benchmark RTT"),
                tr(loc, "按最快排序", "Sort Fastest"),
                tr(loc, "保存 Mirrorlist", "Save Mirrorlist"),
                tr(
                    loc,
                    "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                    "Refused save: at least one enabled mirror is required.",
                ),
            ] {
                validate_single_language_copy(loc, static_copy).unwrap();
            }
        }
    }
}
