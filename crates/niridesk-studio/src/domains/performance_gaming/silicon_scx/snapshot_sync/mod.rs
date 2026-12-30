//! Passive scheduler and processor sampling only. The separate CPU
//! control panel handles authorization and its own explicit refresh.
//! All widget references in deferred callbacks are weak.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ScxRuntimeStatus;

use super::formatters::{
    MAX_TOAST_ERR_CHARS, SiliconSnapshot, probe_silicon_snapshot, sanitize_display_text_bounded,
    sanitize_sysfs_display_token, scx_status,
};
use super::scx_card_widgets::SiliconCardWidgets;
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

mod weak_widgets;

#[cfg(test)]
mod tests;

use weak_widgets::{WeakSiliconWidgets, format_cpu_freq_badge};

pub(super) fn attach_silicon_refresh(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    w: SiliconCardWidgets,
    loc: UiLocale,
) {
    let weak = WeakSiliconWidgets::from_widgets(&w);
    let card = w.card;
    let btn_refresh = w.btn_refresh;
    let refresh_gen = Rc::new(Cell::new(0_u64));

    let apply_snapshot: Rc<dyn Fn(&SiliconSnapshot)> = {
        let weak_c = weak.clone();
        Rc::new(move |snap: &SiliconSnapshot| {
            let Some(ui) = weak_c.upgrade() else {
                return;
            };

            // The live kernel is independent of the two editable defaults.
            let (kind, label) = scx_status(&snap.scx, loc);
            set_badge_state(&ui.scx_badge, kind, label);
            ui.scx_badge.set_tooltip_text(None);
            let name = match &snap.scx {
                ScxRuntimeStatus::Attached {
                    ops: Some(name), ..
                } => sanitize_sysfs_display_token(name),
                _ => String::new(),
            };
            ui.scx_ops_badge.set_text(&name);
            ui.scx_ops_badge.set_visible(!name.is_empty());
            ui.scx_ops_badge
                .set_tooltip_text((!name.is_empty()).then_some(&name));

            // 2. Update CPU Silicon section
            let cpu = &snap.cpu;
            let driver_clean = snap
                .scaling_driver
                .as_deref()
                .map(sanitize_sysfs_display_token)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tr(loc, "通用内核", "generic").to_string());
            ui.cpu_driver_badge.set_text(&driver_clean);

            let model_disp = if weak_c.init_cpu_model.is_empty() {
                driver_clean.clone()
            } else {
                sanitize_sysfs_display_token(&format!("{} · {driver_clean}", weak_c.init_cpu_model))
            };
            ui.cpu_model_val.set_text(&model_disp);
            ui.cpu_freq_badge.set_text(&format_cpu_freq_badge(
                cpu.cur_avg_mhz,
                cpu.min_mhz,
                cpu.max_mhz,
                loc,
            ));

        })
    };

    // Wire asynchronous probe refresher (weak widget refs + monotonic generation guard)
    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let btn_rf_w = btn_refresh.downgrade();
        let badge_rf_w = weak.scx_badge.clone();
        let ops_rf_w = weak.scx_ops_badge.clone();
        let gen_ctr = Rc::clone(&refresh_gen);
        Rc::new(move || {
            let ticket = gen_ctr.get().wrapping_add(1);
            gen_ctr.set(ticket);
            if let Some(btn_rf) = btn_rf_w.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_w = btn_rf_w.clone();
            let badge_done_w = badge_rf_w.clone();
            let ops_done_w = ops_rf_w.clone();
            let apply_done = Rc::clone(&apply_fn);
            let coord_done = coord_r.clone();
            let gen_done = Rc::clone(&gen_ctr);
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_silicon_snapshot)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if gen_done.get() != ticket {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(ref snap) => apply_done(snap),
                        Err(err) => {
                            if let Some(ops) = ops_done_w.upgrade() {
                                ops.set_visible(false);
                            }
                            let detail = sanitize_display_text_bounded(&err, MAX_TOAST_ERR_CHARS);
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Warn,
                                    tr(loc, "探测失败", "Probe Failed"),
                                );
                                badge_done.set_tooltip_text(if detail.is_empty() {
                                    None
                                } else {
                                    Some(&detail)
                                });
                            }
                            let prefix = tr(
                                loc,
                                "探测调度器与处理器参数失败",
                                "Failed probing sched_ext/CPU parameters",
                            );
                            let msg = if detail.is_empty() {
                                prefix.to_string()
                            } else {
                                match loc {
                                    UiLocale::ZhCn => format!("{prefix}：{detail}"),
                                    UiLocale::EnUs => format!("{prefix}: {detail}"),
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    card.connect_destroy(move |_| {
        refresh_gen.set(refresh_gen.get().wrapping_add(1));
    });
    let rerun = run_refresh.clone();
    btn_refresh.connect_clicked(move |_| rerun());
    run_refresh();
}
