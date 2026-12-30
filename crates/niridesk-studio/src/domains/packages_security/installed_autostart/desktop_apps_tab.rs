//! Desktop applications tab builder and row status updater for
//! `packages_security::installed_autostart`.

use std::rc::Rc;

use super::browser_card::BrowserRenderState;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, GpuLaunchMode};

use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::app_popover::manage_button;
use super::helpers::{format_browser_summary, format_compact_cpu_pin_badge};
use crate::domains::app_controls::{Controls, matching_apps};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_list, clear_box_children, configure_ellipsize,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`browser_card.rs`); shares the tab builder interface.
#[allow(clippy::too_many_arguments)]
pub(super) fn populate_desktop_apps_tab(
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
    let desktop_apps = shared.library.apps.borrow();
    // A jump selects the exact cached row. Matching by text alone would
    // allow a comment, launcher argument or case-only collision to replace it.
    let matched = if let Some(pick) = &state.exact {
        pick.resolve(&shared.library, &desktop_apps)
            .into_iter()
            .collect()
    } else {
        matching_apps(&desktop_apps, state.query, locale, |_| true)
    };
    let total = matched.len();
    let page = state.pager.window(total);

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 款应用"),
        UiLocale::EnUs => format!("{total} Apps"),
    });
    summary_lbl.set_text(&format_browser_summary(
        page.clone(),
        total,
        desktop_apps.len(),
        true,
        locale,
    ));

    if matched.is_empty() {
        let message = if state.exact.is_some() {
            tr(
                locale,
                "应用列表已更新，请重新搜索并选择应用。",
                "The app list changed. Search for the app and choose it again.",
            )
        } else {
            tr(
                locale,
                "未找到匹配的桌面应用程序。",
                "No matching desktop applications found.",
            )
        };
        let empty = gtk4::Label::new(Some(message));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let apps_list = build_list();
    for app in matched.into_iter().skip(page.start).take(page.len()) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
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

        col.append(&title_lbl);
        col.append(&sub_lbl);
        row.append(&col);

        let status_pills_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        status_pills_box.set_valign(gtk4::Align::Center);
        row.append(&status_pills_box);

        let controls = Controls::new(app, rt, coord, locale);
        controls.help_on(&sub_lbl);
        let manage_btn = manage_button(&controls, shared, hooks, coord);
        let sync: Rc<dyn Fn()> = {
            let status = status_pills_box.downgrade();
            let anchor = manage_btn.downgrade();
            let autostart = shared.autostart.clone();
            let topology = shared.cpu_topo.clone();
            let prefs = controls.record.clone();
            let launcher = app.clone();
            let prefers = app.prefers_dgpu;
            Rc::new(move || {
                let (Some(status), Some(anchor)) = (status.upgrade(), anchor.upgrade()) else {
                    return;
                };
                let enabled = autostart.entries.borrow().iter().any(|entry| {
                    entry.enabled
                        && entry.restriction.is_none()
                        && entry.matches_launcher(&launcher)
                });
                refresh_desktop_row_status(
                    &status,
                    &anchor,
                    prefers,
                    enabled,
                    prefs.gpu(),
                    Some(&prefs.cpu()),
                    &topology.borrow(),
                    locale,
                );
            })
        };
        sync();
        controls.record.changed.observe(&sync);

        shared.autostart.changed.observe(&sync);
        let subscription = std::cell::RefCell::new(Some(sync));
        manage_btn.connect_destroy(move |_| {
            subscription.take();
        });
        row.append(&controls.launch_button());
        row.append(&manage_btn);
        apps_list.append(&row);
    }
    container.append(&apps_list);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn refresh_desktop_row_status(
    status_box: &gtk4::Box,
    manage_btn: &gtk4::Button,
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
