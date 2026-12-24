//! Turbo Boost Polkit switch wiring with weak widget references and sensitivity recovery.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemOpsError, set_cpu_turbo_via_polkit};

use crate::domains::DomainCoordinator;
use crate::domains::performance_gaming::silicon_scx::formatters::format_polkit_outcome_err;
use crate::domains::performance_gaming::silicon_scx::scx_card_widgets::RefreshSlotWeak;
use crate::runtime::StudioRuntime;

pub(super) fn wire_turbo_switch(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    turbo_switch: &gtk4::Switch,
    busy_cpu: Rc<Cell<bool>>,
    turbo_syncing: Rc<Cell<bool>>,
    refresh_slot_weak: RefreshSlotWeak,
    loc: UiLocale,
) {
    let rt_run = runtime.clone();
    let coord_run = coord.clone();
    let busy_cp = busy_cpu;
    let t_sync = turbo_syncing;
    let slot_w = refresh_slot_weak;

    turbo_switch.connect_state_set(move |sw, desired| {
        if t_sync.get() {
            return glib::Propagation::Proceed;
        }
        if rt_run.read_only_mode || busy_cp.get() {
            return glib::Propagation::Stop;
        }
        let heading = if desired {
            tr(loc, "开启处理器睿频加速？", "Enable CPU Turbo Boost?")
        } else {
            tr(loc, "关闭处理器睿频加速？", "Disable CPU Turbo Boost?")
        };
        let body = if desired {
            tr(
                loc,
                "将通过 Polkit 授权启用处理器动态睿频加速（高负载功耗与温度可能上升）。是否继续？",
                "Requests Polkit authorization to enable dynamic CPU Turbo Boost. Continue?",
            )
        } else {
            tr(
                loc,
                "将通过 Polkit 授权限制处理器在基准频率运行以控温静音。是否继续？",
                "Requests Polkit authorization to cap CPU at base clocks for cooler operation. Continue?",
            )
        };
        let sw_run_w = sw.downgrade();
        let sw_cancel_w = sw.downgrade();
        let sync_cancel = Rc::clone(&t_sync);
        let sync_fin = Rc::clone(&t_sync);
        let busy_fin = Rc::clone(&busy_cp);
        let rt_inner = rt_run.clone();
        let coord_fin = coord_run.clone();
        let slot_fin = slot_w.clone();

        crate::domains::performance_gaming::confirm_suggested(
            Some(sw),
            heading,
            body,
            tr(loc, "授权应用", "Authorize & Apply"),
            loc,
            move || {
                busy_fin.set(true);
                if let Some(sw_run) = sw_run_w.upgrade() {
                    sw_run.set_sensitive(false);
                }
                let sw_done_w = sw_run_w.clone();
                let sync_done = Rc::clone(&sync_fin);
                let busy_done = Rc::clone(&busy_fin);
                let rt_done = rt_inner.clone();
                let coord_done = coord_fin.clone();
                let slot_done = slot_fin.clone();

                coord_fin.spawn_scoped(
                    &rt_inner,
                    async move {
                        tokio::task::spawn_blocking(move || set_cpu_turbo_via_polkit(desired))
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        busy_done.set(false);
                        if let Some(sw_done) = sw_done_w.upgrade() {
                            // Restore sensitivity immediately so a failed subsequent refresh never locks the switch.
                            sw_done.set_sensitive(!rt_done.read_only_mode);
                            match res {
                                Ok(()) => {
                                    sync_done.set(true);
                                    sw_done.set_active(desired);
                                    sw_done.set_state(desired);
                                    sync_done.set(false);
                                    coord_done.toast(if desired {
                                        tr(loc, "已开启处理器睿频加速。", "Enabled CPU Turbo Boost.")
                                    } else {
                                        tr(loc, "已关闭处理器睿频加速。", "Disabled CPU Turbo Boost.")
                                    });
                                }
                                Err(ref err) => {
                                    sync_done.set(true);
                                    sw_done.set_active(!desired);
                                    sw_done.set_state(!desired);
                                    sync_done.set(false);
                                    let msg = format_polkit_outcome_err(
                                        err,
                                        "已取消 Polkit 授权，睿频状态未变更。",
                                        "Polkit authentication cancelled; Turbo Boost unchanged.",
                                        "切换睿频加速失败",
                                        "Failed toggling Turbo Boost",
                                        loc,
                                    );
                                    coord_done.toast(&msg);
                                }
                            }
                        } else if let Err(ref err) = res {
                            let msg = format_polkit_outcome_err(
                                err,
                                "已取消 Polkit 授权，睿频状态未变更。",
                                "Polkit authentication cancelled; Turbo Boost unchanged.",
                                "切换睿频加速失败",
                                "Failed toggling Turbo Boost",
                                loc,
                            );
                            coord_done.toast(&msg);
                        }
                        if let Some(slot) = slot_done.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
                            f();
                        }
                    },
                );
            },
            move || {
                if let Some(sw_cancel) = sw_cancel_w.upgrade() {
                    sync_cancel.set(true);
                    sw_cancel.set_active(!desired);
                    sw_cancel.set_state(!desired);
                    sync_cancel.set(false);
                }
            },
        );
        glib::Propagation::Stop
    });
}
