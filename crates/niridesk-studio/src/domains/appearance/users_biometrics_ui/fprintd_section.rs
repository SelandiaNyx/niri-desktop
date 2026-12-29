//! `fprintd` biometric reader summary and PAM switch rows for `users_biometrics_ui`.
//!
//! - **What this file owns**: Bilingual `fprintd` summary and PAM toast formatters, updating the
//!   status summary label, and building idempotent PAM switch rows for `niridesk-lock`, `greetd`,
//!   and `polkit-1`.
//! - **Explicitly does NOT own**: Account group toggles (`users_section.rs`), locale/vconsole
//!   editing (`locale_section.rs`), or Polkit PAM file rewriting (`niridesk-sys`).
//! - **Safety & degradation boundaries**: Switches are disabled when read-only or when
//!   `pam_fprintd.so` is not installed. Signal handlers capture `glib::WeakRef` for the switch
//!   and `WeakRefreshSlot` for refreshes to guarantee zero reference cycles, and revert UI state
//!   under a re-entrancy guard when an async Polkit call fails.

use std::cell::Cell;
use std::fmt::Display;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{FprintdPosture, configure_fprintd_pam_via_polkit};
use niridesk_sys::passkey::FingerprintStatus as Reader;

use crate::domains::{DomainCoordinator, build_list_row, clear_box_children, set_pointer};
use crate::runtime::StudioRuntime;

use super::sanitize::{MAX_SERVICE_CHARS, format_error_toast, sanitize_field_or_fallback};
use super::{WeakRefreshSlot, trigger_refresh};

pub(super) fn format_fprintd_summary(loc: UiLocale, fp: &FprintdPosture) -> String {
    let pam = if fp.pam_module_installed {
        tr(loc, "已安装", "installed")
    } else {
        tr(loc, "未安装", "missing")
    };
    let status = match fp.fingerprint {
        Reader::Count(count) => match loc {
            UiLocale::ZhCn => format!("默认设备已录入 {count} 枚指纹"),
            UiLocale::EnUs => {
                let noun = if count == 1 { "finger" } else { "fingers" };
                format!("Default reader has {count} enrolled {noun}")
            }
        },
        Reader::NoReader => tr(
            loc,
            "未检测到默认指纹设备",
            "No default fingerprint reader detected",
        )
        .into(),
        Reader::Stopped => tr(
            loc,
            "指纹服务未运行，未查询录入信息",
            "Fingerprint service stopped. Enrollment not checked",
        )
        .into(),
        Reader::Running => tr(
            loc,
            "指纹服务运行中，未查询录入信息",
            "Fingerprint service running. Enrollment not checked",
        )
        .into(),
        Reader::Unknown => tr(loc, "无法核实指纹状态", "Fingerprint status unknown").into(),
    };
    match loc {
        UiLocale::ZhCn => format!("{status}。认证模块{pam}"),
        UiLocale::EnUs => format!("{status}. Authentication module {pam}"),
    }
}

pub(super) fn format_pam_updated_toast(loc: UiLocale, service: &str) -> String {
    let safe_service = sanitize_field_or_fallback(service, MAX_SERVICE_CHARS);
    match loc {
        UiLocale::ZhCn => format!("已更新 {safe_service} 的 fprintd PAM 配置。"),
        UiLocale::EnUs => format!("Updated fprintd PAM setting for {safe_service}."),
    }
}

pub(super) fn format_pam_failed_toast(loc: UiLocale, err: &dyn Display) -> String {
    format_error_toast(loc, "更新 PAM 失败", "Failed updating PAM", err)
}

#[derive(Clone, Copy)]
pub(super) struct PamRowCtx<'a> {
    pub(super) runtime: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) loc: UiLocale,
    pub(super) refresh: &'a WeakRefreshSlot,
}

pub(super) fn populate_fprintd_section(
    summary: &gtk4::Label,
    list: &gtk4::Box,
    fp: &FprintdPosture,
    read_only: bool,
    ctx: PamRowCtx<'_>,
) {
    clear_box_children(list);
    summary.set_text(&format_fprintd_summary(ctx.loc, fp));

    let disabled = read_only || !fp.pam_module_installed;
    list.append(&make_pam_switch_row(
        tr(ctx.loc, "锁屏指纹认证", "Lockscreen Fingerprint"),
        "niridesk-lock",
        fp.lock_pam_enabled,
        disabled,
        ctx,
    ));
    list.append(&make_pam_switch_row(
        tr(ctx.loc, "登录界面指纹认证", "Greeter Fingerprint"),
        "greetd",
        fp.greetd_pam_enabled,
        disabled,
        ctx,
    ));
    list.append(&make_pam_switch_row(
        tr(ctx.loc, "Polkit 提权指纹认证", "Polkit Fingerprint"),
        "polkit-1",
        fp.polkit_pam_enabled,
        disabled,
        ctx,
    ));
}

fn make_pam_switch_row(
    title: &str,
    service: &'static str,
    enabled: bool,
    read_only: bool,
    ctx: PamRowCtx<'_>,
) -> gtk4::Widget {
    let PamRowCtx {
        runtime,
        coord,
        loc,
        refresh,
    } = ctx;
    let row = build_list_row(Some("fingerprint-symbolic"), title, Some(service), false);
    if let Some(sub) = &row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let sw = gtk4::Switch::builder()
        .active(enabled)
        .sensitive(!read_only)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&sw);
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        row.title.upcast_ref()
    ])]);

    let guard = Rc::new(Cell::new(false));
    let rt = runtime.clone();
    let cd = coord.clone();
    let rf = refresh.clone();
    let g_cb = Rc::clone(&guard);
    sw.connect_state_set(move |sw_ref, desired| {
        if g_cb.get() {
            return glib::Propagation::Proceed;
        }
        let sw_w = sw_ref.downgrade();
        let g_done = Rc::clone(&g_cb);
        let cd_in = cd.clone();
        let rf_in = rf.clone();
        let orig = !desired;
        cd.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || {
                    configure_fprintd_pam_via_polkit(service, desired)
                })
                .await
            },
            move |join_res| match join_res {
                Ok(Ok(())) => {
                    cd_in.toast(&format_pam_updated_toast(loc, service));
                    trigger_refresh(&rf_in);
                }
                Ok(Err(e)) => {
                    if let Some(sw_c) = sw_w.upgrade() {
                        g_done.set(true);
                        sw_c.set_active(orig);
                        g_done.set(false);
                    }
                    cd_in.toast(&format_pam_failed_toast(loc, &e));
                }
                Err(e) => {
                    if let Some(sw_c) = sw_w.upgrade() {
                        g_done.set(true);
                        sw_c.set_active(orig);
                        g_done.set(false);
                    }
                    cd_in.toast(&format_pam_failed_toast(loc, &e));
                }
            },
        );
        glib::Propagation::Proceed
    });

    row.trailing.append(&sw);
    row.root
}
