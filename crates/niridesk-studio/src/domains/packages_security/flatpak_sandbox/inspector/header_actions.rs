//! Selected-app summary header and `Launch` / `Reset Overrides` / `Uninstall` actions
//! for the Flatpak sandbox inspector (`"pkg-flatpak-sandbox"`).
//!
//! - **Fault-isolation & lifecycle invariants**: Downgrades button references in async
//!   completion callbacks via `glib::WeakRef`, restores `Update All` sensitivity across all
//!   completion paths (`Ok`, `PermissionDenied`, `Err`), checks `(app_id, scope)` identity for
//!   stale selections, and clears `selected_app` / `selected_perms` on uninstall so `render_all`
//!   cleanly auto-selects the next app and triggers permission reload.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakPermissions, SystemOpsError, launch_flatpak_app, probe_flatpak_apps,
    reset_flatpak_overrides, scan_desktop_apps, uninstall_flatpak_app,
};

use super::super::helpers::{FlatpakSandboxState, format_flatpak_scope_label};
use crate::domains::{
    BadgeKind, DesktopAppIndex, app_icon_widget, confirm_destructive, configure_ellipsize,
    make_pill_button, set_badge_state, set_pointer,
};

pub(super) struct HeaderWidgets {
    pub(super) card: gtk4::Box,
    pub(super) ovr_badge: gtk4::Label,
    pub(super) reset_btn: gtk4::Button,
    pub(super) uninstall_btn: gtk4::Button,
}

pub(super) fn build_app_header_card(
    state: &FlatpakSandboxState,
    app_info: &FlatpakAppInfo,
    perms_opt: Option<&FlatpakPermissions>,
    loc: UiLocale,
) -> HeaderWidgets {
    let head_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    head_card.add_css_class("nd-inset");

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(
        Some(app_info.app_id.as_str()),
        "application-x-executable-symbolic",
        28,
    );
    top_row.append(&icon_w);

    let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    meta_col.add_css_class("nd-user-content");
    meta_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(&app_info.name));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 34);

    let mut detail_parts = vec![app_info.app_id.clone()];
    if !app_info.version.is_empty() {
        detail_parts.push(app_info.version.clone());
    }
    if !app_info.origin.is_empty() {
        detail_parts.push(app_info.origin.clone());
    }
    if !app_info.size.is_empty() {
        detail_parts.push(app_info.size.clone());
    }
    let sub_lbl = gtk4::Label::new(Some(&detail_parts.join(" · ")));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.add_css_class("nd-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sub_lbl, 48);

    meta_col.append(&title_lbl);
    meta_col.append(&sub_lbl);
    top_row.append(&meta_col);

    let ovr_badge = gtk4::Label::new(None);
    match perms_opt {
        Some(p) if p.has_user_overrides => {
            set_badge_state(
                &ovr_badge,
                BadgeKind::Warn,
                tr(loc, "已覆写", "Overridden"),
            );
        }
        Some(_) => {
            set_badge_state(
                &ovr_badge,
                BadgeKind::Ok,
                tr(loc, "默认权限", "Default"),
            );
        }
        None => {
            set_badge_state(
                &ovr_badge,
                BadgeKind::Neutral,
                tr(loc, "读取中…", "Loading..."),
            );
        }
    }
    ovr_badge.set_valign(gtk4::Align::Center);
    top_row.append(&ovr_badge);
    head_card.append(&top_row);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let launch_btn = gtk4::Button::with_label(tr(loc, "启动", "Launch"));
    launch_btn.add_css_class("nd-action-primary");
    set_pointer(&launch_btn);

    let reset_btn = make_pill_button(tr(loc, "重置权限", "Reset Overrides"), false);
    let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
    uninstall_btn.add_css_class("nd-action-danger");
    set_pointer(&uninstall_btn);

    let ro = state.runtime.read_only_mode;
    let busy_now = state.busy_flag.get();
    if ro {
        for b in [&launch_btn, &reset_btn, &uninstall_btn] {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
    } else {
        launch_btn.set_sensitive(!busy_now);
        reset_btn.set_sensitive(
            !busy_now && perms_opt.is_some_and(|p| p.has_user_overrides),
        );
        uninstall_btn.set_sensitive(!busy_now);
    }

    wire_launch_button(&launch_btn, state, app_info, loc);
    wire_reset_button(&reset_btn, state, app_info, loc);
    wire_uninstall_button(&uninstall_btn, state, app_info, loc);

    btn_row.append(&launch_btn);
    btn_row.append(&reset_btn);
    btn_row.append(&uninstall_btn);
    head_card.append(&btn_row);

    HeaderWidgets {
        card: head_card,
        ovr_badge,
        reset_btn,
        uninstall_btn,
    }
}

fn wire_launch_button(
    launch_btn: &gtk4::Button,
    state: &FlatpakSandboxState,
    app_info: &FlatpakAppInfo,
    loc: UiLocale,
) {
    let rt_l = state.runtime.clone();
    let coord_l = state.coord.clone();
    let busy_l = Rc::clone(&state.busy_flag);
    let app_id = app_info.app_id.clone();
    let app_name = app_info.name.clone();
    launch_btn.connect_clicked(move |btn| {
        if rt_l.read_only_mode || busy_l.get() {
            return;
        }
        btn.set_sensitive(false);
        let btn_done = btn.downgrade();
        let rt_done = rt_l.clone();
        let busy_done = Rc::clone(&busy_l);
        let coord_done = coord_l.clone();
        let id_bg = app_id.clone();
        let name_done = app_name.clone();
        coord_l.spawn_scoped(
            &rt_l,
            async move {
                tokio::task::spawn_blocking(move || launch_flatpak_app(&id_bg))
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
            },
            move |res| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(!rt_done.read_only_mode && !busy_done.get());
                }
                match res {
                    Ok(_) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("已启动 Flatpak 应用：{name_done}"),
                            UiLocale::EnUs => format!("Launched {name_done}"),
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("启动失败：{err}"),
                            UiLocale::EnUs => format!("Launch failed: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}

fn wire_reset_button(
    reset_btn: &gtk4::Button,
    state: &FlatpakSandboxState,
    app_info: &FlatpakAppInfo,
    loc: UiLocale,
) {
    let rt_r = state.runtime.clone();
    let coord_r = state.coord.clone();
    let app_id = app_info.app_id.clone();
    let app_name = app_info.name.clone();
    let app_scope = app_info.scope;
    let rep_r = Rc::clone(&state.report_state);
    let busy_r = Rc::clone(&state.busy_flag);
    let sel_r = Rc::clone(&state.selected_app);
    let load_slot = Rc::downgrade(&state.load_permissions_fn);
    let render_slot = Rc::downgrade(&state.render_all_fn);
    let ref_w = state.refresh_btn_weak.clone();
    let upd_w = state.update_all_weak.clone();
    reset_btn.connect_clicked(move |btn| {
        if rt_r.read_only_mode || busy_r.get() {
            return;
        }
        let heading = match loc {
            UiLocale::ZhCn => format!("重置 {app_name} 的沙盒权限覆写？"),
            UiLocale::EnUs => format!("Reset sandbox overrides for {app_name}?"),
        };
        let body = match loc {
            UiLocale::ZhCn => {
                format!("将清除 {app_id} 的全部用户级沙盒覆写并恢复应用默认权限。")
            }
            UiLocale::EnUs => {
                format!("Clears all user sandbox overrides for {app_id} and restores defaults.")
            }
        };
        let rt_go = rt_r.clone();
        let coord_go = coord_r.clone();
        let id_go = app_id.clone();
        let name_go = app_name.clone();
        let rep_go = Rc::clone(&rep_r);
        let busy_go = Rc::clone(&busy_r);
        let sel_go = Rc::clone(&sel_r);
        let load_go = load_slot.clone();
        let render_go = render_slot.clone();
        let ref_go = ref_w.clone();
        let upd_go = upd_w.clone();
        confirm_destructive(
            Some(btn),
            &heading,
            &body,
            tr(loc, "重置权限", "Reset Overrides"),
            move || {
                if busy_go.replace(true) {
                    return;
                }
                if let Some(b) = ref_go.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(b) = upd_go.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(slot) = render_go.upgrade()
                    && let Some(ref rf) = *slot.borrow()
                {
                    rf();
                }
                let id_bg = id_go.clone();
                let id_done = id_go.clone();
                let rep_done = Rc::clone(&rep_go);
                let busy_done = Rc::clone(&busy_go);
                let sel_done = Rc::clone(&sel_go);
                let coord_done = coord_go.clone();
                let load_done = load_go.clone();
                let render_done = render_go.clone();
                let ref_done = ref_go.clone();
                let upd_done = upd_go.clone();
                coord_go.spawn_scoped(
                    &rt_go,
                    async move { reset_flatpak_overrides(&id_bg).await },
                    move |res| {
                        busy_done.set(false);
                        if let Some(b) = ref_done.upgrade() {
                            b.set_sensitive(true);
                        }
                        if let Some(b) = upd_done.upgrade() {
                            let rep = rep_done.borrow();
                            b.set_sensitive(
                                !rt_go.read_only_mode && rep.flatpak_installed && !rep.apps.is_empty(),
                            );
                        }
                        let still_selected = sel_done
                            .borrow()
                            .as_ref()
                            .is_some_and(|(id, sc)| id == &id_done && *sc == app_scope);
                        match res {
                            Ok(()) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已重置 {name_go} 的用户沙盒权限")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Reset sandbox overrides for {name_go}")
                                    }
                                };
                                coord_done.toast(&msg);
                                if still_selected
                                    && let Some(slot) = load_done.upgrade()
                                    && let Some(ref load_fn) = *slot.borrow()
                                {
                                    load_fn(id_done);
                                }
                                if let Some(slot) = render_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf();
                                }
                            }
                            Err(err) => {
                                if let Some(slot) = render_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf();
                                }
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("重置权限失败：{err}"),
                                    UiLocale::EnUs => format!("Reset failed: {err}"),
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

fn wire_uninstall_button(
    uninstall_btn: &gtk4::Button,
    state: &FlatpakSandboxState,
    app_info: &FlatpakAppInfo,
    loc: UiLocale,
) {
    let rt_u = state.runtime.clone();
    let coord_u = state.coord.clone();
    let shared_u = state.shared.clone();
    let hooks_u = state.hooks.clone();
    let app_id = app_info.app_id.clone();
    let app_name = app_info.name.clone();
    let scope = app_info.scope;
    let busy_u = Rc::clone(&state.busy_flag);
    let rep_u = Rc::clone(&state.report_state);
    let sel_u = Rc::clone(&state.selected_app);
    let perms_u = Rc::clone(&state.selected_perms);
    let render_slot = Rc::downgrade(&state.render_all_fn);
    let ref_w = state.refresh_btn_weak.clone();
    let upd_w = state.update_all_weak.clone();
    uninstall_btn.connect_clicked(move |btn| {
        if rt_u.read_only_mode || busy_u.get() {
            return;
        }
        let scope_lbl = format_flatpak_scope_label(scope, loc);
        let heading = match loc {
            UiLocale::ZhCn => format!("卸载 Flatpak 应用 {app_name}？"),
            UiLocale::EnUs => format!("Uninstall Flatpak app {app_name}?"),
        };
        let body = match loc {
            UiLocale::ZhCn => {
                format!("将从{scope_lbl}范围卸载 {app_name} ({app_id})。")
            }
            UiLocale::EnUs => {
                format!("Uninstalls {app_name} ({app_id}) from {scope_lbl} scope.")
            }
        };
        let rt_go = rt_u.clone();
        let coord_go = coord_u.clone();
        let shared_go = shared_u.clone();
        let hooks_go = hooks_u.clone();
        let id_go = app_id.clone();
        let name_go = app_name.clone();
        let busy_go = Rc::clone(&busy_u);
        let rep_go = Rc::clone(&rep_u);
        let sel_go = Rc::clone(&sel_u);
        let perms_go = Rc::clone(&perms_u);
        let render_go = render_slot.clone();
        let ref_go = ref_w.clone();
        let upd_go = upd_w.clone();

        confirm_destructive(
            Some(btn),
            &heading,
            &body,
            tr(loc, "确认卸载", "Uninstall"),
            move || {
                if busy_go.replace(true) {
                    return;
                }
                if let Some(b) = ref_go.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(b) = upd_go.upgrade() {
                    b.set_sensitive(false);
                }
                if let Some(slot) = render_go.upgrade()
                    && let Some(ref rf) = *slot.borrow()
                {
                    rf();
                }
                let id_bg = id_go.clone();
                let rt_done = rt_go.clone();
                let busy_done = Rc::clone(&busy_go);
                let coord_done = coord_go.clone();
                let shared_done = shared_go.clone();
                let hooks_done = hooks_go.clone();
                let rep_done = Rc::clone(&rep_go);
                let sel_done = Rc::clone(&sel_go);
                let perms_done = Rc::clone(&perms_go);
                let render_done = render_go.clone();
                let ref_done = ref_go.clone();
                let upd_done = upd_go.clone();

                coord_go.spawn_scoped(
                    &rt_go,
                    async move {
                        uninstall_flatpak_app(&id_bg, scope).await?;
                        let (new_rep, apps_res) = tokio::join!(
                            probe_flatpak_apps(),
                            tokio::task::spawn_blocking(scan_desktop_apps),
                        );
                        Ok::<_, SystemOpsError>((new_rep, apps_res.unwrap_or_default()))
                    },
                    move |res| {
                        busy_done.set(false);
                        if let Some(b) = ref_done.upgrade() {
                            b.set_sensitive(true);
                        }
                        match res {
                            Ok((new_rep, desktop_apps)) => {
                                let can_update = !rt_done.read_only_mode
                                    && new_rep.flatpak_installed
                                    && !new_rep.apps.is_empty();
                                *rep_done.borrow_mut() = new_rep;
                                // Clear selection so `render_all` auto-selects the first remaining
                                // app AND fires `load_permissions` instead of sticking on Loading.
                                *sel_done.borrow_mut() = None;
                                *perms_done.borrow_mut() = None;

                                if let Some(b) = upd_done.upgrade() {
                                    b.set_sensitive(can_update);
                                }

                                let new_idx = DesktopAppIndex::from_apps(&desktop_apps);
                                *shared_done.desktop_apps.borrow_mut() = desktop_apps;
                                *shared_done.app_index.borrow_mut() = new_idx;
                                hooks_done.trigger_browser();

                                let msg = match loc {
                                    UiLocale::ZhCn => format!("已卸载 Flatpak 应用：{name_go}"),
                                    UiLocale::EnUs => format!("Uninstalled {name_go}"),
                                };
                                coord_done.toast(&msg);
                                if let Some(slot) = render_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf();
                                }
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => {
                                if let Some(b) = upd_done.upgrade() {
                                    let rep = rep_done.borrow();
                                    b.set_sensitive(
                                        !rt_done.read_only_mode
                                            && rep.flatpak_installed
                                            && !rep.apps.is_empty(),
                                    );
                                }
                                if let Some(slot) = render_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf();
                                }
                                coord_done.toast(tr(
                                    loc,
                                    "已取消卸载授权，应用状态未变更。",
                                    "Authorization cancelled; Flatpak app unchanged.",
                                ));
                            }
                            Err(err) => {
                                if let Some(b) = upd_done.upgrade() {
                                    let rep = rep_done.borrow();
                                    b.set_sensitive(
                                        !rt_done.read_only_mode
                                            && rep.flatpak_installed
                                            && !rep.apps.is_empty(),
                                    );
                                }
                                if let Some(slot) = render_done.upgrade()
                                    && let Some(ref rf) = *slot.borrow()
                                {
                                    rf();
                                }
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("卸载失败：{err}"),
                                    UiLocale::EnUs => format!("Uninstall failed: {err}"),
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
