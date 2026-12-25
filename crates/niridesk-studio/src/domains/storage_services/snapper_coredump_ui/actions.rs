//! Top-level control signal wiring (config selector, refresh, Snapper cleanup, and
//! coredump vacuum) for `snapper_coredump_ui`.
//!
//! - **What this file owns**:
//!   - Config `DropDown` selection mapping back to raw backend config names with `suppress_cfg_cb`.
//!   - Manual refresh button trigger.
//!   - Polkit Snapper cleanup (`confirm_action`) and coredump vacuum (`confirm_destructive`)
//!     guarded by `read_only_mode`.
//! - **Explicitly does NOT own**: Row rendering (`snapper_list.rs`, `coredump_list.rs`) or
//!   privileged execution (`niridesk-sys`).
//! - **Safety & degradation boundaries**: `refresh_btn` is the single strong owner of
//!   `do_refresh` (which holds only `WeakRef` widget handles, keeping the ownership DAG acyclic);
//!   dropdown and async completion callbacks hold `Weak<dyn Fn()>`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{run_snapper_cleanup_via_polkit, vacuum_coredumps_via_polkit};

use crate::domains::{DomainCoordinator, confirm_action, confirm_destructive};
use crate::runtime::StudioRuntime;

use super::sanitize::format_error_toast;
use super::snapper_list::SnapperConfigState;

/// Bundle of card control widgets passed into [`wire_card_controls`].
pub(super) struct CardControls<'a> {
    pub(super) cfg_dropdown: &'a gtk4::DropDown,
    pub(super) refresh_btn: &'a gtk4::Button,
    pub(super) cleanup_btn: &'a gtk4::Button,
    pub(super) vacuum_btn: &'a gtk4::Button,
}

/// Connect dropdown, refresh, cleanup, and vacuum signals without strong cycles.
pub(super) fn wire_card_controls(
    controls: CardControls<'_>,
    cfg_state: &SnapperConfigState,
    do_refresh: &Rc<dyn Fn()>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let ro = runtime.read_only_mode;

    {
        let ac = Rc::clone(&cfg_state.active_cfg);
        let names = Rc::clone(&cfg_state.config_names);
        let sup = Rc::clone(&cfg_state.suppress_cfg_cb);
        let rf_weak = Rc::downgrade(do_refresh);
        controls
            .cfg_dropdown
            .connect_selected_item_notify(move |dd| {
                if *sup.borrow() {
                    return;
                }
                let idx = dd.selected() as usize;
                let selected_raw = names.borrow().get(idx).cloned();
                if let Some(raw_cfg) = selected_raw {
                    *ac.borrow_mut() = raw_cfg;
                    if let Some(rf) = rf_weak.upgrade() {
                        rf();
                    }
                }
            });
    }

    {
        // Single strong owner matching card lifetime; `do_refresh` holds only WeakRef widgets.
        let rf = Rc::clone(do_refresh);
        controls.refresh_btn.connect_clicked(move |_| rf());
    }

    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ac = Rc::clone(&cfg_state.active_cfg);
        let rf_weak = Rc::downgrade(do_refresh);
        controls.cleanup_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let cfg = ac.borrow().clone();
            if cfg.is_empty() {
                cd.toast(tr(loc, "当前无可用 Snapper 配置。", "No Snapper config available."));
                return;
            }
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = rf_weak.clone();
            confirm_action(
                Some(btn),
                tr(loc, "执行 Snapper 策略清理", "Run Snapper Cleanup"),
                tr(
                    loc,
                    "将通过 Polkit 按配置规则清理过期快照。",
                    "Run Snapper number cleanup policy via Polkit.",
                ),
                tr(loc, "执行清理", "Cleanup"),
                move || {
                    let cd_end = cd_c.clone();
                    let rf_end = rf_c.clone();
                    cd_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                run_snapper_cleanup_via_polkit(&cfg, "number")
                            })
                            .await
                        },
                        move |r| match r {
                            Ok(Ok(())) => {
                                cd_end.toast(tr(
                                    loc,
                                    "Snapper 清理已完成。",
                                    "Snapper cleanup completed.",
                                ));
                                if let Some(rf) = rf_end.upgrade() {
                                    rf();
                                }
                            }
                            Ok(Err(e)) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                            Err(e) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                        },
                    );
                },
            );
        });
    }

    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let rf_weak = Rc::downgrade(do_refresh);
        controls.vacuum_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = rf_weak.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "清空全部崩溃转储", "Vacuum All Coredumps"),
                tr(
                    loc,
                    "将通过 Polkit 删除全部存储的 coredump 转储文件以释放磁盘空间。",
                    "Delete all stored coredump files via Polkit to reclaim disk space.",
                ),
                tr(loc, "清空", "Vacuum"),
                move || {
                    let cd_end = cd_c.clone();
                    let rf_end = rf_c.clone();
                    cd_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(vacuum_coredumps_via_polkit).await
                        },
                        move |r| match r {
                            Ok(Ok(())) => {
                                cd_end.toast(tr(
                                    loc,
                                    "已清空崩溃转储文件。",
                                    "Coredumps vacuumed.",
                                ));
                                if let Some(rf) = rf_end.upgrade() {
                                    rf();
                                }
                            }
                            Ok(Err(e)) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                            Err(e) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                        },
                    );
                },
            );
        });
    }
}
