//! Card builder, initial non-blocking probe, `Refresh`, and `Update All` for Flatpak sandbox UI.
//!
//! - **What this file owns**: `build_flatpak_sandbox_card` — constructs `"pkg-flatpak-sandbox"`
//!   header controls, creates `FlatpakSandboxState`, connects `inspector` and `app_list`, clears
//!   callback slots on `destroy`, and handles `Refresh` / `Update All`.
//! - **Explicitly does NOT touch**: Does not build individual app rows (`app_list.rs`) or
//!   permission switches (`inspector.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppsReport, SystemOpsError, probe_flatpak_apps, probe_flatpak_permissions,
    update_all_flatpaks,
};

use super::super::shared::{AppControlShared, DomainSyncHooks, VoidHook, confirm_suggested_action};
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;

use super::app_list::{build_load_permissions, build_render_all, build_render_list};
use super::helpers::{
    FlatpakSandboxState, LoadPermsSlot, MAX_FLATPAK_ERROR_CHARS, sanitize_flatpak_single_line,
    trigger_render_slot,
};
use super::inspector::build_render_inspector;

/// Build `"pkg-flatpak-sandbox"` card for Domain 8.
pub(in crate::domains::packages_security) fn build_flatpak_sandbox_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Flatpak 应用与沙盒权限控制",
            "Flatpak Apps & Sandbox Permissions",
        ),
        Some(tr(
            loc,
            "可视化管理 Flatpak 应用的网络、显示协议、GPU 与文件系统权限覆写，无需手动编辑配置。",
            "Visually toggle Flatpak network, display, GPU, and filesystem sandbox overrides per app.",
        )),
    );

    let count_badge = gtk4::Label::new(None);
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let update_all_btn = make_pill_button(tr(loc, "全部更新", "Update All"), false);
    update_all_btn.set_tooltip_text(Some(tr(
        loc,
        "更新全部已安装的 Flatpak 应用与运行时",
        "Update all installed Flatpak apps and runtimes",
    )));
    update_all_btn.set_sensitive(false);

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新扫描已安装的 Flatpak 应用列表与权限状态",
        "Rescan installed Flatpak apps and sandbox permissions",
    )));

    actions.append(&count_badge);
    actions.append(&update_all_btn);
    actions.append(&refresh_btn);

    let content_host = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content_host.set_hexpand(true);
    body.append(&content_host);

    let load_permissions_slot = LoadPermsSlot::default();
    let render_all_slot = VoidHook::default();

    let state = FlatpakSandboxState {
        runtime: runtime.clone(),
        coord: coord.clone(),
        shared: shared.clone(),
        hooks: hooks.clone(),
        report_state: Rc::new(RefCell::new(FlatpakAppsReport::default())),
        probed_once: Rc::new(Cell::new(false)),
        selected_app: Rc::new(RefCell::new(None)),
        selected_perms: Rc::new(RefCell::new(None)),
        busy_flag: Rc::new(Cell::new(false)),
        filter_query: Rc::new(RefCell::new(String::new())),
        content_host_weak: content_host.downgrade(),
        count_badge_weak: count_badge.downgrade(),
        inspector_host: Rc::new(RefCell::new(None)),
        list_host: Rc::new(RefCell::new(None)),
        load_permissions_fn: Rc::downgrade(&load_permissions_slot),
        render_all_fn: Rc::downgrade(&render_all_slot),
        refresh_btn_weak: refresh_btn.downgrade(),
        update_all_weak: update_all_btn.downgrade(),
    };

    let render_inspector = build_render_inspector(&state, loc);
    let load_permissions = build_load_permissions(&state, &render_inspector, loc);
    *load_permissions_slot.borrow_mut() = Some(Rc::clone(&load_permissions));
    let render_list = build_render_list(&state, &load_permissions, loc);
    let render_all = build_render_all(&state, &render_list, &render_inspector, &load_permissions, loc);
    *render_all_slot.borrow_mut() = Some(Rc::clone(&render_all));

    {
        let ih_clear = Rc::clone(&state.inspector_host);
        let lh_clear = Rc::clone(&state.list_host);
        card.connect_destroy(move |_| {
            load_permissions_slot.borrow_mut().take();
            render_all_slot.borrow_mut().take();
            *ih_clear.borrow_mut() = None;
            *lh_clear.borrow_mut() = None;
        });
    }

    // Initial state (non-blocking)
    render_all();

    if !runtime.read_only_mode {
        let rep_ref = Rc::clone(&state.report_state);
        let probed_ref = Rc::clone(&state.probed_once);
        let ra_w = state.render_all_fn.clone();
        coord.spawn_scoped(runtime, probe_flatpak_apps(), move |rep| {
            *rep_ref.borrow_mut() = rep;
            probed_ref.set(true);
            trigger_render_slot(&ra_w);
        });
    }

    // Refresh button
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let rep_ref = Rc::clone(&state.report_state);
        let probed_ref = Rc::clone(&state.probed_once);
        let sel_ref = Rc::clone(&state.selected_app);
        let perms_ref = Rc::clone(&state.selected_perms);
        let busy_ref = Rc::clone(&state.busy_flag);
        let ra_w = state.render_all_fn.clone();
        refresh_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode || busy_ref.get() {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.downgrade();
            let rep_done = Rc::clone(&rep_ref);
            let probed_done = Rc::clone(&probed_ref);
            let sel_done = Rc::clone(&sel_ref);
            let perms_done = Rc::clone(&perms_ref);
            let busy_done = Rc::clone(&busy_ref);
            let ra_done = ra_w.clone();
            let coord_done = coord_c.clone();
            let cur_sel_id = sel_ref.borrow().as_ref().map(|(id, _)| id.clone());

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let rep = probe_flatpak_apps().await;
                    let perms = if let Some(id) = cur_sel_id
                        && rep.apps.iter().any(|a| a.app_id == id)
                    {
                        probe_flatpak_permissions(&id).await.ok()
                    } else {
                        None
                    };
                    (rep, perms)
                },
                move |(rep, perms)| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(!busy_done.get());
                    }
                    let keep_sel = sel_done
                        .borrow()
                        .as_ref()
                        .is_some_and(|(id, sc)| rep.apps.iter().any(|a| a.app_id == *id && a.scope == *sc));
                    if !keep_sel {
                        *sel_done.borrow_mut() = None;
                    }
                    *rep_done.borrow_mut() = rep;
                    *perms_done.borrow_mut() = perms;
                    probed_done.set(true);
                    trigger_render_slot(&ra_done);
                    coord_done.toast(tr(
                        loc,
                        "已刷新 Flatpak 应用与权限状态。",
                        "Refreshed Flatpak apps and permissions.",
                    ));
                },
            );
        });
    }

    // Update All button
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let rep_ref = Rc::clone(&state.report_state);
        let probed_ref = Rc::clone(&state.probed_once);
        let sel_ref = Rc::clone(&state.selected_app);
        let perms_ref = Rc::clone(&state.selected_perms);
        let busy_ref = Rc::clone(&state.busy_flag);
        let ref_w = refresh_btn.downgrade();
        let ra_w = state.render_all_fn.clone();
        update_all_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode || busy_ref.get() {
                return;
            }
            let btn_run = btn.downgrade();
            let ref_run = ref_w.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let rep_run = Rc::clone(&rep_ref);
            let probed_run = Rc::clone(&probed_ref);
            let sel_run = Rc::clone(&sel_ref);
            let perms_run = Rc::clone(&perms_ref);
            let busy_run = Rc::clone(&busy_ref);
            let ra_run = ra_w.clone();

            confirm_suggested_action(
                Some(btn),
                tr(loc, "更新全部 Flatpak 应用？", "Update all Flatpak apps?"),
                tr(
                    loc,
                    "将执行 flatpak update -y --noninteractive 更新所有已安装的 Flatpak 应用与运行时。",
                    "Runs flatpak update -y --noninteractive to update all installed Flatpak apps and runtimes.",
                ),
                tr(loc, "开始更新", "Update All"),
                move || {
                    if busy_run.replace(true) {
                        return;
                    }
                    if let Some(b) = btn_run.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(r) = ref_run.upgrade() {
                        r.set_sensitive(false);
                    }
                    trigger_render_slot(&ra_run);

                    let btn_done = btn_run.clone();
                    let ref_done = ref_run.clone();
                    let busy_done = Rc::clone(&busy_run);
                    let rep_done = Rc::clone(&rep_run);
                    let probed_done = Rc::clone(&probed_run);
                    let sel_done = Rc::clone(&sel_run);
                    let perms_done = Rc::clone(&perms_run);
                    let ra_done = ra_run.clone();
                    let coord_done = coord_run.clone();
                    let cur_sel_id = sel_run.borrow().as_ref().map(|(id, _)| id.clone());

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let summary = update_all_flatpaks().await?;
                            let rep = probe_flatpak_apps().await;
                            let perms = if let Some(id) = cur_sel_id
                                && rep.apps.iter().any(|a| a.app_id == id)
                            {
                                probe_flatpak_permissions(&id).await.ok()
                            } else {
                                None
                            };
                            Ok::<_, SystemOpsError>((summary, rep, perms))
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(b) = btn_done.upgrade() {
                                b.set_sensitive(!rt_run.read_only_mode);
                            }
                            if let Some(r) = ref_done.upgrade() {
                                r.set_sensitive(true);
                            }
                            match res {
                                Ok((summary, rep, perms)) => {
                                    let keep_sel = sel_done
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|(id, sc)| {
                                            rep.apps.iter().any(|a| a.app_id == *id && a.scope == *sc)
                                        });
                                    if !keep_sel {
                                        *sel_done.borrow_mut() = None;
                                    }
                                    *rep_done.borrow_mut() = rep;
                                    *perms_done.borrow_mut() = perms;
                                    probed_done.set(true);
                                    trigger_render_slot(&ra_done);
                                    let brief = summary
                                        .lines()
                                        .rev()
                                        .map(|l| sanitize_flatpak_single_line(l, 120))
                                        .find(|l| !l.is_empty())
                                        .unwrap_or_default();
                                    let msg = if brief.is_empty() {
                                        tr(
                                            loc,
                                            "已完成全部 Flatpak 应用更新。",
                                            "Updated all Flatpak applications.",
                                        )
                                        .to_string()
                                    } else {
                                        match loc {
                                            UiLocale::ZhCn => {
                                                format!("已完成 Flatpak 更新：{brief}")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Flatpak update finished: {brief}")
                                            }
                                        }
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    trigger_render_slot(&ra_done);
                                    coord_done.toast(tr(
                                        loc,
                                        "已取消 Flatpak 更新授权。",
                                        "Flatpak update authorization cancelled.",
                                    ));
                                }
                                Err(err) => {
                                    trigger_render_slot(&ra_done);
                                    let err_txt = sanitize_flatpak_single_line(
                                        &err.to_string(),
                                        MAX_FLATPAK_ERROR_CHARS,
                                    );
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("Flatpak 更新失败：{err_txt}"),
                                        UiLocale::EnUs => format!("Flatpak update failed: {err_txt}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    card
}
