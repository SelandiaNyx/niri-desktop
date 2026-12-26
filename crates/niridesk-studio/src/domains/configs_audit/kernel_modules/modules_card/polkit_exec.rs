//! Polkit executors for kernel module auto-load and protected blacklist drop-ins.
//!
//! What this file owns:
//! - Building `apply_autoload_list` and `apply_blacklist_list` callbacks performing confirmation,
//!   pre-write validation, Polkit execution, and post-write `/proc/modules` refresh.
//! - Capturing `kmod_status_lbl` and `render_slot` weakly so async callbacks never pin card widgets.
//!
//! What this file does NOT own: card widget layout or search/sort/probe wiring (`view_build.rs`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    KernelModulesSnapshot, SystemOpsError, apply_modprobe_blacklist_via_polkit,
    apply_modules_load_via_polkit, probe_kernel_modules,
};

use super::super::super::{ConfigsAuditHooks, PolkitOpError, classify_polkit_error};
use super::super::helpers::ApplyModuleListFn;
use super::view_build::{MODULE_ERROR_MAX_CHARS, sanitize_display_text};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

type WeakVoidHook = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

fn invoke_render_weak(weak_slot: &WeakVoidHook) {
    // Clone callback and drop `RefCell` borrow before invoking so re-entrant teardown never panics.
    let cb = weak_slot.upgrade().and_then(|slot| slot.borrow().clone());
    if let Some(f) = cb {
        f();
    }
}

#[derive(Clone)]
pub(super) struct PolkitExecCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) hooks: ConfigsAuditHooks,
    pub(super) snapshot_rc: Rc<RefCell<KernelModulesSnapshot>>,
    pub(super) op_busy: Rc<Cell<bool>>,
    pub(super) status_lbl_weak: glib::WeakRef<gtk4::Label>,
    pub(super) weak_render_slot: WeakVoidHook,
    pub(super) loc: UiLocale,
}

pub(super) fn build_autoload_executor(ctx: &PolkitExecCtx) -> ApplyModuleListFn {
    let rt = ctx.runtime.clone();
    let coord_a = ctx.coord.clone();
    let snap_ref = Rc::clone(&ctx.snapshot_rc);
    let busy_ref = Rc::clone(&ctx.op_busy);
    let st_lbl_w = ctx.status_lbl_weak.clone();
    let hooks_a = ctx.hooks.clone();
    let r_weak = ctx.weak_render_slot.clone();
    let loc = ctx.loc;

    Rc::new(
        move |anchor: &gtk4::Widget,
              next_list: Vec<String>,
              summary: String,
              clear_on_success: Option<glib::WeakRef<gtk4::Entry>>| {
            if rt.read_only_mode || busy_ref.get() {
                return;
            }
            let rt_c = rt.clone();
            let coord_c = coord_a.clone();
            let snap_c = Rc::clone(&snap_ref);
            let busy_c = Rc::clone(&busy_ref);
            let st_c_w = st_lbl_w.clone();
            let hooks_c = hooks_a.clone();
            let r_c = r_weak.clone();

            confirm_destructive(
                Some(anchor),
                tr(loc, "更新开机自动加载模块", "Update Boot Auto-Load Modules"),
                &summary,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    invoke_render_weak(&r_c);
                    if let Some(st_c) = st_c_w.upgrade() {
                        st_c.remove_css_class("error");
                        st_c.set_text(tr(
                            loc,
                            "正在备份并请求管理员鉴权写入 /etc/modules-load.d/99-niridesk-studio.conf…",
                            "Backing up and requesting Polkit authorization to write /etc/modules-load.d/99-niridesk-studio.conf...",
                        ));
                    }
                    let busy_done = Rc::clone(&busy_c);
                    let snap_done = Rc::clone(&snap_c);
                    let st_done_w = st_c_w.clone();
                    let coord_done = coord_c.clone();
                    let hooks_done = hooks_c.clone();
                    let r_done = r_c.clone();

                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_modules_load_via_polkit(&next_list)
                                .await
                                .map_err(classify_polkit_error);
                            let refreshed = tokio::task::spawn_blocking(probe_kernel_modules)
                                .await
                                .ok();
                            (res, refreshed)
                        },
                        move |(res, refreshed)| {
                            busy_done.set(false);
                            if let Some(snap) = refreshed {
                                *snap_done.borrow_mut() = snap;
                            }
                            invoke_render_weak(&r_done);
                            match res {
                                Ok(()) => {
                                    if let Some(entry) =
                                        clear_on_success.as_ref().and_then(glib::WeakRef::upgrade)
                                    {
                                        entry.set_text("");
                                    }
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    let msg = tr(
                                        loc,
                                        "已保存开机自动加载模块配置。",
                                        "Saved boot auto-load kernel modules configuration.",
                                    );
                                    if let Some(st_done) = st_done_w.upgrade() {
                                        st_done.remove_css_class("error");
                                        st_done.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let safe =
                                        sanitize_display_text(&detail, MODULE_ERROR_MAX_CHARS);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，开机自动加载配置未改动：{safe}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; boot auto-load unchanged: {safe}"
                                        ),
                                    };
                                    if let Some(st_done) = st_done_w.upgrade() {
                                        st_done.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    let safe =
                                        sanitize_display_text(&detail, MODULE_ERROR_MAX_CHARS);
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("保存开机自动加载模块配置失败：{safe}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed saving boot auto-load config: {safe}")
                                        }
                                    };
                                    if let Some(st_done) = st_done_w.upgrade() {
                                        st_done.add_css_class("error");
                                        st_done.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        },
    )
}

pub(super) fn build_blacklist_executor(ctx: &PolkitExecCtx) -> ApplyModuleListFn {
    let rt = ctx.runtime.clone();
    let coord_b = ctx.coord.clone();
    let snap_ref = Rc::clone(&ctx.snapshot_rc);
    let busy_ref = Rc::clone(&ctx.op_busy);
    let st_lbl_w = ctx.status_lbl_weak.clone();
    let hooks_b = ctx.hooks.clone();
    let r_weak = ctx.weak_render_slot.clone();
    let loc = ctx.loc;

    Rc::new(
        move |anchor: &gtk4::Widget,
              next_list: Vec<String>,
              summary: String,
              clear_on_success: Option<glib::WeakRef<gtk4::Entry>>| {
            if rt.read_only_mode || busy_ref.get() {
                return;
            }
            if let Err(err) = niridesk_sys::render_modprobe_blacklist_conf(&next_list) {
                let msg = match err {
                    SystemOpsError::PermissionDenied(_) => tr(
                        loc,
                        "已拦截：核心引导、存储或输入设备模块受安全锁保护，禁止加入黑名单。",
                        "Blocked: critical boot, storage, or input module cannot be blacklisted.",
                    ),
                    _ => tr(
                        loc,
                        "模块名称格式无效，仅允许字母、数字、下划线与连字符。",
                        "Invalid kernel module name (only letters, digits, '_' and '-' allowed).",
                    ),
                };
                if let Some(st_lbl) = st_lbl_w.upgrade() {
                    st_lbl.add_css_class("error");
                    st_lbl.set_text(msg);
                }
                coord_b.toast(msg);
                return;
            }

            let rt_c = rt.clone();
            let coord_c = coord_b.clone();
            let snap_c = Rc::clone(&snap_ref);
            let busy_c = Rc::clone(&busy_ref);
            let st_c_w = st_lbl_w.clone();
            let hooks_c = hooks_b.clone();
            let r_c = r_weak.clone();

            confirm_destructive(
                Some(anchor),
                tr(loc, "更新内核模块黑名单", "Update Kernel Module Blacklist"),
                &summary,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || {
                    if busy_c.get() {
                        return;
                    }
                    busy_c.set(true);
                    invoke_render_weak(&r_c);
                    if let Some(st_c) = st_c_w.upgrade() {
                        st_c.remove_css_class("error");
                        st_c.set_text(tr(
                            loc,
                            "正在备份并请求管理员鉴权写入 /etc/modprobe.d/99-niridesk-blacklist.conf…",
                            "Backing up and requesting Polkit authorization to write /etc/modprobe.d/99-niridesk-blacklist.conf...",
                        ));
                    }
                    let busy_done = Rc::clone(&busy_c);
                    let snap_done = Rc::clone(&snap_c);
                    let st_done_w = st_c_w.clone();
                    let coord_done = coord_c.clone();
                    let hooks_done = hooks_c.clone();
                    let r_done = r_c.clone();

                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            let res = apply_modprobe_blacklist_via_polkit(&next_list)
                                .await
                                .map_err(classify_polkit_error);
                            let refreshed = tokio::task::spawn_blocking(probe_kernel_modules)
                                .await
                                .ok();
                            (res, refreshed)
                        },
                        move |(res, refreshed)| {
                            busy_done.set(false);
                            if let Some(snap) = refreshed {
                                *snap_done.borrow_mut() = snap;
                            }
                            invoke_render_weak(&r_done);
                            match res {
                                Ok(()) => {
                                    if let Some(entry) =
                                        clear_on_success.as_ref().and_then(glib::WeakRef::upgrade)
                                    {
                                        entry.set_text("");
                                    }
                                    hooks_done.trigger_refresh_editor_catalog();
                                    hooks_done.trigger_refresh_backup_archive();
                                    let msg = tr(
                                        loc,
                                        "已保存安全受控模块黑名单配置。",
                                        "Saved protected kernel module blacklist configuration.",
                                    );
                                    if let Some(st_done) = st_done_w.upgrade() {
                                        st_done.remove_css_class("error");
                                        st_done.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(PolkitOpError::CancelledOrDenied(detail)) => {
                                    let safe =
                                        sanitize_display_text(&detail, MODULE_ERROR_MAX_CHARS);
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，模块黑名单配置未改动：{safe}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or denied; blacklist unchanged: {safe}"
                                        ),
                                    };
                                    if let Some(st_done) = st_done_w.upgrade() {
                                        st_done.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                                Err(PolkitOpError::Failed(detail)) => {
                                    let safe =
                                        sanitize_display_text(&detail, MODULE_ERROR_MAX_CHARS);
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("保存内核模块黑名单失败：{safe}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Failed saving kernel module blacklist: {safe}")
                                        }
                                    };
                                    if let Some(st_done) = st_done_w.upgrade() {
                                        st_done.add_css_class("error");
                                        st_done.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        },
    )
}
