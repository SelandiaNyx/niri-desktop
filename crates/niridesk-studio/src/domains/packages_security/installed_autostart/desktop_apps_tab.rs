//! Desktop applications tab builder and row status updater for
//! `packages_security::installed_autostart`.

use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode, launch_desktop_app_with_affinity,
};

use super::super::shared::{AppControlShared, BrowserRenderState, PKG_BROWSER_DEFAULT_LIMIT};
use super::app_popover::build_app_manage_popover;
use super::helpers::{format_browser_summary, format_compact_cpu_pin_badge};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_list, clear_box_children, configure_ellipsize,
    make_pill_button, score_search_match,
    set_pointer,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`browser_card.rs`); mirrors the 9-arg sibling tab builder signature without a wrapper struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn populate_desktop_apps_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    shared: &AppControlShared,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let desktop_apps = shared.desktop_apps.borrow();
    let autostart_entries = shared.autostart_entries.borrow();
    let gpu_prefs = shared.gpu_prefs.borrow();
    let cpu_prefs = shared.cpu_prefs.borrow();

    let autostart_map: HashMap<&str, bool> = autostart_entries
        .iter()
        .map(|e| (e.desktop_id.as_str(), e.enabled))
        .collect();

    let searching = !state.query.trim().is_empty();
    let mut matched: Vec<(u32, &DesktopAppEntry)> = desktop_apps
        .iter()
        .filter_map(|app| {
            let kw_joined = app.keywords.join(" ");
            let score = score_search_match(
                state.query,
                &[
                    &app.name_en,
                    app.name_zh.as_deref().unwrap_or(""),
                    &app.desktop_id,
                ],
                &[
                    app.generic_name.as_deref().unwrap_or(""),
                    app.comment_en.as_deref().unwrap_or(""),
                    app.comment_zh.as_deref().unwrap_or(""),
                    &app.exec_raw,
                    &kw_joined,
                ],
            )?;
            Some((score, app))
        })
        .collect();

    matched.sort_by(|a, b| {
        let rel = if searching {
            b.0.cmp(&a.0)
        } else {
            std::cmp::Ordering::Equal
        };
        rel.then_with(|| {
            a.1.localized_name(locale.as_code())
                .to_lowercase()
                .cmp(&b.1.localized_name(locale.as_code()).to_lowercase())
        })
    });

    let total = matched.len();
    let display_cap = if state.show_all || !state.query.is_empty() {
        total
    } else {
        total.min(PKG_BROWSER_DEFAULT_LIMIT)
    };

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 款应用"),
        UiLocale::EnUs => format!("{total} Apps"),
    });
    summary_lbl.set_text(&format_browser_summary(
        display_cap,
        total,
        desktop_apps.len(),
        true,
        locale,
    ));
    expand_btn.set_visible(display_cap < total);

    if matched.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的桌面应用程序。",
            "No matching desktop applications found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let apps_list = build_list();
    for (_, app) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let icon_w = app_icon_widget(
            app.icon.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let title_text = app.localized_name(locale.as_code());
        let comment_opt = app.localized_comment(locale.as_code());
        let sub_text = match comment_opt {
            Some(c) if !c.trim().is_empty() => format!("{c} · {}", app.desktop_id),
            _ => app.desktop_id.clone(),
        };

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let title_lbl = gtk4::Label::new(Some(title_text));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 56);

        let tip = match comment_opt {
            Some(c) if !c.trim().is_empty() => {
                format!("{title_text}\n{c}\n{} — {}", app.desktop_id, app.exec_raw)
            }
            _ => format!("{title_text}\n{} — {}", app.desktop_id, app.exec_raw),
        };
        col.set_tooltip_text(Some(&tip));
        col.append(&title_lbl);
        col.append(&sub_lbl);
        row.append(&col);

        let status_pills_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        status_pills_box.set_valign(gtk4::Align::Center);
        row.append(&status_pills_box);

        let manage_btn = gtk4::MenuButton::builder()
            .label(tr(locale, "控制", "Manage"))
            .valign(gtk4::Align::Center)
            .build();
        manage_btn.add_css_class("nd-cpu-menu");
        set_pointer(&manage_btn);

        let cur_autostart = autostart_map.get(app.desktop_id.as_str()).copied() == Some(true);
        let cur_gpu = gpu_prefs
            .get(&app.desktop_id)
            .copied()
            .unwrap_or(GpuLaunchMode::Auto);
        let cur_cpus = cpu_prefs.get(&app.desktop_id).map(Vec::as_slice);
        let topo_snap = shared.cpu_topo.borrow();
        refresh_desktop_row_status(
            &status_pills_box,
            &manage_btn,
            app.prefers_dgpu,
            cur_autostart,
            cur_gpu,
            cur_cpus,
            &topo_snap,
            locale,
        );
        drop(topo_snap);

        if rt.read_only_mode {
            manage_btn.set_sensitive(false);
            manage_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            manage_btn.set_tooltip_text(Some(tr(
                locale,
                "配置此应用的开机自启、显卡运行策略与 CPU 核心绑定",
                "Configure autostart, GPU routing, and CPU affinity for this app",
            )));
            let app_owned = app.clone();
            let shared_c = shared.clone();
            let pills_weak = status_pills_box.downgrade();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            manage_btn.set_create_popup_func(move |mb| {
                let pop = build_app_manage_popover(
                    mb,
                    &pills_weak,
                    &app_owned,
                    &shared_c,
                    &rt_c,
                    &coord_c,
                    locale,
                );
                mb.set_popover(Some(&pop));
            });
            manage_btn.connect_destroy(|mb| {
                mb.set_popover(gtk4::Popover::NONE);
            });
        }

        let launch_btn = make_pill_button(tr(locale, "启动", "Launch"), false);
        if rt.read_only_mode {
            launch_btn.set_sensitive(false);
            launch_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            launch_btn.set_tooltip_text(Some(tr(
                locale,
                "按已配置的显卡与 CPU 绑定策略启动此应用",
                "Launch this app honoring saved GPU routing and CPU affinity",
            )));
        }

        let entry_owned = app.clone();
        let app_label = title_text.to_string();
        let gpu_ref = Rc::clone(&shared.gpu_prefs);
        let cpu_ref = Rc::clone(&shared.cpu_prefs);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        launch_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let gpu_mode = gpu_ref
                .borrow()
                .get(&entry_owned.desktop_id)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            let cpu_aff = cpu_ref.borrow().get(&entry_owned.desktop_id).cloned();
            let entry_bg = entry_owned.clone();
            let app_name_done = app_label.clone();
            let coord_done = coord_c.clone();
            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        launch_desktop_app_with_affinity(&entry_bg, gpu_mode, cpu_aff.as_deref())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(_pid) => {
                        let msg = match locale {
                            UiLocale::ZhCn => format!("已启动应用：{app_name_done}"),
                            UiLocale::EnUs => format!("Launched {app_name_done}"),
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        let msg = match locale {
                            UiLocale::ZhCn => format!("启动 {app_name_done} 失败：{err}"),
                            UiLocale::EnUs => format!("Failed launching {app_name_done}: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        });

        row.append(&launch_btn);
        row.append(&manage_btn);
        apps_list.append(&row);
    }
    container.append(&apps_list);
}

// 2 internal call sites (`desktop_apps_tab.rs`, `app_popover::mod`); refreshes 8 row status/badge/affinity handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn refresh_desktop_row_status(
    status_box: &gtk4::Box,
    manage_btn: &gtk4::MenuButton,
    prefers_dgpu: bool,
    autostart_enabled: bool,
    gpu_mode: GpuLaunchMode,
    cpu_cpus: Option<&[u32]>,
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) {
    clear_box_children(status_box);

    if autostart_enabled {
        let b = gtk4::Label::new(Some(tr(locale, "自启", "Autostart")));
        b.add_css_class("nd-badge");
        b.add_css_class("nd-badge-ok");
        status_box.append(&b);
    }

    match gpu_mode {
        GpuLaunchMode::Dgpu => {
            let b = gtk4::Label::new(Some(tr(locale, "独显", "dGPU")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            status_box.append(&b);
        }
        GpuLaunchMode::Igpu => {
            let b = gtk4::Label::new(Some(tr(locale, "核显", "iGPU")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            status_box.append(&b);
        }
        GpuLaunchMode::Auto => {
            if prefers_dgpu {
                let b = gtk4::Label::new(Some(tr(locale, "首选独显", "Prefers dGPU")));
                b.add_css_class("nd-badge");
                b.add_css_class("nd-badge-accent");
                status_box.append(&b);
            }
        }
    }

    let has_cpu_pin = cpu_cpus.is_some_and(|v| !v.is_empty());
    if let Some(cpus) = cpu_cpus.filter(|v| !v.is_empty()) {
        let txt = format_compact_cpu_pin_badge(cpus, topo, locale);
        let b = gtk4::Label::new(Some(&txt));
        b.add_css_class("nd-badge");
        b.add_css_class("nd-badge-accent");
        b.add_css_class("nd-tabular");
        status_box.append(&b);
    }

    if autostart_enabled || gpu_mode != GpuLaunchMode::Auto || has_cpu_pin {
        manage_btn.add_css_class("active");
    } else {
        manage_btn.remove_css_class("active");
    }
}
