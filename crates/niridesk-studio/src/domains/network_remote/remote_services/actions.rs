//! Interactive action buttons for `network_remote::remote_services` (`"net-remote"`).
//!
//! - **Owns**: Polkit-guarded `sshd`/`tailscaled` enable/disable button, Repo Search install jump
//!   button, and user `xdg-desktop-portal.service` restart button.
//! - **Does NOT own**: Row layout (`rows.rs`), copy/sanitization (`copy.rs`), or initial card
//!   assembly/probe orchestration (`mod.rs`).
//! - **Safety & lifecycle boundaries**: Every mutating button disables itself and early-returns
//!   in `read_only_mode`; privileged daemon toggles always pass through `confirm_destructive`;
//!   GTK widgets captured by confirmation and async callbacks use `WeakRef` (`downgrade()`), and
//!   all backend errors are Bidi-sanitized before display in toasts.

use gtk4::glib::object::ObjectExt;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    RemoteServiceKind, SystemOpsError, control_remote_service_via_polkit, restart_xdg_portal_user,
};

use crate::domains::{DomainCoordinator, confirm_destructive, set_pointer};
use crate::runtime::StudioRuntime;

use super::copy::{
    format_portal_restart_error, format_remote_toggle_error, remote_service_confirm_copy,
    remote_service_toggled_toast, remote_service_tooltip,
};
use super::probe_remote_panel_state;
use super::rows::populate_remote_cards;

/// Build the Polkit-authenticated Enable/Disable button for `sshd` or `tailscaled`.
pub(super) fn build_remote_service_action_button(
    service: RemoteServiceKind,
    active: bool,
    container: &gtk4::Box,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) -> gtk4::Button {
    let want_enable = !active;
    let btn = gtk4::Button::with_label(if active {
        tr(locale, "停用服务", "Disable")
    } else {
        tr(locale, "启用服务", "Enable")
    });
    if active {
        btn.add_css_class("nd-action-danger");
    } else {
        btn.add_css_class("nd-pill-btn");
    }
    btn.set_valign(gtk4::Align::Center);
    btn.set_sensitive(!rt.read_only_mode);
    if rt.read_only_mode {
        btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        btn.set_tooltip_text(Some(remote_service_tooltip(service, want_enable, locale)));
    }
    set_pointer(&btn);

    let box_weak = container.downgrade();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    btn.connect_clicked(move |clicked| {
        if rt_c.read_only_mode {
            return;
        }
        let (heading, body, accept) = remote_service_confirm_copy(service, want_enable, locale);

        let btn_weak = clicked.downgrade();
        let box_weak = box_weak.clone();
        let rt_run = rt_c.clone();
        let coord_run = coord_c.clone();

        confirm_destructive(Some(clicked), heading, body, accept, move || {
            if let Some(btn_run) = btn_weak.upgrade() {
                btn_run.set_sensitive(false);
            }
            let rt_done = rt_run.clone();
            let coord_done = coord_run.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move {
                    control_remote_service_via_polkit(service, want_enable).await?;
                    Ok::<_, SystemOpsError>(probe_remote_panel_state().await)
                },
                move |res| {
                    if let Some(btn_done) = btn_weak.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok((rep, sshd_inst, portal_ok)) => {
                            if let Some(box_done) = box_weak.upgrade() {
                                populate_remote_cards(
                                    &box_done,
                                    &rep,
                                    Some(sshd_inst),
                                    Some(portal_ok),
                                    &rt_done,
                                    &coord_done,
                                    locale,
                                );
                            }
                            coord_done.toast(remote_service_toggled_toast(
                                service,
                                want_enable,
                                locale,
                            ));
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            coord_done.toast(tr(
                                locale,
                                "已取消 Polkit 授权，远程服务状态未变更。",
                                "Polkit authentication cancelled; service state unchanged.",
                            ));
                        }
                        Err(err) => {
                            coord_done.toast(&format_remote_toggle_error(&err, locale));
                        }
                    }
                },
            );
        });
    });

    btn
}

/// Build the deep-jump button opening Package Repo Search when a remote daemon is not installed.
pub(super) fn build_install_jump_button(
    coord: &DomainCoordinator,
    tooltip: &str,
    locale: UiLocale,
) -> gtk4::Button {
    let btn = gtk4::Button::with_label(tr(locale, "前往安装", "Find Package"));
    btn.add_css_class("nd-pill-btn");
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    set_pointer(&btn);
    let coord_jump = coord.clone();
    btn.connect_clicked(move |_| {
        coord_jump.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
    });
    btn
}

/// Build the button that restarts user-level `xdg-desktop-portal.service` to recover screen sharing.
pub(super) fn build_portal_restart_button(
    container: &gtk4::Box,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) -> gtk4::Button {
    let portal_btn = gtk4::Button::with_label(tr(locale, "重启门户", "Restart Portal"));
    portal_btn.add_css_class("nd-pill-btn");
    portal_btn.set_valign(gtk4::Align::Center);
    portal_btn.set_sensitive(!rt.read_only_mode);
    if rt.read_only_mode {
        portal_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        portal_btn.set_tooltip_text(Some(tr(
            locale,
            "重启用户态 xdg-desktop-portal.service 以恢复屏幕共享",
            "Restart user xdg-desktop-portal.service to recover screen sharing",
        )));
    }
    set_pointer(&portal_btn);

    let box_weak = container.downgrade();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    portal_btn.connect_clicked(move |btn| {
        if rt_c.read_only_mode {
            return;
        }
        btn.set_sensitive(false);
        let btn_weak = btn.downgrade();
        let box_weak = box_weak.clone();
        let rt_done = rt_c.clone();
        let coord_done = coord_c.clone();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                restart_xdg_portal_user().await?;
                Ok::<_, SystemOpsError>(probe_remote_panel_state().await)
            },
            move |res| {
                if let Some(btn_done) = btn_weak.upgrade() {
                    btn_done.set_sensitive(true);
                }
                match res {
                    Ok((rep, sshd_inst, portal_ok)) => {
                        if let Some(box_done) = box_weak.upgrade() {
                            populate_remote_cards(
                                &box_done,
                                &rep,
                                Some(sshd_inst),
                                Some(portal_ok),
                                &rt_done,
                                &coord_done,
                                locale,
                            );
                        }
                        coord_done.toast(tr(
                            locale,
                            "桌面共享门户已重启。",
                            "Desktop sharing portal restarted.",
                        ));
                    }
                    Err(err) => {
                        coord_done.toast(&format_portal_restart_error(&err, locale));
                    }
                }
            },
        );
    });

    portal_btn
}
