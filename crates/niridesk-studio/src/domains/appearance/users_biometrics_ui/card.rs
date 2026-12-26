//! Card assembly and async snapshot refresh for `"appearance-users-bio-locale"`.
//!
//! - **What this file owns**: [`build_users_biometrics_card`], composing `users_section`,
//!   `fprintd_section`, and `locale_section`, driving the background `tokio::join!` probe, and
//!   clearing the refresh callback on `card.connect_destroy`.
//! - **Explicitly does NOT own**: Individual row widgets, confirmation dialogs, or pure text
//!   formatting (`formatters.rs`).
//! - **Safety & degradation boundaries**: `do_refresh` captures only `glib::WeakRef` widget
//!   handles and `WeakRefreshSlot`, so no strong reference cycle can form even before destroy.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    FprintdPosture, ManagedUserAccount, SystemLocaleConsole, list_regular_users_and_groups,
    probe_fprintd_posture, read_system_locale_vconsole,
};

use crate::domains::{DomainCoordinator, build_list, build_section_card, make_pill_button};
use crate::runtime::StudioRuntime;

use super::fprintd_section::{PamRowCtx, populate_fprintd_section};
use super::locale_section::build_locale_section;
use super::users_section::{UsersRenderCtx, populate_users_list};
use super::{RefreshSlot, trigger_refresh};

struct UsersBioSnapshot {
    users: Vec<ManagedUserAccount>,
    fprintd: FprintdPosture,
    locale_console: SystemLocaleConsole,
}

fn current_username() -> String {
    niridesk_sys::fs_safe::current_username_trusted()
        .unwrap_or_else(|_| std::env::var("USER").unwrap_or_default())
}

/// Build Domain 1 card `"appearance-users-bio-locale"`.
pub(in crate::domains::appearance) fn build_users_biometrics_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "多用户权限、指纹 PAM 与系统语言",
            "Accounts, Biometric PAM & System Locale",
        ),
        Some(tr(
            loc,
            "管理本机普通账户桌面用户组、fprintd 指纹认证服务以及 locale.conf 与 vconsole.conf。",
            "Manage local account desktop groups, fprintd biometric PAM services, and /etc/locale.conf & /etc/vconsole.conf.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh_btn);

    let users_list = build_list();
    let fp_summary = gtk4::Label::new(Some(tr(
        loc,
        "正在检测指纹设备…",
        "Probing fingerprint reader…",
    )));
    fp_summary.add_css_class("nd-caption");
    fp_summary.set_xalign(0.0);
    fp_summary.set_wrap(true);
    let fp_list = build_list();

    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let locale_ui = build_locale_section(runtime, coord, loc, Rc::downgrade(&refresh_slot));

    body.append(&users_list);
    body.append(&fp_summary);
    body.append(&fp_list);
    body.append(&locale_ui.disclosure);

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ul_w = users_list.downgrade();
        let fps_w = fp_summary.downgrade();
        let fpl_w = fp_list.downgrade();
        let le_w = locale_ui.lang_entry.downgrade();
        let ke_w = locale_ui.keymap_entry.downgrade();
        let fe_w = locale_ui.font_entry.downgrade();
        let rf_w = Rc::downgrade(&refresh_slot);
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let ul_d = ul_w.clone();
            let fps_d = fps_w.clone();
            let fpl_d = fpl_w.clone();
            let le_d = le_w.clone();
            let ke_d = ke_w.clone();
            let fe_d = fe_w.clone();
            let rf_d = rf_w.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    // Keep `getpwuid_r` off Tokio async worker threads.
                    let user = tokio::task::spawn_blocking(current_username)
                        .await
                        .unwrap_or_default();
                    let (base, fp) = tokio::join!(
                        tokio::task::spawn_blocking(|| {
                            (
                                list_regular_users_and_groups(),
                                read_system_locale_vconsole(),
                            )
                        }),
                        probe_fprintd_posture(&user),
                    );
                    let (users, locale_console) = base.unwrap_or_default();
                    UsersBioSnapshot {
                        users,
                        fprintd: fp,
                        locale_console,
                    }
                },
                move |snap| {
                    let (Some(ul), Some(fps), Some(fpl), Some(le), Some(ke), Some(fe)) = (
                        ul_d.upgrade(),
                        fps_d.upgrade(),
                        fpl_d.upgrade(),
                        le_d.upgrade(),
                        ke_d.upgrade(),
                        fe_d.upgrade(),
                    ) else {
                        return;
                    };
                    populate_users_list(
                        &ul,
                        &snap.users,
                        UsersRenderCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            read_only: ro,
                            refresh: &rf_d,
                        },
                    );
                    populate_fprintd_section(
                        &fps,
                        &fpl,
                        &snap.fprintd,
                        ro,
                        PamRowCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            refresh: &rf_d,
                        },
                    );
                    le.set_text(&snap.locale_console.lang);
                    ke.set_text(&snap.locale_console.keymap);
                    fe.set_text(&snap.locale_console.console_font);
                },
            );
        })
    };

    *refresh_slot.borrow_mut() = Some(Rc::clone(&do_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let rf_w = Rc::downgrade(&refresh_slot);
        refresh_btn.connect_clicked(move |_| trigger_refresh(&rf_w));
    }

    do_refresh();
    card
}
