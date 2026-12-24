//! Flatseal-style selected-app sandbox permission inspector for `"pkg-flatpak-sandbox"`.
//!
//! - **What this file owns**: Builds the right-hand inspector pane showing the selected app's
//!   metadata header, `Launch` / `Reset Overrides` / `Uninstall` actions, raw override expander,
//!   and 10 live sandbox permission `Switch` controls wired via `coord.spawn_scoped`.
//! - **Explicitly does NOT touch**: Never renders the left application list (`app_list.rs`) or
//!   card shell chrome (`card_build.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `WeakRef` across switch groups and action
//!   buttons; guards programmatic switch resets with `sw_guard` and honors `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakPermission, SystemOpsError, launch_flatpak_app, probe_flatpak_apps,
    probe_flatpak_permissions, reset_flatpak_overrides, scan_desktop_apps, set_flatpak_permission,
    uninstall_flatpak_app,
};

use crate::domains::{
    BadgeKind, DesktopAppIndex, app_icon_widget, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, safe_icon, set_badge_state, set_pointer,
};

use super::helpers::{
    FlatpakSandboxState, flatpak_permission_meta, format_flatpak_scope_label, permission_value,
};

pub(super) fn build_render_inspector(state: &FlatpakSandboxState, loc: UiLocale) -> Rc<dyn Fn()> {
    let rt_c = state.runtime.clone();
    let coord_c = state.coord.clone();
    let shared_c = state.shared.clone();
    let hooks_c = state.hooks.clone();
    let rep_ref = Rc::clone(&state.report_state);
    let sel_ref = Rc::clone(&state.selected_app);
    let perms_ref = Rc::clone(&state.selected_perms);
    let busy_ref = Rc::clone(&state.busy_flag);
    let insp_slot = Rc::clone(&state.inspector_host);
    let load_perms_weak = Rc::downgrade(&state.load_permissions_fn);
    let render_all_weak = Rc::downgrade(&state.render_all_fn);
    let ref_btn_w = state.refresh_btn_weak.clone();
    let upd_btn_w = state.update_all_weak.clone();

    Rc::new(move || {
        let Some(insp_box) = insp_slot.borrow().clone() else {
            return;
        };
        clear_box_children(&insp_box);

        let sel_opt = sel_ref.borrow().clone();
        let Some((sel_id, sel_scope)) = sel_opt else {
            let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            empty_box.add_css_class("nd-inset");
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "请从左侧列表选择一款 Flatpak 应用以查看并调整其沙盒权限。",
                "Select a Flatpak app from the list to inspect and toggle its sandbox permissions.",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            empty_lbl.set_wrap(true);
            empty_lbl.set_xalign(0.0);
            empty_box.append(&empty_lbl);
            insp_box.append(&empty_box);
            return;
        };

        let app_info_opt = rep_ref
            .borrow()
            .apps
            .iter()
            .find(|a| a.app_id == sel_id && a.scope == sel_scope)
            .cloned();
        let Some(app_info) = app_info_opt else {
            return;
        };

        // Selected app summary header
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

        let perms_opt = perms_ref
            .borrow()
            .as_ref()
            .filter(|p| p.app_id == app_info.app_id)
            .cloned();

        let ovr_badge = gtk4::Label::new(None);
        match &perms_opt {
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

        // Action row: Launch, Reset Overrides, Uninstall
        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let launch_btn = gtk4::Button::with_label(tr(loc, "启动", "Launch"));
        launch_btn.add_css_class("nd-action-primary");
        set_pointer(&launch_btn);

        let reset_btn = make_pill_button(tr(loc, "重置权限", "Reset Overrides"), false);
        let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
        uninstall_btn.add_css_class("nd-action-danger");
        set_pointer(&uninstall_btn);

        let ro = rt_c.read_only_mode;
        let busy_now = busy_ref.get();
        if ro {
            for b in [&launch_btn, &reset_btn, &uninstall_btn] {
                b.set_sensitive(false);
                b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            }
        } else {
            launch_btn.set_sensitive(!busy_now);
            reset_btn.set_sensitive(
                !busy_now && perms_opt.as_ref().is_some_and(|p| p.has_user_overrides),
            );
            uninstall_btn.set_sensitive(!busy_now);
        }

        {
            let rt_l = rt_c.clone();
            let coord_l = coord_c.clone();
            let app_id = app_info.app_id.clone();
            let app_name = app_info.name.clone();
            launch_btn.connect_clicked(move |btn| {
                if rt_l.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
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
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(_) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已启动 Flatpak 应用：{name_done}")
                                    }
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

        {
            let rt_r = rt_c.clone();
            let coord_r = coord_c.clone();
            let app_id = app_info.app_id.clone();
            let app_name = app_info.name.clone();
            let busy_r = Rc::clone(&busy_ref);
            let sel_r = Rc::clone(&sel_ref);
            let load_slot = load_perms_weak.clone();
            let render_slot = render_all_weak.clone();
            let ref_w = ref_btn_w.clone();
            let upd_w = upd_btn_w.clone();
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
                                    b.set_sensitive(!rt_go.read_only_mode);
                                }
                                let still_selected = sel_done
                                    .borrow()
                                    .as_ref()
                                    .is_some_and(|(id, _)| id == &id_done);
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

        {
            let rt_u = rt_c.clone();
            let coord_u = coord_c.clone();
            let shared_u = shared_c.clone();
            let hooks_u = hooks_c.clone();
            let app_id = app_info.app_id.clone();
            let app_name = app_info.name.clone();
            let scope = app_info.scope;
            let busy_u = Rc::clone(&busy_ref);
            let rep_u = Rc::clone(&rep_ref);
            let sel_u = Rc::clone(&sel_ref);
            let perms_u = Rc::clone(&perms_ref);
            let render_slot = render_all_weak.clone();
            let ref_w = ref_btn_w.clone();
            let upd_w = upd_btn_w.clone();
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
                        let busy_done = Rc::clone(&busy_go);
                        let coord_done = coord_go.clone();
                        let shared_done = shared_go.clone();
                        let hooks_done = hooks_go.clone();
                        let rep_done = Rc::clone(&rep_go);
                        let sel_done = Rc::clone(&sel_go);
                        let perms_done = Rc::clone(&perms_go);
                        let render_done = render_go.clone();
                        let ref_done = ref_go.clone();

                        coord_go.spawn_scoped(
                            &rt_go,
                            async move {
                                uninstall_flatpak_app(&id_bg, scope).await?;
                                let (new_rep, apps_res) = tokio::join!(
                                    probe_flatpak_apps(),
                                    tokio::task::spawn_blocking(scan_desktop_apps),
                                );
                                Ok::<_, SystemOpsError>((
                                    new_rep,
                                    apps_res.unwrap_or_default(),
                                ))
                            },
                            move |res| {
                                busy_done.set(false);
                                if let Some(b) = ref_done.upgrade() {
                                    b.set_sensitive(true);
                                }
                                match res {
                                    Ok((new_rep, desktop_apps)) => {
                                        let next_sel = new_rep
                                            .apps
                                            .first()
                                            .map(|a| (a.app_id.clone(), a.scope));
                                        *rep_done.borrow_mut() = new_rep;
                                        *sel_done.borrow_mut() = next_sel;
                                        *perms_done.borrow_mut() = None;

                                        let new_idx = DesktopAppIndex::from_apps(&desktop_apps);
                                        *shared_done.desktop_apps.borrow_mut() = desktop_apps;
                                        *shared_done.app_index.borrow_mut() = new_idx;
                                        hooks_done.trigger_browser();

                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("已卸载 Flatpak 应用：{name_go}")
                                            }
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

        btn_row.append(&launch_btn);
        btn_row.append(&reset_btn);
        btn_row.append(&uninstall_btn);
        head_card.append(&btn_row);
        insp_box.append(&head_card);

        let raw_exp = gtk4::Expander::builder()
            .label(tr(loc, "查看原始用户覆写", "Raw User Overrides"))
            .expanded(false)
            .build();
        let raw_lbl = gtk4::Label::new(None);
        raw_lbl.add_css_class("nd-caption");
        raw_lbl.set_halign(gtk4::Align::Start);
        raw_lbl.set_selectable(true);
        raw_lbl.set_wrap(true);
        raw_lbl.set_xalign(0.0);
        if let Some(ref perms) = perms_opt {
            if perms.raw_overrides.is_empty() {
                raw_lbl.set_text(tr(
                    loc,
                    "当前无用户级覆写条目。",
                    "No user override entries.",
                ));
            } else {
                raw_lbl.add_css_class("nd-user-content");
                raw_lbl.set_text(&perms.raw_overrides);
            }
        }
        let raw_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        raw_wrap.add_css_class("nd-inset");
        raw_wrap.append(&raw_lbl);
        raw_exp.set_child(Some(&raw_wrap));
        raw_exp.add_css_class("nd-disclosure");

        // 10 visual Flatseal-style sandbox switches
        if let Some(perms) = perms_opt {
            let perm_grid = gtk4::Grid::builder()
                .column_spacing(8)
                .row_spacing(8)
                .column_homogeneous(true)
                .hexpand(true)
                .build();

            let sw_group: Rc<RefCell<Vec<glib::WeakRef<gtk4::Switch>>>> =
                Rc::new(RefCell::new(Vec::new()));

            for (idx, perm) in FlatpakPermission::ALL.into_iter().enumerate() {
                let (icon_name, title, desc) = flatpak_permission_meta(perm, loc);
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-tile");

                let ic = safe_icon(Some(icon_name), "security-high-symbolic");
                ic.set_pixel_size(18);
                ic.set_valign(gtk4::Align::Center);
                row.append(&ic);

                let txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                txt_col.set_hexpand(true);
                let t_lbl = gtk4::Label::new(Some(title));
                t_lbl.add_css_class("nd-row-title");
                t_lbl.set_halign(gtk4::Align::Start);
                let d_lbl = gtk4::Label::new(Some(desc));
                d_lbl.add_css_class("nd-caption");
                d_lbl.set_halign(gtk4::Align::Start);
                d_lbl.set_wrap(true);
                d_lbl.set_xalign(0.0);
                txt_col.append(&t_lbl);
                txt_col.append(&d_lbl);
                row.append(&txt_col);

                let active_val = permission_value(&perms, perm);
                let sw = gtk4::Switch::builder()
                    .active(active_val)
                    .state(active_val)
                    .valign(gtk4::Align::Center)
                    .build();
                sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                    t_lbl.upcast_ref(),
                ])]);
                set_pointer(&sw);
                sw_group.borrow_mut().push(sw.downgrade());
                if rt_c.read_only_mode || busy_now {
                    sw.set_sensitive(false);
                    if rt_c.read_only_mode {
                        sw.set_tooltip_text(Some(tr(
                            loc,
                            "只读预览模式",
                            "Read-only preview",
                        )));
                    }
                }

                let sw_guard = Rc::new(Cell::new(false));
                let rt_s = rt_c.clone();
                let coord_s = coord_c.clone();
                let app_id_s = app_info.app_id.clone();
                let sel_s = Rc::clone(&sel_ref);
                let perms_s = Rc::clone(&perms_ref);
                let busy_s = Rc::clone(&busy_ref);
                let sw_grp_s = Rc::clone(&sw_group);
                let ovr_badge_s = ovr_badge.downgrade();
                let reset_btn_s = reset_btn.downgrade();
                let uninstall_btn_s = uninstall_btn.downgrade();
                let ref_btn_s = ref_btn_w.clone();
                let upd_btn_s = upd_btn_w.clone();
                let raw_lbl_s = raw_lbl.downgrade();
                sw.connect_state_set(move |widget, want| {
                    if sw_guard.get() {
                        return glib::Propagation::Proceed;
                    }
                    if rt_s.read_only_mode || busy_s.replace(true) {
                        return glib::Propagation::Stop;
                    }
                    for w_ref in sw_grp_s.borrow().iter() {
                        if let Some(s) = w_ref.upgrade() {
                            s.set_sensitive(false);
                        }
                    }
                    if let Some(b) = reset_btn_s.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = uninstall_btn_s.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = ref_btn_s.upgrade() {
                        b.set_sensitive(false);
                    }
                    if let Some(b) = upd_btn_s.upgrade() {
                        b.set_sensitive(false);
                    }
                    let id_bg = app_id_s.clone();
                    let id_check = app_id_s.clone();
                    let sw_done = widget.downgrade();
                    let guard_done = Rc::clone(&sw_guard);
                    let sel_done = Rc::clone(&sel_s);
                    let perms_done = Rc::clone(&perms_s);
                    let busy_done = Rc::clone(&busy_s);
                    let sw_grp_done = Rc::clone(&sw_grp_s);
                    let ovr_done = ovr_badge_s.clone();
                    let reset_done = reset_btn_s.clone();
                    let uninstall_done = uninstall_btn_s.clone();
                    let ref_done = ref_btn_s.clone();
                    let upd_done = upd_btn_s.clone();
                    let raw_done = raw_lbl_s.clone();
                    let coord_done = coord_s.clone();
                    let rt_done = rt_s.clone();

                    coord_s.spawn_scoped(
                        &rt_s,
                        async move {
                            set_flatpak_permission(&id_bg, perm, want).await?;
                            probe_flatpak_permissions(&id_bg).await
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(b) = ref_done.upgrade() {
                                b.set_sensitive(true);
                            }
                            if let Some(b) = upd_done.upgrade() {
                                b.set_sensitive(!rt_done.read_only_mode);
                            }
                            let still_selected = sel_done
                                .borrow()
                                .as_ref()
                                .is_some_and(|(id, _)| id == &id_check);
                            if !still_selected {
                                return;
                            }
                            let can_edit = !rt_done.read_only_mode && !busy_done.get();
                            for w_ref in sw_grp_done.borrow().iter() {
                                if let Some(s) = w_ref.upgrade() {
                                    s.set_sensitive(can_edit);
                                }
                            }
                            if let Some(b) = uninstall_done.upgrade() {
                                b.set_sensitive(can_edit);
                            }
                            match res {
                                Ok(updated) => {
                                    let actual = permission_value(&updated, perm);
                                    if let Some(sw_w) = sw_done.upgrade() {
                                        guard_done.set(true);
                                        sw_w.set_active(actual);
                                        sw_w.set_state(actual);
                                        guard_done.set(false);
                                    }

                                    if let Some(ovr_w) = ovr_done.upgrade() {
                                        if updated.has_user_overrides {
                                            set_badge_state(
                                                &ovr_w,
                                                BadgeKind::Warn,
                                                tr(loc, "已覆写", "Overridden"),
                                            );
                                        } else {
                                            set_badge_state(
                                                &ovr_w,
                                                BadgeKind::Ok,
                                                tr(loc, "默认权限", "Default"),
                                            );
                                        }
                                    }
                                    if let Some(reset_w) = reset_done.upgrade() {
                                        reset_w.set_sensitive(
                                            can_edit && updated.has_user_overrides,
                                        );
                                    }
                                    if let Some(raw_w) = raw_done.upgrade() {
                                        if updated.raw_overrides.is_empty() {
                                            raw_w.remove_css_class("nd-user-content");
                                            raw_w.set_text(tr(
                                                loc,
                                                "当前无用户级覆写条目。",
                                                "No user override entries.",
                                            ));
                                        } else {
                                            raw_w.add_css_class("nd-user-content");
                                            raw_w.set_text(&updated.raw_overrides);
                                        }
                                    }
                                    *perms_done.borrow_mut() = Some(updated);

                                    let msg = match (actual, loc) {
                                        (true, UiLocale::ZhCn) => format!("已允许：{title}"),
                                        (false, UiLocale::ZhCn) => format!("已禁止：{title}"),
                                        (true, UiLocale::EnUs) => format!("Allowed: {title}"),
                                        (false, UiLocale::EnUs) => format!("Denied: {title}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(err) => {
                                    if let Some(sw_w) = sw_done.upgrade() {
                                        guard_done.set(true);
                                        sw_w.set_active(!want);
                                        sw_w.set_state(!want);
                                        guard_done.set(false);
                                    }
                                    if let Some(reset_w) = reset_done.upgrade() {
                                        reset_w.set_sensitive(
                                            can_edit
                                                && perms_done
                                                    .borrow()
                                                    .as_ref()
                                                    .is_some_and(|p| p.has_user_overrides),
                                        );
                                    }
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("修改沙盒权限失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed updating permission: {err}")
                                        }
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                    glib::Propagation::Stop
                });

                row.append(&sw);
                perm_grid.attach(&row, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
            }
            insp_box.append(&perm_grid);
            insp_box.append(&raw_exp);
        }
    })
}
