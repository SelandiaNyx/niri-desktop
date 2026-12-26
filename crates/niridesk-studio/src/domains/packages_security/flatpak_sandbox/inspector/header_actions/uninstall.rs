//! `Uninstall` button wiring, re-probe/index synchronization, and recovery paths for
//! the Flatpak sandbox inspector header.
//!
//! - **What this file owns**: `wire_uninstall_button` and pure localized dialog/toast copy
//!   formatters (`format_uninstall_dialog_copy`, `format_uninstall_result_toast`).
//! - **Explicitly does NOT touch**: Header layout (`card.rs`) or launch/reset actions
//!   (`launch_and_reset.rs`).
//! - **Fault-isolation & lifecycle invariants**: Clears `selected_app` and `selected_perms` on
//!   uninstall so `render_all` auto-selects the next remaining app and triggers permission reload;
//!   restores `Refresh` and `Update All` sensitivity across `Ok`, `PermissionDenied`, and `Err`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakScope, SystemOpsError, probe_flatpak_apps, scan_desktop_apps,
    uninstall_flatpak_app,
};

use super::action_helpers::{can_update_all, set_button_sensitive, sync_update_all_button};
use crate::domains::packages_security::flatpak_sandbox::helpers::{
    FlatpakSandboxState, MAX_FLATPAK_ERROR_CHARS, MAX_FLATPAK_LABEL_CHARS,
    format_flatpak_scope_label, sanitize_flatpak_single_line, trigger_render_slot,
};
use crate::domains::{DesktopAppIndex, confirm_destructive};

/// Format `(heading, body)` copy for the destructive `Uninstall` confirmation dialog.
pub(super) fn format_uninstall_dialog_copy(
    app_name: &str,
    app_id: &str,
    scope: FlatpakScope,
    loc: UiLocale,
) -> (String, String) {
    let scope_lbl = format_flatpak_scope_label(scope, loc);
    let safe_name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
    let safe_id = sanitize_flatpak_single_line(app_id, MAX_FLATPAK_LABEL_CHARS);
    let heading = match loc {
        UiLocale::ZhCn => format!("卸载 Flatpak 应用 {safe_name}？"),
        UiLocale::EnUs => format!("Uninstall Flatpak app {safe_name}?"),
    };
    let body = match loc {
        UiLocale::ZhCn => format!("将从{scope_lbl}范围卸载 {safe_name} ({safe_id})。"),
        UiLocale::EnUs => format!("Uninstalls {safe_name} ({safe_id}) from {scope_lbl} scope."),
    };
    (heading, body)
}

/// Format the completion toast message for Flatpak uninstall outcomes.
pub(super) fn format_uninstall_result_toast(
    app_name: &str,
    err: Option<&SystemOpsError>,
    loc: UiLocale,
) -> String {
    match err {
        None => {
            let safe_name = sanitize_flatpak_single_line(app_name, MAX_FLATPAK_LABEL_CHARS);
            match loc {
                UiLocale::ZhCn => format!("已卸载 Flatpak 应用：{safe_name}"),
                UiLocale::EnUs => format!("Uninstalled {safe_name}"),
            }
        }
        Some(SystemOpsError::PermissionDenied(_)) => tr(
            loc,
            "已取消卸载授权，应用状态未变更。",
            "Authorization cancelled; Flatpak app unchanged.",
        )
        .to_string(),
        Some(err) => {
            let err_txt = sanitize_flatpak_single_line(&err.to_string(), MAX_FLATPAK_ERROR_CHARS);
            match loc {
                UiLocale::ZhCn => format!("卸载失败：{err_txt}"),
                UiLocale::EnUs => format!("Uninstall failed: {err_txt}"),
            }
        }
    }
}

pub(super) fn wire_uninstall_button(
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
    let render_slot = state.render_all_fn.clone();
    let ref_w = state.refresh_btn_weak.clone();
    let upd_w = state.update_all_weak.clone();
    uninstall_btn.connect_clicked(move |btn| {
        if rt_u.read_only_mode || busy_u.get() {
            return;
        }
        let (heading, body) = format_uninstall_dialog_copy(&app_name, &app_id, scope, loc);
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
                set_button_sensitive(&ref_go, false);
                set_button_sensitive(&upd_go, false);
                trigger_render_slot(&render_go);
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
                        set_button_sensitive(&ref_done, true);
                        match res {
                            Ok((new_rep, desktop_apps)) => {
                                let can_update = can_update_all(rt_done.read_only_mode, &new_rep);
                                *rep_done.borrow_mut() = new_rep;
                                // Clear selection so `render_all` auto-selects the first remaining
                                // app AND fires `load_permissions` instead of sticking on Loading.
                                *sel_done.borrow_mut() = None;
                                *perms_done.borrow_mut() = None;

                                set_button_sensitive(&upd_done, can_update);

                                let new_idx = DesktopAppIndex::from_apps(&desktop_apps);
                                *shared_done.desktop_apps.borrow_mut() = desktop_apps;
                                *shared_done.app_index.borrow_mut() = new_idx;
                                hooks_done.trigger_browser();

                                let msg = format_uninstall_result_toast(&name_go, None, loc);
                                coord_done.toast(&msg);
                                trigger_render_slot(&render_done);
                            }
                            Err(err) => {
                                sync_update_all_button(
                                    &upd_done,
                                    rt_done.read_only_mode,
                                    &rep_done.borrow(),
                                );
                                trigger_render_slot(&render_done);
                                let msg = format_uninstall_result_toast(&name_go, Some(&err), loc);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            },
        );
    });
}
