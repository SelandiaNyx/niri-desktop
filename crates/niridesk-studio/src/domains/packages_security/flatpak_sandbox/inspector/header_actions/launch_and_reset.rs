//! `Launch` and `Reset Overrides` button wiring for the Flatpak sandbox inspector header.
//!
//! - **What this file owns**: `wire_launch_button`, `wire_reset_button`, and pure localized
//!   dialog/toast formatters for both actions.
//! - **Explicitly does NOT touch**: Header layout (`card.rs`) or uninstall/index sync
//!   (`uninstall.rs`).
//! - **Fault-isolation & lifecycle invariants**: Downgrades `launch_btn` via `glib::WeakRef`,
//!   uses `Weak` slots for `load_permissions_fn` / `render_all_fn`, restores toolbar button
//!   sensitivity on both `Ok` and `Err`, and verifies `(app_id, scope)` before reloading perms.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, SystemOpsError, launch_flatpak_app, reset_flatpak_overrides,
};

use super::action_helpers::{is_same_selected_app, set_button_sensitive, sync_update_all_button};
use crate::domains::confirm_destructive;
use crate::domains::packages_security::flatpak_sandbox::helpers::{
    FlatpakSandboxState, MAX_FLATPAK_ERROR_CHARS, MAX_FLATPAK_LABEL_CHARS,
    sanitize_flatpak_single_line, trigger_render_slot,
};

/// Format the completion toast message for launching a Flatpak app.
pub(super) fn format_launch_result_toast(
    app_name: &str,
    err: Option<&SystemOpsError>,
    loc: UiLocale,
) -> String {
    match (err, loc) {
        (None, UiLocale::ZhCn) => {
            let name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
            format!("已启动 Flatpak 应用：{name}")
        }
        (None, UiLocale::EnUs) => {
            let name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
            format!("Launched {name}")
        }
        (Some(err), UiLocale::ZhCn) => {
            let err_txt = sanitize_flatpak_single_line(&err.to_string(), MAX_FLATPAK_ERROR_CHARS);
            format!("启动失败：{err_txt}")
        }
        (Some(err), UiLocale::EnUs) => {
            let err_txt = sanitize_flatpak_single_line(&err.to_string(), MAX_FLATPAK_ERROR_CHARS);
            format!("Launch failed: {err_txt}")
        }
    }
}

/// Format `(heading, body)` copy for the destructive `Reset Overrides` confirmation dialog.
pub(super) fn format_reset_dialog_copy(
    app_name: &str,
    app_id: &str,
    loc: UiLocale,
) -> (String, String) {
    let safe_name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
    let safe_id = sanitize_flatpak_single_line(app_id, MAX_FLATPAK_LABEL_CHARS);
    let heading = match loc {
        UiLocale::ZhCn => format!("重置 {safe_name} 的沙盒权限覆写？"),
        UiLocale::EnUs => format!("Reset sandbox overrides for {safe_name}?"),
    };
    let body = match loc {
        UiLocale::ZhCn => format!("将清除 {safe_id} 的全部用户级沙盒覆写并恢复应用默认权限。"),
        UiLocale::EnUs => {
            format!("Clears all user sandbox overrides for {safe_id} and restores defaults.")
        }
    };
    (heading, body)
}

/// Format the completion toast message for resetting Flatpak user sandbox overrides.
pub(super) fn format_reset_result_toast(
    app_name: &str,
    err: Option<&SystemOpsError>,
    loc: UiLocale,
) -> String {
    match (err, loc) {
        (None, UiLocale::ZhCn) => {
            let name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
            format!("已重置 {name} 的用户沙盒权限")
        }
        (None, UiLocale::EnUs) => {
            let name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
            format!("Reset sandbox overrides for {name}")
        }
        (Some(err), UiLocale::ZhCn) => {
            let err_txt = sanitize_flatpak_single_line(&err.to_string(), MAX_FLATPAK_ERROR_CHARS);
            format!("重置权限失败：{err_txt}")
        }
        (Some(err), UiLocale::EnUs) => {
            let err_txt = sanitize_flatpak_single_line(&err.to_string(), MAX_FLATPAK_ERROR_CHARS);
            format!("Reset failed: {err_txt}")
        }
    }
}

pub(super) fn wire_launch_button(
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
                let msg = format_launch_result_toast(&name_done, res.as_ref().err(), loc);
                coord_done.toast(&msg);
            },
        );
    });
}

pub(super) fn wire_reset_button(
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
    let load_slot = state.load_permissions_fn.clone();
    let render_slot = state.render_all_fn.clone();
    let ref_w = state.refresh_btn_weak.clone();
    let upd_w = state.update_all_weak.clone();
    reset_btn.connect_clicked(move |btn| {
        if rt_r.read_only_mode || busy_r.get() {
            return;
        }
        let (heading, body) = format_reset_dialog_copy(&app_name, &app_id, loc);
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
                set_button_sensitive(&ref_go, false);
                set_button_sensitive(&upd_go, false);
                trigger_render_slot(&render_go);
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
                        set_button_sensitive(&ref_done, true);
                        sync_update_all_button(&upd_done, rt_go.read_only_mode, &rep_done.borrow());
                        let still_selected = is_same_selected_app(
                            sel_done.borrow().as_ref(),
                            &id_done,
                            app_scope,
                        );
                        match res {
                            Ok(()) => {
                                let msg = format_reset_result_toast(&name_go, None, loc);
                                coord_done.toast(&msg);
                                if still_selected
                                    && let Some(load_fn) = load_done
                                        .upgrade()
                                        .and_then(|slot| slot.borrow().as_ref().map(Rc::clone))
                                {
                                    load_fn(id_done);
                                }
                                trigger_render_slot(&render_done);
                            }
                            Err(err) => {
                                trigger_render_slot(&render_done);
                                let msg = format_reset_result_toast(&name_go, Some(&err), loc);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            },
        );
    });
}
