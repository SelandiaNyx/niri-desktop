//! Async persistence, module switch wiring, defaults/restore handlers, and initial config load
//! for `"appearance-rail-modules"`.
//!
//! - **Owns**: Shared [`PersistCfgFn`] builder, boolean switch wiring (`lunar_sw` + 8 module
//!   toggles), `Defaults` / `Restore` button handlers, and initial off-thread `load_from`.
//! - **Does NOT own**: GTK widget tree construction (`layout`) or capsule input parsing
//!   (`capsule_form`).
//! - **Lifecycle & safety invariants**: Every `spawn_scoped` completion closure captures only
//!   `glib::WeakRef` and `std::rc::Weak` (`WeakFnSlot` / `Weak<dyn Fn()>`), so destroyed cards
//!   are never retained. All mutating paths honor `read_only_mode`, and daemon reloads are bounded
//!   by a `500 ms` IPC timeout.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::os_convergence::{
    RailLayoutConfig, default_rail_layout_path, restore_rail_layout_baseline,
};

use super::super::helpers::WeakFnSlot;
use super::capsule_form::sanitize_capsule_text;
use super::layout::RailCardWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Shared persistence callback invoked by every control after mutating `RailLayoutConfig`.
pub(super) type PersistCfgFn = Rc<dyn Fn(RailLayoutConfig, &'static str)>;

/// Build the async persistence closure that sanitizes, updates state, refreshes via `WeakFnSlot`,
/// saves off-thread, and notifies the daemon with a `500 ms` reload timeout.
pub(super) fn build_persist_cfg(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: Rc<RefCell<RailLayoutConfig>>,
    status_lbl_w: glib::WeakRef<gtk4::Label>,
    refresh_slot: WeakFnSlot,
    loc: UiLocale,
) -> PersistCfgFn {
    let rt = runtime.clone();
    let cd = coord.clone();
    let ro = runtime.read_only_mode;
    Rc::new(move |desired: RailLayoutConfig, ok_msg: &'static str| {
        if ro {
            return;
        }
        let clean = desired.sanitized();
        *state.borrow_mut() = clean.clone();
        if let Some(cb) = refresh_slot.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
            cb();
        }
        let sock = rt.socket_path.clone();
        let cd_done = cd.clone();
        let lbl_done = status_lbl_w.clone();
        cd.spawn_scoped(
            &rt,
            async move {
                let saved = tokio::task::spawn_blocking(move || {
                    clean.save_to(&default_rail_layout_path())
                })
                .await
                .map_err(|e| format!("join error: {e}"))?
                .map_err(|e| e.to_string())?;
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    IpcClient::send_oneshot(&sock, DaemonRequest::ReloadRailLayout),
                )
                .await;
                Ok::<RailLayoutConfig, String>(saved)
            },
            move |res| {
                if let Some(lbl) = lbl_done.upgrade() {
                    match res {
                        Ok(_) => {
                            lbl.set_text(ok_msg);
                            cd_done.toast(ok_msg);
                        }
                        Err(err) => {
                            let safe_err = sanitize_capsule_text(&err, 180);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存侧栏模块配置失败：{safe_err}"),
                                UiLocale::EnUs => format!("Failed saving rail layout: {safe_err}"),
                            };
                            lbl.set_text(&msg);
                            cd_done.toast(&msg);
                        }
                    }
                }
            },
        );
    })
}

/// Wire the lunar date switch and all eight five-island visibility switches with `updating`
/// feedback suppression and `read_only_mode` guarding.
pub(super) fn wire_module_switches(
    w: &RailCardWidgets,
    state: &Rc<RefCell<RailLayoutConfig>>,
    updating: &Rc<Cell<bool>>,
    persist_cfg: &PersistCfgFn,
    ro: bool,
    loc: UiLocale,
) {
    let wire_switch = |sw: &gtk4::Switch,
                       field: fn(&mut RailLayoutConfig, bool),
                       ok_zh: &'static str,
                       ok_en: &'static str| {
        let st_ref = Rc::clone(state);
        let upd_ref = Rc::clone(updating);
        let persist_c = Rc::clone(persist_cfg);
        sw.connect_state_set(move |_, active| {
            if !ro && !upd_ref.get() {
                let mut next = st_ref.borrow().clone();
                field(&mut next, active);
                persist_c(next, tr(loc, ok_zh, ok_en));
            }
            glib::Propagation::Proceed
        });
    };

    wire_switch(&w.lunar_sw, |c, v| c.show_lunar_in_clock = v, "已更新农历显示。", "Updated lunar clock toggle.");
    wire_switch(&w.ws_sw, |c, v| c.show_workspaces = v, "已更新工作区模块。", "Updated workspaces module.");
    wire_switch(&w.apps_sw, |c, v| c.show_running_apps = v, "已更新应用栏模块。", "Updated running apps module.");
    wire_switch(&w.media_sw, |c, v| c.show_media_capsule = v, "已更新媒体胶囊。", "Updated media capsule.");
    wire_switch(&w.dots_sw, |c, v| c.show_activity_dots = v, "已更新状态微点。", "Updated activity dots.");
    wire_switch(&w.tray_sw, |c, v| c.show_tray = v, "已更新系统托盘。", "Updated tray visibility.");
    wire_switch(&w.batt_sw, |c, v| c.show_wireless_battery = v, "已更新外设电量。", "Updated peripheral battery.");
    wire_switch(&w.perf_sw, |c, v| c.show_perf_button = v, "已更新性能按钮。", "Updated perf mode button.");
    wire_switch(&w.ai_sw, |c, v| c.show_ai_button = v, "已更新助手按钮。", "Updated assistant button.");
}

/// Wire the header `Defaults` and `Restore` buttons using weak references for async completion.
pub(super) fn wire_defaults_and_restore(
    w: &RailCardWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &Rc<RefCell<RailLayoutConfig>>,
    persist_cfg: &PersistCfgFn,
    refresh_ui: &Rc<dyn Fn()>,
    loc: UiLocale,
) {
    let ro = runtime.read_only_mode;
    {
        let persist_c = Rc::clone(persist_cfg);
        w.defaults_btn.connect_clicked(move |_| {
            persist_c(
                RailLayoutConfig::default(),
                tr(loc, "已恢复默认侧栏模块布局。", "Restored default rail layout."),
            );
        });
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let st_ref = Rc::clone(state);
        let rf_w = Rc::downgrade(refresh_ui);
        let st_lbl_w = w.status_lbl.downgrade();
        w.restore_btn.connect_clicked(move |_| {
            if ro {
                return;
            }
            let sock = rt.socket_path.clone();
            let cd_done = cd.clone();
            let st_done = Rc::clone(&st_ref);
            let rf_done = rf_w.clone();
            let lbl_done = st_lbl_w.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    let out = tokio::task::spawn_blocking(move || {
                        restore_rail_layout_baseline(&default_rail_layout_path())
                    })
                    .await
                    .map_err(|e| format!("join error: {e}"))?
                    .map_err(|e| e.to_string())?;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        IpcClient::send_oneshot(&sock, DaemonRequest::ReloadRailLayout),
                    )
                    .await;
                    Ok::<(RailLayoutConfig, bool), String>(out)
                },
                move |res| match res {
                    Ok((cfg, from_bak)) => {
                        *st_done.borrow_mut() = cfg;
                        if let Some(rf) = rf_done.upgrade() {
                            rf();
                        }
                        let msg = if from_bak {
                            tr(loc, "已从快照备份恢复侧栏布局。", "Restored rail layout from backup.")
                        } else {
                            tr(loc, "暂无备份，已恢复默认布局。", "No backup found; defaults applied.")
                        };
                        if let Some(lbl) = lbl_done.upgrade() {
                            lbl.set_text(msg);
                        }
                        cd_done.toast(msg);
                    }
                    Err(err) => {
                        let safe_err = sanitize_capsule_text(&err, 180);
                        let msg = match loc {
                            UiLocale::ZhCn => format!("回退侧栏布局失败：{safe_err}"),
                            UiLocale::EnUs => format!("Failed restoring rail layout: {safe_err}"),
                        };
                        if let Some(lbl) = lbl_done.upgrade() {
                            lbl.set_text(&msg);
                        }
                        cd_done.toast(&msg);
                    }
                },
            );
        });
    }
}

/// Spawn the initial off-thread `RailLayoutConfig::load_from` and update the card via weak refs.
pub(super) fn spawn_initial_load(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &Rc<RefCell<RailLayoutConfig>>,
    refresh_ui: &Rc<dyn Fn()>,
    status_lbl_w: glib::WeakRef<gtk4::Label>,
    loc: UiLocale,
) {
    let st_done = Rc::clone(state);
    let rf_done = Rc::downgrade(refresh_ui);
    coord.spawn_scoped(
        runtime,
        async move {
            tokio::task::spawn_blocking(move || {
                RailLayoutConfig::load_from(&default_rail_layout_path())
            })
            .await
            .unwrap_or_default()
        },
        move |cfg| {
            *st_done.borrow_mut() = cfg;
            if let Some(rf) = rf_done.upgrade() {
                rf();
            }
            if let Some(lbl) = status_lbl_w.upgrade() {
                lbl.set_text(tr(
                    loc,
                    "变更即时保存并同步至 GTK 与光学舞台侧栏。",
                    "Changes save atomically and sync live to GTK and Stage rails.",
                ));
            }
        },
    );
}
