//! Raw user overrides expander and 10 Flatseal-style sandbox permission switches for
//! `"pkg-flatpak-sandbox"`.
//!
//! - **Fault-isolation & lifecycle invariants**: Uses `glib::WeakRef` across switch groups,
//!   override badge, action buttons, and raw override label; guards programmatic state resets
//!   with `sw_guard`; verifies `(app_id, scope)` identity before mutating UI on async completion.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakPermission, FlatpakPermissions, probe_flatpak_permissions,
    set_flatpak_permission,
};

use super::super::helpers::{
    FlatpakSandboxState, MAX_FLATPAK_ERROR_CHARS, flatpak_permission_meta, permission_value,
    sanitize_flatpak_overrides_display, sanitize_flatpak_single_line,
};
use crate::domains::{BadgeKind, safe_icon, set_badge_state, set_pointer};

pub(super) fn build_raw_overrides_expander(
    perms_opt: Option<&FlatpakPermissions>,
    loc: UiLocale,
) -> (gtk4::Expander, gtk4::Label) {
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
    if let Some(perms) = perms_opt {
        let clean_overrides = sanitize_flatpak_overrides_display(&perms.raw_overrides);
        if clean_overrides.is_empty() {
            raw_lbl.set_text(tr(
                loc,
                "当前无用户级覆写条目。",
                "No user override entries.",
            ));
        } else {
            raw_lbl.add_css_class("nd-user-content");
            raw_lbl.set_text(&clean_overrides);
        }
    }
    let raw_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    raw_wrap.add_css_class("nd-inset");
    raw_wrap.append(&raw_lbl);
    raw_exp.set_child(Some(&raw_wrap));
    raw_exp.add_css_class("nd-disclosure");
    (raw_exp, raw_lbl)
}

// Single internal call site (`inspector::mod`); passes 8 distinct state/app/widget handles to build the permission toggle grid.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_permissions_grid(
    state: &FlatpakSandboxState,
    app_info: &FlatpakAppInfo,
    perms: &FlatpakPermissions,
    ovr_badge: &gtk4::Label,
    reset_btn: &gtk4::Button,
    uninstall_btn: &gtk4::Button,
    raw_lbl: &gtk4::Label,
    loc: UiLocale,
) -> gtk4::Grid {
    let perm_grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let busy_now = state.busy_flag.get();
    let sw_group: Rc<RefCell<Vec<glib::WeakRef<gtk4::Switch>>>> = Rc::new(RefCell::new(Vec::new()));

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

        let active_val = permission_value(perms, perm);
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
        if state.runtime.read_only_mode || busy_now {
            sw.set_sensitive(false);
            if state.runtime.read_only_mode {
                sw.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            }
        }

        let sw_guard = Rc::new(Cell::new(false));
        let rt_s = state.runtime.clone();
        let coord_s = state.coord.clone();
        let app_id_s = app_info.app_id.clone();
        let app_scope_s = app_info.scope;
        let sel_s = Rc::clone(&state.selected_app);
        let perms_s = Rc::clone(&state.selected_perms);
        let rep_s = Rc::clone(&state.report_state);
        let busy_s = Rc::clone(&state.busy_flag);
        let sw_grp_s = Rc::clone(&sw_group);
        let ovr_badge_s = ovr_badge.downgrade();
        let reset_btn_s = reset_btn.downgrade();
        let uninstall_btn_s = uninstall_btn.downgrade();
        let ref_btn_s = state.refresh_btn_weak.clone();
        let upd_btn_s = state.update_all_weak.clone();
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
            let scope_check = app_scope_s;
            let sw_done = widget.downgrade();
            let guard_done = Rc::clone(&sw_guard);
            let sel_done = Rc::clone(&sel_s);
            let perms_done = Rc::clone(&perms_s);
            let rep_done = Rc::clone(&rep_s);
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
                        let rep = rep_done.borrow();
                        b.set_sensitive(
                            !rt_done.read_only_mode && rep.flatpak_installed && !rep.apps.is_empty(),
                        );
                    }
                    let still_selected = sel_done
                        .borrow()
                        .as_ref()
                        .is_some_and(|(id, sc)| id == &id_check && *sc == scope_check);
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
                                reset_w.set_sensitive(can_edit && updated.has_user_overrides);
                            }
                            if let Some(raw_w) = raw_done.upgrade() {
                                let clean_overrides =
                                    sanitize_flatpak_overrides_display(&updated.raw_overrides);
                                if clean_overrides.is_empty() {
                                    raw_w.remove_css_class("nd-user-content");
                                    raw_w.set_text(tr(
                                        loc,
                                        "当前无用户级覆写条目。",
                                        "No user override entries.",
                                    ));
                                } else {
                                    raw_w.add_css_class("nd-user-content");
                                    raw_w.set_text(&clean_overrides);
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
                            let err_txt = sanitize_flatpak_single_line(
                                &err.to_string(),
                                MAX_FLATPAK_ERROR_CHARS,
                            );
                            let msg = match loc {
                                UiLocale::ZhCn => format!("修改沙盒权限失败：{err_txt}"),
                                UiLocale::EnUs => format!("Failed updating permission: {err_txt}"),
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

    perm_grid
}
