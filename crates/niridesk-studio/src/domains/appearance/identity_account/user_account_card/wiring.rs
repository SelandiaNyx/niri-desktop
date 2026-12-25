//! Async probing and Polkit `chsh` confirmation wiring for Card `"appearance-user-account"`.
//!
//! - **Owns**: `spawn_initial_refresh` and `wire_shell_apply_action`.
//! - **Does NOT own**: Widget construction (`layout.rs`), `UserAccountInfo` projection (`apply.rs`),
//!   or greeter wallpaper sync wiring (`greeter_wallpaper.rs`).
//! - **Fault-isolation & safety boundaries**: Every closure across `connect_clicked`,
//!   `confirm_destructive`, and `spawn_scoped` holds `glib::WeakRef` handles so destroyed cards
//!   cannot leak or panic. Enforces `runtime.read_only_mode`, requires explicit destructive
//!   confirmation before invoking Polkit `chsh`, and formats all shell/error feedback via
//!   `sanitize`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    SystemOpsError, UserAccountInfo, probe_user_account_info, set_user_login_shell_via_polkit,
};

use super::UserAccountState;
use super::sanitize::{
    format_shell_changed_msg, format_shell_confirm_body, format_shell_failed_msg,
};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

/// Kick off the initial background `probe_user_account_info` call scoped to the card lifetime.
pub(super) fn spawn_initial_refresh(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    apply_account_info: &Rc<dyn Fn(&UserAccountInfo)>,
) {
    let applier = Rc::clone(apply_account_info);
    coord.spawn_scoped(runtime, probe_user_account_info(), move |info| {
        applier(&info);
    });
}

/// Wire the "Apply Login Shell" button through `confirm_destructive` and Polkit `chsh`.
pub(super) fn wire_shell_apply_action(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &Rc<UserAccountState>,
    shell_dropdown: &gtk4::DropDown,
    apply_shell_btn: &gtk4::Button,
    status_lbl: &gtk4::Label,
    apply_account_info: &Rc<dyn Fn(&UserAccountInfo)>,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let state_ref = Rc::clone(state);
    let dd_w = shell_dropdown.downgrade();
    let btn_w = apply_shell_btn.downgrade();
    let st_w = status_lbl.downgrade();
    let applier = Rc::clone(apply_account_info);

    apply_shell_btn.connect_clicked(move |_| {
        if rt.read_only_mode {
            return;
        }
        let (Some(dd), Some(btn)) = (dd_w.upgrade(), btn_w.upgrade()) else {
            return;
        };
        let username = state_ref.account_username.borrow().clone();
        let shell_path = state_ref
            .available_shell_paths
            .borrow()
            .get(dd.selected() as usize)
            .cloned();
        let Some(target_shell) = shell_path else {
            return;
        };
        if username.trim().is_empty() {
            return;
        }

        let loc = state_ref.loc;
        let heading = tr(loc, "确认更改默认登录终端", "Confirm Login Shell Change");
        let body = format_shell_confirm_body(&username, &target_shell, loc);
        let accept = tr(loc, "更改登录终端", "Change Shell");

        let btn_cf_w = btn_w.clone();
        let st_cf_w = st_w.clone();
        let rt_cf = rt.clone();
        let coord_cf = coord_c.clone();
        let applier_cf = Rc::clone(&applier);
        let username_cf = username;
        let target_cf = target_shell;

        confirm_destructive(Some(&btn), heading, &body, accept, move || {
            if rt_cf.read_only_mode {
                return;
            }
            let (Some(btn_c), Some(st_c)) = (btn_cf_w.upgrade(), st_cf_w.upgrade()) else {
                return;
            };
            btn_c.set_sensitive(false);
            st_c.remove_css_class("error");
            st_c.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并更改默认登录终端…",
                "Requesting Polkit authentication to update login shell...",
            ));

            let btn_done_w = btn_cf_w.clone();
            let st_done_w = st_cf_w.clone();
            let rt_done = rt_cf.clone();
            let coord_done = coord_cf.clone();
            let applier_done = Rc::clone(&applier_cf);
            let shell_disp = target_cf.clone();

            coord_cf.spawn_scoped(
                &rt_cf,
                async move {
                    let res = set_user_login_shell_via_polkit(&username_cf, &target_cf)
                        .await
                        .map_err(|e| {
                            (
                                matches!(e, SystemOpsError::PermissionDenied(_)),
                                e.to_string(),
                            )
                        });
                    let info = probe_user_account_info().await;
                    (res, info)
                },
                move |(res, info)| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                    }
                    applier_done(&info);
                    let Some(st_done) = st_done_w.upgrade() else {
                        return;
                    };
                    match res {
                        Ok(()) => {
                            st_done.remove_css_class("error");
                            let msg = format_shell_changed_msg(&shell_disp, loc);
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，登录终端保持不变。",
                                "Polkit authorization cancelled; login shell unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = format_shell_failed_msg(&err, loc);
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    });
}
