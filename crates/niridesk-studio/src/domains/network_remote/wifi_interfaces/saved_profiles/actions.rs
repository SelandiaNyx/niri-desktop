//! Async NetworkManager action handlers for individual rows in Card `"net-profiles"`.
//!
//! - **Owns**: Wiring autoconnect toggle switches, connect/disconnect buttons (with destructive
//!   confirmation when disconnecting an active profile), and guarded profile deletion buttons.
//! - **Does NOT own**: Card lifecycle (`mod.rs`), row widget layout (`row.rs`), or pure string
//!   sanitization (`format.rs`).
//! - **Safety & fault-isolation boundaries**: Re-checks `read_only_mode` on every handler entry,
//!   captures only `glib::WeakRef` widget handles inside async/confirmation closures (zero strong
//!   widget cycles or stale-widget panics), passes raw `raw_uuid` strictly to NetworkManager D-Bus
//!   APIs, renders only sanitized `display_name` and sanitized backend errors, and rolls back the
//!   autoconnect switch state on D-Bus failure.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    delete_nm_saved_connection, set_nm_connection_active, set_nm_connection_autoconnect,
};

use super::super::super::NetSyncHooks;
use super::format::{
    ProfileActionErrorKind, format_autoconnect_toast, format_delete_heading, format_delete_toast,
    format_disconnect_heading, format_profile_error, format_toggle_toast,
};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

/// Strip Unicode Word Joiner (`U+2060`) so text already passed through
/// `format::sanitize_profile_display_text` satisfies the canonical 17-char Bidi/BOM/ZWSP filter.
fn strip_word_joiner(raw: &str) -> String {
    raw.replace('\u{2060}', "")
}

/// Strip `U+2060` from a formatted profile display name, falling back to the localized
/// placeholder when nothing visible remains.
fn sanitize_display_name(raw_display_name: &str, loc: UiLocale) -> String {
    let clean = strip_word_joiner(raw_display_name);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        tr(loc, "未命名配置", "Unnamed Profile").to_string()
    } else if trimmed.len() == clean.len() {
        clean
    } else {
        trimmed.to_string()
    }
}

/// Shared context cloned into each row's async action handlers.
#[derive(Clone)]
pub(super) struct ProfileActionContext {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) sync_hooks: NetSyncHooks,
    pub(super) refresh_profiles: Weak<dyn Fn()>,
    /// Raw NetworkManager connection UUID — passed verbatim to D-Bus mutators.
    pub(super) raw_uuid: String,
    /// Whitespace-first bounded Bidi-sanitized display name for headings and toasts.
    pub(super) display_name: String,
    pub(super) loc: UiLocale,
}

/// Wire the autoconnect `gtk4::Switch` with guarded rollback on D-Bus failure.
pub(super) fn wire_autoconnect_switch(ac_sw: &gtk4::Switch, ctx: &ProfileActionContext) {
    let syncing_ac = Rc::new(Cell::new(false));
    let ctx_ac = ctx.clone();

    ac_sw.connect_state_set(move |sw, want| {
        if syncing_ac.get() {
            return glib::Propagation::Proceed;
        }
        if ctx_ac.runtime.read_only_mode {
            return glib::Propagation::Stop;
        }
        sw.set_sensitive(false);

        let sw_done_w = sw.downgrade();
        let sync_done = Rc::clone(&syncing_ac);
        let coord_done = ctx_ac.coord.clone();
        let hooks_done = ctx_ac.sync_hooks.clone();
        let ref_done = ctx_ac.refresh_profiles.clone();
        let uuid_run = ctx_ac.raw_uuid.clone();
        let loc = ctx_ac.loc;
        let name_disp = sanitize_display_name(&ctx_ac.display_name, loc);

        ctx_ac.coord.spawn_scoped(
            &ctx_ac.runtime,
            async move { set_nm_connection_autoconnect(&uuid_run, want).await },
            move |res| {
                let sw_opt = sw_done_w.upgrade();
                if let Some(ref sw_done) = sw_opt {
                    sw_done.set_sensitive(true);
                }
                match res {
                    Ok(()) => {
                        if let Some(ref sw_done) = sw_opt {
                            sync_done.set(true);
                            sw_done.set_active(want);
                            sw_done.set_state(want);
                            sync_done.set(false);
                        }
                        coord_done.toast(&format_autoconnect_toast(&name_disp, want, loc));
                        if let Some(rf) = ref_done.upgrade() {
                            rf();
                        }
                        hooks_done.trigger_vpn();
                    }
                    Err(err) => {
                        if let Some(ref sw_done) = sw_opt {
                            sync_done.set(true);
                            sw_done.set_active(!want);
                            sw_done.set_state(!want);
                            sync_done.set(false);
                        }
                        coord_done.toast(&format_profile_error(
                            &strip_word_joiner(&err.to_string()),
                            ProfileActionErrorKind::Autoconnect,
                            loc,
                        ));
                    }
                }
            },
        );
        glib::Propagation::Stop
    });
}

/// Wire the Connect / Disconnect button (confirming before disconnecting an active profile).
pub(super) fn wire_toggle_button(
    toggle_btn: &gtk4::Button,
    want_up: bool,
    ctx: &ProfileActionContext,
) {
    let ctx_tg = ctx.clone();

    toggle_btn.connect_clicked(move |btn| {
        if ctx_tg.runtime.read_only_mode {
            return;
        }
        let btn_run_w = btn.downgrade();
        let ctx_run = ctx_tg.clone();
        let do_toggle = move || {
            if ctx_run.runtime.read_only_mode {
                return;
            }
            if let Some(btn_run) = btn_run_w.upgrade() {
                btn_run.set_sensitive(false);
            }
            let btn_done_w = btn_run_w.clone();
            let coord_done = ctx_run.coord.clone();
            let hooks_done = ctx_run.sync_hooks.clone();
            let ref_done = ctx_run.refresh_profiles.clone();
            let uuid_run = ctx_run.raw_uuid.clone();
            let loc = ctx_run.loc;
            let name_toast = sanitize_display_name(&ctx_run.display_name, loc);

            ctx_run.coord.spawn_scoped(
                &ctx_run.runtime,
                async move { set_nm_connection_active(&uuid_run, want_up).await },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(()) => {
                            coord_done.toast(&format_toggle_toast(&name_toast, want_up, loc));
                            if let Some(rf) = ref_done.upgrade() {
                                rf();
                            }
                            hooks_done.trigger_interfaces();
                            hooks_done.trigger_vpn();
                        }
                        Err(err) => {
                            coord_done.toast(&format_profile_error(
                                &strip_word_joiner(&err.to_string()),
                                ProfileActionErrorKind::Toggle,
                                loc,
                            ));
                        }
                    }
                },
            );
        };
        if want_up {
            do_toggle();
        } else {
            let loc = ctx_tg.loc;
            let safe_heading_name = sanitize_display_name(&ctx_tg.display_name, loc);
            let heading = format_disconnect_heading(&safe_heading_name, loc);
            confirm_destructive(
                Some(btn),
                &heading,
                tr(
                    loc,
                    "断开活跃连接可能导致 SSH 会话、下载或远程访问中断。是否继续？",
                    "Disconnecting an active profile may interrupt SSH sessions, downloads, or remote access. Continue?",
                ),
                tr(loc, "断开连接", "Disconnect"),
                do_toggle,
            );
        }
    });
}

/// Wire the guarded Delete button with destructive confirmation.
pub(super) fn wire_delete_button(del_btn: &gtk4::Button, ctx: &ProfileActionContext) {
    let ctx_del = ctx.clone();

    del_btn.connect_clicked(move |btn| {
        if ctx_del.runtime.read_only_mode {
            return;
        }
        let loc = ctx_del.loc;
        let safe_heading_name = sanitize_display_name(&ctx_del.display_name, loc);
        let heading = format_delete_heading(&safe_heading_name, loc);
        let body = tr(
            loc,
            "删除后将移除该配置的连接参数与已保存密钥，若需恢复须重新配对或配置。是否继续？",
            "Deleting removes this saved profile and its stored credentials. Continue?",
        );
        let accept = tr(loc, "确认删除", "Delete Profile");
        let btn_run_w = btn.downgrade();
        let ctx_bg = ctx_del.clone();

        confirm_destructive(Some(btn), &heading, body, accept, move || {
            if ctx_bg.runtime.read_only_mode {
                return;
            }
            if let Some(btn_run) = btn_run_w.upgrade() {
                btn_run.set_sensitive(false);
            }
            let btn_done_w = btn_run_w.clone();
            let coord_done = ctx_bg.coord.clone();
            let hooks_done = ctx_bg.sync_hooks.clone();
            let ref_done = ctx_bg.refresh_profiles.clone();
            let uuid_run = ctx_bg.raw_uuid.clone();
            let name_disp = sanitize_display_name(&ctx_bg.display_name, loc);

            ctx_bg.coord.spawn_scoped(
                &ctx_bg.runtime,
                async move { delete_nm_saved_connection(&uuid_run).await },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(()) => {
                            coord_done.toast(&format_delete_toast(&name_disp, loc));
                            if let Some(rf) = ref_done.upgrade() {
                                rf();
                            }
                            hooks_done.trigger_vpn();
                        }
                        Err(err) => {
                            coord_done.toast(&format_profile_error(
                                &strip_word_joiner(&err.to_string()),
                                ProfileActionErrorKind::Delete,
                                loc,
                            ));
                        }
                    }
                },
            );
        });
    });
}
