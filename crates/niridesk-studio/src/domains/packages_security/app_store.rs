//! Sub-tab 1 (`"store"`) — Flagship Everyday GUI App Store (`"pkg-app-store"`).
//!
//! - **Owns**: Category filter bar (`全部` + all 6 `CuratedAppCategory` values), live search,
//!   2-column responsive `gtk4::FlowBox` curated app grid, one-click official Polkit installs
//!   (`install_official_packages_via_polkit`), confirmed non-core removals
//!   (`uninstall_packages_via_polkit`), and local pacman DB refresh (`probe_curated_app_store`).
//! - **Does NOT own**: Live Arch repo / AUR search (`repo_upgrade.rs`), full installed browser
//!   (`installed_autostart.rs`), or host firewall rules (`firewall_ports.rs`).
//! - **Safety & degradation**: Never runs `pacman -Sy` partial upgrades; disables uninstall for
//!   `is_protected_core_package` entries; disables mutations in `read_only_mode`; serializes
//!   transactions with `shared.pkg_op_busy` to avoid `/var/lib/pacman/db.lck` races.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CuratedAppCategory, CuratedAppEntry, build_terminal_install_command,
    install_official_packages_via_polkit, is_protected_core_package, probe_curated_app_store,
    uninstall_packages_via_polkit,
};

use super::shared::{
    AppControlShared, DomainSyncHooks, connect_debounced_search, set_flow_children_unfocusable,
    spawn_terminal_command_with_refresh, sync_after_package_mutation, toast_polkit_package_error,
};
use crate::domains::{
    DomainCoordinator, build_empty_state, build_section_card, build_tile_grid, confirm_destructive,
    make_pill_button, safe_icon, score_search_match, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) fn filter_curated_apps<'a>(
    entries: &'a [CuratedAppEntry],
    category: Option<CuratedAppCategory>,
    query: &str,
    loc: UiLocale,
) -> Vec<&'a CuratedAppEntry> {
    let trimmed = query.trim();
    let is_zh = loc.is_zh();
    let mut scored: Vec<(u32, usize, &'a CuratedAppEntry)> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| category.is_none_or(|c| entry.category == c))
        .filter_map(|(idx, entry)| {
            let primary_title = entry.title(is_zh);
            let score = score_search_match(
                trimmed,
                &[
                    primary_title,
                    &entry.package_name,
                    &entry.title_en,
                    &entry.title_zh,
                ],
                &[entry.desc(is_zh), &entry.desc_en, &entry.desc_zh],
            )?;
            Some((score, idx, entry))
        })
        .collect();

    if !trimmed.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }
    scored.into_iter().map(|(_, _, e)| e).collect()
}

pub(super) fn format_store_installed_badge(
    installed: usize,
    total: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("已装 {installed} / {total} 款"),
        UiLocale::EnUs => format!("{installed} / {total} Installed"),
    }
}

pub(super) fn format_store_filter_summary(
    shown: usize,
    total: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("当前展示 {shown} 款精选软件（目录共 {total} 款）"),
        UiLocale::EnUs => format!("Showing {shown} curated apps ({total} in catalog)"),
    }
}

pub(super) fn build_app_store_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (store_card, store_actions, store_body) = build_section_card(
        tr(loc, "精选软件商店", "Curated App Store"),
        Some(tr(
            loc,
            "严选日常高频开源与主流桌面软件，直接展示原始软件名，支持按分类检索并通过 Polkit 或 AUR 助手一键安装卸载。",
            "Hand-picked mainstream desktop software using original app names, with instant category filtering and one-click Polkit or AUR install/removal.",
        )),
    );

    let installed_badge = gtk4::Label::new(None);
    installed_badge.add_css_class("nd-badge");
    installed_badge.add_css_class("nd-badge-accent");
    installed_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新扫描本地 pacman 软件包安装状态",
        "Rescan local pacman package installation status",
    )));

    store_actions.append(&installed_badge);
    store_actions.append(&refresh_btn);

    // Top filter bar: category pills + instant search entry
    let active_cat: Rc<RefCell<Option<CuratedAppCategory>>> = Rc::new(RefCell::new(None));
    let cat_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(8)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    type CategoryFilterButtons = Rc<RefCell<Vec<(Option<CuratedAppCategory>, gtk4::Button)>>>;
    let cat_btns: CategoryFilterButtons = Rc::new(RefCell::new(Vec::new()));
    let all_btn = make_pill_button(tr(loc, "全部", "All"), true);
    cat_flow.insert(&all_btn, -1);
    cat_btns.borrow_mut().push((None, all_btn));

    for cat in CuratedAppCategory::ALL {
        let btn = make_pill_button(cat.label(loc.is_zh()), false);
        cat_flow.insert(&btn, -1);
        cat_btns.borrow_mut().push((Some(cat), btn));
    }
    set_flow_children_unfocusable(&cat_flow);
    store_body.append(&cat_flow);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索精选软件名称、软件包名或功能说明…",
            "Search curated apps by title, package name, or description...",
        ))
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索精选软件",
        "Search curated apps",
    ))]);
    store_body.append(&search_entry);

    let summary_lbl = gtk4::Label::new(None);
    summary_lbl.add_css_class("nd-caption");
    summary_lbl.add_css_class("nd-tabular");
    summary_lbl.set_halign(gtk4::Align::Start);
    store_body.append(&summary_lbl);

    let tiles_flow = build_tile_grid(3);
    tiles_flow.set_min_children_per_line(2);
    tiles_flow.set_valign(gtk4::Align::Start);
    store_body.append(&tiles_flow);

    let empty_state = build_empty_state(
        "system-search-symbolic",
        tr(loc, "未找到匹配的精选软件", "No Matching Curated Apps"),
        tr(
            loc,
            "请尝试切换分类或清空搜索关键词。",
            "Try another category or clear your search term.",
        ),
    );
    empty_state.set_visible(false);
    store_body.append(&empty_state);

    let render_store: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let cat_c = Rc::clone(&active_cat);
        let search_w = search_entry.downgrade();
        let badge_w = installed_badge.downgrade();
        let sum_w = summary_lbl.downgrade();
        let flow_w = tiles_flow.downgrade();
        let empty_w = empty_state.downgrade();

        Rc::new(move || {
            let (Some(search_w), Some(badge_w), Some(sum_w), Some(flow_w), Some(empty_w)) = (
                search_w.upgrade(),
                badge_w.upgrade(),
                sum_w.upgrade(),
                flow_w.upgrade(),
                empty_w.upgrade(),
            ) else {
                return;
            };
            while let Some(child) = flow_w.first_child() {
                flow_w.remove(&child);
            }

            if !shared_c.curated_loaded.get() {
                badge_w.set_text(tr(loc, "扫描中…", "Scanning…"));
                sum_w.set_text(tr(
                    loc,
                    "正在后台扫描本地 pacman 数据库以核对精选软件安装状态…",
                    "Scanning local pacman database in the background...",
                ));
                flow_w.set_visible(false);
                empty_w.set_visible(false);
                return;
            }

            let entries = shared_c.curated_entries.borrow();
            let total_all = entries.len();
            let installed_all = entries.iter().filter(|e| e.installed).count();
            badge_w.set_text(&format_store_installed_badge(installed_all, total_all, loc));

            let selected_cat = *cat_c.borrow();
            let q = search_w.text();
            let filtered = filter_curated_apps(&entries, selected_cat, &q, loc);
            sum_w.set_text(&format_store_filter_summary(
                filtered.len(),
                total_all,
                loc,
            ));

            if filtered.is_empty() {
                flow_w.set_visible(false);
                empty_w.set_visible(true);
                return;
            }
            empty_w.set_visible(false);
            flow_w.set_visible(true);

            for entry in filtered {
                let tile = build_curated_app_tile(
                    entry,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    loc,
                );
                flow_w.insert(&tile, -1);
            }
            set_flow_children_unfocusable(&flow_w);
        })
    };

    *hooks.refresh_store_ui.borrow_mut() = Some(Rc::clone(&render_store));
    {
        let hook_slot = Rc::clone(&hooks.refresh_store_ui);
        store_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }
    render_store();

    for (cat_opt, btn) in cat_btns.borrow().iter() {
        let target_cat = *cat_opt;
        let cat_ref = Rc::clone(&active_cat);
        let btns_ref = Rc::clone(&cat_btns);
        let render_fn = Rc::clone(&render_store);
        btn.connect_clicked(move |_| {
            *cat_ref.borrow_mut() = target_cat;
            for (c, b) in btns_ref.borrow().iter() {
                set_pill_active(b, *c == target_cat);
            }
            render_fn();
        });
    }

    {
        let render_fn = Rc::clone(&render_store);
        connect_debounced_search(&search_entry, 150, move || {
            render_fn();
        });
    }

    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let render_fn = Rc::clone(&render_store);
        refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let shared_done = shared_c.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(probe_curated_app_store)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(entries) => {
                            *shared_done.curated_entries.borrow_mut() = entries;
                            shared_done.curated_loaded.set(true);
                            render_done();
                            coord_done.toast(tr(
                                loc,
                                "已刷新精选软件安装状态。",
                                "Refreshed curated app store status.",
                            ));
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("刷新精选软件商店失败：{err}"),
                                UiLocale::EnUs => format!("Failed refreshing curated store: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    store_card
}

fn build_curated_app_tile(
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
    let icon = safe_icon(
        Some(&entry.icon_name),
        "application-x-executable-symbolic",
    );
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
        let protected = is_protected_core_package(&entry.package_name);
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
            uninstall_btn.set_tooltip_text(Some(tr(
                loc,
                "通过 Polkit 授权安全卸载此软件包",
                "Safely uninstall this package via Polkit",
            )));
            let pkg_owned = entry.package_name.clone();
            let title_owned = entry.title(loc.is_zh()).to_string();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();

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
                    UiLocale::ZhCn => format!("卸载 {title_owned}？"),
                    UiLocale::EnUs => format!("Uninstall {title_owned}?"),
                };
                let body = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 弹窗请求管理员权限安全移除软件包 {pkg_owned}（不会级联删除其他无关软件）。"
                    ),
                    UiLocale::EnUs => format!(
                        "Requests Polkit authorization to cleanly remove package {pkg_owned} without cascade removals."
                    ),
                };

                let btn_run = btn.clone();
                let pkg_run = pkg_owned.clone();
                let title_run = title_owned.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let shared_run = shared_c.clone();
                let hooks_run = hooks_c.clone();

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

                        coord_run.spawn_scoped(
                            &rt_run,
                            async move { uninstall_packages_via_polkit(&pkg_arg).await },
                            move |res| {
                                shared_done.pkg_op_busy.set(false);
                                btn_done.set_sensitive(true);
                                btn_done.set_label(tr(loc, "卸载", "Uninstall"));
                                match res {
                                    Ok(outcome) if outcome.success => {
                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("已卸载：{title_run} ({pkg_run})")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Uninstalled {title_run} ({pkg_run})")
                                            }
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
                                            UiLocale::ZhCn => format!(
                                                "卸载 {pkg_run} 未成功：{}",
                                                outcome.summary
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Uninstall failed for {pkg_run}: {}",
                                                outcome.summary
                                            ),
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
        footer.append(&uninstall_btn);
    } else if entry.is_aur {
        let has_helper = shared.aur_helper.borrow().is_some();
        let install_btn = gtk4::Button::with_label(tr(loc, "终端安装", "Install in Terminal"));
        install_btn.add_css_class("nd-pill-btn");
        set_pointer(&install_btn);

        if runtime.read_only_mode {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if !has_helper {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(
                loc,
                "未检测到 paru 或 yay，请先安装 AUR 助手。",
                "No paru or yay helper detected.",
            )));
        } else {
            let pkg_owned = entry.package_name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            install_btn.connect_clicked(move |_| {
                spawn_terminal_command_with_refresh(
                    build_terminal_install_command(&[pkg_owned.as_str()], true),
                    tr(
                        loc,
                        "已启动终端 AUR 安装会话，请在终端中确认。",
                        "Launched interactive AUR terminal installation.",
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
        footer.append(&install_btn);
    } else {
        let install_btn = gtk4::Button::with_label(tr(loc, "一键安装", "Install"));
        install_btn.add_css_class("nd-action-primary");
        set_pointer(&install_btn);

        if runtime.read_only_mode {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            install_btn.set_tooltip_text(Some(tr(
                loc,
                "通过 Polkit 授权同步安装此官方仓库软件",
                "Install this official package safely via Polkit",
            )));
            let pkg_owned = entry.package_name.clone();
            let title_owned = entry.title(loc.is_zh()).to_string();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();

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
                let title_run = title_owned.clone();
                let pkg_arg = vec![pkg_owned.clone()];
                let rt_done = rt_c.clone();
                let coord_done = coord_c.clone();
                let shared_done = shared_c.clone();
                let hooks_done = hooks_c.clone();

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { install_official_packages_via_polkit(&pkg_arg).await },
                    move |res| {
                        shared_done.pkg_op_busy.set(false);
                        btn_done.set_sensitive(true);
                        btn_done.set_label(tr(loc, "一键安装", "Install"));
                        match res {
                            Ok(outcome) if outcome.success => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("已安装：{title_run} ({pkg_run})"),
                                    UiLocale::EnUs => format!("Installed {title_run} ({pkg_run})"),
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
                                        format!("安装 {pkg_run} 未成功：{}", outcome.summary)
                                    }
                                    UiLocale::EnUs => {
                                        format!("Install failed for {pkg_run}: {}", outcome.summary)
                                    }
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
        footer.append(&install_btn);
    }

    tile.append(&footer);
    tile
}
